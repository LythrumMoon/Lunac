//! 安装目录的**唯一真相源**（CMD-091 / R2）：严格 6+1 顶层桶，别处一律从这里取路径。
//!
//! 布局（`<root>` = exe 所在目录）：
//!
//! | 桶 | 用途 |
//! | --- | --- |
//! | `<root>/config/` | 应用配置，按插件归属分类：`app/ ai/ music/ tuning/ pet/` + `plugins/` |
//! | `<root>/state/` | 持久状态与认知库（`mind.db` / `chat.db` / `memory/` / `checkpoints/` / `apps/`） |
//! | `<root>/extensions/` | `downloads/`（上游压缩包）、`market/<id>/{deps,src,dist,app}/`、`local/` |
//! | `<root>/workspace/` | `default/`、`change-review/`、`worktrees/`（不可当缓存删） |
//! | `<root>/cache/` | **纯可再生缓存**：`index/`、`media/`、`tool-outputs/` 等 |
//! | `<root>/logs/` | 宿主 / 插件 / 崩溃日志（R3 分级日志的落点） |
//! | `<root>/data/` | Flutter 引擎保留目录；其中 `data/electron/` 是 Electron `userData` |
//!
//! **硬约束**：
//! - `cache/` 只放随时可重建的临时缓存，日志、驱动/上游压缩包、worktree 一律不住这里；
//! - `config/ai.json` 是升级期间**永不移动、永不改写**的凭据文件，保留在 config 根；
//! - `data/` 只承载引擎与 Electron `userData`，绝不放用户 / 应用 / 插件数据。
//!
//! 旧布局（v2 的 `runtime/`、`plugin-data/`、`plugins/`、`sandbox/`、`temp/`，
//! 以及 v1 的 `Modules/`、`ModuleData/`、`skills/`、`tools/`、`prompts/`）
//! 只在 `migration.rs` 里作为迁移来源出现；`legacy_*` 系列只用于只读回退。

use std::path::{Path, PathBuf};

// ── 1 应用配置（按插件归属分类） ─────────────────────────────────────

/// 配置归属分组（R2）：`app` / `ai` / `music` / `tuning` / `pet`。
pub const CONFIG_GROUPS: [&str; 5] = ["app", "ai", "music", "tuning", "pet"];

/// `<root>/config`
pub fn config_dir(root: &Path) -> PathBuf {
    root.join("config")
}

/// `<root>/config/<group>`（`group` 必须是 [`CONFIG_GROUPS`] 之一）。
pub fn config_group_dir(root: &Path, group: &str) -> PathBuf {
    debug_assert!(
        CONFIG_GROUPS.contains(&group),
        "unknown config group: {group}"
    );
    config_dir(root).join(group)
}

/// `<root>/config/app`
pub fn config_app_dir(root: &Path) -> PathBuf {
    config_group_dir(root, "app")
}

/// `<root>/config/ai`
pub fn config_ai_dir(root: &Path) -> PathBuf {
    config_group_dir(root, "ai")
}

/// `<root>/config/music`
pub fn config_music_dir(root: &Path) -> PathBuf {
    config_group_dir(root, "music")
}

/// `<root>/config/tuning`
pub fn config_tuning_dir(root: &Path) -> PathBuf {
    config_group_dir(root, "tuning")
}

/// `<root>/config/pet`
pub fn config_pet_dir(root: &Path) -> PathBuf {
    config_group_dir(root, "pet")
}

/// 分类后的配置落点：`<root>/config/<group>/<name>`。
pub fn config_file_path(root: &Path, group: &str, name: &str) -> PathBuf {
    config_group_dir(root, group).join(name)
}

/// 旧的扁平配置落点：`<root>/config/<name>`（只读回退 / 迁移来源）。
pub fn config_legacy_path(root: &Path, name: &str) -> PathBuf {
    config_dir(root).join(name)
}

/// 读配置时优先分类目录；分类文件不存在再回退旧扁平文件。
///
/// 这是「升级永不破坏用户配置」的关键：老版本写在 `config/*.json` 的文件，
/// 即使迁移还没跑或迁移被跳过，也仍然读得到。
pub fn config_read_path(root: &Path, group: &str, name: &str) -> PathBuf {
    let canonical = config_file_path(root, group, name);
    if canonical.exists() {
        return canonical;
    }
    let legacy = config_legacy_path(root, name);
    if legacy.exists() {
        return legacy;
    }
    canonical
}

/// 写配置时的落点：已有分类文件写分类；只有旧扁平文件就继续写它（避免新旧分叉）；
/// 全新配置一律写分类目录。
///
/// 返回前会幂等创建目标父目录 —— 调用方大量使用 `fs::write(path)` 直接落盘，
/// 分类子目录（`config/app` 等）不保证已存在。
pub fn config_write_path(root: &Path, group: &str, name: &str) -> PathBuf {
    let canonical = config_file_path(root, group, name);
    if canonical.exists() {
        return canonical;
    }
    let legacy = config_legacy_path(root, name);
    if legacy.exists() {
        return legacy;
    }
    if let Some(parent) = canonical.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    canonical
}

/// `<root>/config/ai.json`（agent 凭据；`LUNAC_AI_CONFIG` 注入的同一份）。
///
/// R2：AI 凭据文件是唯一保留在 `config/` 根的文件（升级期间永不移动、永不改写）。
/// 非凭据的 AI 配置（人格、对话设置、定价、MCP）都落到 `config/ai/`。
pub fn ai_config_path(root: &Path) -> PathBuf {
    // 旧凭据文件优先：迁移永不移动它，任何 payload 模板也不得把它遮住。
    let legacy = config_legacy_path(root, "ai.json");
    if legacy.exists() {
        return legacy;
    }
    config_read_path(root, "ai", "ai.json")
}

/// `<root>/config/plugins`（`trusted.json` / `toolchain.json` / 未来的 state.json）。
pub fn plugins_config_dir(root: &Path) -> PathBuf {
    config_dir(root).join("plugins")
}

// ── 2 插件安装目录（extensions/） ───────────────────────────────────

/// `<root>/extensions`
pub fn extensions_dir(root: &Path) -> PathBuf {
    root.join("extensions")
}

/// `<root>/extensions/downloads`：GitHub / 上游 zip / 7z / 安装器压缩包。
///
/// R2 把下载缓存从 `cache/downloads` 迁出 —— 它是「可重下但不在安装目录内再生」的
/// 上游资产，与纯缓存分开，避免清理 `cache/` 时误删正在续传的安装包。
pub fn extensions_downloads_dir(root: &Path) -> PathBuf {
    extensions_dir(root).join("downloads")
}

/// 兼容旧调用名：下载目录已迁到 [`extensions_downloads_dir`]。
pub fn downloads_cache_dir(root: &Path) -> PathBuf {
    extensions_downloads_dir(root)
}

/// `<root>/extensions/market`（取代 v2 `plugins/` 与 v1 `Modules/`）。
pub fn plugins_dir(root: &Path) -> PathBuf {
    extensions_dir(root).join("market")
}

/// `<root>/extensions/market/<id>`
pub fn plugin_dir(root: &Path, id: &str) -> PathBuf {
    plugins_dir(root).join(id)
}

/// 统一四段式插件布局（R2）：`deps` / `src` / `dist` / `app`。
pub const PLUGIN_SECTIONS: [&str; 4] = ["deps", "src", "dist", "app"];

/// `<root>/extensions/market/<id>/<section>`。
pub fn plugin_section_dir(root: &Path, id: &str, section: &str) -> PathBuf {
    debug_assert!(
        PLUGIN_SECTIONS.contains(&section),
        "unknown plugin section: {section}"
    );
    plugin_dir(root, id).join(section)
}

/// 幂等创建插件的四段式目录，返回插件根。
pub fn ensure_plugin_layout(root: &Path, id: &str) -> PathBuf {
    let dir = plugin_dir(root, id);
    for section in PLUGIN_SECTIONS {
        ensure_dir(&dir.join(section));
    }
    dir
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

/// M4 可选外部 embedding 模型目录：`<root>/extensions/market/ai/models/embedding`。
///
/// 外部 embedding 模型是 `ai` 插件模块的可选资产，所以跟 `extensions/` 走，
/// 不落在可随时清空的 `cache/` 里；旧安装目录 `<root>/Modules/ai/models/embedding`
/// 仍按 [`plugin_asset`] 的规则只读回退。内置 `builtin-ngram-i8-v1` 直接编译进
/// `.exe`，这里为空也照样能检索。
pub fn embedding_models_dir(root: &Path) -> PathBuf {
    plugin_asset(root, "ai", "models/embedding")
}

/// **本地核心能力目录**：`<root>/extensions/local`。
///
/// 承载技能（`<key>/SKILL.md`）、自定义工具（`<name>.json`）、提示词
/// （`prompts/<name>.md`）。`curated.json` 是清单，**不是**工具定义。
pub fn ai_extensions_dir(root: &Path) -> PathBuf {
    extensions_dir(root).join("local")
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

/// `<root>/state/apps`：内置模块的持久 KV 状态桶。
///
/// 保留旧函数名 `plugin_data_dir`，让调用方零改动。
pub fn plugin_data_dir(root: &Path) -> PathBuf {
    state_dir(root).join("apps")
}

/// `<root>/state/apps/<id>`（`plugin_kv.rs` 的 `kv.json` 就落在这里）。
pub fn plugin_data_of(root: &Path, id: &str) -> PathBuf {
    plugin_data_dir(root).join(id)
}

/// `<root>/state/<id>`：插件自己的持久状态目录（桌宠 / 代理 / 音乐等状态文件）。
///
/// 与 [`plugin_data_of`]（KV 桶）分开，专门承接原先散落在 `ModuleData/` 的
/// `pet-state.json` / `proxy-state.json` / `music-state.json`。**只写这里，绝不回写
/// `ModuleData/`**；旧文件在 `migration.rs` 里一次性、只读式迁入。
pub fn plugin_state_dir(root: &Path, id: &str) -> PathBuf {
    state_dir(root).join(id)
}

/// `<root>/state/pet/pet-state.json`（旧 `ModuleData/pet/pet-state.json` 的落点）。
pub fn pet_state_path(root: &Path) -> PathBuf {
    plugin_state_dir(root, "pet").join("pet-state.json")
}

/// `<root>/state/proxy/proxy-state.json`（旧 `ModuleData/proxy/proxy-state.json`）。
pub fn proxy_state_path(root: &Path) -> PathBuf {
    plugin_state_dir(root, "proxy").join("proxy-state.json")
}

/// `<root>/state/music/music-state.json`（旧 `ModuleData/music/music-state.json`）。
pub fn music_state_path(root: &Path) -> PathBuf {
    plugin_state_dir(root, "music").join("music-state.json")
}

/// `<root>/state/apps/plugins/runtime/<id>.json`（插件宿主运行态）。
pub fn plugin_runtime_state_path(root: &Path, id: &str) -> PathBuf {
    plugin_data_of(root, "plugins")
        .join("runtime")
        .join(format!("{id}.json"))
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

/// `<root>/state/checkpoints/agent-<slot>`（逐槽检查点隔离）。
pub fn agent_slot_checkpoints_dir(root: &Path, slot: &str) -> PathBuf {
    checkpoints_dir(root).join(format!("agent-{slot}"))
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
pub fn app_registry_path(root: &Path) -> PathBuf {
    launcher_dir(root).join("app_registry.json")
}

/// `<root>/state/themes`
pub fn themes_dir(root: &Path) -> PathBuf {
    state_dir(root).join("themes")
}

/// 一次性迁移标记：`<root>/state/.layout-r2-migrated`。
///
/// R2 升级会把 v3 布局里的 `cache/logs`、`cache/downloads`、`cache/agent-*/worktrees`
/// 与扁平 `config/*.json` 再收口一次，所以标记版本独立于 v3。
pub fn layout_marker_path(root: &Path) -> PathBuf {
    state_dir(root).join(".layout-r2-migrated")
}

// ── 5 沙箱工作区（workspace/，不是缓存，不能随手删） ────────────────

/// `<root>/workspace`（取代 v2 `sandbox/` 与 `plugin-data/sandbox/`）。
pub fn sandbox_dir(root: &Path) -> PathBuf {
    root.join("workspace")
}

/// `<root>/workspace/default`（agent 默认 cwd / 转换中间件落点）。
pub fn sandbox_workspace_dir(root: &Path) -> PathBuf {
    sandbox_dir(root).join("default")
}

/// 语义别名：`workspace/default`。
pub fn workspace_default_dir(root: &Path) -> PathBuf {
    sandbox_workspace_dir(root)
}

/// `<root>/workspace/change-review`（变更快照，取代 `temp/change-review`）。
pub fn change_review_dir(root: &Path) -> PathBuf {
    sandbox_dir(root).join("change-review")
}

/// `<root>/workspace/worktrees`
pub fn worktrees_dir(root: &Path) -> PathBuf {
    sandbox_dir(root).join("worktrees")
}

/// `<root>/workspace/worktrees/agent-<slot>`（逐槽 worktree 隔离）。
pub fn agent_slot_worktrees_dir(root: &Path, slot: &str) -> PathBuf {
    worktrees_dir(root).join(format!("agent-{slot}"))
}

// ── 6 缓存数据（cache/，纯可再生） ──────────────────────────────────

/// `<root>/cache`
pub fn cache_dir(root: &Path) -> PathBuf {
    root.join("cache")
}

/// `<root>/cache/index`（`app-index-cache.json` / `file-index-cache.json`）。
pub fn index_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("index")
}

/// `<root>/cache/media`（`music-covers/` / `webm-audio/` / `pet-tts/` / `clipboard/` / `app-preview/`）。
pub fn media_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("media")
}

/// `<root>/cache/media/agent-<slot>/images`（agent 出图临时落点）。
pub fn agent_slot_images_dir(root: &Path, slot: &str) -> PathBuf {
    media_cache_dir(root)
        .join(format!("agent-{slot}"))
        .join("images")
}

/// `<root>/cache/tool-outputs`（超长工具输出全文落盘）。
pub fn tool_outputs_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("tool-outputs")
}

/// `<root>/cache/tool-outputs/agent-<slot>`（逐槽工具输出隔离）。
pub fn agent_slot_tool_outputs_dir(root: &Path, slot: &str) -> PathBuf {
    tool_outputs_dir(root).join(format!("agent-{slot}"))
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

/// `<root>/cache/agent-<slot>`（agent 槽位的临时 scratch：语义索引 / 摘要等）。
pub fn agent_slot_cache_dir(root: &Path, slot: &str) -> PathBuf {
    cache_dir(root).join(format!("agent-{slot}"))
}

/// `<root>/cache/update`（更新包与安装器暂存）。
#[allow(dead_code)]
pub fn update_cache_dir(root: &Path) -> PathBuf {
    cache_dir(root).join("update")
}

/// `<root>/cache/vscode-bridge.token`
pub fn vscode_token_path(root: &Path) -> PathBuf {
    cache_dir(root).join("vscode-bridge.token")
}

// ── 7 日志（logs/，顶层独立桶） ─────────────────────────────────────

/// `<root>/logs`：宿主 / 崩溃 / 插件 / agent 槽位日志的唯一根。
pub fn logs_dir(root: &Path) -> PathBuf {
    root.join("logs")
}

/// `<root>/logs/app`（宿主主日志）。
pub fn app_logs_dir(root: &Path) -> PathBuf {
    logs_dir(root).join("app")
}

/// `<root>/logs/plugins/<plugin_id>`（R3 插件级日志）。
pub fn plugin_logs_dir(root: &Path, id: &str) -> PathBuf {
    logs_dir(root).join("plugins").join(id)
}

/// `<root>/logs/crashes`（R3 崩溃转储）。
pub fn crash_logs_dir(root: &Path) -> PathBuf {
    logs_dir(root).join("crashes")
}

/// `<root>/logs/agent-<slot>`（`LUNAC_LOG_DIR` 的注入值）。
pub fn agent_slot_logs_dir(root: &Path, slot: &str) -> PathBuf {
    logs_dir(root).join(format!("agent-{slot}"))
}

// ── 8 Electron userData（data/electron） ────────────────────────────

/// `<root>/data`：Flutter 引擎保留目录。
pub fn flutter_data_dir(root: &Path) -> PathBuf {
    root.join("data")
}

/// `<root>/data/electron`：Electron `app.setPath("userData", ...)` 的唯一落点。
///
/// 只在应用进程内使用；WebView2 / LocalStorage / 前端崩溃转储都落这里，不再污染
/// 安装根目录（根目录只保留 Electron 启动必需的 `.dll/.pak/locales/resources/`）。
pub fn electron_user_data_dir(root: &Path) -> PathBuf {
    flutter_data_dir(root).join("electron")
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
    fn six_plus_one_buckets_hang_directly_off_root() {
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
        assert_eq!(logs_dir(root()), root().join("logs"));
    }

    #[test]
    fn config_is_grouped_by_plugin_ownership() {
        for group in CONFIG_GROUPS {
            let dir = config_group_dir(root(), group);
            assert_eq!(dir, root().join("config").join(group));
            assert!(dir.starts_with(config_dir(root())));
        }
        assert_eq!(config_app_dir(root()), root().join("config/app"));
        assert_eq!(config_ai_dir(root()), root().join("config/ai"));
        assert_eq!(config_music_dir(root()), root().join("config/music"));
        assert_eq!(config_tuning_dir(root()), root().join("config/tuning"));
        assert_eq!(config_pet_dir(root()), root().join("config/pet"));
        assert_eq!(
            config_file_path(root(), "tuning", "tuning.json"),
            root().join("config/tuning/tuning.json")
        );
    }

    #[test]
    fn ai_credentials_stay_at_the_config_root() {
        // 没有旧文件时新装用户落到分类目录。
        let ghost = Path::new("Z:/lunac-does-not-exist-r2");
        assert_eq!(
            config_read_path(ghost, "ai", "ai.json"),
            config_ai_dir(ghost).join("ai.json")
        );
        // 旧安装的 `config/ai.json` 永不移动、永不改写。
        let base = temp_root("ai-config");
        std::fs::create_dir_all(config_dir(&base)).unwrap();
        std::fs::write(config_legacy_path(&base, "ai.json"), "{}").unwrap();
        assert_eq!(ai_config_path(&base), config_legacy_path(&base, "ai.json"));
        let _ = std::fs::remove_dir_all(base);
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
        assert_eq!(
            checkpoints_dir(root()),
            root().join("state").join("checkpoints")
        );
        assert_eq!(ai_checkpoint_dir(root()), checkpoints_dir(root()));
        assert_eq!(
            ai_memory_dir(root()),
            root().join("state").join("memory")
        );
        assert_eq!(plugin_data_of(root(), "pet"), root().join("state/apps/pet"));
        assert_eq!(pet_state_path(root()), root().join("state/pet/pet-state.json"));
        assert_eq!(
            proxy_state_path(root()),
            root().join("state/proxy/proxy-state.json")
        );
        assert_eq!(
            music_state_path(root()),
            root().join("state/music/music-state.json")
        );
        assert_eq!(
            launcher_dir(root()),
            root().join("state/apps/launcher")
        );
    }

    #[test]
    fn extensions_are_split_three_ways() {
        let market = plugins_dir(root());
        assert_eq!(market, root().join("extensions").join("market"));
        assert_eq!(plugin_dir(root(), "pet"), market.join("pet"));
        for section in PLUGIN_SECTIONS {
            assert_eq!(
                plugin_section_dir(root(), "pet", section),
                market.join("pet").join(section)
            );
        }
        let local = ai_extensions_dir(root());
        assert_eq!(local, root().join("extensions").join("local"));
        assert_eq!(ai_prompts_dir(root()), local.join("prompts"));
        assert_eq!(ai_curated_manifest(root()), local.join("curated.json"));
        assert_eq!(
            extensions_downloads_dir(root()),
            root().join("extensions").join("downloads")
        );
        assert_eq!(downloads_cache_dir(root()), extensions_downloads_dir(root()));
    }

    #[test]
    fn cache_holds_disposable_buckets_only() {
        assert_eq!(media_cache_dir(root()), root().join("cache/media"));
        assert_eq!(index_cache_dir(root()), root().join("cache/index"));
        assert_eq!(
            tool_outputs_dir(root()),
            root().join("cache/tool-outputs")
        );
        assert_eq!(
            webview2_cache_dir(root()),
            root().join("cache/webview2")
        );
        assert_eq!(
            staging_cache_dir(root()),
            root().join("cache/staging")
        );
        // 日志与下载已迁出 cache/。
        assert!(!logs_dir(root()).starts_with(cache_dir(root())));
        assert!(!extensions_downloads_dir(root()).starts_with(cache_dir(root())));
    }

    #[test]
    fn workspace_has_default_review_and_worktrees() {
        assert_eq!(sandbox_workspace_dir(root()), root().join("workspace/default"));
        assert_eq!(workspace_default_dir(root()), sandbox_workspace_dir(root()));
        assert_eq!(
            change_review_dir(root()),
            root().join("workspace/change-review")
        );
        assert_eq!(worktrees_dir(root()), root().join("workspace/worktrees"));
        assert_eq!(
            agent_slot_worktrees_dir(root(), "side"),
            root().join("workspace/worktrees/agent-side")
        );
        assert!(!worktrees_dir(root()).starts_with(cache_dir(root())));
    }

    #[test]
    fn logs_are_a_top_level_bucket() {
        assert_eq!(logs_dir(root()), root().join("logs"));
        assert_eq!(app_logs_dir(root()), root().join("logs/app"));
        assert_eq!(
            plugin_logs_dir(root(), "ai"),
            root().join("logs/plugins/ai")
        );
        assert_eq!(crash_logs_dir(root()), root().join("logs/crashes"));
        assert_eq!(
            agent_slot_logs_dir(root(), "side"),
            root().join("logs/agent-side")
        );
        assert_eq!(
            agent_slot_tool_outputs_dir(root(), "side"),
            root().join("cache/tool-outputs/agent-side")
        );
        assert_eq!(
            agent_slot_images_dir(root(), "side"),
            root().join("cache/media/agent-side/images")
        );
    }

    #[test]
    fn electron_user_data_lives_under_data() {
        assert_eq!(
            electron_user_data_dir(root()),
            root().join("data").join("electron")
        );
        assert!(electron_user_data_dir(root()).starts_with(flutter_data_dir(root())));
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
            logs_dir(root()),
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
            root().join("state").join(".layout-r2-migrated")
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
        let base = temp_root("asset");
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
    fn embedding_models_live_in_the_ai_plugin_module_not_cache() {
        // 外部 embedding 模型是 ai 插件模块的可选资产；不存在的根只返回新路径。
        let ghost = Path::new("Z:/lunac-does-not-exist-091");
        let expected = ghost
            .join("extensions")
            .join("market")
            .join("ai")
            .join("models")
            .join("embedding");
        assert_eq!(embedding_models_dir(ghost), expected);
        assert!(
            !embedding_models_dir(ghost).starts_with(cache_dir(ghost)),
            "外部模型不能再落在可清空的 cache/ 里"
        );
    }

    #[test]
    fn embedding_models_dir_falls_back_to_legacy_ai_module() {
        let base = temp_root("embed");
        let legacy = legacy_plugin_dir(&base, "ai")
            .join("models")
            .join("embedding");
        std::fs::create_dir_all(&legacy).unwrap();
        assert_eq!(embedding_models_dir(&base), legacy, "旧 Modules/ 只读回退");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn agent_slot_scratch_is_per_slot() {
        assert_ne!(
            agent_slot_cache_dir(root(), "main"),
            agent_slot_cache_dir(root(), "pet")
        );
        assert_ne!(
            agent_slot_logs_dir(root(), "main"),
            agent_slot_logs_dir(root(), "pet")
        );
        assert_eq!(
            agent_slot_checkpoints_dir(root(), "pet"),
            root().join("state/checkpoints/agent-pet")
        );
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-paths-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
