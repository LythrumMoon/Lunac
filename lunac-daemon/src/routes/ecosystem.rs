//! Cross-plugin ecosystem orchestration gateway (`/api/ecosystem/*`).
//!
//! Lets the AI assistant, slash workflows, and desktop workbench orchestrate
//! sibling Lunac plugins (`music`, `tuning`, `pet`, `downloads`) through one
//! uniform loopback JSON endpoint without duplicating plugin logic.

use std::path::Path;

use serde_json::{json, Value};

use super::{downloads, music, pet, tuning, Response};

pub fn dispatch(root: &Path, method: &str, rest: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("POST", "action") => execute_action(root, body),
        ("GET", "digest") => desktop_digest(root),
        _ => Response::error("404 Not Found", "unknown ecosystem action"),
    }
}

fn execute_action(root: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let target = payload
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let args = payload.get("args").cloned().unwrap_or_else(|| json!({}));

    match target.as_str() {
        "music" => match action.as_str() {
            "status" => music::dispatch(root, "GET", "player-status", "", b""),
            "play" | "pause" | "toggle" | "next" | "prev" => {
                let b = json!({ "action": action }).to_string();
                music::dispatch(root, "POST", "control", "", b.as_bytes())
            }
            _ => Response::error("400 Bad Request", format!("unsupported music action: {action}")),
        },
        "tuning" => match action.as_str() {
            "status" => tuning::dispatch(root, "GET", "state", "", b""),
            "preset" | "enable" | "disable" => {
                let b = args.to_string();
                tuning::dispatch(root, "POST", "state", "", b.as_bytes())
            }
            _ => Response::error("400 Bad Request", format!("unsupported tuning action: {action}")),
        },
        "pet" => match action.as_str() {
            "say" => {
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("任务已完成，来看看结果吧。");
                let b = json!({ "text": text, "kind": "ecosystem" }).to_string();
                pet::dispatch(root, "POST", "proactive/test", "", b.as_bytes())
            }
            "status" => pet::dispatch(root, "GET", "status", "", b""),
            _ => Response::error("400 Bad Request", format!("unsupported pet action: {action}")),
        },
        "downloads" => downloads::dispatch(root, "GET", "/api/downloads", b""),
        _ => Response::error("400 Bad Request", format!("unknown ecosystem target: {target}")),
    }
}

/// Low-power desktop digest for proactive Watchers & Dynamic Welcome Workbench.
fn desktop_digest(root: &Path) -> Response {
    let entries = lunac_core::download_hub::list_entries(root);
    let recent_downloads: Vec<Value> = entries
        .into_iter()
        .take(5)
        .map(|item| {
            json!({
                "id": item.id,
                "filename": item.filename,
                "savePath": item.save_path,
                "state": item.state,
                "source": item.source,
                "updatedAt": item.updated_at,
            })
        })
        .collect();
    let voice_status: Value =
        serde_json::from_str(&lunac_core::pet_voice::status_json(root)).unwrap_or(Value::Null);
    Response::ok(json!({
        "ok": true,
        "recentDownloads": recent_downloads,
        "voiceReady": voice_status.get("assetsReady").and_then(Value::as_bool).unwrap_or(false),
    }))
}
