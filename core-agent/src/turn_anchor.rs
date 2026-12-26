//! 末尾轻量任务锚定（对抗 Lost-in-the-Middle，零损 Prompt Cache）：
//! 只在请求体临时副本里把 ≤6 行 / ≤300 字符的 `<task-anchor>` 附到最新
//! `tool_result` 末尾；绝不改写 `history`，不破坏已缓存前缀。

use serde_json::{json, Value};

pub(crate) const TASK_ANCHOR_MAX_LINES: usize = 6;
pub(crate) const TASK_ANCHOR_MAX_CHARS: usize = 300;
const ITEM_CHARS: usize = 48;

fn clip_item(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= ITEM_CHARS {
        return clean;
    }
    let mut out: String = clean.chars().take(ITEM_CHARS - 1).collect();
    out.push('…');
    out
}

/// 把 `(content, status)` 清单压成极简进度锚点；无未完成项返回 `None`。
pub(crate) fn build_task_anchor(items: &[(String, String)]) -> Option<String> {
    let unfinished: Vec<(&str, &str)> = items
        .iter()
        .filter(|(content, status)| !content.trim().is_empty() && status != "completed")
        .map(|(content, status)| (content.trim(), status.as_str()))
        .collect();
    if unfinished.is_empty() {
        return None;
    }
    let current = unfinished
        .iter()
        .find(|(_, status)| *status == "in_progress")
        .copied();
    let pending: Vec<(&str, &str)> = unfinished
        .iter()
        .copied()
        .filter(|(content, status)| {
            *status != "in_progress" || current.map(|(c, _)| c) != Some(*content)
        })
        .collect();

    let mut lines = vec!["<task-anchor>".to_string()];
    if let Some((content, _)) = current {
        lines.push(format!("进行中: {}", clip_item(content)));
    }
    let slots = TASK_ANCHOR_MAX_LINES - 2;
    let used = lines.len() - 1;
    let remaining = slots.saturating_sub(used);
    let list_budget = if pending.len() > remaining {
        remaining.saturating_sub(1)
    } else {
        remaining
    };
    for (content, status) in pending.iter().take(list_budget) {
        lines.push(format!("- [{status}] {}", clip_item(content)));
    }
    let hidden = pending.len().saturating_sub(list_budget);
    if hidden > 0 && used + list_budget < slots {
        lines.push(format!("… 另有 {hidden} 项未完成"));
    }
    lines.push("</task-anchor>".to_string());
    let mut out = lines.join("\n");
    while out.chars().count() > TASK_ANCHOR_MAX_CHARS && lines.len() > 3 {
        lines.remove(lines.len() - 2);
        out = lines.join("\n");
    }
    if out.chars().count() > TASK_ANCHOR_MAX_CHARS {
        let inner: String = out.chars().take(TASK_ANCHOR_MAX_CHARS - 1).collect();
        out = format!("{inner}…");
    }
    Some(out)
}

/// 从历史里找最近一次 `TodoWrite` 清单（只读，不碰消息）。
pub(crate) fn active_todo_items(history: &[Value]) -> Vec<(String, String)> {
    for msg in history.iter().rev() {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks.iter().rev() {
            if block.get("type").and_then(Value::as_str) != Some("tool_use")
                || block.get("name").and_then(Value::as_str) != Some("TodoWrite")
            {
                continue;
            }
            let Some(todos) = block
                .get("input")
                .and_then(|i| i.get("todos"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            return todos
                .iter()
                .map(|item| {
                    (
                        item.get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        item.get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("pending")
                            .to_string(),
                    )
                })
                .collect();
        }
    }
    Vec::new()
}

/// 仅当末尾消息带 `tool_result` 时，克隆请求消息副本并附上锚点；原历史不动。
pub(crate) fn messages_with_anchor(history: &[Value], anchor: &str) -> Option<Vec<Value>> {
    if anchor.trim().is_empty() {
        return None;
    }
    let last = history.last()?;
    if last.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let has_tool_result = last
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        })
        .unwrap_or(false);
    if !has_tool_result {
        return None;
    }
    let mut cloned = history.to_vec();
    let blocks = cloned
        .last_mut()?
        .get_mut("content")?
        .as_array_mut()?;
    for block in blocks.iter_mut().rev() {
        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        let prev_text = block
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(prev) = prev_text {
            block["content"] = json!(format!("{prev}\n\n{anchor}"));
            return Some(cloned);
        }
        if matches!(block.get("content"), Some(Value::Array(_))) {
            if let Some(parts) = block.get_mut("content").and_then(Value::as_array_mut) {
                parts.push(json!({ "type": "text", "text": format!("\n\n{anchor}") }));
                return Some(cloned);
            }
        } else if let Some(obj) = block.as_object_mut() {
            obj.insert("content".to_string(), json!(anchor));
            return Some(cloned);
        }
    }
    None
}

/// 组合入口：提取未完成清单 → 生成锚点 → 返回仅供本次请求使用的消息副本。
pub(crate) fn request_messages_with_anchor(history: &[Value]) -> Option<Vec<Value>> {
    let items = active_todo_items(history);
    let anchor = build_task_anchor(&items)?;
    messages_with_anchor(history, &anchor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(content: &str, status: &str) -> (String, String) {
        (content.to_string(), status.to_string())
    }

    #[test]
    fn turn_anchor_none_without_unfinished_items() {
        assert!(build_task_anchor(&[]).is_none());
        assert!(build_task_anchor(&[item("done", "completed")]).is_none());
    }

    #[test]
    fn turn_anchor_lists_only_unfinished_and_current_within_limits() {
        let items = vec![
            item("already done", "completed"),
            item("current step", "in_progress"),
            item("next one", "pending"),
            item("next two", "pending"),
            item("next three", "pending"),
            item("next four", "pending"),
        ];
        let anchor = build_task_anchor(&items).expect("anchor");
        assert!(anchor.contains("进行中: current step"));
        assert!(!anchor.contains("already done"));
        assert!(anchor.lines().count() <= TASK_ANCHOR_MAX_LINES);
        assert!(anchor.chars().count() <= TASK_ANCHOR_MAX_CHARS);
        assert!(anchor.contains("项未完成"));
    }

    #[test]
    fn turn_anchor_never_exceeds_char_limit_for_long_items() {
        let long = "很长的任务描述".repeat(80);
        let anchor =
            build_task_anchor(&[item(&long, "in_progress"), item(&long, "pending")]).unwrap();
        assert!(anchor.chars().count() <= TASK_ANCHOR_MAX_CHARS);
        assert!(anchor.lines().count() <= TASK_ANCHOR_MAX_LINES);
        assert!(anchor.ends_with("</task-anchor>"));
    }

    #[test]
    fn turn_anchor_attaches_ephemeral_copy_without_touching_history() {
        let history = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "hi" }] }),
            json!({ "role": "user", "content": [{
                "type": "tool_result", "tool_use_id": "t1", "content": "old result"
            }] }),
        ];
        let before = history.clone();
        let anchor = build_task_anchor(&[item("do it", "in_progress")]).unwrap();
        let msg = messages_with_anchor(&history, &anchor).expect("attached");
        assert_eq!(history, before, "原历史绝不能被修改");
        let body = msg.last().unwrap()["content"][0]["content"].as_str().unwrap();
        assert!(body.starts_with("old result") && body.contains("<task-anchor>"));
    }

    #[test]
    fn turn_anchor_extracts_latest_todo_from_history() {
        let history = vec![
            json!({ "role": "assistant", "content": [{
                "type": "tool_use", "id": "t1", "name": "TodoWrite",
                "input": { "todos": [
                    { "content": "old", "status": "completed" },
                    { "content": "new", "status": "in_progress" }
                ]}
            }] }),
            json!({ "role": "user", "content": [{
                "type": "tool_result", "tool_use_id": "t1", "content": "ok"
            }] }),
        ];
        let msg = request_messages_with_anchor(&history).expect("request copy");
        let body = msg.last().unwrap()["content"][0]["content"].as_str().unwrap();
        assert!(body.contains("进行中: new"));
        assert_eq!(history.last().unwrap()["content"][0]["content"], "ok");
    }
}
