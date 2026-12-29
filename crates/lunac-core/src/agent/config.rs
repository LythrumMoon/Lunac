//! AI 配置（`config/ai.json`）的形状、解析与落盘，以及 `agent.exe` 定位。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::*;

/// agent 可执行文件名（与 v1 `AGENT_EXE` 一致）。
pub(crate) const AGENT_EXE: &str = "agent.exe";

/// 事件队列上限：Dart 侧极端卡顿时丢最旧的（聊天记录另有 UI 状态，不会因此丢内容）。
pub(crate) const MAX_QUEUED_EVENTS: usize = 4000;

/// 一条保存的模型配置（`config/ai.json` 的 `savedModels[]`）。
///
/// CMD-078：`ai.json` 升级成多模型存储，但**顶层 `provider` / `url` / `key` /
/// `model` / `thinkingEffort` 永远保留**（老宿主、老配置文件、外部工具都还在读
/// 那几个键）。`savedModels` 缺失时由顶层字段合成一条，读路径 100% 兼容。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AiModelProfile {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub url: String,
    pub key: String,
    pub model: String,
    pub thinking_effort: String,
    pub vision: bool,
    /// 可选显式/探测到的模型上下文窗口上限（token）；`None` 时按模型规格表自动推断。
    pub context_window: Option<u64>,
}

/// AI 配置（`<exe 根>/config/ai.json`，与 v1 `storage::AiConfig` 字段同名）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AiConfig {
    pub provider: String,
    pub url: String,
    pub key: String,
    pub model: String,
    pub agent_url: String,
    pub search_provider: String,
    pub search_key: String,
    /// 当前生效的思考力度（`off` / `low` / `medium` / `high`；空 = 未配置）。
    pub thinking_effort: String,
    /// 全部已保存的模型（至少一条；缺失时由顶层字段合成）。
    pub saved_models: Vec<AiModelProfile>,
    /// 当前选中的模型 id（空 = 用第一条）。
    pub active_model_id: String,
    /// U2-A：可选「视觉槽位」模型 id（`visionModelId`）。空 / 缺失 = 不注入
    /// `LUNAC_VISION_*`，看图请求仍走主模型（老行为逐字节不变）。
    #[serde(default, rename = "visionModelId", skip_serializing_if = "Option::is_none")]
    pub vision_model_id: Option<String>,
}

/// M10 分级路由落盘文件名（`<root>/config/ai/routing.json`）。
pub(crate) const ROUTING_FILE: &str = "routing.json";

/// core-agent 的 provider-router 配置（与 `provider_router::from_json_str` 同形）。
///
/// 宿主把用户在设置面板里保存的「三档模型 + 有序容灾链 + 会话预算」桥接成这条
/// JSON 后注入；没有配置时**不注入**，老行为逐字节不变。
pub const PROVIDER_ROUTING_ENV: &str = "LUNAC_PROVIDER_ROUTING";
/// 「分级路由与容灾」面板的持久化文件（UI 形状，不是上面的 `{providers,router}`）。
pub const MODEL_ROUTING_FILE_ENV: &str = "LUNAC_MODEL_ROUTING_FILE";
/// 会话硬预算上限：只在用户填了数值时注入。
pub const MAX_COST_ENV: &str = "LUNAC_MAX_COST_CNY";
pub const MAX_TOKENS_ENV: &str = "LUNAC_MAX_TOKENS";

/// 三档路由槽位。`None` = 跟随当前模型（不做该档的显式分流）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingTierSlots {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balanced: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep: Option<String>,
}

/// 会话硬预算（80% 预警 / 100% 暂停由 `provider_router` 执行）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingBudget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_cny: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

/// 「分级路由与容灾」面板的持久化形状（`config/ai/routing.json`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoutingConfig {
    #[serde(default)]
    pub tiers: RoutingTierSlots,
    /// 有序容灾降级链（模型 id），顺序即优先级。
    #[serde(default)]
    pub fallback_chain: Vec<String>,
    #[serde(default)]
    pub budget: RoutingBudget,
    /// 力工（`balanced` 槽位）免深度思考：开着时执行类请求不带思考预算。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_no_thinking: Option<bool>,
}

impl ModelRoutingConfig {
    pub(crate) fn has_policy(&self) -> bool {
        self.tiers.fast.is_some()
            || self.tiers.balanced.is_some()
            || self.tiers.deep.is_some()
            || !self.fallback_chain.is_empty()
            || self.budget.max_cost_cny.is_some()
            || self.budget.max_tokens.is_some()
            || self.worker_no_thinking.is_some()
    }
}


/// 从 JSON 值里读一个字段的原始字符串。
pub(crate) fn text_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 思考力度字段：新写 `thinkingEffort`（camelCase），也容忍 `thinking_effort`。
pub(crate) fn effort_field(value: &serde_json::Value) -> String {
    let effort = text_field(value, "thinkingEffort");
    if effort.is_empty() {
        text_field(value, "thinking_effort")
    } else {
        effort
    }
}

/// `savedModels[]` 解析：坏条目跳过，不因为一条脏数据丢掉整份配置。
pub(crate) fn parse_saved_models(value: &serde_json::Value) -> Vec<AiModelProfile> {
    let Some(items) = value.get("savedModels").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut models = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if !item.is_object() {
            continue;
        }
        let id = text_field(item, "id");
        let model = AiModelProfile {
            id: if id.is_empty() {
                format!("model-{}", index + 1)
            } else {
                id
            },
            name: text_field(item, "name"),
            provider: text_field(item, "provider"),
            url: text_field(item, "url"),
            key: text_field(item, "key"),
            model: text_field(item, "model"),
            thinking_effort: effort_field(item),
            vision: item
                .get("vision")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            context_window: item
                .get("contextWindow")
                .or_else(|| item.get("context_window"))
                .and_then(|v| v.as_u64())
                .filter(|&n| n >= 4_096),
        };
        // 同 id 只保留第一条，避免界面按 id 激活时命中重复项。
        if models.iter().any(|m: &AiModelProfile| m.id == model.id) {
            continue;
        }
        models.push(model);
    }
    models
}

impl AiConfig {
    /// 顶层字段合成的模型条目（`savedModels` 缺失时的兼容路径）。
    pub(crate) fn synthesized_model(&self) -> AiModelProfile {
        AiModelProfile {
            id: "default".to_string(),
            name: self.model.clone(),
            provider: self.provider.clone(),
            url: self.url.clone(),
            key: self.key.clone(),
            model: self.model.clone(),
            thinking_effort: self.thinking_effort.clone(),
            vision: false,
            context_window: None,
        }
    }

    /// 离线内置模型上下文窗口规格表（第 3 级回退，覆盖主流模型家族）。
    pub fn infer_model_context_window(model: &str) -> u64 {
        let m = model.trim().to_ascii_lowercase();
        if m.contains("deepseek-v4") || m.contains("deepseek-4") {
            return 1_000_000;
        }
        if m.contains("gemini-1.5")
            || m.contains("gemini-2")
            || m.contains("gemini-3")
            || m.contains("gemini-4")
        {
            return 1_048_576;
        }
        if m.contains("gpt-4.1") {
            return 1_047_576;
        }
        if m.contains("gpt-5") {
            return 400_000;
        }
        if m.contains("kimi-k2") || m.contains("moonshot-v1-256k") {
            return 256_000;
        }
        if m.contains("claude-") || m.contains("claude3") || m.contains("claude4") {
            return 200_000;
        }
        if m.contains("deepseek")
            || m.contains("gpt-4o")
            || m.contains("o3")
            || m.contains("o4")
            || m.contains("qwen")
            || m.contains("glm-")
        {
            return 128_000;
        }
        128_000
    }

    /// 最终生效上下文窗口上限（Tier 1 显式/探测缓存 > Tier 3 内置规格表）。
    pub fn effective_context_window(&self) -> u64 {
        let active = self.active_model();
        if let Some(explicit) = active.context_window.filter(|&n| n >= 4_096) {
            return explicit;
        }
        Self::infer_model_context_window(&self.model)
    }

    /// U2-A：`visionModelId` 指向的视觉槽位模型（先按 `id` 命中，再按 `model` 名）。
    ///
    /// 未配置 / 指向已删除的模型 / 模型缺凭据 ⇒ `None`（调用方据此**不注入**
    /// `LUNAC_VISION_*`，看图请求回落到主模型，不产生半个坏槽位）。
    pub fn resolve_vision_model(&self) -> Option<&AiModelProfile> {
        let wanted = self.vision_model_id.as_deref()?.trim();
        if wanted.is_empty() {
            return None;
        }
        let hit = self
            .saved_models
            .iter()
            .find(|m| m.id == wanted)
            .or_else(|| self.saved_models.iter().find(|m| m.model == wanted))?;
        if hit.key.trim().is_empty() || hit.model.trim().is_empty() {
            return None;
        }
        Some(hit)
    }

    /// 当前选中的模型（`activeModelId` 命中优先，否则第一条）。
    pub fn active_model(&self) -> &AiModelProfile {
        self.saved_models
            .iter()
            .find(|m| !self.active_model_id.is_empty() && m.id == self.active_model_id)
            .or_else(|| self.saved_models.first())
            .expect("savedModels is never empty after normalization")
    }
}

impl AiConfig {
    /// 真正喂给 agent 的端点：`agent_url` 显式优先，否则去掉末尾 `/v1` 再拼 `/anthropic`。
    pub fn endpoint(&self) -> String {
        agent_endpoint(&self.url, &self.agent_url)
    }

    /// 配置是否可用（key 与端点都必须有；model 缺省 deepseek-flash）。
    pub fn validate(&self) -> Result<(), String> {
        if self.key.trim().is_empty() {
            return Err("AI 未配置：config/ai.json 缺少 key".to_string());
        }
        if self.endpoint().trim().is_empty() {
            return Err("AI 未配置：config/ai.json 缺少 url".to_string());
        }
        Ok(())
    }
}

/// 定位 `agent.exe`：环境变量（显式覆盖）→ `resources/agent.exe`（CMD-091 正式布局）
/// → 安装目录 / 仓库开发产物里**最新**的那个。
///
/// `resources/agent.exe` 无条件优先：打包后的安装目录里它才是随版本更新的那一份，
/// 根目录的 `agent.exe` 只是 dev / 旧布局回退。
///
/// 2026-11-15 改口径：以前是「安装目录优先、仓库产物 release 优先」，于是两份旧产物
/// （安装目录里手工拷的副本、`target/release` 停在几个月前）会静默顶掉刚构建好的
/// `target/debug/agent.exe` —— 用户看到的就是「明明修过，行为还是旧的」。
/// 现在在回退路径里**按 mtime 取最新**（`LUNAC_AGENT_EXE` 仍然无条件优先）。
pub fn find_agent_exe(root: &Path) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("LUNAC_AGENT_EXE") {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(path);
        }
    }
    let packaged = root.join("resources").join(AGENT_EXE);
    if packaged.is_file() {
        return Some(packaged);
    }
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut consider = |candidate: PathBuf| {
        if !candidate.is_file() {
            return;
        }
        let stamp = std::fs::metadata(&candidate)
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().map(|(old, _)| stamp > *old).unwrap_or(true) {
            best = Some((stamp, candidate));
        }
    };
    consider(root.join(AGENT_EXE));
    consider(root.join("resources").join(AGENT_EXE));
    // 开发布局：宿主在 `<repo>/app-flutter/build/windows/x64/runner/Debug`，
    // 向上最多 16 级找 `<repo>/core-agent/target/{release,debug}/agent.exe`。
    let mut cursor = Some(root);
    for _ in 0..16 {
        let Some(dir) = cursor else {
            break;
        };
        for profile in ["release", "debug"] {
            consider(
                dir.join("core-agent")
                    .join("target")
                    .join(profile)
                    .join(AGENT_EXE),
            );
        }
        cursor = dir.parent();
    }
    best.map(|(_, picked)| picked)
}

/// R1（2026-12-09）：agent 子进程的统一解析结果。
///
/// 只合并**可执行文件**，绝不合并进程：每次调用仍然 `spawn` 一个独立子进程，
/// Job Object / OOM 隔离 / 进程树强杀能力保持 100% 不变。
pub struct AgentSpawnTarget {
    pub exe: PathBuf,
    /// true ⇒ 在参数最前面加 `--agent`，让同一份 `lunac-daemon.exe` 进入 agent 模式。
    pub self_mode: bool,
}

/// 解析「该用哪个可执行文件、要不要加 `--agent`」。
///
/// 优先级：
/// 1. `LUNAC_AGENT_EXE` 显式指向的独立 `agent.exe`（测试 / 实验覆盖，永远优先）；
/// 2. `current_exe()` 就是 `lunac-daemon.exe` ⇒ 直接 `Command::new(current_exe()).arg("--agent")`
///    （零路径查找、零双二进制漂移）；
/// 3. 其它宿主（`cargo test` runner / 旧宿主）⇒ 回退到独立的 `agent.exe` 查找。
pub fn resolve_agent_spawn(root: &Path) -> Option<AgentSpawnTarget> {
    if let Ok(explicit) = std::env::var("LUNAC_AGENT_EXE") {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(AgentSpawnTarget {
                exe: path,
                self_mode: false,
            });
        }
    }
    if let Ok(current) = std::env::current_exe() {
        if is_daemon_exe(&current) {
            return Some(AgentSpawnTarget {
                exe: current,
                self_mode: true,
            });
        }
    }
    find_agent_exe(root).map(|exe| AgentSpawnTarget {
        exe,
        self_mode: false,
    })
}

/// 判断当前可执行文件是不是 `lunac-daemon.exe`（只认文件名，不依赖安装路径）。
pub(crate) fn is_daemon_exe(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| stem.eq_ignore_ascii_case("lunac-daemon"))
        .unwrap_or(false)
}

/// `LUNAC_AI_CONFIG` 只在「真正跑在宿主进程、且 root 就是 exe 根」时才可信。
///
/// 旧实现无条件认这个环境变量：`cargo test` 继承宿主 shell 环境，单测里
/// `save_config(&temp_dir, …)` 会一路写到用户线上的 `D:\Lunac\config\ai.json`，
/// 把真实凭据换成测试数据。因此：
/// - `#[cfg(test)]` 下永远不认（单测只碰自己传进来的目录）；
/// - 传入的 `root` 与 exe 目录不一致（显式目录 / 单测临时目录）时也不认。
pub(crate) fn honor_ai_config_override(root: &Path) -> bool {
    #[cfg(test)]
    {
        let _ = root;
        false
    }
    #[cfg(not(test))]
    {
        paths_match(root, &crate::pet::exe_root())
    }
}

/// 同一个目录的两种写法（`D:\a\b` / `d:\a\b\` / 相对路径）算相等。
#[cfg(not(test))]
pub(crate) fn paths_match(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// 配置文件候选路径（按优先级）：`LUNAC_AI_CONFIG` → `<root>/config/ai.json` →
/// 逐级向上的 `config/ai.json`（开发时可直接把 v1 的配置放仓库根）。
///
/// 不满足 [`honor_ai_config_override`] 时只认 `<root>/config/ai.json`：显式传入的
/// 目录（含单测临时目录）绝不回退到 exe 根 / 祖先目录里的线上配置。
pub(crate) fn config_candidates(root: &Path) -> Vec<PathBuf> {
    let primary = crate::paths::ai_config_path(root);
    if !honor_ai_config_override(root) {
        return vec![primary];
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(explicit) = std::env::var("LUNAC_AI_CONFIG") {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit.trim()));
        }
    }
    candidates.push(primary);
    let mut cursor = Some(root);
    for _ in 0..16 {
        let Some(dir) = cursor else {
            break;
        };
        let candidate = dir.join("config").join("ai.json");
        if !candidates.iter().any(|c| c == &candidate) {
            candidates.push(candidate);
        }
        cursor = dir.parent();
    }
    candidates
}

/// 保存时写到哪里：宿主进程里 `LUNAC_AI_CONFIG`（显式覆盖）优先，否则 `<root>/config/ai.json`。
pub(crate) fn write_config_path(root: &Path) -> PathBuf {
    if honor_ai_config_override(root) {
        if let Ok(explicit) = std::env::var("LUNAC_AI_CONFIG") {
            if !explicit.trim().is_empty() {
                return PathBuf::from(explicit.trim());
            }
        }
    }
    crate::paths::ai_config_path(root)
}

/// 读原始配置（第一个存在的合法 JSON）；没有 / 全坏时返回 `{}`。
pub fn config_value(root: &Path) -> serde_json::Value {
    for path in config_candidates(root) {
        if !path.is_file() {
            continue;
        }
        let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            return value;
        }
    }
    serde_json::Value::Object(serde_json::Map::new())
}

/// 读 AI 配置：`LUNAC_AI_CONFIG` → `<exe 根>/config/ai.json` → 逐级向上的 `config/ai.json`。
pub fn load_config(root: &Path) -> Result<(AiConfig, PathBuf), String> {
    for path in config_candidates(root) {
        if !path.is_file() {
            continue;
        }
        let text = crate::hot_config_cache::read_cached_string(&path)
            .ok_or_else(|| format!("读取 AI 配置失败（{}）", path.display()))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("AI 配置不是合法 JSON（{}）: {e}", path.display()))?;
        let read = |key: &str| -> String {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let mut config = AiConfig {
            provider: read("provider"),
            url: read("url"),
            key: read("key"),
            model: read("model"),
            agent_url: read("agent_url"),
            search_provider: read("search_provider"),
            search_key: read("search_key"),
            thinking_effort: effort_field(&value),
            saved_models: parse_saved_models(&value),
            active_model_id: read("activeModelId"),
            vision_model_id: Some(read("visionModelId"))
                .filter(|id| !id.is_empty()),
        };
        if config.model.is_empty() {
            config.model = "deepseek-flash".to_string();
        }
        // 多模型：`savedModels` 缺失（老配置）⇒ 用顶层字段合成一条。存在时由
        // 选中的那条覆盖生效的 provider / url / key / model，空缺字段回落顶层。
        if config.saved_models.is_empty() {
            config.saved_models.push(config.synthesized_model());
        }
        let active = config.active_model().clone();
        // 选中模型的有效字段覆盖顶层（顶层仍保留，供老宿主读取）。合成条目的字段
        // 本就来自顶层，所以这条覆盖对老配置是无操作。
        if !active.provider.is_empty() {
            config.provider = active.provider.clone();
        }
        if !active.url.is_empty() {
            config.url = active.url.clone();
        }
        if !active.key.is_empty() {
            config.key = active.key.clone();
        }
        if !active.model.is_empty() {
            config.model = active.model.clone();
        }
        if !active.thinking_effort.is_empty() {
            config.thinking_effort = active.thinking_effort.clone();
        }
        if config.model.is_empty() {
            config.model = "deepseek-flash".to_string();
        }
        config.validate()?;
        return Ok((config, path));
    }
    Err("AI 未配置：找不到 config/ai.json（可在「设置 → AI 模型」里直接填写）".to_string())
}

/// 保存 AI 配置（设置面板用）：与现有文件**合并**，只覆盖传入的字段，
/// 不丢掉 `search_provider` / `image_*` 等 v1 写的其它键。
pub fn save_config(root: &Path, update: &serde_json::Value) -> Result<(), String> {
    let Some(patch) = update.as_object() else {
        return Err("AI 配置必须是 JSON 对象".to_string());
    };
    let path = write_config_path(root);
    // 以「当前生效的配置」为底（可能是祖先目录里 v1 的那份），再叠加本次修改。
    let mut base = config_value(root);
    if !base.is_object() {
        base = serde_json::Value::Object(serde_json::Map::new());
    }
    let object = base.as_object_mut().expect("object ensured above");
    for (key, value) in patch {
        object.insert(key.clone(), value.clone());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建配置目录失败（{}）: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&base)
        .map_err(|e| format!("序列化 AI 配置失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text).map_err(|e| format!("写配置失败（{}）: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换配置失败（{}）: {e}", path.display()))?;
    crate::hot_config_cache::store_cached_string(&path, &text);
    Ok(())
}
