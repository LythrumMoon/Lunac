//! Agent slot lifecycle and chat history endpoints.

use std::io::Write;
use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::{agent, chat_history, session_export};

fn parse_json(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!([]))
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
        ("POST", "send") => send(&slot, body, false),
        // Ask a live agent to drop cached HTTP clients / DNS results without
        // restarting the whole conversation (used when the AI window closes or
        // the proxy configuration changes).
        ("POST", "network-refresh") => {
            match agent::send_slot(&slot, "{\"type\":\"network_refresh\"}") {
                Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
                Err(error) => Response::error("409 Conflict", error),
            }
        }
        ("POST", "approval") => send(&slot, body, true),
        ("POST", "resume") => {
            if !agent::running_slot(&slot) {
                if let Err(error) = agent::start_slot(root, &slot) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
            send(&slot, body, false)
        }
        ("GET", "events") => {
            let mut events = Vec::new();
            for _ in 0..64 {
                let Some(line) = agent::poll_slot(&slot) else {
                    break;
                };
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

fn send(slot: &str, body: &[u8], approval: bool) -> Response {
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
    if line.trim().is_empty() {
        return Response::error("400 Bad Request", "line or approval fields are required");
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
