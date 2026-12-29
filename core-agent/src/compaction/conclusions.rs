// core-agent/src/compaction/conclusions.rs
//
// 指针调用收集、用户请求摘录、结论查询构造与落库。

use super::*;

/// 从被丢弃的消息里收集**可重跑**的调用，供 `ptrblock` 渲染。
///
/// 只看 `tool_use` 块（`tool_result` 自己不带参数）；`input` 摊平成键值对，非字符串值走
/// JSON 序列化。**顺序是确定的**：`serde_json` 的 Map 是 BTreeMap（未开 `preserve_order`），
/// 键按字典序 —— 指针块进 history 后若每轮不一样，就成了「自己打掉自己前缀缓存」的新来源。
pub(crate) fn collect_pointer_calls(dropped: &[Value]) -> Vec<ptrblock::Elided> {
    let mut out: Vec<ptrblock::Elided> = Vec::new();
    for msg in dropped {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let Some(name) = b.get("name").and_then(Value::as_str) else {
                continue;
            };
            let mut input: Vec<(String, String)> = Vec::new();
            if let Some(Value::Object(map)) = b.get("input") {
                for (k, v) in map {
                    let text = match v {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => serde_json::to_string(other).unwrap_or_default(),
                    };
                    input.push((k.clone(), text));
                }
            }
            out.push(ptrblock::Elided {
                tool: name.to_string(),
                input,
            });
        }
    }
    out
}

/// 最近 N 条**真实用户诉求**（跳过合成消息：以 `[` / `#` 开头的上下文块、摘要、结论块）。
///
/// 两个消费者共用：结论检索的查询串（`build_conclusion_query`）与指针块的「相关性排序」
/// （`ptrblock`）。抽出来是为了让「什么算用户说的话」只有一处判据 —— 两处各写一份，
/// 迟早有一处把注入的合成块也当成用户诉求。
pub(crate) fn recent_user_requests(history: &[Value], limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if limit == 0 {
        return out;
    }
    for msg in history.iter().rev() {
        if out.len() >= limit {
            break;
        }
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if t.is_empty() || t.starts_with('[') || t.starts_with('#') {
                continue;
            }
            out.push(t.chars().take(300).collect());
            break;
        }
    }
    out
}

/// 构造检索查询串：**最近的用户诉求 + 任务快照关键词 + 被丢弃 / 被瘦身区间的标识符**。
///
/// 设计说明（为什么这么拼）：
///   · 最近的用户诉求 = 「现在要做什么」，是检索的相关性锚点（取尾部最近 2 条用户文本）；
///   · 任务快照 = 当前清单（`TodoWrite`），补上「用户没再重复、但仍在做」的目标；
///   · 被丢区间的标识符 = 让「文件名 / 函数名 / 命令」这类精确标识符能把对应结论拉回来。
pub(crate) fn build_conclusion_query(history: &[Value], dropped: &[Value], elided: &[Value]) -> String {
    let mut parts: Vec<String> = recent_user_requests(history, 2);
    if let Some(snap) = latest_todo_snapshot(history) {
        parts.push(snap);
    }
    let mut ids: Vec<String> = Vec::new();
    // 除标识符外也带上被丢区间的**原文片段**：BM25 是词面匹配，标识符未必覆盖普通词
    // （如错误文本里的 cannot / find / macro），带上原文才能把相关结论拉回来。
    let mut raw: Vec<String> = Vec::new();
    for msg in dropped.iter().chain(elided.iter()) {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        ids.extend(crate::conclusions::extract_identifiers(t));
                        raw.push(t.chars().take(200).collect());
                    }
                }
                Some("tool_use") => {
                    if let Some(i) = b.get("input") {
                        let args = tools::summarize_args(i);
                        ids.extend(crate::conclusions::extract_identifiers(&args));
                        raw.push(args.chars().take(200).collect());
                    }
                }
                _ => {}
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids.truncate(40);
    raw.truncate(40);
    parts.extend(ids);
    parts.extend(raw);
    parts.join(" ")
}

/// 里程碑写入（结论索引的**第二个写入点**，用户裁决「里程碑 / 压缩边界」里的里程碑）：
/// 一轮提问收尾（`run_query` 返回）后，从最近的对话窗口里**确定性**抽取结论写进索引。
///
/// 为什么选「轮末」而不是「每次工具调用 / 每轮」：轮末是**里程碑**（一轮诉求完成）；工具调用
/// 级别会频繁变动前缀、制造噪音、打爆 prompt cache（用户裁决红线）。本写入**不调模型**，且
/// `append` 去重 ⇒ 反复抽到同一结论不会让索引膨胀。
///
/// 与压缩边界那次写入的分工：里程碑把结论**提前**落盘（在它们可能被丢弃之前）；压缩边界那次
/// 负责补上「里程碑之后又被丢掉的那一段」（见 `restore_after_compaction`）。
pub(crate) fn flush_turn_conclusions(scope: tools::MemoryScope, history: &[Value], turn: u64) {
    if history.is_empty() {
        return;
    }
    // 只看最近一个窗口（去重保证不重复写）；不扫全历史，避免每次轮末都做重活。
    let start = history.len().saturating_sub(COMPACT_KEEP_TAIL * 2);
    let meta = crate::conclusions::Meta {
        ts: now_epoch_secs(),
        scope,
        turn,
        session_id: session_id(),
    };
    let entries = crate::conclusions::extract_from_dropped(&history[start..], &meta);
    crate::conclusions::append(&crate::conclusions::default_dir(), scope, &entries);
}
