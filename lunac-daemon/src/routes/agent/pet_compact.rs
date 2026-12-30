//! 桌宠槽位专属的 24k tokens 轻量摘要（Wave 2 · W2-3）。
//!
//! **只对 `slot == "pet"` 生效**，而且只有历史估算超过 [`PET_COMPACT_TOKEN_LIMIT`]
//! （24_000 tokens）时才动手：保留最近 [`PET_COMPACT_KEEP_ROUNDS`]（6）轮原文，
//! 把更早的旧轮次折叠成**一条**简短摘要。
//!
//! 红线：
//!   · 主 AI 的 82% 水位（`core-agent/src/compaction/`）一个字节都不动；
//!   · 其它 slot（`main` / `side`）传进来原样返回 `None`；
//!   · 纯本地字符估算，不调模型 —— 桌宠的对话本来就短，不值得为折叠付一次请求。

use serde_json::{json, Value};

/// 桌宠历史估算超过这个 token 数才折叠。
pub const PET_COMPACT_TOKEN_LIMIT: u64 = 24_000;
/// 保留最近多少轮原文。
pub const PET_COMPACT_KEEP_ROUNDS: usize = 6;
/// 摘要里每一行最多保留的正文长度。
const SUMMARY_LINE_CHARS: usize = 32;
/// 折叠摘要的总字符上限。
const SUMMARY_MAX_CHARS: usize = 600;
/// 摘要消息的开头标记（幂等：重复折叠时先认出旧的摘要）。
pub const PET_SUMMARY_MARKER: &str = "[更早对话摘要]";
/// Track 3.2 · Layer 1：挂进会话级稳定上下文块的「近期剧情摘要」标题。
pub const PET_PLOT_SUMMARY_MARKER: &str = "[近期剧情摘要]";
/// Track 3.2 · Layer 1：`[近期剧情摘要]` 的字符上限（≤ 400 字，按字符计）。
pub const PET_PLOT_SUMMARY_MAX_CHARS: usize = 400;

/// 一次折叠的结果。
#[allow(dead_code)] // `folded` / `before_tokens` / `after_tokens` 供日志与单测断言读取。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PetCompactOutcome {
    /// 折叠后的消息列表（摘要 + 最近 6 轮原文）。
    pub messages: Vec<Value>,
    /// 被折进摘要的旧消息条数。
    pub folded: usize,
    pub before_tokens: u64,
    pub after_tokens: u64,
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// CJK 感知的保守 token 估计：ASCII 4 字符/token、CJK 2 字符/token
/// （与 core-agent 的估算口径一致，但不引用它的代码）。
pub fn estimate_tokens(text: &str) -> u64 {
    let mut chars = 0u64;
    let mut cjk = 0u64;
    for ch in text.chars() {
        chars += 1;
        if is_cjk(ch) {
            cjk += 1;
        }
    }
    let ascii = chars.saturating_sub(cjk);
    ascii.div_ceil(4).saturating_add(cjk.div_ceil(2))
}

/// 一条消息的估算体积（`content` 为字符串或分块数组都认）。
pub fn message_tokens(message: &Value) -> u64 {
    match message.get("content") {
        Some(Value::String(text)) => estimate_tokens(text),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| match part {
                Value::String(text) => estimate_tokens(text),
                other => estimate_tokens(&other.to_string()),
            })
            .sum(),
        Some(other) => estimate_tokens(&other.to_string()),
        None => 0,
    }
}

/// 整段历史的估算 token 数。
pub fn history_tokens(messages: &[Value]) -> u64 {
    messages.iter().map(message_tokens).sum()
}

/// 是否需要给桌宠折叠历史：只有 `slot == "pet"` 且估算超过 24k tokens 才为真。
pub fn should_compact_pet_history(slot: &str, messages: &[Value]) -> bool {
    slot == "pet" && history_tokens(messages) > PET_COMPACT_TOKEN_LIMIT
}

fn is_user(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user")
}

fn content_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn clamp_chars(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 每轮起始下标：`user` 消息开启新一轮；没见到 `user` 的尾巴并进最后一轮。
fn round_starts(messages: &[Value]) -> Vec<usize> {
    let mut starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| is_user(message))
        .map(|(index, _)| index)
        .collect();
    if starts.is_empty() && !messages.is_empty() {
        starts.push(0);
    }
    starts
}

/// Track 3.2 · Layer 1：从历史里挑出**最新一条**压缩摘要正文，摊平空白后压到
/// [`PET_PLOT_SUMMARY_MAX_CHARS`] 以内（返回的是正文，不含标记）。
///
/// 认的是 [`PET_SUMMARY_MARKER`] 开头的消息 —— 与 [`compact_pet_history`] 的落盘
/// 口径同一个真相源；找不到 / 空正文返回 `None`。
pub fn plot_summary_from_history(messages: &[Value]) -> Option<String> {
    let raw = messages.iter().rev().find_map(|message| {
        let text = content_text(message);
        let trimmed = text.trim_start();
        trimmed
            .strip_prefix(PET_SUMMARY_MARKER)
            .map(|body| body.trim().to_string())
    })?;
    let flat: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(clamp_chars(&flat, PET_PLOT_SUMMARY_MAX_CHARS))
}

/// Track 3.2 · Layer 1：给会话级稳定上下文块产出的 `[近期剧情摘要]` 整段
/// （含标记，正文 ≤ 400 字）。
///
/// `slot != "pet"` 或没有摘要时返回 `None`（主聊天 / 侧对话一个字节都不动）。
/// 超过 24k tokens 时先走一次 [`compact_pet_history`] 拿到折后历史再取摘要，
/// 未超预算时直接在原历史里找已有摘要。
pub fn pet_plot_summary_block(slot: &str, messages: &[Value]) -> Option<String> {
    if slot != "pet" {
        return None;
    }
    let compacted = compact_pet_history(slot, messages).map(|outcome| outcome.messages);
    let source = compacted.as_deref().unwrap_or(messages);
    let summary = plot_summary_from_history(source)?;
    Some(format!("{PET_PLOT_SUMMARY_MARKER}\n{summary}"))
}

/// 把旧消息折成一行摘要正文（不含标记，调用方拼）。
fn fold_summary(old: &[Value]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = PET_SUMMARY_MARKER.chars().count();
    for message in old {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("user");
        let label = if role == "assistant" { "你" } else { "用户" };
        let text = content_text(message);
        if text.trim().is_empty() {
            continue;
        }
        let line = format!("- {label}: {}", clamp_chars(&text, SUMMARY_LINE_CHARS));
        let cost = line.chars().count() + 1;
        if used + cost > SUMMARY_MAX_CHARS {
            break;
        }
        used += cost;
        lines.push(line);
    }
    lines.join("\n")
}

/// 桌宠历史折叠：`slot != "pet"` 或没超 24k 时返回 `None`；否则返回折叠后的消息。
///
/// 保留最近 6 轮原文；更早的轮次（含上一次折叠留下的摘要）合成一条
/// `[更早对话摘要]` 的 `user` 消息，放在最前面。
pub fn compact_pet_history(slot: &str, messages: &[Value]) -> Option<PetCompactOutcome> {
    if !should_compact_pet_history(slot, messages) {
        return None;
    }
    let before_tokens = history_tokens(messages);
    let starts = round_starts(messages);
    let keep = PET_COMPACT_KEEP_ROUNDS.min(starts.len());
    let split = if starts.len() > keep {
        starts[starts.len() - keep]
    } else {
        0
    };
    if split == 0 {
        return None;
    }
    let (old, tail) = messages.split_at(split);
    let mut summary_lines: Vec<String> = Vec::new();
    for message in old {
        // 上一次折叠留下的摘要直接并进新摘要，不重复套娃。
        let previous = content_text(message);
        if previous.starts_with(PET_SUMMARY_MARKER) {
            summary_lines.push(
                previous
                    .trim_start_matches(PET_SUMMARY_MARKER)
                    .trim()
                    .to_string(),
            );
        }
    }
    let body = fold_summary(old);
    if !body.trim().is_empty() {
        summary_lines.push(body);
    }
    let summary = format!("{PET_SUMMARY_MARKER}\n{}", summary_lines.join("\n"));
    let mut out = vec![json!({ "role": "user", "content": summary })];
    out.extend_from_slice(tail);
    let after_tokens = history_tokens(&out);
    Some(PetCompactOutcome {
        messages: out,
        folded: old.len(),
        before_tokens,
        after_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(index: usize, pad: usize) -> Vec<Value> {
        let filler: String = "桌宠对话内容".repeat(pad);
        vec![
            json!({ "role": "user", "content": format!("第{index}轮提问 {filler}") }),
            json!({ "role": "assistant", "content": format!("第{index}轮回答 {filler}") }),
        ]
    }

    fn history(rounds: usize, pad: usize) -> Vec<Value> {
        let mut out = Vec::new();
        for index in 0..rounds {
            out.extend(turn(index, pad));
        }
        out
    }

    #[test]
    fn only_pet_slot_over_24k_tokens_is_compacted() {
        let short = history(2, 1);
        assert!(!should_compact_pet_history("pet", &short));
        assert_eq!(compact_pet_history("pet", &short), None);

        let long = history(12, 350);
        assert!(history_tokens(&long) > PET_COMPACT_TOKEN_LIMIT);
        assert!(should_compact_pet_history("pet", &long));
        // 主聊天 / side 槽位一个字节都不动。
        assert!(!should_compact_pet_history("main", &long));
        assert!(!should_compact_pet_history("side", &long));
        assert_eq!(compact_pet_history("main", &long), None);
        assert_eq!(compact_pet_history("side", &long), None);
    }

    #[test]
    fn keeps_last_six_rounds_and_folds_older_into_one_summary() {
        let long = history(12, 350);
        let outcome = compact_pet_history("pet", &long).expect("must compact");
        assert!(outcome.after_tokens < outcome.before_tokens);
        // 摘要 1 条 + 最近 6 轮原文（12 条）。
        assert_eq!(outcome.messages.len(), 1 + PET_COMPACT_KEEP_ROUNDS * 2);
        assert_eq!(outcome.folded, 12, "前 6 轮的 12 条消息被折进摘要");
        let first = outcome.messages[0]["content"].as_str().unwrap_or("");
        assert!(first.starts_with(PET_SUMMARY_MARKER));
        assert!(first.contains("第0轮") || first.contains("第1轮"), "{first}");
        let kept_first_user = outcome.messages[1]["content"].as_str().unwrap_or("");
        assert!(kept_first_user.contains("第6轮提问"), "{kept_first_user}");
        // 幂等：再折一次不会无限套娃。
        let again = compact_pet_history("pet", &outcome.messages);
        if let Some(again) = again {
            let head = again.messages[0]["content"].as_str().unwrap_or("");
            assert_eq!(head.matches(PET_SUMMARY_MARKER).count(), 1);
        }
    }

    #[test]
    fn estimator_is_cjk_aware_conservative() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("一二三四"), 2);
        let message = json!({ "role": "user", "content": "一二三四" });
        assert_eq!(message_tokens(&message), 2);
    }

    #[test]
    fn plot_summary_is_clamped_to_400_chars_and_keeps_marker() {
        let long = "剧情".repeat(500);
        let messages = vec![json!({
            "role": "user",
            "content": format!("{PET_SUMMARY_MARKER}\n{long}"),
        })];
        let summary = plot_summary_from_history(&messages).expect("summary present");
        assert!(summary.chars().count() <= PET_PLOT_SUMMARY_MAX_CHARS);
        let block = pet_plot_summary_block("pet", &messages).expect("pet block");
        assert!(block.starts_with(PET_PLOT_SUMMARY_MARKER));
        let body = block.trim_start_matches(PET_PLOT_SUMMARY_MARKER).trim();
        assert!(body.chars().count() <= PET_PLOT_SUMMARY_MAX_CHARS);
        // 其它槽位一个字节都不动。
        assert_eq!(pet_plot_summary_block("main", &messages), None);
        assert_eq!(pet_plot_summary_block("side", &messages), None);
        // 没有摘要 ⇒ None（不凭空造）。
        assert_eq!(
            plot_summary_from_history(&[json!({ "role": "user", "content": "你好" })]),
            None
        );
    }
}
