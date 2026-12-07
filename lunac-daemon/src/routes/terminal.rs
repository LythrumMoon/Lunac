//! Terminal session endpoints and the bidirectional `/ws/terminal/:id` bridge.

use std::io::{self, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use crate::ws;
use lunac_core::terminal;

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("GET", "sessions") => Response::ok(super::parse_json_string_or(&terminal::list_sessions_json())),
        ("POST", "start") => {
            let raw = match std::str::from_utf8(body) {
                Ok(raw) => raw,
                Err(error) => return Response::error("400 Bad Request", error.to_string()),
            };
            Response::ok(super::parse_json_string_or(&terminal::start_json(raw, root)))
        }
        ("POST", "write") => {
            let raw = match std::str::from_utf8(body) {
                Ok(raw) => raw,
                Err(error) => return Response::error("400 Bad Request", error.to_string()),
            };
            Response::ok(super::parse_json_string_or(&terminal::write_json(raw)))
        }
        ("POST", "resize") => {
            let raw = match std::str::from_utf8(body) {
                Ok(raw) => raw,
                Err(error) => return Response::error("400 Bad Request", error.to_string()),
            };
            Response::ok(super::parse_json_string_or(&terminal::resize_json(raw)))
        }
        ("GET", "read") => {
            let id = query_param(target, "id").unwrap_or_else(|| "default".to_string());
            Response::ok(super::parse_json_string_or(&terminal::read_session_json(&id)))
        }
        ("POST", "stop") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let id = value
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("default");
            Response::ok(super::parse_json_string_or(&terminal::stop_session_json(id)))
        }
        ("POST", "shutdown") => {
            terminal::shutdown();
            Response::ok(json!({ "ok": true }))
        }
        _ => Response::error("404 Not Found", "unknown terminal action"),
    }
}

/// Upgrade a `/ws/terminal/:id` request and bridge frames both ways.
pub fn serve_ws(mut stream: TcpStream, id: &str, headers: &str, root: &Path) -> io::Result<()> {
    let key = ws::header_value(headers, "sec-websocket-key").unwrap_or("");
    stream.write_all(ws::handshake_response(&ws::accept_for(key)).as_bytes())?;

    let start = terminal::start_json(
        &json!({ "id": id, "cols": 120, "rows": 30 }).to_string(),
        root,
    );
    let started: Value = serde_json::from_str(&start).unwrap_or(Value::Null);
    if started["ok"] != true {
        stream.write_all(&ws::text_frame(&json!({
            "type": "error",
            "id": id,
            "error": started["error"].as_str().unwrap_or("terminal start failed"),
        }).to_string()))?;
        stream.shutdown(std::net::Shutdown::Both).ok();
        return Ok(());
    }

    stream.write_all(&ws::text_frame(&json!({
        "type": "hello",
        "id": id,
        "ok": true,
    }).to_string()))?;
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    let mut input_buffer: Vec<u8> = Vec::new();

    loop {
        match ws::read_client_frame_buffered(&mut stream, &mut input_buffer) {
            Ok(Some((0x8, _))) => {
                stream.write_all(&ws::close_frame()).ok();
                break;
            }
            Ok(Some((0x9, payload))) => {
                stream.write_all(&ws::pong_frame(&payload))?;
            }
            Ok(Some((0x1, payload))) => {
                if let Ok(text) = String::from_utf8(payload) {
                    let control = serde_json::from_str::<Value>(&text).ok();
                    let mut handled = false;
                    if let Some(value) = control {
                        match value.get("type").and_then(Value::as_str) {
                            Some("resize") => {
                                let _ = terminal::resize_json(&value.to_string());
                                handled = true;
                            }
                            Some("input") => {
                                if let Some(data) = value.get("data").and_then(Value::as_str) {
                                    let _ = terminal::write_json(
                                        &json!({ "id": id, "data": data }).to_string(),
                                    );
                                }
                                handled = true;
                            }
                            _ => {}
                        }
                    }
                    if !handled {
                        let _ = terminal::write_json(
                            &json!({ "id": id, "data": text }).to_string(),
                        );
                    }
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }

        let read = terminal::read_session_json(id);
        if let Ok(value) = serde_json::from_str::<Value>(&read) {
            let data = value.get("data").and_then(Value::as_str).unwrap_or("");
            if !data.is_empty() {
                stream.write_all(&ws::text_frame(&json!({
                    "type": "output",
                    "id": id,
                    "data": data,
                }).to_string()))?;
            }
            if value.get("alive").and_then(Value::as_bool) == Some(false) {
                stream.write_all(&ws::text_frame(&json!({
                    "type": "exit",
                    "id": id,
                }).to_string()))?;
                break;
            }
        }
    }

    let _ = terminal::stop_session_json(id);
    stream.shutdown(std::net::Shutdown::Both).ok();
    Ok(())
}
