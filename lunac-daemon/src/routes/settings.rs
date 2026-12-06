//! Settings, appearance, AI settings and pricing endpoints.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::{agent, appearance, auto_start, capability_pack, chat_settings, hotkey, mcp_config, settings, skills_admin, usage};

fn json_or_empty(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
}

pub fn snapshot(root: &Path) -> Response {
    let update = settings::update_config(root);
    let update_json = json!({
        "checkOnStartup": update.check_on_startup,
        "autoInstall": update.auto_install,
    });
    Response::ok(json!({
        "ok": true,
        "searchEngine": settings::current(),
        "update": update_json,
        "appearance": json_or_empty(&appearance::config_json(root)),
        "themes": json_or_empty(&appearance::themes_json(root)),
        "systemTheme": json_or_empty(&appearance::system_theme_json()),
        "autoStart": json_or_empty(&auto_start::info_json()),
        "hotkey": hotkey::current_combo(root),
        "chat": json_or_empty(&chat_settings::snapshot_json(root)),
    }))
}

pub fn search_engine_get() -> Response {
    Response::ok(json!({ "ok": true, "engine": settings::current() }))
}

pub fn search_engine_set(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(engine) = value.get("engine").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "engine is required");
    };
    if settings::set(engine) {
        Response::ok(json!({ "ok": true, "engine": settings::current() }))
    } else {
        Response::error("400 Bad Request", format!("unknown search engine: {engine}"))
    }
}

pub fn update_get(root: &Path) -> Response {
    let update = settings::update_config(root);
    Response::ok(json!({
        "ok": true,
        "checkOnStartup": update.check_on_startup,
        "autoInstall": update.auto_install,
    }))
}

pub fn update_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(enabled) = value.get("enabled").and_then(Value::as_bool) else {
        return Response::error("400 Bad Request", "enabled is required");
    };
    match settings::set_update_auto(root, enabled) {
        Ok(update) => Response::ok(json!({
            "ok": true,
            "checkOnStartup": update.check_on_startup,
            "autoInstall": update.auto_install,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn appearance_get(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "config": json_or_empty(&appearance::config_json(root)) }))
}

pub fn appearance_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match appearance::save_config_patch(root, &value) {
        Ok(config) => Response::ok(json!({ "ok": true, "config": config })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn themes(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "themes": json_or_empty(&appearance::themes_json(root)) }))
}

pub fn theme_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    match appearance::set_theme_id(root, id) {
        Ok(actual) => Response::ok(json!({ "ok": true, "themeId": actual })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn system_theme() -> Response {
    Response::ok(json!({ "ok": true, "theme": json_or_empty(&appearance::system_theme_json()) }))
}

pub fn auto_start_get() -> Response {
    Response::ok(json!({ "ok": true, "info": json_or_empty(&auto_start::info_json()) }))
}

pub fn auto_start_set(body: &[u8]) -> Response {
    if std::env::var("LUNAC_DAEMON_ALLOW_SYSTEM").ok().as_deref() != Some("1") {
        return Response::error(
            "409 Conflict",
            "auto-start changes are owned by the desktop shell; set LUNAC_DAEMON_ALLOW_SYSTEM=1 to allow",
        );
    }
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(enabled) = value.get("enabled").and_then(Value::as_bool) else {
        return Response::error("400 Bad Request", "enabled is required");
    };
    match auto_start::set_enabled(enabled) {
        Ok(()) => Response::ok(json!({ "ok": true, "info": json_or_empty(&auto_start::info_json()) })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn hotkey_get(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "combo": hotkey::current_combo(root) }))
}

pub fn hotkey_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(combo) = value.get("combo").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "combo is required");
    };
    match hotkey::set_combo(root, combo) {
        Ok(()) => Response::ok(json!({ "ok": true, "combo": hotkey::current_combo(root) })),
        Err((code, error)) => Response::json(
            if code == 1 { "400 Bad Request" } else { "409 Conflict" },
            json!({ "ok": false, "error": error, "code": code }),
        ),
    }
}

// ── AI settings ─────────────────────────────────────────────────────

pub fn ai_models(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "config": agent::config_value(root) }))
}

pub fn ai_models_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    if !value.is_object() {
        return Response::error("400 Bad Request", "models payload must be an object");
    }
    match agent::save_config(root, &value) {
        Ok(()) => Response::ok(json!({ "ok": true, "config": agent::config_value(root) })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_personas(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "personas": json_or_empty(&chat_settings::personas_json(root)) }))
}

pub fn ai_personas_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::save_personas(root, &value) {
        Ok(saved) => Response::ok(json!({ "ok": true, "personas": json_or_empty(&saved) })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_personas_activate(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::activate_persona(root, &value) {
        Ok(saved) => Response::ok(json!({ "ok": true, "personas": json_or_empty(&saved) })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_skills(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "skills": json_or_empty(&skills_admin::list_json(root)) }))
}

pub fn ai_skills_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let result = skills_admin::save_json(root, &value);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

pub fn ai_skills_delete(root: &Path, target: &str) -> Response {
    let Some(key) = query_param(target, "key") else {
        return Response::error("400 Bad Request", "key query parameter is required");
    };
    let result = skills_admin::delete_json(root, &key);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

pub fn ai_mcp(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "mcp": json_or_empty(&mcp_config::load_json(root)) }))
}

pub fn ai_mcp_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match mcp_config::save_json(root, &value) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// Persist chat preferences (run mode, thinking switch, workspace guard…).
/// The agent reads these at launch, so a saved value reaches the next turn.
pub fn ai_chat_settings_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::save_patch(root, &value) {
        Ok(_) => Response::ok(json!({
            "ok": true,
            "chat": json_or_empty(&chat_settings::snapshot_json(root)),
        })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_blacklist(root: &Path) -> Response {
    let snapshot = json_or_empty(&chat_settings::snapshot_json(root));
    Response::ok(json!({
        "ok": true,
        "toolBlacklist": snapshot.get("toolBlacklist").cloned().unwrap_or_else(|| json!([])),
        "toolCandidates": snapshot.get("toolCandidates").cloned().unwrap_or_else(|| json!([])),
    }))
}

pub fn ai_blacklist_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::save_patch(root, &value) {
        Ok(_) => Response::ok(json!({
            "ok": true,
            "chat": json_or_empty(&chat_settings::snapshot_json(root)),
        })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_packs(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "packs": json_or_empty(&capability_pack::list_packs_json(root)) }))
}

pub fn ai_pack_install(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(dir) = value
        .get("dir")
        .or_else(|| value.get("path"))
        .and_then(Value::as_str)
    else {
        return Response::error("400 Bad Request", "dir is required");
    };
    match capability_pack::install_pack_from_dir(root, Path::new(dir)) {
        Ok(receipt) => Response::ok(json!({ "ok": true, "receipt": receipt.to_json() })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_pack_uninstall(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    match capability_pack::uninstall_pack(root, id) {
        Ok(receipt) => Response::ok(json!({ "ok": true, "receipt": receipt.to_json() })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_usage(root: &Path, target: &str) -> Response {
    let dates: Vec<String> = query_param(target, "dates")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|date| !date.is_empty())
        .map(str::to_string)
        .collect();
    let offset = query_param(target, "offset")
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(480);
    if dates.is_empty() {
        return Response::ok(json!({ "ok": true, "days": [] }));
    }
    let days = usage::read_range(root, &dates, offset);
    Response::ok(json!({ "ok": true, "days": days }))
}

pub fn ai_pricing(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "state": json_or_empty(&usage::pricing_state_json(root)) }))
}

pub fn ai_pricing_silent(root: &Path) -> Response {
    let result = usage::silent_update_pricing_json(root);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

pub fn ai_snapshot(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "models": agent::config_value(root),
        "personas": json_or_empty(&chat_settings::personas_json(root)),
        "skills": json_or_empty(&skills_admin::list_json(root)),
        "mcp": json_or_empty(&mcp_config::load_json(root)),
        "chat": json_or_empty(&chat_settings::snapshot_json(root)),
        "packs": json_or_empty(&capability_pack::list_packs_json(root)),
    }))
}
