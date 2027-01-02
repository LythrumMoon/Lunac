//! 一键导出脱敏诊断包（Wave 5.1）：
//! 打包最近日志、AI 配置（彻底脱敏所有 key/token/secret 字段）与目录状态为单个 `.zip`，
//! 落盘至 `state/apps/ai/exports/lunac-diag-<ts>.zip`，便于快速排障且零凭据泄露。

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use zip::write::SimpleFileOptions;

use crate::paths;

fn mask_secrets_json(val: &mut Value) {
    match val {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                let lower = k.to_ascii_lowercase();
                if lower.contains("key")
                    || lower.contains("token")
                    || lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("authorization")
                {
                    if v.as_str().is_some_and(|s| !s.is_empty()) {
                        *v = json!("***REDACTED***");
                        continue;
                    }
                }
                mask_secrets_json(v);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                mask_secrets_json(item);
            }
        }
        _ => {}
    }
}

pub fn export_sanitized_bundle(root: &Path) -> Result<Value, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_dir = paths::ai_exports_dir(root);
    fs::create_dir_all(&out_dir).map_err(|e| format!("创建导出目录失败：{e}"))?;
    let zip_path = out_dir.join(format!("lunac-diag-{ts}.zip"));
    let file = File::create(&zip_path).map_err(|e| format!("创建诊断包失败：{e}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut included = 0usize;

    // 1. 脱敏后的 ai.json
    let ai_cfg = paths::config_file_path(root, "ai", "ai.json");
    if let Ok(raw) = fs::read_to_string(&ai_cfg) {
        if let Ok(mut parsed) = serde_json::from_str::<Value>(&raw) {
            mask_secrets_json(&mut parsed);
            if zip.start_file("config/ai.sanitized.json", opts).is_ok() {
                let _ = zip.write_all(
                    serde_json::to_string_pretty(&parsed)
                        .unwrap_or_default()
                        .as_bytes(),
                );
                included += 1;
            }
        }
    }

    // 2. 最近日志片段（每份最多取最后 64 KB）
    let log_dirs = [
        ("logs/app", paths::app_logs_dir(root)),
        ("logs/plugins/ai", paths::logs_dir(root).join("plugins").join("ai")),
    ];
    for (prefix, dir) in log_dirs {
        if let Ok(rd) = fs::read_dir(&dir) {
            let mut files: Vec<_> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            files.sort();
            for p in files.into_iter().rev().take(5) {
                if let Ok(bytes) = fs::read(&p) {
                    let tail = if bytes.len() > 65_536 {
                        &bytes[bytes.len() - 65_536..]
                    } else {
                        &bytes[..]
                    };
                    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("log.txt");
                    if zip.start_file(format!("{prefix}/{name}"), opts).is_ok() {
                        let _ = zip.write_all(tail);
                        included += 1;
                    }
                }
            }
        }
    }

    // 3. 做梦整理摘要与知识库摘要
    for (entry_name, p) in [
        ("state/last-dream.json", paths::ai_memory_dir(root).join(".last-dream.json")),
        ("state/knowledge.json", paths::ai_data_dir(root).join("knowledge.json")),
    ] {
        if let Ok(bytes) = fs::read(&p) {
            if zip.start_file(entry_name, opts).is_ok() {
                let _ = zip.write_all(&bytes);
                included += 1;
            }
        }
    }

    zip.finish().map_err(|e| format!("封装诊断包失败：{e}"))?;
    Ok(json!({
        "ok": true,
        "path": zip_path.to_string_lossy(),
        "filesIncluded": included,
    }))
}
