//! Event streaming transport: `/ws/agent/:slot`, `send` and `/api/chat/*`.

use super::*;

/// Upgrade `/ws/agent/:slot` and stream the slot's raw JSON event queue.
#[allow(dead_code)]
pub fn serve_ws(
    stream: std::net::TcpStream,
    slot: &str,
    headers: &str,
    root: &Path,
) -> std::io::Result<()> {
    serve_ws_from(stream, slot, headers, root, None)
}

/// 支持 `?after_seq=<n>` 游标断点续传的 WebSocket 推流（非破坏性读取 `event_log`）。
///
/// 窗口隐藏/重显、断线重连或多连接并行订阅时，每条连接各自维护 `cursor_seq`，
/// 不再因单队列 `pop_front` 互相抢帧或丢帧；daemon 侧的 `observe_agent_event`
/// 通过 `claim_slot_observed` 保证每条 `seq` 严格只计费、只落盘一次。
pub fn serve_ws_from(
    mut stream: std::net::TcpStream,
    slot: &str,
    headers: &str,
    root: &Path,
    after_seq: Option<u64>,
) -> std::io::Result<()> {
    use std::time::Duration;
    let slot = agent::normalize_slot(slot);
    let key = crate::ws::header_value(headers, "sec-websocket-key").unwrap_or("");
    stream.write_all(
        crate::ws::handshake_response(&crate::ws::accept_for(key)).as_bytes(),
    )?;
    let latest_seq = agent::slot_latest_seq(&slot);
    // 明确携带 `after_seq` 时从该游标精确续传；首次未带 `after_seq` 时从 0 补齐当前代次所有未消费帧。
    let mut cursor_seq = after_seq.unwrap_or(0);
    stream.write_all(&crate::ws::text_frame(
        &json!({
            "type": "hello",
            "slot": slot,
            "running": agent::running_slot(&slot),
            "latestSeq": latest_seq,
        })
        .to_string(),
    ))?;

    // 读写分离全双工：读线程阻塞等客户端 Close/Ping/断开（零 50ms 轮询）；
    // 主写循环阻塞在槽位 Condvar 上（有帧 <0.1ms 瞬推，空闲时 0 次/秒无效唤醒）。
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader_handle = if let Ok(mut read_stream) = stream.try_clone() {
        let closed_reader = closed.clone();
        let slot_reader = slot.clone();
        let mut pong_stream = stream.try_clone().ok();
        Some(std::thread::spawn(move || {
            let _ = read_stream.set_read_timeout(None);
            loop {
                match crate::ws::read_client_frame(&mut read_stream) {
                    Ok(Some((0x8, _))) => {
                        if let Some(ref mut ps) = pong_stream {
                            let _ = ps.write_all(&crate::ws::close_frame());
                        }
                        break;
                    }
                    Ok(Some((0x9, payload))) => {
                        if let Some(ref mut ps) = pong_stream {
                            if ps.write_all(&crate::ws::pong_frame(&payload)).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
            closed_reader.store(true, std::sync::atomic::Ordering::SeqCst);
            agent::notify_slot_waiters(&slot_reader);
        }))
    } else {
        None
    };

    loop {
        if closed.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        let batch = agent::wait_slot_events_since(&slot, cursor_seq, Duration::from_secs(5));
        if closed.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        for (seq, line) in batch {
            cursor_seq = seq;
            if agent::claim_slot_observed(&slot, seq) {
                observe_agent_event(root, &slot, &line);
                super::pet_bootstrap::observe_pet_turn_frame(root, &slot, &line);
            }
            // 以 `{ seq, event }` 包装推送：`ChatHost` 已原生兼容 `parsed.event ?? parsed`，
            // 并能从 `parsed.seq` 精确推进断点游标。
            let envelope = match serde_json::from_str::<Value>(&line) {
                Ok(event_val) => json!({ "seq": seq, "event": event_val }).to_string(),
                Err(_) => line,
            };
            if stream.write_all(&crate::ws::text_frame(&envelope)).is_err() {
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
                break;
            }
        }
    }
    stream.shutdown(std::net::Shutdown::Both).ok();
    if let Some(handle) = reader_handle {
        let _ = handle.join();
    }
    Ok(())
}

/// B6：把 `POST /api/agent/{slot}/compact` 的可选 body 折成发给 core-agent 的一行 JSON。
///
/// 空 body / `{}` / `{"focus":"  "}` 都合法 ⇒ `{"type":"compact"}`；
/// `focus` 非空才带上。请求体里其它字段（`sessionId` / `cwd` / `modelId` 等）只服务
/// 于控制面（空闲自启 / 槽位覆盖），绝不透传给 core-agent。非法 JSON 返回错误串
/// （上层映射成 400）。
pub(super) fn compact_line(body: &[u8]) -> Result<String, String> {
    let value = body_json(body)?;
    let focus = value
        .get("focus")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|focus| !focus.is_empty());
    Ok(match focus {
        Some(focus) => json!({ "type": "compact", "focus": focus }),
        None => json!({ "type": "compact" }),
    }
    .to_string())
}

pub(super) fn send(root: &Path, slot: &str, body: &[u8], approval: bool) -> Response {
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
            Some(prompt) => pet_scoped_user_line(root, slot, &value, prompt),
            None => line,
        }
    } else {
        line
    };
    if line.trim().is_empty() {
        return Response::error("400 Bad Request", "line or approval fields are required");
    }
    // 7.1-A：记下本次请求之前该 slot 绑定的会话，用来判断是否换会话。
    let previous_session = bound_session_id(slot);
    let requested_session = request_session_id(&value);
    // Persist the user turn before handing it to the agent. The row must exist
    // even when the slot is not running yet (send will then return 409).
    if !approval && persists_history(slot) {
        if let Some(prompt) = user_prompt_from_request(&value) {
            if let Err(error) = persist_user_turn(root, slot, &prompt, requested_session.clone()) {
                eprintln!("[lunac-daemon] persist chat session failed (slot={slot}): {error}");
            }
        }
    }
    // 7.1-A：同一 slot 换到另一个会话 ⇒ 强制重启子进程，清空内存 history。
    // `side` 不落盘：重启只会白白丢掉它的上下文，故跳过（start 路由已按此处理）。
    if !approval && slot != agent::SLOT_SIDE {
        let next_session = requested_session
            .clone()
            .or_else(|| bound_session_id(slot));
        if let Some(next) = next_session {
            restart_slot_for_switched_session(root, slot, previous_session.as_deref(), &next);
        }
    }
    // 同会话内切换内核（CleanCore ↔ HeavyCore）：前端把用户选择映射成
    // `tool_profile` 随请求体下传。非空且与该 slot 当前生效档位不同时，
    // 带着原 session id 重启子进程，让 `LUNAC_TOOL_PROFILE` 真正生效。
    if !approval {
        if let Some(profile) = request_tool_profile(&value) {
            if agent::slot_tool_profile(slot).as_deref() != Some(profile.as_str()) {
                if agent::running_slot(slot) {
                    let session_id = request_session_id(&value)
                        .or_else(|| bound_session_id(slot))
                        .unwrap_or_default();
                    if let Err(error) =
                        agent::restart_slot_with_profile(root, slot, &profile, &session_id)
                    {
                        eprintln!("[lunac-daemon] tool profile restart failed (slot={slot}): {error}");
                    }
                } else {
                    // 还没起进程：只记住档位，下一次 start 直接带上。
                    agent::remember_slot_tool_profile(slot, &profile);
                }
            }
        }
    }
    match agent::send_slot(slot, &line) {
        Ok(()) => {
            // Wave 2：`pet` 槽手动对话回合登记 —— 主动看屏 / 触摸在这里就被
            // 归类为非手动，绝不进入自举提炼的轮次计数器。
            if !approval && slot == agent::SLOT_PET {
                let raw_prompt = user_prompt_from_request(&value).unwrap_or_default();
                let source_text = if raw_prompt.trim().is_empty() {
                    line.as_str()
                } else {
                    raw_prompt.as_str()
                };
                super::pet_bootstrap::note_pet_turn_request(root, slot, &value, source_text);
            }
            Response::ok(json!({ "ok": true, "slot": slot }))
        }
        Err(error) => Response::error("409 Conflict", error),
    }
}

pub(super) fn chat_dispatch(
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
            let mut value = parse_json(&session);
            if let (Some(object), Some(resumable)) = (
                value.as_object_mut(),
                resumable_run_for_session(id),
            ) {
                object.insert("resumableRun".to_string(), resumable);
            }
            Response::ok(json!({ "ok": true, "session": value }))
        }
        ("DELETE", "") => {
            // M3：删除父会话前先级联强杀其活跃子代理，避免留下孤儿进程。
            let killed = subagent::global().kill_children_for_parent(root, id);
            match chat_history::delete(root, id) {
                Ok(()) => Response::ok(json!({ "ok": true, "killedChildren": killed })),
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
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
