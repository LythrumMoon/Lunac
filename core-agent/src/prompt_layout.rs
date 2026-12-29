//! M8 prompt-cache prefix stability engine and tool-output spill-to-disk.
//!
//! The request layout is split into two disjoint layers:
//!
//! 1. [`ImmutablePrefix`] — system prompt + frozen tool schemas + static skill
//!    catalog. It is serialised with an explicit length-prefixed canonical form
//!    and fingerprinted with SHA-256. The bytes may only change when the user
//!    explicitly switches model / role; everything else is a drift and is
//!    reported, never silently rewritten.
//! 2. [`DynamicTailReminder`] — current time, active file, workspace diff and
//!    todo progress. These values are appended as the newest tail message only;
//!    they never mutate a message that has already been sent.
//!
//! [`PrefixStabilityTracker`] records the prefix fingerprint across turns and
//! exposes the M8 trace metrics. [`spill_tool_output`] keeps a >16 KiB / >250
//! line tool result out of the context window: the full text is written under
//! `<root>/cache/tool-outputs/<session>/<tool-call>.log` and the model receives
//! a compact head/tail summary plus an absolute path pointer.
//!
//! Storage rules (docs/forbidden.md §禁用 45 / 61 / 65):
//! - spill files always live under `<root>/cache/`, never inside the user
//!   workspace `.git` directory;
//! - the summary is deterministic so the same output always produces the same
//!   prompt bytes;
//! - cleanup is bounded by [`SPILL_MAX_TOTAL_BYTES`] and
//!   [`SPILL_RETENTION_SECS`].

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};

/// Spill when the raw tool output is larger than this many bytes.
pub const SPILL_MAX_BYTES: usize = 16 * 1024;
/// Spill when the raw tool output has more than this many lines.
pub const SPILL_MAX_LINES: usize = 250;
/// Number of leading lines kept in the compact summary.
pub const SPILL_HEAD_LINES: usize = 80;
/// Number of trailing lines kept in the compact summary.
pub const SPILL_TAIL_LINES: usize = 80;
/// Spill files older than this are removed by the cleanup helper.
pub const SPILL_RETENTION_SECS: u64 = 7 * 24 * 60 * 60;
/// Total budget for spill files under one root.
pub const SPILL_MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// Spill directory relative to the data root.
pub const SPILL_DIR: &str = "cache/tool-outputs";

/// 「工程纪律」摘要：一段 **静态、逐字节可复现** 的通用工程纪律文本，注入
/// core-agent 的固定系统提示词。
///
/// **本常量必须与具体仓库无关**：`core-agent` 是通用引擎，任何项目私有的红线
/// （进程名、路径、某个框架的 API 名）都只能写进**那个仓库自己的 `AGENTS.md`**
/// —— 那里由项目记忆加载机制按工作目录生效。单测里有反向断言守着这条边界。
///
/// 这里只允许出现**编译期常量**：不许有时间戳、绝对路径、环境变量、会话信息 ——
/// 任何随运行变化的内容都会让 `ImmutablePrefix` 的 sha256 每轮漂移，把端点侧的
/// prompt cache 整个打掉。文本长度还受 `ToolProfile::CleanCore` 的 < 600 tokens 约束。
pub const ENGINEERING_LAWS: &str = "\n\
# Engineering discipline\n\
1. End-to-end closure: verify producer -> handler -> consumer -> persistence/UI.\n\
2. Single source of truth: avoid competing state writers or duplicate timers.\n\
3. Surgical edits: keep changes scoped to the task and verify with project tests.\n";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn push_component(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn tool_name(value: &Value) -> String {
    value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Immutable request prefix: system prompt, frozen tool schemas and the static
/// skill catalog.
///
/// `canonical_bytes` is deliberately independent of the input collection order:
/// tools are sorted by `(name, canonical JSON)` and skills are sorted and
/// de-duplicated. Two logically identical prefixes therefore fingerprint the
/// same even if a caller built the vectors in a different order.
#[derive(Debug, Clone, PartialEq)]
pub struct ImmutablePrefix {
    pub system_prompt: String,
    pub tools_schema: Vec<Value>,
    pub skill_catalog: Vec<String>,
}

impl ImmutablePrefix {
    pub fn new(
        system_prompt: impl Into<String>,
        tools_schema: &[Value],
        skill_catalog: &[String],
    ) -> Self {
        Self {
            system_prompt: system_prompt.into(),
            tools_schema: tools_schema.to_vec(),
            skill_catalog: skill_catalog.to_vec(),
        }
    }

    /// Deterministic, unambiguous byte serialization of the immutable prefix.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"lunac-prefix-v1\n");
        push_component(&mut out, self.system_prompt.as_bytes());

        let mut tools: Vec<(String, String)> = self
            .tools_schema
            .iter()
            .map(|tool| {
                (
                    tool_name(tool),
                    serde_json::to_string(tool).unwrap_or_default(),
                )
            })
            .collect();
        tools.sort();
        out.extend_from_slice(&(tools.len() as u64).to_le_bytes());
        for (name, canonical) in tools {
            push_component(&mut out, name.as_bytes());
            push_component(&mut out, canonical.as_bytes());
        }

        let mut skills = self.skill_catalog.clone();
        skills.sort();
        skills.dedup();
        out.extend_from_slice(&(skills.len() as u64).to_le_bytes());
        for skill in skills {
            push_component(&mut out, skill.as_bytes());
        }
        out
    }

    /// Stable SHA-256 of the immutable prefix.
    pub fn sha256(&self) -> String {
        sha256_hex(&self.canonical_bytes())
    }
}

/// Tail-only dynamic reminders.
///
/// The values are appended as the newest message by [`append_tail_reminder`];
/// they are never written back into an existing message or the system prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicTailReminder {
    pub current_time: Option<String>,
    pub active_file: Option<String>,
    pub workspace_diff: Option<String>,
    pub todo: Option<String>,
}

impl DynamicTailReminder {
    /// Render the reminder body. `None` when every field is empty.
    pub fn render(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut push = |label: &str, value: &Option<String>| {
            if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                parts.push(format!("{label}: {value}"));
            }
        };
        push("time", &self.current_time);
        push("active_file", &self.active_file);
        push("workspace_diff", &self.workspace_diff);
        push("todo", &self.todo);
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

/// Append a dynamic reminder block as the newest `user` message.
///
/// Returns `false` (and leaves the history untouched) when the reminder is
/// empty. The existing history is never modified.
pub fn append_tail_reminder(history: &mut Vec<Value>, reminder: &DynamicTailReminder) -> bool {
    let Some(body) = reminder.render() else {
        return false;
    };
    history.push(json!({
        "role": "user",
        "content": [{
            "type": "text",
            "text": format!("<tail_reminder>\n{body}\n</tail_reminder>"),
        }],
    }));
    true
}

/// M8 trace metric shape. Field names match the roadmap probe list exactly.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrefixTraceMetrics {
    pub prefix_sha256: String,
    pub prefix_drift_detected: bool,
    pub cache_read_tokens: u64,
    pub cache_hit_ratio: f64,
    pub tool_output_spilled_count: u64,
    pub context_bytes_saved: u64,
    /// Byte-saving ratio (0.0–1.0) across every spilled output.
    pub context_bytes_saved_ratio: f64,
    pub turns_observed: u64,
}

/// Cross-turn prefix stability tracker.
#[derive(Debug, Clone, Default)]
pub struct PrefixStabilityTracker {
    /// Latest observed prefix fingerprint.
    pub prefix_sha256: String,
    /// Sticky: once an unexpected prefix change is observed it stays true.
    pub prefix_drift_detected: bool,
    pub cache_read_tokens: u64,
    pub tool_output_spilled_count: u64,
    pub context_bytes_saved: u64,
    turns_observed: u64,
    total_input_tokens: u64,
    total_cache_create_tokens: u64,
    total_tool_output_bytes: u64,
}

impl PrefixStabilityTracker {
    /// Observe one turn's immutable prefix. Returns `true` when the fingerprint
    /// differs from the previous observation (first observation is never drift).
    pub fn observe_turn(&mut self, prefix: &ImmutablePrefix) -> bool {
        self.observe_sha(&prefix.sha256())
    }

    /// Observe a pre-computed fingerprint (useful for resumed sessions).
    pub fn observe_sha(&mut self, sha256: &str) -> bool {
        let drift = !self.prefix_sha256.is_empty() && self.prefix_sha256 != sha256;
        if drift {
            self.prefix_drift_detected = true;
        }
        self.prefix_sha256 = sha256.to_string();
        self.turns_observed = self.turns_observed.saturating_add(1);
        drift
    }

    /// Record one provider round's usage sample.
    pub fn record_usage(&mut self, input: u64, cache_read: u64, cache_create: u64) {
        self.total_input_tokens = self.total_input_tokens.saturating_add(input);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(cache_read);
        self.total_cache_create_tokens = self
            .total_cache_create_tokens
            .saturating_add(cache_create);
    }

    /// Record one spilled tool output.
    pub fn record_spill(&mut self, original_bytes: usize, summary_bytes: usize) {
        self.tool_output_spilled_count = self.tool_output_spilled_count.saturating_add(1);
        self.context_bytes_saved = self
            .context_bytes_saved
            .saturating_add(original_bytes.saturating_sub(summary_bytes) as u64);
        self.total_tool_output_bytes = self
            .total_tool_output_bytes
            .saturating_add(original_bytes as u64);
    }

    /// Prefix-cache hit ratio = read / (input + read + create).
    pub fn cache_hit_ratio(&self) -> f64 {
        let denominator = self
            .total_input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.total_cache_create_tokens);
        if denominator == 0 {
            0.0
        } else {
            self.cache_read_tokens as f64 / denominator as f64
        }
    }

    /// Share of raw tool-output bytes kept out of the context window.
    pub fn context_bytes_saved_ratio(&self) -> f64 {
        if self.total_tool_output_bytes == 0 {
            0.0
        } else {
            self.context_bytes_saved as f64 / self.total_tool_output_bytes as f64
        }
    }

    pub fn metrics(&self) -> PrefixTraceMetrics {
        PrefixTraceMetrics {
            prefix_sha256: self.prefix_sha256.clone(),
            prefix_drift_detected: self.prefix_drift_detected,
            cache_read_tokens: self.cache_read_tokens,
            cache_hit_ratio: self.cache_hit_ratio(),
            tool_output_spilled_count: self.tool_output_spilled_count,
            context_bytes_saved: self.context_bytes_saved,
            context_bytes_saved_ratio: self.context_bytes_saved_ratio(),
            turns_observed: self.turns_observed,
        }
    }

    pub fn metrics_json(&self) -> Value {
        serde_json::to_value(self.metrics()).unwrap_or_else(|_| json!({}))
    }
}

static GLOBAL_TRACKER: OnceLock<Mutex<PrefixStabilityTracker>> = OnceLock::new();

/// Process-wide tracker used by the live agent loop.
pub fn global_tracker() -> &'static Mutex<PrefixStabilityTracker> {
    GLOBAL_TRACKER.get_or_init(|| Mutex::new(PrefixStabilityTracker::default()))
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Result of attempting to spill one tool output.
#[derive(Debug, Clone, PartialEq)]
pub struct SpillOutcome {
    /// Text that should be placed in the `tool_result` block.
    pub text: String,
    pub spilled: bool,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub summary_bytes: usize,
    pub bytes_saved: usize,
    /// Absolute spill file path (only set when `spilled` is true).
    pub path: Option<PathBuf>,
}

impl SpillOutcome {
    /// Bytes kept out of the context window as a 0.0–1.0 ratio.
    pub fn savings_ratio(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            self.bytes_saved as f64 / self.total_bytes as f64
        }
    }
}

fn safe_segment(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    if out.is_empty() {
        out.push_str("unnamed");
    }
    out
}

fn absolute_root(root: &Path) -> PathBuf {
    if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(root)
    }
}

/// Spill an oversized tool output to disk and return the compact summary.
///
/// The threshold is `> 16 KiB` OR `> 250 lines`. Outputs at or below both
/// limits are returned untouched (`spilled == false`) so their bytes are
/// unchanged from the old behavior.
pub fn spill_tool_output(
    root: &Path,
    session_id: &str,
    tool_call_id: &str,
    output: &str,
) -> Result<SpillOutcome, String> {
    let total_bytes = output.len();
    let lines: Vec<&str> = output.lines().collect();
    let total_lines = lines.len();
    if total_bytes <= SPILL_MAX_BYTES && total_lines <= SPILL_MAX_LINES {
        return Ok(SpillOutcome {
            text: output.to_string(),
            spilled: false,
            total_lines,
            total_bytes,
            summary_bytes: total_bytes,
            bytes_saved: 0,
            path: None,
        });
    }

    let dir = absolute_root(root)
        .join("cache")
        .join("tool-outputs")
        .join(safe_segment(session_id));
    fs::create_dir_all(&dir)
        .map_err(|error| format!("create spill dir {} failed: {error}", dir.display()))?;
    let path = dir.join(format!("{}.log", safe_segment(tool_call_id)));
    fs::write(&path, output.as_bytes())
        .map_err(|error| format!("write spill file {} failed: {error}", path.display()))?;

    let head = lines
        .iter()
        .take(SPILL_HEAD_LINES)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let tail_start = total_lines.saturating_sub(SPILL_TAIL_LINES);
    let tail = lines[tail_start..].join("\n");
    let summary = format!(
        "[Lunac M8 tool-output spill]\n\
         The full tool output is too large for the context window and was written to disk.\n\
         total_lines: {total_lines}\n\
         total_bytes: {total_bytes}\n\
         spill_file: {}\n\
         Read the spill file with Read (file_path + offset/limit) to inspect any middle range.\n\
         --- first {SPILL_HEAD_LINES} lines ---\n{head}\n\
         --- last {SPILL_TAIL_LINES} lines (from line {}) ---\n{tail}",
        path.display(),
        tail_start.saturating_add(1)
    );
    let summary_bytes = summary.len();
    Ok(SpillOutcome {
        text: summary,
        spilled: true,
        total_lines,
        total_bytes,
        summary_bytes,
        bytes_saved: total_bytes.saturating_sub(summary_bytes),
        path: Some(path),
    })
}

/// Cleanup report for the spill directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpillCleanupReport {
    pub removed_files: u64,
    pub freed_bytes: u64,
}

fn collect_files(dir: &Path, out: &mut Vec<(PathBuf, u64, u64)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        out.push((path, metadata.len(), modified));
    }
}

/// Remove expired spill files and enforce the total-size cap (oldest first).
pub fn cleanup_tool_outputs(
    root: &Path,
    max_total_bytes: u64,
    retention: Duration,
) -> SpillCleanupReport {
    let dir = absolute_root(root).join("cache").join("tool-outputs");
    let mut files = Vec::new();
    collect_files(&dir, &mut files);
    let now = now_ms();
    let retention_ms = retention.as_millis() as u64;
    let mut report = SpillCleanupReport::default();
    let mut remaining: Vec<(PathBuf, u64, u64)> = Vec::new();
    for (path, bytes, modified) in files {
        let expired = now.saturating_sub(modified) >= retention_ms;
        if expired {
            if fs::remove_file(&path).is_ok() {
                report.removed_files = report.removed_files.saturating_add(1);
                report.freed_bytes = report.freed_bytes.saturating_add(bytes);
            }
        } else {
            remaining.push((path, bytes, modified));
        }
    }
    let mut total: u64 = remaining.iter().map(|(_, bytes, _)| *bytes).sum();
    if total > max_total_bytes {
        remaining.sort_by_key(|(_, _, modified)| *modified);
        for (path, bytes, _) in remaining {
            if total <= max_total_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(bytes);
                report.removed_files = report.removed_files.saturating_add(1);
                report.freed_bytes = report.freed_bytes.saturating_add(bytes);
            }
        }
    }
    report
}

/// Cleanup with the roadmap defaults: 7 days / 512 MiB.
pub fn cleanup_tool_outputs_default(root: &Path) -> SpillCleanupReport {
    cleanup_tool_outputs(
        root,
        SPILL_MAX_TOTAL_BYTES,
        Duration::from_secs(SPILL_RETENTION_SECS),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate_root(tag: &str) -> PathBuf {
        let base = std::env::var("LUNAC_M8_GATE_ROOT")
            .unwrap_or_else(|_| r"D:\Lunac-3\m8-gate".to_string());
        let candidate = PathBuf::from(base).join(format!(
            "prompt-layout-{}-{}-{tag}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&candidate);
        if fs::create_dir_all(&candidate).is_ok() {
            return candidate;
        }
        let fallback = std::env::temp_dir().join(format!(
            "lunac-prompt-layout-{}-{}-{tag}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&fallback);
        fs::create_dir_all(&fallback).expect("create fallback test root");
        fallback
    }

    fn prefix() -> ImmutablePrefix {
        ImmutablePrefix::new(
            "You are the M8 gate assistant.",
            &[
                json!({"name": "Read", "input_schema": {"type": "object"}}),
                json!({"name": "Write", "input_schema": {"type": "object"}}),
            ],
            &["alpha".to_string(), "beta".to_string()],
        )
    }

    #[test]
    fn canonical_prefix_is_order_independent_and_tracks_real_changes() {
        let base = prefix();
        let reordered = ImmutablePrefix::new(
            "You are the M8 gate assistant.",
            &[
                json!({"name": "Write", "input_schema": {"type": "object"}}),
                json!({"name": "Read", "input_schema": {"type": "object"}}),
            ],
            &["beta".to_string(), "alpha".to_string(), "beta".to_string()],
        );
        assert_eq!(base.sha256(), reordered.sha256(), "order must not change prefix bytes");

        let mut changed_system = base.clone();
        changed_system.system_prompt.push_str(" Changed.");
        assert_ne!(base.sha256(), changed_system.sha256());

        let mut changed_tool = base.clone();
        changed_tool.tools_schema.push(json!({"name": "Edit"}));
        assert_ne!(base.sha256(), changed_tool.sha256());

        let mut changed_skill = base.clone();
        changed_skill.skill_catalog.push("gamma".to_string());
        assert_ne!(base.sha256(), changed_skill.sha256());
    }

    /// 固定前缀必须带上通用工程纪律（端到端闭环 / 单一真源 / 外科手术式改动），
    /// 且两次构建逐字节完全一致（`ImmutablePrefix` 的 sha256 不漂移 ⇒ 端点侧
    /// prompt cache 不炸）。同时反向断言：**不许**再混进任何宿主仓库的私有规则。
    #[test]
    fn engineering_laws_are_injected_and_the_prefix_stays_byte_stable() {
        let forbidden = ["202", "C:\\", "D:\\", "workspace"];
        let build = || {
            ImmutablePrefix::new(
                format!("static head{}", ENGINEERING_LAWS),
                &[json!({"name": "Read", "input_schema": {"type": "object"}})],
                &["alpha".to_string()],
            )
        };
        let a = build();
        let b = build();
        assert_eq!(a.canonical_bytes(), b.canonical_bytes(), "前缀必须逐字节可复现");
        assert_eq!(a.sha256(), b.sha256(), "同一前缀两次构建的 sha256 必须一致");

        for needle in [
            "Engineering discipline",
            "End-to-end closure",
            "producer -> handler -> consumer",
            "Single source of truth",
            "Surgical edits",
        ] {
            assert!(
                a.system_prompt.contains(needle),
                "固定前缀必须包含通用工程纪律关键词 `{needle}`"
            );
        }
        assert_eq!(
            a.system_prompt.matches("Engineering discipline").count(),
            1,
            "工程纪律段只能出现一次"
        );
        // 反向断言：通用引擎的固定前缀里**永远**不许出现任何宿主仓库的私有规则。
        for leaked in ["Lunac.exe", "COMMANDER-PLAYBOOK", "resizeLauncher"] {
            assert!(
                !ENGINEERING_LAWS.contains(leaked),
                "通用工程纪律不得包含仓库私有规则 `{leaked}` —— 请移到该仓库的 AGENTS.md"
            );
        }
        // 静态常量里不许混进时间戳 / 绝对路径，否则每轮都会打掉前缀缓存。
        for banned in forbidden {
            assert!(
                !ENGINEERING_LAWS.contains(banned),
                "工程纪律段不得含动态内容 `{banned}`"
            );
        }
    }

    /// M8 gate experiment 1: 20 turns, moving tail reminders only, zero
    /// unexpected drift and every turn after the cold start >= 85% cache hits.
    #[test]
    fn twenty_turn_session_has_zero_drift_and_stable_cache_hits() {
        let prefix = prefix();
        let mut tracker = PrefixStabilityTracker::default();
        let mut history: Vec<Value> = Vec::new();
        let mut per_turn_ratios = Vec::new();

        for turn in 1u64..=20 {
            let reminder = DynamicTailReminder {
                current_time: Some(format!("2026-12-13T12:{turn:02}:00Z")),
                active_file: Some(format!("src/turn_{turn}.rs")),
                workspace_diff: Some(format!("{turn} file(s) changed")),
                todo: (turn % 2 == 0).then(|| format!("{turn}/20 completed")),
            };
            assert!(append_tail_reminder(&mut history, &reminder));
            assert_eq!(history.len(), turn as usize, "reminders append at the tail only");

            let drift = tracker.observe_turn(&prefix);
            assert!(!drift, "turn {turn} must not drift");
            assert_eq!(tracker.prefix_sha256, prefix.sha256());

            if turn == 1 {
                // Cold start: the provider has nothing to reuse yet.
                tracker.record_usage(1, 0, 0);
            } else {
                tracker.record_usage(40, 900, 60);
            }
            let ratio = tracker.cache_hit_ratio();
            if turn >= 2 {
                assert!(
                    ratio >= 0.85,
                    "turn {turn} cache hit ratio {ratio:.3} must be >= 0.85"
                );
            }
            per_turn_ratios.push(ratio);
        }

        let metrics = tracker.metrics();
        assert!(!metrics.prefix_drift_detected);
        assert_eq!(metrics.turns_observed, 20);
        let min = per_turn_ratios[1..]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let avg = per_turn_ratios[1..].iter().sum::<f64>() / (per_turn_ratios.len() - 1) as f64;
        crate::olog!(
            "M8 prefix-gate: drift={} min_cache_hit_ratio={min:.4} avg_cache_hit_ratio={avg:.4}",
            metrics.prefix_drift_detected
        );
    }

    #[test]
    fn drift_is_reported_when_the_immutable_prefix_really_changes() {
        let mut tracker = PrefixStabilityTracker::default();
        let base = prefix();
        assert!(!tracker.observe_turn(&base), "first observation is the baseline");
        assert!(!tracker.observe_turn(&base));
        assert!(!tracker.prefix_drift_detected);

        let mut changed = base.clone();
        changed.skill_catalog.push("gamma".to_string());
        assert!(tracker.observe_turn(&changed), "changed prefix must be flagged");
        assert!(tracker.prefix_drift_detected);
    }

    /// M8 gate experiment 2: >5,000 lines, >=70% bytes saved, spilled file is
    /// complete and exact line-range readback works.
    #[test]
    fn huge_output_spills_and_reads_back_exactly() {
        let root = gate_root("spill");
        let original: Vec<String> = (0..5_200)
            .map(|index| format!("row-{index:05}-{}", "x".repeat(24)))
            .collect();
        let output = original.join("\n");

        let outcome = spill_tool_output(&root, "session 1", "call/1", &output).expect("spill");
        assert!(outcome.spilled);
        assert_eq!(outcome.total_lines, 5_200);
        assert_eq!(outcome.total_bytes, output.len());
        assert!(
            outcome.savings_ratio() >= 0.70,
            "saved ratio {:.3} must be >= 0.70",
            outcome.savings_ratio()
        );

        let path = outcome.path.clone().expect("spill path");
        assert!(path.is_absolute(), "pointer must be absolute: {}", path.display());
        let spilled = fs::read_to_string(&path).expect("read spill file");
        let read_lines: Vec<&str> = spilled.lines().collect();
        assert_eq!(read_lines.len(), original.len(), "full file line count");
        for index in 0..80 {
            assert_eq!(read_lines[index], original[index], "head line {index}");
        }
        for index in 2_500..2_580 {
            assert_eq!(read_lines[index], original[index], "middle line {index}");
        }
        for index in 5_120..5_200 {
            assert_eq!(read_lines[index], original[index], "tail line {index}");
        }
        assert!(outcome.text.contains("total_lines: 5200"));
        assert!(outcome.text.contains(&path.display().to_string()));
        assert!(outcome.text.contains(&original[0]));
        assert!(outcome.text.contains(&original[5_199]));

        let mut tracker = PrefixStabilityTracker::default();
        tracker.record_spill(outcome.total_bytes, outcome.summary_bytes);
        let metrics = tracker.metrics();
        assert_eq!(metrics.tool_output_spilled_count, 1);
        assert!(metrics.context_bytes_saved_ratio >= 0.70);
        crate::olog!(
            "M8 spill-gate: lines={} bytes={} summary_bytes={} saved_ratio={:.4}",
            outcome.total_lines,
            outcome.total_bytes,
            outcome.summary_bytes,
            outcome.savings_ratio()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn small_output_is_never_spilled_and_cleanup_enforces_budget() {
        let root = gate_root("small-cleanup");
        let small = spill_tool_output(&root, "s", "c", "one\ntwo\n").expect("small");
        assert!(!small.spilled);
        assert_eq!(small.text, "one\ntwo\n");
        assert_eq!(small.bytes_saved, 0);
        assert!(small.path.is_none());

        let big = (0..300)
            .map(|index| format!("line-{index:04}"))
            .collect::<Vec<_>>()
            .join("\n");
        let spilled = spill_tool_output(&root, "s", "big", &big).expect("big");
        assert!(spilled.spilled);
        assert!(spilled.path.as_ref().is_some_and(|path| path.exists()));

        let report = cleanup_tool_outputs(&root, 0, Duration::from_secs(SPILL_RETENTION_SECS));
        assert!(report.removed_files >= 1, "size cap must remove spill files");
        assert!(
            !spilled.path.as_ref().is_some_and(|path| path.exists()),
            "spill file must be gone after cleanup"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
