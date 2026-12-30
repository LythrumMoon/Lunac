//! Wave 5A：个人配置一键导出与安全导入恢复。
//!
//! 导出：扫描 `<root>/config/`（调音预设 / EAPO 曲线 / 桌宠人设 / 快捷键 / 备忘录 /
//! 主题 …）与 `<root>/state/pet-persona-corpus/`（`.jsonl` 人格语料库），打成结构化
//! UTF-8 **无 BOM** 的 `.lunac-backup.json` 包，落到
//! `<root>/cache/backups/lunac-backup-<timestamp>.json`。
//!
//! **安全脱敏铁律**：默认严格排除含凭据的文件（`ai.json` / `*secret*` / `*token*` /
//! `*credential*` / `*key*.json`），只有请求体显式 `includeSecrets: true` 才收进来；
//! 导出响应明确列出 `excludedFiles` 与 `includedCount`，漏了什么一眼可见。
//!
//! 导入：接收 `{ path }` 或 `{ bundle }`，逐条校验目标相对路径（拒绝 `..` / 绝对路径
//! / 托管目录之外的落点），默认拒绝覆盖敏感文件；动手前先把当前 `config/` 与
//! `state/pet-persona-corpus/` 快照到
//! `<root>/cache/backups/backup-before-import-<timestamp>/`，任一文件落盘失败就整体
//! 回滚到该快照并返回错误。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{body_json, Response};

/// 备份包格式头。导入只认这个格式，避免把任意 JSON 当配置恢复。
const BUNDLE_FORMAT: &str = "lunac-backup/1";

/// 托管目录（相对 root）：导入只允许写进这两棵树。
const CONFIG_ROOT: &str = "config";
const CORPUS_ROOT: &str = "state/pet-persona-corpus";

// ── 路径与脱敏判定 ──────────────────────────────────────────────

/// 导出扫描 / 导入落点的两棵目录树。
fn managed_roots(root: &Path) -> [PathBuf; 2] {
    [
        root.join("config"),
        root.join("state").join("pet-persona-corpus"),
    ]
}

/// 备份包落点目录：`<root>/cache/backups`。
fn backups_dir(root: &Path) -> PathBuf {
    root.join("cache").join("backups")
}

/// 递归收集 `dir` 下所有常规文件，返回相对 `base` 的 `/` 分隔路径。
fn walk_files(base: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_files(base, &path, out);
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(base) else {
            continue;
        };
        out.push(rel.to_string_lossy().replace('\\', "/"));
    }
}

/// **安全脱敏铁律**：这份文件是否可能带凭据（API Key / token）。
///
/// 规则：`ai.json`、名字含 `secret` / `token` / `credential`、以及 `*key*.json`。
/// `hotkey.json`（快捷键配置，没有任何凭据）单独放行，否则「保留快捷键」会被
/// `*key*.json` 误杀。
fn is_sensitive_rel(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    if name == "ai.json" {
        return true;
    }
    if name.contains("secret") || name.contains("token") || name.contains("credential") {
        return true;
    }
    if name.ends_with(".json")
        && name.contains("key")
        && !matches!(name, "hotkey.json" | "hotkeys.json")
    {
        return true;
    }
    false
}

/// 把备份包里的相对路径收敛成安全的 `config/...` / `state/pet-persona-corpus/...`。
///
/// 拒绝：空路径、绝对路径（`/x`、`C:\x`、UNC 共享）、任何 `..` 段、以及托管目录
/// 之外的落点 —— 防路径遍历攻击。
fn safe_rel_path(raw: &str) -> Result<String, String> {
    let normalized = raw.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err("bundle entry has an empty path".to_string());
    }
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(format!("absolute path rejected: {raw}"));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(format!("path traversal rejected: {raw}"));
        }
        parts.push(part);
    }
    let rel = parts.join("/");
    let under_config = parts.first() == Some(&CONFIG_ROOT) && parts.len() >= 2;
    let under_corpus = rel.starts_with(&format!("{CORPUS_ROOT}/"));
    if !under_config && !under_corpus {
        return Err(format!("path outside managed roots rejected: {raw}"));
    }
    Ok(rel)
}

/// `stem + suffix` 落点，重名时追加 `-2` / `-3` …（同一秒内连续导出不互相覆盖）。
fn unique_path(parent: &Path, stem: &str, suffix: &str) -> PathBuf {
    let mut candidate = parent.join(format!("{stem}{suffix}"));
    let mut index = 2;
    while candidate.exists() {
        candidate = parent.join(format!("{stem}-{index}{suffix}"));
        index += 1;
    }
    candidate
}

// ── 导出 ────────────────────────────────────────────────────────

/// `POST /api/settings/backup/export`。
pub fn export(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let include_secrets = value
        .get("includeSecrets")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut rels: Vec<String> = Vec::new();
    for dir in managed_roots(root) {
        walk_files(root, &dir, &mut rels);
    }
    rels.sort();
    rels.dedup();

    let mut files: Vec<Value> = Vec::new();
    let mut excluded: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for rel in rels {
        if !include_secrets && is_sensitive_rel(&rel) {
            excluded.push(rel);
            continue;
        }
        let abs = root.join(&rel);
        let Ok(raw) = std::fs::read(&abs) else {
            skipped.push(rel);
            continue;
        };
        let Ok(text) = String::from_utf8(raw) else {
            // 非 UTF-8 二进制（字体 / 图片等）不进 JSON 备份包。
            skipped.push(rel);
            continue;
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
        files.push(json!({
            "path": rel,
            "bytes": text.len(),
            "content": text,
        }));
    }

    let bundle = json!({
        "format": BUNDLE_FORMAT,
        "version": 1,
        "createdAt": lunac_core::log::utc_stamp(),
        "includeSecrets": include_secrets,
        "files": files,
        "excludedFiles": excluded.clone(),
        "skippedFiles": skipped,
    });
    let text = match serde_json::to_string(&bundle) {
        Ok(text) => text,
        Err(error) => {
            return Response::error(
                "500 Internal Server Error",
                format!("serialize bundle failed: {error}"),
            )
        }
    };

    let dir = backups_dir(root);
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return Response::error(
            "500 Internal Server Error",
            format!("create backups dir failed: {error}"),
        );
    }
    let path = unique_path(
        &dir,
        &format!("lunac-backup-{}", lunac_core::log::utc_file_stamp()),
        ".json",
    );
    if let Err(error) = std::fs::write(&path, text.as_bytes()) {
        return Response::error(
            "500 Internal Server Error",
            format!("write bundle failed: {error}"),
        );
    }

    let file_count = bundle["files"].as_array().map(Vec::len).unwrap_or(0);
    Response::ok(json!({
        "ok": true,
        "path": path.display().to_string(),
        "fileCount": file_count,
        "includedCount": file_count,
        "excludedFiles": excluded,
        "bytes": text.len(),
    }))
}

// ── 导入 ────────────────────────────────────────────────────────

/// 写一个无 BOM 的 UTF-8 文件（父目录幂等创建）。
fn write_utf8_no_bom(path: &Path, content: &str) -> Result<usize, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let bytes = text.as_bytes();
    std::fs::write(path, bytes).map_err(|error| error.to_string())?;
    Ok(bytes.len())
}

/// 把当前托管目录原样拷进快照目录（保留相对路径），返回快照的文件数。
fn snapshot_current(root: &Path, snapshot_dir: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(snapshot_dir).map_err(|error| format!("快照目录创建失败：{error}"))?;
    let mut rels: Vec<String> = Vec::new();
    for dir in managed_roots(root) {
        walk_files(root, &dir, &mut rels);
    }
    rels.sort();
    rels.dedup();
    let mut count = 0usize;
    for rel in rels {
        let to = snapshot_dir.join(&rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("快照子目录创建失败 {rel}：{error}"))?;
        }
        std::fs::copy(root.join(&rel), &to)
            .map_err(|error| format!("快照写入失败 {rel}：{error}"))?;
        count += 1;
    }
    Ok(count)
}

/// 从快照整体回滚：先删掉快照里没有的文件（本次新写的），再把快照内容全部写回。
fn restore_snapshot(root: &Path, snapshot_dir: &Path) -> Result<(), String> {
    let mut snapshot_files: Vec<String> = Vec::new();
    walk_files(snapshot_dir, snapshot_dir, &mut snapshot_files);
    snapshot_files.sort();
    let keep: HashSet<&str> = snapshot_files.iter().map(String::as_str).collect();

    let mut current: Vec<String> = Vec::new();
    for dir in managed_roots(root) {
        walk_files(root, &dir, &mut current);
    }
    for rel in &current {
        if !keep.contains(rel.as_str()) {
            let _ = std::fs::remove_file(root.join(rel));
        }
    }

    for rel in &snapshot_files {
        let to = root.join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("回滚目录创建失败 {rel}：{error}"))?;
        }
        std::fs::copy(snapshot_dir.join(rel), &to)
            .map_err(|error| format!("回滚写入失败 {rel}：{error}"))?;
    }
    Ok(())
}

/// 从请求体里取备份包：`bundle` 内联对象，或 `path` 指向的 `.lunac-backup.json`。
fn resolve_bundle(value: &Value) -> Result<Value, String> {
    if let Some(bundle) = value.get("bundle") {
        if bundle.is_object() {
            return Ok(bundle.clone());
        }
        return Err("bundle must be an object".to_string());
    }
    let Some(path) = value
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
    else {
        return Err("path or bundle is required".to_string());
    };
    let raw = std::fs::read(path).map_err(|error| format!("读取备份包失败 {path}：{error}"))?;
    serde_json::from_slice::<Value>(&raw).map_err(|error| format!("备份包不是合法 JSON：{error}"))
}

/// `POST /api/settings/backup/import`。
pub fn import(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let include_secrets = value
        .get("includeSecrets")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let bundle = match resolve_bundle(&value) {
        Ok(bundle) => bundle,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    if let Some(format) = bundle.get("format").and_then(Value::as_str) {
        if format != BUNDLE_FORMAT {
            return Response::error(
                "400 Bad Request",
                format!("unsupported bundle format: {format}"),
            );
        }
    }
    let Some(entries) = bundle.get("files").and_then(Value::as_array) else {
        return Response::error("400 Bad Request", "bundle.files must be an array");
    };

    // 先整体校验（路径遍历 / 敏感文件），一个都不合法就完全不落盘。
    let mut targets: Vec<(String, String)> = Vec::new();
    for entry in entries {
        let Some(raw_path) = entry.get("path").and_then(Value::as_str) else {
            return Response::error("400 Bad Request", "every bundle entry needs a path");
        };
        let Some(content) = entry.get("content").and_then(Value::as_str) else {
            return Response::error("400 Bad Request", "every bundle entry needs string content");
        };
        let rel = match safe_rel_path(raw_path) {
            Ok(rel) => rel,
            Err(error) => return Response::error("400 Bad Request", error),
        };
        if !include_secrets && is_sensitive_rel(&rel) {
            return Response::error(
                "400 Bad Request",
                format!("refusing to overwrite sensitive file without includeSecrets: {rel}"),
            );
        }
        targets.push((rel, content.to_string()));
    }

    // 导入前自动快照：失败也回得去。
    let dir = backups_dir(root);
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return Response::error(
            "500 Internal Server Error",
            format!("create backups dir failed: {error}"),
        );
    }
    let snapshot = unique_path(
        &dir,
        &format!(
            "backup-before-import-{}",
            lunac_core::log::utc_file_stamp()
        ),
        "",
    );
    let snapshot_count = match snapshot_current(root, &snapshot) {
        Ok(count) => count,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };

    let mut written: Vec<String> = Vec::new();
    let mut bytes_total = 0usize;
    for (rel, content) in &targets {
        match write_utf8_no_bom(&root.join(rel), content) {
            Ok(bytes) => {
                bytes_total += bytes;
                written.push(rel.clone());
            }
            Err(error) => {
                let rollback = match restore_snapshot(root, &snapshot) {
                    Ok(()) => "rolled_back".to_string(),
                    Err(rollback_error) => format!("rollback_failed: {rollback_error}"),
                };
                return Response::json(
                    "500 Internal Server Error",
                    json!({
                        "ok": false,
                        "error": format!("write {rel} failed: {error}"),
                        "rolledBack": rollback == "rolled_back",
                        "rollback": rollback,
                        "snapshotPath": snapshot.display().to_string(),
                        "writtenBeforeFailure": written,
                    }),
                );
            }
        }
    }

    Response::ok(json!({
        "ok": true,
        "restoredCount": written.len(),
        "files": written,
        "bytes": bytes_total,
        "snapshotPath": snapshot.display().to_string(),
        "snapshotFiles": snapshot_count,
    }))
}

// ── 单测 ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-backup-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn json_of(response: &Response) -> Value {
        serde_json::from_str(&response.body)
            .unwrap_or_else(|error| panic!("bad JSON ({error}): {}", response.body))
    }

    fn str_list(value: &Value) -> Vec<String> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn export_excludes_ai_json_by_default_and_keeps_presets_and_persona_corpus() {
        let root = temp_root("export");
        put(
            &root.join("config").join("ai").join("ai.json"),
            r#"{"apiKey":"sk-live-secret"}"#,
        );
        put(
            &root.join("config").join("ai.json"),
            r#"{"apiKey":"sk-legacy-secret"}"#,
        );
        put(
            &root.join("config").join("music").join("provider-token.json"),
            r#"{"token":"t"}"#,
        );
        put(
            &root.join("config").join("tuning").join("presets.json"),
            r#"{"presets":[{"name":"暖声均衡"}]}"#,
        );
        put(
            &root.join("config").join("pet").join("pet-persona.md"),
            "# 桌宠人设\n",
        );
        put(
            &root.join("config").join("app").join("hotkey.json"),
            r#"{"combo":"Alt+L"}"#,
        );
        put(
            &root.join("state").join("pet-persona-corpus").join("fox.jsonl"),
            "{\"utterance\":\"又红了一片？先喘口气，我陪你看。\"}\n",
        );

        let response = export(&root, b"{}");
        assert_eq!(response.status, "200 OK");
        let value = json_of(&response);
        assert_eq!(value["ok"], true);

        // 敏感文件 100% 进 excludedFiles，一个都不进包。
        let excluded = str_list(&value["excludedFiles"]);
        assert!(excluded.contains(&"config/ai/ai.json".to_string()));
        assert!(excluded.contains(&"config/ai.json".to_string()));
        assert!(excluded.contains(&"config/music/provider-token.json".to_string()));
        assert_eq!(excluded.len(), 3);

        // 非敏感配置（调音预设 / 桌宠人设 / 快捷键）与 .jsonl 人格语料保留。
        let bundle_path = PathBuf::from(value["path"].as_str().unwrap());
        assert!(bundle_path.exists(), "bundle must be written to cache/backups");
        assert_eq!(value["fileCount"], 4);
        assert_eq!(value["includedCount"], 4);
        let raw = std::fs::read(&bundle_path).unwrap();
        assert_eq!(value["bytes"].as_u64().unwrap() as usize, raw.len());
        // UTF-8 无 BOM。
        assert_ne!(raw.get(0..3), Some(&[0xEF, 0xBB, 0xBF][..]), "must have no BOM");
        let text = String::from_utf8(raw.clone()).unwrap();
        // 密钥绝不出现在备份包里。
        assert!(!text.contains("sk-live-secret"));
        assert!(!text.contains("sk-legacy-secret"));
        let bundle: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(bundle["format"], BUNDLE_FORMAT);
        let paths: Vec<String> = bundle["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap().to_string())
            .collect();
        assert!(!paths.contains(&"config/ai/ai.json".to_string()));
        assert!(paths.contains(&"config/tuning/presets.json".to_string()));
        assert!(paths.contains(&"config/pet/pet-persona.md".to_string()));
        assert!(paths.contains(&"config/app/hotkey.json".to_string()));
        assert!(paths.contains(&"state/pet-persona-corpus/fox.jsonl".to_string()));

        // 显式 includeSecrets: true 才收凭据文件。
        let with_secrets = export(&root, br#"{"includeSecrets":true}"#);
        let value = json_of(&with_secrets);
        assert_eq!(value["ok"], true);
        assert_eq!(value["includedCount"], 7);
        assert!(str_list(&value["excludedFiles"]).is_empty());
        let raw = std::fs::read(value["path"].as_str().unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&raw).contains("sk-live-secret"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn import_snapshots_current_config_and_restores_every_file() {
        let root = temp_root("import");
        put(
            &root.join("config").join("tuning").join("presets.json"),
            r#"{"presets":["旧均衡"]}"#,
        );
        put(
            &root.join("config").join("pet").join("pet-persona.md"),
            "旧人设\n",
        );
        put(
            &root.join("config").join("ai").join("ai.json"),
            r#"{"apiKey":"keep-me"}"#,
        );

        let bundle = json!({
            "format": BUNDLE_FORMAT,
            "files": [
                {"path": "config/tuning/presets.json", "content": "{\"presets\":[\"新均衡\"]}"},
                // 源内容带 BOM 也要落成无 BOM。
                {"path": "config/pet/pet-persona.md", "content": "\u{feff}新人设\n"},
                {"path": "state/pet-persona-corpus/fox.jsonl", "content": "{\"utterance\":\"在的\"}\n"},
            ],
        });
        let response = import(&root, json!({ "bundle": bundle }).to_string().as_bytes());
        assert_eq!(response.status, "200 OK");
        let value = json_of(&response);
        assert_eq!(value["ok"], true);
        assert_eq!(value["restoredCount"], 3);

        // 导入前快照：目录名 backup-before-import-*，且装的是导入前的旧内容。
        let snapshot = PathBuf::from(value["snapshotPath"].as_str().unwrap());
        assert!(snapshot.is_dir(), "snapshot dir must exist");
        assert!(snapshot
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("backup-before-import-"));
        assert_eq!(
            std::fs::read_to_string(snapshot.join("config").join("tuning").join("presets.json"))
                .unwrap(),
            r#"{"presets":["旧均衡"]}"#
        );
        assert!(snapshot.join("config").join("ai").join("ai.json").exists());

        // 导入后内容完整恢复，且无 BOM UTF-8。
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("tuning").join("presets.json"))
                .unwrap(),
            r#"{"presets":["新均衡"]}"#
        );
        let persona = std::fs::read(root.join("config").join("pet").join("pet-persona.md")).unwrap();
        assert_ne!(persona.get(0..3), Some(&[0xEF, 0xBB, 0xBF][..]), "must have no BOM");
        assert_eq!(String::from_utf8(persona).unwrap(), "新人设\n");
        assert_eq!(
            std::fs::read_to_string(
                root.join("state").join("pet-persona-corpus").join("fox.jsonl")
            )
            .unwrap(),
            "{\"utterance\":\"在的\"}\n"
        );
        // 未被导入的凭据文件保持原样。
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("ai").join("ai.json")).unwrap(),
            r#"{"apiKey":"keep-me"}"#
        );

        // 默认拒绝覆盖 ai.json。
        let denied = import(
            &root,
            json!({"bundle":{"files":[{"path":"config/ai/ai.json","content":"{}"}]}})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(denied.status, "400 Bad Request");
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("ai").join("ai.json")).unwrap(),
            r#"{"apiKey":"keep-me"}"#
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn import_rejects_path_traversal_entries() {
        let root = temp_root("traversal");
        put(&root.join("config").join("app").join("theme.json"), "{}");
        for evil in [
            "../evil.txt",
            "config/../evil.txt",
            "config/../../evil.txt",
            "state/../evil.txt",
            "/abs/evil.txt",
            "C:\\Windows\\evil.txt",
            "\\\\server\\share\\evil.txt",
        ] {
            let bundle = json!({"files":[{"path": evil, "content": "pwned"}]});
            let response = import(&root, json!({ "bundle": bundle }).to_string().as_bytes());
            assert_eq!(response.status, "400 Bad Request", "must reject {evil}");
            let value = json_of(&response);
            assert_eq!(value["ok"], false);
        }
        // 托管目录之外的落点同样拒绝。
        let outside = import(
            &root,
            json!({"files":[{"path":"logs/evil.txt","content":"pwned"}]})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(outside.status, "400 Bad Request");
        // 校验在快照之前：拒绝的请求一个字节都没落盘、也没建快照。
        assert!(!root.join("evil.txt").exists());
        assert!(!root.parent().unwrap().join("evil.txt").exists());
        assert!(!root.join("logs").exists());
        assert!(!root.join("cache").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("app").join("theme.json")).unwrap(),
            "{}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn import_failure_rolls_back_to_the_snapshot_and_bundle_path_round_trips() {
        let root = temp_root("rollback");
        put(
            &root.join("config").join("tuning").join("presets.json"),
            r#"{"presets":["原始"]}"#,
        );

        // 导出 → 改坏 → 用 `path` 导入回来（bundle path 通路闭环）。
        let exported = json_of(&export(&root, b"{}"));
        let bundle_path = exported["path"].as_str().unwrap().to_string();

        // 让第二个目标落盘失败：同名的目录占住文件位。
        std::fs::create_dir_all(root.join("config").join("app").join("blocked.json")).unwrap();
        let mut bundle: Value =
            serde_json::from_str(&std::fs::read_to_string(&bundle_path).unwrap()).unwrap();
        bundle["files"] = json!([
            {"path": "config/tuning/presets.json", "content": "{\"presets\":[\"新\"]}"},
            {"path": "config/app/blocked.json", "content": "{}"},
        ]);
        std::fs::write(&bundle_path, bundle.to_string()).unwrap();

        let response = import(
            &root,
            json!({ "path": bundle_path }).to_string().as_bytes(),
        );
        assert_eq!(response.status, "500 Internal Server Error");
        let value = json_of(&response);
        assert_eq!(value["ok"], false);
        assert_eq!(value["rolledBack"], true);
        assert_eq!(value["writtenBeforeFailure"][0], "config/tuning/presets.json");
        // 先写成功的那份也被回滚回原始内容。
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("tuning").join("presets.json"))
                .unwrap(),
            r#"{"presets":["原始"]}"#
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
