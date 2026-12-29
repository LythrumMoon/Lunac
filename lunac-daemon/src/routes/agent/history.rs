//! Chat history routes: list, save, search, snapshots and resumable runs.

use super::*;

pub fn history_list(root: &Path) -> Response {
    let mut sessions = parse_json(&chat_history::list_meta_json(root));
    // After a restart the newest turn of a conversation may have been cut off
    // mid-command. `turns` only keeps a completed answer, so without this the
    // window showed "已工作 · 2步" over an empty reply and no way to continue.
    attach_resumable_runs(&mut sessions);
    Response::ok(json!({
        "ok": true,
        "sessions": sessions,
    }))
}

/// `{ runId, sessionId, turn, lastStep, interruptedAt }` for one unfinished run.
pub(super) fn resumable_run_json(run: &lunac_agent::journal::ResumableRun) -> Value {
    json!({
        "runId": run.run_id,
        "sessionId": run.session_id,
        "turn": run.turn,
        "lastStep": run.last_step,
        "interruptedAt": run.interrupted_at,
        "interruptedPrompt": run.prompt,
        "status": "interrupted",
    })
}

/// Stamp `resumableRun` onto every listed session that still has an unfinished
/// journal run. Sessions that finished (or never ran) stay untouched.
pub(super) fn attach_resumable_runs(sessions: &mut Value) {
    let Some(list) = sessions.as_array_mut() else {
        return;
    };
    let runs = lunac_agent::journal::resumable_runs();
    if runs.is_empty() {
        return;
    }
    for item in list.iter_mut() {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        let Some(run) = runs.iter().find(|run| run.session_id == id) else {
            continue;
        };
        if let Some(object) = item.as_object_mut() {
            object.insert("resumableRun".to_string(), resumable_run_json(run));
        }
    }
}

/// The same `resumableRun` block for a single session payload.
pub(super) fn resumable_run_for_session(session_id: &str) -> Option<Value> {
    lunac_agent::journal::resumable_runs()
        .into_iter()
        .find(|run| run.session_id == session_id)
        .map(|run| resumable_run_json(&run))
}

pub fn history_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_history::upsert(root, &value) {
        Ok(()) => {
            // Batch 2 · 需求 2：**真实回合**也要落双快照。以前 `record_turn_snapshot`
            // 只有单测在调，生产里一次都没有 ⇒ 用户点「回滚」永远 404「这一轮没有可用的
            // 快照」、点「分支」必失败。这里在每轮落盘成功后补记一次。
            // 容错：快照写失败只打日志，绝不阻断对话保存（对话本身已经进库了）。
            record_turn_snapshot_best_effort(root, &value);
            Response::ok(json!({ "ok": true }))
        }
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// 每轮对话保存后补记该轮双快照（文件 + 对话）；任何失败只记日志。
///
/// `turn` 取 `chat_history::turn_count`（与「回滚到第 N 轮」同一套计数口径），
/// 文件清单取会话 payload 里的 `modifiedFiles`（编辑工具写入时已经记进台账）。
/// 相对路径按会话 `workspace` 解析（工具入参可能是相对工作区的路径），避免把
/// 快照记到数据根下的同名错误路径、回滚时还原不到真正的文件。
/// `turn < 1`（还没有任何一轮）直接跳过。
pub(super) fn snapshot_files_for_session(session: &Value) -> Vec<PathBuf> {
    let workspace = session
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    session
        .get("modifiedFiles")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(|raw| {
                    let path = PathBuf::from(raw);
                    if path.is_absolute() {
                        path
                    } else if let Some(workspace) = &workspace {
                        workspace.join(path)
                    } else {
                        path
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn record_turn_snapshot_best_effort(root: &Path, session: &Value) {
    let Some(id) = session.get("id").and_then(Value::as_str) else {
        return;
    };
    let turn = chat_history::turn_count(session);
    if turn < 1 {
        return;
    }
    let files = snapshot_files_for_session(session);
    if let Err(error) =
        agent_checkpoint::record_turn_snapshot(root, id, turn, &files, Some(session))
    {
        eprintln!("[lunac-daemon] 记录第 {turn} 轮双快照失败（{id}）: {error}");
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
