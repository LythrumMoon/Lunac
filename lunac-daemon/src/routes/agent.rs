//! Agent slot lifecycle and chat history endpoints.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::{agent, chat_history, session_export};

/// Longest title kept when the first user prompt becomes the session title.
const SESSION_TITLE_CHARS: usize = 48;

/// Session ids bound to live agent slots.
///
/// `POST /api/agent/:slot/send` from the Electron client only carries the raw
/// stream-json line, not a session id. The daemon therefore remembers which
/// `chat.db` row it created for each slot and reuses it for later turns.
static SLOT_SESSION_IDS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn slot_session_ids() -> &'static Mutex<HashMap<String, String>> {
    SLOT_SESSION_IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bound_session_id(slot: &str) -> Option<String> {
    slot_session_ids()
        .lock()
        .ok()?
        .get(slot)
        .cloned()
}

fn bind_session_id(slot: &str, id: &str) {
    if let Ok(mut guard) = slot_session_ids().lock() {
        guard.insert(slot.to_string(), id.to_string());
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// `side` and `pet` are transient helper surfaces; only `main` / `chat<N>`
/// represent conversations that belong in the sidebar.
fn persists_history(slot: &str) -> bool {
    slot != agent::SLOT_SIDE && slot != agent::SLOT_PET
}

fn parse_json(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!([]))
}

fn non_empty_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Pull text out of the shapes the agent protocol accepts for message
/// content: a plain string, a list of `{type:"text", text}` blocks, or a
/// nested object.
fn content_text(content: &Value) -> Option<String> {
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
fn user_prompt_from_line(value: &Value) -> Option<String> {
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
fn user_prompt_from_request(value: &Value) -> Option<String> {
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

fn request_session_id(value: &Value) -> Option<String> {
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

fn is_default_title(title: &str) -> bool {
    let title = title.trim();
    title.is_empty()
        || title == "Untitled"
        || title == "New chat"
        || title == "未命名会话"
}

fn session_title(prompt: &str) -> String {
    let compact = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = compact.chars().take(SESSION_TITLE_CHARS).collect();
    if compact.chars().count() > SESSION_TITLE_CHARS {
        title.push_str("...");
    }
    title
}

fn load_session(root: &Path, id: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(&chat_history::session_json(root, id)).ok()?;
    value.is_object().then_some(value)
}

fn resolve_session_id(slot: &str, requested: Option<String>) -> String {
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
fn persist_user_turn(
    root: &Path,
    slot: &str,
    prompt: &str,
    requested_id: Option<String>,
) -> Result<String, String> {
    let id = resolve_session_id(slot, requested_id);
    let now = now_millis();
    let mut session = load_session(root, &id).unwrap_or_else(|| {
        json!({
            "id": id,
            "createdAt": now,
            "updatedAt": now,
            "messages": [],
        })
    });
    let Some(object) = session.as_object_mut() else {
        return Err("chat session payload is not an object".to_string());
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
        messages.push(json!({ "role": "user", "content": prompt }));
    }

    chat_history::upsert(root, &session)?;
    Ok(id)
}

/// Keep the bound session's status in step with the live agent lifecycle.
fn update_session_status(root: &Path, slot: &str, status: &str) {
    let Some(id) = bound_session_id(slot) else {
        return;
    };
    let Some(mut session) = load_session(root, &id) else {
        return;
    };
    let Some(object) = session.as_object_mut() else {
        return;
    };
    object.insert("status".to_string(), Value::String(status.to_string()));
    object.insert("updatedAt".to_string(), json!(now_millis()));
    if let Err(error) = chat_history::upsert(root, &session) {
        eprintln!("[lunac-daemon] update chat session status failed ({id}): {error}");
    }
}

fn observe_agent_event(root: &Path, slot: &str, line: &str) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let status = match value.get("type").and_then(Value::as_str).unwrap_or("") {
        "control_request" => "waiting_approval",
        "control_response" => "running",
        "result" => "completed",
        _ => return,
    };
    update_session_status(root, slot, status);
}

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    let mut parts = rest.split('/');
    let head = parts.next().unwrap_or("");
    if head == "slots" {
        return slots();
    }
    if head == "history" || head == "search" {
        let tail = rest
            .strip_prefix(head)
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return chat_dispatch(root, method, head, tail, target, body);
    }
    let slot = agent::normalize_slot(head);
    let action = parts.next().unwrap_or("");
    match (method, action) {
        ("GET", "status") => Response::ok(json!({
            "ok": true,
            "slot": slot,
            "running": agent::running_slot(&slot),
        })),
        ("POST", "start") => match agent::start_slot(root, &slot) {
            Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ("POST", "stop") => {
            agent::stop_slot(&slot);
            Response::ok(json!({ "ok": true, "slot": slot }))
        }
        ("POST", "send") => send(root, &slot, body, false),
        // Ask a live agent to drop cached HTTP clients / DNS results without
        // restarting the whole conversation (used when the AI window closes or
        // the proxy configuration changes).
        ("POST", "network-refresh") => {
            match agent::send_slot(&slot, "{\"type\":\"network_refresh\"}") {
                Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
                Err(error) => Response::error("409 Conflict", error),
            }
        }
        ("POST", "approval") => send(root, &slot, body, true),
        ("POST", "resume") => {
            if !agent::running_slot(&slot) {
                if let Err(error) = agent::start_slot(root, &slot) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
            send(root, &slot, body, false)
        }
        ("GET", "events") => {
            let mut events = Vec::new();
            for _ in 0..64 {
                let Some(line) = agent::poll_slot(&slot) else {
                    break;
                };
                observe_agent_event(root, &slot, &line);
                events.push(serde_json::from_str::<Value>(&line).unwrap_or_else(|_| json!({ "raw": line })));
            }
            Response::ok(json!({ "ok": true, "slot": slot, "events": events }))
        }
        _ => Response::error("404 Not Found", "unknown agent action"),
    }
}

fn slots() -> Response {
    let items: Vec<Value> = ["main", "pet", "side"]
        .into_iter()
        .map(|slot| json!({ "slot": slot, "running": agent::running_slot(slot) }))
        .collect();
    Response::ok(json!({ "ok": true, "slots": items }))
}

/// Upgrade `/ws/agent/:slot` and stream the slot's raw JSON event queue.
pub fn serve_ws(
    mut stream: std::net::TcpStream,
    slot: &str,
    headers: &str,
    root: &Path,
) -> std::io::Result<()> {
    use std::time::Duration;
    let slot = agent::normalize_slot(slot);
    let key = crate::ws::header_value(headers, "sec-websocket-key").unwrap_or("");
    stream.write_all(
        crate::ws::handshake_response(&crate::ws::accept_for(key)).as_bytes(),
    )?;
    stream.write_all(&crate::ws::text_frame(
        &json!({
            "type": "hello",
            "slot": slot,
            "running": agent::running_slot(&slot),
        })
        .to_string(),
    ))?;
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    loop {
        while let Some(line) = agent::poll_slot(&slot) {
            observe_agent_event(root, &slot, &line);
            stream.write_all(&crate::ws::text_frame(&line))?;
        }
        match crate::ws::read_client_frame(&mut stream) {
            Ok(Some((0x8, _))) => {
                stream.write_all(&crate::ws::close_frame()).ok();
                break;
            }
            Ok(Some((0x9, payload))) => {
                stream.write_all(&crate::ws::pong_frame(&payload))?;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    stream.shutdown(std::net::Shutdown::Both).ok();
    Ok(())
}

fn send(root: &Path, slot: &str, body: &[u8], approval: bool) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let line = value
        .get("line")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if approval {
                let request_id = value
                    .get("request_id")
                    .or_else(|| value.get("requestId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let behavior = value
                    .get("behavior")
                    .and_then(Value::as_str)
                    .unwrap_or("allow");
                let updated = value
                    .get("updatedInput")
                    .cloned()
                    .unwrap_or(Value::Null);
                json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": request_id,
                        "response": {
                            "behavior": behavior,
                            "updatedInput": updated,
                        }
                    }
                })
                .to_string()
            } else {
                String::new()
            }
        });
    // Plain `prompt` / `text` / `message` callers get the same user line the
    // Electron client sends explicitly.
    let line = if line.trim().is_empty() && !approval {
        match user_prompt_from_request(&value) {
            Some(prompt) => json!({
                "type": "user",
                "message": { "role": "user", "content": prompt },
            })
            .to_string(),
            None => line,
        }
    } else {
        line
    };
    if line.trim().is_empty() {
        return Response::error("400 Bad Request", "line or approval fields are required");
    }
    // Persist the user turn before handing it to the agent. The row must exist
    // even when the slot is not running yet (send will then return 409).
    if !approval && persists_history(slot) {
        if let Some(prompt) = user_prompt_from_request(&value) {
            let requested = request_session_id(&value);
            if let Err(error) = persist_user_turn(root, slot, &prompt, requested) {
                eprintln!("[lunac-daemon] persist chat session failed (slot={slot}): {error}");
            }
        }
    }
    match agent::send_slot(slot, &line) {
        Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
        Err(error) => Response::error("409 Conflict", error),
    }
}

fn chat_dispatch(
    root: &Path,
    method: &str,
    head: &str,
    tail: &str,
    target: &str,
    body: &[u8],
) -> Response {
    if head == "search" {
        if method == "GET" {
            return history_search(root, target);
        }
        return Response::error("404 Not Found", "unknown chat action");
    }
    if tail.is_empty() {
        return match method {
            "GET" => history_list(root),
            "POST" => history_save(root, body),
            _ => Response::error("404 Not Found", "unknown chat action"),
        };
    }
    let mut parts = tail.split('/');
    let Some(id) = parts.next() else {
        return Response::error("400 Bad Request", "history id is required");
    };
    let sub = parts.next().unwrap_or("");
    match (method, sub) {
        ("GET", "") => {
            let session = chat_history::session_json(root, id);
            if session.trim() == "null" {
                return Response::error("404 Not Found", "session_not_found");
            }
            Response::ok(json!({ "ok": true, "session": parse_json(&session) }))
        }
        ("DELETE", "") => match chat_history::delete(root, id) {
            Ok(()) => Response::ok(json!({ "ok": true })),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ("GET", "export") => {
            let session = chat_history::session_json(root, id);
            if session.trim() == "null" {
                return Response::error("404 Not Found", "session_not_found");
            }
            let value = parse_json(&session);
            Response::ok(json!({
                "ok": true,
                "export": parse_json(&session_export::export_json(root, &value)),
            }))
        }
        ("GET", "trace") => {
            let session = chat_history::session_json(root, id);
            if session.trim() == "null" {
                return Response::error("404 Not Found", "session_not_found");
            }
            let value = parse_json(&session);
            Response::ok(json!({
                "ok": true,
                "trace": parse_json(&session_export::trace_json(&value)),
            }))
        }
        _ => Response::error("404 Not Found", "unknown chat action"),
    }
}

pub fn history_list(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "sessions": parse_json(&chat_history::list_meta_json(root)),
    }))
}

pub fn history_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_history::upsert(root, &value) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn history_search(root: &Path, target: &str) -> Response {
    let query = query_param(target, "q").unwrap_or_default();
    let tags = query_param(target, "tags")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let date = query_param(target, "date");
    let session = query_param(target, "session");
    let task = query_param(target, "task");
    let limit = query_param(target, "limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20);
    let text = chat_history::search_text_filtered(
        root,
        &query,
        &tags,
        date.as_deref(),
        session.as_deref(),
        task.as_deref(),
        limit,
    );
    Response::ok(json!({ "ok": true, "text": text }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-daemon-agent-history-{tag}-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    fn user_line(prompt: &str) -> String {
        json!({
            "type": "user",
            "message": { "role": "user", "content": prompt },
        })
        .to_string()
    }

    fn listed(root: &Path) -> Value {
        let response = history_list(root);
        assert_eq!(response.status, "200 OK");
        serde_json::from_str(&response.body).expect("history JSON")
    }

    #[test]
    fn chat0_send_persists_a_session_that_history_lists_immediately() {
        let root = temp_root("chat0");
        slot_session_ids().lock().unwrap().remove("chat0");
        let prompt = "Refactor daemon chat history";

        let body = json!({ "line": user_line(prompt) }).to_string();
        let response = dispatch(
            &root,
            "POST",
            "chat0/send",
            "/api/agent/chat0/send",
            body.as_bytes(),
        );
        // No agent.exe is running in this test, but the user turn must already
        // be durable when send reports that the slot is not started.
        assert_eq!(response.status, "409 Conflict", "{}", response.body);

        let listing = listed(&root);
        let sessions = listing["sessions"].as_array().expect("sessions array");
        assert_eq!(sessions.len(), 1, "the send must create exactly one row");
        let session = &sessions[0];
        assert_eq!(session["title"], prompt);
        assert_eq!(session["messageCount"], 1);
        assert_eq!(session["status"], "running");
        assert!(session["updatedAt"].as_u64().unwrap_or(0) > 0);
        let id = session["id"].as_str().expect("session id").to_string();

        let saved: Value =
            serde_json::from_str(&chat_history::session_json(&root, &id)).expect("saved session");
        assert_eq!(saved["messages"][0]["role"], "user");
        assert_eq!(saved["messages"][0]["content"], prompt);

        // A second prompt on the same slot extends the bound row instead of
        // creating another session, and keeps the first-prompt title.
        let second = json!({ "line": user_line("Add a regression test") }).to_string();
        let _ = dispatch(
            &root,
            "POST",
            "chat0/send",
            "/api/agent/chat0/send",
            second.as_bytes(),
        );
        let listing = listed(&root);
        let sessions = listing["sessions"].as_array().expect("sessions array");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], id);
        assert_eq!(sessions[0]["messageCount"], 2);
        assert_eq!(sessions[0]["title"], prompt);

        let saved: Value =
            serde_json::from_str(&chat_history::session_json(&root, &id)).expect("saved session");
        assert_eq!(saved["messages"][1]["content"], "Add a regression test");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_session_id_and_plain_prompt_are_persisted() {
        let root = temp_root("explicit");
        let body = json!({
            "sessionId": "session-from-electron",
            "prompt": "Plain prompt body without a stream-json line",
        })
        .to_string();
        let response = dispatch(
            &root,
            "POST",
            "main/send",
            "/api/agent/main/send",
            body.as_bytes(),
        );
        assert_eq!(response.status, "409 Conflict", "{}", response.body);

        let listing = listed(&root);
        let sessions = listing["sessions"].as_array().expect("sessions array");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], "session-from-electron");
        assert_eq!(sessions[0]["title"], "Plain prompt body without a stream-json line");
        assert_eq!(sessions[0]["messageCount"], 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn side_and_pet_sends_do_not_pollute_history() {
        let root = temp_root("side-pet");
        for slot in ["side", "pet"] {
            let body = json!({ "line": user_line("transient helper turn") }).to_string();
            let target = format!("/api/agent/{slot}/send");
            let rest = format!("{slot}/send");
            let response = dispatch(&root, "POST", &rest, &target, body.as_bytes());
            assert_eq!(response.status, "409 Conflict", "{}", response.body);
        }
        let listing = listed(&root);
        assert_eq!(listing["sessions"].as_array().expect("sessions").len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
