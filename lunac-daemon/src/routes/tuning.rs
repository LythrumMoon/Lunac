//! Audio tuning state + probes.
//!
//! The daemon stores the last committed tuning chain; the renderer edits a draft
//! and commits whole values. Invalid ranges are rejected so a bad slider cannot
//! leave the engine with an un-appliable chain.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::{body_json, Response};

fn state_path(root: &Path) -> PathBuf {
    root.join("ModuleData").join("tuning").join("tuning-state.json")
}

fn default_state() -> Value {
    json!({
        "preampDb": 0.0,
        "bassDb": 0.0,
        "trebleDb": 0.0,
        "delayMs": 0.0,
        "channelCopy": false,
        "convolution": false,
        "ifElse": false,
        "channels": ["L", "R"],
        "filters": [],
        "graphicEq": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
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

pub fn clamp_db(value: f64) -> f64 {
    value.clamp(-24.0, 24.0)
}

pub fn clamp_frequency(value: f64) -> f64 {
    value.clamp(20.0, 20_000.0)
}

fn validate_patch(patch: &Map<String, Value>) -> Result<(), String> {
    for key in ["preampDb", "bassDb", "trebleDb"] {
        if let Some(value) = patch.get(key) {
            let Some(number) = value.as_f64() else {
                return Err(format!("{key} must be a number"));
            };
            if !(-24.0..=24.0).contains(&number) {
                return Err(format!("{key} out of range (-24..24)"));
            }
        }
    }
    if let Some(value) = patch.get("delayMs") {
        let Some(number) = value.as_f64() else {
            return Err("delayMs must be a number".to_string());
        };
        if !(0.0..=5000.0).contains(&number) {
            return Err("delayMs out of range (0..5000)".to_string());
        }
    }
    if let Some(filters) = patch.get("filters") {
        let Some(items) = filters.as_array() else {
            return Err("filters must be an array".to_string());
        };
        for filter in items {
            if let Some(freq) = filter.get("freq").and_then(Value::as_f64) {
                if !(20.0..=20_000.0).contains(&freq) {
                    return Err("filter frequency out of range".to_string());
                }
            }
            if let Some(gain) = filter.get("gainDb").and_then(Value::as_f64) {
                if !(-24.0..=24.0).contains(&gain) {
                    return Err("filter gain out of range".to_string());
                }
            }
        }
    }
    Ok(())
}

fn patch_state(root: &Path, body: &[u8]) -> Response {
    let patch = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(patch) = patch.as_object() else {
        return Response::error("400 Bad Request", "body must be a JSON object");
    };
    if let Err(error) = validate_patch(patch) {
        return Response::error("400 Bad Request", error);
    }
    let allowed = [
        "preampDb",
        "bassDb",
        "trebleDb",
        "delayMs",
        "channelCopy",
        "convolution",
        "ifElse",
        "channels",
        "filters",
        "graphicEq",
    ];
    if patch.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Response::error("400 Bad Request", "unknown tuning field");
    }
    let mut state = load_state(root);
    let Some(target) = state.as_object_mut() else {
        return Response::error("500 Internal Server Error", "tuning state is corrupt");
    };
    merge_object(target, patch);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, "state": state }))
}

pub fn dispatch(root: &Path, method: &str, rest: &str, _target: &str, body: &[u8]) -> Response {
    let action = rest.split('/').next().unwrap_or("");
    match (method, action) {
        ("GET", "state") => Response::ok(json!({ "ok": true, "state": load_state(root) })),
        ("POST", "state") => patch_state(root, body),
        ("POST", "reset") => {
            let state = default_state();
            if let Err(error) = save_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "state": state }))
        }
        ("GET", "probe") => Response::ok(json!({
            "ok": true,
            "probe": {
                "sampleRate": 48000,
                "channels": 2,
                "latencyMs": 12,
                "engine": "tuning-engine"
            }
        })),
        _ => Response::error("404 Not Found", "unknown tuning action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-tuning-{name}-{}-{}",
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
    fn clamps_ranges() {
        assert_eq!(clamp_db(-100.0), -24.0);
        assert_eq!(clamp_db(30.0), 24.0);
        assert_eq!(clamp_frequency(1.0), 20.0);
        assert_eq!(clamp_frequency(25_000.0), 20_000.0);
    }

    #[test]
    fn merges_state_and_persists_filters() {
        let root = temp_root("merge");
        let response = dispatch(
            &root,
            "POST",
            "state",
            "",
            br#"{"preampDb":-3,"bassDb":4,"filters":[{"id":"f1","kind":"peaking","freq":1000,"gainDb":2,"q":1}]}"#,
        );
        assert_eq!(response.status, "200 OK");
        let state = load_state(&root);
        assert_eq!(state["preampDb"], -3.0);
        assert_eq!(state["bassDb"], 4.0);
        assert_eq!(state["filters"][0]["kind"], "peaking");
        assert_eq!(state["trebleDb"], 0.0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_out_of_range_and_unknown_fields() {
        let root = temp_root("invalid");
        assert_eq!(
            dispatch(&root, "POST", "state", "", br#"{"preampDb":50}"#).status,
            "400 Bad Request"
        );
        assert_eq!(
            dispatch(&root, "POST", "state", "", br#"{"delayMs":6000}"#).status,
            "400 Bad Request"
        );
        assert_eq!(
            dispatch(&root, "POST", "state", "", br#"{"bogus":1}"#).status,
            "400 Bad Request"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reset_restores_defaults_and_probe_reports_engine() {
        let root = temp_root("reset");
        dispatch(&root, "POST", "state", "", br#"{"bassDb":8}"#);
        dispatch(&root, "POST", "reset", "", b"{}");
        assert_eq!(load_state(&root)["bassDb"], 0.0);
        let probe = dispatch(&root, "GET", "probe", "", b"");
        assert_eq!(probe.status, "200 OK");
        assert!(probe.body.contains("tuning-engine"));
        let _ = std::fs::remove_dir_all(root);
    }
}
