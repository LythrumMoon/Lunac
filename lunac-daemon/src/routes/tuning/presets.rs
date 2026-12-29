//! 预设路由：列表、保存/应用与删除。

use super::*;

pub(super) fn list_presets(root: &Path) -> Response {
    let data = match core_data(root) {
        Ok(data) => data,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };
    let builtin: Vec<&str> = BUILTIN_PRESETS.to_vec();
    let user: Vec<String> = data
        .get("userPresets")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|name| name.to_string())
                .collect()
        })
        .unwrap_or_default();
    let items: Vec<Value> = builtin
        .iter()
        .map(|name| json!({ "name": name, "builtin": true }))
        .chain(
            user.iter()
                .map(|name| json!({ "name": name, "builtin": false })),
        )
        .collect();
    let all_names: Vec<String> = builtin
        .iter()
        .map(|name| name.to_string())
        .chain(user.iter().cloned())
        .collect();
    Response::ok(json!({
        "ok": true,
        "presets": all_names,
        "builtinPresets": builtin,
        "userPresets": user,
        "items": items,
    }))
}

pub(super) fn save_or_apply_preset(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let name = string_at(&value, &["name", "preset"])
        .map(|name| name.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        return Response::error("400 Bad Request", "preset name is required");
    }
    let action = string_at(&value, &["action"])
        .unwrap_or_else(|| "save".to_string())
        .to_ascii_lowercase();
    let result = if action == "apply" {
        core_result(&core_tuning::apply_preset_json(root, &name))
    } else {
        let overwrite = bool_at(&value, &["overwrite"]).unwrap_or(false);
        core_result(&core_tuning::preset_save_json(root, &name, overwrite))
    };
    if let Err(error) = result {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({
            "ok": true,
            "state": state,
            "presets": list_presets_value(root),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub(super) fn list_presets_value(root: &Path) -> Value {
    let response = list_presets(root);
    serde_json::from_str::<Value>(&response.body).unwrap_or(Value::Null)
}

pub(super) fn apply_preset(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let name = match string_at(&value, &["name", "preset"]) {
        Some(name) if !name.trim().is_empty() => name,
        _ => return Response::error("400 Bad Request", "preset name is required"),
    };
    if let Err(error) = core_result(&core_tuning::apply_preset_json(root, name.trim())) {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({
            "ok": true,
            "state": state,
            "presets": list_presets_value(root),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub(super) fn delete_preset(root: &Path, name: &str) -> Response {
    let name = name.trim();
    if name.is_empty() {
        return Response::error("400 Bad Request", "preset name is required");
    }
    if BUILTIN_PRESETS
        .iter()
        .any(|builtin| builtin.eq_ignore_ascii_case(name))
    {
        return Response::error("400 Bad Request", "built-in presets cannot be deleted");
    }
    if let Err(error) = core_result(&core_tuning::preset_delete_json(root, name)) {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({
            "ok": true,
            "state": state,
            "presets": list_presets_value(root),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}
