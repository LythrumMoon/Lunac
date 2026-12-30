// core-agent/src/compaction/pet.rs
//
// Track 3.2：`LUNAC_PET_SLOT=1` 桌宠槽专属滚动压缩（16k–24k 水位）。
//
// 与主 AI 的 `compact_history` **完全分开**：桌宠槽的上下文是「手动聊天 + 大量瞬时
// 感知噪音（主动看屏 / 触摸 / 心跳增量）」，价值密度与主 AI 的长任务完全不同 ——
// 主 AI 那套按大窗口算的 0.72 / 0.78 / 0.88 水位在桌宠的 16k–24k 小窗口里永远
// 触发不到，于是瞬时噪音直接把桌宠槽顶爆。这里按 **绝对 token 水位**滚动压缩，
// 且只在 `LUNAC_PET_SLOT=1` 时被调用（主 AI 会话一个字节都不受影响）。
//
// 三级策略（按序执行，能用轻的就不用重的）：
//   ① 丢弃过旧的**瞬时感知轮次**（只留最近 1–2 轮，连同它们的助手回复）；
//   ② 最近 8 轮**手动对话**原文保护不动；
//   ③ 仍超线 ⇒ 把 8 轮之前的较早手动对话折叠进历史前部那条幂等的
//      `[近期剧情摘要]`（≤ 400 字；已有旧摘要就地合并更新，绝不堆叠多条）。
//   最后一道保险：仍超**硬**水位（24k）时按单条正文封顶（保留头尾），保证回落到
//   16k–24k 以内，而不丢任何一轮被保护的手动对话。

use super::*;

/// 桌宠槽环境变量（宿主 `apply_slot_env` 给 `SLOT_PET` 设 `1`）。
#[cfg(test)]
pub(crate) const PET_SLOT_ENV: &str = "LUNAC_PET_SLOT";

/// 软水位：超过即触发滚动压缩。
pub(crate) const PET_SOFT_TOKENS: u64 = 16_000;

/// 硬水位：超过即升级处置（只留 1 轮瞬时感知，并对单条正文封顶）。
pub(crate) const PET_HARD_TOKENS: u64 = 24_000;

/// 软水位下保留的最近瞬时感知轮数。
pub(crate) const PET_KEEP_RECENT_TRANSIENT: usize = 2;

/// 硬水位下保留的最近瞬时感知轮数。
pub(crate) const PET_HARD_KEEP_RECENT_TRANSIENT: usize = 1;

/// 手动对话轮次保护的原文轮数（8 轮之前才允许折叠进剧情摘要）。
pub(crate) const PET_KEEP_MANUAL_ROUNDS: usize = 8;

/// 幂等剧情摘要上限（字符，含换行）。
pub(crate) const PET_STORY_SUMMARY_MAX_CHARS: usize = 400;

/// 幂等剧情摘要的固定表头（识别「已有旧摘要」的唯一判据）。
pub(crate) const PET_STORY_SUMMARY_HEADER: &str = "[近期剧情摘要]";

/// 瞬时感知噪音特征：主动看屏 / 触摸 / 心跳增量 / 事件注入。
pub(crate) const PET_TRANSIENT_MARKERS: &[&str] = &[
    "[DELTA]",
    "[SKIP]",
    "[桌宠主动看屏]",
    "[桌宠触摸]",
    "你正在实时陪伴用户",
    "事件类型:",
];

/// 最后一道保险：仍超硬水位时，单条正文的字符上限（保留头尾，不丢整轮）。
pub(crate) const PET_MESSAGE_CHAR_CAP: usize = 1_200;

/// `LUNAC_PET_SLOT` 判据（纯函数，便于单测）。
#[cfg(test)]
pub(crate) fn pet_slot_requested(raw: Option<&str>) -> bool {
    raw.map(log::is_truthy).unwrap_or(false)
}

/// 当前进程是不是桌宠槽（口径与 `crate::pet_slot_enabled` 一致：`LUNAC_PET_SLOT=1`
/// 且不是子代理）。
///
/// 不在这里再包一层同名函数 —— 那会与 `crate::pet_slot_enabled` 在 glob 导入下
/// 撞名（E0659），调用方直接写 `crate::pet_slot_enabled()`。

/// 桌宠滚动压缩的处置结果（供调用方修正回滚锚点 / 落日志）。
#[derive(Clone, Debug, Default)]
pub(crate) struct PetCompactOutcome {
    pub(crate) tokens_before: u64,
    pub(crate) tokens_after: u64,
    /// 丢弃的瞬时感知**轮数**。
    pub(crate) dropped_transient_rounds: usize,
    /// 丢掉的消息**条数**（瞬时轮 + 折叠掉的旧手动轮）。
    pub(crate) dropped_messages: usize,
    /// 折叠进剧情摘要的旧手动对话**轮数**。
    pub(crate) folded_manual_rounds: usize,
    /// 硬水位封顶时被截断正文的消息条数。
    pub(crate) trimmed_messages: usize,
    /// 已有 `[近期剧情摘要]` 就地合并更新。
    pub(crate) summary_updated: bool,
    /// 新插了一条 `[近期剧情摘要]`。
    pub(crate) summary_inserted: bool,
    /// 当前历史里摘要消息的下标（没有摘要时为 0）。
    pub(crate) summary_at: usize,
    /// 被移除消息的**原始**下标（升序），供调用方修正回滚锚点。
    pub(crate) removed: Vec<usize>,
    /// 摘要新插时的落点（历史下标）。
    pub(crate) inserted_at: usize,
}

impl PetCompactOutcome {
    /// 这次滚动压缩有没有真的改动历史。
    pub(crate) fn moved(&self) -> bool {
        self.dropped_messages > 0 || self.folded_manual_rounds > 0 || self.trimmed_messages > 0
    }
}

/// 修正回滚锚点（与 `adjust_rollback_anchor` 同口径，只是数据源是桌宠结果）：
/// ① 被移除的消息里落在 `base` 之前的部分要从锚点里减掉；② 新插入的摘要若落在
/// 锚点之前（或正好在锚点上），锚点后移一条。
pub(crate) fn adjust_pet_rollback_anchor(base: usize, out: &PetCompactOutcome) -> usize {
    let removed_before = out.removed.iter().filter(|i| **i < base).count();
    let anchor = base.saturating_sub(removed_before);
    anchor + usize::from(out.summary_inserted && out.inserted_at <= anchor)
}

// ── 文本 / 消息小工具 ────────────────────────────────────────────────

/// 一条消息里模型真读到的文本（正文 + 工具内容）。
fn message_text(msg: &Value) -> String {
    if let Some(text) = msg.get("content").and_then(Value::as_str) {
        return text.to_string();
    }
    let mut out = String::new();
    if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
        for block in blocks {
            for key in ["text", "content"] {
                if let Some(text) = block.get(key).and_then(Value::as_str) {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// 一条 user 消息是不是「新的一轮」的开头（`tool_result` 消息不是）。
fn is_round_start(msg: &Value) -> bool {
    msg.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(msg)
}

/// 瞬时感知噪音消息（主动看屏 / 触摸 / 心跳增量 / 事件注入）。
pub(crate) fn is_pet_transient_message(msg: &Value) -> bool {
    let text = message_text(msg);
    PET_TRANSIENT_MARKERS.iter().any(|m| text.contains(m))
}

/// 幂等剧情摘要消息（已在历史里时它是摘要，不算「手动对话轮」）。
pub(crate) fn is_pet_story_summary_message(msg: &Value) -> bool {
    message_text(msg)
        .trim_start()
        .starts_with(PET_STORY_SUMMARY_HEADER)
}

/// 整段历史的 CJK 感知体积（token）。
pub(crate) fn pet_history_tokens(history: &[Value]) -> u64 {
    history
        .iter()
        .map(|m| message_volume(m).tokens())
        .fold(0u64, u64::saturating_add)
}

/// 折行 / 连续空白压成单空格（摘要行要好读、也要省字数）。
fn compact_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按字符数封顶：超长时保留**头部**并加省略号。
fn head_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// 按字符数封顶：超长时保留**尾部**（摘要超长时丢最旧的，留最新的）。
fn tail_chars(text: &str, max: usize) -> String {
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let skip = total - max;
    text.chars().skip(skip).collect()
}

/// 头尾都留的截断（单条正文封顶用）：2/3 头 + 1/3 尾，中间标记已截断。
fn head_tail_chars(text: &str, max: usize) -> String {
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let head = max * 2 / 3;
    let tail = max.saturating_sub(head);
    let head_text: String = text.chars().take(head).collect();
    let tail_text: String = text
        .chars()
        .skip(total.saturating_sub(tail))
        .collect();
    format!("{head_text}\n…（已截断）…\n{tail_text}")
}

// ── 轮次切分 ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
struct PetRound {
    start: usize,
    /** 开区间右端（不含）。 */
    end: usize,
    transient: bool,
    summary: bool,
}

/// 把 `fixed` 之后的历史切成「轮次」：每条 user 文本消息开一轮，直到下一条 user
/// 文本消息为止（助手回复 / 工具结果都算在同一轮里）。
fn pet_rounds(history: &[Value], fixed: usize) -> Vec<PetRound> {
    let mut rounds: Vec<PetRound> = Vec::new();
    let mut i = fixed.min(history.len());
    while i < history.len() {
        if !is_round_start(&history[i]) {
            // 固定前缀之后的孤儿消息（上一轮残留的助手 / 工具消息）并入上一轮。
            if let Some(last) = rounds.last_mut() {
                last.end = i + 1;
            } else {
                rounds.push(PetRound {
                    start: i,
                    end: i + 1,
                    transient: false,
                    summary: false,
                });
            }
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < history.len() && !is_round_start(&history[end]) {
            end += 1;
        }
        let transient = is_pet_transient_message(&history[i]);
        let summary = !transient && is_pet_story_summary_message(&history[i]);
        rounds.push(PetRound {
            start: i,
            end,
            transient,
            summary,
        });
        i = end;
    }
    rounds
}

// ── 剧情摘要（幂等）─────────────────────────────────────────────────

/// 一轮手动对话 → 摘要里的一行（用户说了什么 → 助手回了什么）。
fn story_line(round: &[Value]) -> String {
    let user = round
        .iter()
        .find(|m| is_round_start(m))
        .map(message_text)
        .unwrap_or_default();
    let assistant = round
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .map(message_text)
        .collect::<Vec<_>>()
        .join(" ");
    let user = compact_ws(&user);
    let assistant = compact_ws(&assistant);
    let u = if user.is_empty() {
        String::new()
    } else {
        head_chars(&user, 60)
    };
    let a = if assistant.is_empty() {
        String::new()
    } else {
        head_chars(&assistant, 40)
    };
    match (u.is_empty(), a.is_empty()) {
        (false, false) => format!("- 用户：{u} → 助手：{a}"),
        (false, true) => format!("- 用户：{u}"),
        (true, false) => format!("- 助手：{a}"),
        (true, true) => String::new(),
    }
}

/// 从一条摘要消息的正文里取出「表头之后」的那段（没有表头就当全是正文）。
fn story_summary_body(text: &str) -> String {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix(PET_STORY_SUMMARY_HEADER)
        .unwrap_or(trimmed);
    rest.trim().to_string()
}

/// 合并旧摘要正文 + 本次折叠进来的新行，**总长 ≤ 400 字**；超长时丢最旧的行。
fn merge_story_body(existing: &str, new_lines: &[String]) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    for line in new_lines {
        if !line.trim().is_empty() {
            lines.push(line.trim().to_string());
        }
    }
    let joined = lines.join("\n");
    if joined.chars().count() <= PET_STORY_SUMMARY_MAX_CHARS {
        return joined;
    }
    // 超长 ⇒ 从最新的一行往前装，装满为止（丢掉最旧的剧情）。
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0usize;
    for line in lines.iter().rev() {
        let cost = line.chars().count() + usize::from(!kept.is_empty());
        if used + cost > PET_STORY_SUMMARY_MAX_CHARS {
            break;
        }
        used += cost;
        kept.push(line.clone());
    }
    if kept.is_empty() {
        // 单行本身就超长 ⇒ 取尾部（最新的部分）。
        return tail_chars(&joined, PET_STORY_SUMMARY_MAX_CHARS);
    }
    kept.reverse();
    kept.join("\n")
}

/// 把一条消息的正文整体替换成 `text`（保留它原来的 role 与块结构）。
fn set_message_text(msg: &mut Value, text: &str) {
    match msg.get("content") {
        Some(Value::String(_)) => {
            msg["content"] = json!(text);
        }
        Some(Value::Array(_)) => {
            let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
                return;
            };
            let mut replaced = false;
            for block in blocks.iter_mut() {
                if block.get("type").and_then(Value::as_str) == Some("text") {
                    block["text"] = json!(text);
                    replaced = true;
                    break;
                }
            }
            if !replaced {
                blocks.insert(0, json!({ "type": "text", "text": text }));
            }
        }
        _ => {
            msg["content"] = json!([{ "type": "text", "text": text }]);
        }
    }
}

/// 单条消息正文超长时头尾保留、中间截断（返回是否改过）。
fn trim_message_text(msg: &mut Value, max: usize) -> bool {
    if let Some(s) = msg.get("content").and_then(Value::as_str).map(str::to_string) {
        if s.chars().count() > max {
            msg["content"] = json!(head_tail_chars(&s, max));
            return true;
        }
        return false;
    }
    let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for block in blocks.iter_mut() {
        for key in ["text", "content"] {
            let Some(s) = block.get(key).and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            if s.chars().count() > max {
                block[key] = json!(head_tail_chars(&s, max));
                changed = true;
            }
        }
    }
    changed
}

// ── 主入口 ──────────────────────────────────────────────────────────

/// 桌宠槽滚动压缩：按 16k–24k 水位跑 ① 丢弃旧瞬时 ② 保护最近 8 轮手动 ③ 折叠剧情摘要。
pub(crate) fn pet_compact_history(history: &mut Vec<Value>) -> PetCompactOutcome {
    pet_compact_history_with_waterlines(history, PET_SOFT_TOKENS, PET_HARD_TOKENS)
}

/// 带显式水位的版本（单测用小水位钉住三级策略的行为，不必造 16k 的夹具）。
pub(crate) fn pet_compact_history_with_waterlines(
    history: &mut Vec<Value>,
    soft_tokens: u64,
    hard_tokens: u64,
) -> PetCompactOutcome {
    let tokens_before = pet_history_tokens(history);
    let mut out = PetCompactOutcome {
        tokens_before,
        tokens_after: tokens_before,
        ..Default::default()
    };
    if history.is_empty() || tokens_before <= soft_tokens {
        return out;
    }

    // 当前下标 → 原始下标（修正回滚锚点要用原始下标）。
    let mut orig_of: Vec<usize> = (0..history.len()).collect();
    let over_hard = tokens_before > hard_tokens;

    // ── 步骤 ①：丢弃过旧的瞬时感知轮次（只留最近 1–2 轮）───────────────
    let fixed = leading_fixed_blocks(history.as_slice());
    let rounds = pet_rounds(history.as_slice(), fixed);
    let keep_transient = if over_hard {
        PET_HARD_KEEP_RECENT_TRANSIENT
    } else {
        PET_KEEP_RECENT_TRANSIENT
    };
    let transient_idx: Vec<usize> = rounds
        .iter()
        .enumerate()
        .filter(|(_, r)| r.transient)
        .map(|(i, _)| i)
        .collect();
    let mut remove = vec![false; history.len()];
    let mut dropped_any = false;
    for ri in transient_idx.iter().rev().skip(keep_transient).copied() {
        let r = rounds[ri];
        for i in r.start..r.end.min(remove.len()) {
            remove[i] = true;
            dropped_any = true;
        }
        out.dropped_transient_rounds += 1;
    }
    if dropped_any {
        remove_marked(history, &mut orig_of, &remove, &mut out);
    }

    // ── 步骤 ② + ③：保护最近 8 轮手动对话，更早的折叠进幂等剧情摘要 ───
    let tokens_mid = pet_history_tokens(history);
    if tokens_mid > soft_tokens {
        let fixed = leading_fixed_blocks(history.as_slice());
        let rounds = pet_rounds(history.as_slice(), fixed);
        let manual: Vec<PetRound> = rounds
            .iter()
            .copied()
            .filter(|r| !r.transient && !r.summary)
            .collect();
        // 最近 `PET_KEEP_MANUAL_ROUNDS` 轮**原文**保护；更早的才是折叠对象。
        let fold_count = manual.len().saturating_sub(PET_KEEP_MANUAL_ROUNDS);
        if fold_count > 0 {
            let folding = &manual[..fold_count];
            let summary_pos = rounds
                .iter()
                .copied()
                .find(|r| r.summary)
                .map(|r| r.start);
            let existing_body = summary_pos
                .map(|pos| story_summary_body(&first_text_of(&history[pos])))
                .unwrap_or_default();
            let new_lines: Vec<String> = folding
                .iter()
                .map(|r| story_line(&history[r.start..r.end]))
                .filter(|l| !l.is_empty())
                .collect();
            let body = merge_story_body(&existing_body, &new_lines);
            let text = format!("{PET_STORY_SUMMARY_HEADER}\n{body}");
            // 已有摘要 ⇒ 就地更新（幂等，历史里永远只有这一条）；否则稍后插到历史前部。
            if let Some(pos) = summary_pos {
                set_message_text(&mut history[pos], &text);
                out.summary_updated = true;
            }
            let mut fold_remove = vec![false; history.len()];
            for r in folding {
                for i in r.start..r.end.min(fold_remove.len()) {
                    fold_remove[i] = true;
                }
            }
            out.folded_manual_rounds = fold_count;
            remove_marked(history, &mut orig_of, &fold_remove, &mut out);
            if summary_pos.is_none() {
                // 新摘要落点：固定前缀之后（折叠掉的轮次都在 `fixed` 之后 ⇒ 这里恒有效）。
                let at = fixed.min(history.len());
                history.insert(at, synthetic_user_message(&text));
                out.summary_inserted = true;
                out.inserted_at = at;
                // 插入不改变原始下标集合（它不是从历史里来的消息）。
                orig_of.insert(at, usize::MAX);
            }
        }
    }

    // ── 最后一道保险：仍超**硬**水位 ⇒ 单条正文封顶（保留头尾，不丢整轮）──
    let mut tokens_after = pet_history_tokens(history);
    if tokens_after > hard_tokens {
        for msg in history.iter_mut() {
            if is_pet_story_summary_message(msg) {
                continue;
            }
            if trim_message_text(msg, PET_MESSAGE_CHAR_CAP) {
                out.trimmed_messages += 1;
            }
        }
        tokens_after = pet_history_tokens(history);
    }

    out.dropped_messages = out.removed.len();
    out.summary_at = history
        .iter()
        .position(is_pet_story_summary_message)
        .unwrap_or(0);
    out.tokens_after = tokens_after;
    out
}

/// 按 `remove` 标记从 `history` 里删消息，同时把被删消息的**原始**下标记进 `out`。
fn remove_marked(
    history: &mut Vec<Value>,
    orig_of: &mut Vec<usize>,
    remove: &[bool],
    out: &mut PetCompactOutcome,
) {
    let mut kept: Vec<Value> = Vec::with_capacity(history.len());
    let mut kept_orig: Vec<usize> = Vec::with_capacity(orig_of.len());
    for (i, msg) in history.drain(..).enumerate() {
        if remove.get(i).copied().unwrap_or(false) {
            if let Some(orig) = orig_of.get(i).copied() {
                if orig != usize::MAX {
                    out.removed.push(orig);
                }
            }
            continue;
        }
        kept.push(msg);
        kept_orig.push(orig_of.get(i).copied().unwrap_or(usize::MAX));
    }
    *history = kept;
    *orig_of = kept_orig;
}
