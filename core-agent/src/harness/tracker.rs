use std::collections::HashMap;

use super::keys::is_read_tool;
use super::*;

/// Explicit session -> turn -> step state machine with deterministic counters.
#[derive(Debug)]
pub struct SessionTracker {
    pub session_id: String,
    pub turn_index: u64,
    pub step_index: u64,
    pub phase: LifecyclePhase,
    pub metrics: SessionMetrics,
    pub(super) read_keys: HashMap<String, u32>,
    /// CMD-129D: per-path read counts across the whole session (drives
    /// `top_read_files`). Values are already privacy-scrubbed relative paths.
    read_hits: HashMap<String, u64>,
}

impl SessionTracker {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            turn_index: 0,
            step_index: 0,
            phase: LifecyclePhase::Idle,
            metrics: SessionMetrics::default(),
            read_keys: HashMap::new(),
            read_hits: HashMap::new(),
        }
    }

    /// Start a new user turn. Turn indices are 1-based; step index restarts at 0.
    pub fn begin_turn(&mut self) -> u64 {
        self.turn_index = self.turn_index.saturating_add(1);
        self.step_index = 0;
        self.phase = LifecyclePhase::TurnRunning;
        self.metrics.turns = self.turn_index;
        // CMD-086: repeat-read detection is **per turn** (the nudge hint says so).
        self.read_keys.clear();
        self.turn_index
    }

    /// Start a model round inside the current turn. Step indices are 1-based.
    pub fn begin_step(&mut self) -> u64 {
        self.step_index = self.step_index.saturating_add(1);
        self.phase = LifecyclePhase::StepStreaming;
        self.metrics.steps = self.metrics.steps.saturating_add(1);
        self.step_index
    }

    /// Mark the turn as compacting (used by explicit compaction boundaries).
    pub fn begin_compaction(&mut self) {
        self.phase = LifecyclePhase::Compacting;
    }

    /// Record a completed tool call. `target_key` drives repeat-read detection.
    pub fn record_tool_call(
        &mut self,
        tool: &str,
        target_key: &str,
        ok: bool,
        _elapsed_ms: u64,
    ) {
        self.phase = LifecyclePhase::ToolExecuting;
        self.metrics.tool_calls = self.metrics.tool_calls.saturating_add(1);
        if !ok {
            self.metrics.tool_failures = self.metrics.tool_failures.saturating_add(1);
        }
        if is_read_tool(tool) && !target_key.is_empty() {
            self.metrics.read_total = self.metrics.read_total.saturating_add(1);
            let path = read_path_from_key(tool, target_key);
            if !path.is_empty() {
                let hits = self.read_hits.entry(path).or_insert(0);
                *hits = hits.saturating_add(1);
            }
            let seen = self.read_keys.entry(target_key.to_string()).or_insert(0);
            *seen = seen.saturating_add(1);
            if *seen > 1 {
                self.metrics.repeat_reads = self.metrics.repeat_reads.saturating_add(1);
            }
        }
    }

    /// CMD-129D: the `n` most-read paths, count-descending then path-ascending so the
    /// output is deterministic regardless of `HashMap` iteration order.
    pub fn top_read_files(&self, n: usize) -> Vec<(String, u64)> {
        let mut rows: Vec<(String, u64)> = self
            .read_hits
            .iter()
            .map(|(path, count)| (path.clone(), *count))
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        rows.truncate(n);
        rows
    }

    /// CMD-129D: snapshot the current `TodoWrite` plan shape into the metrics.
    pub fn record_todo_plan(&mut self, total: u64, completed: u64) {
        self.metrics.todo_total = total;
        self.metrics.todo_completed = completed;
    }

    /// Record one model round's usage sample.
    pub fn record_usage(&mut self, input: u64, cache_read: u64, cache_create: u64, output: u64) {
        self.metrics.total_input_tokens = self.metrics.total_input_tokens.saturating_add(input);
        self.metrics.total_cache_read_tokens = self
            .metrics
            .total_cache_read_tokens
            .saturating_add(cache_read);
        self.metrics.total_cache_create_tokens = self
            .metrics
            .total_cache_create_tokens
            .saturating_add(cache_create);
        self.metrics.total_output_tokens =
            self.metrics.total_output_tokens.saturating_add(output);
    }

    /// Record one compaction event. `kind` is an audit label (`auto`, `manual`, ...).
    pub fn record_compaction(&mut self, _kind: &str) {
        self.phase = LifecyclePhase::Compacting;
        self.metrics.compactions = self.metrics.compactions.saturating_add(1);
    }

    /// Close the current turn. The session stays alive in `Idle`.
    pub fn end_turn(&mut self, _stop_reason: &str) {
        self.phase = LifecyclePhase::Idle;
        self.step_index = 0;
    }

    /// Terminal transition. No further turns are expected after this.
    pub fn end_session(&mut self) {
        self.phase = LifecyclePhase::Ended;
    }
}
