//! Core launcher endpoints: search, launch, recency, clipboard, system catalog
//! and workspace selection.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::{chat_settings, clipboard, paths, recency, settings, system_catalog};
use lunac_indexer::{app_indexer, file_indexer};

pub fn search(_root: &Path, query: &str) -> Response {
    let trimmed = query.trim();
    let entries = if trimmed.is_empty() {
        app_indexer::apps().into_iter().take(12).collect::<Vec<_>>()
    } else {
        app_indexer::search_apps(query, 12)
    };
    let apps: Vec<Value> = entries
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

pub fn clipboard(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "text": clipboard::text(),
        "files": clipboard::file_paths(),
        "images": clipboard::staged_image_files(root),
    }))
}

static ICON_CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();

/// Shell icon for one path, returned as a PNG data URL. Extracting an icon hits
/// GDI and is serialized inside the indexer, so successful and failed lookups
/// are cached for the process lifetime.
pub fn icon(path: &str) -> Response {
    let key = path.trim();
    if key.is_empty() {
        return Response::error("400 Bad Request", "path is required");
    }
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(value) = cache.lock().ok().and_then(|map| map.get(key).cloned()) {
        return Response::ok(json!({ "ok": value.is_some(), "icon": value }));
    }
    let extracted = lunac_indexer::icon::extract_icon_base64(key);
    if let Ok(mut map) = cache.lock() {
        map.insert(key.to_string(), extracted.clone());
    }
    Response::ok(json!({ "ok": extracted.is_some(), "icon": extracted }))
}

/// Detailed-search file hits (name search over the file index).
pub fn files(query: &str, kind: &str, limit: usize) -> Response {
    let kind_filter = if kind.trim().is_empty() { None } else { Some(kind.trim()) };
    let items: Vec<Value> = file_indexer::search(query.trim(), kind_filter, limit.clamp(1, 200))
        .into_iter()
        .map(|hit| {
            json!({
                "id": format!("file:{}", hit.path),
                "title": hit.name,
                "subtitle": hit.path,
                "path": hit.path,
                "kind": "file",
                "fileKind": hit.kind,
            })
        })
        .collect();
    Response::ok(json!({ "ok": true, "items": items }))
}

pub fn recency_remove(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "id is required");
    };
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is empty");
    }
    recency::remove(id);
    Response::ok(json!({ "ok": true, "id": id }))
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
    let recent_id = value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    match app_indexer::launch_app(path) {
        Ok(()) => {
            // Keep the launcher's recency table in sync with what the user
            // actually opened (the Flutter path used to own this via FFI).
            let key = recent_id.unwrap_or_else(|| format!("app:{path}"));
            recency::record(&key);
            Response::ok(json!({ "ok": true, "path": path, "id": key }))
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// Home directory without pulling in a platform crate.
fn home_dir() -> std::path::PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
}

fn expand_home(raw: &str) -> std::path::PathBuf {
    let home = home_dir();
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home;
    }
    for prefix in ["~/", "~\\"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return home.join(rest);
        }
    }
    std::path::PathBuf::from(trimmed)
}

/// Directory listing for the chat file picker (`/api/core/fs/list?path=...`).
///
/// An empty path starts at the active chat workspace; `~` expands to the user
/// home. The response carries the parent path and a few quick locations so the
/// renderer never has to guess platform paths.
pub fn fs_list(root: &Path, target: &str) -> Response {
    let requested = query_param(target, "path").unwrap_or_default();
    let explicit = !requested.trim().is_empty();
    let prefs = chat_settings::load(root);
    let (workspace, _) = chat_settings::resolve_workspace(root, &prefs);
    let start = if explicit {
        expand_home(&requested)
    } else {
        workspace.clone()
    };
    let mut dir = start.canonicalize().unwrap_or(start);
    if !dir.is_dir() && !explicit {
        // The configured workspace may not have been created yet; the picker
        // still needs a usable starting point, so fall back to the home dir.
        let home = home_dir();
        if home.is_dir() {
            dir = home;
        }
    }
    if !dir.is_dir() {
        return Response::error(
            "400 Bad Request",
            format!("不是可读取的目录：{}", dir.display()),
        );
    }
    let read = match std::fs::read_dir(&dir) {
        Ok(read) => read,
        Err(error) => {
            return Response::error(
                "400 Bad Request",
                format!("读取目录失败（{}）：{error}", dir.display()),
            )
        }
    };
    let mut entries: Vec<Value> = Vec::new();
    for entry in read.flatten().take(2_000) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() {
            continue;
        }
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        entries.push(json!({
            "name": name,
            "path": path.to_string_lossy(),
            "isDir": is_dir,
            "size": meta.and_then(|m| if m.is_file() { Some(m.len()) } else { None }),
        }));
    }
    entries.sort_by(|a, b| {
        let a_dir = a.get("isDir").and_then(Value::as_bool).unwrap_or(false);
        let b_dir = b.get("isDir").and_then(Value::as_bool).unwrap_or(false);
        b_dir.cmp(&a_dir).then_with(|| {
            let a_name = a.get("name").and_then(Value::as_str).unwrap_or("");
            let b_name = b.get("name").and_then(Value::as_str).unwrap_or("");
            a_name.to_lowercase().cmp(&b_name.to_lowercase())
        })
    });
    entries.truncate(500);

    let home = home_dir();
    let mut quick: Vec<Value> = Vec::new();
    let mut push_quick = |label: &str, path: &Path| {
        if path.is_dir() && !quick.iter().any(|item| item.get("path").and_then(Value::as_str) == Some(path.to_string_lossy().as_ref())) {
            quick.push(json!({ "label": label, "path": path.to_string_lossy() }));
        }
    };
    push_quick("工作区", &workspace);
    push_quick("主目录", &home);
    push_quick("桌面", &home.join("Desktop"));
    push_quick("文档", &home.join("Documents"));
    push_quick("下载", &home.join("Downloads"));

    Response::ok(json!({
        "ok": true,
        "path": dir.to_string_lossy(),
        "parent": dir.parent().map(|p| p.to_string_lossy().to_string()),
        "entries": entries,
        "quick": quick,
    }))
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
