//! Terminal session endpoints and the bidirectional `/ws/terminal/:id` bridge.
//!
//! Wave 3 `P-TERM-1`：输出不再 50ms 轮询 `read_session_json`，而是订阅
//! `lunac_core::terminal` 的读者线程通道；连上 / 重连时先回放 64 KB 环形历史。

use std::io::{self, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use crate::ws;
use lunac_core::terminal;

/// 每个会话当前「在职」的 WebSocket 代际。
///
/// 一条断开又重连（面板收起 / 重挂载）时，新旧两条 socket 会同时挂着几十毫秒；
/// 这里只让每个会话最新的一条 socket 收取实时推送，旧的一条自己退场。历史回放
/// 已由 ring buffer 补齐，所以退场不会再丢输出。
static ATTACHED_EPOCH: AtomicU64 = AtomicU64::new(1);
static ATTACHED: std::sync::Mutex<Option<std::collections::HashMap<String, u64>>> =
    std::sync::Mutex::new(None);

fn attach(id: &str) -> u64 {
    let epoch = ATTACHED_EPOCH.fetch_add(1, Ordering::SeqCst);
    let mut guard = ATTACHED.lock().unwrap_or_else(|error| error.into_inner());
    guard.get_or_insert_with(std::collections::HashMap::new).insert(id.to_string(), epoch);
    epoch
}

fn is_current(id: &str, epoch: u64) -> bool {
    let guard = ATTACHED.lock().unwrap_or_else(|error| error.into_inner());
    guard
        .as_ref()
        .and_then(|map| map.get(id).copied())
        == Some(epoch)
}

fn detach(id: &str, epoch: u64) {
    let mut guard = ATTACHED.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(map) = guard.as_mut() {
        if map.get(id).copied() == Some(epoch) {
            map.remove(id);
        }
    }
}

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

    // Only create a session when the renderer has not already posted
    // `/api/terminal/start` for this id. Unconditionally starting here replaced a
    // live session with a fresh `cmd` in the daemon's default cwd, so the
    // renderer's `shell` / `cwd` / size were silently discarded on connect.
    let existing: Value =
        serde_json::from_str(&terminal::list_sessions_json()).unwrap_or(Value::Null);
    let already_running = existing["sessions"]
        .as_array()
        .map(|sessions| {
            sessions
                .iter()
                .any(|session| session["id"].as_str() == Some(id) && session["alive"] == true)
        })
        .unwrap_or(false);

    if !already_running {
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
    }

    // 订阅点：历史快照与实时通道在同一把锁里注册，既无空洞也不重复。
    let subscription = match terminal::subscribe_session(id) {
        Ok(subscription) => subscription,
        Err(reason) => {
            stream.write_all(&ws::text_frame(&json!({
                "type": "error",
                "id": id,
                "error": reason,
            }).to_string()))?;
            stream.shutdown(std::net::Shutdown::Both).ok();
            return Ok(());
        }
    };

    stream.write_all(&ws::text_frame(&json!({
        "type": "hello",
        "id": id,
        "ok": true,
        "mode": subscription.mode,
        "pid": subscription.pid,
        "alive": subscription.alive,
    }).to_string()))?;
    if !subscription.history.is_empty() {
        stream.write_all(&ws::text_frame(&json!({
            "type": "output",
            "id": id,
            "data": subscription.history,
            "replay": true,
        }).to_string()))?;
    }
    if !subscription.alive {
        stream.write_all(&ws::text_frame(&json!({
            "type": "exit",
            "id": id,
        }).to_string()))?;
        stream.shutdown(std::net::Shutdown::Both).ok();
        return Ok(());
    }

    // 读写分离全双工：输入读线程纯阻塞等待前端按键（0 次/秒空转、按键 0ms 延迟）；
    // 输出主循环阻塞在 `subscription.receiver.recv_timeout(500ms)`（空闲唤醒降 50 倍）。
    let mut shell_exited = false;
    let epoch = attach(id);
    let ws_closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader_handle = if let Ok(mut read_stream) = stream.try_clone() {
        let ws_closed_reader = ws_closed.clone();
        let mut pong_stream = stream.try_clone().ok();
        let term_id = id.to_string();
        Some(std::thread::spawn(move || {
            let _ = read_stream.set_read_timeout(None);
            let mut input_buffer: Vec<u8> = Vec::new();
            loop {
                match ws::read_client_frame_buffered(&mut read_stream, &mut input_buffer) {
                    Ok(Some((0x8, _))) => {
                        if let Some(ref mut ps) = pong_stream {
                            let _ = ps.write_all(&ws::close_frame());
                        }
                        break;
                    }
                    Ok(Some((0x9, payload))) => {
                        if let Some(ref mut ps) = pong_stream {
                            if ps.write_all(&ws::pong_frame(&payload)).is_err() {
                                break;
                            }
                        }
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
                                                &json!({ "id": term_id, "data": data }).to_string(),
                                            );
                                        }
                                        handled = true;
                                    }
                                    _ => {}
                                }
                            }
                            if !handled {
                                let _ = terminal::write_json(
                                    &json!({ "id": term_id, "data": text }).to_string(),
                                );
                            }
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
            ws_closed_reader.store(true, std::sync::atomic::Ordering::SeqCst);
        }))
    } else {
        None
    };

    loop {
        if !is_current(id, epoch) || ws_closed.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }

        // 低延迟推送：读者线程把解码后的文本塞进通道，这里阻塞到有数据或 500ms 存活检查。
        match subscription.receiver.recv_timeout(Duration::from_millis(500)) {
            Ok(text) => {
                if !text.is_empty() {
                    if stream
                        .write_all(&ws::text_frame(&json!({
                            "type": "output",
                            "id": id,
                            "data": text,
                        }).to_string()))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // 超时只用来检查 shell 是否已经退出；仍先把队列里的尾部输出排空。
                if !terminal::session_alive(id) {
                    while let Ok(text) = subscription.receiver.try_recv() {
                        if !text.is_empty() {
                            let _ = stream.write_all(&ws::text_frame(&json!({
                                "type": "output",
                                "id": id,
                                "data": text,
                            }).to_string()));
                        }
                    }
                    let _ = stream.write_all(&ws::text_frame(&json!({
                        "type": "exit",
                        "id": id,
                    }).to_string()));
                    shell_exited = true;
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // 读者线程结束（shell 退出 / 被 stop）：排空队列后如实发 exit。
                while let Ok(text) = subscription.receiver.try_recv() {
                    if !text.is_empty() {
                        let _ = stream.write_all(&ws::text_frame(&json!({
                            "type": "output",
                            "id": id,
                            "data": text,
                        }).to_string()));
                    }
                }
                let _ = stream.write_all(&ws::text_frame(&json!({
                    "type": "exit",
                    "id": id,
                }).to_string()));
                shell_exited = true;
                break;
            }
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    if let Some(handle) = reader_handle {
        let _ = handle.join();
    }

    if shell_exited && !terminal::session_alive(id) {
        let _ = terminal::stop_session_json(id);
    }
    detach(id, epoch);
    stream.shutdown(std::net::Shutdown::Both).ok();
    Ok(())
}
