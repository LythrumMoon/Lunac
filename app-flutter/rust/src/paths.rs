//! 安装目录的**唯一真相源**（CMD-091）：5+1 顶层桶，别处一律从这里取路径。
//!
//! 布局（`<root>` = exe 所在目录）：
//!
//! | 桶 | 用途 |
//! | --- | --- |
//! | `<root>/config/` | 应用配置（ai.json / personas.json / pet-persona.md …）+ `config/plugins/` |
//! | `<root>/state/` | 持久状态与认知库（`mind.db` / `chat.db` / `memory/` / `checkpoints/` / `apps/`） |
//! | `<root>/extensions/` | 能力与插件（`market/` 市场安装包，`local/` 本地技能 / 工具 / 提示词） |
//! | `<root>/workspace/` | 沙箱工作区与变更快照（不可当缓存删） |
//! | `<root>/cache/` | 纯可再生缓存（日志 / WebView2 / 暂存 / 下载 / 索引 / 媒体） |
//!
//! **`<root>/data/` 是 Flutter 引擎保留目录，永远不放用户 / 应用 / 插件数据。**
//! 全部函数只做路径拼接，不建目录、不读盘，方便单测直接断言字符串。
//!
//! 旧布局（v2 的 `runtime/`、`plugin-data/`、`plugins/`、`sandbox/`、`temp/`，
//! 以及 v1 的 `Modules/`、`ModuleData/`、`skills/`、`tools/`、`prompts/`）
//! 只在 `migration.rs` 里作为迁移来源出现；`legacy_*` 系列的最后一个用途是给引擎目录
//! 做只读回退（开发版升级途中不至于找不到引擎）。

use std::path::{Path, PathBuf};

// ── 1 应用配置 ──────────────────────────────────────────────────────

/// `<root>/config`
pub fn config_dir(root: &Path) -> PathBuf {
    root.join("config")
}

/// `<root>/config/ai.json`（agent 配置；`LUNAC_AI_CONFIG` 注入的同一份）。
pub fn ai_config_path(root: &Path) -> PathBuf {
    config_dir(root).join("ai.json")
}

/// `<root>/config/plugins`（`trusted.json` / `toolchain.json` / 未来的 state.json）。
pub fn plugins_config_dir(root: &Path) -> PathBuf {
    config_dir(root).join("plugins")
}

// ── 2 插件安装目录（extensions/market） ─────────────────────────────

/// `<root>/extensions/market`（取代 v2 `plugins/` 与 v1 `Modules/`）。
pub fn plugins_dir(root: &Path) -> PathBuf {
    root.join("extensions").join("market")
}

/// `<root>/extensions/market/<id>`
pub fn plugin_dir(root: &Path, id: &str) -> PathBuf {
    plugins_dir(root).join(id)
}

/// 旧安装目录 `<root>/Modules`：**只读回退**，不再往这里写。
pub fn legacy_plugins_dir(root: &Path) -> PathBuf {
    root.join("Modules")
}

/// 旧安装目录 `<root>/Modules/<id>`。
pub fn legacy_plugin_dir(root: &Path, id: &str) -> PathBuf {
    legacy_plugins_dir(root).join(id)
}

/// 插件资产解析：`extensions/market/<id>/<rel>` 存在就用它，否则回退 `Modules/<id>/<rel>`。
///
/// 两者都不存在时返回新路径（调用方的错误信息才指向正确位置）。
pub fn plugin_asset(root: &Path, id: &str, rel: &str) -> PathBuf {
    let primary = plugin_dir(root, id).join(rel);
    if primary.exists() {
        return primary;
    }
    let legacy = legacy_plugin_dir(root, id).join(rel);
    if legacy.exists() {
        return legacy;
    }
    primary
}

/// **AI 扩展统一目录**：`<root>/extensions/local`。
///
/// 同时承载灵魂三样东西：技能（`<key>/SKILL.md`）、自定义工具（`<name>.json`）、
/// 提示词（`prompts/<name>.md`）。`curated.json` 是清单，**不是**工具定义。
pub fn ai_extensions_dir(root: &Path) -> PathBuf {
    root.join("extensions").join("local")
}

/// `<root>/extensions/local/prompts`
pub fn ai_prompts_dir(root: &Path) -> PathBuf {
    ai_extensions_dir(root).join("prompts")
}

/// `<root>/extensions/local/curated.json`（技能精简清单，永不进 MCP 工具表）。
pub fn ai_curated_manifest(root: &Path) -> PathBuf {
    ai_extensions_dir(root).join("curated.json")
}

// ── 3 持久状态（state/） ────────────────────────────────────────────

/// `<root>/state`（取代 v2 `runtime/` + `plugin-data/`）。
pub fn state_dir(root: &Path) -> PathBuf {
    root.join("state")
}

/// `<root>/state/<id>`：内置模块的持久 KV 状态（`state/apps/<id>/` 的别名桶）。
///
/// 保留旧函数名 `plugin_data_dir`，让调用方零改动。
pub fn plugin_data_dir(root: &Path) -> PathBuf {
    state_dir(root).join("apps")
}

/// `<root>/state/apps/<id>`（`plugin_kv.rs` 的 `kv.json` 就落在这里）。
pub fn plugin_data_of(root: &Path, id: &str) -> PathBuf {
    plugin_data_dir(root).join(id)
}

/// `ai` 插件类别：`<root>/state/apps/ai`。
pub fn ai_data_dir(root: &Path) -> PathBuf {
    plugin_data_of(root, "ai")
}

/// `<root>/state`：`chat.db` 直接落在 state 根（自动从 `plugin-data/ai/history/chat.db` 迁移）。
pub fn ai_history_dir(root: &Path) -> PathBuf {
    state_dir(root)
}

/// `<root>/state/memory`（`MEMORY.md` / `pages/` / `pet/` / `skills/`）。
pub fn ai_memory_dir(root: &Path) -> PathBuf {
    state_dir(root).join("memory")
}

/// `<root>/state/checkpoints`（TurnCheckpoint / SessionEvent JSONL，跨重启续跑）。
pub fn checkpoints_dir(root: &Path) -> PathBuf {
    state_dir(root).join("checkpoints")
}

/// `<root>/state/apps/ai/tasks`（`cron.json` / `cron-state.json` / `queue.json` / `sessions/`）。
pub fn ai_tasks_dir(root: &Path) -> PathBuf {
    ai_data_dir(root).join("tasks")
}

/// `<root>/state/checkpoints`（旧 `ai/tasks/sessions` 的替代；保留旧函数名）。
pub fn ai_checkpoint_dir(root: &Path) -> PathBuf {
    checkpoints_dir(root)
}

/// `<root>/state/apps/ai/plans`
pub fn ai_plans_dir(root: &Path) -> PathBuf {
    ai_data_dir(root).join("plans")
}

/// `<root>/state/apps/ai/exports`
pub fn ai_exports_dir(root: &Path) -> PathBuf {
    ai_data_dir(root).join("exports")
}

/// `<root>/state/apps/ai/usage`
pub fn ai_usage_dir(root: &Path) -> PathBuf {
    ai_data_dir(root).join("usage")
}

/// `<root>/state/apps/ai/security`
pub fn ai_security_dir(root: &Path) -> PathBuf {
    ai_data_dir(root).join("security")
}

/// 代理插件的数据目录：`<root>/state/apps/proxy`（`GeoLite2-Country.mmdb` / `rulesets/` / `kv.json`）。
pub fn proxy_data_dir(root: &Path) -> PathBuf {
    plugin_data_of(root, "proxy")
}

/// GeoIP 库文件名（从 Flutter `data/` 搬出来后落在 `state/apps/proxy/`）。
pub const GEOIP_DB_FILE: &str = "GeoLite2-Country.mmdb";

// ── 4 框架 / 认知库（state/） ───────────────────────────────────────

/// `<root>/state`（保留旧函数名：v2 的 `runtime/` 整体并入 `state/`）。
#[allow(dead_code)]
pub fn runtime_dir(root: &Path) -> PathBuf {
    state_dir(root)
}

/// `<root>/state`（`mind.db` 直接落在 state 根）。
pub fn library_dir(root: &Path) -> PathBuf {
    state_dir(root)
}

/// `<root>/state/apps/launcher`（`app_registry.json` / `recency.json`）。
pub fn launcher_dir(root: &Path) -> PathBuf {
    plugin_data_of(root, "launcher")
}

/// `<root>/state/apps/launcher/recency.json`（取代 Flutter `data/usage.json`）。
pub fn recency_path(root: &Path) -> PathBuf {
    launcher_dir(root).join("recency.json")
}

/// `<root>/state/apps/launcher/app_registry.json`（自定义启动项清单；indexer 直接按同一路径写）。
#[allow(dead_code)]
pub fn app_registry_path(root: &Path) -> PathBuf {
    launcher_dir(root).join("app_registry.json")
}

/// `<root>/state/themes`
pub fn themes_dir(root: &Path) -> PathBuf {
    state_dir(root).join("themes")
}

/// 一次性迁移标记：`<root>/state/.layout-v3-migrated`。
pub fn layout_marker_path(root: &Path) -> PathBuf {
    state_dir(root).join(".layout-v3-migrated")
}

// ── 5 沙箱工作区（workspace/，不是缓存，不能随手删） ────────────────

/// `<root>/workspace`（取代 v2 `sandbox/` 与 `plugin-data/sandbox/`）。
pub fn sandbox_dir(root: &Path) -> PathBuf {
    root.join("workspace")
}

/// `<root>/workspace/workspace`（agent 默认 cwd / 转换中间件落点，取代 `temp/transStorage`）。
pub fn sandbox_workspace_dir(root: &Path) -> PathBuf {
    sandbox_dir(root).join("workspace")
}

/// `<root>/workspace/change-review`（变更快照，取代 `temp/change-review`）。
pub fn change_review_dir(root: &Path) -> PathBuf {
    sandbox_dir(root).join("change-review")
}

/// `<root>/workspace/worktrees`
pub fn worktrees_dir(root: &Path) -> PathBuf {
    sandbox_dir(root).join("worktrees")
}

// ── 6 缓存数据（cache/，可随时重建） ────────────────────────────────

/// `<root>/cache`
pub fn cache_dir(root: &Path) -> PathBuf {
    root.join("cache")
}

/// `<root>/cache/logs`（宿主日志 / 崩溃日志 / 定时任务日志）。
pub fn logs_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("logs")
}

/// `<root>/cache/webview2`（桌宠与插件 WebView2 用户数据目录）。
pub fn webview2_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("webview2")
}

/// `<root>/cache/staging`（CapabilityPack 原子安装暂存；失败即回滚）。
#[allow(dead_code)]
pub fn staging_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("staging")
}

/// `<root>/cache/agent-<slot>`（`agent-main` / `agent-pet` / `agent-side`）。
pub fn agent_slot_cache_dir(root: &Path, slot: &str) -> PathBuf {
    cache_dir(root).join(format!("agent-{slot}"))
}

/// `<root>/cache/agent-<slot>/logs`（`LUNAC_LOG_DIR` 的注入值）。
pub fn agent_slot_logs_dir(root: &Path, slot: &str) -> PathBuf {
    agent_slot_cache_dir(root, slot).join("logs")
}

/// `<root>/cache/index`（`app-index-cache.json` / `file-index-cache.json`）。
pub fn index_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("index")
}

/// `<root>/cache/media`（`music-covers/` / `webm-audio/` / `pet-tts/` / `clipboard/` / `app-preview/`）。
pub fn media_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("media")
}

/// `<root>/cache/downloads`
pub fn downloads_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("downloads")
}

/// `<root>/cache/update`（更新包与安装器暂存；当前由 Dart 侧直接拼，先留好同一口径）。
#[allow(dead_code)]
pub fn update_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("update")
}

/// `<root>/cache/vscode-bridge.token`
pub fn vscode_token_path(root: &Path) -> PathBuf {
    cache_dir(root).join("vscode-bridge.token")
}

// ── v2 旧布局来源（只有 `migration.rs` 会用到） ─────────────────────

/// `<root>/runtime`（v2 框架数据桶）。
pub fn legacy_runtime_dir(root: &Path) -> PathBuf {
    root.join("runtime")
}

/// `<root>/plugin-data`（v2 插件数据桶）。
pub fn legacy_plugin_data_root(root: &Path) -> PathBuf {
    root.join("plugin-data")
}

/// `<root>/plugins`（v2 插件安装桶，与 v1 `Modules/` 区分）。
pub fn legacy_v2_plugins_dir(root: &Path) -> PathBuf {
    root.join("plugins")
}

/// `<root>/sandbox`（v2 工作区桶）。
pub fn legacy_sandbox_dir(root: &Path) -> PathBuf {
    root.join("sandbox")
}

// ── v1 旧布局来源（只有 `migration.rs` 与只读回退会用到） ───────────

/// `<root>/ModuleData`（旧插件数据根）。
pub fn legacy_module_data_dir(root: &Path) -> PathBuf {
    root.join("ModuleData")
}

/// `<root>/temp`（旧日志 / 缓存 / 转换中间件根）。
pub fn legacy_temp_dir(root: &Path) -> PathBuf {
    root.join("temp")
}

/// `<root>/skills`（旧技能目录，现在并入 `extensions/local/`）。
pub fn legacy_skills_dir(root: &Path) -> PathBuf {
    root.join("skills")
}

/// `<root>/tools`（旧 MCP 工具定义目录，现在并入 `extensions/local/`）。
pub fn legacy_tools_dir(root: &Path) -> PathBuf {
    root.join("tools")
}

/// `<root>/prompts`（旧提示词目录，现在并入 `extensions/local/prompts/`）。
pub fn legacy_prompts_dir(root: &Path) -> PathBuf {
    root.join("prompts")
}

/// `<root>/data`：**Flutter 引擎保留目录**，本 crate 只允许从这里往外搬东西。
pub fn flutter_data_dir(root: &Path) -> PathBuf {
    root.join("data")
}

// ── 目录创建 ────────────────────────────────────────────────────────

/// 幂等建目录（失败静默：拿不到目录时上层逻辑按「空」处理，与既有模块一致）。
pub fn ensure_dir(path: &Path) -> PathBuf {
    let _ = std::fs::create_dir_all(path);
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> &'static Path {
        Path::new("D:/Lunac")
    }

    #[test]
    fn five_plus_one_buckets_hang_directly_off_root() {
        assert_eq!(config_dir(root()), root().join("config"));
        assert_eq!(state_dir(root()), root().join("state"));
        assert_eq!(
            plugins_dir(root()),
            root().join("extensions").join("market")
        );
        assert_eq!(
            ai_extensions_dir(root()),
            root().join("extensions").join("local")
        );
        assert_eq!(sandbox_dir(root()), root().join("workspace"));
        assert_eq!(cache_dir(root()), root().join("cache"));
    }

    #[test]
    fn state_bucket_holds_the_cognitive_store() {
        assert_eq!(library_dir(root()), root().join("state"));
        assert_eq!(
            crate::library::db_path(root()),
            root().join("state").join("mind.db")
        );
        assert_eq!(
            crate::chat_history::db_path(root()),
            root().join("state").join("chat.db")
        );
        assert_eq!(checkpoints_dir(root()), root().join("state").join("checkpoints"));
        assert_eq!(ai_checkpoint_dir(root()), checkpoints_dir(root()));
        assert_eq!(
            ai_memory_dir(root()),
            root().join("state").join("memory")
        );
        assert_eq!(plugin_data_of(root(), "pet"), root().join("state/apps/pet"));
        assert_eq!(
            launcher_dir(root()),
            root().join("state/apps/launcher")
        );
    }

    #[test]
    fn extensions_hold_market_and_local() {
        let market = plugins_dir(root());
        assert_eq!(market, root().join("extensions").join("market"));
        assert_eq!(plugin_dir(root(), "pet"), market.join("pet"));
        let local = ai_extensions_dir(root());
        assert_eq!(local, root().join("extensions").join("local"));
        assert_eq!(ai_prompts_dir(root()), local.join("prompts"));
        assert_eq!(ai_curated_manifest(root()), local.join("curated.json"));
    }

    #[test]
    fn cache_holds_disposable_buckets_only() {
        assert_eq!(logs_dir(root()), root().join("cache/logs"));
        assert_eq!(
            webview2_cache_dir(root()),
            root().join("cache/webview2")
        );
        assert_eq!(
            staging_cache_dir(root()),
            root().join("cache/staging")
        );
        assert_eq!(media_cache_dir(root()), root().join("cache/media"));
        assert_eq!(
            index_cache_dir(root()),
            root().join("cache/index")
        );
        assert_eq!(
            downloads_cache_dir(root()),
            root().join("cache/downloads")
        );
    }

    #[test]
    fn no_user_data_under_flutter_data_dir() {
        let buckets = [
            config_dir(root()),
            state_dir(root()),
            plugins_dir(root()),
            ai_extensions_dir(root()),
            sandbox_dir(root()),
            cache_dir(root()),
        ];
        let flutter_data = flutter_data_dir(root());
        for path in buckets {
            assert!(!path.starts_with(&flutter_data), "{path:?} 落在 data/ 里");
        }
    }

    #[test]
    fn recency_and_geoip_left_flutter_data_dir() {
        assert_eq!(
            recency_path(root()),
            root().join("state/apps/launcher/recency.json")
        );
        assert!(!recency_path(root()).starts_with(flutter_data_dir(root())));
        let geoip = proxy_data_dir(root()).join(GEOIP_DB_FILE);
        assert!(!geoip.starts_with(flutter_data_dir(root())));
        assert_eq!(vscode_token_path(root()), root().join("cache/vscode-bridge.token"));
    }

    #[test]
    fn layout_marker_is_inside_state() {
        assert_eq!(
            layout_marker_path(root()),
            root().join("state").join(".layout-v3-migrated")
        );
    }

    #[test]
    fn plugin_asset_prefers_new_dir_then_legacy() {
        // 用一个**磁盘上不存在**的根，否则真实安装目录里的 `Modules/pet/engine` 会干扰判断。
        let ghost = Path::new("Z:/lunac-does-not-exist-091");
        // 两个目录都不存在：返回新路径，错误信息才指向正确位置。
        assert_eq!(
            plugin_asset(ghost, "pet", "engine"),
            ghost
                .join("extensions")
                .join("market")
                .join("pet")
                .join("engine")
        );
        assert_eq!(
            legacy_plugin_dir(ghost, "pet").join("engine"),
            ghost.join("Modules").join("pet").join("engine")
        );
    }

    #[test]
    fn plugin_asset_falls_back_to_legacy_when_only_legacy_exists() {
        let base = std::env::temp_dir().join(format!(
            "lunac-paths-asset-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = legacy_plugin_dir(&base, "pet").join("engine");
        std::fs::create_dir_all(&legacy).unwrap();
        assert_eq!(plugin_asset(&base, "pet", "engine"), legacy, "只有旧目录时回退它");

        // 新目录存在则优先。
        let fresh = plugin_dir(&base, "pet").join("engine");
        std::fs::create_dir_all(&fresh).unwrap();
        assert_eq!(plugin_asset(&base, "pet", "engine"), fresh, "新目录优先");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn agent_slot_cache_is_per_slot() {
        assert_eq!(
            agent_slot_logs_dir(root(), "side"),
            root().join("cache").join("agent-side").join("logs")
        );
        assert_ne!(
            agent_slot_cache_dir(root(), "main"),
            agent_slot_cache_dir(root(), "pet")
        );
    }
}
