// core-agent/src/compaction/trace.rs
//
// trace index、兜底摘要、摘要分节解析与压缩事件。

use super::*;

/// 摘要里的 trace 索引表头（CMD-071）。表格之外的一段纯文本，前端解析器会把未知标题
/// 并入上一段（`## Coverage`），所以它既不会丢，也不会破坏九段卡片的段键。
pub(crate) const TRACE_INDEX_HEADER: &str = "## Trace index";

/// trace 索引单行标题上限（字符）。
pub(crate) const TRACE_LINE_TITLE_CHARS: usize = 80;

/// 从被丢弃的消息里生成确定性的 trace 索引行（CMD-071）。
///
/// 形状：`[T<start>-T<end>] <title> | #<tool> #<tool>`。
///   · 一条用户文本消息开启一段；其后所有 assistant 轮都算进这一段（`T` 是 assistant 轮号，
///     从 1 开始，与 `summary` 里的说明一致）；
///   · 标签取该段内调用过的工具名（去重、最多 4 个）；
///   · 合成消息（`[` 开头，例如摘要头 / 上下文块）不是用户诉求，跳过。
///
/// 不调模型、不猜内容：这是摘要模型没按时产出 trace 段时的确定性兜底。
pub(crate) fn trace_index_lines(dropped: &[Value]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut turn = 0usize;
    let mut start: Option<usize> = None;
    let mut title = String::new();
    let mut tags: Vec<String> = Vec::new();

    fn flush(
        lines: &mut Vec<String>,
        start: &mut Option<usize>,
        title: &mut String,
        tags: &mut Vec<String>,
        end: usize,
    ) {
        let Some(begin) = start.take() else {
            tags.clear();
            return;
        };
        let end = end.max(begin);
        let mut line = format!("[T{begin}-T{end}] {}", title.trim());
        if !tags.is_empty() {
            line.push_str(" | ");
            line.push_str(
                &tags
                    .iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        lines.push(line);
        tags.clear();
    }

    for msg in dropped {
        match msg.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                turn += 1;
                if start.is_none() {
                    continue;
                }
                if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                            continue;
                        }
                        if let Some(name) = block.get("name").and_then(Value::as_str) {
                            if tags.len() < 4 && !tags.iter().any(|t| t == name) {
                                tags.push(name.to_string());
                            }
                        }
                    }
                }
            }
            Some("user") => {
                let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                    continue;
                };
                let text = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .map(str::trim)
                    .find(|t| !t.is_empty() && !t.starts_with('['));
                let Some(text) = text else { continue };
                flush(&mut lines, &mut start, &mut title, &mut tags, turn.max(1));
                let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                title = collapsed.chars().take(TRACE_LINE_TITLE_CHARS).collect();
                start = Some(turn + 1);
            }
            _ => {}
        }
    }
    flush(&mut lines, &mut start, &mut title, &mut tags, turn.max(1));
    lines
}

/// 把 trace 索引追加到一段摘要末尾（模型已自带 `## Trace index` 时不重复）。
pub(crate) fn with_trace_index(summary: String, dropped: &[Value]) -> String {
    if summary.contains(TRACE_INDEX_HEADER) {
        return summary;
    }
    let lines = trace_index_lines(dropped);
    if lines.is_empty() {
        return summary;
    }
    let mut out = summary;
    out.push_str("\n\n");
    out.push_str(TRACE_INDEX_HEADER);
    out.push('\n');
    out.push_str(&lines.join("\n"));
    out
}

/// 摘要压缩的**确定性兜底清单**（不调模型、不会失败）。
///
/// 2026-11-24（CMD-045）：输出改成与 `SUMMARY_PROMPT` 同构的 **OpenCode 五段**。旧版只是一段
/// 「用户请求编号清单」，前端拿不到段，折叠卡片只能整段原样铺开；五段之后兜底与模型摘要
/// 在界面上是同一种卡片，`parse_compaction_sections` 也只需要一套解析。
///
/// 取**被丢区间里的用户文本消息**（「用户一路想要什么」的最直接载体）进 `## Goal`，
/// 工具结果只计数（进 `## Discoveries`），可重跑的类名进 `## Relevant Files` ——
/// 全部都是确定性抽取，不含猜测。
/// 我们的合成消息（`TRIMMED_MARKER` / 摘要头 / 任务快照 / 本兜底自身）都以 `[` 开头，一律跳过。
pub(crate) fn fallback_digest_of_dropped(dropped: &[Value]) -> String {
    const MAX_ASKS: usize = 40;
    const ASK_CHARS: usize = 140;
    const MAX_TOOLS: usize = 12;
    let mut asks: Vec<String> = Vec::new();
    let mut tool_names: Vec<String> = Vec::new();
    let mut tool_results = 0usize;
    for msg in dropped {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        let is_user = msg.get("role").and_then(Value::as_str) == Some("user");
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_result") => tool_results += 1,
                Some("tool_use") => {
                    if let Some(name) = block.get("name").and_then(Value::as_str) {
                        if tool_names.len() < MAX_TOOLS && !tool_names.iter().any(|n| n == name) {
                            tool_names.push(name.to_string());
                        }
                    }
                }
                Some("text") if is_user => {
                    let Some(t) = block.get("text").and_then(Value::as_str) else {
                        continue;
                    };
                    let one = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    if one.is_empty() || one.starts_with('[') {
                        continue; // 合成消息，不是用户的话
                    }
                    asks.push(one.chars().take(ASK_CHARS).collect());
                }
                _ => {}
            }
        }
    }
    if asks.is_empty() && tool_results == 0 {
        return String::new();
    }
    let total = asks.len();
    let shown = total.min(MAX_ASKS);
    let mut out = String::from("## Goal");
    if asks.is_empty() {
        out.push_str("\n(no user message was inside the trimmed region)");
    } else {
        // 最新的一条就是当前任务：它就是「latest user message WINS」的确定性版本。
        out.push_str(&format!("\n{}", asks[total - 1]));
        if shown > 1 {
            out.push_str("\n\nEarlier requests over that span, in order:");
            for (i, a) in asks.iter().take(shown.saturating_sub(1)).enumerate() {
                out.push_str(&format!("\n{}. {a}", i + 1));
            }
            if total > shown {
                out.push_str(&format!("\n…(+{} earlier requests omitted)", total - shown));
            }
        }
    }
    out.push_str("\n\n## Instructions\n(none recoverable without a model summary)");
    out.push_str("\n\n## Discoveries");
    if tool_results > 0 {
        out.push_str(&format!(
            "\n{tool_results} tool results from that span were dropped; re-read or re-run as needed."
        ));
    } else {
        out.push_str("\n(none)");
    }
    out.push_str("\n\n## Accomplished");
    out.push_str(&format!(
        "\n{} user message(s) and {} tool result(s) were compressed away; \
         the work they covered is not summarised in this fallback.",
        total, tool_results
    ));
    out.push_str("\n\n## Relevant Files");
    if tool_names.is_empty() {
        out.push_str(
            "\n(none recorded) — re-read the paths you need; the tool results above are gone.",
        );
    } else {
        out.push_str(&format!(
            "\nTools invoked in that span (re-run them to recover exact paths): {}",
            tool_names.join(", ")
        ));
    }
    let trace = trace_index_lines(dropped);
    if !trace.is_empty() {
        out.push_str("\n\n");
        out.push_str(TRACE_INDEX_HEADER);
        out.push('\n');
        out.push_str(&trace.join("\n"));
    }
    out
}

/// 九段结构化压缩的段落键（前端 `CompactionRecord.sections` 只认这九个）。
pub(crate) const COMPACTION_SECTION_KEYS: [&str; 9] = [
    "goal",
    "instructions",
    "discoveries",
    "reasoningDigest",
    "attempts",
    "accomplished",
    "relevantFiles",
    "nextStep",
    "coverage",
];

/// 摘要里的五段标题 -> 段键。值是可匹配的标题写法（小写、去空白后比较）。
///
/// 旧的四段标题（`## Historical Task Snapshot` / `## What Was Done` /
/// `## Decisions And Constraints` / `## Pending`）也映射到新键 —— 老会话里钉回历史的摘要
/// 就是这个形态，解析器不认它，升级后的前端会把一段现成的压缩结果当成「无段」整段铺开。
pub(crate) fn compaction_heading_key(heading: &str) -> Option<&'static str> {
    let h = heading.trim().to_lowercase();
    let h = h.trim_end_matches(':').trim();
    match h {
        "goal" | "historical task snapshot" | "goal and context" => Some("goal"),
        "instructions" | "constraints" | "decisions and constraints" | "rules" => {
            Some("instructions")
        }
        "discoveries" | "findings" | "verified facts" => Some("discoveries"),
        "reasoning digest" | "reasoning" | "thinking digest" | "decisions and rationale" => {
            Some("reasoningDigest")
        }
        "attempts and failures" | "attempts" | "failures" | "failed attempts" => {
            Some("attempts")
        }
        "accomplished" | "what was done" | "done" | "progress" | "pending" => {
            Some("accomplished")
        }
        "relevant files" | "files" | "files touched" | "key files" => Some("relevantFiles"),
        "open questions and next step" | "open questions" | "next step" => Some("nextStep"),
        "coverage" | "read coverage" | "evidence coverage" => Some("coverage"),
        _ => None,
    }
}

/// 纯函数：把一份压缩摘要切成 `{ goal, instructions, discoveries, accomplished, relevantFiles }`。
///
/// 只按 `## ` 级别标题切；标题认不出来就并进**上一段**（不丢内容 —— 丢内容是压缩最贵的错），
/// 第一段之前的前言行同样并进 `goal`。五段全空时返回空对象，前端据此退回整段 markdown 渲染。
pub(crate) fn parse_compaction_sections(summary: &str) -> Value {
    let mut out: HashMap<&'static str, String> = HashMap::new();
    let mut current: Option<&'static str> = None;
    let mut preamble = String::new();
    for line in summary.lines() {
        let trimmed = line.trim_start();
        let heading = trimmed.strip_prefix("## ").or_else(|| {
            // 容忍 `### 目标 (Goal)` 这类多一级 / 带列表符的写法。
            trimmed
                .strip_prefix("### ")
                .or_else(|| trimmed.strip_prefix("**## "))
        });
        let key = heading.and_then(compaction_heading_key);
        match (heading, key) {
            (Some(_), Some(key)) => {
                current = Some(key);
                out.entry(key).or_default();
                continue;
            }
            (Some(_), None) => {
                // 认不出的标题：当成正文并进当前段（它后面那段内容本来就不该消失）。
            }
            (None, _) => {}
        }
        let body = match current {
            Some(key) => out.entry(key).or_default(),
            None => &mut preamble,
        };
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(line.trim_end());
    }
    if let Some(goal) = out.get_mut("goal") {
        if !preamble.trim().is_empty() {
            if goal.trim().is_empty() {
                *goal = preamble.clone();
            } else {
                let merged = format!("{}\n{}", preamble.trim_end(), goal);
                *goal = merged;
            }
        }
    } else if !preamble.trim().is_empty() {
        out.insert("goal", preamble);
    }
    let mut object = serde_json::Map::new();
    for key in COMPACTION_SECTION_KEYS {
        let value = out.get(key).map(|v| v.trim()).unwrap_or("");
        if !value.is_empty() {
            object.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    Value::Object(object)
}

/// 这次压缩是否值得给用户一张 `system/context_compacted` 卡片（CMD-075）。
///
/// **纯机械瘦身**（`dropped == 0`、只把旧 `tool_result` 换成定位串、没有真模型摘要）
/// 只应静默改 `history`：它没有「沉淀结论」，弹卡片只会显示一堆零事实价值的占位项，
/// 还把用户的注意力从真正发生的事上带走。真正的摘要 / 丢弃压缩照旧发卡片。
///
/// `elided == 0 && dropped == 0` 是另一类：手动 `/compact` 的 0/0 回执（前端要明确
/// 收到「已请求压缩」的答复），不受本判据影响。
pub(crate) fn should_emit_compaction_card(elided: usize, dropped: usize, summary: Option<&str>) -> bool {
    let pure_mechanical_elision = dropped == 0
        && elided > 0
        && summary.map(str::trim).unwrap_or("").is_empty();
    !pure_mechanical_elision
}

/// 压缩完成后发给前端的 `system/context_compacted`（CMD-045：带完整结构化字段）。
///
/// CMD-045R：「唯一一条」的表述以前写歪了 —— `compact_history` **不**发任何事件，
/// 本函数是压缩链路上**唯一**的事件出口，手动与全部自动档（Drop / AppendOnly /
/// ElideCold / Elide / 预算 Force / 400 兜底 Force）都在 `restore_after_compaction`
/// 之后调它一次。摘要文本、`sections`、结论与指针条数都要到那一步才定得下来，
/// 所以事件只能在这里发。
///
/// `focus` = `/compact <关注点>` 那段文字：`None` / 空白时**不写** `focus` 字段
/// （前端据此区分「没带关注点」与「带了但为空」）；非空时写 trim 后的值。
pub(crate) fn compaction_event(
    elided: usize,
    dropped: usize,
    summary: Option<&str>,
    conclusions: &[String],
    pointers_count: usize,
    focus: Option<&str>,
) -> Value {
    let summary_text = summary.unwrap_or("").to_string();
    let sections = if summary_text.trim().is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        parse_compaction_sections(&summary_text)
    };
    let mut event = json!({
        "type": "system",
        "subtype": "context_compacted",
        "elided": elided,
        "dropped": dropped,
        "summary": summary_text,
        "sections": sections,
        "conclusions": conclusions,
        "pointersCount": pointers_count,
        "compactedAtMs": now_ms(),
    });
    if let Some(focus) = focus.map(str::trim).filter(|f| !f.is_empty()) {
        if let Some(obj) = event.as_object_mut() {
            obj.insert("focus".to_string(), Value::String(focus.to_string()));
        }
    }
    event
}
