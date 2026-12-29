use serde_json::{json, Value};

// ─────────────────────────────────────────────────────────────────────────────
// 1. Three-level lifecycle
// ─────────────────────────────────────────────────────────────────────────────

/// Explicit lifecycle phase. `Idle` and `Ended` are the only slow-loop boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecyclePhase {
    Idle,
    TurnRunning,
    StepStreaming,
    ToolExecuting,
    Compacting,
    Ended,
}

impl LifecyclePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            LifecyclePhase::Idle => "idle",
            LifecyclePhase::TurnRunning => "turn_running",
            LifecyclePhase::StepStreaming => "step_streaming",
            LifecyclePhase::ToolExecuting => "tool_executing",
            LifecyclePhase::Compacting => "compacting",
            LifecyclePhase::Ended => "ended",
        }
    }

    /// Whether the slow loop is allowed to drain at this boundary.
    pub fn is_slow_loop_boundary(self) -> bool {
        matches!(self, LifecyclePhase::Idle | LifecyclePhase::Ended)
    }
}

/// Aggregate session metrics for controlled-variable A/B benchmarks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionMetrics {
    pub turns: u64,
    pub steps: u64,
    pub tool_calls: u64,
    pub tool_failures: u64,
    pub repeat_reads: u64,
    pub compactions: u64,
    pub prefix_drifts: u64,
    /// Completed `Agent` subagent runs (CMD-084).
    pub subagent_runs: u64,
    /// Aggregate wall-clock time spent inside subagent runs (CMD-084).
    pub subagent_wall_ms: u64,
    /// CMD-129B: how many finished Todo items had their read-only probes folded.
    pub todo_scrubs: u64,
    /// CMD-129B: exact characters saved by those folds.
    pub todo_scrub_chars_saved: u64,
    /// CMD-129D: items in the most recent `TodoWrite` plan.
    pub todo_total: u64,
    /// CMD-129D: items already `completed` in that plan.
    pub todo_completed: u64,
    /// CMD-129D: read-class tool calls (`Read` / `Grep` / `Glob` / `ListDir` / ...).
    pub read_total: u64,
    /// CMD-129D: the three most re-read targets, workspace-relative and count only.
    pub top_read_files: Vec<(String, u64)>,
    /// CMD-129D: external-dependency-probe soft nudges emitted.
    pub ext_dep_probe_hints: u64,
    /// CMD-129D: external-dependency-probe strong warnings emitted.
    pub ext_dep_probe_strongs: u64,
    /// CMD-129D: external-dependency-probe control handbacks emitted.
    pub ext_dep_probe_handbacks: u64,
    /// 水位观测（2026-12-05，只观测不改阈值）：这一轮的水位**过了瘦身线**、却被
    /// `grew_enough` 的 15% 滞回拦住、因此什么都没动的次数。
    ///
    /// 用户观测到「上下文长时间贴着水位不动」。原因就是这道滞回：必须比**上次压缩时**
    /// 的体积再长 15% 预算才允许动手。这里只累计次数与水位，不动阈值 ——
    /// 攒够数据再决定要不要加「水位硬闸」。
    pub water_hold_by_hysteresis: u64,
    /// 上述被拦住时观测到的**最高**水位，按千分比存整数
    /// （`SessionMetrics` 派生 `Eq`，放不了 f64；`1000` = 水位 1.00）。
    pub water_hold_peak_per_mille: u64,
    /// 这一轮水位过了摘要线、却被 CMD-069 缓存守卫（`summary_compaction_worthwhile`）
    /// 判为「不值得」而跳过的次数。
    pub water_hold_by_guard: u64,
    pub total_input_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_create_tokens: u64,
    pub total_output_tokens: u64,
    pub wall_ms: u64,
}

impl SessionMetrics {
    /// Prefix-cache hit ratio = `read / (input + read + create)`.
    ///
    /// Matches the ratio the existing agent log prints per request, so harness numbers
    /// can be compared directly against historical `usage-*.jsonl` data.
    pub fn cache_hit_ratio(&self) -> f64 {
        let denominator = self
            .total_input_tokens
            .saturating_add(self.total_cache_read_tokens)
            .saturating_add(self.total_cache_create_tokens);
        if denominator == 0 {
            0.0
        } else {
            self.total_cache_read_tokens as f64 / denominator as f64
        }
    }

    /// Share of tool calls that failed. `0.0` when there were no calls.
    pub fn tool_error_rate(&self) -> f64 {
        if self.tool_calls == 0 {
            0.0
        } else {
            self.tool_failures as f64 / self.tool_calls as f64
        }
    }

    /// Stable JSON shape for `D:\test` run comparisons.
    pub fn to_json(&self) -> Value {
        json!({
            "turns": self.turns,
            "steps": self.steps,
            "tool_calls": self.tool_calls,
            "tool_failures": self.tool_failures,
            "repeat_reads": self.repeat_reads,
            "compactions": self.compactions,
            "prefix_drifts": self.prefix_drifts,
            "subagent_runs": self.subagent_runs,
            "subagent_wall_ms": self.subagent_wall_ms,
            "todo_scrubs": self.todo_scrubs,
            "todo_scrub_chars_saved": self.todo_scrub_chars_saved,
            // CMD-129D Gen-7 trajectory block. Same numbers as above under the names the
            // 4-day run dashboards read; the older keys stay so existing reports parse.
            "steps_total": self.steps,
            "todo_total": self.todo_total,
            "todo_completed": self.todo_completed,
            "todo_scrub_count": self.todo_scrubs,
            "read_total": self.read_total,
            "repeat_read_hits": self.repeat_reads,
            "top_read_files": self
                .top_read_files
                .iter()
                .map(|(path, count)| json!({ "path": path, "count": count }))
                .collect::<Vec<_>>(),
            "ext_dep_probe_hints": self.ext_dep_probe_hints,
            "ext_dep_probe_strongs": self.ext_dep_probe_strongs,
            "ext_dep_probe_handbacks": self.ext_dep_probe_handbacks,
            // 水位观测（2026-12-05）：被 15% 滞回 / 缓存守卫拦住几次 + 最高水位。
            "water_hold_by_hysteresis": self.water_hold_by_hysteresis,
            // 千分比 → 水位（1.0 = 阈值线满）。整数存、浮点出，报告侧不用换算。
            "water_hold_peak_ratio": self.water_hold_peak_per_mille as f64 / 1000.0,
            "water_hold_by_guard": self.water_hold_by_guard,
            "total_input_tokens": self.total_input_tokens,
            "total_cache_read_tokens": self.total_cache_read_tokens,
            "total_cache_create_tokens": self.total_cache_create_tokens,
            "total_output_tokens": self.total_output_tokens,
            "cache_hit_ratio": self.cache_hit_ratio(),
            "tool_error_rate": self.tool_error_rate(),
            "wall_ms": self.wall_ms,
        })
    }
}
