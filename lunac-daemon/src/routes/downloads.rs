//! 统一下载中心路由：聚合列表 / 启动多线程下载 / 取消与清理。

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, Response};

pub fn dispatch(root: &Path, method: &str, path: &str, body: &[u8]) -> Response {
    match (method, path) {
        ("GET", "/api/downloads") => list(root),
        ("POST", "/api/downloads/start") => start(root, body),
        ("POST", "/api/downloads/action") => action(body),
        _ => Response::error("404 Not Found", "not_found"),
    }
}

fn list(root: &Path) -> Response {
    match serde_json::to_value(lunac_core::download_hub::list_entries(root)) {
        Ok(downloads) => Response::ok(json!({ "ok": true, "downloads": downloads })),
        Err(error) => Response::error("500 Internal Server Error", error.to_string()),
    }
}

fn start(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let text = |key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let url = text("url").unwrap_or_default();
    if url.is_empty() {
        return Response::error("400 Bad Request", "url is required");
    }
    let filename = text("filename");
    let save_dir = text("saveDir").or_else(|| text("save_dir"));
    let source = text("source").unwrap_or_else(|| "agent".to_string());
    match lunac_core::download_hub::start_download(
        root,
        &url,
        filename.as_deref(),
        save_dir.as_deref(),
        &source,
    ) {
        Ok(id) => Response::ok(json!({ "ok": true, "id": id })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

fn action(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("");
    let action = value.get("action").and_then(Value::as_str).unwrap_or("");
    if action.trim().is_empty() {
        return Response::error("400 Bad Request", "action is required");
    }
    match lunac_core::download_hub::action(id, action) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}
