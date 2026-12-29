use std::collections::HashMap;
use std::time::Instant;

use serde_json::Value;

use super::keys::same_file_spelling;
use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// Session-level facade used by `main.rs`
// ─────────────────────────────────────────────────────────────────────────────

/// Session-scoped facade. `main.rs` creates exactly one per agent process.
#[derive(Debug)]
pub struct SessionHarness {
    pub tracker: SessionTracker,
    pub log: SessionLog,
    pub context: ContextAssembler,
    pub slow_loop: SlowLoopQueue,
    /// CMD-086: detachable heuristics (`LUNAC_HARNESS_HEURISTICS=0` disables them).
    pub heuristics: HeuristicsConfig,
    /// CMD-100: fingerprints of successfully read file ranges, keyed by
    /// [`read_cache_key`]. Invalidated on every mutating tool call.
    read_cache: HashMap<String, ReadFingerprint>,
    started: Instant,
}

impl SessionHarness {
    /// Create a harness, honouring `LUNAC_SESSION_TRACE` for the JSONL sink.
    pub fn new(session_id: impl Into<String>) -> Self {
        Self::with_heuristics(session_id, HeuristicsConfig::from_env())
    }

    /// Create a harness with explicit heuristics (tests / future per-model policy).
    pub fn with_heuristics(session_id: impl Into<String>, heuristics: HeuristicsConfig) -> Self {
        let session_id = session_id.into();
        let mut log = SessionLog::from_env();
        log.append(SessionEvent::SessionStarted {
            session_id: session_id.clone(),
        });
        Self {
            tracker: SessionTracker::new(session_id),
            log,
            context: ContextAssembler::unfrozen(),
            slow_loop: SlowLoopQueue::new(SLOW_LOOP_CAPACITY),
            heuristics,
            read_cache: HashMap::new(),
            started: Instant::now(),
        }
    }

    /// Explicitly freeze the immutable session prefix.
    pub fn freeze_prefix(&mut self, prefix: impl Into<String>) -> u64 {
        self.context.freeze(prefix)
    }

    pub fn begin_turn(&mut self) -> u64 {
        // Non-accumulative overlay: every turn starts from a clean slate.
        self.context.begin_turn();
        let turn = self.tracker.begin_turn();
        self.log.append(SessionEvent::TurnStarted {
            session_id: self.tracker.session_id.clone(),
            turn,
        });
        turn
    }

    pub fn begin_step(&mut self) -> u64 {
        let step = self.tracker.begin_step();
        self.log.append(SessionEvent::StepStarted {
            session_id: self.tracker.session_id.clone(),
            turn: self.tracker.turn_index,
            step,
        });
        step
    }

    pub fn record_tool_call(&mut self, tool: &str, target_key: &str, ok: bool, elapsed_ms: u64) {
        self.tracker
            .record_tool_call(tool, target_key, ok, elapsed_ms);
        self.log.append(SessionEvent::ToolStage {
            session_id: self.tracker.session_id.clone(),
            turn: self.tracker.turn_index,
            step: self.tracker.step_index,
            tool: tool.to_string(),
            stage: ToolStage::Execute.as_str().to_string(),
            target_key: target_key.to_string(),
            ok: Some(ok),
            elapsed_ms,
        });
        self.slow_loop.push(CognitiveEvent::ToolObserved {
            tool: tool.to_string(),
            target_key: target_key.to_string(),
            ok,
        });
    }

    /// CMD-129C: this file has now been read `>= FILE_CARD_REPEAT_READS` times.
    ///
    /// The slow loop uses exactly this signal (plus "the file is large") to decide that a
    /// structural index card is worth building — small files that are read once or twice
    /// never pollute `mind_graph`. Call **after** [`Self::record_tool_call`].
    pub fn needs_structure_card(&self, target_key: &str) -> bool {
        if !self.heuristics.structure_cards {
            return false;
        }
        self.tracker
            .read_keys
            .get(target_key)
            .is_some_and(|seen| *seen as usize >= FILE_CARD_REPEAT_READS)
    }

    /// CMD-086: one-line hint when the same target was read `>= threshold` times this
    /// turn. `None` when the heuristics are detached (`LUNAC_HARNESS_HEURISTICS=0`).
    ///
    /// Call **after** [`Self::record_tool_call`] so the current read is counted.
    pub fn repeat_read_nudge(&self, target_key: &str) -> Option<&'static str> {
        if self.heuristics.repeat_read_nudge_threshold == 0 || target_key.is_empty() {
            return None;
        }
        let seen = *self.tracker.read_keys.get(target_key)?;
        (seen >= self.heuristics.repeat_read_nudge_threshold as u32).then_some(REPEAT_READ_NUDGE)
    }

    /// CMD-100: compact stub when this exact `Read` range was already returned and the
    /// file has not changed since (`mtime_ms` + `len` still match).
    ///
    /// `None` means "run the real `Read`": the range was never read, the file changed,
    /// or the heuristic is detached (`LUNAC_HARNESS_HEURISTICS=0`).
    pub fn check_unchanged_read(
        &self,
        key: &str,
        path: &str,
        mtime_ms: u128,
        len: u64,
    ) -> Option<String> {
        if !self.heuristics.dedup_unchanged_reads {
            return None;
        }
        let fingerprint = self.read_cache.get(key)?;
        if fingerprint.mtime_ms != mtime_ms || fingerprint.len != len {
            return None;
        }
        Some(format!(
            "[未变更已读] {path}（与前文已读范围完全一致且文件未修改，共 {len} 字节；请直接复用前文内容，勿重复 Read）"
        ))
    }

    /// CMD-100: remember the fingerprint of a successfully read range.
    pub fn record_read_fingerprint(&mut self, key: String, mtime_ms: u128, len: u64) {
        if !self.heuristics.dedup_unchanged_reads {
            return;
        }
        self.read_cache.insert(key, ReadFingerprint { mtime_ms, len });
    }

    /// CMD-100: drop cached read fingerprints after a tool that may have changed files.
    ///
    /// `Write` / `Edit` / `NotebookEdit` evict only that file's ranges (or everything
    /// when the path cannot be parsed). `ApplyPatch` / shell tools clear the whole map:
    /// they can touch arbitrary files, so any cached range is untrustworthy.
    pub fn invalidate_read_cache_for(&mut self, tool_name: &str, input: &Value) {
        match tool_name {
            "Write" | "Edit" | "NotebookEdit" => {
                let path = input
                    .get("file_path")
                    .or_else(|| input.get("notebook_path"))
                    .or_else(|| input.get("path"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|p| !p.is_empty());
                match path {
                    Some(target) => {
                        self.read_cache.retain(|key, _| {
                            let cached_path = key
                                .split('\u{1f}')
                                .next()
                                .unwrap_or_default();
                            !same_file_spelling(cached_path, target)
                        });
                    }
                    None => self.read_cache.clear(),
                }
            }
            "ApplyPatch" | "Cmd" | "PowerShell" | "SandboxExec" => self.read_cache.clear(),
            _ => {}
        }
    }

    pub fn record_usage(&mut self, input: u64, cache_read: u64, cache_create: u64, output: u64) {
        self.tracker
            .record_usage(input, cache_read, cache_create, output);
    }

    /// 记一次「水位过了线却被拦住、什么都没动」（2026-12-05 水位观测，只观测不改阈值）。
    ///
    /// `reason` 取 `"hysteresis"`（被 `COMPACT_MIN_GROWTH` 的 15% 滞回拦住）或
    /// `"guard"`（被 CMD-069 缓存守卫判为不值得而跳过）。`ratio` 是**当次实测**水位
    /// （`input / budget`）—— 用户要看的正是「贴着多高、趴了多久」。
    pub fn record_water_hold(&mut self, reason: &str, ratio: f64) {
        let metrics = &mut self.tracker.metrics;
        let per_mille = (ratio.max(0.0) * 1000.0).round() as u64;
        match reason {
            "hysteresis" => {
                metrics.water_hold_by_hysteresis =
                    metrics.water_hold_by_hysteresis.saturating_add(1);
            }
            "guard" => {
                metrics.water_hold_by_guard = metrics.water_hold_by_guard.saturating_add(1);
            }
            _ => return,
        }
        if per_mille > metrics.water_hold_peak_per_mille {
            metrics.water_hold_peak_per_mille = per_mille;
        }
    }

    /// Record a compaction and emit a `CompactionTriggered` trace event.
    pub fn record_compaction(&mut self, kind: &str) {
        self.tracker.record_compaction(kind);
        self.log.append(SessionEvent::CompactionTriggered {
            session_id: self.tracker.session_id.clone(),
            turn: self.tracker.turn_index,
            kind: kind.to_string(),
        });
    }

    /// CMD-129B: one finished Todo item's read-only probes were folded.
    ///
    /// Emits `todo_scrubbed` (Gen-7 telemetry measures the exact saving) and folds the
    /// same numbers into `SessionMetrics`. Call **after** the history was actually
    /// rewritten, so the event can never claim a saving that did not happen.
    pub fn record_todo_scrub(
        &mut self,
        completed_todo: &str,
        folded_tool_results: usize,
        chars_before: usize,
        chars_after: usize,
    ) {
        let saved = chars_before.saturating_sub(chars_after) as u64;
        self.tracker.metrics.todo_scrubs = self.tracker.metrics.todo_scrubs.saturating_add(1);
        self.tracker.metrics.todo_scrub_chars_saved = self
            .tracker
            .metrics
            .todo_scrub_chars_saved
            .saturating_add(saved);
        self.log.append(SessionEvent::TodoScrubbed {
            session_id: self.tracker.session_id.clone(),
            turn: self.tracker.turn_index,
            completed_todo: completed_todo.to_string(),
            folded_tool_results,
            chars_before,
            chars_after,
        });
    }

    /// CMD-129D: snapshot the `TodoWrite` plan shape (`todo_total` / `todo_completed`).
    ///
    /// Called whenever a `TodoWrite` payload is accepted; the numbers describe the
    /// **latest** plan, not a sum across plans, so a re-planned turn reports the final
    /// shape. No event is emitted — the per-item detail lives in `todo_scrubbed` and
    /// `session_ended`.
    pub fn record_todo_plan(&mut self, total: u64, completed: u64) {
        self.tracker.record_todo_plan(total, completed);
    }

    /// CMD-129D: count one external-dependency-probe nudge by severity.
    ///
    /// `kind` is `"hint"` / `"strong"` / `"handback"`. Unknown labels are ignored so a
    /// future nudge type cannot silently inflate an existing counter.
    pub fn record_ext_dep_probe(&mut self, kind: &str) {
        let metrics = &mut self.tracker.metrics;
        match kind {
            "hint" => metrics.ext_dep_probe_hints = metrics.ext_dep_probe_hints.saturating_add(1),
            "strong" => {
                metrics.ext_dep_probe_strongs = metrics.ext_dep_probe_strongs.saturating_add(1)
            }
            "handback" => {
                metrics.ext_dep_probe_handbacks = metrics.ext_dep_probe_handbacks.saturating_add(1)
            }
            _ => {}
        }
    }

    /// Record one completed `Agent` subagent run (CMD-084).
    ///
    /// Aggregates into [`SessionMetrics`] (`subagent_runs` / `subagent_wall_ms`) and
    /// emits exactly one [`SessionEvent::SubagentFinished`] trace event. Called from
    /// `main.rs` when an `Agent` tool call has finished (foreground path).
    pub fn record_subagent_run(&mut self, role: &str, elapsed_ms: u64, ok: bool) {
        self.tracker.metrics.subagent_runs =
            self.tracker.metrics.subagent_runs.saturating_add(1);
        self.tracker.metrics.subagent_wall_ms = self
            .tracker
            .metrics
            .subagent_wall_ms
            .saturating_add(elapsed_ms);
        self.log.append(SessionEvent::SubagentFinished {
            session_id: self.tracker.session_id.clone(),
            role: role.to_string(),
            elapsed_ms,
            ok,
        });
    }

    /// Verify the frozen prefix. Emits `PrefixDriftDetected` on drift.
    /// Returns `true` when stable (or when this call froze the baseline).
    pub fn verify_prefix(&mut self, observed: &str) -> bool {
        match self.context.prefix_check(observed) {
            PrefixCheck::Drifted { expected, actual } => {
                self.tracker.metrics.prefix_drifts =
                    self.tracker.metrics.prefix_drifts.saturating_add(1);
                self.log.append(SessionEvent::PrefixDriftDetected {
                    session_id: self.tracker.session_id.clone(),
                    expected,
                    actual,
                    chars: observed.chars().count(),
                });
                false
            }
            PrefixCheck::Frozen | PrefixCheck::Stable => true,
        }
    }

    pub fn end_turn(&mut self, stop_reason: &str) {
        let turn = self.tracker.turn_index;
        let steps = self.tracker.step_index;
        self.tracker.end_turn(stop_reason);
        self.log.append(SessionEvent::TurnFinished {
            session_id: self.tracker.session_id.clone(),
            turn,
            stop_reason: stop_reason.to_string(),
            steps,
        });
        self.slow_loop.push(CognitiveEvent::TurnCompleted {
            turn,
            stop_reason: stop_reason.to_string(),
            steps,
        });
    }

    /// Terminal transition. Writes the metrics summary when a trace sink is configured.
    pub fn end_session(&mut self) {
        let metrics = self.metrics();
        self.tracker.metrics.wall_ms = metrics.wall_ms;
        self.tracker.end_session();
        self.log.append(SessionEvent::SessionEnded {
            session_id: self.tracker.session_id.clone(),
            metrics: metrics.clone(),
        });
        self.slow_loop.push(CognitiveEvent::SessionCompleted {
            session_id: self.tracker.session_id.clone(),
            metrics,
        });
    }

    pub fn metrics(&self) -> SessionMetrics {
        let mut metrics = self.tracker.metrics.clone();
        metrics.wall_ms = self.started.elapsed().as_millis() as u64;
        // CMD-129D: `top_read_files` is derived state (kept in the tracker so counting
        // stays O(1) per call), materialised here so every snapshot/summary has it.
        metrics.top_read_files = self.tracker.top_read_files(TOP_READ_FILES);
        metrics
    }

    pub fn metrics_json(&self) -> Value {
        self.metrics().to_json()
    }
}
