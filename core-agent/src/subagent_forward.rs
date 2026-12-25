//! Subagent internal-process forwarding (moved verbatim out of `lib.rs`).
//! Split Batch 17: pure mechanical move out of `lib.rs`, zero behavior change.
//!
//! Call sites keep using unprefixed names via `use subagent_*::*;` in `lib.rs`.

use super::*;

// ── 子代理内部过程转发（E1，2026-10-16）────────────────────────────
//
// 把子代理**内部**的思考 / 文本 / 工具调用与结果，按发生顺序转成 `task_event` 事件发给前端，
// 让「`Agent` 工具卡」展开后能看到它在干什么（E2 负责渲染，本步只铺数据通道）。
//
// 三条纪律：
//   · **复用既有 `system` 事件通道**（`subtype: "task_event"`），不另开 IPC；块内字段名与主流程
//     的 `assistant` / `user` 事件**逐字对齐**（`message.content[].type` 等），前端解析可尽量复用。
//   · **绝不进主对话**：这些事件只写给前端，`run_subagent` 自己的 history / 主循环的 history
//     一个字都不改 ⇒ 固定前缀缓存不变量不受影响（§规范 6）。
//   · **静默不变量**：转发与否只由 `ForkSpec::emit_subtask` 决定（`Agent` 工具调用与 fork 技能
//     为 `true`；后台复盘为 `false` ⇒ 零事件）。

/// 子代理内部过程转发的**唯一闸门**：`emit_subtask` 为真才构造转发器，否则返回 `None`
/// ⇒ `run_subagent` 既不构造也不发送，一个 `task_event` 都不出（静默不变量）。
pub(crate) fn subtask_forwarder(emit_subtask: bool) -> Option<SubtaskForward> {
    emit_subtask.then(SubtaskForward::new)
}

/// 各调用方的 `ForkSpec::emit_subtask` 策略 —— **单一真相源**，可被单测钉住：
/// `Agent` 工具调用与 fork 技能都转发内部过程；后台复盘保持静默（无人值守的后台过程零事件）。
pub(crate) const AGENT_EMIT_SUBTASK: bool = true;
pub(crate) const FORK_SKILL_EMIT_SUBTASK: bool = true;
pub(crate) const REVIEW_EMIT_SUBTASK: bool = false;

/// 把任意 JSON 值按字符上限收口（内部过程转发的单条上限）。字符串直接 `log::truncate_chars`
/// （带 `…(truncated)` 标记）；对象 / 数组序列化后若超限，退化成**带标记的字符串** —— 宁可
/// 让前端按文本渲染，也不静默丢内容。未超限则原样返回。
pub(crate) fn truncate_json_value(v: Value, max: usize) -> Value {
    match v {
        Value::String(s) => Value::String(log::truncate_chars(&s, max)),
        other => {
            let s = serde_json::to_string(&other).unwrap_or_default();
            if s.chars().count() <= max {
                other
            } else {
                Value::String(log::truncate_chars(&s, max))
            }
        }
    }
}

/// `tool_use` 入参的收口：**保持对象 / 数组结构**，只把超长的字符串叶子截断（带标记）。
///
/// 与 `truncate_json_value`（会把整个对象退化成字符串）**刻意不同**：入参里的 `file_path` /
/// `notebook_path` 之类短字段必须原样活下来，前端（`changedFilePathFromArgs` 走 `JSON.parse`）
/// 才能解析出改动文件、采到回退用的原件快照（E4 需求：子代理改的文件也进「更改文件」且可回退）。
/// 退化成字符串会让 `JSON.parse` 失败 ⇒ 路径丢失 ⇒ 回退不了。
pub(crate) fn truncate_tool_input(v: Value, max: usize) -> Value {
    match v {
        Value::String(s) => Value::String(log::truncate_chars(&s, max)),
        Value::Array(a) => {
            Value::Array(a.into_iter().map(|x| truncate_tool_input(x, max)).collect())
        }
        Value::Object(m) => {
            Value::Object(m.into_iter().map(|(k, x)| (k, truncate_tool_input(x, max))).collect())
        }
        other => other,
    }
}

/// 把子代理内部的一块内容块转成前端可渲染的形态。字段名与主流程同名事件**逐字对齐**：
/// `thinking` / `text` / `tool_use`（`id` / `name` / `input`）/ `tool_result`（`tool_use_id` /
/// `content` / `is_error`）。未知类型原样透传（前端按缺省处理）。
pub(crate) fn forward_content_block(blk: &Value) -> Value {
    match blk.get("type").and_then(Value::as_str).unwrap_or("") {
        "thinking" => json!({
            "type": "thinking",
            "thinking": truncate_json_value(
                blk.get("thinking").cloned().unwrap_or(Value::Null),
                SUBAGENT_EVENT_ITEM_CHARS,
            ),
        }),
        "text" => json!({
            "type": "text",
            "text": truncate_json_value(
                blk.get("text").cloned().unwrap_or(Value::Null),
                SUBAGENT_EVENT_ITEM_CHARS,
            ),
        }),
        "tool_use" => json!({
            "type": "tool_use",
            "id": blk.get("id").cloned().unwrap_or(Value::Null),
            "name": blk.get("name").cloned().unwrap_or(Value::Null),
            // 入参走 `truncate_tool_input`（保结构、只截断超长字符串叶子）：`file_path` 等短字段必须
            // 活下来，前端才能解析出改动文件、采到回退原件（见函数注释）。
            "input": truncate_tool_input(
                blk.get("input").cloned().unwrap_or(Value::Null),
                SUBAGENT_EVENT_ITEM_CHARS,
            ),
        }),
        "tool_result" => {
            let mut out = json!({
                "type": "tool_result",
                "tool_use_id": blk.get("tool_use_id").cloned().unwrap_or(Value::Null),
                "content": truncate_json_value(
                    blk.get("content").cloned().unwrap_or(Value::Null),
                    SUBAGENT_EVENT_ITEM_CHARS,
                ),
            });
            if blk.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                out["is_error"] = json!(true);
            }
            out
        }
        _ => blk.clone(),
    }
}

/// 子代理内部过程转发的**状态机**：单条（`forward_content_block`）+ 整段（`left`）双上限。
///
/// 纯逻辑：`events()` 只算出「要发什么」（不碰 stdout，单测直接钉它），`send()` 才 `emit`。
pub(crate) struct SubtaskForward {
    /// 整段剩余预算（字符）。`SUBAGENT_EVENT_TOTAL_CHARS` 起算，随每条事件的实际体积递减。
    left: usize,
    /// 是否已发过「整段预算用尽」标记（只发一次，避免刷屏）。
    notified: bool,
}

impl SubtaskForward {
    pub(crate) fn new() -> Self {
        Self { left: SUBAGENT_EVENT_TOTAL_CHARS, notified: false }
    }

    /// 算出这条内部消息要 emit 的事件列表（0 / 1 / 2 条），**保序**。事件契约（E2 照此渲染）：
    ///
    /// ```text
    /// {"type":"system","subtype":"task_event","task_id":"task-1",
    ///  "message":{"role":"assistant","content":[ {type:thinking|text|tool_use,…} ]}}
    /// {"type":"system","subtype":"task_event","task_id":"task-1",
    ///  "message":{"role":"user","content":[ {type:tool_result,…} ]}}
    /// ```
    ///
    /// 整段预算用尽后追加一条 `{"type":"system","subtype":"task_event","task_id":…,"truncated":true}`
    /// 且**之后不再出内容事件**（明确标记，不静默丢）。
    pub(crate) fn events(&mut self, task_id: &str, role: &str, content: &[Value]) -> Vec<Value> {
        let mut out = Vec::new();
        if content.is_empty() {
            return out;
        }
        if self.left == 0 {
            if !self.notified {
                self.notified = true;
                out.push(json!({
                    "type": "system", "subtype": "task_event",
                    "task_id": task_id, "truncated": true,
                }));
            }
            return out;
        }
        let blocks: Vec<Value> = content.iter().map(forward_content_block).collect();
        let size = serde_json::to_string(&blocks).map(|s| s.chars().count()).unwrap_or(0);
        if size > self.left {
            // 剩余预算放不下这一。封顶并留标记，不再转发后续内。
            self.left = 0;
            self.notified = true;
            out.push(json!({
                "type": "system", "subtype": "task_event",
                "task_id": task_id, "truncated": true,
            }));
            return out;
        }
        self.left -= size;
        out.push(json!({
            "type": "system", "subtype": "task_event",
            "task_id": task_id,
            "message": { "role": role, "content": blocks },
        }));
        out
    }

    /// 发送出口：把 `events()` 的结果逐条 `emit`（保持顺序）。
    pub(crate) fn send(&mut self, task_id: &str, role: &str, content: &[Value]) {
        for ev in self.events(task_id, role, content) {
            emit(ev);
        }
    }
}

/// `run_subagent` 的产出：最终文本 + 是否「部分报告」。
///
/// `partial = true` 只在两种**撞墙**情形置位：撞轮数上限（`max_rounds`）或撞 token 预算
/// （`budget_tokens`）—— 此时交回的是「做到一半的结论」，不是任务的自然收尾。调用方据此把
/// `task_done` 事件标上 `partial: true` 并在日志里留痕（前端据此提示用户，另见前端任务）。
pub(crate) struct SubagentOutcome {
    pub(crate) text: String,
    pub(crate) partial: bool,
    /// 本轮花掉的加权单位（`subagent_usage_units` 的累计）。
    ///
    /// 只有后台子代理会读它：它活过了发起它的那个回合，日志里必须能回答
    /// 「谁在跑 / 烧了多少」（§待办 3-28.7 的验收口径）。前台路径不看（`..` 解构）。
    pub(crate) spent: u64,
    /// 本轮的完整子代理 history（含接上的旧会话、本轮提问与最终报告）。
    ///
    /// 目前只有一个消费者：`run_agent_tool` 把它追加成「角色常驻」的一条回合
    /// （见 `subagent_session`）。其余调用方（fork 技能 / 后台复盘）不看它。
    pub(crate) history: Vec<Value>,
}

/// 撞墙上限的**日志单一真相源**：带齐 `task_id` + 撞的是哪种上限（`rounds` / `tokens`）
/// + 已花费的 token 与轮次。
///
/// 抽成纯函数是为了让「撞墙必留日志」这条可被单测钉住（轮数与 token 两条路径共用同一份措辞）。
pub(crate) fn subagent_wall_note(task_id: &str, wall: &str, limit: u64, round: usize, spent: u64) -> String {
    format!(
        "子代理 {task_id} 撞 {wall} 上限（limit={limit}，第 {round} 轮，已花 {spent} 加权单位），交回部分报告"
    )
}

/// 收口提示的注入时机：**恰在倒数第二轮**（`round == max_rounds - 1`）注入一次。
///
/// 抽成纯函数便于单测钉住「只在这一轮、只注入一次」；`max_rounds < 2` 时不注入
/// （只有一轮的 fork 没有「最后一轮」可言，注了反而误导）。
pub(crate) fn subagent_wrap_hint_due(round: usize, max_rounds: usize) -> bool {
    max_rounds >= 2 && round + 1 == max_rounds
}

/// 软收口提示的注入时机（CMD-084 P0-1）：**恰在 `soft_rounds` 轮**注入一次。
///
/// 与「硬上限倒数第二轮」分开：软收口是**建议**（explore 6 / 实现类 10），到达后
/// 子代理应开始收口；硬上限（explore 10 / 实现类 15）仍由 `max_rounds` 强制截断。
pub(crate) fn subagent_soft_wrap_due(round: usize, soft_rounds: usize) -> bool {
    soft_rounds >= 2 && round == soft_rounds
}

/// 子代理的起始 history：**旧会话（可选）+ 本轮提问**。
///
/// 原来直接。`truncate_chars` 从尾部砍：三段式报告的最后一段恰。"Not verified"（主线程
/// 最需要的「哪些没验证」），最先被砍掉。这里改成按 `## ` 分段、每段各分一份配额，
/// 子代理的起始 history：**旧会话（可选）+ 本轮提问**。
pub(crate) fn clip_report(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    let is_heading = |line: &str| line.trim_start().starts_with("## ");
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| is_heading(line))
        .map(|(index, _)| index)
        .collect();
    if starts.is_empty() {
        // 没有小标。「保头」就是原先的行为（带 `…` 标记）。
        return crate::log::truncate_chars(text, max);
    }
    // 。= 前言（可选）+ 每个 `## ` 起一段。
    let mut segments: Vec<(usize, usize)> = Vec::new();
    if starts[0] > 0 {
        segments.push((0, starts[0]));
    }
    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(lines.len());
        segments.push((*start, end));
    }
    let note = "\n\n…[report truncated; every section head kept]";
    let note_len = note.chars().count();
    let headings: usize = segments
        .iter()
        .map(|(start, _)| {
            if is_heading(lines[*start]) {
                lines[*start].chars().count() + 1
            } else {
                0
            }
        })
        .sum();
    let quota = max.saturating_sub(note_len + headings) / segments.len().max(1);

    let mut out = String::new();
    for (start, end) in segments {
        let block = &lines[start..end];
        let Some(first) = block.first() else { continue };
        let heading = is_heading(first);
        if heading {
            out.push_str(first);
            out.push('\n');
        }
        let body_start = usize::from(heading);
        let mut used = 0usize;
        for line in &block[body_start..] {
            let remain = quota.saturating_sub(used);
            if remain == 0 {
                break;
            }
            let len = line.chars().count();
            if len < remain {
                out.push_str(line);
                out.push('\n');
                used += len + 1;
            } else {
                // 单行就超过本段配额（长段。/ 单行 JSON）：保留开头，别整段丢掉。
                let head: String = line.chars().take(remain.saturating_sub(1)).collect();
                out.push_str(&head);
                out.push('…');
                out.push('\n');
                break;
            }
        }
    }
    out.push_str(note);
    out
}

/// 子代理的起始 history：**旧会话（可选）+ 本轮提问**。
///
/// 抽成纯函数是为了让「常驻会话怎么接上去」可被单测钉住：旧消息必须**原样前置**、
/// 本轮提问必须恰好是最后一条 —— 顺序错了子代理会把上一轮的报告当成本轮的答案。
pub(crate) fn subagent_seed_history(resumed: &[Value], prompt: &str) -> Vec<Value> {
    let mut history: Vec<Value> = Vec::with_capacity(resumed.len() + 1);
    history.extend_from_slice(resumed);
    history.push(json!({
        "role": "user",
        "content": [{ "type": "text", "text": prompt }],
    }));
    history
}
