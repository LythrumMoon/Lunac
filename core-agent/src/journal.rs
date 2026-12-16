//! M7 turn journal bridge for `core-agent`.
//!
//! The agent writes one run per `run_query` invocation. Tool calls are recorded
//! before their side effect and committed after it; a repeated `tool_call_id`
//! with a committed row returns the cached result instead of executing twice.
//!
//! Journal path: `LUNAC_TURN_JOURNAL` (explicit), else `<root>/state/chat.db`,
//! else a temp database. Setting `LUNAC_TURN_JOURNAL=off` disables it.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use turn_journal::{Journal, RunSnapshot, ToolBegin};

static JOURNAL: OnceLock<Option<Journal>> = OnceLock::new();
static CURRENT_RUN: Mutex<Option<String>> = Mutex::new(None);
static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn journal_path() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("LUNAC_TURN_JOURNAL") {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("off") || trimmed == "0" {
            return None;
        }
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Some(root) = crate::install_root_dir() {
        return Some(root.join("state").join("chat.db"));
    }
    Some(std::env::temp_dir().join("lunac-turn-journal.db"))
}

/// Open the journal once per process (idempotent).
pub fn init() {
    let _ = JOURNAL.get_or_init(|| {
        let path = journal_path()?;
        Journal::open(&path).ok()
    });
}

fn journal() -> Option<&'static Journal> {
    JOURNAL.get_or_init(|| None).as_ref()
}

fn current_run() -> Option<String> {
    CURRENT_RUN.lock().ok().and_then(|guard| guard.clone())
}

fn set_current(run_id: Option<String>) {
    if let Ok(mut guard) = CURRENT_RUN.lock() {
        *guard = run_id;
    }
}

/// RAII guard: a normal exit calls `complete`; any early return / panic path
/// marks the run `suspended` so the daemon can offer a resume.
pub struct TurnGuard {
    run_id: String,
    finished: bool,
}

impl TurnGuard {
    pub fn checkpoint(&self, history: &[Value]) {
        let Some(journal) = journal() else { return };
        let payload = json!({ "history": history }).to_string();
        let _ = journal.append_event(&self.run_id, "running", "checkpoint", &payload);
    }

    pub fn complete(&mut self, paused: bool) {
        if let Some(journal) = journal() {
            let state = if paused { "suspended" } else { "completed" };
            let _ = journal.append_event(
                &self.run_id,
                state,
                "turn_end",
                &json!({ "paused": paused }).to_string(),
            );
            let _ = journal.finish_run(&self.run_id, state);
        }
        set_current(None);
        self.finished = true;
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if let Some(journal) = journal() {
            let _ = journal.append_event(
                &self.run_id,
                "suspended",
                "turn_end",
                &json!({ "reason": "process_exit" }).to_string(),
            );
            let _ = journal.finish_run(&self.run_id, "suspended");
            let _ = journal.inc_metric("unclean_exit_count", 1);
        }
        set_current(None);
    }
}

pub fn begin_turn(session_id: &str, turn: u64, prompt: &str) -> Option<TurnGuard> {
    let journal = journal()?;
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let run_id = format!("{session_id}-t{turn}-{}-{seq}", now_ms());
    let meta = json!({
        "prompt_chars": prompt.chars().count(),
        "prompt_head": prompt.chars().take(200).collect::<String>(),
        "pid": std::process::id(),
    })
    .to_string();
    journal.begin_run(&run_id, session_id, turn, &meta).ok()?;
    let _ = journal.append_event(
        &run_id,
        "running",
        "turn_start",
        &json!({ "prompt_chars": prompt.chars().count() }).to_string(),
    );
    set_current(Some(run_id.clone()));
    Some(TurnGuard {
        run_id,
        finished: false,
    })
}

/// Record a tool before execution; `Committed` must be reused, never re-run.
pub fn tool_begin(tool_call_id: &str, name: &str, input: &Value) -> Option<ToolBegin> {
    let journal = journal()?;
    let run_id = current_run()?;
    journal
        .begin_tool(&run_id, tool_call_id, name, &input.to_string())
        .ok()
}

pub fn tool_commit(tool_call_id: &str, result: &str, is_error: bool) {
    let (Some(journal), Some(run_id)) = (journal(), current_run()) else {
        return;
    };
    let _ = journal.commit_tool(&run_id, tool_call_id, result, is_error);
}

pub fn tool_fail(tool_call_id: &str, reason: &str) {
    let (Some(journal), Some(run_id)) = (journal(), current_run()) else {
        return;
    };
    let _ = journal.fail_tool(&run_id, tool_call_id, reason);
}

pub fn resume_snapshot(run_id: &str) -> Option<RunSnapshot> {
    let started = std::time::Instant::now();
    let j = journal()?;
    let snap = j.load_run(run_id).ok()?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = j.inc_metric("turn_resume_count", 1);
    let _ = j.set_metric("recovery_latency_ms", elapsed_ms);
    Some(snap)
}

#[allow(dead_code)]
pub fn record_stream_reconnect(succeeded: bool) {
    if let Some(j) = journal() {
        let _ = j.inc_metric("stream_reconnect_count", 1);
        if succeeded {
            let _ = j.inc_metric("stream_reconnect_success_count", 1);
        }
    }
}

#[allow(dead_code)]
pub fn record_steer(latency_ms: u64) {
    if let Some(j) = journal() {
        let _ = j.inc_metric("mid_turn_steer_count", 1);
        let _ = j.set_metric("steer_apply_latency_ms", latency_ms);
    }
}

/// A run that never reached a terminal state, as the daemon reports it to the
/// renderer so an interrupted turn can be re-attached after a restart.
#[derive(Debug, Clone)]
pub struct ResumableRun {
    pub run_id: String,
    pub session_id: String,
    pub turn: u64,
    pub state: String,
    /// Last thing the run was doing: the pending tool, else the last tool_use,
    /// else the prompt head. May be empty.
    pub last_step: String,
    pub interrupted_at: u64,
    /// Head of the prompt that started this run (`interruptedPrompt` on the
    /// renderer side). Empty when the journal row never recorded one.
    pub prompt: String,
}

/// Prompt head for a run: `meta_json.prompt_head` (written by `begin_turn`),
/// falling back to the `turn_start` event payload.
///
/// 2.7-A：中断后的 `resumableRun.interruptedPrompt` 就取这个值 —— 用户要能看出
/// 被中断的是哪一句提问，而不是只能看到一行工具名。
pub fn run_prompt(snapshot: &RunSnapshot) -> String {
    if let Ok(meta) = serde_json::from_str::<Value>(&snapshot.run.meta_json) {
        if let Some(head) = meta.get("prompt_head").and_then(Value::as_str) {
            let head = head.trim();
            if !head.is_empty() {
                return head.chars().take(200).collect();
            }
        }
    }
    snapshot
        .events
        .iter()
        .find(|event| event.event_kind == "turn_start")
        .and_then(|event| serde_json::from_str::<Value>(&event.payload_json).ok())
        .and_then(|payload| {
            payload
                .get("prompt_head")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Human-readable summary of what the run was doing when it stopped.
pub fn last_step_summary(snapshot: &RunSnapshot) -> String {
    if let Some(tool) = snapshot.tools.iter().rev().find(|tool| tool.status == "pending") {
        let head: String = tool.input_json.chars().take(160).collect();
        let head = head.trim();
        return if head.is_empty() {
            format!("{} (pending tool)", tool.tool_name)
        } else {
            format!("{}: {head}", tool.tool_name)
        };
    }
    if let Some(event) = snapshot
        .events
        .iter()
        .rev()
        .find(|event| event.event_kind == "tool_use" || event.event_kind == "assistant_delta")
    {
        let payload: Value = serde_json::from_str(&event.payload_json).unwrap_or(Value::Null);
        for key in ["name", "text", "tool_name"] {
            if let Some(text) = payload.get(key).and_then(Value::as_str) {
                let head = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !head.is_empty() {
                    return head.chars().take(160).collect();
                }
            }
        }
    }
    if let Some(event) = snapshot
        .events
        .iter()
        .find(|event| event.event_kind == "turn_start")
    {
        let payload: Value = serde_json::from_str(&event.payload_json).unwrap_or(Value::Null);
        if let Some(head) = payload.get("prompt_head").and_then(Value::as_str) {
            return head.chars().take(160).collect();
        }
    }
    String::new()
}

/// Every run that is still unfinished right now, newest first.
///
/// `running` rows only mean "live" inside the process that owns them, so the
/// daemon calls this right after boot (after `mark_stale_runs_interrupted`)
/// to tell the renderer what can be resumed.
pub fn resumable_runs() -> Vec<ResumableRun> {
    let Some(journal) = journal() else {
        return Vec::new();
    };
    let Ok(records) = journal.unfinished_runs() else {
        return Vec::new();
    };
    records
        .into_iter()
        .filter_map(|record| {
            let snapshot = journal.load_run(&record.run_id).ok();
            let last_step = snapshot
                .as_ref()
                .map(last_step_summary)
                .unwrap_or_default();
            Some(ResumableRun {
                run_id: record.run_id.clone(),
                session_id: record.session_id.clone(),
                turn: record.turn,
                state: record.state.clone(),
                last_step,
                interrupted_at: record.updated_at,
                prompt: snapshot.as_ref().map(run_prompt).unwrap_or_default(),
            })
        })
        .collect()
}

/// The resume descriptor for one run id, if it is still unfinished.
pub fn resumable_run(run_id: &str) -> Option<ResumableRun> {
    let journal = journal()?;
    let record = journal.run_record(run_id).ok()??;
    if record.state != "running" && record.state != "suspended" {
        return None;
    }
    let snapshot = journal.load_run(run_id).ok()?;
    Some(ResumableRun {
        run_id: record.run_id,
        session_id: record.session_id,
        turn: record.turn,
        state: record.state,
        last_step: last_step_summary(&snapshot),
        interrupted_at: record.updated_at,
        prompt: run_prompt(&snapshot),
    })
}

/// A `running` row can only belong to a dead process right after boot, so the
/// daemon flips them to `suspended` once and never again.
pub fn mark_stale_runs_interrupted() -> u64 {
    journal()
        .and_then(|journal| journal.mark_stale_runs_interrupted().ok())
        .unwrap_or(0)
}

/// The latest full-history checkpoint in a run (used by `--resume-run`).
pub fn checkpoint_history(snapshot: &RunSnapshot) -> Option<Vec<Value>> {
    snapshot
        .events
        .iter()
        .rev()
        .find(|event| event.event_kind == "checkpoint")
        .and_then(|event| serde_json::from_str::<Value>(&event.payload_json).ok())
        .and_then(|payload| payload.get("history").cloned())
        .and_then(|history| history.as_array().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use turn_journal::{EventRecord, RunRecord, ToolRecord};

    fn snapshot_with_checkpoint(history: Value) -> RunSnapshot {
        RunSnapshot {
            run: RunRecord {
                run_id: "r1".into(),
                session_id: "s1".into(),
                turn: 1,
                state: "suspended".into(),
                meta_json: "{}".into(),
                created_at: 0,
                updated_at: 0,
            },
            events: vec![
                EventRecord {
                    seq_id: 1,
                    state: "running".into(),
                    event_kind: "turn_start".into(),
                    payload_json: "{}".into(),
                    created_at: 0,
                },
                EventRecord {
                    seq_id: 2,
                    state: "running".into(),
                    event_kind: "checkpoint".into(),
                    payload_json: json!({ "history": history }).to_string(),
                    created_at: 0,
                },
            ],
            tools: Vec::<ToolRecord>::new(),
        }
    }

    #[test]
    fn checkpoint_history_uses_the_last_checkpoint() {
        let snapshot = snapshot_with_checkpoint(json!([
            { "role": "user", "content": "hi" }
        ]));
        let history = checkpoint_history(&snapshot).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0]["content"], "hi");
    }

    #[test]
    fn last_step_summary_prefers_the_pending_tool() {
        let mut snapshot = snapshot_with_checkpoint(json!([]));
        snapshot.tools.push(ToolRecord {
            tool_call_id: "t1".into(),
            tool_name: "Bash".into(),
            input_json: json!({ "command": "npm run build --watch" }).to_string(),
            status: "pending".into(),
            result_text: String::new(),
            is_error: false,
            result_hash: String::new(),
            created_at: 0,
            updated_at: 0,
        });
        let step = last_step_summary(&snapshot);
        // The command that was cut off is what the resume bar must name.
        assert!(step.starts_with("Bash:"), "got {step}");
        assert!(step.contains("npm run build"), "got {step}");
    }

    #[test]
    fn last_step_summary_falls_back_to_the_prompt_head() {
        let mut snapshot = snapshot_with_checkpoint(json!([]));
        snapshot.events[0].payload_json = json!({ "prompt_head": "重构 token 校验" }).to_string();
        assert_eq!(last_step_summary(&snapshot), "重构 token 校验");
    }

    /// 2.7-A：中断后的 `resumableRun.interruptedPrompt` 取自 `meta_json.prompt_head`
    /// （`begin_turn` 写进去的那一份），没有 meta 时退回 `turn_start` 事件。
    #[test]
    fn run_prompt_prefers_meta_and_falls_back_to_the_turn_start_event() {
        let mut snapshot = snapshot_with_checkpoint(json!([]));
        snapshot.run.meta_json = json!({ "prompt_head": "重建全文索引" }).to_string();
        assert_eq!(run_prompt(&snapshot), "重建全文索引");

        snapshot.run.meta_json = "{}".to_string();
        snapshot.events[0].payload_json = json!({ "prompt_head": "修一下登录" }).to_string();
        assert_eq!(run_prompt(&snapshot), "修一下登录");

        snapshot.events[0].payload_json = "{}".to_string();
        assert!(run_prompt(&snapshot).is_empty());
    }
}
