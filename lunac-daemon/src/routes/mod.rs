//! EM-02 JSON route layer.
//!
//! Every route is loopback-only and already authenticated by the caller. The
//! handlers wrap the existing `lunac_core` modules, passing an explicit data
//! root so integration tests can run against a temporary directory.

pub mod agent;
pub mod chat;
pub mod computer;
pub mod core;
pub mod downloads;
pub mod ecosystem;
pub mod market;
pub mod mind;
pub mod music;
pub mod pet;
pub mod pet_v4;
pub mod proxy;
pub mod sandbox;
pub mod screenshot_native;
pub mod settings;
pub mod terminal;
pub mod tools_misc;
pub mod tuning;
pub mod workspace;

use std::path::{Path, PathBuf};
use std::sync::Once;

use serde_json::{json, Value};

pub struct Response {
    pub status: &'static str,
    pub content_type: &'static str,
    /// JSON / text body. Empty when `binary` is set.
    pub body: String,
    /// Raw bytes for HTML / JS / PNG / MOC3 / JSON assets.
    pub binary: Option<Vec<u8>>,
}

impl Response {
    pub fn json(status: &'static str, value: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: value.to_string(),
            binary: None,
        }
    }

    pub fn ok(value: Value) -> Self {
        Self::json("200 OK", value)
    }

    pub fn error(status: &'static str, message: impl Into<String>) -> Self {
        Self::json(status, json!({ "ok": false, "error": message.into() }))
    }

    /// Binary / static asset response (`host.html`, engine JS, textures, MOC3...).
    pub fn bytes(status: &'static str, content_type: &'static str, body: Vec<u8>) -> Self {
        // Keep a lossy text mirror for callers / tests that inspect `body`
        // directly; the HTTP layer always writes the raw `binary` bytes.
        let text = String::from_utf8_lossy(&body).to_string();
        Self {
            status,
            content_type,
            body: text,
            binary: Some(body),
        }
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
        // Batch 14：上次进程崩溃 / 被强杀可能把 Windows 默认播放设备留在
        // VB-Cable 上。只要不是用户主动开着的全局模式，启动就把默认设备恢复
        // 回原来的物理扬声器（否则用户「开机没声音」）。
        lunac_core::global_audio::recover_default_output_on_startup(root);
        // R3：崩溃账本与分级日志都锚定 daemon 的数据根（测试用临时目录，
        // 正式运行是安装根），并尽早装 panic / 原生崩溃钩子。
        lunac_core::crash::set_root(root);
        lunac_core::log::init("daemon");
        lunac_core::crash::install_hooks();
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

/// R3：按路由前缀把一次请求归到插件作用域。
///
/// `/api/agent`（及 `/api/chat`）→ `ai`，AI 相邻的沙箱 / 审阅 / 电脑操控 /
/// 语义索引 / 策略评估也统一归 `ai`；其余插件路由一一对应。核心 / 设置 /
/// 未知路由统一归 `app`。这个映射是 panic hook 与 `logs/plugins/<id>/` 的唯一依据，
/// 单测在文件末尾逐条锁定，避免以后新增路由时悄悄漏掉归属。
pub fn plugin_scope_for_path(path: &str) -> &'static str {
    let under = |prefix: &str| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    if under("/api/agent")
        || under("/api/chat")
        || under("/api/sandbox")
        || under("/api/review")
        || under("/api/computer-use")
        || under("/api/core/semantic")
        || under("/api/core/policy")
        || under("/api/core/mcp")
        || under("/api/core/lsp")
    {
        "ai"
    } else if under("/api/music") {
        "music"
    } else if under("/api/tuning") {
        "tuning"
    } else if under("/api/pet") {
        "pet"
    } else if under("/api/proxy") {
        "proxy"
    } else if under("/api/market") {
        "market"
    } else {
        "app"
    }
}

pub fn dispatch(root: &Path, method: &str, target: &str, body: &[u8]) -> Response {
    let path = path_only(target);
    let scope = plugin_scope_for_path(path);
    // R3：每个请求线程在分发期间带上插件归属。路由内部（含 `?` 早退、panic）
    // 产生的日志与崩溃报告都会落到 `logs/plugins/<scope>/`，RAII 守卫保证
    // 连接线程处理下一条请求时自动恢复。
    lunac_core::log::with_plugin_scope(scope, || dispatch_scoped(root, method, target, path, body))
}

fn dispatch_scoped(
    root: &Path,
    method: &str,
    target: &str,
    path: &str,
    body: &[u8],
) -> Response {
    if let Some(rest) = path.strip_prefix("/api/agent/") {
        return agent::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/chat/") {
        // 批次 3：轻量标题总结走自己的模块，其余 `/api/chat/*` 仍交给 agent 路由。
        if let Some(response) = chat::dispatch(root, method, rest, body) {
            return response;
        }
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
        // Slice 2：`/api/tools/screenshot[/windows]` 走 Win32 原生窗口枚举，
        // 其余 `/api/tools/*`（ocr / convert / memo / plugin-console）仍归 tools_misc。
        if rest == "screenshot" || rest.starts_with("screenshot/") {
            let action = rest.trim_start_matches("screenshot").trim_start_matches('/');
            return screenshot_native::dispatch(root, method, action, target, body);
        }
        return tools_misc::dispatch(root, method, rest, target, body);
    }
    if let Some(rest) = path.strip_prefix("/api/market/") {
        return market::dispatch(root, method, rest, target, body);
    }
    // F3：工作区真实文件差异（git HEAD / 检查点基线 → 逐行 Myers hunk）。
    if let Some(rest) = path.strip_prefix("/api/workspace/") {
        return workspace::dispatch(root, method, rest, target, body);
    }
    if path == "/api/downloads" || path.starts_with("/api/downloads/") {
        return downloads::dispatch(root, method, path, body);
    }
    if let Some(rest) = path.strip_prefix("/api/ecosystem/") {
        return ecosystem::dispatch(root, method, rest, body);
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
        ("POST", "/api/core/fs/read") => core::fs_read(root, body),
        ("POST", "/api/core/fs/write") => core::fs_write(body),
        ("POST", "/api/core/fs/open") => core::fs_open(body),
        ("POST", "/api/core/fs/reveal") => core::fs_reveal(body),
        ("POST", "/api/core/fs/copy") => core::fs_copy(body),
        ("POST", "/api/core/fs/move") => core::fs_move(body),
        ("POST", "/api/core/fs/mkdir") => core::fs_mkdir(body),
        ("POST", "/api/core/fs/delete") => core::fs_delete(body),
        ("POST", "/api/core/fs/pick-native") => core::fs_pick_native(body),
        ("GET", "/api/core/system-catalog") => core::system_catalog(&query),
        ("GET", "/api/core/workspace") => core::workspace(root),
        ("POST", "/api/core/launch") => core::launch(body),
        ("POST", "/api/core/workspace/pick") => core::workspace_pick(),
        // M4：本地语义检索与 mind.db 向量化（可重建 cache/index/semantic-index.db）。
        ("GET", "/api/core/semantic/metrics") => core::semantic_metrics(root),
        ("POST", "/api/core/semantic/reindex") => core::semantic_reindex(root, body),
        ("POST", "/api/core/semantic/search") => core::semantic_search(root, body),
        ("POST", "/api/core/semantic/benchmark") => core::semantic_benchmark(root, body),
        // M5：细粒度权限策略引擎（探针 / 有效配置 / 单次评估 + 审计）。
        ("GET", "/api/core/policy/metrics") => core::policy_metrics(),
        ("GET", "/api/core/policy/config") => core::policy_config(root, target),
        ("POST", "/api/core/policy/eval") => core::policy_eval(root, body),
        // M11：MCP 懒加载 supervisor 与常驻 LSP 池探针。
        ("GET", "/api/core/mcp/metrics") => core::mcp_metrics(root),
        ("GET", "/api/core/lsp/metrics") => core::lsp_metrics(),

        // R3：Electron / 宿主未捕获异常也进统一 `logs/crashes/` 账本。
        ("POST", "/api/core/crash/report") => core::crash_report(root, body),
        ("GET", "/api/core/logs/crashes") => core::crash_list(root, target),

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
        ("GET", "/api/ai/mcp-servers") => settings::ai_mcp_servers(root),
        ("POST", "/api/ai/mcp-servers") => settings::ai_mcp_servers_save(root, body),
        ("GET", "/api/ai/external-skills") => settings::ai_external_skills(root),
        ("POST", "/api/ai/external-skills") => settings::ai_external_skills_save(root, body),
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
        ("GET", "/api/ai/abilities") => settings::ai_abilities(root),
        ("POST", "/api/ai/abilities") => settings::ai_abilities_save(root, body),
        ("GET", "/api/ai/usage") => settings::ai_usage(root, target),
        ("GET", "/api/ai/pricing") => settings::ai_pricing(root),
        ("POST", "/api/ai/pricing/silent") => settings::ai_pricing_silent(root),
        ("POST", "/api/ai/pricing/agent") => settings::ai_pricing_agent(root),
        ("POST", "/api/ai/pricing/reference") => settings::ai_pricing_reference(root),
        ("POST", "/api/ai/pricing/open") => settings::ai_pricing_open(root),

        ("POST", "/api/mind/retrieve") => mind::retrieve(root, body),
        ("GET", "/api/mind/proposals") => mind::proposals(root, target),
        ("POST", "/api/mind/review") => mind::review(root, body),
        ("GET", "/api/mind/embed-stats") => mind::embed_stats(root),
        ("POST", "/api/mind/reindex") => mind::reindex(root),
        ("POST", "/api/mind/rebuild") => mind::reindex(root),
        ("GET", "/api/mind/stats") => mind::stats(root),
        ("POST", "/api/mind/distill") => mind::distill(root, body),
        ("GET", "/api/mind/checkpoints") => mind::checkpoints(root, target),
        // Phase 8 · P8-1：自学习行为策略（灰度晋升 / 自动回滚）审计区。
        ("GET", "/api/mind/policies") => mind::policies(root),
        ("POST", "/api/mind/policies/reflect") => mind::policies_reflect(root),
        ("POST", "/api/mind/policies/review") => mind::policies_review(root, body),

        _ => Response::error("404 Not Found", "not_found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R3：路由前缀 → 插件归属的完整映射（新增路由不能悄悄漏掉归属）。
    #[test]
    fn route_prefixes_map_to_plugin_scopes() {
        assert_eq!(plugin_scope_for_path("/api/agent/chat"), "ai");
        assert_eq!(plugin_scope_for_path("/api/chat/stream"), "ai");
        assert_eq!(plugin_scope_for_path("/api/music/play"), "music");
        assert_eq!(plugin_scope_for_path("/api/tuning/status"), "tuning");
        assert_eq!(plugin_scope_for_path("/api/pet/status"), "pet");
        assert_eq!(plugin_scope_for_path("/api/proxy/status"), "proxy");
        assert_eq!(plugin_scope_for_path("/api/market/list"), "market");
        // A-R3-2：AI 相邻路由（沙箱 / 审阅 / 电脑操控 / 语义 / 策略）归 ai。
        assert_eq!(plugin_scope_for_path("/api/sandbox/exec"), "ai");
        assert_eq!(plugin_scope_for_path("/api/review/list"), "ai");
        assert_eq!(plugin_scope_for_path("/api/computer-use/screenshot"), "ai");
        assert_eq!(plugin_scope_for_path("/api/core/semantic/search"), "ai");
        assert_eq!(plugin_scope_for_path("/api/core/policy/eval"), "ai");
        assert_eq!(plugin_scope_for_path("/api/core/semantic"), "ai");
        // M11：MCP / LSP 探针与 AI 同域（崩溃与日志归属按调用方）。
        assert_eq!(plugin_scope_for_path("/api/core/mcp/metrics"), "ai");
        assert_eq!(plugin_scope_for_path("/api/core/lsp/metrics"), "ai");
        // 核心 / 设置 / 未知路由统一归 app；崩溃与日志仍由调用方自带归属。
        assert_eq!(plugin_scope_for_path("/api/core/search"), "app");
        assert_eq!(plugin_scope_for_path("/api/core/logs/app"), "app");
        assert_eq!(plugin_scope_for_path("/api/core/crash/report"), "app");
        assert_eq!(plugin_scope_for_path("/api/settings"), "app");
        assert_eq!(plugin_scope_for_path("/health"), "app");
        // 前缀必须带 `/`，避免 `/api/petition` 被误判成 pet。
        assert_eq!(plugin_scope_for_path("/api/petition"), "app");
    }

    /// R3：分发期间线程局部归属必须生效，退出后恢复（RAII）。
    #[test]
    fn dispatch_scope_is_released_after_the_request() {
        assert_eq!(lunac_core::log::current_plugin_scope(), None);
        lunac_core::log::with_plugin_scope(plugin_scope_for_path("/api/music/x"), || {
            assert_eq!(
                lunac_core::log::current_plugin_scope().as_deref(),
                Some("music")
            );
        });
        assert_eq!(lunac_core::log::current_plugin_scope(), None);
    }
}
