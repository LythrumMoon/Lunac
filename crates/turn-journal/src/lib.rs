//! M7 persistent turn journal.
//!
//! One row per turn/run, one append-only row per event, and one row per tool
//! call with a stable idempotency key (`tool_call_id`). The journal is stored in
//! the same SQLite database as `chat.db` (or any path the caller supplies).
//!
//! States:
//!   run:  running | suspended | completed | failed | cancelled
//!   tool: pending | committed | failed
//!
//! `begin_tool` returns the existing committed result when the same
//! `(run_id, tool_call_id)` is seen again; resume code can then skip the side
//! effect instead of writing twice.

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    pub run_id: String,
    pub session_id: String,
    pub turn: u64,
    pub state: String,
    pub meta_json: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRecord {
    pub seq_id: u64,
    pub state: String,
    pub event_kind: String,
    pub payload_json: String,
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRecord {
    pub tool_call_id: String,
    pub tool_name: String,
    pub input_json: String,
    pub status: String,
    pub result_text: String,
    pub is_error: bool,
    pub result_hash: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolBegin {
    /// First time this tool call is seen for the run.
    New,
    /// A previous attempt started the tool but never committed it. The caller
    /// must verify the side effect before retrying.
    Pending(ToolRecord),
    /// Already committed: reuse the recorded result, never run the side effect.
    Committed(ToolRecord),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeMetrics {
    pub stream_reconnect_count: u64,
    pub stream_reconnect_success_count: u64,
    pub turn_resume_count: u64,
    pub recovery_latency_ms: u64,
    pub duplicate_tool_call_blocked: u64,
    pub mid_turn_steer_count: u64,
    pub steer_apply_latency_ms: u64,
    pub unclean_exit_count: u64,
    pub unfinished_runs_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSnapshot {
    pub run: RunRecord,
    pub events: Vec<EventRecord>,
    pub tools: Vec<ToolRecord>,
}

pub struct Journal {
    conn: Mutex<Connection>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn hash_text(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

impl Journal {
    /// Open (or create) the journal at `path`. WAL + busy timeout keep the
    /// daemon and agent from blocking each other.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("turn-journal: create {}: {e}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("turn-journal: open {}: {e}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| format!("turn-journal: busy_timeout: {e}"))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS turn_runs (
                run_id      TEXT PRIMARY KEY,
                session_id  TEXT NOT NULL,
                turn        INTEGER NOT NULL DEFAULT 0,
                state       TEXT NOT NULL,
                meta_json   TEXT NOT NULL DEFAULT '{}',
                created_at  INTEGER NOT NULL,
                updated_at  INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS turn_runs_state ON turn_runs(state, updated_at DESC);
            CREATE TABLE IF NOT EXISTS turn_events (
                run_id      TEXT NOT NULL,
                seq_id      INTEGER NOT NULL,
                state       TEXT NOT NULL,
                event_kind  TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at  INTEGER NOT NULL,
                PRIMARY KEY (run_id, seq_id)
            );
            CREATE TABLE IF NOT EXISTS turn_tools (
                run_id       TEXT NOT NULL,
                tool_call_id TEXT NOT NULL,
                tool_name    TEXT NOT NULL,
                input_json   TEXT NOT NULL,
                status       TEXT NOT NULL,
                result_text  TEXT NOT NULL DEFAULT '',
                is_error     INTEGER NOT NULL DEFAULT 0,
                result_hash  TEXT NOT NULL DEFAULT '',
                created_at   INTEGER NOT NULL,
                updated_at   INTEGER NOT NULL,
                PRIMARY KEY (run_id, tool_call_id)
            );
            CREATE TABLE IF NOT EXISTS turn_metrics (
                metric_key   TEXT PRIMARY KEY,
                metric_val   INTEGER NOT NULL DEFAULT 0,
                updated_at   INTEGER NOT NULL
            );
            ",
        )
        .map_err(|e| format!("turn-journal: schema: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.conn
            .lock()
            .map_err(|_| "turn-journal: connection lock poisoned".to_string())
    }

    pub fn begin_run(
        &self,
        run_id: &str,
        session_id: &str,
        turn: u64,
        meta_json: &str,
    ) -> Result<(), String> {
        let ts = now_ms() as i64;
        self.lock()?
            .execute(
                "INSERT OR IGNORE INTO turn_runs
                 (run_id, session_id, turn, state, meta_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'running', ?4, ?5, ?5)",
                params![run_id, session_id, turn as i64, meta_json, ts],
            )
            .map_err(|e| format!("turn-journal: begin_run: {e}"))?;
        Ok(())
    }

    pub fn next_seq(&self, run_id: &str) -> Result<u64, String> {
        let guard = self.lock()?;
        let max: i64 = guard
            .query_row(
                "SELECT COALESCE(MAX(seq_id), 0) FROM turn_events WHERE run_id = ?1",
                params![run_id],
                |row| row.get(0),
            )
            .map_err(|e| format!("turn-journal: next_seq: {e}"))?;
        Ok((max as u64) + 1)
    }

    pub fn append_event(
        &self,
        run_id: &str,
        state: &str,
        event_kind: &str,
        payload_json: &str,
    ) -> Result<u64, String> {
        let mut guard = self.lock()?;
        let tx = guard
            .transaction()
            .map_err(|e| format!("turn-journal: event tx: {e}"))?;
        let seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq_id), 0) + 1 FROM turn_events WHERE run_id = ?1",
                params![run_id],
                |row| row.get(0),
            )
            .map_err(|e| format!("turn-journal: event seq: {e}"))?;
        tx.execute(
            "INSERT INTO turn_events
             (run_id, seq_id, state, event_kind, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![run_id, seq, state, event_kind, payload_json, now_ms() as i64],
        )
        .map_err(|e| format!("turn-journal: append_event: {e}"))?;
        tx.commit()
            .map_err(|e| format!("turn-journal: event commit: {e}"))?;
        Ok(seq as u64)
    }

    /// Record a tool before its side effect, or return the previous outcome.
    pub fn begin_tool(
        &self,
        run_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        input_json: &str,
    ) -> Result<ToolBegin, String> {
        let ts = now_ms() as i64;
        let guard = self.lock()?;
        let inserted = guard
            .execute(
                "INSERT OR IGNORE INTO turn_tools
                 (run_id, tool_call_id, tool_name, input_json, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?5)",
                params![run_id, tool_call_id, tool_name, input_json, ts],
            )
            .map_err(|e| format!("turn-journal: begin_tool: {e}"))?;
        let record = self.tool_record_locked(&guard, run_id, tool_call_id)?;
        match record {
            None => Err("turn-journal: tool row vanished after insert".to_string()),
            Some(_record) if inserted == 1 => Ok(ToolBegin::New),
            Some(record) if record.status == "committed" => {
                let _ = Self::bump_metric_locked(&guard, "duplicate_tool_call_blocked", 1);
                Ok(ToolBegin::Committed(record))
            }
            Some(record) => {
                let _ = Self::bump_metric_locked(&guard, "duplicate_tool_call_blocked", 1);
                Ok(ToolBegin::Pending(record))
            }
        }
    }

    pub fn commit_tool(
        &self,
        run_id: &str,
        tool_call_id: &str,
        result_text: &str,
        is_error: bool,
    ) -> Result<(), String> {
        let hash = hash_text(result_text);
        self.lock()?
            .execute(
                "UPDATE turn_tools
                 SET status = 'committed', result_text = ?3, is_error = ?4,
                     result_hash = ?5, updated_at = ?6
                 WHERE run_id = ?1 AND tool_call_id = ?2",
                params![
                    run_id,
                    tool_call_id,
                    result_text,
                    if is_error { 1 } else { 0 },
                    hash,
                    now_ms() as i64
                ],
            )
            .map_err(|e| format!("turn-journal: commit_tool: {e}"))?;
        Ok(())
    }

    pub fn fail_tool(
        &self,
        run_id: &str,
        tool_call_id: &str,
        reason: &str,
    ) -> Result<(), String> {
        self.lock()?
            .execute(
                "UPDATE turn_tools
                 SET status = 'failed', result_text = ?3, is_error = 1, updated_at = ?4
                 WHERE run_id = ?1 AND tool_call_id = ?2",
                params![run_id, tool_call_id, reason, now_ms() as i64],
            )
            .map_err(|e| format!("turn-journal: fail_tool: {e}"))?;
        Ok(())
    }

    pub fn tool_record(
        &self,
        run_id: &str,
        tool_call_id: &str,
    ) -> Result<Option<ToolRecord>, String> {
        let guard = self.lock()?;
        self.tool_record_locked(&guard, run_id, tool_call_id)
    }

    fn tool_record_locked(
        &self,
        conn: &Connection,
        run_id: &str,
        tool_call_id: &str,
    ) -> Result<Option<ToolRecord>, String> {
        conn.query_row(
            "SELECT tool_call_id, tool_name, input_json, status, result_text,
                    is_error, result_hash, created_at, updated_at
             FROM turn_tools WHERE run_id = ?1 AND tool_call_id = ?2",
            params![run_id, tool_call_id],
            |row| {
                Ok(ToolRecord {
                    tool_call_id: row.get(0)?,
                    tool_name: row.get(1)?,
                    input_json: row.get(2)?,
                    status: row.get(3)?,
                    result_text: row.get(4)?,
                    is_error: row.get::<_, i64>(5)? != 0,
                    result_hash: row.get(6)?,
                    created_at: row.get::<_, i64>(7)? as u64,
                    updated_at: row.get::<_, i64>(8)? as u64,
                })
            },
        )
        .optional()
        .map_err(|e| format!("turn-journal: tool_record: {e}"))
    }

    pub fn finish_run(&self, run_id: &str, state: &str) -> Result<(), String> {
        self.lock()?
            .execute(
                "UPDATE turn_runs SET state = ?2, updated_at = ?3 WHERE run_id = ?1",
                params![run_id, state, now_ms() as i64],
            )
            .map_err(|e| format!("turn-journal: finish_run: {e}"))?;
        Ok(())
    }

    pub fn run_record(&self, run_id: &str) -> Result<Option<RunRecord>, String> {
        self.lock()?
            .query_row(
                "SELECT run_id, session_id, turn, state, meta_json, created_at, updated_at
                 FROM turn_runs WHERE run_id = ?1",
                params![run_id],
                |row| {
                    Ok(RunRecord {
                        run_id: row.get(0)?,
                        session_id: row.get(1)?,
                        turn: row.get::<_, i64>(2)? as u64,
                        state: row.get(3)?,
                        meta_json: row.get(4)?,
                        created_at: row.get::<_, i64>(5)? as u64,
                        updated_at: row.get::<_, i64>(6)? as u64,
                    })
                },
            )
            .optional()
            .map_err(|e| format!("turn-journal: run_record: {e}"))
    }

    pub fn load_run(&self, run_id: &str) -> Result<RunSnapshot, String> {
        let run = self
            .run_record(run_id)?
            .ok_or_else(|| format!("turn-journal: run {run_id} not found"))?;
        let guard = self.lock()?;
        let mut event_stmt = guard
            .prepare(
                "SELECT seq_id, state, event_kind, payload_json, created_at
                 FROM turn_events WHERE run_id = ?1 ORDER BY seq_id ASC",
            )
            .map_err(|e| format!("turn-journal: events prepare: {e}"))?;
        let events = event_stmt
            .query_map(params![run_id], |row| {
                Ok(EventRecord {
                    seq_id: row.get::<_, i64>(0)? as u64,
                    state: row.get(1)?,
                    event_kind: row.get(2)?,
                    payload_json: row.get(3)?,
                    created_at: row.get::<_, i64>(4)? as u64,
                })
            })
            .map_err(|e| format!("turn-journal: events query: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("turn-journal: events collect: {e}"))?;
        let mut tool_stmt = guard
            .prepare(
                "SELECT tool_call_id, tool_name, input_json, status, result_text,
                        is_error, result_hash, created_at, updated_at
                 FROM turn_tools WHERE run_id = ?1 ORDER BY created_at ASC",
            )
            .map_err(|e| format!("turn-journal: tools prepare: {e}"))?;
        let tools = tool_stmt
            .query_map(params![run_id], |row| {
                Ok(ToolRecord {
                    tool_call_id: row.get(0)?,
                    tool_name: row.get(1)?,
                    input_json: row.get(2)?,
                    status: row.get(3)?,
                    result_text: row.get(4)?,
                    is_error: row.get::<_, i64>(5)? != 0,
                    result_hash: row.get(6)?,
                    created_at: row.get::<_, i64>(7)? as u64,
                    updated_at: row.get::<_, i64>(8)? as u64,
                })
            })
            .map_err(|e| format!("turn-journal: tools query: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("turn-journal: tools collect: {e}"))?;
        Ok(RunSnapshot {
            run,
            events,
            tools,
        })
    }

    fn bump_metric_locked(conn: &Connection, key: &str, delta: u64) -> Result<(), String> {
        conn.execute(
            "INSERT INTO turn_metrics (metric_key, metric_val, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(metric_key) DO UPDATE SET
               metric_val = metric_val + excluded.metric_val,
               updated_at = excluded.updated_at",
            params![key, delta as i64, now_ms() as i64],
        )
        .map_err(|e| format!("turn-journal: bump_metric: {e}"))?;
        Ok(())
    }

    pub fn inc_metric(&self, key: &str, delta: u64) -> Result<(), String> {
        let guard = self.lock()?;
        Self::bump_metric_locked(&guard, key, delta)
    }

    pub fn set_metric(&self, key: &str, value: u64) -> Result<(), String> {
        self.lock()?
            .execute(
                "INSERT INTO turn_metrics (metric_key, metric_val, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(metric_key) DO UPDATE SET
                   metric_val = excluded.metric_val,
                   updated_at = excluded.updated_at",
                params![key, value as i64, now_ms() as i64],
            )
            .map_err(|e| format!("turn-journal: set_metric: {e}"))?;
        Ok(())
    }

    pub fn runtime_metrics(&self) -> Result<RuntimeMetrics, String> {
        let guard = self.lock()?;
        let mut metrics = RuntimeMetrics::default();
        let mut stmt = guard
            .prepare("SELECT metric_key, metric_val FROM turn_metrics")
            .map_err(|e| format!("turn-journal: metrics prepare: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
            })
            .map_err(|e| format!("turn-journal: metrics query: {e}"))?;
        for row in rows {
            let (key, val) = row.map_err(|e| format!("turn-journal: metrics row: {e}"))?;
            match key.as_str() {
                "stream_reconnect_count" => metrics.stream_reconnect_count = val,
                "stream_reconnect_success_count" => metrics.stream_reconnect_success_count = val,
                "turn_resume_count" => metrics.turn_resume_count = val,
                "recovery_latency_ms" => metrics.recovery_latency_ms = val,
                "duplicate_tool_call_blocked" => metrics.duplicate_tool_call_blocked = val,
                "mid_turn_steer_count" => metrics.mid_turn_steer_count = val,
                "steer_apply_latency_ms" => metrics.steer_apply_latency_ms = val,
                "unclean_exit_count" => metrics.unclean_exit_count = val,
                _ => {}
            }
        }
        let unfinished: i64 = guard
            .query_row(
                "SELECT COUNT(*) FROM turn_runs WHERE state IN ('running', 'suspended')",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        metrics.unfinished_runs_count = unfinished.max(0) as u64;
        Ok(metrics)
    }

    /// All runs that never reached a terminal state, newest first.
    ///
    /// After a daemon restart every row still marked `running` belongs to a
    /// process that no longer exists: nothing can commit its tools any more.
    pub fn unfinished_runs(&self) -> Result<Vec<RunRecord>, String> {
        let guard = self.lock()?;
        let mut stmt = guard
            .prepare(
                "SELECT run_id, session_id, turn, state, meta_json, created_at, updated_at
                 FROM turn_runs WHERE state IN ('running', 'suspended')
                 ORDER BY updated_at DESC",
            )
            .map_err(|e| format!("turn-journal: unfinished prepare: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(RunRecord {
                    run_id: row.get(0)?,
                    session_id: row.get(1)?,
                    turn: row.get::<_, i64>(2)? as u64,
                    state: row.get(3)?,
                    meta_json: row.get(4)?,
                    created_at: row.get::<_, i64>(5)? as u64,
                    updated_at: row.get::<_, i64>(6)? as u64,
                })
            })
            .map_err(|e| format!("turn-journal: unfinished query: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("turn-journal: unfinished collect: {e}"))?;
        Ok(rows)
    }

    /// Flip leftover `running` rows to `suspended`.
    ///
    /// Called once by the daemon when it boots: a `running` row can only belong
    /// to a dead process at that point, and leaving it as `running` made the
    /// resume entry point unreachable (`unfinished_runs` reports it, but the
    /// renderer/route treat `running` as "live"). Returns how many rows moved.
    pub fn mark_stale_runs_interrupted(&self) -> Result<u64, String> {
        let guard = self.lock()?;
        let changed = guard
            .execute(
                "UPDATE turn_runs SET state = 'suspended', updated_at = ?1 WHERE state = 'running'",
                params![now_ms() as i64],
            )
            .map_err(|e| format!("turn-journal: mark stale runs: {e}"))?;
        Ok(changed as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "lunac-turn-journal-{tag}-{}-{}.db",
            std::process::id(),
            now_ms()
        ))
    }

    #[test]
    fn journal_round_trips_runs_events_and_tools() {
        let path = temp_db("roundtrip");
        let journal = Journal::open(&path).unwrap();
        journal.begin_run("run-1", "sess-1", 7, r#"{"workspace":"D:\\cc"}"#).unwrap();
        journal.append_event("run-1", "running", "assistant_delta", r#"{"text":"hi"}"#).unwrap();
        journal.append_event("run-1", "running", "tool_use", r#"{"id":"t1"}"#).unwrap();
        assert_eq!(journal.next_seq("run-1").unwrap(), 3);
        assert_eq!(journal.begin_tool("run-1", "t1", "Write", r#"{"file_path":"a"}"#).unwrap(), ToolBegin::New);
        journal.commit_tool("run-1", "t1", "ok", false).unwrap();
        assert!(matches!(
            journal.begin_tool("run-1", "t1", "Write", "{}").unwrap(),
            ToolBegin::Committed(record) if record.result_text == "ok"
        ));
        journal.finish_run("run-1", "completed").unwrap();

        let snapshot = journal.load_run("run-1").unwrap();
        assert_eq!(snapshot.run.state, "completed");
        assert_eq!(snapshot.events.len(), 2);
        assert_eq!(snapshot.tools.len(), 1);
        assert_eq!(snapshot.tools[0].status, "committed");
        assert!(!snapshot.tools[0].result_hash.is_empty());
        assert!(journal.unfinished_runs().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn pending_tool_survives_reopen_and_blocks_blind_retry() {
        let path = temp_db("pending");
        {
            let journal = Journal::open(&path).unwrap();
            journal.begin_run("run-2", "sess-2", 3, "{}").unwrap();
            journal.append_event("run-2", "running", "tool_use", "{}").unwrap();
            assert_eq!(
                journal.begin_tool("run-2", "t2", "Edit", "{}").unwrap(),
                ToolBegin::New
            );
            // Crash before commit: drop without finishing.
        }
        let journal = Journal::open(&path).unwrap();
        let snapshot = journal.load_run("run-2").unwrap();
        assert_eq!(snapshot.run.state, "running");
        assert_eq!(snapshot.tools[0].status, "pending");
        assert!(matches!(
            journal.begin_tool("run-2", "t2", "Edit", "{}").unwrap(),
            ToolBegin::Pending(record) if record.tool_call_id == "t2"
        ));
        journal.commit_tool("run-2", "t2", "already applied", false).unwrap();
        journal.finish_run("run-2", "completed").unwrap();
        assert!(journal.unfinished_runs().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_running_runs_become_resumable_after_boot() {
        let path = temp_db("stale");
        let journal = Journal::open(&path).unwrap();
        journal.begin_run("run-4", "sess-4", 2, "{}").unwrap();
        // A restart finds the row still marked `running` with no live process.
        assert_eq!(journal.mark_stale_runs_interrupted().unwrap(), 1);
        let unfinished = journal.unfinished_runs().unwrap();
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].state, "suspended");
        // Idempotent: a second boot sweeps nothing.
        assert_eq!(journal.mark_stale_runs_interrupted().unwrap(), 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn failed_tool_is_recorded_and_resume_can_see_it() {
        let path = temp_db("failed");
        let journal = Journal::open(&path).unwrap();
        journal.begin_run("run-3", "sess-3", 1, "{}").unwrap();
        journal.begin_tool("run-3", "t3", "Cmd", "{}").unwrap();
        journal.fail_tool("run-3", "t3", "timeout").unwrap();
        let snapshot = journal.load_run("run-3").unwrap();
        assert_eq!(snapshot.tools[0].status, "failed");
        assert!(snapshot.tools[0].is_error);
        assert_eq!(snapshot.tools[0].result_text, "timeout");
        let _ = std::fs::remove_file(path);
    }
}

