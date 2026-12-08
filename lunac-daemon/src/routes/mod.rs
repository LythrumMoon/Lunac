//! EM-02 JSON route layer.
//!
//! Every route is loopback-only and already authenticated by the caller. The
//! handlers wrap the existing `lunac_core` modules, passing an explicit data
//! root so integration tests can run against a temporary directory.

pub mod agent;
pub mod computer;
pub mod core;
pub mod market;
pub mod mind;
pub mod music;
pub mod pet;
pub mod proxy;
pub mod sandbox;
pub mod settings;
pub mod terminal;
pub mod tools_misc;
pub mod tuning;

use std::path::{Path, PathBuf};
use std::sync::Once;

use serde_json::{json, Value};

pub struct Response {
    pub status: &'static str,
    pub body: String,
}

impl Response {
    pub fn json(status: &'static str, value: Value) -> Self {
        Self { status, body: value.to_string() }
    }

    pub fn ok(value: Value) -> Self {
        Self::json("200 OK", value)
    }

    pub fn error(status: &'static str, message: impl Into<String>) -> Self {
        Self::json(status, json!({ "ok": false, "error": message.into() }))
    }
}

/// Resolve the data root. EM-02 tests set `LUNAC_DATA_DIR`; the desktop shell
/// can set `LUNAC_ROOT_DIR`. Falling back to the daemon executable's directory
/// keeps a plain `cargo run` usable.
pub fn data_root() -> PathBuf {
    for key in ["LUNAC_DATA_DIR", "LUNAC_ROOT_DIR"] {
        if let Some(value) = std::env::var_os(key) {
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// One-time initialization of the modules whose existing API is process-global.
pub fn prepare(root: &Path) {
    static PREPARE: Once = Once::new();
    PREPARE.call_once(|| {
        lunac_core::settings::init(root.to_path_buf());
        lunac_core::recency::init(root.to_path_buf());
        lunac_core::change_review::init(root.to_path_buf());
        lunac_indexer::init(root.to_path_buf());
        if !lunac_indexer::app_indexer::is_test_process() {
            lunac_indexer::app_indexer::refresh_in_background();
            lunac_indexer::file_indexer::init();
            lunac_indexer::file_indexer::refresh_in_background();
        }
    });
}

pub fn path_only(target: &str) -> &str {
    target.split('?').next().unwrap_or(target)
}

pub fn query_param(target: &str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

pub fn body_json(body: &[u8]) -> Result<Value, String> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|error| format!("invalid JSON body: {error}"))
}

pub fn parse_json_string_or(raw: &str) -> Value {
    serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({ "value": raw }))
}

pub fn dispatch(root: &Path, method: &str, target: &str, body: &[u8]) -> Response {
    let path = path_only(target);
    if let Some(rest) = path.strip_prefix("/api/agent/") {
        return agent::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/chat/") {
        return agent::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/sandbox/") {
        return sandbox::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/review/") {
        return sandbox::review_dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/terminal/") {
        return terminal::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/computer-use/") {
        return computer::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/pet/") {
        return pet::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/music/") {
        return music::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/proxy/") {
        return proxy::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/tuning/") {
        return tuning::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/tools/") {
        return tools_misc::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/market/") {
        return market::dispatch(root, method, rest, target, body);
    }
    let query = query_param(target, "q").unwrap_or_default();
    let kind = query_param(target, "kind").unwrap_or_default();
    let limit = query_param(target, "limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(40);
    let icon_path = query_param(target, "path").unwrap_or_default();
    match (method, path) {
        ("GET", "/api/core/search") => core::search(root, &query),
        ("GET", "/api/core/recency") => core::recency(root),
        ("POST", "/api/core/recency/remove") => core::recency_remove(body),
        ("GET", "/api/core/clipboard") => core::clipboard(root),
        ("GET", "/api/core/icon") => core::icon(&icon_path),
        ("GET", "/api/core/files") => core::files(&query, &kind, limit),
        ("GET", "/api/core/fs/list") => core::fs_list(root, target),
        ("POST", "/api/core/fs/open") => core::fs_open(body),
        ("POST", "/api/core/fs/reveal") => core::fs_reveal(body),
        ("POST", "/api/core/fs/copy") => core::fs_copy(body),
        ("POST", "/api/core/fs/move") => core::fs_move(body),
        ("POST", "/api/core/fs/delete") => core::fs_delete(body),
        ("POST", "/api/core/fs/pick-native") => core::fs_pick_native(body),
        ("GET", "/api/core/system-catalog") => core::system_catalog(&query),
        ("GET", "/api/core/workspace") => core::workspace(root),
        ("POST", "/api/core/launch") => core::launch(body),
        ("POST", "/api/core/workspace/pick") => core::workspace_pick(),

        ("GET", "/api/settings") => settings::snapshot(root),
        ("GET", "/api/settings/search-engine") => settings::search_engine_get(),
        ("POST", "/api/settings/search-engine") => settings::search_engine_set(body),
        ("GET", "/api/settings/update") => settings::update_get(root),
        ("POST", "/api/settings/update") => settings::update_set(root, body),
        ("GET", "/api/settings/appearance") => settings::appearance_get(root),
        ("POST", "/api/settings/appearance") => settings::appearance_set(root, body),
        ("GET", "/api/settings/themes") => settings::themes(root),
        ("POST", "/api/settings/theme") => settings::theme_set(root, body),
        ("GET", "/api/settings/system-theme") => settings::system_theme(),
        ("GET", "/api/settings/auto-start") => settings::auto_start_get(),
        ("POST", "/api/settings/auto-start") => settings::auto_start_set(body),
        ("GET", "/api/settings/hotkey") => settings::hotkey_get(root),
        ("POST", "/api/settings/hotkey") => settings::hotkey_set(root, body),

        ("GET", "/api/ai/settings") => settings::ai_snapshot(root),
        ("GET", "/api/ai/models") => settings::ai_models(root),
        ("POST", "/api/ai/models") => settings::ai_models_save(root, body),
        ("POST", "/api/ai/models/test") => settings::ai_model_test(root, body),
        ("GET", "/api/ai/personas") => settings::ai_personas(root),
        ("POST", "/api/ai/personas") => settings::ai_personas_save(root, body),
        ("POST", "/api/ai/personas/activate") => settings::ai_personas_activate(root, body),
        ("GET", "/api/ai/skills") => settings::ai_skills(root),
        ("POST", "/api/ai/skills") => settings::ai_skills_save(root, body),
        ("DELETE", "/api/ai/skills") => settings::ai_skills_delete(root, target),
        ("GET", "/api/ai/skills/read") => settings::ai_skills_read(root, target),
        ("GET", "/api/ai/mcp") => settings::ai_mcp(root),
        ("POST", "/api/ai/mcp") => settings::ai_mcp_save(root, body),
        ("POST", "/api/ai/chat-settings") => settings::ai_chat_settings_save(root, body),
        ("GET", "/api/ai/blacklist") => settings::ai_blacklist(root),
        ("POST", "/api/ai/blacklist") => settings::ai_blacklist_save(root, body),
        ("GET", "/api/ai/tools") => settings::ai_tools(root),
        ("POST", "/api/ai/tools") => settings::ai_tools_save(root, body),
        ("GET", "/api/settings/tools") => settings::ai_tools(root),
        ("POST", "/api/settings/tools") => settings::ai_tools_save(root, body),
        ("GET", "/api/ai/packs") => settings::ai_packs(root),
        ("POST", "/api/ai/packs/install") => settings::ai_pack_install(root, body),
        ("POST", "/api/ai/packs/uninstall") => settings::ai_pack_uninstall(root, body),
        ("GET", "/api/ai/usage") => settings::ai_usage(root, target),
        ("GET", "/api/ai/pricing") => settings::ai_pricing(root),
        ("POST", "/api/ai/pricing/silent") => settings::ai_pricing_silent(root),
        ("POST", "/api/ai/pricing/agent") => settings::ai_pricing_agent(root),

        ("POST", "/api/mind/retrieve") => mind::retrieve(root, body),
        ("GET", "/api/mind/proposals") => mind::proposals(root, target),
        ("POST", "/api/mind/review") => mind::review(root, body),
        ("GET", "/api/mind/embed-stats") => mind::embed_stats(root),
        ("POST", "/api/mind/reindex") => mind::reindex(root),
        ("POST", "/api/mind/rebuild") => mind::reindex(root),
        ("GET", "/api/mind/stats") => mind::stats(root),
        ("GET", "/api/mind/checkpoints") => mind::checkpoints(root, target),

        _ => Response::error("404 Not Found", "not_found"),
    }
}
