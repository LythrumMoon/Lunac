// history（自 lib.rs 机械拆出，零行为变更）。
use super::*;

/// 把宿主送来的「用户 / 助手」纯文本消息列表转成 API 历史。
///
/// 三条规则：
/// 1. **只认 `user` / `assistant`**，认不出的角色直接丢 —— 宁可少一条，也不要把
///    端点不认的形状发出去换回一个 400。
/// 2. **丢掉空文本**：空 content 会让部分端点报错，也没有语义。
/// 3. **合并连续同角色**：宿主手里只有每条消息的 `role` + 纯文本（工具调用细节不落
///    前端），而 Anthropic 形态的 `messages` 要求 role 交替 —— 回退到某条用户消息后
///    紧接着的新提问，会与它构成两条连续 `user` ⇒ 端点 400。合并成一条既合法、语义
///    又不变（同角色的相邻文本本来就是一段连续输入）。
pub fn normalize_history(msgs: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for m in msgs {
        let role = match m.get("role").and_then(Value::as_str) {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ => continue,
        };
        let text = m
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if text.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut() {
            if last.get("role").and_then(Value::as_str) == Some(role) {
                if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                    arr.push(json!({ "type": "text", "text": text }));
                    continue;
                }
            }
        }
        out.push(json!({
            "role": role,
            "content": [{ "type": "text", "text": text }],
        }));
    }
    out
}

/// 从上游消息里取出纯文本。content 既可能是 block 数组，也可能是裸字符串。
pub fn extract_user_text(msg: &Value) -> String {
    match msg.pointer("/message/content") {
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    b.get("text").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// 一次 fork 的形态。
///
/// `run_subagent` 的骨架被**两个调用方**共用（`Agent` 工具派出的子代理、每 N 轮一次的
/// 后台复盘），差异全在这几个字段里。做成结构体而不是继续加形参：这两条路径一共有
/// 八个不同的值，全塞进形参表就成了「十三个位置参数、其中四个是 bool」的调用。
pub struct ForkSpec<'a> {
    /// 归因 id（子代理 `task-1`…；复盘 `review-1`…），也进错误/收口文案
    pub(crate) task_id: &'a str,
    /// 系统提示词：调用方在启动时拼一次，同一种 fork 之间**逐字节相同**
    pub(crate) system: &'a str,
    /// 工具集（子代理 = `subagent_tool_defs()`；复盘 = 白名单子集）
    pub(crate) defs: &'a [Value],
    pub(crate) skills: &'a [skills::Skill],
    pub(crate) ask_permission: bool,
    pub(crate) max_rounds: usize,
    /// 软收口轮数（CMD-084 P0-1）：到这一轮注入一次「开始收口」提示。
    /// `explore` 默认 6，实现类默认 10；复盘 fork 沿用倒数第二轮（`max_rounds - 1`）。
    pub(crate) soft_rounds: usize,
    /// 本次 fork 的思考档（`None` = 跟随 `cfg.thinking`）。
    /// `Agent` 的 `explore` 角色会传降级后的档位（只读审计不烧满预算）。
    pub(crate) thinking: Option<Thinking>,
    pub(crate) budget_tokens: u64,
    /// 是否回前端 `task_progress`。子代理**要**（用户在等它）；后台复盘**不要** ——
    /// 它在提问之间跑，而前端收到这个事件只会把状态栏改成「子任务运行中」且**没有**
    /// 恢复的时机（`task_done` 前端不处理），复盘结束时状态栏就停在错的文案上。
    pub(crate) emit_progress: bool,
    /// 是否把子代理的**内部过程**（思考 / 文本 / 工具调用与结果）按 `task_event` 事件转发到前端。
    ///
    /// **`Agent` 工具调用（`run_agent_tool`）与 fork 技能（`run_forked_skill`）为 `true`**，
    /// **后台复盘（`run_review_fork`）为 `false`**。这是「静默不变量」的**唯一判据**：`false` 时
    /// `run_subagent` 连转发器都不构造，一个 `task_event` 都不发（复盘是无人值守的静默 fork）。
    /// 取值由调用方经具名常量给出（`AGENT_EMIT_SUBTASK` / `FORK_SKILL_EMIT_SUBTASK` /
    /// `REVIEW_EMIT_SUBTASK`），便于单测钉住「谁转发、谁静默」。
    ///
    /// 与 `emit_progress` **不是同一个概念**，故不合并：fork 技能的 `emit_progress` 是 `true`
    /// （进度要回前端），其内部过程现在**也**转发（进前端保留的 `.subtask-panel` 行）；后台复盘
    /// 两者都是 `false`。两个判据若合成一份就会走偏。
    pub(crate) emit_subtask: bool,
    /// 多代理通信（A13，2026-10-05）：`Some(描述)` = 把这次 fork 登记进 peer 登记处
    /// （同批兄弟可 `ListPeers` 看到它、`SendMessage` 投给它）；`None` = 不登记。
    /// 前台子代理（`Agent` / fork 技能）传 `Some`，**后台复盘传 `None`** —— 它在提问
    /// 之间单独跑、没有兄弟，也不该出现在别人的列表里。
    pub(crate) peer: Option<&'a str>,
    /// 用量记进哪本账（2026-10-27，§待办 3-16 P2-8）。
    ///
    /// 子代理（`Agent` / fork 技能）与**后台复盘**烧的是同一张卡，但回答的是两个问题：
    /// 返回 `Err("已被用户终止")`。前台两条路径传 `None`（它们的生命周期就是工具调用本身。
    /// 用户要停就停整个回合）。*为什么不。`&'a AtomicBool`**：标志的持有者是后台线程
    /// 自己，借用会把它和 `spec` 的生命周期绑死。
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    /// 并进 `task_progress` 的附加字段（CMD-051 专职子代理）。
    ///
    /// `Agent` 工具会传 `tool_use_id` / `agent_name` / `role` / `reused` / `custom_prompt` /
    /// `allowed_tools` 六件，让前端能把每一条进度挂到**那次 `Agent` 调用**上并按专职名字显示；
    /// fork 技能与后台复盘传 `Value::Null`（`with_meta` 见到非对象就什么都不加 ⇒ 事件形状
    /// 与改造前逐字节一致）。
    pub(crate) event_meta: Value,
    /// 用量记进哪本账（2026-10-27，§待。3-16 P2-8）。
    ///
    /// 子代理（`Agent` / fork 技能）与**后台复盘**烧的是同一张卡，但回答的是两个问题：
    /// 「钱花在探索上还是收口上」。此前两者混在一条日志里，实验复盘时无法归因
    /// （见 `cache-hit-experiment.md` §6.4 第 9 条）。
    pub(crate) usage: UsageKind,
}

/// fork 的用量归属。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// `Agent` 工具 / fork 技能：用户看得见的那种「派出去干活」。
    Subagent,
    /// 提问之间的后台复盘 fork：无人值守，只写长期记忆。
    Review,
}

/// 子代理退出时把 peer 摘掉（RAII）。`thread::scope` 的 `join()` 会吞掉 worker panic ⇒
/// 手写注销会留下僵尸 peer，之后 `SendMessage` 就一直往一个没人读的收件箱里投。
pub struct PeerReg(pub(crate) String);

impl Drop for PeerReg {
    fn drop(&mut self) {
        peers::bus().unregister(&self.0);
    }
}

// ── Batch V4-1：In-Turn Thinking Continuity ─────────────────────────────
//
// Anthropic interleaved thinking / DeepSeek reasoning_content must be replayed
// across tool rounds *within* one user turn; completed turns drop it so long
// multi-turn sessions do not bloat. A 400 complaining about thinking in history
// marks the endpoint no-replay for this process and strips history on retry.

pub static NO_THINKING_REPLAY_ENDPOINTS: OnceLock<Mutex<std::collections::HashSet<String>>> =
    OnceLock::new();

pub fn thinking_replay_registry() -> &'static Mutex<std::collections::HashSet<String>> {
    NO_THINKING_REPLAY_ENDPOINTS.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

pub fn thinking_endpoint_key(endpoint: &str) -> String {
    endpoint.trim().trim_end_matches('/').to_ascii_lowercase()
}

pub fn endpoint_thinking_replay_allowed(endpoint: &str) -> bool {
    thinking_replay_registry()
        .lock()
        .map(|set| !set.contains(&thinking_endpoint_key(endpoint)))
        .unwrap_or(true)
}

pub fn mark_endpoint_no_thinking_replay(endpoint: &str) {
    if let Ok(mut set) = thinking_replay_registry().lock() {
        set.insert(thinking_endpoint_key(endpoint));
    }
}

pub fn is_thinking_block(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking")
    ) || block
        .get("reasoning_content")
        .and_then(Value::as_str)
        .is_some()
}

/// Strip `thinking` blocks and `reasoning_content` fields from assistant messages.
pub fn strip_thinking_from_history(history: &mut [Value]) -> usize {
    let mut stripped = 0usize;
    for msg in history.iter_mut() {
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(obj) = msg.as_object_mut() else { continue };
        if obj.remove("reasoning_content").is_some() {
            stripped += 1;
        }
        if let Some(Value::Array(blocks)) = obj.get_mut("content") {
            let before = blocks.len();
            blocks.retain(|b| !is_thinking_block(b));
            stripped += before - blocks.len();
        }
    }
    stripped
}

pub fn assistant_message_is_empty(msg: &Value) -> bool {
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return false;
    }
    if msg.get("reasoning_content").is_some() {
        return false;
    }
    match msg.get("content") {
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::String(s)) => s.trim().is_empty(),
        None | Some(Value::Null) => true,
        _ => false,
    }
}

pub fn is_real_user_turn_start(msg: &Value) -> bool {
    if msg.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    match msg.get("content") {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(blocks)) => blocks.iter().any(|b| {
            !matches!(
                b.get("type").and_then(Value::as_str),
                Some("tool_result")
            )
        }),
        _ => false,
    }
}

pub fn drop_empty_assistant_prefix(history: &mut Vec<Value>, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let mut prefix: Vec<Value> = history.drain(..len).collect();
    let before = prefix.len();
    prefix.retain(|m| !assistant_message_is_empty(m));
    let removed = before - prefix.len();
    prefix.append(history);
    *history = prefix;
    removed
}

/// Strip thinking from completed prior turns while keeping the active (last real
/// user) turn intact.
pub fn strip_completed_turn_thinking(history: &mut Vec<Value>) -> usize {
    let active_start = history
        .iter()
        .rposition(|m| is_real_user_turn_start(m))
        .unwrap_or(history.len());
    let stripped = strip_thinking_from_history(&mut history[..active_start]);
    stripped + drop_empty_assistant_prefix(history, active_start)
}

/// Strip all thinking blocks from history (used at new user turn and 400 fallback).
pub fn strip_all_thinking_from_history(history: &mut Vec<Value>) -> usize {
    let stripped = strip_thinking_from_history(history);
    let before = history.len();
    history.retain(|m| !assistant_message_is_empty(m));
    stripped + (before - history.len())
}

pub fn history_has_thinking(history: &[Value]) -> bool {
    history.iter().any(|msg| {
        msg.get("role").and_then(Value::as_str) == Some("assistant")
            && (msg
                .get("reasoning_content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
                || msg
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| blocks.iter().any(is_thinking_block)))
    })
}

pub fn thinking_replay_related_error(detail: &str) -> bool {
    let d = detail.to_ascii_lowercase();
    d.contains("signature")
        || d.contains("reasoning_content")
        || (d.contains("thinking")
            && (d.contains("message")
                || d.contains("history")
                || d.contains("block")
                || d.contains("previous")
                || d.contains("assistant")
                || d.contains("content")
                || d.contains("tool")))
}

// ── 只读漂移阶梯提醒（V2）──────────────────────────────────────────────
// 第 10 轮轻提醒（stage 0→1）：把剩余查询合并成单轮并行只读调用，已定位就落盘；
// 第 16 轮强提醒（stage 1→2）：逼近第 20 轮软天花板，下一轮必须动手改或回报阻塞。
// 任一写类工具成功（`round_wrote`）⇒ 阶段复位为 0。
pub const READ_ONLY_NUDGE_LIGHT_ROUNDS: usize = 10;

/// 强提醒阈值：落在旧「第 15 轮收敛提醒」之后一轮（`READ_ONLY_NUDGE_ROUNDS + 1` = 第 16 轮）。
pub const READ_ONLY_NUDGE_STRONG_ROUNDS: usize = READ_ONLY_NUDGE_ROUNDS + 1;

/// 第 10 轮轻提醒文案（`{rounds}` 换成真实轮数）。
pub const READ_ONLY_NUDGE_LIGHT_HINT: &str = "[收敛提醒] 已连续 {rounds} 轮只读探索且尚未修改\
任何文件。请把剩余查询合并成单轮并行 Read/Grep（单次读 400-800 行），已定位就立刻开始 \
Edit / ApplyPatch 落盘第一处改动。";
