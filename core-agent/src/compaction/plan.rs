// core-agent/src/compaction/plan.rs
//
// 保留尾部、可丢窗口、压缩估算与合成消息置顶。

use super::*;

/// 压缩时尾部保留多少条（按 token 预算从新到旧累加；2026-11-15 替代固定条数）。
///
/// 口径见 `COMPACT_TAIL_TOKENS_RATIO`：累加到最后一条超出预算就停，但不少于
/// `COMPACT_KEEP_MIN` 条、不多于 `COMPACT_KEEP_TAIL` 条。短消息（以及全部单测里
/// 构造的消息）累加不到预算 ⇒ 结果恒为 `COMPACT_KEEP_TAIL`，与改造前逐字节一致。
pub(crate) fn compact_keep_tail(history: &[Value]) -> usize {
    if history.is_empty() {
        return 0;
    }
    let budget = (max_context_tokens() as f64 * COMPACT_TAIL_TOKENS_RATIO) as u64;
    let mut chars = 0usize;
    let mut kept = 0usize;
    for msg in history.iter().rev().take(COMPACT_KEEP_TAIL) {
        chars += message_chars(msg);
        kept += 1;
        let tokens = (chars / APPEND_ONLY_CHARS_PER_TOKEN) as u64;
        if kept >= COMPACT_KEEP_MIN && tokens >= budget {
            break;
        }
    }
    kept.max(COMPACT_KEEP_MIN).min(history.len())
}

/// CMD-069：摘要压缩的**只读预检** —— 在不改 history 的前提下算出这次能丢多少。
///
/// 返回 `(可丢条数, 可丢正文的渲染字符数)`。判据与 `compact_history` 的
/// `Summarize` 分支同口径（同样的 `head` / `tail_keep` / 层感知边界 / 确定性护栏），
/// 只是不 `drain`、不落护栏日志。字符数用 `render_dropped_for_summary` 量 ——
/// 那正是摘要模型实际会读到的内容上限，封顶 48k 不影响「够不够 8k」的结论。
pub(crate) fn droppable_summary_window(history: &[Value]) -> (usize, usize) {
    let tail_keep = compact_keep_tail(history);
    let anchor = leading_fixed_blocks(history);
    let head = if history
        .get(anchor)
        .map(|m| {
            m.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(m)
        })
        .unwrap_or(false)
    {
        anchor + 1
    } else {
        anchor
    };
    if head >= history.len() {
        return (0, 0);
    }
    let mut cut = history.len().saturating_sub(tail_keep).max(head);
    // 不能以 tool_result 开头（它必须紧跟对应的 tool_use）—— 与 `compact_history` 一致。
    while cut < history.len() && is_tool_result_msg(&history[cut]) {
        cut += 1;
    }
    // 2026-12-06（实测根因修复）：`Summarize` 预检**不再**走 `layer_aware_drop_cut`！
    // 2026-12-05 一手日志证实：多轮会话只要前期出现第 2 条用户消息（L1）或任意一次工具报错（L4），
    // `layer_aware_drop_cut` 就会把 `cut` 永久钉死在 `head + 1`，导致 237 条消息 / 116k token 的
    // 会话连续 60+ 次报「可丢 1 条」而死锁在高水位。摘要压缩本身已通过 9 段结构化摘要
    // （`## Goal` / `## Instructions` / `## Attempts and failures`）+ `pinned_user_contract` +
    // `conclusions::extract_from_dropped` + `mind.db` 归档完整保留 L1/L4，无需靠不准丢原消息来保。
    let Some(window) = history.get(head..cut) else {
        return (0, 0);
    };
    (window.len(), render_dropped_for_summary(window).chars().count())
}

/// CMD-069：这次摘要压缩值不值得做（**在 drain 之前**判）。
///
/// 只丢几条消息时摘要压缩是纯亏：它改写前缀 ⇒ 整个 prompt 缓存作废，而省下的
/// token 还不够重发一次前缀。因此正常水位下要求同时满足「>= 6 条」与
/// 「渲染后 >= `SUMMARY_MIN_INPUT_CHARS`」；只有到紧急水位 `DROP_RATIO` 才放宽
/// （那时不压可能直接 400，安全性优先）。
///
/// CMD-131B：加了一档**高水位覆盖**。三档从上到下判：
///   1. `ratio >= DROP_RATIO`（0.95）—— 紧急线，无条件压，不压就是 400；
///   2. `ratio >= HIGH_WATERLINE_RATIO`（0.90）且过了噪音地板（4 条 / 1500 字）
///      —— 压。理由是实测死锁：0.90 以上还继续算计「省一次调用」毫无意义，
///      因为水位不会自己降回去，每一轮都要重发同样大的前缀；
///   3. 其余 —— 回到 CMD-069 的算计（6 条 且 5000 字）。
pub(crate) fn summary_compaction_worthwhile(
    droppable_msgs: usize,
    rendered_chars: usize,
    ratio: f64,
) -> bool {
    if ratio >= DROP_RATIO {
        return true;
    }
    let above_noise_floor = droppable_msgs >= SUMMARY_MIN_DROP_FLOOR_MSGS
        && rendered_chars >= SUMMARY_MIN_DROP_FLOOR_CHARS;
    if ratio >= HIGH_WATERLINE_RATIO && above_noise_floor {
        return true;
    }
    droppable_msgs >= SUMMARY_MIN_SUMMARY_DROPPED_MSGS
        && rendered_chars >= SUMMARY_MIN_INPUT_CHARS
}

/// 压缩之后的 `last_input` 保守估计（2026-11-15 引入；原先固定写 0）。
///
/// 0 的语义是「体积未知」，`should_budget_compact` 把未知当成「不宽敞」，会导致
/// 刚压完又压一次。这里按「实测体积 − 省下文本的保守 token 估计」估一个下界：
/// ASCII 4 字符/token、CJK 2 字符/token（[`TextVolume::tokens`]）。
/// **宁可高估剩余体积**（高估只会更早再压，不会撞 400）。
pub(crate) fn compaction_estimate(measured: u64, freed: TextVolume) -> u64 {
    measured.saturating_sub(freed.tokens())
}

/// 压缩之后估计体积（含**新注入**的摘要 / 结论 / 指针块）。
///
/// `last_compact` 的语义是「压缩后还剩多少」，所以必须把 restore 阶段插回去的正文
/// 加回来：只扣省下的会让水位立刻显示已回落，下一轮马上又压一次（CMD-064）。
pub(crate) fn compaction_estimate_with_added(
    measured: u64,
    freed: TextVolume,
    added: TextVolume,
) -> u64 {
    compaction_estimate(measured, freed).saturating_add(added.tokens())
}

/// 压缩之后修正回滚锚点 `base`（CMD-028 P1-24；原来四处各自抄了一遍算术）。
///
/// 三件事，顺序不能换：
///   ① 钉回的合成消息插在**下标 0**，位于 base 之前 ⇒ base 直接加 `pinned`；
///   ② 被丢的区间若整段/部分的在 base **之前**，base 相应减小 —— 但**只减真正落在
///      base 之前的那部分**：`min(dropped, base.saturating_sub(first_dropped))`。
///      原实现无条件 `base - dropped`，于是「本轮自己的消息被丢弃」时锚点被拖到上一轮
///      中间，`finish_error` 的 `truncate(base)` 会切掉不该切的历史（**这就是 `base` 漂移**）；
///   ③ 摘要 / 快照这类由 `restore_after_compaction` 追加的合成消息由调用方另行加（返回条数），
///      不在本函数里。
pub(crate) fn adjust_rollback_anchor(base: usize, out: &CompactOutcome) -> usize {
    let before = match out.first_dropped {
        // 丢弃区间 [first, first+dropped) 里落在 base 之前的那部分
        Some(first) => out.dropped.min(base.saturating_sub(first)),
        None => 0,
    };
    base.saturating_sub(before).saturating_add(out.pinned)
}

/// 一条**纯文本 user 消息**（压缩时钉回历史的合成消息：标记 / 用户要求 / 任务快照）。
///
/// 抽出来是为了让「合成消息的形态」只有一个实现 —— 它与 `tool_use` / `tool_result` 的
/// 配对结构完全解耦，所以不会像「原样保留那条工具消息」那样把配对拆坏（端点硬校验）。
pub(crate) fn synthetic_user_message(text: &str) -> Value {
    json!({ "role": "user", "content": [{ "type": "text", "text": text }] })
}

/// 合成消息落在哪了（决定 `CompactOutcome::pinned`）。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PinTarget {
    /// 并进了那条被保留的开场 user 消息 ⇒ 历史长度不变，`pinned` 必须是 0。
    Merged,
    /// 新插了一条 ⇒ `pinned` 是 1。
    Inserted,
}

/// 把合成文本钉进历史，**不动固定前缀**（CMD-028 P1-24）。
///
/// 见 `compact_history` 里那三条约束：
///   · `idx` 之前的内容（固定上下文块）一条都不许动；
///   · 落点本身若是纯文本 user 消息 ⇒ **并进它**（避免连续两条 user）；
///   · 否则新插一条。
pub(crate) fn pin_insert(history: &mut Vec<Value>, idx: usize, text: &str) -> PinTarget {
    let idx = idx.min(history.len());
    // 落点恰是开场那条 user 文本消息 ⇒ 把合成文本并到它**前面**，消息本身不增不减。
    let mergeable = history.get(idx).map(is_plain_user_text).unwrap_or(false);
    if mergeable {
        let merged = format!("{text}\n\n{}", first_text_of(&history[idx]));
        if let Some(slot) = history[idx].get_mut("content") {
            // content 是块数组（`[{"type":"text","text":…}]`）
            if let Some(arr) = slot.as_array_mut() {
                if let Some(first) = arr.first_mut() {
                    first["text"] = json!(merged);
                    return PinTarget::Merged;
                }
            }
        }
        // content 是裸字符串（兼容端点可能这样回）
        if let Some(s) = history[idx].get("content").and_then(Value::as_str) {
            let merged = format!("{text}\n\n{s}");
            history[idx]["content"] = json!(merged);
            return PinTarget::Merged;
        }
    }
    history.insert(idx, synthetic_user_message(text));
    PinTarget::Inserted
}

/// `m` 是不是「纯文本 user 消息」（可被合并的目标）。
pub(crate) fn is_plain_user_text(m: &Value) -> bool {
    if m.get("role").and_then(Value::as_str) != Some("user") || is_tool_result_msg(m) {
        return false;
    }
    match m.get("content") {
        Some(Value::String(_)) => true,
        Some(Value::Array(blocks)) => blocks.len() == 1
            && blocks[0].get("type").and_then(Value::as_str) == Some("text"),
        _ => false,
    }
}

/// 取一条消息的**第一段文本**（合并时把新文本放在前面）。
pub(crate) fn first_text_of(m: &Value) -> String {
    match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .first()
            .and_then(|b| b.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}
