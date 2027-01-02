//! Slot listing, start, launch overrides and `interrupt-active`.

use super::*;

pub(super) fn record_m8_metric(root: &Path, name: &str, value: u64, increment: bool) {
    let db_path = root.join("state").join("chat.db");
    if let Ok(journal) = turn_journal::Journal::open(&db_path) {
        if increment {
            let _ = journal.inc_metric(name, value);
        } else {
            let _ = journal.set_metric(name, value);
        }
    }
}

pub(super) fn slots(root: &Path) -> Response {
    // 会话在 chat.db 里的原始状态（未按前端 liveRunning 折成 completed）：
    // 用于「重新进入 AI 窗口」时的真实对账 —— daemon 进程常驻不代表回合在跑，
    // 只有库里还写着 running / waiting_approval 的绑定会话才需要恢复运行态并
    // 重开事件 socket，把队列里积压的帧（含 result）重新排空。
    let raw_statuses: std::collections::HashMap<String, String> = {
        let text = chat_history::list_meta_json(root);
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .map(|items| {
                items
                    .into_iter()
                    .filter_map(|item| {
                        let id = item.get("id").and_then(Value::as_str)?.to_string();
                        let status = item
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        Some((id, status))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut names: BTreeSet<String> = [agent::SLOT_MAIN, agent::SLOT_PET, agent::SLOT_SIDE]
        .into_iter()
        .map(str::to_string)
        .collect();
    if let Ok(guard) = known_slots().lock() {
        names.extend(guard.iter().cloned());
    }
    let items: Vec<Value> = names
        .into_iter()
        .map(|slot| {
            let running = agent::running_slot(&slot);
            // 控制中心靠 `sessionId` 把活跃会话归到桌宠 / AI 助手各自的卡片上。
            let session_id = bound_session_id(&slot).unwrap_or_default();
            let session_status = raw_statuses
                .get(&session_id)
                .cloned()
                .unwrap_or_default();
            json!({
                "slot": slot,
                "running": running,
                "sessionId": session_id,
                "sessionStatus": session_status,
            })
        })
        .collect();
    Response::ok(json!({ "ok": true, "slots": items }))
}

/// `POST /api/agent/:slot/start`，体里可带 `sessionId`。
///
/// 7.1-A：如果请求指明了一个与当前绑定不同的会话，而子进程已活着，先重启它
/// （清空内存 `history`）再报告成功。
pub(super) fn start_slot_route(root: &Path, slot: &str, body: &[u8]) -> Response {
    let payload = body_json(body).ok();
    let requested = payload.as_ref().and_then(|value| request_session_id(value));
    let previous = bound_session_id(slot);
    // Batch 2C：侧对话在发消息前会带 `cwd` / `model` / `provider`。这些是槽位级
    // 启动覆盖（只影响该槽位的 spawn，不改 `config/ai.json`），先记下来再启动；
    // 覆盖变了而进程还活着时，先停掉它 —— 否则新模型永远不会生效。
    if let Some(value) = payload.as_ref() {
        let incoming = request_launch_override(value);
        if !incoming.is_empty() {
            let before = agent::slot_launch_override(slot).unwrap_or_default();
            // 与旧覆盖合并：只带 model 的一次请求不该把之前的 cwd 抹掉。
            let merged = agent::SlotLaunchOverride {
                model: incoming.model.or_else(|| before.model.clone()),
                provider: incoming.provider.or_else(|| before.provider.clone()),
                cwd: incoming.cwd.or_else(|| before.cwd.clone()),
            };
            let changed = merged != before;
            agent::remember_slot_launch_override(slot, merged);
            if changed && slot == agent::SLOT_SIDE && agent::running_slot(slot) {
                agent::stop_slot(slot);
            }
        }
    }
    // 侧对话（SLOT_SIDE）切换了不同的 sessionId 时，向常驻进程原子下发 set_history
    // 以切换真 session_id 并清空旧上下文，彻底根除侧对话串台。
    if slot == agent::SLOT_SIDE {
        let switched = requested
            .as_deref()
            .is_some_and(|id| previous.as_deref() != Some(id));
        if let Some(id) = requested.as_deref() {
            bind_session_id(slot, id);
        }
        if agent::running_slot(slot) {
            if switched {
                if let Some(id) = requested.as_deref() {
                    let reset_line = json!({
                        "type": "set_history",
                        "session_id": id,
                        "messages": [],
                    })
                    .to_string();
                    let _ = agent::send_slot(slot, &reset_line);
                }
            }
            return Response::ok(json!({ "ok": true, "slot": slot }));
        }
    } else if let Some(id) = requested.as_deref() {
        bind_session_id(slot, id);
        restart_slot_for_switched_session(root, slot, previous.as_deref(), id);
    }
    match agent::start_slot(root, slot) {
        Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// Batch 2C：请求体里的槽位启动覆盖字段（`model` / `provider` / `cwd`）。
///
/// 空值 / 缺省一律视为「没指定」，不会把已有覆盖清掉。
pub(super) fn request_launch_override(value: &Value) -> agent::SlotLaunchOverride {
    let field = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .filter_map(|key| value.get(*key).and_then(Value::as_str))
            .find_map(non_empty_text)
    };
    agent::SlotLaunchOverride {
        model: field(&["model", "modelId", "model_id"]),
        provider: field(&["provider", "aiProvider", "ai_provider"]),
        cwd: field(&["cwd", "workdir", "workingDirectory"]),
    }
}


/// `{ runId, sessionId, turn, lastStep, interruptedAt, interruptedPrompt }` from an
/// explicit journal handle (used by `interrupt-active`, where the daemon may point
/// at a root other than the process-wide journal).
pub(super) fn resumable_run_from_journal(
    journal: &turn_journal::Journal,
    record: &turn_journal::RunRecord,
) -> Value {
    let snapshot = journal.load_run(&record.run_id).ok();
    let last_step = snapshot
        .as_ref()
        .map(lunac_agent::journal::last_step_summary)
        .unwrap_or_default();
    let prompt = snapshot
        .as_ref()
        .map(lunac_agent::journal::run_prompt)
        .unwrap_or_default();
    json!({
        "runId": record.run_id,
        "sessionId": record.session_id,
        "turn": record.turn,
        "lastStep": last_step,
        "interruptedAt": record.updated_at,
        "interruptedPrompt": prompt,
        "status": "interrupted",
    })
}

/// `POST /api/agent/interrupt-active`（2.7-A）。
///
/// 关软件 / 关 AI 插件的统一中断边界：
///   1. 停掉所有活着的 slot 子进程（被杀的 agent 永远不会再发 `result` 帧）；
///   2. `turn_journal` 中所有 `running` 行翻成 `suspended`，并逐会话写回
///      `status: "interrupted"` + `resumableRun`（runId / lastStep / interruptedAt /
///      interruptedPrompt）；
///   3. `chat.db` 中所有仍为 `running` / `waiting_approval` 的会话收敛为 `interrupted`，
///      绝不保留僵尸「运行中」。
pub(super) fn interrupt_active(root: &Path, _body: &[u8]) -> Response {
    // 1) stop every live slot process first.
    let mut stopped: Vec<String> = Vec::new();
    for name in agent::slot_names() {
        if agent::running_slot(&name) {
            agent::stop_slot(&name);
            stopped.push(name);
        }
    }

    // 2) journal → resumable, and stamp each session with its own descriptor.
    let db_path = root.join("state").join("chat.db");
    let mut interrupted: Vec<Value> = Vec::new();
    let journal_flipped = match turn_journal::Journal::open(&db_path) {
        Ok(journal) => {
            let flipped = journal.mark_stale_runs_interrupted().unwrap_or(0);
            if let Ok(runs) = journal.unfinished_runs() {
                for record in runs {
                    let descriptor = resumable_run_from_journal(&journal, &record);
                    if let Some(session_id) = descriptor["sessionId"].as_str() {
                        let _ = chat_history::update(root, session_id, |session| {
                            if let Some(object) = session.as_object_mut() {
                                object.insert("status".to_string(), json!("interrupted"));
                                object.insert("resumableRun".to_string(), descriptor.clone());
                            }
                        });
                    }
                    interrupted.push(descriptor);
                }
            }
            flipped
        }
        Err(_) => 0,
    };

    // 3) no chat.db row may keep a live status after this call.
    let sessions_interrupted = chat_history::interrupt_active_sessions(root).unwrap_or(0);

    Response::ok(json!({
        "ok": true,
        "stoppedSlots": stopped,
        "interruptedRuns": interrupted,
        "journalFlipped": journal_flipped,
        "sessionsInterrupted": sessions_interrupted,
    }))
}
