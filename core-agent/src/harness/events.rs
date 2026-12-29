use serde_json::{json, Value};

use super::keys::now_ms;
use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// 2. Append-only event-sourced session log
// ─────────────────────────────────────────────────────────────────────────────

/// Immutable structured event. Every lifecycle transition / tool stage / compaction /
/// drift becomes exactly one JSONL line when a trace sink is configured.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    SessionStarted {
        session_id: String,
    },
    TurnStarted {
        session_id: String,
        turn: u64,
    },
    StepStarted {
        session_id: String,
        turn: u64,
        step: u64,
    },
    ToolStage {
        session_id: String,
        turn: u64,
        step: u64,
        tool: String,
        stage: String,
        target_key: String,
        ok: Option<bool>,
        elapsed_ms: u64,
    },
    PrefixDriftDetected {
        session_id: String,
        expected: u64,
        actual: u64,
        chars: usize,
    },
    CompactionTriggered {
        session_id: String,
        turn: u64,
        kind: String,
    },
    /// CMD-129B: one finished `TodoWrite` item's read-only probes were folded into a
    /// milestone stub. Gen-7 telemetry reads `chars_before - chars_after` as the exact
    /// context saving (no prompts, no file contents in the event).
    TodoScrubbed {
        session_id: String,
        turn: u64,
        completed_todo: String,
        folded_tool_results: usize,
        chars_before: usize,
        chars_after: usize,
    },
    /// One completed `Agent` subagent run (CMD-084 telemetry).
    SubagentFinished {
        session_id: String,
        role: String,
        elapsed_ms: u64,
        ok: bool,
    },
    /// M1（2026-12-08）：one API round's local-vs-provider token budget probe.
    ///
    /// `probe` is the serialized [`crate::tokens::TokenBudgetProbe`]; its fields are
    /// flattened onto the JSONL line so offline analysis can read them directly.
    TokenBudgetProbe {
        session_id: String,
        turn: u64,
        probe: Value,
    },
    TurnFinished {
        session_id: String,
        turn: u64,
        stop_reason: String,
        steps: u64,
    },
    SessionEnded {
        session_id: String,
        metrics: SessionMetrics,
    },
}

impl SessionEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            SessionEvent::SessionStarted { .. } => "session_started",
            SessionEvent::TurnStarted { .. } => "turn_started",
            SessionEvent::StepStarted { .. } => "step_started",
            SessionEvent::ToolStage { .. } => "tool_stage",
            SessionEvent::PrefixDriftDetected { .. } => "prefix_drift_detected",
            SessionEvent::CompactionTriggered { .. } => "compaction_triggered",
            SessionEvent::TodoScrubbed { .. } => "todo_scrubbed",
            SessionEvent::SubagentFinished { .. } => "subagent_finished",
            SessionEvent::TokenBudgetProbe { .. } => "token_budget_probe",
            SessionEvent::TurnFinished { .. } => "turn_finished",
            SessionEvent::SessionEnded { .. } => "session_ended",
        }
    }

    /// Stable JSON representation. One event -> one line.
    pub fn to_json(&self) -> Value {
        let mut value = match self {
            SessionEvent::SessionStarted { session_id } => json!({
                "type": self.kind(),
                "session_id": session_id,
            }),
            SessionEvent::TurnStarted { session_id, turn } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "turn": turn,
            }),
            SessionEvent::StepStarted {
                session_id,
                turn,
                step,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "turn": turn,
                "step": step,
            }),
            SessionEvent::ToolStage {
                session_id,
                turn,
                step,
                tool,
                stage,
                target_key,
                ok,
                elapsed_ms,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "turn": turn,
                "step": step,
                "tool": tool,
                "stage": stage,
                "target_key": target_key,
                "ok": ok,
                "elapsed_ms": elapsed_ms,
            }),
            SessionEvent::PrefixDriftDetected {
                session_id,
                expected,
                actual,
                chars,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "expected": format!("{expected:016x}"),
                "actual": format!("{actual:016x}"),
                "chars": chars,
            }),
            SessionEvent::CompactionTriggered {
                session_id,
                turn,
                kind,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "turn": turn,
                "kind": kind,
            }),
            SessionEvent::TodoScrubbed {
                session_id,
                turn,
                completed_todo,
                folded_tool_results,
                chars_before,
                chars_after,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "turn": turn,
                "completed_todo": completed_todo,
                "folded_tool_results": folded_tool_results,
                "chars_before": chars_before,
                "chars_after": chars_after,
            }),
            SessionEvent::SubagentFinished {
                session_id,
                role,
                elapsed_ms,
                ok,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "role": role,
                "elapsed_ms": elapsed_ms,
                "ok": ok,
            }),
            SessionEvent::TokenBudgetProbe {
                session_id,
                turn,
                probe,
            } => {
                // Flatten the probe object onto the event line (fields at top level).
                let mut value = probe.clone();
                if let Some(object) = value.as_object_mut() {
                    object.insert("type".into(), json!(self.kind()));
                    object.insert("session_id".into(), json!(session_id));
                    object.insert("turn".into(), json!(turn));
                    value
                } else {
                    json!({
                        "type": self.kind(),
                        "session_id": session_id,
                        "turn": turn,
                        "probe": probe,
                    })
                }
            }
            SessionEvent::TurnFinished {
                session_id,
                turn,
                stop_reason,
                steps,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "turn": turn,
                "stop_reason": stop_reason,
                "steps": steps,
            }),
            SessionEvent::SessionEnded {
                session_id,
                metrics,
            } => json!({
                "type": self.kind(),
                "session_id": session_id,
                "metrics": metrics.to_json(),
            }),
        };
        if let Some(object) = value.as_object_mut() {
            object.insert("ts_ms".into(), json!(now_ms()));
        }
        value
    }
}
