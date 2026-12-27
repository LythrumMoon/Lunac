//! Core launcher endpoints: search, launch, recency, clipboard, system catalog
//! and workspace selection.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::{
    chat_settings, clipboard, crash, lsp_pool, mcp_bridge, paths, policy, recency, sandbox,
    semantic_index, settings, system_catalog,
};
use lunac_indexer::{app_indexer, file_indexer};

/// Brief (launcher) search returns at most this many app rows.
const BRIEF_SEARCH_LIMIT: usize = 12;
/// How many file-index hits to look at when topping up the brief list with
/// `.exe` executables. Much larger than the row limit because most hits are
/// filtered out (non-`.exe`, duplicates).
const BRIEF_EXE_SCAN_LIMIT: usize = 24;

/// Append `.exe` executables from the file index to the brief-search rows.
///
/// Start Menu shortcuts (`.lnk`) and custom apps are already in `entries` and
/// always win: hits are deduplicated by lowercase path *and* lowercase stem name,
/// so a Start Menu `.lnk` named `Code` shadows `Code.exe` from the file index.
/// Only `.exe` paths are accepted — the file index also reports `.bat`, `.msi`
/// and `.txt` neighbours, which are not apps in the brief list. The display
/// `name` drops the `.exe` suffix, matching how `.lnk` entries drop `.lnk`.
/// Appends until `entries.len() == limit`.
fn merge_brief_exe_hits(
    entries: &mut Vec<app_indexer::AppEntry>,
    hits: Vec<file_indexer::FileHit>,
    limit: usize,
) {
    if entries.len() >= limit {
        return;
    }
    let mut paths: HashSet<String> = entries.iter().map(|e| e.path.to_lowercase()).collect();
    let mut stems: HashSet<String> = entries.iter().map(|e| e.name.to_lowercase()).collect();
    for hit in hits {
        if entries.len() >= limit {
            break;
        }
        let path_lower = hit.path.to_lowercase();
        if !path_lower.ends_with(".exe") || paths.contains(&path_lower) {
            continue;
        }
        let display_name = if hit.name.to_lowercase().ends_with(".exe") && hit.name.len() > 4 {
            hit.name[..hit.name.len() - 4].to_string()
        } else {
            hit.name.clone()
        };
        let stem_lower = display_name.to_lowercase();
        if stems.contains(&stem_lower) {
            continue;
        }
        paths.insert(path_lower);
        stems.insert(stem_lower);
        entries.push(app_indexer::AppEntry {
            name: display_name,
            path: hit.path,
            icon: None,
            source: "file_index".into(),
        });
    }
}

pub fn search(_root: &Path, query: &str) -> Response {
    let trimmed = query.trim();
    let mut entries = if trimmed.is_empty() {
        app_indexer::apps()
            .into_iter()
            .take(BRIEF_SEARCH_LIMIT)
            .collect::<Vec<_>>()
    } else {
        // Start Menu `.lnk` + custom registered apps first (v2 parity)…
        app_indexer::search_apps(trimmed, BRIEF_SEARCH_LIMIT)
    };
    if !trimmed.is_empty() && entries.len() < BRIEF_SEARCH_LIMIT {
        // …then top up with `.exe` executables found by the file index.
        merge_brief_exe_hits(
            &mut entries,
            file_indexer::search(trimmed, Some("program"), BRIEF_EXE_SCAN_LIMIT),
            BRIEF_SEARCH_LIMIT,
        );
    }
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

/// Only positive results are cached. A miss is often transient (a shortcut or
/// target that was just created, a drive that is not mounted yet), so caching
/// `None` for the process lifetime would freeze that row on a blank icon even
/// after the file shows up.
fn remember_icon(cache: &Mutex<HashMap<String, Option<String>>>, key: &str, icon: &Option<String>) {
    if let Some(value) = icon {
        if let Ok(mut map) = cache.lock() {
            map.insert(key.to_string(), Some(value.clone()));
        }
    }
}

/// Shell icon for one path, returned as a PNG data URL. Extracting an icon hits
/// GDI and is serialized inside the indexer, so successful lookups are cached
/// for the process lifetime. Misses are re-extracted on the next request so
/// newly created shortcuts and transient failures recover.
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
    remember_icon(cache, key, &extracted);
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
    let key = recent_id.unwrap_or_else(|| format!("app:{path}"));
    recency::record(&key);
    let path_owned = path.to_string();
    // 非阻塞后台派发启动，避免 Windows ShellExecuteW 卡住 HTTP 返回导致前端收窗卡顿。
    std::thread::spawn(move || {
        if let Err(error) = app_indexer::launch_app(&path_owned) {
            lunac_core::log::warn(format!("[core/launch] 启动失败 {path_owned}: {error}"));
        }
    });
    Response::ok(json!({ "ok": true, "path": path, "id": key }))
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

/// Strip the Windows verbatim prefix from a path before putting it in JSON.
///
/// `canonicalize` yields `\\?\C:\...` (and `\\?\UNC\server\share` for network
/// paths) on Windows. Those prefixes are meaningless to the renderer and break
/// comparisons with user supplied paths, so responses always use the plain
/// display form.
pub fn clean_display_path(path: &Path) -> String {
    clean_display_text(&path.to_string_lossy())
}

fn clean_display_text(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if let Some(prefix) = rest.get(..4) {
            if prefix.eq_ignore_ascii_case("UNC\\") {
                return format!(r"\\{}", &rest[4..]);
            }
        }
        return rest.to_string();
    }
    raw.to_string()
}

fn is_permission_denied(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        // Windows SYSTEM/ACL protected folders surface as ERROR_ACCESS_DENIED.
        if error.raw_os_error() == Some(5) {
            return true;
        }
    }
    false
}

fn body_path_list(value: &Value, key: &str) -> Result<Vec<PathBuf>, String> {
    let Some(raw) = value.get(key).and_then(Value::as_array) else {
        return Err(format!("{key} 必须是路径数组"));
    };
    if raw.is_empty() {
        return Err(format!("{key} 不能为空"));
    }
    let mut paths = Vec::with_capacity(raw.len());
    for item in raw {
        let Some(text) = item.as_str() else {
            return Err(format!("{key} 必须全部是字符串路径"));
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(format!("{key} 不能包含空路径"));
        }
        paths.push(expand_home(trimmed));
    }
    Ok(paths)
}

fn body_dest_dir(value: &Value) -> Result<PathBuf, String> {
    let raw = value
        .get("destDir")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return Err("destDir is required".to_string());
    }
    let dir = expand_home(raw);
    if !dir.is_dir() {
        return Err(format!(
            "目标目录不存在或不可访问：{}",
            clean_display_path(&dir)
        ));
    }
    Ok(dir)
}

/// Pick a destination name that does not collide with an existing child.
///
/// The familiar Explorer wording is kept: `stem - 副本.ext`, then
/// `stem - 副本 (2).ext` and so on.
fn unique_destination(dest_dir: &Path, file_name: &OsStr) -> PathBuf {
    let first = dest_dir.join(file_name);
    if !first.exists() {
        return first;
    }
    let name = Path::new(file_name);
    let stem = name
        .file_stem()
        .map(OsStr::to_os_string)
        .unwrap_or_else(|| file_name.to_os_string());
    let extension = name.extension().map(OsStr::to_os_string);
    for index in 1..=10_000u32 {
        let mut candidate_name = stem.clone();
        if index == 1 {
            candidate_name.push(" - 副本");
        } else {
            candidate_name.push(format!(" - 副本 ({index})"));
        }
        if let Some(extension) = extension.as_ref() {
            candidate_name.push(".");
            candidate_name.push(extension);
        }
        let candidate = dest_dir.join(&candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

fn copy_path(source: &Path, dest: &Path) -> std::io::Result<()> {
    if std::fs::metadata(source)?.is_dir() {
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_path(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(source, dest).map(|_| ())
    }
}

fn move_path(source: &Path, dest: &Path) -> std::io::Result<()> {
    if std::fs::rename(source, dest).is_ok() {
        return Ok(());
    }
    // Cross-volume moves cannot be renamed; copy then remove the source.
    let is_dir = std::fs::metadata(source)?.is_dir();
    copy_path(source, dest)?;
    if is_dir {
        std::fs::remove_dir_all(source)
    } else {
        std::fs::remove_file(source)
    }
}

fn delete_path(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn has_normal_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::Normal(_)))
}

/// Refuse drive roots, UNC share roots and empty paths for destructive calls.
fn is_protected_path(path: &Path) -> bool {
    if path.as_os_str().is_empty() || !has_normal_component(path) {
        return true;
    }
    path.canonicalize()
        .map(|canonical| !has_normal_component(&canonical))
        .unwrap_or(false)
}

fn dest_inside_source(source: &Path, dest_dir: &Path) -> bool {
    let Ok(source) = source.canonicalize() else {
        return false;
    };
    let Ok(dest_dir) = dest_dir.canonicalize() else {
        return false;
    };
    dest_dir == source || dest_dir.starts_with(&source)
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
            format!("不是可读取的目录：{}", clean_display_path(&dir)),
        );
    }
    let read = match std::fs::read_dir(&dir) {
        Ok(read) => read,
        Err(error) => {
            if is_permission_denied(&error) {
                return Response::json(
                    "403 Forbidden",
                    json!({
                        "ok": false,
                        "code": "PERMISSION_DENIED",
                        "path": clean_display_path(&dir),
                        "error": "该目录受 Windows 系统权限保护，无法直接浏览。可切换为系统资源选择器打开。",
                    }),
                );
            }
            return Response::error(
                "400 Bad Request",
                format!("读取目录失败（{}）：{error}", clean_display_path(&dir)),
            );
        }
    };
    let mut entries: Vec<Value> = Vec::new();
    for entry in read.flatten().take(2_000) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() {
            continue;
        }
        // A child that cannot be stat'd must not break the whole listing.
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta
            .as_ref()
            .and_then(|m| if m.is_file() { Some(m.len()) } else { None });
        let modified_ms = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as u64);
        entries.push(json!({
            "name": name,
            "path": clean_display_path(&path),
            "isDir": is_dir,
            "size": size,
            "modifiedMs": modified_ms,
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
        let display = clean_display_path(path);
        if path.is_dir()
            && !quick
                .iter()
                .any(|item| item.get("path").and_then(Value::as_str) == Some(display.as_str()))
        {
            quick.push(json!({ "label": label, "path": display }));
        }
    };
    push_quick("工作区", &workspace);
    push_quick("主目录", &home);
    push_quick("桌面", &home.join("Desktop"));
    push_quick("文档", &home.join("Documents"));
    push_quick("下载", &home.join("Downloads"));

    Response::ok(json!({
        "ok": true,
        "path": clean_display_path(&dir),
        "parent": dir.parent().map(clean_display_path),
        "entries": entries,
        "quick": quick,
    }))
}

/// Open a file or folder with the Windows shell.
pub fn fs_open(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(raw) = value.get("path").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "path is required");
    };
    if raw.is_empty() {
        return Response::error("400 Bad Request", "path is empty");
    }
    let path = expand_home(raw);
    if !path.exists() {
        return Response::error(
            "400 Bad Request",
            format!("路径不存在：{}", clean_display_path(&path)),
        );
    }
    let display = clean_display_path(&path);
    #[cfg(windows)]
    {
        // explorer.exe is the shell itself: it owns its window, so no
        // CREATE_NO_WINDOW here.
        match Command::new("explorer.exe").arg(&display).spawn() {
            Ok(_) => Response::ok(json!({ "ok": true, "path": display })),
            Err(error) => {
                Response::error("500 Internal Server Error", format!("打开失败：{error}"))
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = display;
        Response::error("500 Internal Server Error", "打开功能仅支持 Windows")
    }
}

/// 组装 `explorer.exe` 的「定位并选中该项」参数：`/select,"<反斜杠路径>"`。
///
/// 为什么必须自己拼引号再走 `raw_arg`（2026-12 拍板）：`explorer.exe` 的参数解析不是
/// 标准 CRT 规则 —— `/select,` 必须**留在引号外面**、路径本身进双引号。之前直接
/// `.arg(format!("/select,{display}"))`，Rust 会给整串再套一层引号，于是带空格 / 中文 /
/// `+` 号的路径（如 `E:\Live2dbase\单独模型+UI\狐仙 完整版\...`）解析失败，资源管理器
/// 把窗口开在**「文档（Documents）」**而不是目标目录。
pub fn format_explorer_select_arg(path: &Path) -> String {
    let win_path = path.to_string_lossy().replace('/', "\\");
    format!("/select,\"{win_path}\"")
}

/// Reveal a file or folder in Windows Explorer with the item selected.
pub fn fs_reveal(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(raw) = value.get("path").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "path is required");
    };
    if raw.is_empty() {
        return Response::error("400 Bad Request", "path is empty");
    }
    let path = expand_home(raw);
    if !path.exists() {
        return Response::error(
            "400 Bad Request",
            format!("路径不存在：{}", clean_display_path(&path)),
        );
    }
    let display = clean_display_path(&path);
    #[cfg(windows)]
    {
        // `/select,` 在引号外、路径进双引号 ⇒ 走 raw_arg（`arg` 会再包一层引号）。
        use std::os::windows::process::CommandExt;
        match Command::new("explorer.exe")
            .raw_arg(format_explorer_select_arg(&path))
            .spawn()
        {
            Ok(_) => Response::ok(json!({ "ok": true, "path": display })),
            Err(error) => Response::error(
                "500 Internal Server Error",
                format!("打开资源管理器失败：{error}"),
            ),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = display;
        Response::error("500 Internal Server Error", "定位功能仅支持 Windows")
    }
}

/// Copy files or directories into a destination directory without overwriting.
pub fn fs_copy(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let sources = match body_path_list(&value, "sources") {
        Ok(paths) => paths,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let dest_dir = match body_dest_dir(&value) {
        Ok(dir) => dir,
        Err(error) => return Response::error("400 Bad Request", error),
    };

    let mut copied = Vec::new();
    for source in &sources {
        if !source.exists() {
            return Response::error(
                "400 Bad Request",
                format!("源路径不存在：{}", clean_display_path(source)),
            );
        }
        if source.is_dir() && dest_inside_source(source, &dest_dir) {
            return Response::error(
                "400 Bad Request",
                format!("不能把目录复制到它自身内部：{}", clean_display_path(source)),
            );
        }
        let Some(name) = source.file_name() else {
            return Response::error(
                "400 Bad Request",
                format!("无法识别源路径名称：{}", clean_display_path(source)),
            );
        };
        let dest = unique_destination(&dest_dir, name);
        if let Err(error) = copy_path(source, &dest) {
            return Response::error(
                "500 Internal Server Error",
                format!("复制失败（{}）：{error}", clean_display_path(source)),
            );
        }
        copied.push(clean_display_path(&dest));
    }
    Response::ok(json!({ "ok": true, "copied": copied }))
}

/// Move files or directories into a destination directory without overwriting.
pub fn fs_move(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let sources = match body_path_list(&value, "sources") {
        Ok(paths) => paths,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let dest_dir = match body_dest_dir(&value) {
        Ok(dir) => dir,
        Err(error) => return Response::error("400 Bad Request", error),
    };

    let mut moved = Vec::new();
    for source in &sources {
        if !source.exists() {
            return Response::error(
                "400 Bad Request",
                format!("源路径不存在：{}", clean_display_path(source)),
            );
        }
        if source.is_dir() && dest_inside_source(source, &dest_dir) {
            return Response::error(
                "400 Bad Request",
                format!("不能把目录移动到它自身内部：{}", clean_display_path(source)),
            );
        }
        let Some(name) = source.file_name() else {
            return Response::error(
                "400 Bad Request",
                format!("无法识别源路径名称：{}", clean_display_path(source)),
            );
        };
        let dest = unique_destination(&dest_dir, name);
        if let Err(error) = move_path(source, &dest) {
            return Response::error(
                "500 Internal Server Error",
                format!("移动失败（{}）：{error}", clean_display_path(source)),
            );
        }
        moved.push(clean_display_path(&dest));
    }
    Response::ok(json!({ "ok": true, "moved": moved }))
}

/// Create a new subfolder inside `parentDir`.
pub fn fs_mkdir(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let parent = value
        .get("parentDir")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if parent.is_empty() || name.is_empty() {
        return Response::error("400 Bad Request", "目录路径与文件夹名称不能为空");
    }
    if name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || name == "." || name == ".." {
        return Response::error("400 Bad Request", "文件夹名称包含非法字符");
    }
    let parent_path = std::path::Path::new(parent);
    if !parent_path.is_dir() {
        return Response::error("400 Bad Request", "父目录不存在");
    }
    let target = parent_path.join(name);
    if target.exists() {
        return Response::error("400 Bad Request", "同名文件或文件夹已存在");
    }
    if let Err(error) = std::fs::create_dir(&target) {
        return Response::error("500 Internal Server Error", format!("新建文件夹失败：{error}"));
    }
    Response::ok(json!({ "ok": true, "path": clean_display_path(&target) }))
}

/// Delete files or directories, refusing drive roots and empty paths.
pub fn fs_delete(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let paths = match body_path_list(&value, "paths") {
        Ok(paths) => paths,
        Err(error) => return Response::error("400 Bad Request", error),
    };

    let mut deleted = Vec::new();
    for path in &paths {
        if is_protected_path(path) {
            return Response::error(
                "400 Bad Request",
                format!("拒绝删除磁盘根目录或空路径：{}", clean_display_path(path)),
            );
        }
        if !path.exists() {
            return Response::error(
                "400 Bad Request",
                format!("路径不存在：{}", clean_display_path(path)),
            );
        }
        if let Err(error) = delete_path(path) {
            return Response::error(
                "500 Internal Server Error",
                format!("删除失败（{}）：{error}", clean_display_path(path)),
            );
        }
        deleted.push(clean_display_path(path));
    }
    Response::ok(json!({ "ok": true, "deleted": deleted }))
}

/// Resolve a possibly-relative path against an explicit `workspace` (or the
/// persisted active workspace when the caller did not send one).
///
/// 2.1-C：预览面板只传相对路径（例如 `src/app.ts`）时，旧实现直接按进程当前目录
/// 去读 ⇒ 必然 `文件不存在或无法读取`。
fn resolve_read_path(root: &Path, raw: &str, workspace: Option<&str>) -> PathBuf {
    let expanded = expand_home(raw);
    if expanded.is_absolute() {
        return expanded;
    }
    read_workspace_base(root, workspace).join(expanded)
}

/// Workspace directory a relative read path anchors on: the explicit
/// `workspace` body field when present, otherwise the persisted one.
fn read_workspace_base(root: &Path, workspace: Option<&str>) -> PathBuf {
    workspace
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(expand_home)
        .unwrap_or_else(|| {
            let prefs = chat_settings::load(root);
            chat_settings::resolve_workspace(root, &prefs).0
        })
}

/// Depth cap of the bare-file-name fallback lookup.
const FS_READ_LOOKUP_MAX_DEPTH: usize = 5;
/// Entry budget of the bare-file-name fallback lookup.
const FS_READ_LOOKUP_MAX_ENTRIES: usize = 2000;

/// A relative / bare request the fallback may chase: no drive letter, not
/// rooted, and no `..` traversal.
fn is_relative_read_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut chars = trimmed.chars();
    if matches!(chars.next(), Some('/') | Some('\\')) {
        return false;
    }
    let drive = trimmed.as_bytes();
    if drive.len() >= 2 && (drive[0] as char).is_ascii_alphabetic() && drive[1] == b':' {
        return false;
    }
    !trimmed
        .split(['/', '\\'])
        .any(|segment| segment.trim() == "..")
}

fn fs_read_lookup_skipped(name: &OsStr) -> bool {
    matches!(
        name.to_string_lossy().as_ref(),
        ".git" | "node_modules" | "target"
    )
}

/// Batch C fallback: a model answer clicks a bare file name (`verify.ps1`)
/// whose real file lives in a sub-directory of the workspace. Bounded
/// breadth-first scan for a file whose relative suffix matches `raw`.
fn find_relative_file(base: &Path, raw: &str) -> Option<PathBuf> {
    let wanted = raw.trim().replace('\\', "/").to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let needle = format!("/{wanted}");
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((base.to_path_buf(), 0));
    let mut scanned = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if scanned >= FS_READ_LOOKUP_MAX_ENTRIES {
                return None;
            }
            scanned += 1;
            let name = entry.file_name();
            let path = entry.path();
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            if is_dir {
                if depth < FS_READ_LOOKUP_MAX_DEPTH && !fs_read_lookup_skipped(&name) {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            let relative = path
                .strip_prefix(base)
                .map(|value| value.to_string_lossy().replace('\\', "/").to_lowercase())
                .unwrap_or_else(|_| name.to_string_lossy().to_lowercase());
            if relative == wanted || relative.ends_with(&needle) {
                return Some(path);
            }
        }
    }
    None
}


/// Read one UTF-8 text file (`POST /api/core/fs/read`).
pub fn fs_read(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(raw) = value
        .get("path")
        .or_else(|| value.get("file"))
        .and_then(Value::as_str)
        .map(str::trim)
    else {
        return Response::error("400 Bad Request", "path is required");
    };
    if raw.is_empty() {
        return Response::error("400 Bad Request", "path is empty");
    }
    let workspace = value
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let target = resolve_read_path(root, raw, workspace);
    let resolved = target.canonicalize().unwrap_or_else(|_| target.clone());
    // Batch C: a model answer often clicks a bare file name (`verify.ps1`)
    // whose real file sits in a sub-directory. When the direct path does not
    // exist and the request is a plain relative name, look it up inside the
    // workspace with a bounded scan and serve the real file.
    let resolved = if !resolved.exists() && is_relative_read_name(raw) {
        let base = read_workspace_base(root, workspace);
        let base = if base.is_dir() { base } else { root.to_path_buf() };
        match find_relative_file(&base, raw) {
            Some(found) => found.canonicalize().unwrap_or(found),
            None => resolved,
        }
    } else {
        resolved
    };
    if resolved.is_dir() {
        return Response::ok(json!({
            "ok": true,
            "path": clean_display_path(&resolved),
            "kind": "directory",
        }));
    }
    match std::fs::read(&resolved) {
        Ok(bytes) => {
            let truncated = bytes.len() > 1_000_000;
            let slice = if truncated { &bytes[..1_000_000] } else { &bytes[..] };
            match String::from_utf8(slice.to_vec()) {
                Ok(content) => Response::ok(json!({
                    "ok": true,
                    "path": clean_display_path(&resolved),
                    "kind": "text",
                    "content": content,
                    "size": bytes.len(),
                    "truncated": truncated,
                })),
                Err(_) => Response::ok(json!({
                    "ok": true,
                    "path": clean_display_path(&resolved),
                    "kind": "binary",
                    "size": bytes.len(),
                })),
            }
        }
        Err(error) => Response::ok(json!({
            "ok": false,
            "path": clean_display_path(&resolved),
            "kind": "missing",
            "content": format!("文件不存在或无法读取：{}（{error}）", clean_display_path(&resolved)),
        })),
    }
}

/// Write UTF-8 text to a file, creating missing parent directories.
///
/// Used by the preview panel to persist edited documents. Drive roots and empty
/// paths are rejected so a malformed client cannot replace a filesystem root.
pub fn fs_write(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(raw) = value.get("path").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "path is required");
    };
    if raw.is_empty() {
        return Response::error("400 Bad Request", "path is empty");
    }
    let Some(content) = value.get("content").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "content must be a string");
    };
    let target = expand_home(raw);
    if is_protected_path(&target) {
        return Response::error(
            "400 Bad Request",
            format!(
                "拒绝写入磁盘根目录或空路径：{}",
                clean_display_path(&target)
            ),
        );
    }
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                return Response::error(
                    "500 Internal Server Error",
                    format!("创建目录失败（{}）：{error}", clean_display_path(parent)),
                );
            }
        }
    }
    if let Err(error) = std::fs::write(&target, content.as_bytes()) {
        return Response::error(
            "500 Internal Server Error",
            format!("写入失败（{}）：{error}", clean_display_path(&target)),
        );
    }
    Response::ok(json!({
        "ok": true,
        "path": clean_display_path(&target),
        "bytes": content.len(),
    }))
}

/// Open the native Windows file/folder picker and return the selection.
pub fn fs_pick_native(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let mode = value
        .get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("files");
    let folder_mode = mode.eq_ignore_ascii_case("folder");
    let multiple = value
        .get("multiple")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let start_path = value
        .get("startPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(expand_home);

    #[cfg(windows)]
    {
        pick_native_windows(folder_mode, multiple, start_path.as_deref())
    }
    #[cfg(not(windows))]
    {
        let _ = (folder_mode, multiple, start_path);
        Response::error("500 Internal Server Error", "系统选择器仅支持 Windows")
    }
}

#[cfg(windows)]
const PICK_FOLDER_SCRIPT: &str = r#"
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = '选择文件夹'
$dialog.ShowNewFolderButton = $true
$start = $env:LUNAC_PICK_START
if ($start) {
  if (Test-Path -LiteralPath $start -PathType Container) {
    $dialog.SelectedPath = $start
  } else {
    $parent = Split-Path -Parent $start
    if ($parent -and (Test-Path -LiteralPath $parent -PathType Container)) {
      $dialog.SelectedPath = $parent
    }
  }
}
$result = $dialog.ShowDialog()
if ($result -eq [System.Windows.Forms.DialogResult]::OK -and $dialog.SelectedPath) {
  [Console]::Out.WriteLine($dialog.SelectedPath)
}
"#;

#[cfg(windows)]
const PICK_FILES_SCRIPT: &str = r#"
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = '选择文件'
$dialog.Multiselect = __MULTIPLE__
$dialog.CheckFileExists = $true
$dialog.CheckPathExists = $true
$start = $env:LUNAC_PICK_START
if ($start) {
  if (Test-Path -LiteralPath $start -PathType Container) {
    $dialog.InitialDirectory = $start
  } else {
    $parent = Split-Path -Parent $start
    if ($parent -and (Test-Path -LiteralPath $parent -PathType Container)) {
      $dialog.InitialDirectory = $parent
    }
  }
}
$result = $dialog.ShowDialog()
if ($result -eq [System.Windows.Forms.DialogResult]::OK) {
  foreach ($file in $dialog.FileNames) {
    [Console]::Out.WriteLine($file)
  }
}
"#;

#[cfg(windows)]
fn encode_powershell(script: &str) -> String {
    use base64::Engine as _;
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
}

#[cfg(windows)]
fn pick_native_windows(folder_mode: bool, multiple: bool, start_path: Option<&Path>) -> Response {
    let script = if folder_mode {
        PICK_FOLDER_SCRIPT.to_string()
    } else {
        PICK_FILES_SCRIPT.replace("__MULTIPLE__", if multiple { "true" } else { "false" })
    };
    let encoded = encode_powershell(&script);
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-STA", "-EncodedCommand", &encoded]);
    if let Some(path) = start_path {
        command.env("LUNAC_PICK_START", path.as_os_str());
    }
    // CREATE_NO_WINDOW keeps PowerShell from flashing a console; WinForms still
    // creates its visible dialog window normally.
    hide_console(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            return Response::error(
                "500 Internal Server Error",
                format!("系统选择器打开失败：{error}"),
            )
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            "powershell 退出异常".to_string()
        } else {
            stderr
        };
        return Response::error(
            "500 Internal Server Error",
            format!("系统选择器打开失败：{detail}"),
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let paths: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(clean_display_text)
        .collect();
    let cancelled = paths.is_empty();
    Response::ok(json!({ "ok": true, "paths": paths, "cancelled": cancelled }))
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

/// M4：语义索引探针（`GET /api/core/semantic/metrics`）。
///
/// 返回 `SemanticMetrics` 全字段（snake_case，与 roadmap §4.3 对齐）：
/// `model_loaded` / `model_cache_hit` / `model_id` / `active_backends` /
/// `onnx_available` / `llama_cpp_available` / `chunks_indexed` /
/// `index_build_chunks_per_sec` / `query_latency_p50_ms` / `query_latency_p95_ms` /
/// `fallback_to_bm25_count` / `rss_memory_mb`。
pub fn semantic_metrics(root: &Path) -> Response {
    let metrics = semantic_index::metrics(root);
    let mut value = serde_json::to_value(metrics).unwrap_or_else(|_| json!({}));
    if let Value::Object(map) = &mut value {
        map.insert("ok".to_string(), json!(true));
    }
    Response::ok(value)
}

/// M4：重建工作区 + `mind.db` 的可重建语义缓存
/// （`POST /api/core/semantic/reindex`，body `{ workspace? }`）。
pub fn semantic_reindex(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let requested = value
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(expand_home);
    let workspace = match requested {
        Some(path) => path,
        None => {
            let prefs = chat_settings::load(root);
            chat_settings::resolve_workspace(root, &prefs).0
        }
    };
    match semantic_index::reindex(root, &workspace) {
        Ok(report) => Response::ok(json!({
            "ok": true,
            "chunksIndexed": report.chunks_indexed,
            "elapsedMs": report.elapsed_ms,
            "chunksPerSec": report.chunks_per_sec,
            "workspace": clean_display_path(&workspace),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// M4：Hybrid 语义检索（`POST /api/core/semantic/search`，
/// body `{ query, limit?, source? }`）。
pub fn semantic_search(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let query = value
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if query.is_empty() {
        return Response::error("400 Bad Request", "query is required");
    }
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .map(|raw| raw as usize)
        .unwrap_or(10)
        .clamp(1, 50);
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if let Some(source) = source {
        if !source.eq_ignore_ascii_case("code") && !source.eq_ignore_ascii_case("memory") {
            return Response::error("400 Bad Request", "source must be \"code\" or \"memory\"");
        }
    }
    let source_filter = source.map(|text| {
        if text.eq_ignore_ascii_case("memory") {
            "memory"
        } else {
            "code"
        }
    });
    let started = Instant::now();
    match semantic_index::hybrid_search(root, query, limit, source_filter) {
        Ok(results) => {
            let fallback = !semantic_index::probe_embedding_model(root).model_loaded;
            let latency_ms = (started.elapsed().as_secs_f64() * 1000.0).round() as u64;
            let results = serde_json::to_value(results).unwrap_or_else(|_| json!([]));
            Response::ok(json!({
                "ok": true,
                "results": results,
                "latencyMs": latency_ms,
                "diffusionLatencyMs": semantic_index::last_diffusion_latency_ms(),
                "fallbackToBm25": fallback,
            }))
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// M4：一键实机门禁评测（`POST /api/core/semantic/benchmark`，
/// body `{ workspace?, cases?: [{ query, expected, source? }] }`）。
///
/// 不传 `workspace` 时用沙箱预览根（`sandbox::preview_root`），即真实安装目录
/// `D:\Lunac-2` 下的工作区。`cases` 允许实机脚本传入 15 条完全独立的评测查询
/// （10 条代码 + 5 条 `mind.db` 记忆），不传则回退内置评测集。
/// 直接返回 `run_eval_benchmark` 的完整 JSON：关键词 vs Hybrid 的 Top-5 召回、
/// P50/P95 延迟、`active_backends` 与逐条 case 明细。
pub fn semantic_benchmark(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let requested = value
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(expand_home);
    let workspace = match requested {
        Some(path) => path,
        None => sandbox::preview_root(root).0,
    };
    let mut cases: Vec<semantic_index::EvalCase> = Vec::new();
    if let Some(items) = value.get("cases").and_then(Value::as_array) {
        for item in items {
            let query = item
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let expected = item
                .get("expected")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if query.is_empty() || expected.is_empty() {
                return Response::error(
                    "400 Bad Request",
                    "each case requires non-empty query and expected",
                );
            }
            let source = item
                .get("source")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty());
            if let Some(source) = source {
                if !source.eq_ignore_ascii_case("code") && !source.eq_ignore_ascii_case("memory") {
                    return Response::error(
                        "400 Bad Request",
                        "case source must be \"code\" or \"memory\"",
                    );
                }
            }
            cases.push(semantic_index::EvalCase {
                query: query.to_string(),
                expected: expected.to_string(),
                source: source.map(|text| text.to_ascii_lowercase()),
            });
        }
        if items.len() > 64 {
            return Response::error("400 Bad Request", "at most 64 benchmark cases");
        }
    }
    let outcome = if cases.is_empty() {
        semantic_index::run_eval_benchmark(root, &workspace)
    } else {
        semantic_index::run_eval_benchmark_with_eval_cases(root, &workspace, &cases)
    };
    match outcome {
        Ok(report) => Response::ok(report),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// M5：当前工作区 = 请求里显式给的 `workspace`，否则走对话设置的默认工作区。
fn policy_workspace(root: &Path, requested: Option<&str>) -> PathBuf {
    match requested.map(str::trim).filter(|text| !text.is_empty()) {
        Some(raw) => expand_home(raw),
        None => {
            let prefs = chat_settings::load(root);
            chat_settings::resolve_workspace(root, &prefs).0
        }
    }
}

/// M5：策略探针（`GET /api/core/policy/metrics`）。
///
/// 返回 `allow_count` / `deny_count` / `ask_count` / `sandbox_count` /
/// `sandbox_kill_count` / `policy_eval_p99_us`。
pub fn policy_metrics() -> Response {
    let metrics = policy::metrics();
    let mut value = serde_json::to_value(metrics).unwrap_or_else(|_| json!({}));
    if let Value::Object(map) = &mut value {
        map.insert("ok".to_string(), json!(true));
    }
    Response::ok(value)
}

/// M11：MCP 懒加载 supervisor 探针（`GET /api/core/mcp/metrics`）。
///
/// 数据源：agent 进程写到 `<root>/state/mcp-metrics.json` 的快照；没有快照时回退
/// 到本进程的原子计数（默认全 0）。字段与 roadmap §11.3 逐字对齐：
/// `mcp_total_tools` / `mcp_hydrated_tools` / `mcp_schema_tokens_saved` /
/// `mcp_server_restart_count` / `mcp_call_timeout_count`。
pub fn mcp_metrics(root: &Path) -> Response {
    let metrics = mcp_bridge::snapshot(root);
    let mut value = serde_json::to_value(metrics).unwrap_or_else(|_| json!({}));
    if let Value::Object(map) = &mut value {
        map.insert("ok".to_string(), json!(true));
    }
    Response::ok(value)
}

/// M11：常驻 LSP 池探针（`GET /api/core/lsp/metrics`）。
///
/// `lsp_warm_servers` / `lsp_diag_latency_p50_ms` / `lsp_diag_latency_p95_ms` /
/// `lsp_diag_timeout_fallback_count` / `edit_immediate_error_caught_count` /
/// `full_build_checks_saved`。未装任何语言服务器时全 0（不是错误）。
pub fn lsp_metrics() -> Response {
    let metrics = lsp_pool::metrics();
    let mut value = serde_json::to_value(metrics).unwrap_or_else(|_| json!({}));
    if let Value::Object(map) = &mut value {
        map.insert("ok".to_string(), json!(true));
    }
    Response::ok(value)
}

/// M5：有效合并策略（`GET /api/core/policy/config?workspace=...`）。
pub fn policy_config(root: &Path, target: &str) -> Response {
    let requested = query_param(target, "workspace");
    let workspace = policy_workspace(root, requested.as_deref());
    let mut value = policy::effective_config_json(root, &workspace);
    if let Value::Object(map) = &mut value {
        map.insert("ok".to_string(), json!(true));
    }
    Response::ok(value)
}

/// M5：评估一次工具调用并追加审计（`POST /api/core/policy/eval`）。
///
/// body：`{ sessionId?, workspace, tool, target }`。
pub fn policy_eval(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let tool = value
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if tool.is_empty() {
        return Response::error("400 Bad Request", "tool is required");
    }
    let target = value
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if target.is_empty() {
        return Response::error("400 Bad Request", "target is required");
    }
    let session_id = value
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let workspace = policy_workspace(
        root,
        value.get("workspace").and_then(Value::as_str),
    );
    let request = policy::PolicyRequest {
        session_id,
        tool: tool.to_string(),
        target: target.to_string(),
    };
    let evaluation = policy::evaluate_and_audit(root, &workspace, &request);
    Response::ok(json!({
        "ok": true,
        "decision": evaluation.decision,
        "matchedRule": evaluation.matched_rule,
        "targetCanonical": evaluation.target_canonical,
        "evalUs": evaluation.eval_us,
    }))
}

/// R3：`POST /api/core/crash/report` —— Electron main / renderer 未捕获异常
/// 也进统一 `logs/crashes/crash-<ts>-<plugin_id>.json` 账本。
///
/// 入参：`{ plugin_id, kind, message, location, thread, backtrace | stack, dump }`；
/// `plugin_id` 也接受 `plugin` / `scope` 别名，缺失或非法一律归 `app`。
pub fn crash_report(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let read = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|key| value.get(*key).and_then(Value::as_str))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let plugin_raw = read(&["plugin_id", "plugin", "scope"]);
    let plugin = lunac_core::log::normalize_plugin_scope(if plugin_raw.is_empty() {
        "app"
    } else {
        &plugin_raw
    });
    let kind = {
        let value = read(&["kind"]);
        if value.is_empty() {
            "report".to_string()
        } else {
            value
        }
    };
    let message = read(&["message", "reason"]);
    let location = read(&["location", "file"]);
    let thread = {
        let value = read(&["thread"]);
        if value.is_empty() {
            "unknown".to_string()
        } else {
            value
        }
    };
    let backtrace = read(&["backtrace", "stack"]);
    if message.is_empty() && backtrace.is_empty() {
        return Response::error("400 Bad Request", "message or backtrace is required");
    }
    let dump = value
        .get("dump")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let path = crash::report_at(
        root,
        &plugin,
        &kind,
        &message,
        &location,
        &thread,
        &backtrace,
        dump.as_deref(),
    );
    if path.is_empty() {
        Response::error("500 Internal Server Error", "failed to write crash report")
    } else {
        Response::ok(json!({
            "ok": true,
            "plugin_id": plugin,
            "kind": kind,
            "path": path,
        }))
    }
}

/// R3：`GET /api/core/logs/crashes?plugin=<id>&limit=<n>` —— 最近崩溃报告列表。
///
/// 除按时间倒序的报告数组外，还返回 `byPlugin` 计数，方便前端快速判断
/// 「最近到底哪个插件最不稳」。
pub fn crash_list(root: &Path, target: &str) -> Response {
    let plugin = query_param(target, "plugin")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let limit = query_param(target, "limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20);
    let crashes = crash::list_recent_at(root, plugin.as_deref(), limit);
    let mut by_plugin = serde_json::Map::new();
    for item in &crashes {
        let id = item
            .get("plugin_id")
            .and_then(Value::as_str)
            .unwrap_or("app")
            .to_string();
        let next = by_plugin
            .get(&id)
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(1);
        by_plugin.insert(id, json!(next));
    }
    Response::ok(json!({
        "ok": true,
        "plugin": plugin,
        "total": crashes.len(),
        "crashes": crashes,
        "byPlugin": by_plugin,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "lunac-daemon-core-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn json_body(value: Value) -> Vec<u8> {
        value.to_string().into_bytes()
    }

    fn brief_lnk(name: &str, path: &str) -> app_indexer::AppEntry {
        app_indexer::AppEntry {
            name: name.into(),
            path: path.into(),
            icon: None,
            source: "start_menu".into(),
        }
    }

    fn file_hit(name: &str, dir: &str) -> file_indexer::FileHit {
        file_indexer::FileHit {
            name: name.into(),
            path: format!(r"{dir}\{name}"),
            kind: "program".into(),
            ext: name.rsplit('.').next().unwrap_or("").to_lowercase(),
            modified: 0,
        }
    }

    /// v2 对齐：brief search 在 Start Menu `.lnk` 之外还要补上文件索引里的 `.exe`。
    /// 只留 `.exe`；`.bat` / `.msi` / `.txt` 一律丢弃；同名（stem）时 `.lnk` 胜出；
    /// 结果不超过上限。
    #[test]
    fn merge_brief_exe_hits_adds_exes_dedupes_and_respects_the_limit() {
        let mut entries = vec![brief_lnk("Code", r"C:\Start Menu\Code.lnk")];
        let hits = vec![
            // 与 Start Menu 的 Code.lnk 同名（stem 去重）——必须被吞掉。
            file_hit("Code.exe", r"C:\Program Files\VS Code"),
            // 另一个路径但同名 stem ——仍然要吞掉。
            file_hit("Code.exe", r"D:\Portable"),
            file_hit("Builder.exe", r"C:\Tools"),
            // 同一路径重复出现 ——按路径去重。
            file_hit("Builder.exe", r"C:\Tools"),
            // 非 .exe 一律不能进 brief 列表。
            file_hit("Setup.bat", r"C:\Tools"),
            file_hit("Installer.msi", r"C:\Tools"),
            file_hit("Notes.txt", r"C:\Docs"),
            // 大写扩展名同样要识别，显示名去掉扩展名。
            file_hit("Player.EXE", r"C:\Media"),
        ];
        merge_brief_exe_hits(&mut entries, hits, BRIEF_SEARCH_LIMIT);

        let names: Vec<&str> = entries.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Code", "Builder", "Player"]);
        assert_eq!(entries[1].path, r"C:\Tools\Builder.exe");
        assert_eq!(entries[2].path, r"C:\Media\Player.EXE");

        // 上限：即使还有更多不重复的 .exe，也不能超过 limit。
        let mut capped = vec![brief_lnk("Code", r"C:\Start Menu\Code.lnk")];
        merge_brief_exe_hits(
            &mut capped,
            vec![
                file_hit("Alpha.exe", r"C:\A"),
                file_hit("Beta.exe", r"C:\B"),
                file_hit("Gamma.exe", r"C:\G"),
            ],
            3,
        );
        assert_eq!(capped.len(), 3);
        let names: Vec<&str> = capped.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Code", "Alpha", "Beta"]);
    }

    #[test]
    fn clean_display_path_strips_windows_verbatim_prefixes() {
        assert_eq!(
            clean_display_path(Path::new(r"\\?\C:\Windows\System32")),
            r"C:\Windows\System32"
        );
        assert_eq!(
            clean_display_path(Path::new(r"\\?\UNC\server\share\folder")),
            r"\\server\share\folder"
        );
        assert_eq!(
            clean_display_path(Path::new(r"C:\Windows\System32")),
            r"C:\Windows\System32"
        );
    }

    /// `explorer.exe` 的定位参数：正斜杠转反斜杠，`/select,` 留在引号外、路径进双引号。
    /// 带空格 / 中文 / `+` 号的路径必须完整落在一对引号里，否则资源管理器开成「文档」。
    #[test]
    fn format_explorer_select_arg_quotes_windows_paths() {
        assert_eq!(
            format_explorer_select_arg(Path::new(
                "E:/Live2dbase/单独模型+UI/狐仙 完整版/a.json"
            )),
            r#"/select,"E:\Live2dbase\单独模型+UI\狐仙 完整版\a.json""#
        );
        // 已经是反斜杠的路径原样（不产生双反斜杠）。
        assert_eq!(
            format_explorer_select_arg(Path::new(r"C:\Users\me\a b.txt")),
            r#"/select,"C:\Users\me\a b.txt""#
        );
    }

    #[test]
    fn fs_copy_copies_directories_and_never_overwrites() {
        let root = temp_dir("copy");
        let source = root.join("source");
        std::fs::create_dir_all(source.join("nested")).expect("source dir");
        std::fs::write(source.join("a.txt"), b"hello").expect("write a");
        std::fs::write(source.join("nested").join("b.txt"), b"world").expect("write b");
        let dest = root.join("dest");
        std::fs::create_dir_all(&dest).expect("dest dir");

        let body = json_body(json!({
            "sources": [source.to_string_lossy()],
            "destDir": dest.to_string_lossy(),
        }));
        let response = fs_copy(&body);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["copied"].as_array().map(Vec::len), Some(1));
        let copied = dest.join("source");
        assert!(copied.join("a.txt").is_file());
        assert!(copied.join("nested").join("b.txt").is_file());
        assert_eq!(std::fs::read(copied.join("a.txt")).expect("read"), b"hello");

        let response = fs_copy(&body);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        assert!(dest.join("source - 副本").is_dir());
        assert!(dest.join("source - 副本").join("a.txt").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_move_moves_files_into_the_destination() {
        let root = temp_dir("move");
        let source = root.join("move-me.txt");
        std::fs::write(&source, b"payload").expect("write source");
        let dest = root.join("dest");
        std::fs::create_dir_all(&dest).expect("dest dir");

        let body = json_body(json!({
            "sources": [source.to_string_lossy()],
            "destDir": dest.to_string_lossy(),
        }));
        let response = fs_move(&body);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["moved"].as_array().map(Vec::len), Some(1));
        assert!(!source.exists(), "source must be gone after move");
        assert_eq!(
            std::fs::read(dest.join("move-me.txt")).expect("read moved"),
            b"payload"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_delete_removes_files_and_directories_but_refuses_a_drive_root() {
        let root = temp_dir("delete");
        let file = root.join("delete-me.txt");
        let directory = root.join("delete-dir");
        std::fs::write(&file, b"bye").expect("write file");
        std::fs::create_dir_all(directory.join("nested")).expect("mkdir");
        std::fs::write(directory.join("nested").join("child.txt"), b"child").expect("write child");

        let body = json_body(json!({
            "paths": [file.to_string_lossy(), directory.to_string_lossy()],
        }));
        let response = fs_delete(&body);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["deleted"].as_array().map(Vec::len), Some(2));
        assert!(!file.exists());
        assert!(!directory.exists());

        #[cfg(windows)]
        let drive_root = r"C:\";
        #[cfg(not(windows))]
        let drive_root = "/";
        let response = fs_delete(&json_body(json!({ "paths": [drive_root] })));
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        assert!(response.body.contains("拒绝删除"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_write_creates_parent_dirs_and_writes_utf8() {
        let root = temp_dir("write");
        let target = root.join("nested").join("deeper").join("note.txt");
        let content = "hello\n世界 café";

        let response = fs_write(&json_body(json!({
            "path": target.to_string_lossy(),
            "content": content,
        })));
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["bytes"].as_u64(), Some(content.len() as u64));
        assert_eq!(
            value["path"].as_str(),
            Some(clean_display_path(&target).as_str())
        );
        assert_eq!(
            std::fs::read_to_string(&target).expect("read written file"),
            content
        );

        // A second write replaces the file instead of appending.
        let response = fs_write(&json_body(json!({
            "path": target.to_string_lossy(),
            "content": "replaced",
        })));
        assert_eq!(response.status, "200 OK", "{}", response.body);
        assert_eq!(
            std::fs::read_to_string(&target).expect("read replaced file"),
            "replaced"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_write_rejects_empty_and_drive_root_paths() {
        let root = temp_dir("write-reject");

        for path in ["", "   "] {
            let response = fs_write(&json_body(json!({ "path": path, "content": "x" })));
            assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        }

        #[cfg(windows)]
        let drive_root = r"C:\";
        #[cfg(not(windows))]
        let drive_root = "/";
        let response = fs_write(&json_body(json!({
            "path": drive_root,
            "content": "x",
        })));
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        assert!(response.body.contains("拒绝写入"), "{}", response.body);

        let response = fs_write(&json_body(json!({
            "path": root.join("missing-content.txt").to_string_lossy(),
        })));
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_write_route_is_registered() {
        let root = temp_dir("write-route");
        let target = root.join("routed").join("file.txt");
        let body = json_body(json!({
            "path": target.to_string_lossy(),
            "content": "routed",
        }));
        let response = super::super::dispatch(
            Path::new("."),
            "POST",
            "/api/core/fs/write",
            &body,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        assert_eq!(std::fs::read_to_string(&target).expect("read"), "routed");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 2.1-C：预览面板只给相对路径时必须能读到文件 —— 显式 `workspace` 与
    /// 持久化工作区两条兜底路径都要生效。
    #[test]
    fn fs_read_resolves_relative_paths_against_the_workspace() {
        let root = temp_dir("fs-read-relative");
        let workspace = root.join("project");
        std::fs::create_dir_all(workspace.join("src")).expect("workspace");
        std::fs::write(workspace.join("src").join("main.rs"), "fn main() {}").expect("write");

        // 1) 显式 `workspace` 参数 + 相对路径。
        let body = json!({ "path": "src/main.rs", "workspace": workspace.to_string_lossy() });
        let response = super::super::dispatch(&root, "POST", "/api/core/fs/read", &json_body(body));
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("read JSON");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["kind"], "text");
        assert_eq!(value["content"], "fn main() {}");

        // 2) 不传 `workspace`：回落持久化保存的当前工作区根路径。
        let prefs_patch = json!({ "workspace": workspace.to_string_lossy() });
        chat_settings::save_patch(&root, &prefs_patch).expect("persist workspace");
        let body = json!({ "path": "src/main.rs" });
        let response = super::super::dispatch(&root, "POST", "/api/core/fs/read", &json_body(body));
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("read JSON");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["content"], "fn main() {}");

        // 3) 绝对路径仍然直接读（不受 workspace 影响）。
        let absolute = workspace.join("src").join("main.rs");
        let body = json!({ "path": absolute.to_string_lossy() });
        let response = super::super::dispatch(&root, "POST", "/api/core/fs/read", &json_body(body));
        let value: Value = serde_json::from_str(&response.body).expect("read JSON");
        assert_eq!(value["content"], "fn main() {}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Batch C: a bare file name clicked from a chat answer (`verify.ps1`)
    /// must still find the real file in a nested workspace directory.
    #[test]
    fn fs_read_falls_back_to_a_nested_file_for_a_bare_name() {
        let root = temp_dir("fs-read-bare-name");
        let workspace = root.join("workspace");
        let nested = workspace.join(".scratch").join("gsv");
        std::fs::create_dir_all(&nested).expect("nested dir");
        let real = nested.join("verify.ps1");
        std::fs::write(&real, "Write-Host ok").expect("write");

        let body = json!({ "path": "verify.ps1", "workspace": workspace.to_string_lossy() });
        let response = super::super::dispatch(&root, "POST", "/api/core/fs/read", &json_body(body));
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("read JSON");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["kind"], "text");
        assert_eq!(value["content"], "Write-Host ok");
        let returned = value["path"].as_str().unwrap_or("").replace('\\', "/");
        assert!(
            returned.to_lowercase().ends_with("/.scratch/gsv/verify.ps1"),
            "{returned}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn policy_routes_are_registered_and_audited() {
        let root = temp_dir("policy-routes");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).expect("workspace");

        let metrics = super::super::dispatch(&root, "GET", "/api/core/policy/metrics", &[]);
        assert_eq!(metrics.status, "200 OK", "{}", metrics.body);
        let value: Value = serde_json::from_str(&metrics.body).expect("metrics json");
        assert_eq!(value["ok"], true);
        assert!(value["allow_count"].is_u64(), "{}", metrics.body);
        assert!(value["policy_eval_p99_us"].is_u64(), "{}", metrics.body);

        let encoded = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("workspace", &workspace.to_string_lossy())
            .finish();
        let config = super::super::dispatch(
            &root,
            "GET",
            &format!("/api/core/policy/config?{encoded}"),
            &[],
        );
        assert_eq!(config.status, "200 OK", "{}", config.body);
        let value: Value = serde_json::from_str(&config.body).expect("config json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["outsideWrite"], "ask");
        assert_eq!(value["outsideRead"], "ask");
        assert!(
            value["hardProtectedPaths"]
                .as_array()
                .map(|items| !items.is_empty())
                .unwrap_or(false),
            "{}",
            config.body
        );

        let body = json_body(json!({
            "sessionId": "sess-route",
            "workspace": workspace.to_string_lossy(),
            "tool": "write",
            "target": root.join("config").join("ai").join("ai.json").to_string_lossy(),
        }));
        let response = super::super::dispatch(&root, "POST", "/api/core/policy/eval", &body);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("eval json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["decision"], "deny");
        assert_eq!(value["matchedRule"], "ai-matrix:config-ai-read-only");
        assert!(value["targetCanonical"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .ends_with(r"config\ai\ai.json"));
        assert!(value["evalUs"].is_u64(), "{}", response.body);

        let audit = std::fs::read_to_string(
            lunac_core::paths::plugin_logs_dir(&root, "ai").join("security-audit.jsonl"),
        )
        .expect("audit log");
        let lines: Vec<&str> = audit.lines().collect();
        assert_eq!(lines.len(), 1, "{audit}");
        let entry: Value = serde_json::from_str(lines[0]).expect("audit json");
        assert_eq!(entry["session_id"], "sess-route");
        assert_eq!(entry["tool"], "write");
        assert_eq!(entry["decision"], "deny");

        let missing = super::super::dispatch(
            &root,
            "POST",
            "/api/core/policy/eval",
            &json_body(json!({ "workspace": workspace.to_string_lossy() })),
        );
        assert_eq!(missing.status, "400 Bad Request", "{}", missing.body);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_list_returns_clean_paths_and_modified_ms() {
        let root = temp_dir("list");
        std::fs::write(root.join("sample.txt"), b"data").expect("write sample");
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("path", &root.to_string_lossy())
            .finish();
        let response = fs_list(Path::new("."), &format!("/api/core/fs/list?{query}"));
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        let listed = value["path"].as_str().expect("path string");
        assert!(
            !listed.contains(r"\\?\"),
            "verbatim prefix leaked: {listed}"
        );
        if let Some(parent) = value["parent"].as_str() {
            assert!(
                !parent.contains(r"\\?\"),
                "verbatim prefix leaked: {parent}"
            );
        }
        let entries = value["entries"].as_array().expect("entries");
        let entry = entries
            .iter()
            .find(|entry| entry["name"] == "sample.txt")
            .expect("sample entry");
        let entry_path = entry["path"].as_str().expect("entry path");
        assert!(
            !entry_path.contains(r"\\?\"),
            "verbatim prefix leaked: {entry_path}"
        );
        assert!(
            entry["modifiedMs"].is_u64(),
            "modifiedMs must be epoch milliseconds: {}",
            entry["modifiedMs"]
        );
        for item in value["quick"].as_array().expect("quick") {
            let path = item["path"].as_str().unwrap_or("");
            assert!(!path.contains(r"\\?\"), "verbatim prefix leaked: {path}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn icon_cache_remembers_hits_and_drops_misses() {
        let cache = Mutex::new(HashMap::new());
        let miss: Option<String> = None;
        remember_icon(&cache, r"C:\lunac\missing.lnk", &miss);
        assert!(
            cache.lock().unwrap().get(r"C:\lunac\missing.lnk").is_none(),
            "a miss must not be cached"
        );

        let hit = Some("data:image/png;base64,AAAA".to_string());
        remember_icon(&cache, r"C:\lunac\OpenCode.lnk", &hit);
        assert_eq!(
            cache
                .lock()
                .unwrap()
                .get(r"C:\lunac\OpenCode.lnk")
                .cloned()
                .flatten(),
            hit
        );
    }

    #[test]
    fn icon_route_does_not_permanently_cache_a_miss() {
        // Invalid path characters keep the shell from inventing an icon, so this
        // deterministically exercises the miss branch (on every platform).
        let path = r"C:\lunac-<invalid>-missing\x.ico".to_string();
        let response = icon(&path);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], false, "{}", response.body);
        let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        assert!(
            cache.lock().unwrap().get(&path).is_none(),
            "a failed extraction must not be cached"
        );
    }

    /// M4：metrics / reindex / search 三条路由必须真实接进 `dispatch`，
    /// 且 reindex 产出的块能被 search 召回。
    #[test]
    fn semantic_routes_index_and_search_workspace_files() {
        let root = temp_dir("semantic-routes");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).expect("workspace");
        std::fs::write(
            workspace.join("src").join("audio.rs"),
            "pub fn calculate_loudness_gain() {\n    // 音频防爆音平滑处理\n    let gain = 1.0;\n    let _ = gain;\n}\n",
        )
        .expect("fixture");

        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/reindex",
            &json_body(json!({ "workspace": workspace.to_string_lossy() })),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert!(
            value["chunksIndexed"].as_u64().unwrap_or(0) >= 1,
            "{}",
            response.body
        );
        assert!(value["elapsedMs"].is_u64(), "{}", response.body);
        assert!(value["chunksPerSec"].is_number(), "{}", response.body);

        let response = super::super::dispatch(&root, "GET", "/api/core/semantic/metrics", &[]);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert!(value["model_loaded"].is_boolean(), "{}", response.body);
        assert!(value["model_cache_hit"].is_boolean(), "{}", response.body);
        assert!(value["model_id"].is_string(), "{}", response.body);
        assert!(
            value["chunks_indexed"].as_u64().unwrap_or(0) >= 1,
            "{}",
            response.body
        );
        assert!(
            value["index_build_chunks_per_sec"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value["query_latency_p50_ms"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value["query_latency_p95_ms"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value["fallback_to_bm25_count"].is_u64(),
            "{}",
            response.body
        );
        assert!(
            value["diffusion_latency_ms"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value.get("last_onnx_error").is_some(),
            "SemanticMetrics must expose last_onnx_error: {}",
            response.body
        );

        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/search",
            &json_body(json!({ "query": "calculate_loudness_gain", "limit": 5 })),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert!(value["latencyMs"].is_u64(), "{}", response.body);
        assert!(value["diffusionLatencyMs"].is_number(), "{}", response.body);
        assert!(value["fallbackToBm25"].is_boolean(), "{}", response.body);
        let results = value["results"].as_array().expect("results array");
        assert!(!results.is_empty(), "{}", response.body);
        assert!(
            results[0]["path"]
                .as_str()
                .unwrap_or("")
                .contains("audio.rs"),
            "{}",
            response.body
        );
        assert_eq!(results[0]["source_kind"], "code");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// M4：benchmark 路由必须真实接进 `dispatch`，并返回召回 / 延迟报告。
    #[test]
    fn semantic_benchmark_route_returns_recall_and_latency_report() {
        let root = temp_dir("semantic-benchmark");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).expect("workspace");
        std::fs::write(
            workspace.join("src").join("audio.rs"),
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复，音频防爆音平滑\n}\n",
        )
        .expect("fixture");
        std::fs::write(
            workspace.join("src").join("mind.rs"),
            "pub fn mind_recall_entry() {\n    // 长期记忆检索入口\n}\n",
        )
        .expect("fixture");

        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/benchmark",
            &json_body(json!({ "workspace": workspace.to_string_lossy() })),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert!(value["model_loaded"].is_boolean(), "{}", response.body);
        assert!(
            value["keyword_top5_recall"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value["hybrid_top5_recall"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value["query_latency_p95_ms"].is_number(),
            "{}",
            response.body
        );
        assert!(
            value["cases"].as_array().map(Vec::len).unwrap_or(0) >= 5,
            "{}",
            response.body
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// M4.1：benchmark 路由必须接受外部 `cases`（10 代码 + 5 记忆的实机门禁口径），
    /// 并原样回报 `cases_evaluated` 与逐条 `source`。
    #[test]
    fn semantic_benchmark_route_accepts_external_cases() {
        let root = temp_dir("semantic-benchmark-cases");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).expect("workspace");
        std::fs::write(
            workspace.join("src").join("audio.rs"),
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复，音频防爆音平滑\n}\n",
        )
        .expect("fixture");

        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/benchmark",
            &json_body(json!({
                "workspace": workspace.to_string_lossy(),
                "cases": [
                    { "query": "之前怎么修虚拟声卡提权报错的", "expected": "recover_audio_device", "source": "code" },
                    { "query": "音频防爆音平滑是在哪做的", "expected": "recover_audio_device", "source": "code" }
                ]
            })),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["cases_evaluated"], 2, "{}", response.body);
        assert_eq!(value["cases"][0]["source"], "code");
        assert!(value["active_backends"].is_array(), "{}", response.body);
        assert!(value["onnx_available"].is_boolean(), "{}", response.body);
        assert!(
            value["llama_cpp_available"].is_boolean(),
            "{}",
            response.body
        );

        // 非法 source / 空字段必须 400。
        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/benchmark",
            &json_body(json!({
                "workspace": workspace.to_string_lossy(),
                "cases": [{ "query": "x", "expected": "y", "source": "persona" }]
            })),
        );
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn semantic_search_rejects_blank_query_and_unknown_source() {        let root = temp_dir("semantic-reject");

        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/search",
            &json_body(json!({ "query": "   " })),
        );
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);

        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/semantic/search",
            &json_body(json!({ "query": "audio", "source": "persona" })),
        );
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R3：崩溃上报端点的完整往返 —— 写 JSON 现场 + 按插件列出。
    #[test]
    fn crash_report_round_trips_through_the_http_handlers() {
        let root = temp_dir("crash-report");
        let body = json_body(json!({
            "plugin_id": "music",
            "kind": "window.onerror",
            "message": "cannot read properties of undefined",
            "location": "renderer/music.ts:42:7",
            "thread": "renderer",
            "backtrace": "at play (music.ts:42:7)",
        }));
        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/crash/report",
            &body,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["plugin_id"], "music");
        let path = PathBuf::from(value["path"].as_str().expect("path"));
        assert!(path.exists(), "崩溃报告必须真的落盘：{path:?}");
        let report: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(report["plugin_id"], "music");
        assert_eq!(report["thread"], "renderer");
        assert_eq!(report["location"], "renderer/music.ts:42:7");
        assert_eq!(report["kind"], "window.onerror");
        for key in ["ts", "message", "backtrace", "pid", "version"] {
            assert!(report.get(key).is_some(), "缺字段 {key}");
        }

        // 列表端点按插件筛选，并给出 byPlugin 计数。
        let response = super::super::dispatch(
            &root,
            "GET",
            "/api/core/logs/crashes?plugin=music&limit=10",
            &[],
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["total"], 1, "{}", response.body);
        assert_eq!(value["crashes"][0]["plugin_id"], "music");
        assert_eq!(value["byPlugin"]["music"], 1);

        // 未知插件的上报也必须可用，且仍带安全归属。
        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/crash/report",
            &json_body(json!({ "plugin_id": "../evil", "message": "x" })),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("json");
        assert_eq!(
            value["plugin_id"], "app",
            "未知插件收口到 app（A-R3-3 收紧 normalize_plugin_scope 白名单）"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn crash_report_requires_a_message_or_backtrace() {
        let root = temp_dir("crash-empty");
        let response = super::super::dispatch(
            &root,
            "POST",
            "/api/core/crash/report",
            &json_body(json!({ "plugin_id": "app" })),
        );
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// M11：两条探针路由的契约 —— 200 + `ok:true` + roadmap §11.3 全字段。
    #[test]
    fn m11_metrics_routes_expose_every_gate_field() {
        let root = temp_dir("m11-metrics");
        // MCP：写一份 agent 快照，路由必须原样读回（跨进程口径）。
        let snapshot = lunac_core::mcp_bridge::McpMetrics {
            mcp_total_tools: 52,
            mcp_hydrated_tools: 9,
            mcp_schema_tokens_saved: 24_000,
            mcp_server_restart_count: 2,
            mcp_call_timeout_count: 1,
        };
        lunac_core::mcp_bridge::write_snapshot(&root, &snapshot).unwrap();
        let mcp = super::super::dispatch(&root, "GET", "/api/core/mcp/metrics", &[]);
        assert_eq!(mcp.status, "200 OK", "{}", mcp.body);
        let mcp_value: Value = serde_json::from_str(&mcp.body).expect("mcp metrics json");
        assert_eq!(mcp_value["ok"], true);
        for (key, expected) in [
            ("mcp_total_tools", 52),
            ("mcp_hydrated_tools", 9),
            ("mcp_schema_tokens_saved", 24_000),
            ("mcp_server_restart_count", 2),
            ("mcp_call_timeout_count", 1),
        ] {
            assert_eq!(
                mcp_value[key].as_u64(),
                Some(expected),
                "GET /api/core/mcp/metrics missing {key}: {}",
                mcp.body
            );
        }

        // LSP：未装语言服务器 / 没有诊断采样时必须是全 0，而不是 500。
        let lsp = super::super::dispatch(&root, "GET", "/api/core/lsp/metrics", &[]);
        assert_eq!(lsp.status, "200 OK", "{}", lsp.body);
        let lsp_value: Value = serde_json::from_str(&lsp.body).expect("lsp metrics json");
        assert_eq!(lsp_value["ok"], true);
        for key in [
            "lsp_warm_servers",
            "lsp_diag_latency_p50_ms",
            "lsp_diag_latency_p95_ms",
            "lsp_diag_timeout_fallback_count",
            "edit_immediate_error_caught_count",
            "full_build_checks_saved",
        ] {
            assert!(
                lsp_value[key].is_u64(),
                "GET /api/core/lsp/metrics missing {key}: {}",
                lsp.body
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// M5：策略探针 / 有效配置 / 单次评估三条路由必须全部接通，且评估会追加审计。
    #[test]
    fn policy_routes_expose_metrics_config_and_eval() {
        let root = temp_dir("policy-routes");
        let workspace = root.join("project");
        std::fs::create_dir_all(workspace.join("src")).unwrap();

        let metrics = super::super::dispatch(&root, "GET", "/api/core/policy/metrics", &[]);
        assert_eq!(metrics.status, "200 OK", "{}", metrics.body);
        let value: Value = serde_json::from_str(&metrics.body).unwrap();
        assert_eq!(value["ok"], true);
        assert!(value.get("allow_count").is_some(), "{}", metrics.body);
        assert!(value.get("policy_eval_p99_us").is_some(), "{}", metrics.body);

        let config = super::super::dispatch(&root, "GET", "/api/core/policy/config", &[]);
        assert_eq!(config.status, "200 OK", "{}", config.body);
        let value: Value = serde_json::from_str(&config.body).unwrap();
        assert_eq!(value["ok"], true);
        for key in ["outsideWrite", "hardProtectedPaths", "builtinBlacklist"] {
            assert!(value.get(key).is_some(), "缺字段 {key}: {}", config.body);
        }

        let body = json_body(json!({
            "sessionId": "policy-route-test",
            "workspace": workspace.to_string_lossy(),
            "tool": "write",
            "target": r"src\lib.rs",
        }));
        let eval = super::super::dispatch(&root, "POST", "/api/core/policy/eval", &body);
        assert_eq!(eval.status, "200 OK", "{}", eval.body);
        let value: Value = serde_json::from_str(&eval.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["decision"], "allow", "{}", eval.body);

        let audit =
            lunac_core::paths::plugin_logs_dir(&root, "ai").join("security-audit.jsonl");
        assert!(audit.exists(), "策略评估必须追加审计：{audit:?}");
        let text = std::fs::read_to_string(&audit).unwrap();
        assert!(text.contains("policy-route-test"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
