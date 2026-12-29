// ─────────────────────────────────────────────────────────────────────────────
// Detachable heuristics (CMD-086, Bitter-Lesson Principle)
// ─────────────────────────────────────────────────────────────────────────────

/// Master switch for the harness heuristics. `LUNAC_HARNESS_HEURISTICS=0|off|false|no`
/// detaches **all** of them in one place, so a future model that no longer needs the
/// crutches can run the loop without editing call sites.
pub const HEURISTICS_ENV: &str = "LUNAC_HARNESS_HEURISTICS";

/// One-line repeat-read hint appended to a `Read` result.
///
/// Kept short on purpose: it rides inside the existing `tool_result` text so the message
/// count / block shape never changes (prefix-cache discipline).
pub const REPEAT_READ_NUDGE: &str =
    "[harness] 该文件本轮已重复读取多次，请直接复用上下文并用 ApplyPatch 合批修改。";

/// Phase-8 Wave P8-0：防碎步的提醒阈值 —— 同一文件**连续**单点 `Edit` 到这个次数
/// （及之后每 3 次）给一行引导。与 `telemetry::FRAGMENTED_EDIT_THRESHOLD` 同一个数，
/// 这里是给 harness 侧读的公开常量（避免 harness 反向依赖 telemetry）。
pub const FRAGMENTED_EDIT_NUDGE_AT: u32 = 3;

/// CMD-129C: how many times one file must be read in a session before the slow loop
/// builds a structural index card for it. Mirrors `mind_graph::FILE_CARD_REPEAT_READS`
/// (kept as a literal here: `core-agent` does not depend on the `lunac_core` crate).
pub const FILE_CARD_REPEAT_READS: usize = 6;

/// Toggleable harness heuristics. Defaults: pagers stripped, nudges after 3 reads,
/// unchanged `Read` results deduplicated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeuristicsConfig {
    pub strip_interactive_pagers: bool,
    pub repeat_read_nudge_threshold: usize,
    /// CMD-100: when the exact same `Read` (path + offset + limit) sees an unchanged
    /// file (same mtime + size), return a compact stub instead of the whole content.
    pub dedup_unchanged_reads: bool,
    /// CMD-129B: fold bulky read-only tool output of a finished `TodoWrite` item into a
    /// deterministic milestone stub (`>= TODO_FOLD_MIN_CHARS` accumulated first).
    pub todo_span_folding: bool,
    /// CMD-129C: let the slow loop request a structural index card for files that are
    /// large or read `>= FILE_CARD_REPEAT_READS` times in a session.
    pub structure_cards: bool,
}

impl Default for HeuristicsConfig {
    fn default() -> Self {
        Self {
            strip_interactive_pagers: true,
            // Batch 2B：默认关闭重复读打断（正常代码阅读不该被插话）；
            // `LUNAC_HARNESS_HEURISTICS=on` 可显式恢复 3 次阈值。
            repeat_read_nudge_threshold: 0,
            dedup_unchanged_reads: true,
            todo_span_folding: true,
            structure_cards: true,
        }
    }
}

impl HeuristicsConfig {
    /// Read `LUNAC_HARNESS_HEURISTICS` (pure parsing lives in [`Self::parse`]).
    pub fn from_env() -> Self {
        Self::parse(std::env::var(HEURISTICS_ENV).ok().as_deref())
    }

    /// `None` / empty / `1` / `on` / `true` => defaults.
    /// `0` / `off` / `false` / `no` => fully detached (no stripping, no nudges, no dedup).
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("0") | Some("off") | Some("false") | Some("no") | Some("disabled") => Self {
                strip_interactive_pagers: false,
                repeat_read_nudge_threshold: 0,
                dedup_unchanged_reads: false,
                todo_span_folding: false,
                structure_cards: false,
            },
            Some("on") | Some("1") | Some("true") | Some("yes") => Self {
                repeat_read_nudge_threshold: 3,
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    /// `true` when at least one heuristic is active.
    pub fn enabled(&self) -> bool {
        self.strip_interactive_pagers
            || self.repeat_read_nudge_threshold > 0
            || self.dedup_unchanged_reads
            || self.todo_span_folding
            || self.structure_cards
    }

    /// Phase-8 Wave P8-0：防碎步提醒是否下发（跟随总开关：
    /// `LUNAC_HARNESS_HEURISTICS=0` 时一并静默）。
    pub fn fragmented_edit_nudge(&self) -> bool {
        self.strip_interactive_pagers
    }
}

/// Strip a **trailing** interactive pager from a shell command.
///
/// Only the last unquoted pipe segment is considered, and only when it is exactly one
/// of `more`, `more +0`, `less`, `less -R` (case-insensitive; whitespace-normalised).
/// Normal pipes (`| findstr`, `| Select-String`, `| head`, …) are preserved byte for
/// byte, as is any `|` inside single or double quotes.
///
/// Returns `(cleaned, modified)`.
pub fn sanitize_shell_command(cmd: &str) -> (String, bool) {
    let Some(pipe) = last_unquoted_pipe(cmd) else {
        return (cmd.to_string(), false);
    };
    let tail = cmd[pipe + 1..]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let is_pager = matches!(tail.as_str(), "more" | "more +0" | "less" | "less -r");
    if !is_pager {
        return (cmd.to_string(), false);
    }
    let cleaned = cmd[..pipe].trim_end().to_string();
    if cleaned.is_empty() {
        // A command that is *only* a pager is not a tail we can safely remove.
        return (cmd.to_string(), false);
    }
    (cleaned, true)
}

/// Byte index of the last `|` outside quotes.
///
/// No escape processing: Windows paths contain `\` and PowerShell escapes with `` ` ``,
/// so treating `\` as an escape would mis-parse ordinary paths. Quote toggling alone is
/// enough for pager detection.
fn last_unquoted_pipe(cmd: &str) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut last = None;
    for (index, ch) in cmd.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '|' if !in_single && !in_double => last = Some(index),
            _ => {}
        }
    }
    last
}
