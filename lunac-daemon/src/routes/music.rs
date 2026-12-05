//! Music state endpoints: local library, playlists, lyrics, Spotify and the
//! persisted playback position/volume/mode.

use std::path::Path;

use serde_json::{json, Map, Value};

use super::{body_json, query_param, Response};

fn state_path(root: &Path) -> std::path::PathBuf {
    root.join("ModuleData").join("music").join("music-state.json")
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
            "volume": 0.8,
            "mode": "off",
            "playing": false
        }
    })
}

fn load_state(root: &Path) -> Value {
    let raw = std::fs::read_to_string(state_path(root)).ok();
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
    std::fs::write(path, text).map_err(|error| error.to_string())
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
        ("POST", "library", _) => patch_section(root, "library", body, &["roots", "tracks"]),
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
            &["path", "title", "positionMs", "volume", "mode", "playing"],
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
        assert_eq!(state["playback"]["volume"], 0.8);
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
}
