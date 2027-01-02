//! Slot/session binding state, text helpers and session persistence.

use super::*;

/// Longest title kept when the first user prompt becomes the session title.
pub(super) const SESSION_TITLE_CHARS: usize = 48;

/// Session ids bound to live agent slots.
///
/// `POST /api/agent/:slot/send` from the Electron client only carries the raw
/// stream-json line, not a session id. The daemon therefore remembers which
/// `chat.db` row it created for each slot and reuses it for later turns.
pub(super) static SLOT_SESSION_IDS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

pub(super) fn slot_session_ids() -> &'static Mutex<HashMap<String, String>> {
    SLOT_SESSION_IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Slot names the daemon has seen at least once.
///
/// `main` / `pet` / `side` are always reported; per-conversation slots such as
/// `chat0` only exist after the first request for them, so remembering the
/// normalized name keeps `GET /api/agent/slots` in step with the renderer even
/// when the slot is not running yet.
pub(super) static KNOWN_SLOTS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

pub(super) fn known_slots() -> &'static Mutex<BTreeSet<String>> {
    KNOWN_SLOTS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

pub(super) fn remember_slot(slot: &str) {
    if let Ok(mut guard) = known_slots().lock() {
        guard.insert(slot.to_string());
    }
}

pub(super) fn bound_session_id(slot: &str) -> Option<String> {
    slot_session_ids()
        .lock()
        .ok()?
        .get(slot)
        .cloned()
}

pub(super) fn bind_session_id(slot: &str, id: &str) {
    if let Ok(mut guard) = slot_session_ids().lock() {
        guard.insert(slot.to_string(), id.to_string());
    }
}

/// 7.1-A：传入的 `session_id` 是否与该 slot 之前绑定的不同。
///
/// `previous` 为空（该 slot 还没绑过会话）不算换会话 —— 新 slot 的第一次提问本来
/// 就会绑定一个全新会话。
pub(super) fn session_switched_slot(previous: Option<&str>, requested: &str) -> bool {
    match previous.map(str::trim).filter(|prev| !prev.is_empty()) {
        Some(prev) => prev != requested.trim(),
        None => false,
    }
}

/// 7.1-A：同一个 slot 换到另一个会话时，强制重启它的子进程。
///
/// `agent.exe` 把对话 `history` 存在进程内存里：只把 chat.db 指向新行而不重启，
/// 下一条无主语指令（“再试一次 / 继续”）依然会落在上一个会话的上下文上。
pub(super) fn restart_slot_for_switched_session(
    root: &Path,
    slot: &str,
    previous: Option<&str>,
    next: &str,
) {
    if !session_switched_slot(previous, next) {
        return;
    }
    if !agent::running_slot(slot) {
        return;
    }
    if let Err(error) = agent::restart_slot_for_new_session(root, slot, next) {
        eprintln!("[lunac-daemon] slot {slot} session switch restart failed: {error}");
    }
}

pub(super) fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// `side` and `pet` are transient helper surfaces; only `main` / `chat<N>`
/// represent conversations that belong in the sidebar.
pub(super) fn persists_history(slot: &str) -> bool {
    slot != agent::SLOT_SIDE && slot != agent::SLOT_PET
}

pub(super) fn parse_json(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!([]))
}

pub(super) fn non_empty_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Pull text out of the shapes the agent protocol accepts for message
/// content: a plain string, a list of `{type:"text", text}` blocks, or a
/// nested object.
pub(super) fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => non_empty_text(text),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(content_text).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(object) => {
            for key in ["text", "content"] {
                if let Some(value) = object.get(key) {
                    if let Some(text) = content_text(value) {
                        return Some(text);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Extract a user prompt from one stream-json line. Control responses and
/// assistant / result events are deliberately ignored.
pub(super) fn user_prompt_from_line(value: &Value) -> Option<String> {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(
        kind,
        "control_request" | "control_response" | "assistant" | "result" | "system"
    ) {
        return None;
    }
    if let Some(role) = value
        .get("message")
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
    {
        if role != "user" {
            return None;
        }
    }
    if let Some(message) = value.get("message") {
        if let Some(text) = content_text(message) {
            return Some(text);
        }
    }
    if let Some(content) = value.get("content") {
        if let Some(text) = content_text(content) {
            return Some(text);
        }
    }
    for key in ["prompt", "text"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(text) = non_empty_text(text) {
                return Some(text);
            }
        }
    }
    None
}

/// Extract a user prompt from the HTTP request body. `line` is the normal
/// shape; `prompt` / `text` / `message` are accepted for other callers.
pub(super) fn user_prompt_from_request(value: &Value) -> Option<String> {
    if let Some(line) = value.get("line").and_then(Value::as_str) {
        if let Ok(parsed) = serde_json::from_str::<Value>(line) {
            return user_prompt_from_line(&parsed);
        }
        return non_empty_text(line);
    }
    if let Some(message) = value.get("message") {
        if let Some(role) = message.get("role").and_then(Value::as_str) {
            if role != "user" {
                return None;
            }
        }
        if let Some(text) = content_text(message) {
            return Some(text);
        }
    }
    for key in ["prompt", "text"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(text) = non_empty_text(text) {
                return Some(text);
            }
        }
    }
    None
}

/// 读一段 JSON 文件；缺失 / 损坏一律当空对象。
pub(super) fn read_json_file(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null)
}

pub(super) fn request_session_id(value: &Value) -> Option<String> {
    for key in ["session_id", "sessionId", "session"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(id) = non_empty_text(text) {
                return Some(id);
            }
        }
    }
    let line = value.get("line").and_then(Value::as_str)?;
    let parsed: Value = serde_json::from_str(line).ok()?;
    non_empty_text(parsed.get("session_id").and_then(Value::as_str).unwrap_or(""))
}

pub(super) fn is_default_title(title: &str) -> bool {
    let title = title.trim();
    title.is_empty()
        || title == "Untitled"
        || title == "New chat"
        || title == "未命名会话"
}

/// 请求体里显式指定的工具档位（由前端的内核选择映射而来）。
/// 空值视为未指定，交给后端选路器决定。
pub(super) fn request_tool_profile(value: &Value) -> Option<String> {
    for key in ["tool_profile", "toolProfile"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(profile) = non_empty_text(text) {
                return Some(profile);
            }
        }
    }
    None
}

pub(super) fn session_title(prompt: &str) -> String {
    let compact = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = compact.chars().take(SESSION_TITLE_CHARS).collect();
    if compact.chars().count() > SESSION_TITLE_CHARS {
        title.push_str("...");
    }
    title
}

pub(super) fn load_session(root: &Path, id: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(&chat_history::session_json(root, id)).ok()?;
    value.is_object().then_some(value)
}

pub(super) fn resolve_session_id(slot: &str, requested: Option<String>) -> String {
    if let Some(id) = requested {
        bind_session_id(slot, &id);
        return id;
    }
    if let Some(id) = bound_session_id(slot) {
        return id;
    }
    let id = format!("{slot}-{}", now_millis());
    bind_session_id(slot, &id);
    id
}

/// Create or extend the `chat.db` row for the prompt the user just sent.
///
/// The first prompt becomes the title, later prompts append a user turn and
/// bump `updatedAt`, so `GET /api/chat/history` sees the session immediately.
///
/// This runs BEFORE the agent streams anything, and the renderer overwrites the
/// whole payload when the turn finishes. The insert therefore re-reads the row
/// right before writing, and the append goes through `chat_history::update`
/// (read-modify-write under the store's write lock), so it can never restore a
/// stale snapshot over fields the renderer already saved.
pub(super) fn persist_user_turn(
    root: &Path,
    slot: &str,
    prompt: &str,
    requested_id: Option<String>,
) -> Result<String, String> {
    let id = resolve_session_id(slot, requested_id);
    let now = now_millis();
    let fresh = || {
        json!({
            "id": id,
            "createdAt": now,
            "updatedAt": now,
            "messages": [],
        })
    };
    let apply = |session: &mut Value| {
        let Some(object) = session.as_object_mut() else {
            return;
        };
        object.insert("id".to_string(), Value::String(id.clone()));
        if object.get("createdAt").and_then(Value::as_u64).unwrap_or(0) == 0 {
            object.insert("createdAt".to_string(), json!(now));
        }
        let title_missing = object
            .get("title")
            .and_then(Value::as_str)
            .map(is_default_title)
            .unwrap_or(true);
        if title_missing {
            object.insert("title".to_string(), Value::String(session_title(prompt)));
        }
        object.insert("updatedAt".to_string(), json!(now));
        object.insert("status".to_string(), json!("running"));
        object.insert("slot".to_string(), Value::String(slot.to_string()));

        let messages = object
            .entry("messages".to_string())
            .or_insert_with(|| json!([]));
        if !messages.is_array() {
            *messages = json!([]);
        }
        if let Some(messages) = messages.as_array_mut() {
            // The renderer persists the outgoing question itself, moments before
            // this call. Appending unconditionally produced the question twice.
            let already_last = messages.last().is_some_and(|last| {
                last.get("role").and_then(Value::as_str) == Some("user")
                    && last.get("content").and_then(Value::as_str) == Some(prompt)
            });
            if !already_last {
                messages.push(json!({ "role": "user", "content": prompt }));
            }
        }
    };

    let existing = load_session(root, &id).filter(Value::is_object);
    if existing.is_some() {
        // Read-modify-write inside the store's write lock: the payload is
        // re-read there, so nothing the renderer saved in the meantime is lost.
        chat_history::update(root, &id, apply)?;
        return Ok(id);
    }
    // No usable row yet: create it, then append the same way so a renderer
    // save that lands between the two steps still wins on top of ours.
    chat_history::upsert(root, &fresh())?;
    chat_history::update(root, &id, apply)?;
    Ok(id)
}

/// Keep the bound session's status in step with the live agent lifecycle.
///
/// The status frame (`result`) is the last thing the agent emits — exactly when
/// the renderer POSTs the finished transcript. This used to re-save the whole
/// payload it had read a moment earlier, which put the pre-answer snapshot back:
/// after a restart the newest turn showed the question without its reply.
/// It now touches `status` / `updatedAt` only, on top of the current row.
pub(super) fn update_session_status(root: &Path, slot: &str, status: &str) {
    let Some(id) = bound_session_id(slot) else {
        return;
    };
    // Status-only touch: the row's payload can be hundreds of KB (turns, steps,
    // compaction cards) and rebuilding it just to flip two keys meant a full
    // read + JSON round-trip + `trim_session` on every terminal agent event.
    let result = chat_history::touch_status(root, &id, status);
    if let Err(error) = result {
        eprintln!("[lunac-daemon] update chat session status failed ({id}): {error}");
    }
}

pub(super) fn observe_agent_event(root: &Path, slot: &str, line: &str) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    // 压缩摘要由 daemon 原子持久化到 `chat.db`，确保重开会话 / ContextTab / 后续空闲压缩
    // 都能直接水合真实压缩态，不再只靠前端瞬态回写。
    if kind == "system"
        && value.get("subtype").and_then(Value::as_str) == Some("context_compacted")
    {
        if let Some(summary) = value
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(id) = bound_session_id(slot) {
                let summary_owned = summary.to_string();
                let compacted_at = value
                    .get("compactedAtMs")
                    .or_else(|| value.get("compacted_at_ms"))
                    .and_then(Value::as_u64)
                    .unwrap_or_else(now_millis);
                let _ = chat_history::update(root, &id, |session| {
                    if let Some(obj) = session.as_object_mut() {
                        obj.insert("compactionSummary".to_string(), json!(summary_owned));
                        obj.insert("compactedAtMs".to_string(), json!(compacted_at));
                    }
                });
            }
        }
        return;
    }
    let status = match kind {
        "control_request" => "waiting_approval",
        "control_response" => "running",
        // Every shape that ends a turn must settle the row: the agent used to
        // finish with `turn_end` / `done` / `error` often enough that
        // `chat.db` kept `status: "running"` and the history list showed a
        // finished conversation as 运行中 until the next prompt rewrote it.
        "result" | "turn_end" | "turn_complete" | "done" | "error" | "agent_stopped" => "completed",
        _ => return,
    };
    // Batch 2 / 用量落盘：`result` 帧是唯一带 `usage` 的终态帧。记账失败绝不
    // 影响对话 —— `usage::append` 的 Err 只打日志。
    if kind == "result" {
        record_turn_usage(root, slot, &value);
        // Slice S1a：普通 AI 会话（非桌宠 / 非子代理）收尾时，若用户开了
        // `chat.selfEvolve`，节流跑一次后台静默反思（0 Token、绝不阻塞）。
        if persists_history(slot) {
            maybe_auto_evolve(root);
            if let Some(sid) = bound_session_id(slot) {
                crate::routes::chat::maybe_auto_summarize_title(root, &sid);
            }
        }
    }
    update_session_status(root, slot, status);
}
