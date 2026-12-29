//! Session rewind / fork endpoints (M8 dual snapshots).

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RewindMode {
    ChatOnly,
    FilesOnly,
    Both,
}

impl RewindMode {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat_only" | "chat-only" | "chat" => Some(Self::ChatOnly),
            "files_only" | "files-only" | "files" => Some(Self::FilesOnly),
            "both" | "" => Some(Self::Both),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ChatOnly => "chat_only",
            Self::FilesOnly => "files_only",
            Self::Both => "both",
        }
    }

    fn includes_chat(self) -> bool {
        matches!(self, Self::ChatOnly | Self::Both)
    }

    fn includes_files(self) -> bool {
        matches!(self, Self::FilesOnly | Self::Both)
    }
}

pub(super) fn value_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(number) = value.get(*key).and_then(Value::as_u64) {
            return Some(number);
        }
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            if let Ok(number) = text.trim().parse::<u64>() {
                return Some(number);
            }
        }
    }
    None
}

pub(super) fn value_bool(value: &Value, keys: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(flag) = value.get(*key).and_then(Value::as_bool) {
            return Some(flag);
        }
    }
    None
}

pub(super) fn parse_chat_session(root: &Path, id: &str) -> Option<Value> {
    let raw = chat_history::session_json(root, id);
    if raw.trim() == "null" {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

pub(super) fn message_count(session: &Value) -> usize {
    session
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

pub(super) fn session_rewind(root: &Path, id: &str, target: &str, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let turn = value_u64(&value, &["turn", "toTurn", "to_turn", "targetTurn"])
        .or_else(|| query_param(target, "turn").and_then(|raw| raw.parse::<u64>().ok()));
    let Some(turn) = turn else {
        return Response::error("400 Bad Request", "turn is required");
    };
    let mode_raw = value
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("both");
    let Some(mode) = RewindMode::parse(mode_raw) else {
        return Response::error(
            "400 Bad Request",
            "mode must be chat_only, files_only or both",
        );
    };
    let dry_run = value_bool(&value, &["dryRun", "dry_run", "dryrun"]).unwrap_or(false);
    // Batch 2 · 需求 2：缺文件快照时不再一律 404。
    //   · `files_only` 必须有快照（没有文件基线就真的没东西可还原）⇒ 仍报 404；
    //   · `chat_only` / `both` 允许回落到 `chat_history`（纯问答轮次、老会话本来就没有
    //     文件快照），`chat_only` 更是连文件清单都不需要。
    let snapshot = match agent_checkpoint::latest_turn_snapshot(root, id, turn) {
        Ok(snapshot) => Some(snapshot),
        Err(error) => {
            if mode == RewindMode::FilesOnly {
                return Response::error("404 Not Found", error);
            }
            None
        }
    };
    let diffs = snapshot
        .as_ref()
        .map(agent_checkpoint::preview_snapshot)
        .unwrap_or_default();
    let changed_files = diffs.iter().filter(|diff| diff.changed).count();
    let current = parse_chat_session(root, id);
    let current_messages = current.as_ref().map(message_count).unwrap_or(0);
    let (current_turns, target_turns, history_removed) =
        chat_history::preview_turn_rewind(root, id, turn).unwrap_or((0, turn, 0));
    let target_messages = match snapshot.as_ref().and_then(|snapshot| snapshot.chat.as_ref()) {
        Some(chat) => message_count(chat),
        None => current_messages.saturating_sub(history_removed),
    };
    let messages_removed = current_messages.saturating_sub(target_messages);
    let checkpoint_files = snapshot
        .as_ref()
        .map(|snapshot| snapshot.files.len())
        .unwrap_or(0);

    let preview = json!({
        "turn": turn,
        "mode": mode.as_str(),
        "dryRun": dry_run,
        "files": if mode.includes_files() { Value::Array(diffs.iter().map(|diff| json!({
            "path": diff.path,
            "changed": diff.changed,
            "existedTarget": diff.existed_target,
            "targetSha256": diff.target_sha256,
            "currentSha256": diff.current_sha256,
        })).collect()) } else { json!([]) },
        "changedFiles": changed_files,
        "chat": {
            "currentTurns": current_turns,
            "targetTurns": target_turns,
            "currentMessages": current_messages,
            "targetMessages": target_messages,
            "messagesRemoved": messages_removed,
        },
        "checkpointFilesSaved": checkpoint_files,
    });
    if dry_run {
        return Response::ok(preview);
    }

    // 安全纪律：回滚任何文件 / 对话之前，先把**当前状态**另存为 pre-rewind 快照。
    let files: Vec<PathBuf> = snapshot
        .as_ref()
        .map(|snapshot| {
            snapshot
                .files
                .iter()
                .map(|file| PathBuf::from(&file.path))
                .collect()
        })
        .unwrap_or_default();
    let started = Instant::now();
    let backup = match agent_checkpoint::save_pre_rewind_snapshot(
        root,
        id,
        turn,
        &files,
        current.as_ref(),
    ) {
        Ok(path) => path,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };

    let mut files_restored = 0usize;
    if mode.includes_files() {
        let Some(snapshot) = snapshot.as_ref() else {
            return Response::error("404 Not Found", "这一轮没有可用的文件快照");
        };
        match agent_checkpoint::restore_snapshot_files(root, snapshot) {
            Ok(count) => files_restored = count,
            Err(error) => return Response::error("500 Internal Server Error", error),
        }
    }
    if mode.includes_chat() {
        // 有快照里的对话就整份还原（含 turns / steps）；没有快照（或快照里没存对话）
        // 就退回 `chat_history` 的截断式回滚 —— 纯问答轮次 / 老会话一样能回滚。
        match snapshot.as_ref().and_then(|snapshot| snapshot.chat.as_ref()) {
            Some(chat) => {
                let mut restored = chat.clone();
                if let Some(object) = restored.as_object_mut() {
                    object.insert("id".to_string(), json!(id));
                    object.insert("updatedAt".to_string(), json!(now_millis()));
                    object.insert("status".to_string(), json!("completed"));
                }
                if let Err(error) = chat_history::upsert(root, &restored) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
            None => {
                if let Err(error) = chat_history::rewind_to_turn(root, id, turn) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
        }
    }
    let restore_ms = started.elapsed().as_millis() as u64;
    record_m8_metric(root, "rewind_restore_ms", restore_ms, false);
    record_m8_metric(root, "checkpoint_files_saved", checkpoint_files as u64, true);

    Response::ok(json!({
        "ok": true,
        "turn": turn,
        "mode": mode.as_str(),
        "dryRun": false,
        "filesRestored": files_restored,
        "changedFiles": changed_files,
        "preRewindBackup": backup.to_string_lossy(),
        "rewind_restore_ms": restore_ms,
        "preview": preview,
    }))
}

pub(super) fn session_fork(root: &Path, id: &str, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let turn = value_u64(&value, &["turn", "fromTurn", "from_turn", "targetTurn"]);
    let Some(turn) = turn else {
        return Response::error("400 Bad Request", "turn is required");
    };
    // Batch 2 · 需求 2：没有回合快照（历史老会话 / 纯问答轮次）时不再直接 404 ——
    // 分支只需要 `chat_history` 里截断到目标 `turn` 的对话副本，本来就是自足的。
    let snapshot = agent_checkpoint::latest_turn_snapshot(root, id, turn).ok();
    let requested = value
        .get("newSessionId")
        .or_else(|| value.get("new_session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let new_id = requested
        .map(str::to_string)
        .unwrap_or_else(|| format!("{id}-fork-{}", now_millis()));
    if new_id == id {
        return Response::error("400 Bad Request", "fork session id must differ from source");
    }
    let forked = match snapshot.as_ref().and_then(|snapshot| snapshot.chat.as_ref()) {
        Some(chat) => match chat_history::fork_from_chat(root, id, chat, &new_id, turn) {
            Ok(session) => session,
            Err(error) => return Response::error("500 Internal Server Error", error),
        },
        None => match chat_history::fork_to_turn(root, id, turn, &new_id) {
            Ok(session) => session,
            Err(error) => return Response::error("500 Internal Server Error", error),
        },
    };
    let snapshots_copied = agent_checkpoint::clone_snapshots_upto(root, id, &new_id, turn)
        .unwrap_or(0);
    Response::ok(json!({
        "ok": true,
        "sessionId": new_id,
        "forkedFrom": id,
        "turn": turn,
        "turns": chat_history::turn_count(&forked),
        "messageCount": message_count(&forked),
        "checkpointFilesCopied": snapshots_copied,
    }))
}
