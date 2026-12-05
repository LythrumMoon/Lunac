//! Core launcher endpoints: search, launch, recency, clipboard, system catalog
//! and workspace selection.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, Response};
use lunac_core::{chat_settings, clipboard, paths, settings, system_catalog};
use lunac_indexer::app_indexer;

pub fn search(_root: &Path, query: &str) -> Response {
    let apps: Vec<Value> = app_indexer::search_apps(query, 12)
        .into_iter()
        .map(|app| {
            json!({
                "name": app.name,
                "path": app.path,
                "icon": app.icon,
                "source": app.source,
            })
        })
        .collect();
    let catalog: Vec<Value> = system_catalog::search(query)
        .into_iter()
        .map(|item| {
            json!({
                "id": item.id,
                "kind": item.kind,
                "icon": item.icon,
                "titleZh": item.title_zh,
                "titleEn": item.title_en,
                "target": item.target,
                "danger": item.danger,
                "elevatable": item.elevatable,
                "keywords": item.keywords,
            })
        })
        .collect();
    let web_url = if query.trim().is_empty() {
        settings::home_url().to_string()
    } else {
        settings::search_url(query)
    };
    Response::ok(json!({
        "ok": true,
        "query": query,
        "engine": settings::current(),
        "web": { "title": settings::current_display(), "url": web_url },
        "apps": apps,
        "system": catalog,
    }))
}

pub fn recency(root: &Path) -> Response {
    let raw = std::fs::read_to_string(paths::recency_path(root)).unwrap_or_else(|_| "{}".into());
    let entries: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    Response::ok(json!({ "ok": true, "entries": entries }))
}

pub fn clipboard() -> Response {
    Response::ok(json!({
        "ok": true,
        "text": clipboard::text(),
        "files": clipboard::file_paths(),
        "images": clipboard::image_files(),
    }))
}

pub fn system_catalog(query: &str) -> Response {
    let items: Vec<Value> = system_catalog::search(query)
        .into_iter()
        .map(|item| {
            json!({
                "id": item.id,
                "kind": item.kind,
                "icon": item.icon,
                "titleZh": item.title_zh,
                "titleEn": item.title_en,
                "target": item.target,
                "danger": item.danger,
                "elevatable": item.elevatable,
                "keywords": item.keywords,
            })
        })
        .collect();
    Response::ok(json!({ "ok": true, "items": items }))
}

pub fn launch(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(path) = value.get("path").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "path is required");
    };
    if path.is_empty() {
        return Response::error("400 Bad Request", "path is empty");
    }
    match app_indexer::launch_app(path) {
        Ok(()) => Response::ok(json!({ "ok": true, "path": path })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn workspace(root: &Path) -> Response {
    let prefs = chat_settings::load(root);
    let (path, locked) = chat_settings::resolve_workspace(root, &prefs);
    Response::ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "locked": locked,
    }))
}

pub fn workspace_pick() -> Response {
    if std::env::var("LUNAC_DAEMON_INTERACTIVE").ok().as_deref() != Some("1") {
        return Response::error(
            "409 Conflict",
            "interactive workspace picker is owned by the desktop shell; set LUNAC_DAEMON_INTERACTIVE=1 to let the daemon open it",
        );
    }
    let picked = lunac_core::convert::pick_dir_with_title("选择工作区目录");
    if picked.trim().is_empty() {
        Response::ok(json!({ "ok": false, "path": "", "error": "cancelled" }))
    } else {
        Response::ok(json!({ "ok": true, "path": picked, "error": "" }))
    }
}
