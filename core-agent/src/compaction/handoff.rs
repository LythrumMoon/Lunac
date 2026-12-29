// core-agent/src/compaction/handoff.rs
//
// 交接快照（handoff snapshot）与交接卡片的写入。

use super::*;

pub(super) fn push_unique(out: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
        out.push(trimmed.to_string());
    }
}

pub(super) fn public_text(msg: &Value) -> Option<String> {
    match msg.get("content") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(blocks)) => {
            let mut out = String::new();
            for b in blocks {
                if let Some(t) = b.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                    out.push('\n');
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

pub(super) fn handoff_objective(slices: &[&[Value]]) -> String {
    for slice in slices.iter().rev() {
        for msg in slice.iter().rev() {
            if msg.get("role").and_then(Value::as_str) != Some("user") || is_tool_result_msg(msg) {
                continue;
            }
            let Some(text) = public_text(msg) else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('[')
                || trimmed.starts_with('#')
                || trimmed.starts_with(crate::handoff_reset::HANDOFF_CARD_START)
            {
                continue;
            }
            return trimmed.chars().take(500).collect();
        }
    }
    String::new()
}

pub(super) fn patch_paths(patch: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in patch.lines() {
        let line = line.trim();
        if let Some(p) = line
            .strip_prefix("*** Update File:")
            .or_else(|| line.strip_prefix("*** Add File:"))
            .or_else(|| line.strip_prefix("*** Move to:"))
        {
            push_unique(&mut out, p);
        }
    }
    out
}

/// Build a deterministic [`crate::handoff_reset::HandoffSnapshot`] from one or
/// more history slices (older slices first, latest wins for objective / todos).
pub(crate) fn handoff_snapshot_from_slices(slices: &[&[Value]]) -> crate::handoff_reset::HandoffSnapshot {
    use crate::handoff_reset::HandoffSnapshot;
    let mut results: std::collections::HashMap<String, (bool, String)> =
        std::collections::HashMap::new();
    for slice in slices {
        for msg in *slice {
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                let ok = !block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let text = match block.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                results.insert(id.to_string(), (ok, text));
            }
        }
    }
    let mut modified_files = Vec::new();
    let mut verified_commands = Vec::new();
    let mut read_files = Vec::new();
    let mut pending_todos = Vec::new();
    for slice in slices {
        for msg in *slice {
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    continue;
                }
                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                let succeeded = results.get(id).map(|(ok, _)| *ok).unwrap_or(true);
                match name {
                    "Edit" | "Write" | "NotebookEdit" => {
                        if succeeded {
                            if let Some(p) = input
                                .get("file_path")
                                .or_else(|| input.get("path"))
                                .or_else(|| input.get("notebook_path"))
                                .and_then(Value::as_str)
                            {
                                push_unique(&mut modified_files, p);
                            }
                        }
                    }
                    "ApplyPatch" => {
                        if succeeded {
                            if let Some(patch) = input.get("patch").and_then(Value::as_str) {
                                for p in patch_paths(patch) {
                                    push_unique(&mut modified_files, &p);
                                }
                            }
                        }
                    }
                    "Read" | "ReadSymbol" => {
                        if succeeded {
                            if let Some(p) = input
                                .get("file_path")
                                .or_else(|| input.get("path"))
                                .and_then(Value::as_str)
                            {
                                push_unique(&mut read_files, p);
                            }
                        }
                    }
                    "Cmd" | "PowerShell" | "Bash" | "Shell" | "SandboxExec" => {
                        let verified = results.get(id).map(|(ok, output)| {
                            crate::edit_verify::command_succeeded(output, !*ok)
                        }).unwrap_or(false);
                        if verified {
                            if let Some(cmd) = input
                                .get("command")
                                .or_else(|| input.get("script"))
                                .and_then(Value::as_str)
                            {
                                push_unique(&mut verified_commands, cmd);
                            }
                        }
                    }
                    "TodoWrite" => {
                        if let Some(todos) =
                            input.get("todos").and_then(Value::as_array)
                        {
                            let mut next = Vec::new();
                            for t in todos {
                                let status = t
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .unwrap_or("pending");
                                if status == "completed" {
                                    continue;
                                }
                                if let Some(content) =
                                    t.get("content").and_then(Value::as_str)
                                {
                                    push_unique(&mut next, content);
                                }
                            }
                            pending_todos = next;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    HandoffSnapshot {
        objective: handoff_objective(slices),
        modified_files,
        verified_commands,
        read_files,
        pending_todos,
    }
}

pub(crate) fn handoff_snapshot_from_history(history: &[Value]) -> crate::handoff_reset::HandoffSnapshot {
    handoff_snapshot_from_slices(&[history])
}

pub(super) fn handoff_message_index(history: &[Value]) -> Option<usize> {
    history.iter().position(|m| {
        public_text(m)
            .map(|t| t.contains(crate::handoff_reset::HANDOFF_CARD_START))
            .unwrap_or(false)
    })
}

pub(super) fn replace_handoff_text(text: &mut String, card: &str) -> bool {
    let Some(start) = text.find(crate::handoff_reset::HANDOFF_CARD_START) else {
        return false;
    };
    let rest = &text[start..];
    let end = rest
        .find(crate::handoff_reset::HANDOFF_CARD_END)
        .map(|e| start + e + crate::handoff_reset::HANDOFF_CARD_END.len())
        .unwrap_or(text.len());
    if text[start..end] == *card {
        return false;
    }
    text.replace_range(start..end, card);
    true
}

pub(super) fn replace_handoff_in_message(msg: &mut Value, card: &str) -> bool {
    if let Some(Value::String(s)) = msg.get_mut("content") {
        return replace_handoff_text(s, card);
    }
    let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
        return false;
    };
    for block in blocks {
        if let Some(Value::String(s)) = block.get_mut("text") {
            if replace_handoff_text(s, card) {
                return true;
            }
        }
    }
    false
}

/// Insert (or optionally refresh) the structured handoff card without touching
/// the fixed prefix block at index 0.
pub(crate) fn upsert_handoff_card(
    history: &mut Vec<Value>,
    card: &str,
    replace_existing: bool,
) -> bool {
    if let Some(idx) = handoff_message_index(history) {
        if replace_existing {
            let mut msg = std::mem::take(&mut history[idx]);
            let changed = replace_handoff_in_message(&mut msg, card);
            history[idx] = msg;
            return changed;
        }
        return false;
    }
    let idx = leading_fixed_blocks(history.as_slice());
    matches!(pin_insert(history, idx, card), PinTarget::Inserted | PinTarget::Merged)
}

/// 65% high-water hook: pin the structured handoff card once when the context
/// ratio reaches the handoff waterline. Returns true if the card was inserted.
pub(crate) fn maybe_handoff_reset(history: &mut Vec<Value>, ratio: f64) -> bool {
    if !handoff_reset_due(ratio) {
        return false;
    }
    let snapshot = handoff_snapshot_from_history(history);
    if snapshot.is_empty() {
        return false;
    }
    let card = crate::handoff_reset::render_handoff_card(&snapshot);
    upsert_handoff_card(history, &card, false)
}
