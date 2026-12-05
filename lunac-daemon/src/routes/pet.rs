//! Desktop pet state endpoints.
//!
//! The Electron pet window loads the existing `pet/host.html`; this route keeps
//! its configuration / proactive / voice state in the daemon data root so both
//! the pet window and the Pet Console read one source of truth.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::{body_json, Response};

fn state_path(root: &Path) -> PathBuf {
    root.join("ModuleData").join("pet").join("pet-state.json")
}

fn default_state() -> Value {
    json!({
        "config": {
            "image": "",
            "model": "",
            "scale": 1.0,
            "offsetX": 0.0,
            "offsetY": 0.0,
            "rotation": 0.0,
            "clickThrough": false,
            "topmost": true,
            "visible": true,
            "winW": 320.0,
            "winH": 510.0
        },
        "proactive": {
            "enabled": false,
            "intervalSec": 300,
            "dailyCap": 20,
            "pollSec": 45,
            "gapSec": 90,
            "diffThreshold": 0.15
        },
        "voice": {
            "enabled": false,
            "voice": "",
            "rate": 1.0,
            "volume": 1.0,
            "asr": false
        },
        "persona": {
            "activePetPersonaId": "",
            "startupHotkeyResume": true
        }
    })
}

fn load_state(root: &Path) -> Value {
    let path = state_path(root);
    let text = std::fs::read_to_string(path).ok();
    match text.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) {
        Some(Value::Object(map)) => {
            let mut base = default_state();
            merge_object(base.as_object_mut().unwrap(), &map);
            base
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

fn patch_section(root: &Path, section: &str, body: &[u8]) -> Response {
    let patch = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(patch) = patch.as_object() else {
        return Response::error("400 Bad Request", "body must be a JSON object");
    };
    let mut state = load_state(root);
    let Some(target) = state.get_mut(section).and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "pet state is corrupt");
    };
    merge_object(target, patch);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, section: state[section].clone() }))
}

pub fn dispatch(root: &Path, method: &str, rest: &str, _target: &str, body: &[u8]) -> Response {
    let action = rest.split('/').next().unwrap_or("");
    match (method, action) {
        ("GET", "status") => Response::ok(json!({ "ok": true, "state": load_state(root) })),
        ("GET", "config") => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "config": state["config"].clone() }))
        }
        ("POST", "config") => patch_section(root, "config", body),
        ("GET", "proactive") => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "proactive": state["proactive"].clone() }))
        }
        ("POST", "proactive") => patch_section(root, "proactive", body),
        ("GET", "voice") => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "voice": state["voice"].clone() }))
        }
        ("POST", "voice") => patch_section(root, "voice", body),
        ("GET", "persona") => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "persona": state["persona"].clone() }))
        }
        ("POST", "persona") => {
            let patch = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(patch) = patch.as_object() else {
                return Response::error("400 Bad Request", "body must be a JSON object");
            };
            let mut state = load_state(root);
            let Some(persona) = state.get_mut("persona").and_then(Value::as_object_mut) else {
                return Response::error("500 Internal Server Error", "pet state is corrupt");
            };
            merge_object(persona, patch);
            if let Err(error) = save_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "persona": state["persona"].clone() }))
        }
        ("GET", "personas") => {
            let path = root.join("config").join("personas.json");
            let presets = std::fs::read_to_string(path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .unwrap_or_else(|| json!({ "personas": [] }));
            Response::ok(json!({ "ok": true, "store": presets }))
        }
        _ => Response::error("404 Not Found", "unknown pet action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-pet-{name}-{}-{}",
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
    fn default_state_has_expected_pet_fields() {
        let state = default_state();
        assert_eq!(state["config"]["winW"], 320.0);
        assert_eq!(state["config"]["clickThrough"], false);
        assert_eq!(state["proactive"]["enabled"], false);
        assert_eq!(state["persona"]["startupHotkeyResume"], true);
    }

    #[test]
    fn merges_config_proactive_voice_and_persona() {
        let root = temp_root("merge");
        let (status, body) = (
            dispatch(
                &root,
                "POST",
                "config",
                "",
                br#"{"model":"a.model3.json","clickThrough":true,"winW":420}"#,
            )
            .status,
            dispatch(
                &root,
                "POST",
                "config",
                "",
                br#"{"model":"a.model3.json","clickThrough":true,"winW":420}"#,
            )
            .body,
        );
        assert_eq!(status, "200 OK");
        assert!(body.contains("a.model3.json"), "{body}");

        dispatch(
            &root,
            "POST",
            "proactive",
            "",
            br#"{"enabled":true,"intervalSec":60}"#,
        );
        dispatch(
            &root,
            "POST",
            "voice",
            "",
            br#"{"enabled":true,"voice":"zh-CN","asr":true}"#,
        );
        dispatch(
            &root,
            "POST",
            "persona",
            "",
            br#"{"activePetPersonaId":"pet-1"}"#,
        );

        let state = load_state(&root);
        assert_eq!(state["config"]["model"], "a.model3.json");
        assert_eq!(state["config"]["clickThrough"], true);
        assert_eq!(state["config"]["winW"], 420);
        assert_eq!(state["config"]["offsetX"], 0.0);
        assert_eq!(state["proactive"]["enabled"], true);
        assert_eq!(state["voice"]["asr"], true);
        assert_eq!(state["persona"]["activePetPersonaId"], "pet-1");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_non_object_payloads() {
        let root = temp_root("invalid");
        let response = dispatch(&root, "POST", "config", "", b"[1,2]");
        assert_eq!(response.status, "400 Bad Request");
        let _ = std::fs::remove_dir_all(root);
    }
}
