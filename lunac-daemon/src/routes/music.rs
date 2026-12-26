//! Music state endpoints: local library, playlists, lyrics, Spotify and the
//! persisted playback position/volume/mode.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use super::{body_json, query_param, Response};
use lunac_core::paths;

/// Audio containers the library scanner understands (lowercase, no dot).
const AUDIO_EXTENSIONS: [&str; 9] = [
    "mp3", "flac", "wav", "ogg", "m4a", "aac", "opus", "wma", "webm",
];
/// How deep below each library root the scanner descends.
const SCAN_MAX_DEPTH: usize = 6;
/// Hard cap so a root such as `C:\` cannot stall the daemon.
const SCAN_MAX_TRACKS: usize = 5000;
/// Artist fallback when the file sits at a drive root with no folder name.
const UNKNOWN_ARTIST: &str = "未知艺术家";

/// R2：音乐状态只写 `state/music/music-state.json`。
fn state_path(root: &Path) -> std::path::PathBuf {
    paths::music_state_path(root)
}

/// 旧位置只做一次性只读回退；迁移本体在 `migration.rs`。
fn legacy_state_path(root: &Path) -> std::path::PathBuf {
    paths::legacy_module_data_dir(root)
        .join("music")
        .join("music-state.json")
}

fn default_state() -> Value {
    json!({
        "library": { "roots": [], "tracks": [] },
        "queues": [],
        "spotify": {
            "connected": false,
            "pending": false,
            "clientId": "",
            "port": 0,
            "device": "",
            "playlists": [],
            "devices": [],
            "nowPlaying": null
        },
        "playback": {
            "path": "",
            "title": "",
            "positionMs": 0,
            // 必须与 `lunac-core::player::DEFAULT_VOLUME` 一致：增益是
            // `3.16 × 滑块²`，0.56 才是单位增益（`3.16 × 0.56² ≈ 0.99`），
            // 往上 44% 是高响度推力区。
            "volume": 0.56,
            "mode": "off",
            "playing": false,
            "queueId": ""
        }
    })
}

fn load_state(root: &Path) -> Value {
    let raw = lunac_core::hot_config_cache::read_cached_string(&state_path(root)).or_else(|| {
        lunac_core::hot_config_cache::read_cached_string(&legacy_state_path(root))
    });
    match raw.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        Some(Value::Object(map)) => {
            let mut state = default_state();
            merge_object(state.as_object_mut().unwrap(), &map);
            state
        }
        _ => default_state(),
    }
}

fn save_state(root: &Path, state: &Value) -> Result<(), String> {
    let path = state_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|error| error.to_string())?;
    lunac_core::hot_config_cache::write_cached_string(&path, &text)
        .map_err(|error| error.to_string())
}

fn merge_object(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        match (target.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                merge_object(existing, incoming);
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Library scanning
// ---------------------------------------------------------------------------

/// Strip the Windows verbatim prefix (`\\?\` / `\\?\UNC\`) so persisted paths
/// match what the rest of the app (and the player) expects.
fn clean_path_string(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

/// Stable per-path identifier (FNV-1a 64, rendered as 16 hex chars).
fn track_id(path: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn audio_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    AUDIO_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

fn track_value(path: &Path, ext: &str) -> Value {
    let clean = clean_path_string(&path.to_string_lossy());
    let title = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().trim().to_string())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| clean.clone());
    let artist = path
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| UNKNOWN_ARTIST.to_string());
    let size_bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    json!({
        "id": track_id(&clean),
        "path": clean,
        "title": title,
        "artist": artist,
        "ext": ext,
        "sizeBytes": size_bytes,
    })
}

fn is_skipped_dir(name: &str) -> bool {
    if name.starts_with('.') || name.starts_with('$') {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "system volume information" | "recovery" | "windows"
    )
}

fn walk_music_dir(dir: &Path, depth: usize, tracks: &mut Vec<Value>) {
    if depth > SCAN_MAX_DEPTH || tracks.len() >= SCAN_MAX_TRACKS {
        return;
    }
    // Unreadable entries (permissions, races) are skipped rather than failing
    // the whole scan; sorting keeps the persisted order deterministic.
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if tracks.len() >= SCAN_MAX_TRACKS {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if !is_skipped_dir(&name) {
                walk_music_dir(&entry.path(), depth + 1, tracks);
            }
        } else if file_type.is_file() {
            let path = entry.path();
            if let Some(ext) = audio_extension(&path) {
                tracks.push(track_value(&path, &ext));
            }
        }
    }
}

/// Recursively collect audio files below every existing library root.
///
/// Hidden/system directories are skipped, the walk is depth- and count-bounded,
/// and every unreadable entry is ignored so one bad folder cannot break the scan.
pub fn scan_music_roots(roots: &[String]) -> Vec<Value> {
    let mut tracks = Vec::new();
    for root in roots {
        let root = root.trim();
        if root.is_empty() {
            continue;
        }
        let path = Path::new(root);
        if path.is_dir() {
            walk_music_dir(path, 0, &mut tracks);
        }
        if tracks.len() >= SCAN_MAX_TRACKS {
            break;
        }
    }
    tracks
}

fn root_strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn is_string_array(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string))
}

/// `POST /api/music/library`: patch roots/tracks, scanning roots automatically.
///
/// An optional `appendRoots` array adds new folders without replacing the
/// existing roots; duplicates are ignored case-insensitively.
fn update_library(root: &Path, body: &[u8]) -> Response {
    let patch = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(patch) = patch.as_object() else {
        return Response::error("400 Bad Request", "body must be a JSON object");
    };
    if patch
        .keys()
        .any(|key| !matches!(key.as_str(), "roots" | "tracks" | "appendRoots"))
    {
        return Response::error("400 Bad Request", "unknown music state field");
    }
    if let Some(roots) = patch.get("roots") {
        if !is_string_array(roots) {
            return Response::error("400 Bad Request", "roots must be an array of paths");
        }
    }
    let mut patch = patch.clone();
    let append_roots = match patch.remove("appendRoots") {
        Some(value) if !is_string_array(&value) => {
            return Response::error("400 Bad Request", "appendRoots must be an array of paths");
        }
        value => value.map(|value| root_strings(Some(&value))),
    };
    let mut state = load_state(root);
    {
        let Some(library) = state.get_mut("library").and_then(Value::as_object_mut) else {
            return Response::error("500 Internal Server Error", "music state is corrupt");
        };
        merge_object(library, &patch);
        // `appendRoots` is a request-only field and must never be persisted.
        library.remove("appendRoots");
        if let Some(append_roots) = append_roots {
            let mut roots = root_strings(library.get("roots"));
            let mut known: Vec<String> = roots
                .iter()
                .map(|root| root.trim().to_lowercase())
                .collect();
            for root in append_roots {
                let root = root.trim();
                if root.is_empty() {
                    continue;
                }
                let key = root.to_lowercase();
                if known.iter().any(|existing| existing == &key) {
                    continue;
                }
                known.push(key);
                roots.push(root.to_string());
            }
            library.insert(
                "roots".to_string(),
                Value::Array(
                    roots
                        .iter()
                        .map(|root| Value::String(root.clone()))
                        .collect(),
                ),
            );
            // Appending always rescans the combined roots, even when the body
            // also carried an explicit track list.
            library.insert("tracks".to_string(), Value::Array(scan_music_roots(&roots)));
        } else if patch.contains_key("roots") && !patch.contains_key("tracks") {
            // Updating roots without an explicit track list means "rescan now":
            // this is the path the renderer's folder picker takes.
            let roots = root_strings(library.get("roots"));
            library.insert("tracks".to_string(), Value::Array(scan_music_roots(&roots)));
        }
    }
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, "library": state["library"].clone() }))
}

/// Folders explicitly requested by a `POST /api/music/scan` body.
///
/// Returns `None` when the body is empty or `{}`, which means "rescan the
/// persisted roots". A body that names `path`/`roots` is scanned in isolation
/// and never touches the stored library.
fn scan_targets(body: &[u8]) -> Result<Option<Vec<String>>, String> {
    if body.is_empty() {
        return Ok(None);
    }
    let value = body_json(body)?;
    let Some(object) = value.as_object() else {
        return Err("body must be a JSON object".to_string());
    };
    // Only a body that actually names folders requests an isolated scan; an
    // empty object (or one without `path`/`roots`) keeps the old rescan mode.
    if !object.contains_key("path") && !object.contains_key("roots") {
        return Ok(None);
    }
    let mut targets = Vec::new();
    if let Some(path) = object.get("path") {
        let path = path
            .as_str()
            .ok_or_else(|| "path must be a string".to_string())?;
        targets.push(path.to_string());
    }
    if let Some(roots) = object.get("roots") {
        if !is_string_array(roots) {
            return Err("roots must be an array of paths".to_string());
        }
        targets.extend(root_strings(Some(roots)));
    }
    Ok(Some(targets))
}

/// `POST /api/music/scan`: rescan persisted roots, or just the folders named in
/// the body when `{path}` / `{roots}` are supplied.
fn rescan_library(root: &Path, body: &[u8]) -> Response {
    let targets = match scan_targets(body) {
        Ok(targets) => targets,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    // An explicit target scan is a preview: it neither persists the scanned
    // folders nor replaces the stored track list.
    if let Some(targets) = targets {
        let tracks = scan_music_roots(&targets);
        return Response::ok(json!({
            "ok": true,
            "count": tracks.len(),
            "tracks": tracks
        }));
    }
    let mut state = load_state(root);
    let roots = root_strings(
        state
            .get("library")
            .and_then(|library| library.get("roots")),
    );
    let tracks = scan_music_roots(&roots);
    {
        let Some(library) = state.get_mut("library").and_then(Value::as_object_mut) else {
            return Response::error("500 Internal Server Error", "music state is corrupt");
        };
        library.insert("tracks".to_string(), Value::Array(tracks.clone()));
    }
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, "count": tracks.len(), "tracks": tracks }))
}

/// Wrap a `lunac_core::player` JSON reply (`{ok,error,data}`) as an HTTP response.
/// 该路径是否在已扫描的音乐库里（`GET /api/music/file` 的白名单）。
fn library_has_path(root: &Path, path: &str) -> bool {
    let wanted = clean_path_string(path);
    if wanted.is_empty() {
        return false;
    }
    let state = load_state(root);
    let Some(tracks) = state
        .get("library")
        .and_then(|library| library.get("tracks"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    tracks.iter().any(|track| {
        track
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|candidate| clean_path_string(candidate) == wanted)
    })
}

fn player_response(raw: String) -> Response {
    match serde_json::from_str::<Value>(&raw) {
        Ok(value) if value.get("ok").and_then(Value::as_bool) == Some(true) => Response::ok(value),
        Ok(value) => Response::json("400 Bad Request", value),
        Err(error) => Response::error(
            "500 Internal Server Error",
            format!("bad player JSON: {error}"),
        ),
    }
}

fn player_reply_ok(raw: &str) -> bool {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.get("ok").and_then(Value::as_bool))
        == Some(true)
}

// ── Rust-side auto-advance queue controller ─────────────────────────────

static MONITOR_GENERATION: AtomicU64 = AtomicU64::new(0);

fn stop_playback_monitor() {
    MONITOR_GENERATION.fetch_add(1, Ordering::SeqCst);
}

fn random_seed() -> usize {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    (nanos ^ (MONITOR_GENERATION.load(Ordering::Relaxed) << 7)) as usize
}

fn track_title_lookup(state: &Value, path: &str) -> String {
    state["library"]["tracks"]
        .as_array()
        .and_then(|tracks| {
            tracks.iter().find_map(|track| {
                (track["path"].as_str() == Some(path))
                    .then(|| track["title"].as_str().map(str::to_string))
                    .flatten()
            })
        })
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| {
            Path::new(path)
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string())
        })
}

fn active_paths(state: &Value, queue_id: &str) -> Vec<String> {
    let queue_id = queue_id.trim();
    if !queue_id.is_empty() {
        if let Some(queue) = state["queues"].as_array().and_then(|queues| {
            queues
                .iter()
                .find(|queue| queue["id"].as_str() == Some(queue_id))
        }) {
            let paths: Vec<String> = queue["paths"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !paths.is_empty() {
                return paths;
            }
        }
    }
    state["library"]["tracks"]
        .as_array()
        .map(|tracks| {
            tracks
                .iter()
                .filter_map(|track| track["path"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn save_playback_patch(root: &Path, patch: &[(&str, Value)]) {
    let mut state = load_state(root);
    if let Some(playback) = state.get_mut("playback").and_then(Value::as_object_mut) {
        for (key, value) in patch {
            playback.insert((*key).to_string(), value.clone());
        }
    }
    let _ = save_state(root, &state);
}

/// Advance to the next track when the current one ended naturally. Returns
/// `true` when a new track started (and its monitor was armed).
fn auto_advance(root: &Path, finished_path: &str) -> bool {
    let mut state = load_state(root);
    let mode = state["playback"]["mode"]
        .as_str()
        .unwrap_or("off")
        .to_string();
    let queue_id = state["playback"]["queueId"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let paths = active_paths(&state, &queue_id);
    let Some(next) = lunac_core::music::next_track_path(&paths, finished_path, &mode, random_seed())
    else {
        state["playback"]["playing"] = Value::Bool(false);
        let _ = save_state(root, &state);
        return false;
    };
    let reply = lunac_core::player::play_with_loudness_json(root, &next, true, None);
    if !player_reply_ok(&reply) {
        state["playback"]["playing"] = Value::Bool(false);
        let _ = save_state(root, &state);
        return false;
    }
    let title = track_title_lookup(&state, &next);
    if let Some(playback) = state.get_mut("playback").and_then(Value::as_object_mut) {
        playback.insert("path".to_string(), Value::String(next.clone()));
        playback.insert("title".to_string(), Value::String(title));
        playback.insert("positionMs".to_string(), json!(0));
        playback.insert("playing".to_string(), Value::Bool(true));
    }
    let _ = save_state(root, &state);
    start_playback_monitor(root, next);
    true
}

/// Watch the current track without polling: rodio's end-of-track source wakes
/// this thread through `player::wait_player_event`. Runs independently of the
/// MusicWindow renderer, so minimized/hidden windows keep advancing seamlessly.
fn start_playback_monitor(root: &Path, expected_path: String) {
    let root = root.to_path_buf();
    let generation = MONITOR_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = std::thread::Builder::new()
        .name("lunac-music-advance".to_string())
        .spawn(move || {
            let mut seen = lunac_core::player::player_event_seq();
            loop {
                if MONITOR_GENERATION.load(Ordering::SeqCst) != generation {
                    return;
                }
                let status = lunac_core::player::status_snapshot();
                if !status.active || !status.playing {
                    if !status.active && status.path == expected_path {
                        let _ = auto_advance(&root, &expected_path);
                    }
                    return;
                }
                let Some(event) =
                    lunac_core::player::wait_player_event(seen, Duration::from_secs(2))
                else {
                    continue;
                };
                seen = event;
                if MONITOR_GENERATION.load(Ordering::SeqCst) != generation {
                    return;
                }
                let status = lunac_core::player::status_snapshot();
                if !status.active {
                    if status.path == expected_path {
                        let _ = auto_advance(&root, &expected_path);
                    }
                    return;
                }
                if !status.playing {
                    return;
                }
            }
        });
}

/// Music-1/M-2：响度档位 → 前级增益（与用户音量滑块独立相乘）。
///
/// 三档刻意拉开差距，且都在 `loudness_gain` 的合法范围内（`0.25..=6.3`）：
///   · `off`（关）= 1.0（原样，不加响度）；
///   · `standard`（标准）= 1.0（只抬弱不压强：≥ -11 LUFS 的曲目不往下砍，
///     真正增益由前端按实测 LUFS 算）；
///   · `loud`（响亮 / -11 LUFS）= 2.0。
fn loudness_gain_for_mode(mode: &str) -> Option<f32> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "off" => Some(1.0),
        "standard" => Some(1.0),
        "loud" => Some(2.0),
        _ => None,
    }
}

/// Parse LRC text into `[{timeMs,text}]`, skipping metadata and empty lines.
pub fn parse_lrc(text: &str) -> Vec<Value> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Some(close) = raw.find(']') else {
            continue;
        };
        let tag = &raw[1..close];
        let body = raw[close + 1..].trim();
        if body.is_empty() {
            continue;
        }
        let mut parts = tag.split(':');
        let Some(minutes) = parts.next().and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        let Some(seconds) = parts.next() else {
            continue;
        };
        let Ok(seconds) = seconds.parse::<f64>() else {
            continue;
        };
        let time_ms = (minutes as f64 * 60_000.0 + seconds * 1000.0).round() as u64;
        lines.push(json!({ "timeMs": time_ms, "text": body }));
    }
    lines.sort_by_key(|line| line["timeMs"].as_u64().unwrap_or(0));
    lines
}

fn patch_section(root: &Path, section: &str, body: &[u8], allowed: &[&str]) -> Response {
    let patch = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(patch) = patch.as_object() else {
        return Response::error("400 Bad Request", "body must be a JSON object");
    };
    if patch.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Response::error("400 Bad Request", "unknown music state field");
    }
    let mut state = load_state(root);
    let Some(target) = state.get_mut(section).and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "music state is corrupt");
    };
    merge_object(target, patch);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, section: state[section].clone() }))
}

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    let mut parts = rest.split('/');
    let action = parts.next().unwrap_or("");
    let sub = parts.next().unwrap_or("");
    match (method, action, sub) {
        ("GET", "state", _) => Response::ok(json!({ "ok": true, "state": load_state(root) })),
        ("GET", "library", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "library": state["library"].clone() }))
        }
        ("POST", "library", _) => update_library(root, body),
        ("POST", "scan", _) => rescan_library(root, body),
        ("GET", "queues", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "queues": state["queues"].clone() }))
        }
        ("POST", "queues", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            if !value.is_array() {
                return Response::error("400 Bad Request", "queues must be an array");
            }
            let mut state = load_state(root);
            state["queues"] = value;
            if let Err(error) = save_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "queues": state["queues"].clone() }))
        }
        ("GET", "playback", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "playback": state["playback"].clone() }))
        }
        ("POST", "playback", _) => patch_section(
            root,
            "playback",
            body,
            &[
                "path",
                "title",
                "positionMs",
                "volume",
                "mode",
                "playing",
                "queueId",
            ],
        ),
        ("GET", "spotify", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "spotify": state["spotify"].clone() }))
        }
        ("POST", "spotify", "connect") => patch_section(
            root,
            "spotify",
            br#"{"pending":true}"#,
            &["pending"],
        ),
        ("POST", "spotify", "disconnect") => patch_section(
            root,
            "spotify",
            br#"{"connected":false,"pending":false,"device":"","nowPlaying":null}"#,
            &["connected", "pending", "device", "nowPlaying"],
        ),
        ("POST", "spotify", _) => patch_section(
            root,
            "spotify",
            body,
            &[
                "connected",
                "pending",
                "clientId",
                "port",
                "device",
                "playlists",
                "devices",
                "nowPlaying",
            ],
        ),
        ("POST", "play", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(object) = value.as_object() else {
                return Response::error("400 Bad Request", "body must be a JSON object");
            };
            let path = object
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty());
            let Some(path) = path else {
                return Response::error("400 Bad Request", "path is required");
            };
            let autoplay = object
                .get("autoplay")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            // Music-1：可选携带响度前级增益（`loudnessGain` 优先，否则 `loudnessMode`）。
            let loudness_gain = object
                .get("loudnessGain")
                .and_then(Value::as_f64)
                .map(|gain| gain as f32)
                .or_else(|| {
                    object
                        .get("loudnessMode")
                        .and_then(Value::as_str)
                        .and_then(loudness_gain_for_mode)
                });
            let queue_id = object
                .get("queueId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let mode = object
                .get("mode")
                .and_then(Value::as_str)
                .filter(|mode| matches!(*mode, "off" | "shuffle" | "repeat_all" | "repeat_one"))
                .map(str::to_string);
            let raw = lunac_core::player::play_with_loudness_json(
                root,
                path,
                autoplay,
                loudness_gain,
            );
            if player_reply_ok(&raw) {
                let mut state = load_state(root);
                let title = track_title_lookup(&state, path);
                if let Some(playback) = state.get_mut("playback").and_then(Value::as_object_mut) {
                    playback.insert("path".to_string(), Value::String(path.to_string()));
                    playback.insert("title".to_string(), Value::String(title));
                    playback.insert("positionMs".to_string(), json!(0));
                    playback.insert("playing".to_string(), Value::Bool(autoplay));
                    if let Some(queue_id) = queue_id {
                        playback.insert("queueId".to_string(), Value::String(queue_id));
                    }
                    if let Some(mode) = mode {
                        playback.insert("mode".to_string(), Value::String(mode));
                    }
                }
                let _ = save_state(root, &state);
                if autoplay {
                    start_playback_monitor(root, path.to_string());
                } else {
                    stop_playback_monitor();
                }
            }
            player_response(raw)
        }
        ("POST", "pause", _) => {
            let raw = lunac_core::player::pause_json();
            if player_reply_ok(&raw) {
                stop_playback_monitor();
                save_playback_patch(root, &[("playing", Value::Bool(false))]);
            }
            player_response(raw)
        }
        ("POST", "resume", _) => {
            let raw = lunac_core::player::resume_json();
            if player_reply_ok(&raw) {
                save_playback_patch(root, &[("playing", Value::Bool(true))]);
                let path = lunac_core::player::status_snapshot().path;
                if !path.is_empty() {
                    start_playback_monitor(root, path);
                }
            }
            player_response(raw)
        }
        ("POST", "stop", _) => {
            let raw = lunac_core::player::stop_json();
            if player_reply_ok(&raw) {
                stop_playback_monitor();
                save_playback_patch(
                    root,
                    &[("playing", Value::Bool(false)), ("positionMs", json!(0))],
                );
            }
            player_response(raw)
        }
        ("POST", "seek", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(position_ms) = value.get("positionMs").and_then(Value::as_u64) else {
                return Response::error("400 Bad Request", "positionMs is required");
            };
            let raw = lunac_core::player::seek_json(position_ms);
            if player_reply_ok(&raw) {
                save_playback_patch(root, &[("positionMs", json!(position_ms))]);
            }
            player_response(raw)
        }
        ("POST", "volume", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(volume) = value.get("volume").and_then(Value::as_f64) else {
                return Response::error("400 Bad Request", "volume is required");
            };
            player_response(lunac_core::player::volume_json(volume as f32))
        }
        // Music-1：响度前级增益（与音量滑块独立相乘，不再被 min(1.0) 砍平）。
        ("POST", "loudness", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let gain = value
                .get("gain")
                .and_then(Value::as_f64)
                .map(|gain| gain as f32)
                .or_else(|| {
                    value
                        .get("mode")
                        .and_then(Value::as_str)
                        .and_then(loudness_gain_for_mode)
                });
            let Some(gain) = gain else {
                return Response::error("400 Bad Request", "gain or mode is required");
            };
            player_response(lunac_core::player::loudness_json(gain))
        }
        ("GET", "player-status", _) => player_response(lunac_core::player::status_json()),
        ("GET", "lyrics", _) => {
            let path = query_param(target, "path").unwrap_or_default();
            if path.is_empty() {
                return Response::error("400 Bad Request", "path is required");
            }
            let lrc_path = std::path::Path::new(&path).with_extension("lrc");
            match std::fs::read_to_string(&lrc_path) {
                Ok(text) => Response::ok(json!({ "ok": true, "lines": parse_lrc(&text) })),
                Err(_) => Response::ok(json!({ "ok": true, "lines": [] })),
            }
        }
        // 本地播放响度估算：渲染层需要原始字节做 Web Audio 解码（AudioBuffer），
        // 才能算出每首歌的 RMS / LUFS。与封面同样只读库里已扫描的文件。
        ("GET", "file", _) => {
            let path = query_param(target, "path").unwrap_or_default();
            let path = path.trim();
            if path.is_empty() {
                return Response::error("400 Bad Request", "path is required");
            }
            // 只能读音乐库里已扫描的音频文件，不接受任意路径。
            if !library_has_path(root, path) {
                return Response::error("403 Forbidden", "path is not in the music library");
            }
            match std::fs::read(path) {
                Ok(bytes) => Response::bytes("200 OK", "application/octet-stream", bytes),
                Err(error) => Response::error("404 Not Found", format!("cannot read {path}: {error}")),
            }
        }
        _ => Response::error("404 Not Found", "unknown music action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-music-{name}-{}-{}",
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
    fn default_music_state_has_playback_and_spotify() {
        let state = default_state();
        assert_eq!(state["playback"]["playing"], false);
        // 与 lunac_core::player::DEFAULT_VOLUME 同步：0.56 才是单位增益。
        assert_eq!(state["playback"]["volume"], 0.56);
        assert_eq!(
            state["playback"]["volume"].as_f64().unwrap() as f32,
            lunac_core::player::default_volume()
        );
        assert_eq!(state["spotify"]["connected"], false);
        assert_eq!(state["queues"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn merges_playback_queues_and_spotify_and_persists() {
        let root = temp_root("merge");
        let response = dispatch(
            &root,
            "POST",
            "playback",
            "",
            br#"{"path":"D:/a.flac","title":"A","playing":true,"positionMs":1200}"#,
        );
        assert_eq!(response.status, "200 OK");
        let response = dispatch(
            &root,
            "POST",
            "queues",
            "",
            br#"[{"id":"q1","name":"Favorites","paths":["D:/a.flac"]}]"#,
        );
        assert_eq!(response.status, "200 OK");
        dispatch(
            &root,
            "POST",
            "spotify",
            "",
            br#"{"connected":true,"device":"desk","playlists":[{"id":"p1","name":"Mix"}]}"#,
        );
        let state = load_state(&root);
        assert_eq!(state["playback"]["title"], "A");
        assert_eq!(state["playback"]["playing"], true);
        assert_eq!(state["playback"]["positionMs"], 1200);
        assert_eq!(state["queues"][0]["name"], "Favorites");
        assert_eq!(state["spotify"]["connected"], true);
        assert_eq!(state["spotify"]["playlists"][0]["name"], "Mix");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_unknown_playback_fields() {
        let root = temp_root("invalid");
        let response = dispatch(&root, "POST", "playback", "", br#"{"bogus":1}"#);
        assert_eq!(response.status, "400 Bad Request");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parses_lrc_timestamps() {
        let lines = parse_lrc("[00:01.50]hello\n[00:12.00]world\nnoise\n[ar:artist]");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["timeMs"], 1500);
        assert_eq!(lines[0]["text"], "hello");
        assert_eq!(lines[1]["timeMs"], 12000);
    }

    #[test]
    fn strips_windows_verbatim_prefix_from_paths() {
        assert_eq!(clean_path_string(r"\\?\C:\Music\a.mp3"), r"C:\Music\a.mp3");
        assert_eq!(
            clean_path_string(r"\\?\UNC\server\share\a.mp3"),
            r"\\server\share\a.mp3"
        );
        assert_eq!(clean_path_string(r"C:\Music\a.mp3"), r"C:\Music\a.mp3");
    }

    #[test]
    fn library_roots_scan_audio_files_and_persist_clean_paths() {
        let root = temp_root("scan");
        let album = root.join("Music").join("Album");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::write(album.join("Song One.mp3"), b"fake mp3 payload").unwrap();
        std::fs::write(album.join("Song Two.flac"), b"fake flac payload").unwrap();
        std::fs::write(album.join("notes.txt"), b"not audio").unwrap();
        std::fs::write(root.join("Music").join("cover.jpg"), b"not audio").unwrap();

        let body = json!({
            "roots": [root.join("Music").to_string_lossy().to_string()],
        })
        .to_string();
        let response = dispatch(&root, "POST", "library", "", body.as_bytes());
        assert_eq!(response.status, "200 OK");

        let state = load_state(&root);
        let tracks = state["library"]["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 2, "only audio files belong in the library");

        let mut titles: Vec<&str> = tracks
            .iter()
            .filter_map(|track| track["title"].as_str())
            .collect();
        titles.sort_unstable();
        assert_eq!(titles, vec!["Song One", "Song Two"]);

        for track in tracks {
            let path = track["path"].as_str().unwrap();
            assert!(!path.starts_with(r"\\?\"), "verbatim prefix leaked: {path}");
            assert!(!path.ends_with(".txt"));
            assert_eq!(track["artist"], "Album");
            assert!(track["sizeBytes"].as_u64().unwrap() > 0);
            let ext = track["ext"].as_str().unwrap();
            assert!(matches!(ext, "mp3" | "flac"));
            assert!(path.ends_with(&format!(".{ext}")));
            assert!(!track["id"].as_str().unwrap().is_empty());
        }

        // The scanned list is persisted, not just returned.
        let raw = std::fs::read_to_string(state_path(&root)).unwrap();
        assert!(raw.contains("Song One"));
        assert!(raw.contains("Song Two"));
        assert!(!raw.contains("notes.txt"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scan_route_refreshes_tracks_for_persisted_roots() {
        let root = temp_root("rescan");
        let music = root.join("Library");
        std::fs::create_dir_all(music.join("Nested")).unwrap();
        std::fs::write(music.join("Nested").join("first.ogg"), b"one").unwrap();

        let body = json!({ "roots": [music.to_string_lossy().to_string()] }).to_string();
        assert_eq!(
            dispatch(&root, "POST", "library", "", body.as_bytes()).status,
            "200 OK"
        );

        std::fs::write(music.join("second.wav"), b"two").unwrap();
        let response = dispatch(&root, "POST", "scan", "", b"");
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["count"], 2);
        assert_eq!(value["tracks"].as_array().unwrap().len(), 2);
        assert_eq!(
            load_state(&root)["library"]["tracks"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scan_route_with_path_scans_without_mutating_persisted_roots() {
        let root = temp_root("scan-path");
        let library = root.join("Library");
        let scratch = root.join("Scratch");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(scratch.join("Album")).unwrap();
        std::fs::write(library.join("kept.mp3"), b"one").unwrap();
        std::fs::write(scratch.join("Album").join("preview one.flac"), b"two").unwrap();
        std::fs::write(scratch.join("Album").join("preview two.wav"), b"three").unwrap();

        let body = json!({ "roots": [library.to_string_lossy().to_string()] }).to_string();
        assert_eq!(
            dispatch(&root, "POST", "library", "", body.as_bytes()).status,
            "200 OK"
        );

        let body = json!({ "path": scratch.to_string_lossy().to_string() }).to_string();
        let response = dispatch(&root, "POST", "scan", "", body.as_bytes());
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["count"], 2);
        assert_eq!(value["tracks"].as_array().unwrap().len(), 2);

        // The preview scan must not persist the requested folder...
        let state = load_state(&root);
        let roots = state["library"]["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0], library.to_string_lossy().to_string());
        // ...nor replace the library's previously scanned tracks.
        assert_eq!(state["library"]["tracks"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn library_append_roots_keeps_existing_roots_and_scans_combined() {
        let root = temp_root("append-roots");
        let first = root.join("First");
        let second = root.join("Second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(first.join("one.mp3"), b"one").unwrap();
        std::fs::write(second.join("two.flac"), b"two").unwrap();

        let body = json!({ "roots": [first.to_string_lossy().to_string()] }).to_string();
        assert_eq!(
            dispatch(&root, "POST", "library", "", body.as_bytes()).status,
            "200 OK"
        );

        // The uppercase duplicate must be ignored case-insensitively.
        let body = json!({
            "appendRoots": [
                second.to_string_lossy().to_string(),
                second.to_string_lossy().to_uppercase(),
            ],
        })
        .to_string();
        let response = dispatch(&root, "POST", "library", "", body.as_bytes());
        assert_eq!(response.status, "200 OK");

        let state = load_state(&root);
        let library = state["library"].as_object().unwrap();
        let roots: Vec<&str> = library["roots"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            roots,
            vec![
                first.to_string_lossy().as_ref(),
                second.to_string_lossy().as_ref(),
            ]
        );
        assert!(
            library.get("appendRoots").is_none(),
            "appendRoots must not be persisted"
        );

        let mut titles: Vec<&str> = library["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|track| track["title"].as_str())
            .collect();
        titles.sort_unstable();
        assert_eq!(titles, vec!["one", "two"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn player_status_route_returns_valid_json() {
        let root = temp_root("player-status");
        let response = dispatch(&root, "GET", "player-status", "", b"");
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true);
        assert!(value["data"].is_object());
        assert_eq!(value["data"]["active"], false);
        assert_eq!(value["data"]["playing"], false);
        assert!(value["data"]["volume"].as_f64().is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Music-1：`POST /api/music/loudness` 必须把三档响度分开（不再被 min(1.0) 砍平），
    /// 并把响应体里带上 `loudnessGain`。
    #[test]
    fn loudness_route_applies_gain_and_exposes_it_in_the_player_dto() {
        let root = temp_root("loudness");
        assert_eq!(loudness_gain_for_mode("off"), Some(1.0));
        assert_eq!(loudness_gain_for_mode("standard"), Some(1.0));
        assert_eq!(loudness_gain_for_mode("loud"), Some(2.0));
        assert_eq!(loudness_gain_for_mode("nope"), None);

        // 按档位：响亮 > 标准 ≥ 关（M-2：标准档不再往下砍增益，只抬弱不压强）。
        let mut gains = Vec::new();
        for mode in ["off", "standard", "loud"] {
            let body = format!(r#"{{ "mode": "{mode}" }}"#);
            let response = dispatch(&root, "POST", "loudness", "", body.as_bytes());
            assert_eq!(response.status, "200 OK", "{}", response.body);
            let value: Value = serde_json::from_str(&response.body).unwrap();
            assert_eq!(value["ok"], true);
            let gain = value["data"]["loudnessGain"]
                .as_f64()
                .unwrap_or_else(|| panic!("loudnessGain missing: {}", response.body));
            gains.push(gain);
        }
        assert!(
            gains[0] <= gains[1] && gains[1] <= gains[2] && gains[0] < gains[2],
            "响亮档必须大于关档：{gains:?}"
        );

        // 显式 gain：超过合法范围被夹紧，非法请求 400。
        let response = dispatch(&root, "POST", "loudness", "", br#"{ "gain": 9.0 }"#);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert!(value["data"]["loudnessGain"].as_f64().unwrap() <= 6.31);
        let bad = dispatch(&root, "POST", "loudness", "", br#"{}"#);
        assert_eq!(bad.status, "400 Bad Request", "{}", bad.body);
        // 还原默认。
        let _ = dispatch(&root, "POST", "loudness", "", br#"{ "gain": 1.0 }"#);
        let _ = std::fs::remove_dir_all(root);
    }
}
