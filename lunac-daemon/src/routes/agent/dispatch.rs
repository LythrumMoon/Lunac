//! `/api/agent/*` router and the `/api/agent/session/*` dispatch.

use super::*;

/// Track 3.2：`pet` 槽子进程重启 / 会话切换时清掉「会话级稳定块已注入」记录，
/// 让下一轮重新注入最新的人格 / 记忆 / 剧情摘要（每轮 `user` 只发真实输入）。
///
/// `LUNAC_PET_SLOT=1` 由 `lunac_core::agent::launch_spec_for_slot` 在 `slot == "pet"`
/// 时显式注入子进程环境（见 `apply_slot_env`），daemon 侧不重复设，避免污染
/// 主聊天 / 侧对话继承到的进程环境。
fn reset_pet_session_context_when(slot: &str, fresh: bool) {
    if fresh && slot == agent::SLOT_PET {
        super::pet::reset_pet_session_context(slot);
    }
}

/// 桌宠轨道（`slot == "pet"`）自动绑定轻量工具档位 `pet_companion`。
///
/// 桌宠子进程只做陪伴对话，不该背着 `PowerShell` / `Edit` / `Read` / `ToolGateway`
/// 这些开发重工具（每轮固定前缀 + 可写盘的攻击面）。调用方**显式**在请求体里传了
/// `tool_profile` 时尊重调用方；否则绑定 `pet_companion`。
///
/// 只对 `pet` 槽生效：`chat0..chatN` 与 `side`（以及 `main`）一个字节都不动。
fn bind_pet_tool_profile(slot: &str, body: &[u8]) {
    if slot != agent::SLOT_PET {
        return;
    }
    let explicit = body_json(body)
        .ok()
        .and_then(|value| request_tool_profile(&value));
    let profile = explicit.as_deref().unwrap_or("pet_companion");
    if agent::slot_tool_profile(slot).as_deref() != Some(profile) {
        agent::remember_slot_tool_profile(slot, profile);
    }
}

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    let mut parts = rest.split('/');
    let head = parts.next().unwrap_or("");
    if head == "slots" {
        if method == "GET" {
            return slots(root);
        }
        return Response::error("404 Not Found", "unknown agent action");
    }
    // 2.7-A：关软件 / 关 AI 插件统一的中断边界。必须放在槽位归一之前 ——
    // `interrupt-active` 不是槽位名，落到 `normalize_slot` 会被当成 `main`。
    if head == "interrupt-active" {
        if method == "POST" {
            return interrupt_active(root, body);
        }
        return Response::error("404 Not Found", "unknown agent action");
    }
    // M8：`/api/agent/session/:id/rewind` / `fork`。必须放在槽位归一之前 ——
    // `session` 不是槽位名，落到 normalize_slot 会变成 `main`。
    if head == "session" {
        let tail = rest
            .strip_prefix("session")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return session_dispatch(root, method, tail, target, body);
    }
    if head == "history" || head == "search" {
        let tail = rest
            .strip_prefix(head)
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return chat_dispatch(root, method, head, tail, target, body);
    }
    if head == "subagents" {
        let tail = rest
            .strip_prefix("subagents")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return subagent_dispatch(root, method, tail, target, body);
    }
    if head == "runtime" {
        let tail = rest
            .strip_prefix("runtime")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        if method == "GET" && tail == "metrics" {
            let path = root.join("state").join("chat.db");
            return match turn_journal::Journal::open(&path) {
                Ok(journal) => match journal.runtime_metrics() {
                    Ok(m) => Response::ok(json!({
                        "ok": true,
                        "stream_reconnect_count": m.stream_reconnect_count,
                        "stream_reconnect_success_count": m.stream_reconnect_success_count,
                        "turn_resume_count": m.turn_resume_count,
                        "recovery_latency_ms": m.recovery_latency_ms,
                        "duplicate_tool_call_blocked": m.duplicate_tool_call_blocked,
                        "mid_turn_steer_count": m.mid_turn_steer_count,
                        "steer_apply_latency_ms": m.steer_apply_latency_ms,
                        "unclean_exit_count": m.unclean_exit_count,
                        "unfinished_runs_count": m.unfinished_runs_count,
                    })),
                    Err(error) => Response::error("500 Internal Server Error", error),
                },
                Err(error) => Response::error("500 Internal Server Error", error),
            };
        }
        return Response::error("404 Not Found", "unknown runtime action");
    }
    if head == "runs" {
        let tail = rest
            .strip_prefix("runs")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        if method == "GET" && tail == "unfinished" {
            let path = root.join("state").join("chat.db");
            return match turn_journal::Journal::open(&path) {
                Ok(journal) => match journal.unfinished_runs() {
                    Ok(runs) => {
                        let items: Vec<Value> = runs
                            .into_iter()
                            .map(|run| {
                                json!({
                                    "runId": run.run_id,
                                    "sessionId": run.session_id,
                                    "turn": run.turn,
                                    "state": run.state,
                                    "createdAt": run.created_at,
                                    "updatedAt": run.updated_at,
                                })
                            })
                            .collect();
                        Response::ok(json!({ "ok": true, "runs": items }))
                    }
                    Err(error) => Response::error("500 Internal Server Error", error),
                },
                Err(error) => Response::error("500 Internal Server Error", error),
            };
        }
        return Response::error("404 Not Found", "unknown runs action");
    }
    let slot = agent::normalize_slot(head);
    remember_slot(&slot);
    let action = parts.next().unwrap_or("");
    match (method, action) {
        ("GET", "status") => Response::ok(json!({
            "ok": true,
            "slot": slot,
            "running": agent::running_slot(&slot),
        })),
        ("POST", "start") => {
            // 冷启动或换会话 ⇒ 子进程带的是全新 history，会话级稳定块需要重新注入。
            // 桌宠槽先绑定轻量档位（`pet_companion`），再拉起子进程。
            bind_pet_tool_profile(&slot, body);
            let requested = body_json(body)
                .ok()
                .and_then(|value| request_session_id(&value));
            let switched = requested
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .is_some_and(|id| {
                    session_switched_slot(bound_session_id(&slot).as_deref(), id)
                });
            reset_pet_session_context_when(&slot, !agent::running_slot(&slot) || switched);
            start_slot_route(root, &slot, body)
        }
        // `interrupt` 是 `stop` 的同义动作（桌宠隐藏 / 退出时要停掉活跃会话）。
        ("POST", "stop") | ("POST", "interrupt") => {
            agent::stop_slot(&slot);
            reset_pet_session_context_when(&slot, true);
            // A killed agent emits no terminal frame, so nothing else would
            // clear the row: without this the session stayed `running` in
            // `chat.db` and the history sidebar kept listing it as 运行中 after
            // the user pressed 停止.
            update_session_status(root, &slot, "completed");
            // M3：父会话被停止 ⇒ 级联强杀它名下的所有活跃子代理（按进程树）。
            let mut killed = 0usize;
            if let Some(session_id) = bound_session_id(&slot) {
                killed += subagent::global().kill_children_for_parent(root, &session_id);
            }
            killed += subagent::global().kill_children_for_parent(root, &slot);
            Response::ok(json!({ "ok": true, "slot": slot, "killedChildren": killed }))
        }
        ("POST", "send") => send(root, &slot, body, false),
        // Ask a live agent to drop cached HTTP clients / DNS results without
        // restarting the whole conversation (used when the AI window closes or
        // the proxy configuration changes). A slot that is not running has no
        // cached network state, so the request still succeeds: the renderer
        // fires this from a cleanup effect and must never surface an error.
        ("POST", "network-refresh") => {
            let _ = agent::send_slot(&slot, "{\"type\":\"network_refresh\"}");
            Response::ok(json!({ "ok": true, "slot": slot, "refreshed": true }))
        }
        ("POST", "approval") => send(root, &slot, body, true),
        // B6：上下文压缩（对应 `/compact <关注点>`）。core-agent 侧的
        // `StdinKind::Compact` 支持 `{"type":"compact","focus":...}`，并且在当前
        // 步骤间隙安全消费（对话进行中也能压）；这里只做控制面分发。
        // 可选 body：`focus`、`sessionId`/`session_id`、`cwd`、`modelId`/`model_id`
        // （空 body / `{}` 合法）。
        //   · 空闲 + 有会话（请求带 sessionId 或该 slot 已绑定会话）⇒ 先按
        //     `POST /start` 同一套逻辑拉起子进程（带上会话 / 槽位启动覆盖），
        //     再把 compact 行写进 stdin（`autoStarted: true`）。
        //   · 空闲 + 无任何会话 ⇒ 保持 200 + `idle: true` 的向后兼容契约。
        //   · 运行中（含流式回合进行中）⇒ 直接写 stdin。
        // stdin 写不进去 -> 与 `send` 同口径 409 Conflict。
        ("POST", "compact") => {
            let line = match compact_line(body) {
                Ok(line) => line,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let requested = body_json(body)
                .ok()
                .and_then(|value| request_session_id(&value))
                .and_then(|id| non_empty_text(&id));
            // F3：会话的 agent 子进程没在跑（空闲 / 未启动）时不要当失败处理 ——
            // 前端会把 4xx 当成「上下文压缩失败」，早期还会在对话流里插一条带
            // Copy/Rewind/Fork 的假助手气泡。这里返回结构化状态（200 + idle），
            // 由上下文面板就地显示，绝不污染对话流。
            if !agent::running_slot(&slot) {
                let session = requested
                    .or_else(|| bound_session_id(&slot).and_then(|id| non_empty_text(&id)));
                // 没有任何可加载的历史会话（例如旧客户端只发 `{}`）⇒ 维持 idle。
                let Some(session_id) = session else {
                    return Response::ok(json!({
                        "ok": true,
                        "slot": slot,
                        "dispatched": false,
                        "idle": true,
                        "status": "idle",
                        "message": "当前会话没有运行中的 agent，发送一条消息后可压缩上下文。",
                    }));
                };
                // 空闲会话：绑定目标会话并按 `/start` 同一套逻辑拉起子进程
                // （`cwd` / `model` / `tool_profile` 等槽位覆盖一并生效），
                // 然后由 daemon 原子把 `chat.db` 里的完整历史消息 + 既有压缩摘要
                // 经 `set_history` 回放给子进程，再紧接着发送 `compact`，彻底消除
                // 「空闲压缩启动了空历史进程 ⇒ 0/0 空回执」的断链。
                bind_session_id(&slot, &session_id);
                reset_pet_session_context_when(&slot, true);
                let started = start_slot_route(root, &slot, body);
                if started.status != "200 OK" {
                    return started;
                }
                if let Some(session_doc) = load_session(root, &session_id) {
                    let messages = session_doc
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let compaction_summary = session_doc
                        .get("compactionSummary")
                        .or_else(|| session_doc.get("compaction_summary"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if !messages.is_empty() || compaction_summary.is_some() {
                        let mut set_hist = json!({
                            "type": "set_history",
                            "messages": messages,
                        });
                        if let Some(summary) = compaction_summary {
                            set_hist["compaction_summary"] = json!(summary);
                        }
                        if let Err(error) = agent::send_slot(&slot, &set_hist.to_string()) {
                            return Response::error("409 Conflict", error);
                        }
                    }
                }
                return match agent::send_slot(&slot, &line) {
                    Ok(()) => Response::ok(json!({
                        "ok": true,
                        "slot": slot,
                        "dispatched": true,
                        "idle": false,
                        "autoStarted": true,
                        "status": "dispatched",
                    })),
                    Err(error) => Response::error("409 Conflict", error),
                };
            }
            match agent::send_slot(&slot, &line) {
                Ok(()) => Response::ok(json!({
                    "ok": true,
                    "slot": slot,
                    "dispatched": true,
                    "idle": false,
                    "status": "dispatched",
                })),
                Err(error) => Response::error("409 Conflict", error),
            }
        }
        ("POST", "resume") => {
            bind_pet_tool_profile(&slot, body);
            // 块 ④：`preempt: true` ⇒ **原子抢占**。先按「停止」的同一套同步逻辑把上一回合
            // 掐掉（换代次 + 清空事件队列 + 杀子进程），再拉起新进程发新 prompt ——
            // 这样新连接上的 WebSocket 绝不会收到上一轮残留的 `stream_event` /
            // `assistant` / `result` 帧。缺省 `false` ⇒ 原有行为一字不变。
            let preempt = body_json(body)
                .ok()
                .and_then(|value| value.get("preempt").and_then(Value::as_bool))
                .unwrap_or(false);
            if preempt {
                agent::stop_slot(&slot);
                update_session_status(root, &slot, "completed");
            }
            // 抢占后重起 / 未运行 ⇒ 早于 start_slot 记下「下一轮重新注入会话块」。
            reset_pet_session_context_when(&slot, preempt || !agent::running_slot(&slot));
            if !agent::running_slot(&slot) {
                if let Err(error) = agent::start_slot(root, &slot) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
            send(root, &slot, body, false)
        }
        ("POST", "steer") => {
            let started = std::time::Instant::now();
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let message = value
                .get("message")
                .or_else(|| value.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if message.is_empty() {
                return Response::error("400 Bad Request", "message is required");
            }
            let payload = json!({
                "type": "steer",
                "message": format!("<steering_message>{message}</steering_message>"),
            })
            .to_string();
            let delivered = agent::send_slot(&slot, &payload).is_ok();
            let latency_ms = started.elapsed().as_millis() as u64;
            let db_path = root.join("state").join("chat.db");
            if let Ok(journal) = turn_journal::Journal::open(&db_path) {
                let _ = journal.inc_metric("mid_turn_steer_count", 1);
                let _ = journal.set_metric("steer_apply_latency_ms", latency_ms);
            }
            Response::ok(json!({
                "ok": true,
                "slot": slot,
                "delivered": delivered,
                "steer_apply_latency_ms": latency_ms,
            }))
        }
        ("POST", "resume-run") => {
            bind_pet_tool_profile(&slot, body);
            // 重启自愈：记下调用前是否已有活着的子进程，用于成功后决定是否把
            // `chat.db` 里该会话从 `interrupted` 翻回 `running`。
            let was_running = agent::running_slot(&slot);
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let run_id = value
                .get("run_id")
                .or_else(|| value.get("runId"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            // No run id: the renderer only knows "the last turn of this session
            // is unfinished". Fall back to the newest unfinished journal run of
            // the session (or of the whole daemon when the id is unknown) so the
            // click on 「继续执行」 still re-attaches instead of 400-ing.
            let session_id = value
                .get("session_id")
                .or_else(|| value.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let resolved = if run_id.is_empty() {
                lunac_agent::journal::resumable_runs()
                    .into_iter()
                    .find(|run| session_id.trim().is_empty() || run.session_id == session_id)
                    .map(|run| run.run_id)
                    .unwrap_or_default()
            } else {
                run_id.to_string()
            };
            if resolved.is_empty() {
                return Response::error("404 Not Found", "no_interrupted_run");
            }
            let descriptor = lunac_agent::journal::resumable_run(&resolved)
                .map(|run| resumable_run_json(&run))
                .unwrap_or_else(|| {
                    json!({
                        "runId": resolved,
                        "lastStep": "",
                        "interruptedAt": 0,
                        "status": "interrupted",
                    })
                });
            if let Some(session) = descriptor
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
            {
                bind_session_id(&slot, session);
            } else if !session_id.is_empty() {
                // journal 描述符没带会话 id 时用请求里的，保证下面状态回写有目标行。
                bind_session_id(&slot, &session_id);
            }
            match agent::start_slot_resume(root, &slot, &resolved) {
                Ok(()) => {
                    reset_pet_session_context_when(&slot, true);
                    // 重启自愈：子进程已按 `--resume-run` 接回未完成回合，但
                    // `interrupt-active` 把该会话写成了 `interrupted` —— 不翻回来
                    // 前端侧边栏会一直显示中断态。
                    if !was_running && !session_id.is_empty() {
                        update_session_status(root, &slot, "running");
                    }
                    Response::ok(json!({
                        "ok": true,
                        "slot": slot,
                        "runId": resolved,
                        "resumableRun": descriptor,
                    }))
                }
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ("GET", "events") => {
            let mut events = Vec::new();
            for _ in 0..64 {
                let Some(line) = agent::poll_slot(&slot) else {
                    break;
                };
                observe_agent_event(root, &slot, &line);
                super::pet_bootstrap::observe_pet_turn_frame(root, &slot, &line);
                events.push(serde_json::from_str::<Value>(&line).unwrap_or_else(|_| json!({ "raw": line })));
            }
            Response::ok(json!({ "ok": true, "slot": slot, "events": events }))
        }
        _ => Response::error("404 Not Found", "unknown agent action"),
    }
}

/// M8 双快照回滚 / 分叉路由。
///
///   · `POST /api/agent/session/:id/rewind`
///       body `{ "turn": N, "mode": "chat_only" | "files_only" | "both",
///               "dryRun": true|false }`
///   · `POST /api/agent/session/:id/fork`
///       body `{ "turn": N, "newSessionId": "optional-new-id" }`
pub(super) fn session_dispatch(
    root: &Path,
    method: &str,
    tail: &str,
    target: &str,
    body: &[u8],
) -> Response {
    let mut parts = tail.split('/');
    let Some(id) = parts.next().filter(|id| !id.trim().is_empty()) else {
        return Response::error("400 Bad Request", "session id is required");
    };
    let action = parts.next().unwrap_or("");
    match (method, action) {
        ("POST", "rewind") => session_rewind(root, id, target, body),
        ("POST", "fork") => session_fork(root, id, body),
        _ => Response::error("404 Not Found", "unknown session action"),
    }
}
