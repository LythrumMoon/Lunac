//! Agent「做梦系统」（Dreaming / Sleep-Time Compute）：
//! 仿照人脑睡眠期海马体 → 新皮层记忆巩固机制，严格遵守两条工程铁律：
//!   1. **Model Proposes, Code Applies**：所有去重、探针清理与冲突提案均由确定性 Rust 代码校验并落盘；
//!   2. **Snapshot + Rollback**：每次做梦前先落不可变快照 `state/memory/.dream-snapshots/<ts>/`，支持一键回滚。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::paths;

const DREAM_MIN_GAP_SECS: u64 = 24 * 3600;
const MAX_SNAPSHOTS: usize = 5;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn snapshots_dir(root: &Path) -> PathBuf {
    paths::ai_memory_dir(root).join(".dream-snapshots")
}

fn last_dream_path(root: &Path) -> PathBuf {
    paths::ai_memory_dir(root).join(".last-dream.json")
}

/// 距上次做梦是否已满足 24 小时冷却（供空闲自动调度器判定）。
pub fn dream_due(root: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(last_dream_path(root)) else {
        return true;
    };
    let last_secs = serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.get("atSecs").and_then(Value::as_u64))
        .unwrap_or(0);
    let now_secs = now_ms() / 1000;
    now_secs.saturating_sub(last_secs) >= DREAM_MIN_GAP_SECS
}

/// 备份 `MEMORY.md` 与 `pages/*.md` 到时间戳快照目录，并滚动保留最近 5 份。
fn create_snapshot(root: &Path) -> Result<String, String> {
    let mem_dir = paths::ai_memory_dir(root);
    let snap_id = format!("dream-{}", now_ms());
    let snap_dir = snapshots_dir(root).join(&snap_id);
    fs::create_dir_all(&snap_dir).map_err(|e| format!("创建做梦快照目录失败：{e}"))?;

    let main_file = mem_dir.join("MEMORY.md");
    if main_file.is_file() {
        let _ = fs::copy(&main_file, snap_dir.join("MEMORY.md"));
    }
    let pages_dir = mem_dir.join("pages");
    if pages_dir.is_dir() {
        let dst_pages = snap_dir.join("pages");
        let _ = fs::create_dir_all(&dst_pages);
        if let Ok(rd) = fs::read_dir(&pages_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md") {
                    if let Some(name) = p.file_name() {
                        let _ = fs::copy(&p, dst_pages.join(name));
                    }
                }
            }
        }
    }

    // 滚动只留最近 MAX_SNAPSHOTS 份
    let mut dirs: Vec<(String, PathBuf)> = fs::read_dir(snapshots_dir(root))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_string();
            Some((name, p))
        })
        .collect();
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old) in dirs.into_iter().skip(MAX_SNAPSHOTS) {
        let _ = fs::remove_dir_all(old);
    }
    Ok(snap_id)
}

fn is_probe_noise(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("probe: bridge write path works")
        || lower.contains("probe: write path works")
        || lower.contains("smoke test probe")
}

/// 抽取条目中的关键 ASCII 标识符（用于检测新旧状态覆写冲突，如 `ComputerUse`）。
fn extract_subject_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            cur.push(ch);
        } else {
            if cur.len() >= 5 && cur.chars().any(|c| c.is_ascii_alphabetic()) {
                tokens.push(cur.to_ascii_lowercase());
            }
            cur.clear();
        }
    }
    if cur.len() >= 5 && cur.chars().any(|c| c.is_ascii_alphabetic()) {
        tokens.push(cur.to_ascii_lowercase());
    }
    tokens
}

fn looks_like_failure(text: &str) -> bool {
    ["失败", "报错", "超时", "不可用", "无法", "崩溃", "bug", "error", "failed"]
        .iter()
        .any(|kw| text.to_ascii_lowercase().contains(kw))
}

fn looks_like_resolved(text: &str) -> bool {
    ["已恢复", "已修复", "不再复现", "恢复正常", "已解决", "fixed", "resolved"]
        .iter()
        .any(|kw| text.to_ascii_lowercase().contains(kw))
}

/// 执行一次完整的「做梦整理」：
/// 1) 创建可回滚快照；2) 清理测试探针噪声与完全重复行；3) 扫描 `MEMORY.md` + `pages/*.md` 发现新旧冲突覆写建议。
pub fn run_dream_cycle(root: &Path) -> Result<Value, String> {
    let mem_dir = paths::ai_memory_dir(root);
    let _ = fs::create_dir_all(&mem_dir);
    let snap_id = create_snapshot(root)?;

    let mut pruned: Vec<String> = Vec::new();
    let mut deduped: usize = 0;

    // 1. 整理 MEMORY.md（只清明显测试探针与完全重复条目，保留所有真实事实与标题）
    let main_file = mem_dir.join("MEMORY.md");
    let mut all_entries: Vec<(String, String)> = Vec::new();
    if let Ok(raw) = fs::read_to_string(&main_file) {
        let mut seen_norm: HashSet<String> = HashSet::new();
        let mut kept: Vec<String> = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some(body) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
                if is_probe_noise(body) {
                    pruned.push(body.to_string());
                    continue;
                }
                let norm = body.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase();
                if !seen_norm.insert(norm) {
                    deduped += 1;
                    continue;
                }
                all_entries.push(("MEMORY.md".to_string(), body.to_string()));
            }
            kept.push(line.to_string());
        }
        if !pruned.is_empty() || deduped > 0 {
            let tmp = main_file.with_extension("md.tmp");
            let next_text = format!("{}\n", kept.join("\n").trim_end());
            fs::write(&tmp, next_text).map_err(|e| format!("写入整理后的 MEMORY.md 失败：{e}"))?;
            fs::rename(&tmp, &main_file).map_err(|e| format!("替换 MEMORY.md 失败：{e}"))?;
        }
    }

    // 2. 读取 pages/*.md 一起做冲突检测
    let pages_dir = mem_dir.join("pages");
    if pages_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&pages_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md") {
                    let fname = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("page.md")
                        .to_string();
                    if let Ok(raw) = fs::read_to_string(&p) {
                        for line in raw.lines() {
                            let trimmed = line.trim();
                            if let Some(body) =
                                trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* "))
                            {
                                all_entries.push((fname.clone(), body.to_string()));
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. 检测新旧冲突覆写（例如旧条目记某功能失败，新条目记已恢复正常）
    let mut failures_by_token: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut resolved_by_token: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (src, body) in &all_entries {
        let tokens = extract_subject_tokens(body);
        if looks_like_resolved(body) {
            for tok in tokens {
                resolved_by_token
                    .entry(tok)
                    .or_default()
                    .push((src.clone(), body.clone()));
            }
        } else if looks_like_failure(body) {
            for tok in tokens {
                failures_by_token
                    .entry(tok)
                    .or_default()
                    .push((src.clone(), body.clone()));
            }
        }
    }

    let mut conflicts: Vec<Value> = Vec::new();
    let mut seen_conflict_pairs: HashSet<(String, String)> = HashSet::new();
    for (tok, res_list) in &resolved_by_token {
        if let Some(fail_list) = failures_by_token.get(tok) {
            for (f_src, f_body) in fail_list {
                for (r_src, r_body) in res_list {
                    if f_body == r_body {
                        continue;
                    }
                    if seen_conflict_pairs.insert((f_body.clone(), r_body.clone())) {
                        conflicts.push(json!({
                            "subject": tok,
                            "oldSource": f_src,
                            "beforeText": f_body,
                            "newSource": r_src,
                            "afterText": r_body,
                            "direction": format!("优先采信关于 {tok} 的最新正常状态，淘汰已过期的故障记录"),
                        }));
                    }
                }
            }
        }
    }

    let summary = json!({
        "ok": true,
        "snapshotId": snap_id,
        "atSecs": now_ms() / 1000,
        "scannedEntries": all_entries.len(),
        "prunedCount": pruned.len(),
        "pruned": pruned,
        "dedupedCount": deduped,
        "conflictCount": conflicts.len(),
        "conflicts": conflicts,
    });
    let _ = fs::write(
        last_dream_path(root),
        serde_json::to_string_pretty(&summary).unwrap_or_else(|_| "{}".to_string()),
    );
    Ok(summary)
}

/// 一键回滚最近一次做梦整理快照。
pub fn rollback_last_dream(root: &Path) -> Result<Value, String> {
    let dir = snapshots_dir(root);
    let mut dirs: Vec<(String, PathBuf)> = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_string();
            Some((name, p))
        })
        .collect();
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((snap_id, snap_path)) = dirs.into_iter().next() else {
        return Err("暂无可回滚的做梦整理快照".to_string());
    };
    let mem_dir = paths::ai_memory_dir(root);
    let _ = fs::create_dir_all(&mem_dir);
    let snap_main = snap_path.join("MEMORY.md");
    let mut restored = 0usize;
    if snap_main.is_file() {
        fs::copy(&snap_main, mem_dir.join("MEMORY.md"))
            .map_err(|e| format!("还原 MEMORY.md 失败：{e}"))?;
        restored += 1;
    }
    let snap_pages = snap_path.join("pages");
    if snap_pages.is_dir() {
        let dst_pages = mem_dir.join("pages");
        let _ = fs::create_dir_all(&dst_pages);
        if let Ok(rd) = fs::read_dir(&snap_pages) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() {
                    if let Some(name) = p.file_name() {
                        if fs::copy(&p, dst_pages.join(name)).is_ok() {
                            restored += 1;
                        }
                    }
                }
            }
        }
    }
    Ok(json!({
        "ok": true,
        "restoredSnapshot": snap_id,
        "restoredFiles": restored,
    }))
}
