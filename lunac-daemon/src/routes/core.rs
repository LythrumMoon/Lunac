//! Core launcher endpoints: search, launch, recency, clipboard, system catalog
//! and workspace selection.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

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
        let argument = format!("/select,{display}");
        match Command::new("explorer.exe").arg(argument).spawn() {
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
}
