//! M2 对话主链路：拉起 `agent.exe`（core-agent）并用 stream-json 通信。
//!
//! 协议与 v1 **完全一致**（docs/flutter-migration.md §一 规则 2：不改 agent 协议）：
//!   · 参数：`--print --verbose --input-format stream-json --output-format stream-json
//!     --include-partial-messages --permission-prompt-tool stdio --permission-mode acceptEdits
//!     --add-dir <cwd> .`
//!     （`--print` 与 `--input-format stream-json` 同时存在时仍是常驻模式）；
//!   · stdin：每行一条 JSON（`user` / `control_response` / `set_history` / `pause` …）；
//!   · stdout：每行一条 JSON 事件（`system/*` / `stream_event` / `assistant` / `user` /
//!     `tool_output` / `usage_delta` / `result` / `control_request` / `control_cancel_request`）；
//!     非 `{` 开头的调试行丢弃；
//!   · 凭据与端点来自 `<exe 根>/config/ai.json`（与 v1 同一份），注入
//!     `LUNAC_AGENT_BASE_URL` / `LUNAC_AGENT_TOKEN` / `LUNAC_AGENT_MODEL`。
//!
//! 与 Dart 的边界：本文件只做进程与行缓冲；事件语义（文本增量 / 工具卡 / 审批卡）由
//! Dart 侧的 `chat_model.dart` 解释。Dart 用 `lunac_agent_poll` 取事件（20–50ms 一次，
//! 队列空时只是一次 Mutex 读，不产生 IO）。

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

/// agent 可执行文件名（与 v1 `AGENT_EXE` 一致）。
const AGENT_EXE: &str = "agent.exe";

/// 事件队列上限：Dart 侧极端卡顿时丢最旧的（聊天记录另有 UI 状态，不会因此丢内容）。
const MAX_QUEUED_EVENTS: usize = 4000;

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
const ROUTING_FILE: &str = "routing.json";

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
    fn has_policy(&self) -> bool {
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
fn text_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 思考力度字段：新写 `thinkingEffort`（camelCase），也容忍 `thinking_effort`。
fn effort_field(value: &serde_json::Value) -> String {
    let effort = text_field(value, "thinkingEffort");
    if effort.is_empty() {
        text_field(value, "thinking_effort")
    } else {
        effort
    }
}

/// `savedModels[]` 解析：坏条目跳过，不因为一条脏数据丢掉整份配置。
fn parse_saved_models(value: &serde_json::Value) -> Vec<AiModelProfile> {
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
    fn synthesized_model(&self) -> AiModelProfile {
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

/// stdin 的独占所有权（P1-17）。
///
/// 为什么要从状态锁里拆出来：`writeln!` + `flush()` 是一次**写管道**的系统调用。
/// 管道满了（agent 正在跑一条重工具、暂时不读 stdin）时它会阻塞，而旧实现是
/// **握着整把状态锁**阻塞的 —— 那一刻 Darwin/Flutter 侧的 `lunac_agent_poll`
/// （每几十毫秒一次）全部卡在 `state().lock()` 上，界面表现为「整个应用顿住」。
///
/// 现在这条管道有自己的锁：拿它 → 取走所有权 → **立刻放锁 → 才写**。
/// 状态锁只在「换掉 stdin 所有权」的那一瞬间被持有。
struct AgentState {
    child: Option<Child>,
    job: Option<crate::child_job::Job>,
    events: VecDeque<String>,
    /// 会话代次：每次 start / stop 都 +1。stdout 读线程只在代次仍匹配时入队，
    /// 于是「上一轮残留的读线程」不会把尾巴事件塞进新会话。
    generation: u64,
}

impl AgentState {
    fn new() -> AgentState {
        AgentState {
            child: None,
            job: None,
            events: VecDeque::new(),
            generation: 0,
        }
    }
}

// ── 多槽位（CMD-046：main / pet / side）─────────────────────────────
//
// 单进程单会话的老实现把「启动锁 / 状态 / stdin」各自做成一个全局单例，于是
// 桌宠聊天、侧对话与主对话只能抢同一条管道（事件互相偷、history 互相污染）。
// 现在按**槽位名**分成独立的 `AgentSlot`：每个槽一套锁 + 一套状态 + 一条 stdin，
// 槽之间没有任何共享状态，可以并行跑各自的 agent.exe。
//
// 兼容性：所有老入口（`start` / `stop` / `running` / `send` / `poll`）就是
// `"main"` 槽的薄封装，行为逐字节不变。

pub const SLOT_MAIN: &str = "main";
pub const SLOT_PET: &str = "pet";
pub const SLOT_SIDE: &str = "side";

/// 一个槽位的全部可变状态（锁粒度互不重叠：写管道时不握状态锁）。
pub struct AgentSlot {
    /// 槽位名（已归一化）。
    pub name: String,
    /// 启动/停止的互斥（P1-17 双启动竞态）：把「判活 + spawn + 落状态」整段串起来，
    /// 否则两个线程同时看到「没在跑」就会各 spawn 一个，留下谁都不管的野进程。
    start_lock: Mutex<()>,
    /// stdin 的独占所有权。
    input: Mutex<Option<ChildStdin>>,
    state: Mutex<AgentState>,
}

impl AgentSlot {
    fn new(name: &str) -> AgentSlot {
        AgentSlot {
            name: name.to_string(),
            start_lock: Mutex::new(()),
            input: Mutex::new(None),
            state: Mutex::new(AgentState::new()),
        }
    }

    fn start_lock(&self) -> &Mutex<()> {
        &self.start_lock
    }

    fn state(&self) -> &Mutex<AgentState> {
        &self.state
    }

    /// 把 stdin 所有权交出去 / 关掉（`None` = 没有可写的管道）。
    fn set_input(&self, stdin: Option<ChildStdin>) {
        let mut guard = self.input.lock().unwrap_or_else(|e| e.into_inner());
        *guard = stdin;
    }
}

/// 槽位名归一化：`main` / `pet` / `side` 原样保留，`chat<N>` 也认，其余一律落到 `main`。
///
/// 为什么归一而不拒绝：C ABI 传进来的是 Dart 的 `Utf8`，乱码 / 空串不该变成
/// 「agent 起不来」；落回 `main` 至少维持旧行为（同一条主对话）。
///
/// `chat<N>` 是多会话并行用的槽位（2026-12-05）：前一条会话还在跑时新开一条，
/// 各自一条独立 `agent.exe`，彼此不知情、不抢 stdin、不共享产物目录 —— 物理隔离。
/// 只认「chat + 纯数字」：乱码不该凭空造出一条没人管的孤儿进程。
///
/// 返回 `String` 而不是 `&'static str`：`chat3` 这种按需创建的显示名没法预先
/// 煮进常量池；`main` / `pet` / `side` 三个固定名仍可直接和 `SLOT_*` 比。
pub fn normalize_slot(raw: &str) -> String {
    let name = raw.trim().to_ascii_lowercase();
    match name.as_str() {
        SLOT_MAIN => SLOT_MAIN.to_string(),
        SLOT_PET => SLOT_PET.to_string(),
        SLOT_SIDE => SLOT_SIDE.to_string(),
        _ => match name.strip_prefix("chat") {
            Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => SLOT_MAIN.to_string(),
        },
    }
}

static SLOTS: OnceLock<Mutex<std::collections::HashMap<String, &'static AgentSlot>>> =
    OnceLock::new();

fn slots() -> &'static Mutex<std::collections::HashMap<String, &'static AgentSlot>> {
    SLOTS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 取槽位（首次访问时创建；`AgentSlot` 一经创建就不再移动）。
pub fn slot(raw: &str) -> &'static AgentSlot {
    let name = normalize_slot(raw);
    let mut guard = slots().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(name.as_str()) {
        return found;
    }
    let created: &'static AgentSlot = Box::leak(Box::new(AgentSlot::new(name.as_str())));
    guard.insert(name, created);
    created
}

/// 入队一条事件；满了先丢**最旧的增量流事件**（`stream_event`），而不是盲丢队首。
///
/// 队首可能是 `control_request`（审批卡）/ `system/init`（会话元信息）/ `assistant`
/// （完整消息）/ `result`（本轮结束、计费）—— 丢这些会让 UI 卡在「等审批」或
/// 「等结束」的状态里；而 `stream_event` 只是逐字增量，正文另有 `assistant` 兜底。
fn push_event(events: &mut VecDeque<String>, line: String, cap: usize) {
    if events.len() >= cap {
        match events.iter().position(|e| e.contains("\"stream_event\"")) {
            Some(index) => {
                events.remove(index);
            }
            None => {
                events.pop_front();
            }
        }
    }
    events.push_back(line);
}

/// 代次匹配才入队（返回是否入队）。`gen` 是读线程创建时捕获的代次：
/// start / stop 都会 +1，所以上一轮的读线程在这里立刻失效。
fn enqueue_if_current(guard: &mut AgentState, gen: u64, line: &str) -> bool {
    if guard.generation != gen {
        return false;
    }
    push_event(&mut guard.events, line.to_string(), MAX_QUEUED_EVENTS);
    true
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
fn is_daemon_exe(path: &Path) -> bool {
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
fn honor_ai_config_override(root: &Path) -> bool {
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
fn paths_match(a: &Path, b: &Path) -> bool {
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
fn config_candidates(root: &Path) -> Vec<PathBuf> {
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
fn write_config_path(root: &Path) -> PathBuf {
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

/// 把用户保存的路由配置归一到「空槽位 = 跟随当前模型」。
fn normalize_routing(mut config: ModelRoutingConfig) -> ModelRoutingConfig {
    fn clean_slot(slot: &Option<String>) -> Option<String> {
        slot.as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }
    config.tiers.fast = clean_slot(&config.tiers.fast);
    config.tiers.balanced = clean_slot(&config.tiers.balanced);
    config.tiers.deep = clean_slot(&config.tiers.deep);
    let mut chain = Vec::with_capacity(config.fallback_chain.len());
    for raw in config.fallback_chain.drain(..) {
        let id = raw.trim().to_string();
        if !id.is_empty() && !chain.iter().any(|entry| entry == &id) {
            chain.push(id);
        }
    }
    config.fallback_chain = chain;
    config.budget.max_cost_cny = config
        .budget
        .max_cost_cny
        .filter(|value| value.is_finite() && *value > 0.0);
    config.budget.max_tokens = config.budget.max_tokens.filter(|value| *value > 0);
    config
}

/// `config/ai/routing.json` 的读写落点（只读回退旧扁平路径）。
pub fn routing_config_path(root: &Path) -> PathBuf {
    crate::paths::config_read_path(root, "ai", ROUTING_FILE)
}

/// 读已保存的路由配置；文件缺失 / 坏 JSON / 形状不符都返回 `None`。
pub fn load_routing_config(root: &Path) -> Option<ModelRoutingConfig> {
    let text = crate::hot_config_cache::read_cached_string(&routing_config_path(root))?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    serde_json::from_value::<ModelRoutingConfig>(value)
        .ok()
        .map(normalize_routing)
}

fn saved_model_ids(root: &Path) -> Vec<String> {
    models_snapshot(root)
        .get("savedModels")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(|value| value.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn ensure_saved_model(known: &[String], slot: &str, id: &Option<String>) -> Result<(), String> {
    let Some(id) = id else {
        return Ok(());
    };
    if known.iter().any(|entry| entry == id) {
        Ok(())
    } else {
        Err(format!("{slot} 引用了未保存的模型：{id}"))
    }
}

/// 保存「分级路由与容灾」配置。
///
/// 校验只有一条：所有槽位 / 容灾链引用的模型都必须在 `savedModels` 里。
/// 空槽位、空链、空预算都合法（= 跟随当前模型 / 不启用该能力）。
pub fn save_routing_config(
    root: &Path,
    value: &serde_json::Value,
) -> Result<ModelRoutingConfig, String> {
    if !value.is_object() {
        return Err("路由配置必须是 JSON 对象".to_string());
    }
    let raw: ModelRoutingConfig =
        serde_json::from_value(value.clone()).map_err(|error| format!("路由配置格式不正确：{error}"))?;
    if let Some(cost) = raw.budget.max_cost_cny {
        if !cost.is_finite() || cost <= 0.0 {
            return Err("单会话金额上限必须大于 0".to_string());
        }
    }
    if raw.budget.max_tokens == Some(0) {
        return Err("单会话词元上限必须大于 0".to_string());
    }
    let config = normalize_routing(raw);
    let known = saved_model_ids(root);
    ensure_saved_model(&known, "轻快档", &config.tiers.fast)?;
    ensure_saved_model(&known, "均衡档", &config.tiers.balanced)?;
    ensure_saved_model(&known, "深度档", &config.tiers.deep)?;
    for id in &config.fallback_chain {
        if !known.iter().any(|entry| entry == id) {
            return Err(format!("容灾链引用了未保存的模型：{id}"));
        }
    }
    let path = crate::paths::config_write_path(root, "ai", ROUTING_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建路由配置目录失败（{}）: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&config)
        .map_err(|error| format!("序列化路由配置失败: {error}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|error| format!("写路由配置失败（{}）: {error}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|error| format!("替换路由配置失败（{}）: {error}", path.display()))?;
    crate::hot_config_cache::store_cached_string(&path, &text);
    Ok(config)
}

/// 把三档模型 + 有序容灾链桥接成 `provider_router::from_json_str` 能直接解析的
/// `{providers, router}` JSON。
///
/// 只引用 `savedModels` 里仍然存在的模型；删除模型后旧配置不会让 agent 起不来。
fn routing_payload(
    config: &AiConfig,
    routing: &ModelRoutingConfig,
) -> Option<serde_json::Value> {
    let mut models: BTreeMap<&str, &AiModelProfile> = BTreeMap::new();
    for model in &config.saved_models {
        models.entry(model.id.as_str()).or_insert(model);
    }
    let active_id = {
        let active = config.active_model().id.trim();
        if !active.is_empty() && models.contains_key(active) {
            active.to_string()
        } else {
            config
                .saved_models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_default()
        }
    };
    if active_id.is_empty() {
        return None;
    }

    let mut referenced: Vec<String> = Vec::new();
    for slot in [
        &routing.tiers.fast,
        &routing.tiers.balanced,
        &routing.tiers.deep,
    ]
    .into_iter()
    .flatten()
    {
        if models.contains_key(slot.as_str()) {
            referenced.push(slot.clone());
        }
    }
    for id in &routing.fallback_chain {
        if models.contains_key(id.as_str()) {
            referenced.push(id.clone());
        }
    }
    referenced.push(active_id.clone());
    referenced.sort();
    referenced.dedup();

    let tier_of = |id: &str| -> &'static str {
        if routing.tiers.fast.as_deref() == Some(id) {
            "fast"
        } else if routing.tiers.deep.as_deref() == Some(id) {
            "deep"
        } else {
            "balanced"
        }
    };
    let mut providers = Vec::with_capacity(referenced.len());
    for id in &referenced {
        let Some(model) = models.get(id.as_str()) else {
            continue;
        };
        let model_name = if model.model.trim().is_empty() {
            id.as_str()
        } else {
            model.model.trim()
        };
        providers.push(serde_json::json!({
            "id": id,
            "model": model_name,
            "tier": tier_of(id),
        }));
    }
    if providers.is_empty() {
        return None;
    }

    // 每一档都以该档选中的模型为主，空了就跟随当前模型；降级链按用户顺序取前两条。
    let primary_for = |slot: &Option<String>| -> String {
        slot.as_deref()
            .map(str::trim)
            .filter(|id| models.contains_key(*id))
            .map(str::to_string)
            .unwrap_or_else(|| active_id.clone())
    };
    let mut chains = serde_json::Map::new();
    for (tier, slot) in [
        ("fast", &routing.tiers.fast),
        ("balanced", &routing.tiers.balanced),
        ("deep", &routing.tiers.deep),
    ] {
        let primary = primary_for(slot);
        let fallbacks: Vec<&String> = routing
            .fallback_chain
            .iter()
            .filter(|id| id.as_str() != primary && models.contains_key(id.as_str()))
            .take(2)
            .collect();
        let mut chain = serde_json::Map::new();
        chain.insert("primary".to_string(), serde_json::json!(primary));
        if let Some(first) = fallbacks.first() {
            chain.insert("fallback_1".to_string(), serde_json::json!(first.as_str()));
        }
        if let Some(second) = fallbacks.get(1) {
            chain.insert("fallback_2".to_string(), serde_json::json!(second.as_str()));
        }
        chains.insert(tier.to_string(), serde_json::Value::Object(chain));
    }

    let mut router = serde_json::Map::new();
    router.insert("chains".to_string(), serde_json::Value::Object(chains));
    let mut budget = serde_json::Map::new();
    if let Some(cost) = routing.budget.max_cost_cny {
        budget.insert("max_cost_cny".to_string(), serde_json::json!(cost));
    }
    if let Some(tokens) = routing.budget.max_tokens {
        budget.insert("max_tokens".to_string(), serde_json::json!(tokens));
    }
    if !budget.is_empty() {
        budget.insert("warn_ratio".to_string(), serde_json::json!(0.8));
        router.insert("budget".to_string(), serde_json::Value::Object(budget));
    }

    Some(serde_json::json!({
        "providers": providers,
        "router": serde_json::Value::Object(router),
    }))
}

/// 启动 core-agent 时注入的路由 / 容灾 / 预算环境变量。
///
/// 无配置文件、全空配置或空模型列表都返回 `None`：此时不注入任何新变量，
/// 子进程行为与改造前完全一致（单端点、不切换、无预算闸）。
pub fn routing_env(root: &Path, config: &AiConfig) -> Option<Vec<(&'static str, String)>> {
    let routing = load_routing_config(root)?;
    if !routing.has_policy() {
        return None;
    }
    let payload = routing_payload(config, &routing)?;
    let text = serde_json::to_string(&payload).ok()?;
    let mut env = vec![
        (PROVIDER_ROUTING_ENV, text),
        (
            MODEL_ROUTING_FILE_ENV,
            routing_config_path(root).display().to_string(),
        ),
    ];
    if let Some(cost) = routing.budget.max_cost_cny {
        env.push((MAX_COST_ENV, cost.to_string()));
    }
    if let Some(tokens) = routing.budget.max_tokens {
        env.push((MAX_TOKENS_ENV, tokens.to_string()));
    }
    Some(env)
}

/// 归一后的模型快照：界面直接消费，`savedModels` 缺失时由顶层字段合成。
///
/// 这份形状同时被 `GET /api/ai/models`（顶层 `models`）和
/// `GET /api/ai/settings`（`models`）使用，保证 Chat 输入框与设置面板看到的是
/// 同一份列表。密钥原样返回（本机 loopback + Bearer 鉴权），编辑弹窗才能预填。
pub fn models_snapshot(root: &Path) -> serde_json::Value {
    let raw = config_value(root);
    let mut models: Vec<serde_json::Value> = Vec::new();
    if let Some(items) = raw.get("savedModels").and_then(|value| value.as_array()) {
        for (index, item) in items.iter().enumerate() {
            if !item.is_object() {
                continue;
            }
            let id = text_field(item, "id");
            let id = if id.is_empty() {
                format!("model-{}", index + 1)
            } else {
                id
            };
            if models
                .iter()
                .any(|model| model.get("id").and_then(|value| value.as_str()) == Some(id.as_str()))
            {
                continue;
            }
            models.push(serde_json::json!({
                "id": id,
                "name": text_field(item, "name"),
                "provider": text_field(item, "provider"),
                "url": text_field(item, "url"),
                "key": text_field(item, "key"),
                "model": text_field(item, "model"),
                "thinkingEffort": effort_field(item),
                "vision": item.get("vision").and_then(|value| value.as_bool()).unwrap_or(false),
            }));
        }
    }
    if models.is_empty() {
        let model = text_field(&raw, "model");
        if !model.is_empty() {
            models.push(serde_json::json!({
                "id": "default",
                "name": model,
                "provider": text_field(&raw, "provider"),
                "url": text_field(&raw, "url"),
                "key": text_field(&raw, "key"),
                "model": model,
                "thinkingEffort": effort_field(&raw),
                "vision": false,
            }));
        }
    }
    let requested = text_field(&raw, "activeModelId");
    let active = if !requested.is_empty()
        && models
            .iter()
            .any(|model| model.get("id").and_then(|value| value.as_str()) == Some(requested.as_str()))
    {
        requested
    } else {
        models
            .first()
            .and_then(|model| model.get("id"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let vision_id = text_field(&raw, "visionModelId");
    serde_json::json!({
        "savedModels": models,
        "activeModelId": active,
        "thinkingEffort": effort_field(&raw),
        "provider": text_field(&raw, "provider"),
        "model": text_field(&raw, "model"),
        "url": text_field(&raw, "url"),
        // U2-A：视觉槽位。没配时是空串（前端看到的仍是可判空的形状）。
        "visionModelId": vision_id,
    })
}

fn clean_model_entry(value: &serde_json::Value, index: usize) -> Result<serde_json::Value, String> {
    if !value.is_object() {
        return Err(format!("第 {} 个模型不是对象", index + 1));
    }
    let id = text_field(value, "id");
    let id = if id.is_empty() {
        format!("model-{}", index + 1)
    } else {
        id
    };
    let model = text_field(value, "model");
    if model.is_empty() {
        return Err(format!("第 {} 个模型缺少模型 ID", index + 1));
    }
    let name = {
        let name = text_field(value, "name");
        if name.is_empty() {
            model.clone()
        } else {
            name
        }
    };
    Ok(serde_json::json!({
        "id": id,
        "name": name,
        "provider": text_field(value, "provider"),
        "url": text_field(value, "url"),
        "key": text_field(value, "key"),
        "model": model,
        "thinkingEffort": effort_field(value),
        "vision": value.get("vision").and_then(|item| item.as_bool()).unwrap_or(false),
    }))
}

/// 保存模型列表 / 切换当前模型：校验完整列表，再把生效字段投影回顶层。
///
/// 这是「保存后列表里没有」的根因修复点：旧实现只接受任意 JSON 合并，界面
/// 也没有把 `savedModels` 发上来；现在列表必须整体提交并经过校验，响应里
/// 直接带回归一后的快照。
pub fn apply_models_patch(root: &Path, patch: &serde_json::Value) -> Result<(), String> {
    let object = patch
        .as_object()
        .ok_or_else(|| "模型配置必须是 JSON 对象".to_string())?;
    let current = models_snapshot(root);
    let models: Vec<serde_json::Value> = if let Some(items) = object.get("savedModels") {
        let array = items
            .as_array()
            .ok_or_else(|| "savedModels 必须是数组".to_string())?;
        let mut cleaned: Vec<serde_json::Value> = Vec::new();
        for (index, item) in array.iter().enumerate() {
            let model = clean_model_entry(item, index)?;
            let id = model.get("id").and_then(|value| value.as_str()).unwrap_or_default();
            if cleaned
                .iter()
                .any(|entry| entry.get("id").and_then(|value| value.as_str()) == Some(id))
            {
                return Err(format!("模型 id 重复：{id}"));
            }
            cleaned.push(model);
        }
        cleaned
    } else {
        current
            .get("savedModels")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default()
    };
    if models.is_empty() {
        return Err("至少保留一个模型".to_string());
    }
    let requested = object
        .get("activeModelId")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let current_active = current
        .get("activeModelId")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let has_model = |id: &str| {
        models
            .iter()
            .any(|model| model.get("id").and_then(|value| value.as_str()) == Some(id))
    };
    let active_id = if let Some(id) = requested {
        if !has_model(&id) {
            return Err(format!("activeModelId 不在模型列表里：{id}"));
        }
        id
    } else if !current_active.is_empty() && has_model(&current_active) {
        current_active
    } else {
        models
            .first()
            .and_then(|model| model.get("id"))
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .unwrap_or_default()
    };
    let Some(active) = models
        .iter()
        .find(|model| model.get("id").and_then(|value| value.as_str()) == Some(active_id.as_str()))
        .cloned()
    else {
        return Err(format!("activeModelId 不在模型列表里：{active_id}"));
    };

    let mut update = serde_json::Map::new();
    for (key, value) in object {
        if key == "savedModels" || key == "activeModelId" {
            continue;
        }
        update.insert(key.clone(), value.clone());
    }
    update.insert("savedModels".to_string(), serde_json::json!(models));
    update.insert("activeModelId".to_string(), serde_json::json!(active_id));
    // 顶层字段仍是老宿主 / agent.exe 的读取口径：始终投影当前生效模型。
    for key in ["provider", "url", "key", "model"] {
        let value = text_field(&active, key);
        update.insert(key.to_string(), serde_json::json!(value));
    }
    let effort = effort_field(&active);
    if !effort.is_empty() {
        update.insert("thinkingEffort".to_string(), serde_json::json!(effort));
    }
    // U2-A：`visionModelId` 三种写法 —— 字符串 ⇒ 保存；空串 / null ⇒ 清掉（= 不配
    // 视觉槽位）；不传 ⇒ 保留盘上旧值（只改模型列表时不会被抹掉）。
    let clear_vision = match object.get("visionModelId") {
        None => false,
        Some(raw) => {
            let wanted = raw
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            match wanted {
                Some(id) => {
                    update.insert("visionModelId".to_string(), serde_json::json!(id));
                    false
                }
                None => true,
            }
        }
    };
    if clear_vision {
        // 合并写不能删键：先把旧值从盘上抹掉，再叠本次修改。
        let mut base = config_value(root);
        if let Some(map) = base.as_object_mut() {
            map.remove("visionModelId");
        }
        save_config(root, &base)?;
    }
    save_config(root, &serde_json::Value::Object(update))
}

/// `api_url` → agent 端点（与 v1 `commands::agent_endpoint` 逐字一致）。
pub fn agent_endpoint(api_url: &str, explicit: &str) -> String {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    let base = api_url.trim().trim_end_matches('/');
    let root = match base.strip_suffix("/v1") {
        Some(rest) if rest.contains("://") => rest,
        _ => base,
    };
    if root.is_empty() {
        return String::new();
    }
    // OpenCode Go（`https://opencode.ai/zen/go`）：这套网关的 Anthropic 兼容接口就挂在
    // `/zen/go` 本身，**没有** `/anthropic` 后缀 —— 沿用通用规则会拼出
    // `.../zen/go/anthropic`（404）。它是「base 直接就是端点」的特例，
    // 所以在这里提前返回，其余供应商的口径逐字节不变。
    if is_opencode_go(root) {
        return "https://opencode.ai/zen/go".to_string();
    }
    format!("{root}/anthropic")
}

/// `…/zen/go` 结尾（大小写不敏感）且已带 scheme ⇒ 是 OpenCode Go 的 base。
fn is_opencode_go(root: &str) -> bool {
    let lower = root.to_ascii_lowercase();
    lower.contains("://") && lower.trim_end_matches('/').ends_with("/zen/go")
}

/// 常驻进程与 cron 单发共用的启动信息。
///
/// 为什么要有这一层：定时任务要拉**同一套** env（端点 / key / 模型 / 技能目录 / Modules /
/// cron 目录 / 人格 / 日志），如果各自复制一份，迟早会漂（仓储纪律：同类逻辑只留一处）。
pub struct LaunchSpec {
    pub exe: PathBuf,
    /// R1（2026-12-09）：true ⇒ 参数最前面必须加 `--agent`（同二进制多模式）。
    pub self_agent: bool,
    pub workdir: PathBuf,
    pub prefs: crate::chat_settings::ChatPrefs,
    pub config_path: PathBuf,
    pub model: String,
    pub env: Vec<(&'static str, String)>,
    /// 该 spec 属于哪个槽位（`main` / `pet` / `side` / `chat<N>`；CMD-046）。
    ///
    /// 从 `&'static str` 改成 `String`：`chat3` 这类多会话槽位名是按需生成的，
    /// 不可能预先煮进常量池。三个固定名的调用点仍然直接传 `SLOT_*`。
    pub slot: String,
    /// 该槽位的完整 CLI 参数（`start_slot` 直接照搬，测试据此断言只读闸）。
    pub args: Vec<String>,
    /// stdout 是否并行喂 VSCode SSE 桥（只有 `main` 槽为真）。
    pub broadcast_vscode: bool,
}

/// 只读侧对话（`side` 槽）**必须裁掉**的工具：写盘 / 执行 / 出网 / 子代理 / 计划外副作用。
///
/// `--permission-mode plan` 是同一道闸的第一层，但 plan 档仍可能让某些工具进请求体；
/// 名单是第二层，且它同时是「这份进程绝不可能改你的文件」的可测试证据。
pub const SIDE_DISALLOWED: &[&str] = &[
    "Write",
    "Edit",
    "NotebookEdit",
    "ApplyPatch",
    "Cmd",
    "PowerShell",
    "SandboxExec",
    "ComputerUse",
    "Screenshot",
    "WebBrowser",
    "RunScript",
    "Agent",
    "AskUserQuestion",
    "CronCreate",
    "CronDelete",
    "CronList",
    "TaskEnqueue",
    "TaskCancel",
    "TaskList",
    "EnterWorktree",
    "ExitWorktree",
    "SetWorkspace",
    "ImageAnnotate",
    "ImageGen",
    "SendUserFile",
    "PetControl",
];

/// 桌宠槽（`pet`）**必须裁掉**的工具：纯编码 / 终端 / 桌面操控 —— 桌宠人格对话用不上，
/// 留着只是多几条能改文件、能执行命令的攻击面。
///
/// 保留的桌宠核心能力（**不在**这份名单里，也刻意不含 `PowerShell`）：
/// `PetControl`、`StickerSearch`、`AskUserQuestion`、`SendUserFile`、`PetGrowth`、
/// `PetPersonaSuggest`、`Remember`、`MemorySearch`、`SessionSearch`、`WebSearch`。
pub const PET_DISALLOWED: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "ApplyPatch",
    "PowerShell",
    "Glob",
    "Grep",
    "TodoWrite",
    "RunScript",
    "DesktopUI",
    "ToolGateway",
];

/// 记忆注入 A/B 开关的宿主侧读取：只在环境里有非空值时透传给 agent。
///
/// 用独立函数而不是内联 `std::env::var`，是为了让「空值 = 不传」这条规则可单测
/// （空字符串传下去会让 agent 按非法值读成 `full`，行为虽然一样，但日志会误导）。
fn memory_mode_env_from(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn memory_mode_env() -> Option<String> {
    memory_mode_env_from(std::env::var("LUNAC_MEMORY_MODE").ok().as_deref())
}

/// 宿主侧工具档位变量（与 core-agent `harness::TOOL_PROFILE_ENV` 同名）。
pub const TOOL_PROFILE_ENV: &str = "LUNAC_TOOL_PROFILE";

/// 桌面 GUI / 插件协同意图的确定性标记（prompt 与 slot 都看，大小写不敏感）。
const DESKTOP_INTENT_MARKERS: &[&str] = &[
    "截图",
    "屏幕",
    "ocr",
    "桌宠",
    "pet",
    "调音",
    "打开应用",
    "点击",
    "浏览器",
    "computeruse",
];

/// 强推理 Frontier 模型标记（小写子串匹配，短标记要求左侧词边界）。
const FRONTIER_MODEL_MARKERS: &[&str] = &[
    "claude",
    "gpt-5",
    "o1",
    "o3",
    "o4",
    "deepseek-v4",
    "deepseek-r1",
    "gemini-2.5-pro",
    "gemini-3",
    "gemini-4",
];

/// 短标记（如 `o1`）只在**左侧是词边界**时算命中，避免把 `lunac-pro1` 误判成
/// `o1`。中英文 prompt 的标记走普通子串匹配。
fn contains_ascii_marker(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let boundary = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        if boundary {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

/// Wave 2 P-CLEAN-1：确定性宿主三档硬选路（**严禁模型自选**）。
///
/// 1. prompt / slot 命中桌面 GUI / 插件意图（截图、屏幕、OCR、桌宠、pet、调音、
///    打开应用、点击、浏览器、ComputerUse）⇒ `desktop_full`；
/// 2. 否则模型是强推理 Frontier（claude / gpt-5 / o1 / o3 / o4 / deepseek-v4 /
///    deepseek-r1 / gemini-2.5-pro / gemini-3 / gemini-4）⇒ `clean_core`；
/// 3. 其余（中低端 / flash-lite / 本地小模型）⇒ `guided_core`。
pub fn select_tool_profile(model_id: &str, prompt: &str, slot: &str) -> &'static str {
    let prompt_lower = prompt.to_ascii_lowercase();
    let slot_lower = slot.trim().to_ascii_lowercase();
    let desktop = DESKTOP_INTENT_MARKERS
        .iter()
        .any(|marker| prompt_lower.contains(marker))
        || slot_lower.contains("pet")
        || slot_lower.contains("desktop");
    if desktop {
        return "desktop_full";
    }
    let model_lower = model_id.trim().to_ascii_lowercase();
    if FRONTIER_MODEL_MARKERS
        .iter()
        .any(|marker| contains_ascii_marker(&model_lower, marker))
    {
        return "clean_core";
    }
    "guided_core"
}

/// 把路由结果写进子进程环境；`explicit` 非空（宿主显式覆盖）时原样尊重。
fn apply_tool_profile_env(
    env: &mut Vec<(&'static str, String)>,
    model_id: &str,
    prompt: &str,
    slot: &str,
    explicit: Option<&str>,
) {
    if let Some(value) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        set_env(env, TOOL_PROFILE_ENV, value);
        return;
    }
    set_env(
        env,
        TOOL_PROFILE_ENV,
        select_tool_profile(model_id, prompt, slot),
    );
}

/// 思考力度（CMD-078）：`off` / `low` / `medium` / `high`。
///
/// 优先用 `ai.json` 的 `thinkingEffort`（模型级，选中模型优先）；缺省时回到
/// 旧的全局思考开关 `chat.json:thinking`：关 ⇒ `off`，开 ⇒ `medium`（= 旧行为
/// 里 8192 的默认预算）。不认识的值也按旧开关走，绝不把「关」误读成「开」。
pub fn thinking_effort_value(config: &AiConfig, prefs: &crate::chat_settings::ChatPrefs) -> String {
    let configured = config.thinking_effort.trim().to_ascii_lowercase();
    if matches!(configured.as_str(), "off" | "low" | "medium" | "high") {
        return configured;
    }
    if prefs.thinking {
        "medium".to_string()
    } else {
        "off".to_string()
    }
}

/// 用户设置 → agent 环境变量（人格 / 模型 / 思考力度 / 审批方式）。
///
/// 单独抽成纯函数，是为了让「设置面板保存后到底有没有进 agent」有可断言的证据：
/// `base_spec` 把它逐条注入，单测不需要 `agent.exe` 也能钉住这四个键。
pub fn settings_env(
    root: &Path,
    config: &AiConfig,
    prefs: &crate::chat_settings::ChatPrefs,
) -> Vec<(&'static str, String)> {
    vec![
        ("LUNAC_AGENT_MODEL", config.model.clone()),
        ("LUNAC_THINKING_EFFORT", thinking_effort_value(config, prefs)),
        (
            "LUNAC_PERSONA_FILE",
            crate::chat_settings::persona_path(root).display().to_string(),
        ),
        ("LUNAC_RUN_MODE", prefs.run_mode.clone()),
    ]
}

/// `LUNAC_SANDBOX_STRICT` 的宿主透传（E8.5）：只认**非空**值。
///
/// 空串 / 未设置 ⇒ `None`（不注入）—— core-agent 默认走顺滑用户态 Job 限额；
/// `1` / `true` / `strict` ⇒ 原样透传，开启严格 AppContainer 内核沙箱。
fn sandbox_strict_env(raw: Option<&str>) -> Option<(&'static str, String)> {
    let value = raw?.trim();
    if value.is_empty() {
        None
    } else {
        Some(("LUNAC_SANDBOX_STRICT", value.to_string()))
    }
}

/// U2-A：视觉槽位环境变量（`LUNAC_VISION_*`）。
///
/// `visionModelId` 未配 / 指向的模型已删 / 缺凭据 ⇒ `None` —— 此时**一个变量也不注入**，
/// core-agent 的看图请求照旧走主模型（与改造前逐字节一致）。
fn vision_slot_env(config: &AiConfig) -> Option<Vec<(&'static str, String)>> {
    let slot = config.resolve_vision_model()?;
    // 槽位自己有 url 就用它，否则回落主模型的 agent 端点（同供应商时省一次填写）。
    let base_url = if slot.url.trim().is_empty() {
        agent_endpoint(&config.url, &config.agent_url)
    } else {
        agent_endpoint(&slot.url, "")
    };
    if base_url.trim().is_empty() {
        return None;
    }
    Some(vec![
        ("LUNAC_VISION_BASE_URL", base_url),
        ("LUNAC_VISION_MODEL", slot.model.trim().to_string()),
        ("LUNAC_VISION_TOKEN", slot.key.clone()),
        ("LUNAC_VISION_PROVIDER", slot.provider.to_lowercase()),
    ])
}

/// 桌宠**当前模型目录**（CMD-035）：从 `<exe 根>\ModuleData\pet\lunac.pet.v1.json` 读
/// `model`，取它的父目录。没有模型 / 文件缺失 / 坏 JSON ⇒ `None`（不设闸）。
///
/// 只读配置、不建目录、不写盘：agent 启动路径上不能因为桌宠没配过就多出副作用。
fn pet_model_deny_dir(root: &Path) -> Option<String> {
    let text = crate::hot_config_cache::read_cached_string(&crate::pet::config_path(root))?;
    let cfg: serde_json::Value = serde_json::from_str(&text).ok()?;
    let model = cfg.get("model")?.as_str()?.trim();
    if model.is_empty() {
        return None;
    }
    let dir = Path::new(model).parent()?;
    let dir = dir.to_string_lossy().trim().to_string();
    if dir.is_empty() {
        None
    } else {
        Some(dir)
    }
}

/// 技能隐藏登记簿（与 `core-agent/src/skills.rs` / `skills_admin.rs` 同口径）。
const HIDDEN_SKILLS_FILE: &str = ".hidden-skills.json";
/// 记录「哪些隐藏项是项目模式临时加的」——退出项目模式时只撤这一份，
/// 用户自己隐藏的技能绝不被顺手恢复。
const PROJECT_HIDDEN_MARKER: &str = ".hidden-skills.project.json";
/// 项目模式（已绑定真实工作区）下必须彻底隐藏的技能：默认工作区专有的
/// `sandbox-workspace` 会让模型在项目里再造 `workspace\` / `scratch\` 影子目录。
const PROJECT_HIDDEN_SKILLS: &[&str] = &["sandbox-workspace"];

fn read_json_string_list(path: &Path) -> Vec<String> {
    crate::hot_config_cache::read_cached_string(path)
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

fn write_json_string_list(path: &Path, items: &[String]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建技能目录失败（{}）: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(items)
        .map_err(|e| format!("序列化技能隐藏清单失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|e| format!("写技能隐藏清单失败（{}）: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("替换技能隐藏清单失败（{}）: {e}", path.display()))?;
    crate::hot_config_cache::store_cached_string(path, &text);
    Ok(())
}

/// 项目模式热点：把 `sandbox-workspace` 放进内置技能隐藏清单；退出项目模式时
/// 只撤回**本函数加的那一条**。幂等，失败只记日志（技能可见性不该阻断启动）。
pub(crate) fn sync_project_skill_visibility(
    root: &Path,
    project_mode: bool,
) -> Result<(), String> {
    let dir = crate::paths::ensure_dir(&crate::paths::ai_extensions_dir(root));
    let hidden_path = dir.join(HIDDEN_SKILLS_FILE);
    let marker_path = dir.join(PROJECT_HIDDEN_MARKER);
    let mut hidden = read_json_string_list(&hidden_path);
    let mut marker = read_json_string_list(&marker_path);
    let hidden_before = hidden.clone();
    let marker_before = marker.clone();

    if project_mode {
        for key in PROJECT_HIDDEN_SKILLS {
            if !hidden.iter().any(|item| item == key) {
                hidden.push((*key).to_string());
                if !marker.iter().any(|item| item == key) {
                    marker.push((*key).to_string());
                }
            }
        }
    } else {
        hidden.retain(|item| !marker.iter().any(|added| added == item));
        marker.clear();
    }

    if hidden != hidden_before {
        write_json_string_list(&hidden_path, &hidden)?;
    }
    if marker != marker_before {
        if marker.is_empty() {
            let _ = std::fs::remove_file(&marker_path);
        } else {
            write_json_string_list(&marker_path, &marker)?;
        }
    }
    Ok(())
}

/// 组装 agent 子进程的工作目录与环境变量（启动失败的原因原样返回）。
///
/// 这是**所有槽位共用**的底座：凭据、工作区、技能目录、日志目录… 各槽位在
/// [`launch_spec_for_slot`] 里再按需覆盖 / 摘除。参数（`args`）留空，由调用方填。
fn base_spec(root: &Path) -> Result<LaunchSpec, String> {
    let target = resolve_agent_spawn(root).ok_or_else(|| {
        "找不到 agent.exe（先运行 scripts\\build-core.ps1 构建）".to_string()
    })?;
    let exe = target.exe;
    let self_agent = target.self_mode;
    let (config, config_path) = load_config(root)?;
    config.validate()?;

    // 「更多设置」的持久化值（v1 的 localStorage 在 v2 落 `config/chat.json`）。
    let prefs = crate::chat_settings::load(root);
    // 工作目录：用户选过工作区就用它（并启用工作区锁），否则用
    // `<exe 根>/workspace/workspace`（与 `sandbox::workdir` 同一真相源）。
    let _ = crate::sandbox::prepare(root)?;
    let (workdir, workspace_locked) = crate::chat_settings::resolve_workspace(root, &prefs);
    // 默认工作区（Draft Workspace）专有的 `sandbox-workspace` 技能在项目模式必须彻底
    // 隐藏：否则模型会照它去项目里建 `workspace\` / `scratch\`。只隐藏**这一条**，
    // 用户自己隐藏的技能原样保留；退出项目模式时也只撤回本函数加的那一条。
    if let Err(why) = sync_project_skill_visibility(root, workspace_locked) {
        crate::log::warn(format!("项目模式技能可见性同步失败：{why}"));
    }

    let mut env: Vec<(&'static str, String)> = Vec::new();
    // 工作区锁（v1 硬边界）：**只有配置过工作区才注入**。agent 侧 `locked` 还要与
    // `--dangerously-skip-permissions`（「系统」档）取与 ⇒ 三档行为与 v1 逐条一致。
    if workspace_locked {
        env.push(("LUNAC_WORKSPACE_LOCKED", "1".into()));
    }
    // 凭据 / 端点（v1 `configure_agent_env` 的三个必填项）。
    env.push(("LUNAC_AGENT_BASE_URL", config.endpoint()));
    env.push(("LUNAC_AGENT_TOKEN", config.key.clone()));
    env.push((
        "LUNAC_MAX_CONTEXT_TOKENS",
        config.effective_context_window().to_string(),
    ));
    // 思考开关（v1 `set_thinking_mode`）：core-agent **只认 `off`**，其余值都算开。
    // 保留给老 core-agent 的兼容变量；新 core-agent 优先读更细的力度档。
    env.push((
        "LUNAC_THINKING",
        if prefs.thinking { "on" } else { "off" }.to_string(),
    ));
    // 模型 / 思考力度 / 人格 / 审批方式：统一由 `settings_env` 注入，保证面板上的
    // 每项设置都有同一条进入 agent 的路径。
    env.extend(settings_env(root, &config, &prefs));
    // U2-A：视觉槽位。没配 `visionModelId` 时不注入任何 `LUNAC_VISION_*` 变量。
    if let Some(vision) = vision_slot_env(&config) {
        env.extend(vision);
    }
    // E8.5：严格内核沙箱是**用户显式选择**。宿主进程里设了 `LUNAC_SANDBOX_STRICT=1`
    // 就原样透传；不设 = core-agent 默认顺滑用户态 Job 限额（无内核隔离，如实上报）。
    if let Some((key, value)) =
        sandbox_strict_env(std::env::var("LUNAC_SANDBOX_STRICT").ok().as_deref())
    {
        env.push((key, value));
    }
    // M10：分级路由 / 有序容灾链 / 会话硬预算。没有持久化配置时不注入任何变量，
    // 老行为（单端点、不切换、无预算闸）逐字节不变。
    if let Some(extra) = routing_env(root, &config) {
        env.extend(extra);
    }
    // 第二模型预审（§待办 3-28.14）：agent 启动时读一次；开关关 ⇒ 不产生任何请求。
    // 端点由 `LUNAC_SECOND_REVIEW_URL` / `LUNAC_LOCAL_MODEL_URL` 决定（agent 侧解析）。
    env.push((
        "LUNAC_SECOND_REVIEW",
        if prefs.second_review { "on" } else { "off" }.to_string(),
    ));
    // 用户人格 / 自定义提示词由 `settings_env` 注入路径（文件不存在 = 只用内置人格）。
    // agent 启动时读一次，所以面板保存后要重启 agent 才生效（v1 同语义）。
    // 技能级记忆（§待办 3-28.10 ①）：开关 + 落点目录。关着时 agent 不读也不写技能命名空间
    // （`Remember` 照旧写本轮作用域那一份），行为与改造前逐字节一致。
    env.push((
        "LUNAC_SKILL_MEMORY",
        if prefs.skill_memory { "on" } else { "off" }.to_string(),
    ));
    env.push((
        "LUNAC_MEMORY_DIR",
        crate::paths::ai_memory_dir(root).display().to_string(),
    ));
    // 记忆注入 A/B（2026-11-21）：宿主若从环境继承了 `LUNAC_MEMORY_MODE` 就原样透传。
    // 不设置时 agent 默认 `full`（行为与改造前一致）；A/B 时设 `index` 再重启应用即可。
    if let Some(mode) = memory_mode_env() {
        env.push(("LUNAC_MEMORY_MODE", mode));
    }
    // PTC / Code Mode（§待办 3-28.15）：关着时 `RunScript` 不进工具表。
    env.push((
        "LUNAC_PTC",
        if prefs.ptc_mode { "on" } else { "off" }.to_string(),
    ));
    if !config.provider.is_empty() {
        env.push(("LUNAC_AI_PROVIDER", config.provider.to_lowercase()));
    }
    if !config.search_provider.is_empty() {
        env.push((
            "LUNAC_SEARCH_PROVIDER",
            config.search_provider.to_lowercase(),
        ));
    }
    if !config.search_key.is_empty() {
        env.push(("LUNAC_SEARCH_KEY", config.search_key.clone()));
    }
    // 目录类变量（CMD-047A：**显式注入**，agent 侧不再靠父目录反推）。
    let tasks = crate::paths::ensure_dir(&crate::paths::ai_tasks_dir(root));
    let extensions = crate::paths::ensure_dir(&crate::paths::ai_extensions_dir(root));
    let plugins = crate::paths::ensure_dir(&crate::paths::plugins_dir(root));
    let worktrees = crate::paths::ensure_dir(&crate::paths::worktrees_dir(root));
    // 技能与自定义工具统一在 `extensions/local`；`LUNAC_SKILLS_DIR` 指向**完全相同的
    // 路径**（100% 向后兼容：只重编 agent.exe 的老宿主也能按同一份口径读到）。
    env.push((
        "LUNAC_AI_EXTENSIONS_DIR",
        extensions.display().to_string(),
    ));
    env.push(("LUNAC_SKILLS_DIR", extensions.display().to_string()));
    // 插件安装目录同理：`LUNAC_MODULES_DIR` 与 `LUNAC_PLUGINS_DIR` 是同一个路径。
    env.push(("LUNAC_PLUGINS_DIR", plugins.display().to_string()));
    env.push(("LUNAC_MODULES_DIR", plugins.display().to_string()));
    env.push(("LUNAC_ROOT_DIR", root.display().to_string()));
    env.push((
        "LUNAC_AI_CONFIG",
        crate::paths::ai_config_path(root).display().to_string(),
    ));
    // 2026-12-12（R4 布局改造）：只有未绑定项目的沙箱模式才注入 `LUNAC_SANDBOX_DIR`。
    // 项目模式（用户选了工作区）不再给模型一个“安装根里的默认盒子”，否则该路径被
    // R4 拒绝后模型会在项目里再造一份 `workspace\` / `temp\` 影子目录。
    if workspace_locked {
        env.push(("LUNAC_WORKSPACE_MODE", "project".into()));
        // 覆盖可能从父进程继承的值：空串 = core-agent 视为“未配置”。
        env.push(("LUNAC_SANDBOX_DIR", String::new()));
    } else {
        env.push(("LUNAC_WORKSPACE_MODE", "sandbox".into()));
        env.push((
            "LUNAC_SANDBOX_DIR",
            crate::paths::sandbox_workspace_dir(root).display().to_string(),
        ));
    }
    env.push(("LUNAC_WORKTREES_DIR", worktrees.display().to_string()));
    // R2：工具输出与出图不再从日志目录父目录反推，显式注入纯缓存落点。
    env.push((
        "LUNAC_TOOL_OUTPUTS_DIR",
        crate::paths::tool_outputs_dir(root).display().to_string(),
    ));
    env.push((
        "LUNAC_IMAGE_DIR",
        crate::paths::media_cache_dir(root)
            .join("agent-main")
            .join("images")
            .display()
            .to_string(),
    ));
    env.push((
        "LUNAC_CHECKPOINT_DIR",
        crate::paths::ai_checkpoint_dir(root).display().to_string(),
    ));
    env.push(("LUNAC_CRON_DIR", tasks.display().to_string()));
    env.push(("LUNAC_TASKS_DIR", tasks.display().to_string()));
    // 桌宠模型目录读禁（CMD-035 / 与 v1 `commands.rs` 同一口径）：把**当前**桌宠模型
    // 目录作为 agent 的读禁目录注入，让 Read / Glob / Grep 拒读该目录。**只拦读、写不管**，
    // 与工作区锁无关；空则不注入（= 不设闸）。注意：这是策略级路径闸，**不是沙箱**：shell
    // （Cmd / PowerShell）仍能读到、junction 也能绕过。**改后需重启 agent 才生效**。
    if let Some(dir) = pet_model_deny_dir(root) {
        env.push(("LUNAC_DENY_READ_DIRS", dir));
    }
    env.push((
        "LUNAC_LOG_DIR",
        crate::paths::logs_dir(root).display().to_string(),
    ));

    Ok(LaunchSpec {
        exe,
        self_agent,
        workdir,
        prefs,
        config_path,
        model: config.model,
        env,
        slot: SLOT_MAIN.to_string(),
        args: Vec::new(),
        broadcast_vscode: true,
    })
}

/// 环境变量里取（已有同名键则覆盖，不重复追加）——槽位覆盖共用这一个出口。
fn set_env(env: &mut Vec<(&'static str, String)>, key: &'static str, value: impl Into<String>) {
    let value = value.into();
    match env.iter_mut().find(|(name, _)| *name == key) {
        Some(slot) => slot.1 = value,
        None => env.push((key, value)),
    }
}

fn drop_env(env: &mut Vec<(&'static str, String)>, key: &str) {
    env.retain(|(name, _)| *name != key);
}

/// 必须**从继承环境里主动删掉**的变量（`cmd.env_remove`）。
///
/// 为什么 `drop_env` 不够：它只清 `spec.env` 这个待注入列表。宿主进程自己可能带着
/// `LUNAC_MCP_FILE`（用户在终端里设过、或上一次运行的父进程导出的），子进程会
/// **继承**它 —— 于是「桌宠 / 侧对话不连远端 MCP」这条隔离在真实机器上静默失效，
/// 单测还全绿（测试里 `env` 是手搓的，压根没有继承这回事）。
///
/// 纯函数：只按槽位名给清单，不碰 `Command` / 进程环境，所以单测不需要 agent.exe。
fn env_removals_for_slot(slot: &str) -> &'static [&'static str] {
    match slot {
        SLOT_PET | SLOT_SIDE => &["LUNAC_MCP_FILE"],
        _ => &[],
    }
}

/// 宿主 MCP 桥参数：`--mcp-server stdio:<本 exe>`（拿不到自身路径就不传 ——
/// 少桥只少这些工具，对话本身不受影响）。
fn mcp_server_args() -> Vec<String> {
    match std::env::current_exe() {
        Ok(host) => vec!["--mcp-server".to_string(), format!("stdio:{}", host.display())],
        Err(_) => Vec::new(),
    }
}

/// 某槽位的完整 CLI 参数。
///
/// `main`：完整能力（文件写入由双盒沙箱与审批卡约束，**不再**由遗留的
/// `profile` 档位在 spawn 时一刀切）。
/// `pet`：桌宠专用进程 —— 同样给完整能力（它要能读建模目录、写成长笔记），
/// 因为它已经和 `main` 分进程了，不会互相抢事件；但**再叠一份 `PET_DISALLOWED`**
/// 最小工具白名单，裁掉纯编码 / 终端 / 桌面操控工具（见 `PET_DISALLOWED`）。
/// `side`：**严格只读** —— `--permission-mode plan` + 一份写/执行/出网/子代理全裁的
/// `--disallowedTools`，且**没有** `--mcp-server`（桥工具会读记忆、写成长笔记）、
/// **没有** `--permission-prompt-tool`（无人给它回审批，卡住就是死等）。
fn args_for_slot(spec: &LaunchSpec) -> Vec<String> {
    args_for_policy_mode(
        spec.slot.as_str(),
        &spec.prefs.tool_blacklist,
        &spec.workdir.display().to_string(),
        &mcp_server_args(),
        &spec.prefs.run_mode,
    )
}

/// 纯参数组装（不碰文件系统 / `current_exe`）：槽位策略的全部判据都在这里，
/// 所以单测不需要 `agent.exe` 也能验「侧对话是不是真的只读」。
#[cfg(test)]
fn args_for_policy(
    slot: &str,
    blacklist: &[String],
    workdir: &str,
    mcp_args: &[String],
) -> Vec<String> {
    args_for_policy_mode(slot, blacklist, workdir, mcp_args, "allowlist")
}

/// 审批方式真正影响 agent 参数的那一层：
///   · `auto`（完全自动）⇒ 不再挂审批通道，并显式 skip-permissions；
///   · `manual` / `allowlist` ⇒ 保留 `--permission-prompt-tool stdio`，由前端决定
///     逐次询问还是白名单自动放行。
/// 侧对话永远只读，不受审批方式影响。
fn args_for_policy_mode(
    slot: &str,
    blacklist: &[String],
    workdir: &str,
    mcp_args: &[String],
    _run_mode: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--print".into(),
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--include-partial-messages".into(),
    ];
    if slot == SLOT_SIDE {
        args.push("--permission-mode".into());
        args.push("plan".into());
        // variadic ⇒ 必须放最后：后面的任何非 `--` 值都会被当成工具名吞掉。
        args.push("--disallowedTools".into());
        args.extend(SIDE_DISALLOWED.iter().map(|name| (*name).to_string()));
        // 侧对话连用户黑名单都不叠：名单越长越容易把只读工具误裁；它已经有全裁名单。
        return args;
    }
    // 2026-12-12（R4 改造）：auto 不再把 `--dangerously-skip-permissions` 传给 agent。
    // 前端仍按 auto 自动批准**普通** Ask，但 R4 的 `force_user_confirmation` 必须
    // 走真实审批通道，否则“界外 / 写技能 = Ask”会被 auto 档静默吞掉。
    args.push("--permission-prompt-tool".into());
    args.push("stdio".into());
    // CMD-078：删除遗留 `profile`（只读 / 项目 / 本机）覆盖文件边界的逻辑。
    // 文件边界统一由双盒沙箱 + 工作区锁 + 审批卡决定；这里只保留「允许改文件
    // 的审批模式」并显式把工作区加进可写目录，与原来的 `project` 档一致。
    args.push("--permission-mode".into());
    args.push("acceptEdits".into());
    args.push("--add-dir".into());
    args.push(workdir.to_string());
    // 桌宠槽的最小工具白名单：在用户黑名单之外**再叠**一份 `PET_DISALLOWED`
    // （去重合并，不重复传同名工具）。只有 `pet` 走这条分支 ——
    // `main` 的完整能力与 `side` 的全裁名单都不受影响。
    let mut disallowed: Vec<String> = if slot == SLOT_PET {
        PET_DISALLOWED
            .iter()
            .map(|name| (*name).to_string())
            .collect()
    } else {
        Vec::new()
    };
    for name in blacklist {
        if !disallowed.contains(name) {
            disallowed.push(name.clone());
        }
    }
    if !disallowed.is_empty() {
        args.push("--disallowedTools".into());
        args.extend(disallowed);
    }
    args.extend(mcp_args.iter().cloned());
    args.push(".".into());
    args
}

/// 按槽位组装完整的启动信息（环境 + 参数 + 桥广播开关）。
///
/// 隔离靠**显式注入**：`LUNAC_LOG_DIR` 指到 `logs/agent-<slot>`，worktree 指到
/// `workspace/worktrees/agent-<slot>`，检查点指到 `state/checkpoints/agent-<slot>`，
/// 工具输出与出图分别指到 `cache/tool-outputs|media/agent-<slot>` —— core-agent 不再
/// 「从日志目录父目录往上猜」。
pub fn launch_spec_for_slot(root: &Path, raw_slot: &str) -> Result<LaunchSpec, String> {
    let slot_name = normalize_slot(raw_slot);
    let mut spec = base_spec(root)?;
    apply_slot_env(&mut spec.env, root, slot_name.as_str());
    // Wave 2 P-CLEAN-1：宿主确定性选路。显式 `LUNAC_TOOL_PROFILE` 永远优先；
    // 否则按选中模型 + prompt 提示 + 槽位选 CleanCore / GuidedCore / DesktopFull。
    // 常驻进程在首条用户消息之前启动，prompt 在这里通常还不可用（传空串）；
    // 显式桌面槽位（pet）仍会命中 desktop_full，其余按模型强弱硬选。
    let model = spec.model.clone();
    // 槽位级覆盖（同会话切档）优先，其次才是宿主环境继承值。
    let explicit_profile = slot_tool_profile(slot_name.as_str())
        .or_else(|| memory_mode_env_from(std::env::var(TOOL_PROFILE_ENV).ok().as_deref()));
    apply_tool_profile_env(
        &mut spec.env,
        &model,
        "",
        slot_name.as_str(),
        explicit_profile.as_deref(),
    );
    spec.broadcast_vscode = slot_name.as_str() == SLOT_MAIN;
    spec.slot = slot_name;
    spec.args = args_for_slot(&spec);
    Ok(spec)
}

/// 槽位对**环境变量**的改写（纯函数：只动传进来的 `env`，不碰文件系统）。
///
/// 隔离靠显式注入：日志进 `logs/agent-<slot>`，worktree 进
/// `workspace/worktrees/agent-<slot>`（`LUNAC_WORKTREES_DIR`），工具输出进
/// `cache/tool-outputs/agent-<slot>`，出图进 `cache/media/agent-<slot>/images`。
fn apply_slot_env(env: &mut Vec<(&'static str, String)>, root: &Path, slot: &str) {
    match slot {        SLOT_MAIN => {
            // 外部 MCP 服务器（BUG FIX）：`config/mcp.json` 与 `config/ai.json` 同目录，
            // v2 之前没注入这个变量，于是「.mcp.json 里配好了却一个都连不上」。
            let mcp = crate::paths::config_write_path(root, "ai", "mcp.json");
            set_env(env, "LUNAC_MCP_FILE", mcp.display().to_string());
            // R2：日志进顶层 `logs/agent-main/`，临时产物进 `cache/`，
            // worktree 进 `workspace/worktrees/` —— 三桶各归其位。
            set_slot_scratch(env, root, "main");
        }
        SLOT_PET => {
            // 桌宠专用进程：日志 / 落盘 / 决策按槽位隔离，
            // 关掉预审、PTC、技能记忆（这三样只为「改代码」服务，桌宠用不上，
            // 开着只会多花 token）。MCP 桥保留 —— `PetControl` / `PetGrowth` /
            // `Remember` 都走宿主那条 stdio 桥。
            set_slot_scratch(env, root, "pet");
            set_env(env, "LUNAC_SECOND_REVIEW", "off");
            set_env(env, "LUNAC_PTC", "off");
            set_env(env, "LUNAC_SKILL_MEMORY", "off");
            // Batch 21：桌宠槽专属工具（`StickerSearch`）的注册判据。显式注入而不是让
            // core-agent 从日志目录名反推 —— 那条约定将来改个路径名就会静默失效。
            set_env(env, "LUNAC_PET_SLOT", "1");
            // 远端 MCP 一律不连：桌宠人格用不到，连上反而多一条凭据面。
            drop_env(env, "LUNAC_MCP_FILE");
        }
        // 多会话并行槽（`chat<N>`）：能力和 `main` 一样完整，但日志 / 落盘 / 账本 /
        // worktree 全部搬进自己的 `cache/agent-chat<N>/`。
        //
        // 为什么必须单独一条分支：下面是 `side` 的「严格只读」兜底，`chat<N>` 若漏进
        // `_`，新开的会话会变成一个写不了文件、连不上 MCP 的空壳 —— 而它本该和主会话
        // 完全等价，只是不与主会话共享任何状态。
        name if name.starts_with("chat") => {
            let mcp = crate::paths::config_write_path(root, "ai", "mcp.json");
            set_env(env, "LUNAC_MCP_FILE", mcp.display().to_string());
            set_slot_scratch(env, root, slot);
        }
        _ => {
            // 侧对话：严格只读。日志 / 落盘 / 账本 / worktree 全按槽位隔离，
            // 记忆与本地判定一律关掉 —— 它只做「回答这个问题」，不留下任何痕迹。
            set_slot_scratch(env, root, "side");
            set_env(env, "LUNAC_MEMORY", "off");
            set_env(env, "LUNAC_PTC", "off");
            set_env(env, "LUNAC_SECOND_REVIEW", "off");
            set_env(env, "LUNAC_SKILL_MEMORY", "off");
            set_env(env, "LUNAC_LOCAL_DECIDE", "off");
            drop_env(env, "LUNAC_MCP_FILE");
        }
    }
    // CMD-131B：Gen-7 遥测默认开。写进共享的 `logs/harness-trace.jsonl`，
    // 这样 `verify-v2` / 后续 4 天复盘都能读到真实的 `cache_hit_ratio` /
    // `repeat_read_hits` / `todo_scrub_*` / `water_hold_*`。宿主显式给过
    // `LUNAC_SESSION_TRACE` 时不覆盖（外部实验仍可指到自己的文件）。
    if env.iter().all(|(key, _)| *key != "LUNAC_SESSION_TRACE")
        && std::env::var_os("LUNAC_SESSION_TRACE").is_none()
    {
        set_env(
            env,
            "LUNAC_SESSION_TRACE",
            session_trace_path(root).display().to_string(),
        );
    }
}

/// 逐槽显式注入 R2 的产物落点：日志 / worktree / 检查点 / 工具输出 / 出图。
///
/// 不再让 core-agent 从 `LUNAC_LOG_DIR` 的父目录反推 —— 日志现在在顶层
/// `logs/agent-<slot>/`，反推会把工具输出错误地落到 `logs/` 里。
fn set_slot_scratch(env: &mut Vec<(&'static str, String)>, root: &Path, slot: &str) {
    set_env(
        env,
        "LUNAC_LOG_DIR",
        crate::paths::agent_slot_logs_dir(root, slot).display().to_string(),
    );
    set_env(
        env,
        "LUNAC_WORKTREES_DIR",
        crate::paths::agent_slot_worktrees_dir(root, slot)
            .display()
            .to_string(),
    );
    set_env(
        env,
        "LUNAC_CHECKPOINT_DIR",
        crate::paths::agent_slot_checkpoints_dir(root, slot)
            .display()
            .to_string(),
    );
    set_env(
        env,
        "LUNAC_TOOL_OUTPUTS_DIR",
        crate::paths::agent_slot_tool_outputs_dir(root, slot)
            .display()
            .to_string(),
    );
    set_env(
        env,
        "LUNAC_IMAGE_DIR",
        crate::paths::agent_slot_images_dir(root, slot)
            .display()
            .to_string(),
    );
}

/// Gen-7 遥测文件的唯一落点：`<root>/logs/harness-trace.jsonl`。
fn session_trace_path(root: &Path) -> PathBuf {
    crate::paths::logs_dir(root).join("harness-trace.jsonl")
}

/// `main` 槽的启动信息（老入口；`cron.rs` / `task_queue.rs` 用它拉同一套环境）。
pub fn launch_spec(root: &Path) -> Result<LaunchSpec, String> {
    launch_spec_for_slot(root, SLOT_MAIN)
}

/// 启动常驻 agent（`main` 槽；幂等：已在运行直接返回 Ok）。
pub fn start(root: &Path) -> Result<(), String> {
    start_slot(root, SLOT_MAIN)
}

/// 启动某个槽位的常驻 agent（幂等）。
pub fn start_slot(root: &Path, raw_slot: &str) -> Result<(), String> {
    start_slot_with_extra(root, raw_slot, &[])
}

/// 显式工具档位（`LUNAC_TOOL_PROFILE`）的槽位级覆盖。
///
/// 同一会话内切换 CleanCore / HeavyCore 时，前端把用户选择随请求体下传；
/// daemon 先记到这里，再带着原 session id 重启 slot，让子进程真正拿到新的
/// `LUNAC_TOOL_PROFILE`。此前它只能从宿主进程环境继承，切档之后要么不生效、
/// 要么在下一次 spawn 时退回旧值。
static TOOL_PROFILE_OVERRIDES: OnceLock<Mutex<std::collections::HashMap<String, String>>> =
    OnceLock::new();

fn tool_profile_overrides() -> &'static Mutex<std::collections::HashMap<String, String>> {
    TOOL_PROFILE_OVERRIDES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 该槽位当前生效的显式工具档位（`None` = 未指定，交给路由器决定）。
pub fn slot_tool_profile(raw_slot: &str) -> Option<String> {
    let slot = normalize_slot(raw_slot);
    tool_profile_overrides()
        .lock()
        .ok()?
        .get(slot.as_str())
        .cloned()
}

/// 记住一个槽位的显式工具档位；空值只是清掉覆盖，不算切换。
pub fn remember_slot_tool_profile(raw_slot: &str, profile: &str) {
    let slot = normalize_slot(raw_slot);
    let value = profile.trim();
    let Ok(mut guard) = tool_profile_overrides().lock() else {
        return;
    };
    if value.is_empty() {
        guard.remove(slot.as_str());
    } else {
        guard.insert(slot, value.to_string());
    }
}

/// 槽位级**启动覆盖**（Batch 2C：侧对话模型 / provider / 工作目录）。
///
/// 前端 `POST /api/agent/side/start` 会带 `cwd` / `model` / `provider`；
/// 这些是「这一次 spawn 该用哪个模型、在哪个目录跑」的显式选择，只对该槽位
/// 生效，不改 `config/ai.json`（用户全局设置是另一码事）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotLaunchOverride {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub cwd: Option<String>,
}

impl SlotLaunchOverride {
    /// 三个字段全空 ⇒ 等于「没有覆盖」，记住它时就该把旧覆盖删掉。
    pub fn is_empty(&self) -> bool {
        clean_override_field(self.model.clone()).is_none()
            && clean_override_field(self.provider.clone()).is_none()
            && clean_override_field(self.cwd.clone()).is_none()
    }
}

/// 裁掉首尾空白；空串视为 `None`。
fn clean_override_field(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

static SLOT_LAUNCH_OVERRIDES: OnceLock<Mutex<std::collections::HashMap<String, SlotLaunchOverride>>> =
    OnceLock::new();

fn slot_launch_overrides() -> &'static Mutex<std::collections::HashMap<String, SlotLaunchOverride>> {
    SLOT_LAUNCH_OVERRIDES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 该槽位当前的启动覆盖（`None` = 没有，按 `config/ai.json` 走）。
pub fn slot_launch_override(raw_slot: &str) -> Option<SlotLaunchOverride> {
    let slot = normalize_slot(raw_slot);
    slot_launch_overrides()
        .lock()
        .ok()?
        .get(slot.as_str())
        .cloned()
}

/// 记住一个槽位的启动覆盖；三个字段全空时删除覆盖（回到全局配置）。
pub fn remember_slot_launch_override(raw_slot: &str, override_cfg: SlotLaunchOverride) {
    let slot = normalize_slot(raw_slot);
    let cleaned = SlotLaunchOverride {
        model: clean_override_field(override_cfg.model),
        provider: clean_override_field(override_cfg.provider),
        cwd: clean_override_field(override_cfg.cwd),
    };
    let Ok(mut guard) = slot_launch_overrides().lock() else {
        return;
    };
    if cleaned.is_empty() {
        guard.remove(slot.as_str());
    } else {
        guard.insert(slot, cleaned);
    }
}

/// 覆盖里的 `model` / `id` / `name` 是否命中这条已保存模型。
fn profile_matches(profile: &AiModelProfile, wanted: &str) -> bool {
    profile.id == wanted || profile.model == wanted || profile.name == wanted
}

/// 在 `saved_models` 里找覆盖指名的模型；同时给了 `provider` 时优先同 provider 那条。
fn match_launch_override_profile<'a>(
    config: &'a AiConfig,
    wanted: &str,
    provider: Option<&str>,
) -> Option<&'a AiModelProfile> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    if let Some(provider) = provider {
        if let Some(hit) = config
            .saved_models
            .iter()
            .find(|profile| profile_matches(profile, wanted) && profile.provider.eq_ignore_ascii_case(provider))
        {
            return Some(hit);
        }
    }
    config
        .saved_models
        .iter()
        .find(|profile| profile_matches(profile, wanted))
}

/// 把「这次 spawn 用哪个模型」的覆盖写进 `env`（纯函数，方便单测钉住键值）。
///
/// 命中 `saved_models` 时，凭据 / 端点 / 模型整组换成该条 profile —— 只改
/// `LUNAC_AGENT_MODEL` 会让新模型去请求旧供应商的端点，必然 401/404。
fn apply_launch_override_env(
    env: &mut Vec<(&'static str, String)>,
    config: &AiConfig,
    override_cfg: &SlotLaunchOverride,
) {
    let wanted = override_cfg
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let provider = override_cfg
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(wanted) = wanted else {
        // 只换了 provider：core-agent 用它判定协议（`LUNAC_AGENT_PROVIDER`）。
        if let Some(provider) = provider {
            set_env(env, "LUNAC_AGENT_PROVIDER", provider);
        }
        return;
    };
    let Some(profile) = match_launch_override_profile(config, wanted, provider) else {
        // 没有任何 profile 命中：至少把模型名换掉，端点沿用全局配置。
        set_env(env, "LUNAC_AGENT_MODEL", wanted);
        if let Some(provider) = provider {
            set_env(env, "LUNAC_AGENT_PROVIDER", provider);
        }
        return;
    };
    // profile 自带 url ⇒ 以它为准（全局 `agent_url` 只服务于全局那条配置，
    // 不能把显式选中的另一家供应商端点拉回旧地址）。
    let endpoint = if profile.url.trim().is_empty() {
        config.endpoint()
    } else {
        agent_endpoint(profile.url.as_str(), "")
    };
    if !endpoint.trim().is_empty() {
        set_env(env, "LUNAC_AGENT_BASE_URL", endpoint);
    }
    let token = if profile.key.trim().is_empty() {
        config.key.clone()
    } else {
        profile.key.clone()
    };
    if !token.trim().is_empty() {
        set_env(env, "LUNAC_AGENT_TOKEN", token);
    }
    let model = if profile.model.trim().is_empty() {
        wanted.to_string()
    } else {
        profile.model.clone()
    };
    set_env(env, "LUNAC_AGENT_MODEL", model);
    let effective_provider = if !profile.provider.trim().is_empty() {
        profile.provider.clone()
    } else {
        provider.unwrap_or("").to_string()
    };
    if !effective_provider.trim().is_empty() {
        set_env(env, "LUNAC_AGENT_PROVIDER", effective_provider);
    }
    if let Some(window) = profile.context_window.filter(|window| *window > 0) {
        set_env(env, "LUNAC_MAX_CONTEXT_TOKENS", window.to_string());
    }
    if !profile.thinking_effort.trim().is_empty() {
        set_env(env, "LUNAC_THINKING_EFFORT", profile.thinking_effort.clone());
    }
}

/// 覆盖里的工作目录：必须是**已存在的目录**才算数（写错路径不静默换目录）。
fn launch_override_cwd(override_cfg: &SlotLaunchOverride) -> Option<PathBuf> {
    let raw = override_cfg.cwd.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let dir = PathBuf::from(raw);
    dir.is_dir().then_some(dir)
}

/// 把槽位级启动覆盖实际落到 `spec` 上（模型/凭据走 env，工作目录走 `workdir`）。
///
/// 读不到 `config/ai.json` 时不静默失败：仍然覆盖 `LUNAC_AGENT_MODEL`，
/// 否则用户切了模型却跑回旧模型，比报错更难查。
fn apply_launch_override(root: &Path, spec: &mut LaunchSpec, override_cfg: &SlotLaunchOverride) {
    match load_config(root) {
        Ok((config, _)) => apply_launch_override_env(&mut spec.env, &config, override_cfg),
        Err(_) => {
            // 配置读不到：能定的只有模型名与 provider，端点/凭据沿用全局不可知。
            if let Some(model) = override_cfg
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                set_env(&mut spec.env, "LUNAC_AGENT_MODEL", model);
            }
            if let Some(provider) = override_cfg
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                set_env(&mut spec.env, "LUNAC_AGENT_PROVIDER", provider);
            }
        }
    }
    if let Some(cwd) = launch_override_cwd(override_cfg) {
        spec.workdir = cwd;
        // CLI 的最后位置参数是 workdir（`.`）；换目录时让它指向新目录。
        if let Some(last) = spec.args.last_mut() {
            if last == "." {
                *last = spec.workdir.display().to_string();
            }
        }
    }
}

/// Start a slot with extra CLI args (M7: `--resume-run <run_id>`).
pub fn start_slot_with_extra(root: &Path, raw_slot: &str, extra: &[String]) -> Result<(), String> {
    let slot = slot(raw_slot);
    // 整段串行化（P1-17）：判活、spawn、落状态之间不能让第二个调用挤进来。
    let _start_guard = slot
        .start_lock()
        .lock()
        .map_err(|_| "agent 启动锁损坏".to_string())?;
    clean_dead_slot(slot);
    if slot_running(slot) {
        return Ok(());
    }
    let mut spec = launch_spec_for_slot(root, slot.name.as_str())?;
    // 槽位级显式档位覆盖优先于宿主环境：同会话切档后旧环境值不得把它拉回来。
    if let Some(profile) = slot_tool_profile(slot.name.as_str()) {
        set_env(&mut spec.env, TOOL_PROFILE_ENV, profile);
    }
    // Batch 2C：槽位级启动覆盖（model / provider / cwd）优先于 config/ai.json。
    if let Some(override_cfg) = slot_launch_override(slot.name.as_str()) {
        apply_launch_override(root, &mut spec, &override_cfg);
    }
    let mut args = spec.args.clone();
    // 额外参数必须落在结尾的 `.` 位置参数之前，否则会被当成 workdir。
    if args.last().is_some_and(|last| last == ".") {
        args.pop();
        args.extend(extra.iter().cloned());
        args.push(".".to_string());
    } else {
        args.extend(extra.iter().cloned());
    }

    let mut cmd = Command::new(&spec.exe);
    // R1（2026-12-09）：`lunac-daemon.exe` 自身兼作 agent 入口 —— 加 `--agent` 进入
    // agent 模式。仍然是**独立子进程**（stdin/stdout 管道 + Job Object 不变）。
    if spec.self_agent {
        cmd.arg("--agent");
    }
    cmd.args(&args)
        .current_dir(&spec.workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：不弹控制台窗口。
        cmd.creation_flags(0x0800_0000);
    }
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    // 继承环境里必须删掉的变量（见 `env_removals_for_slot`）：`spec.env` 只描述
    // 「注入什么」，描述不了「不许带进什么」。
    for key in env_removals_for_slot(slot.name.as_str()) {
        cmd.env_remove(key);
    }
    // 同会话切档重启时把原会话 id 留在环境里，子进程据此在同一会话内继续。
    for (key, value) in slot_tool_restart_env(slot.name.as_str()) {
        cmd.env(key, value);
    }

    eprintln!(
        "[lunac-agent] spawn {} (config={}, model={}, cwd={})",
        spec.exe.display(),
        spec.config_path.display(),
        spec.model,
        spec.workdir.display()
    );
    crate::log::info(format!(
        "agent spawn {} (config={}, model={}, cwd={})",
        spec.exe.display(),
        spec.config_path.display(),
        spec.model,
        spec.workdir.display()
    ));

    let mut child = cmd.spawn().map_err(|e| {
        // release 没有控制台 ⇒ 这条必须落盘，否则「点了没反应」永远查不到原因。
        crate::log::error(format!("agent.exe 启动失败（{}）：{e}", spec.slot));
        format!("启动 agent.exe 失败: {e}")
    })?;
    let process_job = crate::child_job::scoped(&child);
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "agent.exe 没有可写的 stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "agent.exe 没有可读的 stdout".to_string())?;
    let stderr = child.stderr.take();

    // stdout：逐行入队（只收 JSON 行；错误 / 调试输出走 stderr）。
    //
    // 顺序是**先落状态（拿锁 + 换代次 + 清队列）再起读线程**：反过来的话，agent.exe
    // 开局就吐的事件会赶在 `events.clear()` 之前进队、随后被清掉；而上一轮刚停掉的
    // 读线程也可能在这时把最后一行塞进新会话。
    let mut guard = slot
        .state()
        .lock()
        .map_err(|_| "agent 状态锁损坏".to_string())?;
    guard.generation = guard.generation.wrapping_add(1);
    let gen = guard.generation;
    // 上一轮残留的事件不能带进新会话。
    guard.events.clear();
    guard.child = Some(child);
    guard.job = process_job;
    drop(guard);
    // stdin 走自己的锁：状态锁已经放了，写管道时不会再挡住轮询。
    slot.set_input(Some(stdin));

    let broadcast = spec.broadcast_vscode;
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let current = match slot.state().lock() {
                Ok(mut guard) => enqueue_if_current(&mut guard, gen, trimmed),
                Err(_) => false,
            };
            if !current {
                // 代次变了（已经 stop 或换了新会话）：别再往队列里写。
                break;
            }
            // VSCode 扩展的 SSE 桥（v1 `cli_bridge::broadcast_output` 的等价物）：
            // 与 Dart 的 `lunac_agent_poll` 队列**并行**，两边互不抢占。
            // 只有 `main` 槽广播 —— 桌宠 / 侧对话的事件不该出现在编辑器里。
            if broadcast {
                crate::vscode_bridge::broadcast(trimmed);
            }
        }
    });
    // stderr：只进宿主日志，不进协议。
    if let Some(stderr) = stderr {
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                eprintln!("[lunac-agent] {line}");
                crate::log::warn(format!("[agent] {line}"));
            }
        });
    }

    Ok(())
}

/// 往 agent 的 stdin 写一条 JSON（`main` 槽；自动补换行并 flush）。
pub fn send(line: &str) -> Result<(), String> {
    send_slot(SLOT_MAIN, line)
}

/// 往某个槽位的 stdin 写一条 JSON（自动补换行并 flush）。
///
/// **阻塞只发生在写管道上**（P1-17）：这里拿的是该槽 stdin 自己的锁，状态锁一次都没碰。
/// 管道写满时本次调用会等，但轮询（`poll_slot`）、读线程入队、`running_slot` 全都不受影响。
pub fn send_slot(raw_slot: &str, line: &str) -> Result<(), String> {
    let slot = slot(raw_slot);
    let mut guard = slot.input.lock().unwrap_or_else(|e| e.into_inner());
    let Some(stdin) = guard.as_mut() else {
        return Err("agent 未启动".to_string());
    };
    if let Err(e) = writeln!(stdin, "{}", line.trim_end()).and_then(|_| stdin.flush()) {
        // 管道断了：所有权就地释放（`ChildStdin` 的 Drop 会关句柄）。
        *guard = None;
        return Err(format!("写入 agent 失败: {e}"));
    }
    Ok(())
}

/// 取走 `main` 槽队首一条事件（没有则 None）。Dart 侧轮询用。
pub fn poll() -> Option<String> {
    poll_slot(SLOT_MAIN)
}

/// 取走某个槽位队首一条事件（没有则 None）。
pub fn poll_slot(raw_slot: &str) -> Option<String> {
    slot(raw_slot).state().lock().ok()?.events.pop_front()
}

/// 停掉 `main` 槽的 agent（退出应用 / 重启对话时调用）。
/// M7: stop the slot (if live) and start it with `--resume-run <run_id>`.
pub fn start_slot_resume(root: &Path, raw_slot: &str, run_id: &str) -> Result<(), String> {
    stop_slot(raw_slot);
    std::thread::sleep(std::time::Duration::from_millis(250));
    start_slot_with_extra(
        root,
        raw_slot,
        &["--resume-run".to_string(), run_id.to_string()],
    )
}

/// 同会话切档（CleanCore ↔ HeavyCore）：带上原 session id 重启该 slot。
///
/// 常驻子进程只在 spawn 时读一次 `LUNAC_TOOL_PROFILE`，不重启就换不掉已经加载
/// 好的工具集。会话 id 以 `LUNAC_RESUME_SESSION` 传下去；只有当它是 provider
/// 自己的会话 id（UUID 形状）时才追加 `--resume`，否则 CLI 会因为「不认识这个
/// 会话」直接退出，把整轮对话弄没。
pub fn restart_slot_with_profile(
    root: &Path,
    raw_slot: &str,
    profile: &str,
    session_id: &str,
) -> Result<(), String> {
    remember_slot_tool_profile(raw_slot, profile);
    stop_slot(raw_slot);
    // 与 `start_slot_resume` 同样的收紧间隔：给被杀的旧进程一点时间释放会话文件，
    // 否则新进程一启动就去抢同一份锁。
    std::thread::sleep(std::time::Duration::from_millis(250));
    let session = session_id.trim();
    let extra = if is_resumable_session_id(session) {
        vec!["--resume".to_string(), session.to_string()]
    } else {
        Vec::new()
    };
    remember_tool_restart_env(raw_slot, session);
    start_slot_with_extra(root, raw_slot, &extra)
}

/// 同一 slot 切到**另一个会话**时强制重启它的子进程（7.1-A）。
///
/// 为什么必须重启：`agent.exe` 的 `history` 活在进程内存里。渲染层复用同一个槽位
/// （例如 `chat0`）新开一条会话时，旧进程里还留着上一个会话的完整对话；下一条无主语
/// 指令（「再试一次 / 继续」）会直接指向上一个会话的旧任务。重启子进程是清空内存
/// history 的唯一可靠手段。
///
/// 新会话故意**不**带 `--resume` / `LUNAC_RESUME_SESSION`：那是带进旧会话上下文的
/// 入口，与「新会话干净开始」正好相反。
pub fn restart_slot_for_new_session(
    root: &Path,
    raw_slot: &str,
    session_id: &str,
) -> Result<(), String> {
    stop_slot(raw_slot);
    // 与 `restart_slot_with_profile` 同样的收紧间隔：给被杀的旧进程时间释放会话文件。
    std::thread::sleep(std::time::Duration::from_millis(250));
    // 清掉旧会话残留在环境里的恢复标记。
    remember_tool_restart_env(raw_slot, "");
    let _ = session_id;
    start_slot_with_extra(root, raw_slot, &[])
}

/// 该 id 是否是 provider 自己签发的会话 id（UUID 形状）。
fn is_resumable_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

/// 记住某个槽位下次 spawn 需要带下去的环境（`LUNAC_RESUME_SESSION`）。
fn remember_tool_restart_env(raw_slot: &str, session_id: &str) {
    let slot = normalize_slot(raw_slot);
    let Ok(mut guard) = tool_restart_env().lock() else {
        return;
    };
    if session_id.is_empty() {
        guard.remove(slot.as_str());
        return;
    }
    guard.insert(
        slot,
        vec![("LUNAC_RESUME_SESSION", session_id.to_string())],
    );
}

fn slot_tool_restart_env(raw_slot: &str) -> Vec<(&'static str, String)> {
    let slot = normalize_slot(raw_slot);
    tool_restart_env()
        .lock()
        .ok()
        .and_then(|guard| guard.get(slot.as_str()).cloned())
        .unwrap_or_default()
}

static TOOL_RESTART_ENV: OnceLock<Mutex<std::collections::HashMap<String, Vec<(&'static str, String)>>>> =
    OnceLock::new();

fn tool_restart_env() -> &'static Mutex<std::collections::HashMap<String, Vec<(&'static str, String)>>>
{
    TOOL_RESTART_ENV.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub fn stop() {
    stop_slot(SLOT_MAIN);
}

/// 停掉某个槽位的 agent。
///
/// **不在锁里 `wait()`**（P1-17）：`child.wait()` 要等子进程真的退出（它是被
/// kill 的，但回收仍要走内核），期间拿着状态锁会让整个应用的轮询一起卡住。
/// 现在锁里只做「换代次 + 把 child 与 job 取出来」，`wait()` 在锁外。
pub fn stop_slot(raw_slot: &str) {
    let slot = slot(raw_slot);
    let (mut child, had_scoped_job) = {
        let Ok(mut guard) = slot.state().lock() else {
            return;
        };
        // 先换代次：正在退出的 stdout 读线程一旦发现代次不符就自行停手，不会把尾巴
        // 事件写进下一次会话。
        guard.generation = guard.generation.wrapping_add(1);
        guard.events.clear();
        // Drop the kill-on-close job before waiting for the agent. This terminates
        // helpers too and prevents them from keeping the agent's output pipes open.
        let had_scoped_job = guard.job.take().is_some();
        (guard.child.take(), had_scoped_job)
    };
    // stdin 可能正被 `send` 握着；那把锁会先等这次写结束（最多一次管道写的时长）。
    slot.set_input(None);
    if let Some(mut child) = child.take() {
        crate::log::info(format!("agent stop slot={} pid={}", slot.name, child.id()));
        if !had_scoped_job {
            // Scoped job creation/assignment can fail in nested-job environments.
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

/// 停掉**所有**槽位（应用退出时调用）：`main` / `pet` / `side` 一个都不留。
///
/// 为什么要这个出口：三个槽各有一个子进程，任何一个漏掉都会在退出后留下
/// 孤儿 agent.exe（还握着 config 目录）。Dart 侧 `stopAllAgents()` 调它。
///
/// 多会话槽（`chat<N>`，2026-12-05）是**按需创建**的，不在那三个常量里 ——
/// 只遍历固定名就会把每个跑过的并行会话各留一个孤儿进程，所以这里以登记表为准。
pub fn stop_all_slots() {
    // 先把名字抄出来再停：`stop_slot` 内部会取同一把锁，持锁遍历会自锁。
    for name in slot_names() {
        stop_slot(name.as_str());
    }
    // 兜底：三个固定槽位即使还没登记也停一次（幂等，没进程就是空操作）。
    for name in [SLOT_MAIN, SLOT_PET, SLOT_SIDE] {
        stop_slot(name);
    }
}

/// 当前已登记的槽位名（`main` / `pet` / `side` / 按需创建的 `chat<N>`）。
///
/// 2.7-A：`interrupt-active` 靠它遍历「所有活着的 slot」；漏掉按需创建的
/// `chat<N>` 就会把并行会话的孤儿进程留在后台。
pub fn slot_names() -> Vec<String> {
    let guard = slots().lock().unwrap_or_else(|e| e.into_inner());
    guard.keys().cloned().collect()
}

/// agent 是否在跑（`main` 槽）。
pub fn running() -> bool {
    slot_running(slot(SLOT_MAIN))
}

/// 某个槽位是否在跑（已退出 / 未启动都算 false；顺手回收僵尸进程）。
pub fn running_slot(raw_slot: &str) -> bool {
    slot_running(slot(raw_slot))
}

fn slot_running(slot: &AgentSlot) -> bool {
    let Ok(mut guard) = slot.state().lock() else {
        return false;
    };
    match guard.child.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(None) => true,
            other => {
                log_agent_gone(slot, &other);
                guard.child = None;
                // The agent may have exited while a helper still holds one of
                // its inherited pipe handles; closing the scoped job kills that
                // process tree as well.
                guard.job = None;
                drop(guard);
                slot.set_input(None);
                false
            }
        },
        None => false,
    }
}

/// Record **why** the backend disappeared.
///
/// Before this, a crashed `agent.exe` was indistinguishable from a clean stop:
/// every path just cleared `child` and the only thing the user saw was the
/// busy-watchdog closing the spinner ("agent 已无动静"). 2026-12-05 the backend
/// died of an access violation (0xC0000005) in the middle of a parallel
/// tool batch and nothing in the host log said so - the reason was only
/// recoverable from the Windows application event log.
fn log_agent_gone(slot: &AgentSlot, poll: &std::io::Result<Option<std::process::ExitStatus>>) {
    match poll {
        Ok(Some(status)) => {
            // `Display` prints "exit code: N" / "signal: N" on Unix and
            // "exit code: N" on Windows; the raw NTSTATUS of an access
            // violation shows up as a large negative-free number (0xC0000005).
            crate::log::warn(format!(
                "agent 已退出 slot={} status={} (code={:?})",
                slot.name,
                status,
                status.code()
            ));
        }
        Ok(None) => {}
        Err(e) => {
            crate::log::warn(format!("查询 agent 退出状态失败 slot={}：{e}", slot.name));
        }
    }
}

/// 收掉「已经自己退出、但我们还留着记录」的会话（启动前清理）。
fn clean_dead_slot(slot: &AgentSlot) {
    let alive = {
        let Ok(mut guard) = slot.state().lock() else {
            return;
        };
        match guard.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                other => {
                    log_agent_gone(slot, &other);
                    guard.child = None;
                    guard.job = None;
                    false
                }
            },
            None => false,
        }
    };
    if !alive {
        slot.set_input(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunac-agent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// 项目模式隐藏 `sandbox-workspace`，退出时只撤回本项目模式加的那一条：
    /// 用户自己隐藏的技能（这里是 `debug`）必须原样保留。
    #[test]
    fn project_mode_hides_sandbox_skill_and_restores_only_its_own_entry() {
        let root = temp_dir("project-skills");
        let hidden = crate::paths::ai_extensions_dir(&root).join(".hidden-skills.json");
        std::fs::create_dir_all(hidden.parent().unwrap()).unwrap();
        std::fs::write(&hidden, "[\"debug\"]\n").unwrap();

        sync_project_skill_visibility(&root, true).expect("hide in project mode");
        let keys = read_json_string_list(&hidden);
        assert!(keys.iter().any(|k| k == "debug"), "user-hidden skill must stay");
        assert!(
            keys.iter().any(|k| k == "sandbox-workspace"),
            "sandbox-workspace must be hidden in project mode: {keys:?}"
        );

        sync_project_skill_visibility(&root, false).expect("restore outside project mode");
        let keys = read_json_string_list(&hidden);
        assert_eq!(keys, vec!["debug".to_string()], "only our own entry is restored");
        assert!(
            !crate::paths::ai_extensions_dir(&root)
                .join(".hidden-skills.project.json")
                .exists(),
            "marker is removed after restore"
        );

        // If the user had already hidden it themselves, we must not claim it.
        std::fs::write(&hidden, "[\"sandbox-workspace\"]\n").unwrap();
        sync_project_skill_visibility(&root, true).expect("idempotent project hide");
        sync_project_skill_visibility(&root, false).expect("no-op restore");
        let keys = read_json_string_list(&hidden);
        assert_eq!(
            keys,
            vec!["sandbox-workspace".to_string()],
            "a user-hidden skill must not be un-hidden by leaving project mode"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn endpoint_strips_v1_and_appends_anthropic() {
        assert_eq!(
            agent_endpoint("https://api.deepseek.com/v1", ""),
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(
            agent_endpoint("https://api.deepseek.com", ""),
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(
            agent_endpoint("https://x.test/v1/", ""),
            "https://x.test/anthropic"
        );
        // 显式 agent_url 优先。
        assert_eq!(
            agent_endpoint("https://ignored", " https://explicit.test/anthropic "),
            "https://explicit.test/anthropic"
        );
        // 空 url 不会拼出 "/anthropic"。
        assert_eq!(agent_endpoint("", ""), "");
    }

    /// OpenCode Go：base 本身**就是**端点，不追加 `/anthropic`；带不带 `/v1`、尾斜杠、
    /// 大小写都得归一成同一个 `https://opencode.ai/zen/go`。
    #[test]
    fn endpoint_opencode_zen_go_has_no_anthropic_suffix() {
        for raw in [
            "https://opencode.ai/zen/go",
            "https://opencode.ai/zen/go/",
            "https://opencode.ai/zen/go/v1",
            "https://opencode.ai/zen/go/v1/",
            "  https://OpenCode.ai/zen/go/  ",
        ] {
            assert_eq!(
                agent_endpoint(raw, ""),
                "https://opencode.ai/zen/go",
                "{raw} 应归一成 zen/go 端点"
            );
        }
        // 同级但不同路径的 opencode 端点仍走通用规则（不能把整家都当 zen/go）。
        assert_eq!(
            agent_endpoint("https://opencode.ai/inference/go", ""),
            "https://opencode.ai/inference/go/anthropic"
        );
    }

    #[test]
    fn config_is_read_from_exe_root_and_validated() {
        let dir = temp_dir("config");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"provider":"deepseek","url":"https://api.deepseek.com/v1","key":"sk-test","model":""}"#,
        )
        .unwrap();
        let (config, path) = load_config(&dir).expect("config must load");
        assert_eq!(config.provider, "deepseek");
        assert_eq!(config.model, "deepseek-flash", "空 model 回落默认");
        assert_eq!(config.endpoint(), "https://api.deepseek.com/anthropic");
        assert!(path.ends_with("config/ai.json"));

        // 缺 key 时给出可读原因，而不是启动一个必然 401 的 agent。
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"url":"https://api.deepseek.com","key":""}"#,
        )
        .unwrap();
        assert!(load_config(&dir).unwrap_err().contains("key"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-078：多模型存储 —— `savedModels` + `activeModelId` 生效，同时顶层字段
    /// 保留（向后兼容）；缺失 `savedModels` 时用顶层字段合成一条。
    #[test]
    fn saved_models_are_backward_compatible_and_active_model_wins() {
        let dir = temp_dir("models");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let path = dir.join("config").join("ai.json");

        // 老配置：没有 savedModels ⇒ 合成一条，字段照旧。
        std::fs::write(
            &path,
            r#"{"provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"m-a","thinkingEffort":"low"}"#,
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("legacy config must load");
        assert_eq!(config.saved_models.len(), 1);
        assert_eq!(config.active_model().id, "default");
        assert_eq!(config.model, "m-a");
        assert_eq!(config.thinking_effort, "low");

        // 新配置：选中第二条；顶层字段仍是旧值但生效值来自 activeModel。
        std::fs::write(
            &path,
            serde_json::json!({
                "provider": "deepseek",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "m-a",
                "activeModelId": "two",
                "savedModels": [
                    { "id": "one", "name": "One", "provider": "deepseek", "url": "https://a.test/v1", "key": "sk-a", "model": "m-a", "thinkingEffort": "off", "vision": false },
                    { "id": "two", "name": "Two", "provider": "openai", "url": "https://b.test/v1", "key": "sk-b", "model": "m-b", "thinkingEffort": "high", "vision": true }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("multi-model config must load");
        assert_eq!(config.saved_models.len(), 2);
        assert_eq!(config.active_model_id, "two");
        assert_eq!(config.provider, "openai");
        assert_eq!(config.model, "m-b");
        assert_eq!(config.key, "sk-b");
        assert_eq!(config.endpoint(), "https://b.test/anthropic");
        assert_eq!(config.thinking_effort, "high");
        assert!(config.saved_models[1].vision);

        // 未知 activeModelId ⇒ 回落第一条（不启动一个没有凭据的 agent）。
        std::fs::write(
            &path,
            serde_json::json!({
                "provider": "deepseek",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "m-a",
                "activeModelId": "missing",
                "savedModels": [
                    { "id": "one", "provider": "deepseek", "url": "https://a.test/v1", "key": "sk-a", "model": "m-a" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("fallback config must load");
        assert_eq!(config.model, "m-a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// U2-A：`visionModelId` 落盘往返 + `resolve_vision_model()` 查找。
    #[test]
    fn vision_model_round_trip_and_resolution() {
        let dir = temp_dir("vision_model");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let path = dir.join("config").join("ai.json");

        // 老配置：没有 `visionModelId` ⇒ 反序列化干净（None）+ 不注入视觉槽位。
        let legacy: AiConfig = serde_json::from_str(
            r#"{"provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"deepseek-chat"}"#,
        )
        .expect("config without visionModelId must deserialize");
        assert!(legacy.vision_model_id.is_none());
        assert!(legacy.resolve_vision_model().is_none());

        // 没配 `visionModelId` 的盘上配置：`vision_model_id` = None，查找返回 None。
        std::fs::write(
            &path,
            r#"{"provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"deepseek-chat","savedModels":[{"id":"m1","provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"deepseek-chat"}],"activeModelId":"m1"}"#,
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("legacy config must load");
        assert!(config.vision_model_id.is_none());
        assert!(config.resolve_vision_model().is_none());

        // 配了 `visionModelId`：按 id 命中视觉模型。
        std::fs::write(
            &path,
            serde_json::json!({
                "provider": "deepseek",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "deepseek-chat",
                "activeModelId": "m1",
                "visionModelId": "m2",
                "savedModels": [
                    { "id": "m1", "provider": "deepseek", "url": "https://a.test/v1", "key": "sk-a", "model": "deepseek-chat" },
                    { "id": "m2", "provider": "openai", "url": "https://b.test/v1", "key": "sk-b", "model": "gpt-5-vision", "vision": true }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("vision config must load");
        assert_eq!(config.vision_model_id.as_deref(), Some("m2"));
        let vision = config.resolve_vision_model().expect("vision slot resolves");
        assert_eq!(vision.id, "m2");
        assert_eq!(vision.model, "gpt-5-vision");
        assert_eq!(vision.key, "sk-b");

        // 序列化往返：带上 `visionModelId`，没配时不输出该键。
        let text = serde_json::to_string(&config).unwrap();
        assert!(text.contains("\"visionModelId\":\"m2\""));
        let round: AiConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(round.vision_model_id.as_deref(), Some("m2"));
        let bare = serde_json::to_string(&legacy).unwrap();
        assert!(!bare.contains("visionModelId"));

        // 按 `model` 名也能命中；指向已删除的模型 ⇒ None（不注入半个坏槽位）。
        let mut by_name = config.clone();
        by_name.vision_model_id = Some("gpt-5-vision".to_string());
        assert_eq!(by_name.resolve_vision_model().map(|m| m.id.as_str()), Some("m2"));
        let mut gone = config.clone();
        gone.vision_model_id = Some("deleted".to_string());
        assert!(gone.resolve_vision_model().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-078：思考力度优先取模型配置，缺省从旧 `thinking` 开关推出来。
    #[test]
    fn thinking_effort_falls_back_to_legacy_thinking_switch() {
        let mut prefs = crate::chat_settings::ChatPrefs::default();
        let mut config = AiConfig::default();
        assert_eq!(thinking_effort_value(&config, &prefs), "medium");

        prefs.thinking = false;
        assert_eq!(thinking_effort_value(&config, &prefs), "off");

        prefs.thinking = true;
        for effort in ["off", "low", "medium", "high", " HIGH "] {
            config.thinking_effort = effort.to_string();
            assert_eq!(
                thinking_effort_value(&config, &prefs),
                effort.trim().to_ascii_lowercase()
            );
        }

        // 坏值 / 空值回落旧开关，不把「关」误读成「开」。
        config.thinking_effort = "extreme".to_string();
        assert_eq!(thinking_effort_value(&config, &prefs), "medium");
        prefs.thinking = false;
        assert_eq!(thinking_effort_value(&config, &prefs), "off");
    }

    /// M10：三档模型 + 有序容灾链 + 会话预算要桥接成 `provider_router` 能直接解析
    /// 的 `{providers, router}` JSON，并逐条落到子进程环境变量。
    #[test]
    fn routing_config_round_trips_and_injects_provider_router_payload() {
        let dir = temp_dir("routing");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            serde_json::json!({
                "provider": "openai",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "gpt-fast",
                "activeModelId": "m2",
                "savedModels": [
                    { "id": "m1", "name": "Fast", "provider": "openai", "url": "https://a.test/v1", "key": "sk-a", "model": "gpt-fast" },
                    { "id": "m2", "name": "Balanced", "provider": "deepseek", "url": "https://b.test/v1", "key": "sk-b", "model": "deepseek-chat" },
                    { "id": "m3", "name": "Deep", "provider": "anthropic", "url": "https://c.test/v1", "key": "sk-c", "model": "claude-sonnet" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("config loads");
        assert!(
            routing_env(&dir, &config).is_none(),
            "没有 routing.json 时不得注入任何新变量"
        );

        let saved = save_routing_config(
            &dir,
            &serde_json::json!({
                "tiers": { "fast": "m1", "balanced": null, "deep": "m3" },
                "fallbackChain": [" m2 ", "m2", "", "m1"],
                "budget": { "maxCostCny": 5.5, "maxTokens": 120000 }
            }),
        )
        .expect("save routing");
        assert_eq!(saved.fallback_chain, vec!["m2", "m1"], "空项 / 重复项被归一");
        assert!(routing_config_path(&dir).ends_with("config/ai/routing.json"));
        assert_eq!(load_routing_config(&dir).expect("read back"), saved);

        let env = routing_env(&dir, &config).expect("routing env");
        let payload: serde_json::Value =
            serde_json::from_str(env_of(&env, PROVIDER_ROUTING_ENV).expect("inline payload"))
                .expect("payload json");
        assert_eq!(payload["providers"].as_array().unwrap().len(), 3);
        assert_eq!(payload["router"]["chains"]["fast"]["primary"], "m1");
        assert_eq!(payload["router"]["chains"]["fast"]["fallback_1"], "m2");
        assert_eq!(
            payload["router"]["chains"]["fast"]["fallback_2"],
            serde_json::Value::Null,
            "主模型不会同时出现在自己的降级链里"
        );
        // 均衡档留空 = 跟随当前模型（activeModelId = m2）。
        assert_eq!(payload["router"]["chains"]["balanced"]["primary"], "m2");
        assert_eq!(payload["router"]["chains"]["deep"]["primary"], "m3");
        assert_eq!(payload["router"]["chains"]["deep"]["fallback_1"], "m2");
        assert_eq!(payload["router"]["chains"]["deep"]["fallback_2"], "m1");
        assert_eq!(payload["router"]["budget"]["max_cost_cny"], 5.5);
        assert_eq!(payload["router"]["budget"]["max_tokens"], 120000);
        assert_eq!(payload["router"]["budget"]["warn_ratio"], 0.8);
        assert_eq!(env_of(&env, MAX_COST_ENV), Some("5.5"));
        assert_eq!(env_of(&env, MAX_TOKENS_ENV), Some("120000"));
        let file = env_of(&env, MODEL_ROUTING_FILE_ENV).expect("file env");
        assert!(std::path::Path::new(file).is_file(), "落盘文件必须存在");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删除模型后旧路由配置不能把 agent 卡住：坏引用在保存时被拒绝，全空配置
    /// 视为「不启用」而不是注入一份空的切换策略。
    #[test]
    fn routing_config_rejects_unknown_models_and_empty_policy_stays_off() {
        let dir = temp_dir("routing-guard");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            serde_json::json!({
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "m-a",
                "savedModels": [
                    { "id": "m1", "model": "m-a", "url": "https://a.test/v1", "key": "sk-a" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("config loads");

        let unknown_tier = save_routing_config(
            &dir,
            &serde_json::json!({ "tiers": { "fast": "ghost" } }),
        )
        .unwrap_err();
        assert!(unknown_tier.contains("ghost"), "{unknown_tier}");
        let unknown_fallback = save_routing_config(
            &dir,
            &serde_json::json!({ "fallbackChain": ["m1", "ghost"] }),
        )
        .unwrap_err();
        assert!(unknown_fallback.contains("ghost"), "{unknown_fallback}");
        let negative = save_routing_config(
            &dir,
            &serde_json::json!({ "budget": { "maxCostCny": -1 } }),
        )
        .unwrap_err();
        assert!(negative.contains("大于 0"), "{negative}");

        save_routing_config(&dir, &serde_json::json!({})).expect("empty is valid");
        assert!(
            routing_env(&dir, &config).is_none(),
            "全空配置不得改变默认行为"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5：人格 / 模型 / 思考力度 / 审批方式都必须有同一条进入 agent 的路径。
    #[test]
    fn settings_env_carries_persona_model_effort_and_run_mode() {        let dir = temp_dir("settings-env");
        let mut config = AiConfig::default();
        config.model = "lunac-pro".to_string();
        config.thinking_effort = "high".to_string();
        let mut prefs = crate::chat_settings::ChatPrefs::default();
        prefs.run_mode = "auto".to_string();
        let env = settings_env(&dir, &config, &prefs);
        assert_eq!(env_of(&env, "LUNAC_AGENT_MODEL"), Some("lunac-pro"));
        assert_eq!(env_of(&env, "LUNAC_THINKING_EFFORT"), Some("high"));
        assert_eq!(env_of(&env, "LUNAC_RUN_MODE"), Some("auto"));
        assert_eq!(
            env_of(&env, "LUNAC_PERSONA_FILE"),
            Some(
                crate::chat_settings::persona_path(&dir)
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5 / R4（2026-12-12）：所有运行方式都保留审批通道；auto 只影响前端的
    /// “普通 Ask 自动批准”，不再把 `--dangerously-skip-permissions` 传给 agent。
    #[test]
    fn run_mode_always_keeps_the_approval_channel() {
        let mcp: Vec<String> = Vec::new();
        for mode in ["auto", "manual", "allowlist"] {
            let args = args_for_policy_mode(SLOT_MAIN, &[], "W", &mcp, mode);
            assert!(
                args.contains(&"--permission-prompt-tool".to_string()),
                "{mode} 仍要保留审批通道"
            );
            assert!(
                !args.contains(&"--dangerously-skip-permissions".to_string()),
                "{mode} 不该绕过审批"
            );
        }
        let side = args_for_policy_mode(SLOT_SIDE, &[], "W", &mcp, "auto");
        assert!(side
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "plan"]));
    }

    /// E8.5：`LUNAC_SANDBOX_STRICT` 只在宿主显式设置时透传；空串 = 不注入
    /// （core-agent 默认走顺滑用户态 Job 限额，并在输出里如实标注无内核隔离）。
    #[test]
    fn e85_sandbox_strict_env_is_passed_through() {
        assert_eq!(
            sandbox_strict_env(Some(" 1 ")),
            Some(("LUNAC_SANDBOX_STRICT", "1".to_string()))
        );
        assert_eq!(
            sandbox_strict_env(Some("strict")),
            Some(("LUNAC_SANDBOX_STRICT", "strict".to_string()))
        );
        assert_eq!(sandbox_strict_env(Some("   ")), None);
        assert_eq!(sandbox_strict_env(None), None);
    }

    #[test]
    fn saved_config_merges_and_preserves_unknown_fields() {
        let dir = temp_dir("save");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"provider":"old","key":"sk-old","image_model":"img","search_key":"s"}"#,
        )
        .unwrap();

        save_config(
            &dir,
            &serde_json::json!({
                "provider": "deepseek",
                "url": "https://api.deepseek.com",
                "key": "sk-new",
                "model": "deepseek-chat",
                "vision": true,
            }),
        )
        .expect("save must succeed");

        let raw = std::fs::read_to_string(dir.join("config").join("ai.json")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["provider"], "deepseek");
        assert_eq!(value["key"], "sk-new");
        assert_eq!(value["image_model"], "img", "未编辑的字段必须原样保留");
        assert_eq!(value["search_key"], "s");
        assert_eq!(value["vision"], true);

        let (config, _) = load_config(&dir).expect("saved config must load");
        assert_eq!(config.model, "deepseek-chat");
        assert_eq!(config.endpoint(), "https://api.deepseek.com/anthropic");

        // 非对象输入被拒绝，不写坏文件。
        assert!(save_config(&dir, &serde_json::json!([1, 2])).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `cargo test` 绝不许碰线上 `config/ai.json`：即使环境里设了 `LUNAC_AI_CONFIG`，
    /// 显式传入的临时目录也必须只写 `<temp_dir>/config/ai.json`。
    #[test]
    fn save_config_ignores_env_override_for_explicit_root() {
        let dir = temp_dir("isolation");
        let outside = temp_dir("isolation-live");
        let live = outside.join("live-ai.json");
        // 模拟宿主编译期 / 宿主 shell 里带进来的覆盖路径（就是用户线上那份）。
        std::env::set_var("LUNAC_AI_CONFIG", &live);
        let saved = save_config(
            &dir,
            &serde_json::json!({"provider": "deepseek", "url": "https://api.deepseek.com", "key": "sk-test"}),
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        saved.expect("save must succeed");
        assert!(
            dir.join("config").join("ai").join("ai.json").is_file(),
            "必须写进显式传入的 root"
        );
        assert!(!live.exists(), "不得写到 LUNAC_AI_CONFIG 指的那份线上配置");
        let (config, path) = load_config(&dir).expect("saved config must load");
        assert_eq!(config.key, "sk-test");
        assert_eq!(path, dir.join("config").join("ai").join("ai.json"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// 取「最新」的那份：安装目录里的旧副本 / target/release 的旧产物都不许顶掉新构建。
    #[test]
    fn agent_exe_takes_the_freshest_build() {
        let dir = temp_dir("find");
        let root_exe = dir.join(AGENT_EXE);
        std::fs::write(&root_exe, b"stub").unwrap();
        assert_eq!(find_agent_exe(&dir), Some(root_exe.clone()));

        let nested = dir.join("app-flutter").join("build").join("Debug");
        std::fs::create_dir_all(&nested).unwrap();
        let repo_release = dir
            .join("core-agent")
            .join("target")
            .join("release")
            .join(AGENT_EXE);
        std::fs::create_dir_all(repo_release.parent().unwrap()).unwrap();
        std::fs::write(&repo_release, b"stub").unwrap();

        // 刚构建的 debug 比安装目录那份、也比 release 新 ⇒ 用它。
        std::thread::sleep(std::time::Duration::from_millis(20));
        let repo_debug = dir
            .join("core-agent")
            .join("target")
            .join("debug")
            .join(AGENT_EXE);
        std::fs::create_dir_all(repo_debug.parent().unwrap()).unwrap();
        std::fs::write(&repo_debug, b"stub").unwrap();
        assert_eq!(find_agent_exe(&nested), Some(repo_debug));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-091：`resources/agent.exe` 是正式布局，根目录的散装副本只作回退。
    #[test]
    fn agent_exe_prefers_the_packaged_resources_copy() {
        let dir = temp_dir("find-resources");
        let root_exe = dir.join(AGENT_EXE);
        std::fs::write(&root_exe, b"legacy").unwrap();
        let packaged = dir.join("resources").join(AGENT_EXE);
        std::fs::create_dir_all(packaged.parent().unwrap()).unwrap();
        // 故意让根目录副本“更新”：mtime 不得改变正式布局的优先级。
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&packaged, b"packaged").unwrap();
        std::fs::write(&root_exe, b"legacy-newer").unwrap();

        assert_eq!(find_agent_exe(&dir), Some(packaged));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 记忆注入 A/B：宿主只透传非空的 `LUNAC_MEMORY_MODE`，空值不下发。
    #[test]
    fn memory_mode_env_passthrough_skips_empty_values() {
        assert_eq!(memory_mode_env_from(None), None);
        assert_eq!(memory_mode_env_from(Some("")), None);
        assert_eq!(memory_mode_env_from(Some("   ")), None);
        assert_eq!(memory_mode_env_from(Some(" index ")), Some("index".to_string()));
        assert_eq!(memory_mode_env_from(Some("full")), Some("full".to_string()));
    }

    /// 队列满时先丢最旧的增量流事件：审批卡 / init / assistant / result 不许被挤掉。
    #[test]
    fn push_event_evicts_stream_delta_before_critical_events() {
        let cap = 3;
        let mut events: VecDeque<String> = VecDeque::new();
        push_event(&mut events, r#"{"type":"stream_event","index":0}"#.to_string(), cap);
        push_event(&mut events, r#"{"type":"system","subtype":"init"}"#.to_string(), cap);
        push_event(
            &mut events,
            r#"{"type":"control_request","request_id":"r1"}"#.to_string(),
            cap,
        );
        assert_eq!(events.len(), cap);

        // 第 4 条进来时队首是增量流 ⇒ 踢它，控制请求留在队里。
        push_event(&mut events, r#"{"type":"assistant"}"#.to_string(), cap);
        assert_eq!(events.len(), cap);
        assert!(
            !events.iter().any(|e| e.contains("\"stream_event\"")),
            "增量流应最先被淘汰: {events:?}"
        );
        assert!(events.iter().any(|e| e.contains("control_request")));
        assert!(events.iter().any(|e| e.contains("\"init\"")));
        assert!(events.iter().any(|e| e.contains("\"assistant\"")));

        // 队列里已经没有增量流 ⇒ 退化为丢队首，长度仍被 cap 卡住。
        push_event(&mut events, r#"{"type":"result"}"#.to_string(), cap);
        assert_eq!(events.len(), cap);
        assert!(events.iter().any(|e| e.contains("\"assistant\"")));
        assert!(events.iter().any(|e| e.contains("\"result\"")));

        // 新来的增量流先占位、随后自己先被踢，result 依然在。
        push_event(&mut events, r#"{"type":"stream_event","index":1}"#.to_string(), cap);
        push_event(&mut events, r#"{"type":"user"}"#.to_string(), cap);
        assert!(!events.iter().any(|e| e.contains("\"stream_event\"")));
        assert!(events.iter().any(|e| e.contains("\"result\"")));
        assert_eq!(events.len(), cap);
    }

    /// 代次守卫：上一轮残留的读线程不许把事件塞进新会话队列。
    #[test]
    fn generation_guards_against_stale_event_enqueue() {
        let mut state = AgentState {
            child: None,
            job: None,
            events: VecDeque::new(),
            generation: 7,
        };
        // 当前会话自己的读线程：入队成功。
        assert!(enqueue_if_current(
            &mut state,
            7,
            r#"{"type":"system","subtype":"init"}"#
        ));
        assert_eq!(state.events.len(), 1);
        // 上一轮遗留的线程（gen=6）：被拒，队列原样不动。
        assert!(!enqueue_if_current(&mut state, 6, r#"{"type":"result"}"#));
        assert_eq!(state.events.len(), 1);
        assert!(state.events[0].contains("\"init\""));

        // stop() 换代次之后，连「自己的」线程也立刻停手。
        state.generation = state.generation.wrapping_add(1);
        assert!(!enqueue_if_current(
            &mut state,
            7,
            r#"{"type":"assistant"}"#
        ));
        assert_eq!(state.events.len(), 1);

        // 代次用 wrapping 递增：u64 回绕不会 panic。
        state.generation = u64::MAX;
        state.generation = state.generation.wrapping_add(1);
        assert_eq!(state.generation, 0);
        assert!(enqueue_if_current(&mut state, 0, r#"{"type":"user"}"#));
    }

    /// 桌宠模型目录读禁（CMD-035）：读 `ModuleData/pet/lunac.pet.v1.json` 的 `model`，
    /// 取父目录。没有模型 / 没有配置文件 / 坏 JSON ⇒ 不设闸（`None`）。
    #[test]
    fn pet_model_deny_dir_uses_model_parent_and_tolerates_missing() {
        let root = temp_dir("deny-read");
        let cfg_path = crate::pet::config_path(&root);

        // 没配过桌宠 ⇒ 不设闸。
        assert_eq!(pet_model_deny_dir(&root), None);

        // 模型路径的父目录就是读禁目录（不校验文件是否真的存在：配置口径与 v1 一致）。
        let model = root.join("Models").join("hiyori").join("hiyori.model3.json");
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg_path,
            serde_json::json!({ "model": model.display().to_string() }).to_string(),
        )
        .unwrap();
        assert_eq!(
            pet_model_deny_dir(&root),
            Some(
                root.join("Models")
                    .join("hiyori")
                    .display()
                    .to_string()
            )
        );

        // 空 model ⇒ 不设闸；坏 JSON ⇒ 不设闸（不 panic）。
        std::fs::write(&cfg_path, r#"{"model":"  "}"#).unwrap();
        assert_eq!(pet_model_deny_dir(&root), None);
        std::fs::write(&cfg_path, "{{{").unwrap();
        assert_eq!(pet_model_deny_dir(&root), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 槽位名归一化：main / pet / side + `chat<N>`，其余（含空串 / 乱码）落到 main。
    #[test]
    fn slot_names_normalize_to_the_three_known_slots() {
        assert_eq!(normalize_slot("main"), SLOT_MAIN);
        assert_eq!(normalize_slot(" pet "), SLOT_PET);
        assert_eq!(normalize_slot("SIDE"), SLOT_SIDE);
        assert_eq!(normalize_slot(""), SLOT_MAIN);
        assert_eq!(normalize_slot("worker-2"), SLOT_MAIN);
        // 同一槽位名拿到的是同一个实例（不是每次新开一套状态）。
        assert!(std::ptr::eq(slot("pet"), slot(" PET ")));
        assert!(!std::ptr::eq(slot("pet"), slot("side")));
    }

    /// 多会话槽位（2026-12-05）：`chat<N>` 单独成槽，乱写的变体仍落回 main。
    ///
    /// 这一条守的是「物理隔离」的地基：如果 `chat1` 和 `chat2` 归一化到同一个
    /// 槽位，两条会话就会共用一个 `agent.exe` —— 上下文互相污染，正是用户要避免的。
    #[test]
    fn chat_slots_are_distinct_and_junk_falls_back_to_main() {
        assert_eq!(normalize_slot("chat1"), "chat1");
        assert_eq!(normalize_slot(" CHAT12 "), "chat12");
        // 两条会话必须落在不同槽位（不同进程）。
        assert!(!std::ptr::eq(slot("chat1"), slot("chat2")));
        // `chat` 后面必须是数字：`chat` / `chatx` / `chat1x` 一律落回 main，
        // 免得乱码凭空造一条没人管的孤儿进程。
        assert_eq!(normalize_slot("chat"), SLOT_MAIN);
        assert_eq!(normalize_slot("chatx"), SLOT_MAIN);
        assert_eq!(normalize_slot("chat1x"), SLOT_MAIN);
        assert_eq!(normalize_slot("chat 1"), SLOT_MAIN);
    }

    fn env_of<'a>(env: &'a [(&'static str, String)], key: &str) -> Option<&'a str> {
        env.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.as_str())
    }

    /// U2-A：`visionModelId` 命中时注入四个 `LUNAC_VISION_*`；没配则一个都不注入。
    #[test]
    fn vision_env_is_injected_only_when_configured() {
        let mut config = AiConfig::default();
        config.provider = "deepseek".to_string();
        config.url = "https://a.test/v1".to_string();
        config.key = "sk-main".to_string();
        config.model = "deepseek-chat".to_string();
        config.saved_models = vec![
            AiModelProfile {
                id: "m1".to_string(),
                provider: "deepseek".to_string(),
                url: "https://a.test/v1".to_string(),
                key: "sk-main".to_string(),
                model: "deepseek-chat".to_string(),
                ..Default::default()
            },
            AiModelProfile {
                id: "v1".to_string(),
                provider: "OpenAI".to_string(),
                url: "https://b.test/v1".to_string(),
                key: "sk-vision".to_string(),
                model: "gpt-5-vision".to_string(),
                vision: true,
                ..Default::default()
            },
        ];

        assert!(vision_slot_env(&config).is_none(), "未配 visionModelId 不得注入");

        config.vision_model_id = Some("v1".to_string());
        let env = vision_slot_env(&config).expect("配了 visionModelId 必须注入");
        assert_eq!(env_of(&env, "LUNAC_VISION_BASE_URL"), Some("https://b.test/anthropic"));
        assert_eq!(env_of(&env, "LUNAC_VISION_MODEL"), Some("gpt-5-vision"));
        assert_eq!(env_of(&env, "LUNAC_VISION_TOKEN"), Some("sk-vision"));
        assert_eq!(env_of(&env, "LUNAC_VISION_PROVIDER"), Some("openai"));

        // 槽位缺 key ⇒ 不注入（否则会往错端点发 401）。
        config.saved_models[1].key.clear();
        assert!(vision_slot_env(&config).is_none());
    }

    /// Batch 2C：槽位启动覆盖的记住 / 读取 / 全空即清除。
    #[test]
    fn remember_slot_launch_override_round_trip_and_clear() {
        let slot_name = "side";
        remember_slot_launch_override(
            slot_name,
            SlotLaunchOverride {
                model: Some("  gpt-5  ".to_string()),
                provider: Some("openai".to_string()),
                cwd: Some("D:/work".to_string()),
            },
        );
        assert_eq!(
            slot_launch_override(slot_name),
            Some(SlotLaunchOverride {
                model: Some("gpt-5".to_string()),
                provider: Some("openai".to_string()),
                cwd: Some("D:/work".to_string()),
            })
        );
        // 全空 ⇒ 覆盖被删掉（回到 config/ai.json）。
        remember_slot_launch_override(slot_name, SlotLaunchOverride::default());
        assert_eq!(slot_launch_override(slot_name), None);
        // 纯空白等同空。
        remember_slot_launch_override(
            slot_name,
            SlotLaunchOverride {
                model: Some("   ".to_string()),
                provider: None,
                cwd: Some("".to_string()),
            },
        );
        assert_eq!(slot_launch_override(slot_name), None);
    }

    /// Batch 2C：覆盖指名模型时，命中 `saved_models` 就把整组凭据/端点换过去；
    /// 没命中至少换 `LUNAC_AGENT_MODEL`。
    #[test]
    fn launch_override_env_prefers_matching_profile_then_falls_back_to_model() {
        let config = AiConfig {
            provider: "deepseek".to_string(),
            url: "https://api.deepseek.com/v1".to_string(),
            key: "sk-global".to_string(),
            model: "deepseek-v4".to_string(),
            saved_models: vec![
                AiModelProfile {
                    id: "gpt-5-openai".to_string(),
                    name: "GPT-5".to_string(),
                    provider: "openai".to_string(),
                    url: "https://api.openai.com/v1".to_string(),
                    key: "sk-openai".to_string(),
                    model: "gpt-5".to_string(),
                    ..Default::default()
                },
                AiModelProfile {
                    id: "gpt-5-proxy".to_string(),
                    name: "GPT-5 (proxy)".to_string(),
                    provider: "openrouter".to_string(),
                    url: "https://openrouter.ai/api/v1".to_string(),
                    key: "sk-router".to_string(),
                    model: "gpt-5".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // 带上 provider ⇒ 命中同 provider 的那条（而不是靠前但不同 provider 的）。
        let mut env: Vec<(&'static str, String)> = Vec::new();
        apply_launch_override_env(
            &mut env,
            &config,
            &SlotLaunchOverride {
                model: Some("gpt-5".to_string()),
                provider: Some("openrouter".to_string()),
                cwd: None,
            },
        );
        assert_eq!(env_of(&env, "LUNAC_AGENT_MODEL"), Some("gpt-5"));
        assert_eq!(
            env_of(&env, "LUNAC_AGENT_BASE_URL"),
            Some("https://openrouter.ai/api/anthropic")
        );
        assert_eq!(env_of(&env, "LUNAC_AGENT_TOKEN"), Some("sk-router"));
        assert_eq!(env_of(&env, "LUNAC_AGENT_PROVIDER"), Some("openrouter"));

        // 不带 provider ⇒ 取第一条命中（`id` 也能命中）。
        let mut by_id: Vec<(&'static str, String)> = Vec::new();
        apply_launch_override_env(
            &mut by_id,
            &config,
            &SlotLaunchOverride {
                model: Some("gpt-5-openai".to_string()),
                provider: None,
                cwd: None,
            },
        );
        assert_eq!(env_of(&by_id, "LUNAC_AGENT_MODEL"), Some("gpt-5"));
        assert_eq!(env_of(&by_id, "LUNAC_AGENT_TOKEN"), Some("sk-openai"));

        // 没命中任何 profile ⇒ 只覆盖模型名，不伪造凭据。
        let mut fallback: Vec<(&'static str, String)> = Vec::new();
        apply_launch_override_env(
            &mut fallback,
            &config,
            &SlotLaunchOverride {
                model: Some("mystery-model".to_string()),
                provider: None,
                cwd: None,
            },
        );
        assert_eq!(env_of(&fallback, "LUNAC_AGENT_MODEL"), Some("mystery-model"));
        assert_eq!(env_of(&fallback, "LUNAC_AGENT_TOKEN"), None);
        assert_eq!(env_of(&fallback, "LUNAC_AGENT_BASE_URL"), None);
    }

    /// Batch 2C：只有**存在**的目录才算 cwd 覆盖；写错路径不静默换目录。
    #[test]
    fn launch_override_cwd_requires_existing_directory() {
        let dir = temp_dir("launch-override-cwd");
        let existing = dir.display().to_string();
        assert!(launch_override_cwd(&SlotLaunchOverride {
            model: None,
            provider: None,
            cwd: Some(existing),
        })
        .is_some());
        assert!(launch_override_cwd(&SlotLaunchOverride {
            model: None,
            provider: None,
            cwd: Some(dir.join("nope").display().to_string()),
        })
        .is_none());
        assert!(launch_override_cwd(&SlotLaunchOverride::default()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 三个槽位的启动策略：`main` 注入 MCP 文件、`pet` 隔离落盘、`side` 严格只读。
    #[test]
    fn launch_spec_for_slot_is_main_pet_and_side_specific() {
        let dir = temp_dir("slots");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"provider":"deepseek","url":"https://api.deepseek.com/v1","key":"sk-test","model":"m"}"#,
        )
        .unwrap();

        // 槽位策略是**纯函数**（不需要 agent.exe 也在）：这里直接验策略本身，
        // 再单独验 `launch_spec_for_slot` 把它接好了。`base_spec` 要 agent.exe，
        // 测试机器上不一定有，所以策略断言不能经过它。
        let mcp_args = vec![
            "--mcp-server".to_string(),
            "stdio:C:/x/lunac.exe".to_string(),
        ];

        // ── main：完整能力 + LUNAC_MCP_FILE 注入（BUG FIX）。
        let mut main_env: Vec<(&'static str, String)> = vec![
            ("LUNAC_LOG_DIR", "L".to_string()),
            ("LUNAC_MCP_FILE", "stale".to_string()),
        ];
        apply_slot_env(&mut main_env, &dir, SLOT_MAIN);
        assert_eq!(
            env_of(&main_env, "LUNAC_MCP_FILE"),
            Some(
                dir.join("config")
                    .join("ai")
                    .join("mcp.json")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        // `set_env` 是覆盖不是追加：同一个键出现两次，最后一个胜出、前面的是未定义行为。
        assert_eq!(
            main_env
                .iter()
                .filter(|(name, _)| *name == "LUNAC_MCP_FILE")
                .count(),
            1,
            "MCP 文件变量只能有一条"
        );
        // R2：main 槽日志进顶层 `logs/agent-main/`。
        assert_eq!(
            env_of(&main_env, "LUNAC_LOG_DIR"),
            Some(
                dir.join("logs")
                    .join("agent-main")
                    .display()
                    .to_string()
                    .as_str()
            ),
            "main 槽日志进 logs/agent-main"
        );
        assert_eq!(
            env_of(&main_env, "LUNAC_TOOL_OUTPUTS_DIR"),
            Some(
                dir.join("cache")
                    .join("tool-outputs")
                    .join("agent-main")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        let main_args = args_for_policy(SLOT_MAIN, &[], "W", &mcp_args);
        assert!(main_args.contains(&"--mcp-server".to_string()));
        assert!(main_args.contains(&"--permission-prompt-tool".to_string()));
        assert!(!main_args.contains(&"--disallowedTools".to_string()));
        assert_eq!(main_args.last().map(String::as_str), Some("."));
        assert!(main_args.windows(2).any(|w| w == ["--add-dir", "W"]));
        // CMD-078：遗留 profile 档不再决定权限模式；主槽固定 acceptEdits。
        assert!(
            main_args
                .windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"]),
            "主槽必须固定 acceptEdits（文件边界交给双盒沙箱）"
        );
        assert!(!main_args.contains(&"--dangerously-skip-permissions".to_string()));

        // ── pet：独立进程 + 落盘隔离 + 桥保留、远端 MCP 断开。
        let mut pet_env: Vec<(&'static str, String)> = vec![
            ("LUNAC_MCP_FILE", "stale".to_string()),
            ("LUNAC_SECOND_REVIEW", "on".to_string()),
        ];
        apply_slot_env(&mut pet_env, &dir, SLOT_PET);
        assert_eq!(
            env_of(&pet_env, "LUNAC_LOG_DIR"),
            Some(
                dir.join("logs")
                    .join("agent-pet")
                    .display()
                    .to_string()
                    .as_str()
            ),
            "桌宠日志必须进 logs/agent-pet"
        );
        assert_eq!(env_of(&pet_env, "LUNAC_SECOND_REVIEW"), Some("off"));
        assert_eq!(env_of(&pet_env, "LUNAC_PTC"), Some("off"));
        assert_eq!(env_of(&pet_env, "LUNAC_SKILL_MEMORY"), Some("off"));
        assert_eq!(env_of(&pet_env, "LUNAC_MCP_FILE"), None, "远端 MCP 不连");
        let pet_args = args_for_policy(SLOT_PET, &[], "W", &mcp_args);
        assert!(pet_args.contains(&"--mcp-server".to_string()), "宿主桥保留");

        // ── side：严格只读。
        let mut side_env: Vec<(&'static str, String)> = vec![
            ("LUNAC_MCP_FILE", "stale".to_string()),
            ("LUNAC_MEMORY", "on".to_string()),
        ];
        apply_slot_env(&mut side_env, &dir, SLOT_SIDE);
        assert_eq!(
            env_of(&side_env, "LUNAC_LOG_DIR"),
            Some(
                dir.join("logs")
                    .join("agent-side")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        for key in [
            "LUNAC_MEMORY",
            "LUNAC_PTC",
            "LUNAC_SECOND_REVIEW",
            "LUNAC_SKILL_MEMORY",
            "LUNAC_LOCAL_DECIDE",
        ] {
            assert_eq!(env_of(&side_env, key), Some("off"), "{key} 必须关掉");
        }
        assert_eq!(env_of(&side_env, "LUNAC_MCP_FILE"), None, "侧对话不连远端 MCP");

        // 只读闸：plan 档 + 一份写 / 执行 / 出网 / 子代理全裁的名单。
        // 侧对话**不许**被用户的权限档放大成可写。
        let side_args = args_for_policy(SLOT_SIDE, &[], "W", &mcp_args);
        let mode = side_args
            .iter()
            .position(|a| a == "--permission-mode")
            .expect("side must pin a permission mode");
        assert_eq!(side_args[mode + 1], "plan", "侧对话只能是 plan 只读档");
        assert!(!side_args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!side_args.contains(&"--mcp-server".to_string()));
        assert!(!side_args.contains(&"--permission-prompt-tool".to_string()));
        assert!(!side_args.contains(&"--checkpoint".to_string()));
        // `--disallowedTools` 是 variadic ⇒ 必须是最后一个 flag，否则会把后面的值吞成工具名。
        let cut = side_args
            .iter()
            .position(|a| a == "--disallowedTools")
            .expect("side must disallow tools");
        let disallowed = &side_args[cut + 1..];
        assert_eq!(disallowed.len(), SIDE_DISALLOWED.len());
        for tool in [
            "Write",
            "Edit",
            "NotebookEdit",
            "ApplyPatch",
            "Cmd",
            "PowerShell",
            "SandboxExec",
            "ComputerUse",
            "Screenshot",
            "WebBrowser",
            "RunScript",
            "Agent",
            "AskUserQuestion",
            "PetControl",
            "SetWorkspace",
        ] {
            assert!(disallowed.iter().any(|d| d == tool), "{tool} 必须被裁掉");
        }
        // 只读工具不在名单里（它们仍可用）。
        for tool in ["Read", "Glob", "Grep", "WebSearch"] {
            assert!(!disallowed.iter().any(|d| d == tool), "{tool} 应保持可用");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 桌宠槽最小工具白名单：纯编码 / 终端 / 桌面操控工具必须被裁掉，
    /// 桌宠核心能力（含宿主桥工具）一个都不能误伤。
    #[test]
    fn pet_slot_trims_coding_and_terminal_tools() {
        let mcp_args = vec![
            "--mcp-server".to_string(),
            "stdio:C:/x/lunac.exe".to_string(),
        ];
        // 用户黑名单里故意混一个与 `PET_DISALLOWED` 重名的工具 + 一个核心工具：
        // 前者验去重，后者验「叠加而不是替换」。
        let blacklist = vec!["Read".to_string(), "WebSearch".to_string()];
        let pet_args = args_for_policy(SLOT_PET, &blacklist, "W", &mcp_args);
        let cut = pet_args
            .iter()
            .position(|a| a == "--disallowedTools")
            .expect("pet slot must disallow tools");
        // `--disallowedTools` 是 variadic：名单到下一个 `--` flag 为止。
        let disallowed: Vec<&str> = pet_args[cut + 1..]
            .iter()
            .take_while(|a| !a.starts_with("--"))
            .map(String::as_str)
            .collect();
        for tool in PET_DISALLOWED {
            assert!(disallowed.contains(tool), "{tool} 必须被裁掉");
        }
        assert!(disallowed.contains(&"PowerShell"), "桌宠槽不给终端");
        assert_eq!(
            disallowed.iter().filter(|name| **name == "Read").count(),
            1,
            "重名工具只能传一遍（与用户黑名单去重合并）"
        );
        assert!(disallowed.contains(&"WebSearch"), "用户黑名单仍生效");
        for tool in [
            "PetControl",
            "StickerSearch",
            "AskUserQuestion",
            "SendUserFile",
            "PetGrowth",
            "PetPersonaSuggest",
        ] {
            assert!(
                !disallowed.contains(&tool),
                "{tool} 是桌宠核心能力，不能被裁"
            );
        }
        // 主槽不受桌宠白名单影响（没用户黑名单就不传 `--disallowedTools`）。
        assert!(!args_for_policy(SLOT_MAIN, &[], "W", &mcp_args)
            .contains(&"--disallowedTools".to_string()));
    }

    /// CMD-046R ①：`drop_env` 只清待注入列表，清不掉**继承**环境。
    ///
    /// 所以隔离要两条一起验：`apply_slot_env` 把 `LUNAC_MCP_FILE` 从 `spec.env` 里删掉，
    /// `env_removals_for_slot` 再把它交给 `cmd.env_remove` —— 少任何一条，
    /// 宿主进程带着这个变量时桌宠 / 侧对话就会偷偷连上远端 MCP。
    #[test]
    fn pet_and_side_actively_remove_inherited_mcp_file() {
        // `main` 不但不删，还要注入（远端 MCP 只为主对话服务）。
        assert!(env_removals_for_slot(SLOT_MAIN).is_empty());

        let dir = temp_dir("mcp-removal");
        for slot in [SLOT_PET, SLOT_SIDE] {
            assert!(
                env_removals_for_slot(slot).contains(&"LUNAC_MCP_FILE"),
                "{slot} 必须主动从继承环境里删掉 LUNAC_MCP_FILE"
            );
            // 两条隔离路径同时成立：待注入列表里没有，且被列进 env_remove 清单。
            let mut env: Vec<(&'static str, String)> = vec![
                ("LUNAC_MCP_FILE", "inherited-from-parent".to_string()),
                ("LUNAC_LOG_DIR", "L".to_string()),
            ];
            apply_slot_env(&mut env, &dir, slot);
            assert_eq!(
                env_of(&env, "LUNAC_MCP_FILE"),
                None,
                "{slot} 的注入列表里不许有 MCP 文件变量"
            );
        }
        // 归一化后的名字也走同一条清单（C ABI 传进来的可能是大写 / 带空格）。
        assert!(env_removals_for_slot(&normalize_slot(" SIDE ")).contains(&"LUNAC_MCP_FILE"));
        assert!(env_removals_for_slot(&normalize_slot("PET")).contains(&"LUNAC_MCP_FILE"));
        assert!(env_removals_for_slot(&normalize_slot("")).is_empty());
        // 多会话槽位（2026-12-05）：和 main 一样保留 MCP 桥，不是 side 那种全裁。
        assert!(env_removals_for_slot(&normalize_slot("chat2")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用 `cargo test -- --ignored --nocapture` 手动跑；断言拿到第一行 JSON 事件
    /// （凭据是假的，只验证「spawn + stdout 行队列」这条管道）。
    #[test]
    #[ignore = "需要本机 core-agent 构建产物"]
    fn live_spawn_emits_stream_json() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        let agent = ["release", "debug"]
            .iter()
            .map(|profile| {
                repo.join("core-agent")
                    .join("target")
                    .join(profile)
                    .join(AGENT_EXE)
            })
            .find(|path| path.is_file());
        let Some(agent) = agent else {
            eprintln!("skip: agent.exe not built");
            return;
        };

        let root = temp_dir("live");
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(
            root.join("config").join("ai.json"),
            r#"{"provider":"test","url":"http://127.0.0.1:9/v1","key":"sk-dummy","model":"test-model"}"#,
        )
        .unwrap();
        std::env::set_var("LUNAC_AGENT_EXE", &agent);
        start(&root).expect("agent must start");
        // init 在「收到第一条用户消息」时才发（与真实 CLI 每轮一致），
        // 所以这里先写一条最小用户消息；端点不可达 ⇒ 至少会回来一条 result。
        send(r#"{"type":"user","session_id":"","message":{"role":"user","content":[{"type":"text","text":"hi"}]},"parent_tool_use_id":null}"#)
            .expect("write to agent stdin");

        let mut line = None;
        for _ in 0..200 {
            if let Some(event) = poll() {
                line = Some(event);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        stop();
        std::env::remove_var("LUNAC_AGENT_EXE");
        let _ = std::fs::remove_dir_all(&root);

        let line = line.expect("expected at least one JSON event");
        assert!(line.contains("\"type\""), "not a protocol event: {line}");
    }

    #[test]
    fn session_trace_path_is_under_top_level_logs() {
        let root = Path::new("D:/Lunac");
        let path = session_trace_path(root);
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("harness-trace.jsonl"));
        let logs = path.parent().expect("logs dir");
        assert_eq!(logs.file_name().and_then(|name| name.to_str()), Some("logs"));
        assert_eq!(logs.parent(), Some(root));
    }

    #[test]
    fn apply_slot_env_does_not_override_an_existing_trace_path() {
        let root = Path::new("D:/Lunac");
        let mut env = vec![("LUNAC_SESSION_TRACE", "custom.jsonl".to_string())];
        apply_slot_env(&mut env, root, SLOT_MAIN);
        assert_eq!(
            env.iter()
                .find(|(key, _)| *key == "LUNAC_SESSION_TRACE")
                .map(|(_, value)| value.as_str()),
            Some("custom.jsonl")
        );
    }

    /// Wave 2 P-CLEAN-1：宿主三档硬选路必须确定、可解释（模型永远不能自选）。
    #[test]
    fn tool_profile_routing_is_deterministic() {
        // Frontier / strong reasoning ⇒ CleanCore.
        for model in [
            "claude-3-7-sonnet",
            "anthropic/claude-opus-4",
            "gpt-5",
            "openai/o3-mini",
            "o4",
            "deepseek-v4.1",
            "deepseek-r1",
            "gemini-2.5-pro",
            "gemini-3-flash",
            "gemini-4",
        ] {
            assert_eq!(
                select_tool_profile(model, "fix the failing test", SLOT_MAIN),
                "clean_core",
                "{model} 应走 CleanCore"
            );
        }
        // Desktop GUI / plugin intent wins over model strength.
        for prompt in [
            "帮我截图看看",
            "屏幕上写了什么",
            "OCR 这张图",
            "桌宠动一下",
            "调音设置",
            "打开应用",
            "点击这个按钮",
            "打开浏览器",
            "use ComputerUse",
        ] {
            assert_eq!(
                select_tool_profile("gpt-5", prompt, SLOT_MAIN),
                "desktop_full",
                "{prompt} 应走 DesktopFull"
            );
        }
        assert_eq!(
            select_tool_profile("claude-opus-4", "", SLOT_PET),
            "desktop_full",
            "桌宠槽位固定 DesktopFull"
        );
        // Mid/low-end / local small models ⇒ GuidedCore.
        for model in [
            "deepseek-flash",
            "gpt-4o-mini",
            "qwen2.5-coder-7b",
            "llama-3.2-3b",
            "lunac-pro1",
        ] {
            assert_eq!(
                select_tool_profile(model, "fix the bug", "chat2"),
                "guided_core",
                "{model} 应走 GuidedCore"
            );
        }
    }

    /// 宿主显式覆盖 `LUNAC_TOOL_PROFILE` 时，路由器不得改写它。
    #[test]
    fn explicit_tool_profile_env_wins_over_the_router() {
        let mut explicit = Vec::new();
        apply_tool_profile_env(
            &mut explicit,
            "deepseek-flash",
            "",
            SLOT_MAIN,
            Some("desktop_full"),
        );
        assert_eq!(env_of(&explicit, TOOL_PROFILE_ENV), Some("desktop_full"));

        let mut blank = Vec::new();
        apply_tool_profile_env(&mut blank, "deepseek-flash", "", SLOT_MAIN, Some("  "));
        assert_eq!(
            env_of(&blank, TOOL_PROFILE_ENV),
            Some("guided_core"),
            "空白覆盖值不算显式配置"
        );

        let mut routed = Vec::new();
        apply_tool_profile_env(&mut routed, "claude-opus-4", "", SLOT_MAIN, None);
        assert_eq!(env_of(&routed, TOOL_PROFILE_ENV), Some("clean_core"));
    }
}
