//! Misc tool routes: dual-track OCR, file convert, memo and plugin console.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::paths;

/// R2：插件宿主运行态只写 `state/apps/plugins/runtime/<id>.json`。
fn plugin_state_path(root: &Path, plugin_id: &str) -> PathBuf {
    paths::plugin_runtime_state_path(root, &safe_id(plugin_id))
}

/// 旧位置只做一次性只读回退；迁移本体在 `migration.rs`。
fn legacy_plugin_state_path(root: &Path, plugin_id: &str) -> PathBuf {
    paths::legacy_module_data_dir(root)
        .join("plugins")
        .join("runtime")
        .join(format!("{}.json", safe_id(plugin_id)))
}

fn safe_id(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' })
        .collect()
}

fn load_plugin_state(root: &Path, plugin_id: &str) -> Value {
    let raw = std::fs::read_to_string(plugin_state_path(root, plugin_id))
        .ok()
        .or_else(|| std::fs::read_to_string(legacy_plugin_state_path(root, plugin_id)).ok());
    match raw.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        Some(Value::Object(map)) => Value::Object(map),
        _ => json!({
            "id": plugin_id,
            "running": false,
            "pid": 0,
            "port": 0,
            "trusted": false,
            "events": [],
            "lastCall": null,
            "lastHttp": null,
            "message": ""
        }),
    }
}

fn save_plugin_state(root: &Path, state: &Value) -> Result<(), String> {
    let id = state.get("id").and_then(Value::as_str).unwrap_or("plugin");
    let path = plugin_state_path(root, id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| error.to_string())
}

fn ocr_mode(lang: &str) -> &'static str {
    let lower = lang.trim().to_ascii_lowercase();
    if lower.starts_with("vision") || lower.starts_with("cloud") {
        "vision"
    } else {
        "winrt"
    }
}

fn ocr_dispatch(root: &Path, method: &str, rest: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("GET", "status") => {
            let status = lunac_core::ocr::status_json(root);
            Response::ok(json!({
                "ok": true,
                "status": serde_json::from_str::<Value>(&status).unwrap_or_else(|_| json!({}))
            }))
        }
        ("POST", "recognize") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let path = value.get("path").and_then(Value::as_str).unwrap_or("");
            if path.trim().is_empty() {
                return Response::error("400 Bad Request", "path is required");
            }
            let lang = value
                .get("mode")
                .or_else(|| value.get("lang"))
                .and_then(Value::as_str)
                .unwrap_or("winrt");
            let started = Instant::now();
            let engine = ocr_mode(lang);
            match lunac_core::ocr::recognize_image(root, path, lang) {
                Ok(lines) => Response::ok(json!({
                    "ok": true,
                    "text": lines.join("\n"),
                    "lines": lines,
                    "engine": engine,
                    "elapsedMs": started.elapsed().as_millis() as u64
                })),
                Err(error) => Response::ok(json!({
                    "ok": false,
                    "text": "",
                    "lines": [],
                    "engine": engine,
                    "elapsedMs": started.elapsed().as_millis() as u64,
                    "error": error
                })),
            }
        }
        // Batch 6（OCR-1）：「截屏识别」。实现一直在 `lunac_core::ocr::capture_screen`
        // 里，但从来没有暴露成路由，前端只能去 invoke 一个不存在的主进程通道，
        // 点下去就是静默失败。这里把那条链路接通：拉起系统截屏浮层，等剪贴板
        // 出现新图片后落盘，返回绝对路径给渲染层继续走 OCR。
        ("POST", "capture") => {
            let timeout_ms = body_json(body)
                .ok()
                .and_then(|value| value.get("timeoutMs").and_then(Value::as_u64))
                .unwrap_or(20_000)
                .clamp(1_000, 60_000);
            let raw = lunac_core::ocr::capture_screen(std::time::Duration::from_millis(timeout_ms));
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({}));
            let path = parsed.get("path").and_then(Value::as_str).unwrap_or("");
            let error = parsed.get("error").and_then(Value::as_str).unwrap_or("");
            Response::ok(json!({
                "ok": !path.trim().is_empty(),
                "path": path,
                "error": error,
            }))
        }
        _ => Response::error("404 Not Found", "unknown OCR action"),
    }
}

fn convert_dispatch(method: &str, rest: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("POST", "plan") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(path) = value.get("path").and_then(Value::as_str) else {
                return Response::error("400 Bad Request", "path is required");
            };
            let plan = lunac_core::convert::plan(path);
            match serde_json::to_value(plan) {
                Ok(plan) => Response::ok(json!({ "ok": true, "plan": plan })),
                Err(error) => Response::error("500 Internal Server Error", error.to_string()),
            }
        }
        ("POST", "run") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let path = value.get("path").and_then(Value::as_str).unwrap_or("");
            let target = value.get("target").and_then(Value::as_str).unwrap_or("");
            let out_dir = value.get("outDir").and_then(Value::as_str).unwrap_or("");
            match lunac_core::convert::run(path, target, out_dir) {
                Ok(output) => Response::ok(json!({ "ok": true, "output": output })),
                Err(error) => Response::ok(json!({ "ok": false, "error": error })),
            }
        }
        _ => Response::error("404 Not Found", "unknown convert action"),
    }
}

fn memo_dispatch(root: &Path, method: &str, rest: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("GET", "") => {
            let entries: Value =
                serde_json::from_str(&lunac_core::memo::load_json(root)).unwrap_or_else(|_| json!([]));
            Response::ok(json!({ "ok": true, "entries": entries }))
        }
        ("POST", "") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            match lunac_core::memo::save_json(root, &value) {
                Ok(()) => Response::ok(json!({ "ok": true })),
                Err(error) => Response::error("400 Bad Request", error),
            }
        }
        ("POST", "upsert") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            match lunac_core::memo::upsert(root, &value) {
                Ok(()) => Response::ok(json!({ "ok": true })),
                Err(error) => Response::error("400 Bad Request", error),
            }
        }
        ("POST", "delete") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let id = value.get("id").and_then(Value::as_str).unwrap_or("");
            match lunac_core::memo::delete(root, id) {
                Ok(()) => Response::ok(json!({ "ok": true })),
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ("POST", "clear") => match lunac_core::memo::clear(root) {
            Ok(()) => Response::ok(json!({ "ok": true })),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        _ => Response::error("404 Not Found", "unknown memo action"),
    }
}

fn plugin_dispatch(root: &Path, method: &str, rest: &str, body: &[u8]) -> Response {
    let mut parts = rest.split('/');
    let action = parts.next().unwrap_or("");
    let plugin_id = parts.next().unwrap_or("");
    if plugin_id.is_empty() {
        return Response::error("400 Bad Request", "plugin id is required");
    }
    match (method, action) {
        ("GET", "status") => Response::ok(json!({
            "ok": true,
            "status": load_plugin_state(root, plugin_id)
        })),
        ("POST", "start") => {
            let mut state = load_plugin_state(root, plugin_id);
            state["running"] = json!(true);
            state["trusted"] = json!(true);
            if let Err(error) = save_plugin_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "status": state }))
        }
        ("POST", "stop") => {
            let mut state = load_plugin_state(root, plugin_id);
            state["running"] = json!(false);
            state["pid"] = json!(0);
            if let Err(error) = save_plugin_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "status": state }))
        }
        ("POST", "call") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let mut state = load_plugin_state(root, plugin_id);
            state["lastCall"] = value.clone();
            push_event(&mut state, json!({ "type": "call", "payload": value }));
            if let Err(error) = save_plugin_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "result": null }))
        }
        ("POST", "http") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let mut state = load_plugin_state(root, plugin_id);
            state["lastHttp"] = value.clone();
            push_event(&mut state, json!({ "type": "http", "payload": value }));
            if let Err(error) = save_plugin_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "status": 200, "body": "" }))
        }
        ("GET", "events") => {
            let state = load_plugin_state(root, plugin_id);
            let cursor = query_param(rest, "cursor")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            let events = state["events"].as_array().cloned().unwrap_or_default();
            let events = events.iter().skip(cursor).cloned().collect::<Vec<_>>();
            Response::ok(json!({ "ok": true, "events": events, "cursor": cursor + events.len() }))
        }
        _ => Response::error("404 Not Found", "unknown plugin console action"),
    }
}

fn push_event(state: &mut Value, event: Value) {
    let Some(events) = state.get_mut("events").and_then(Value::as_array_mut) else {
        return;
    };
    events.push(event);
    while events.len() > 200 {
        events.remove(0);
    }
}

pub fn dispatch(root: &Path, method: &str, rest: &str, _target: &str, body: &[u8]) -> Response {
    if let Some(rest) = rest.strip_prefix("ocr/") {
        return ocr_dispatch(root, method, rest, body);
    }
    if let Some(rest) = rest.strip_prefix("convert/") {
        return convert_dispatch(method, rest, body);
    }
    if let Some(rest) = rest.strip_prefix("memo") {
        return memo_dispatch(root, method, rest.trim_start_matches('/'), body);
    }
    if let Some(rest) = rest.strip_prefix("plugin-console/") {
        return plugin_dispatch(root, method, rest, body);
    }
    Response::error("404 Not Found", "unknown tools action")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-tools-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn memo_upsert_list_delete_clear() {
        let root = temp_root("memo");
        let response = dispatch(
            &root,
            "POST",
            "memo/upsert",
            "",
            br##"{"id":"m1","text":"hello","tag":"#proj","images":[],"ts":1}"##,
        );
        assert_eq!(response.status, "200 OK");
        let response = dispatch(&root, "GET", "memo", "", b"");
        assert!(response.body.contains("hello"));
        dispatch(&root, "POST", "memo/delete", "", br#"{"id":"m1"}"#);
        let response = dispatch(&root, "GET", "memo", "", b"");
        assert!(!response.body.contains("hello"));
        dispatch(&root, "POST", "memo/clear", "", b"{}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn convert_plan_reports_image_targets() {
        let response = dispatch(
            &root_placeholder(),
            "POST",
            "convert/plan",
            "",
            br#"{"path":"D:/p/a.png"}"#,
        );
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("image"));
        assert!(response.body.contains("webp"));
    }

    #[test]
    fn plugin_console_start_stop_and_events() {
        let root = temp_root("plugin");
        let response = dispatch(&root, "POST", "plugin-console/start/demo", "", b"{}");
        assert!(response.body.contains("\"running\":true"));
        dispatch(
            &root,
            "POST",
            "plugin-console/call/demo",
            "",
            br#"{"method":"ping","params":{}}"#,
        );
        let response = dispatch(&root, "GET", "plugin-console/events/demo", "", b"");
        assert!(response.body.contains("ping"));
        let response = dispatch(&root, "POST", "plugin-console/stop/demo", "", b"{}");
        assert!(response.body.contains("\"running\":false"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ocr_status_is_json() {
        let root = temp_root("ocr");
        let response = dispatch(&root, "GET", "ocr/status", "", b"");
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("installed"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn root_placeholder() -> PathBuf {
        PathBuf::from(".")
    }
}
