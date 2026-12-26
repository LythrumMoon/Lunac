//! Phase-1 Agent Harness primitives (CMD-083).
//!
//! Implements the DeepSeek-harness-inspired (dsh) building blocks described in
//! `docs/unified-mind-architecture.md` with **zero new Cargo crates**:
//!
//! 1. [`SessionTracker`] — explicit 3-level `Session -> Turn -> Step` lifecycle.
//! 2. [`SessionEvent`] + [`SessionLog`] — append-only, event-sourced JSONL trace
//!    (optional file sink controlled by `LUNAC_SESSION_TRACE`) and [`SessionMetrics`]
//!    summary for `D:\test` A/B benchmarking.
//! 3. [`ToolPipeline`] / [`run_pipeline`] — deterministic 5-stage tool pipeline
//!    (`PreExecute -> Guard -> Execute -> PostExecute -> FormatResult`).
//! 4. [`ContextAssembler`] — immutable [`FrozenPrefix`] with a deterministic FNV-1a
//!    fingerprint plus a non-accumulative per-turn [`TurnOverlay`].
//! 5. [`SlowLoopQueue`] — bounded `CognitiveEvent` queue that only drains on
//!    `Idle` / `Ended` boundaries (never mid-step).
//!
//! Hard invariants enforced here:
//! - The fast loop never blocks on slow-loop work: queuing is O(1) and bounded.
//! - The frozen prefix never mutates within a session; drift is reported, not "fixed".
//! - `PostExecute` cannot inject a synchronous reflection loop: its closure returns `()`
//!   and the only side effect the runner performs is pushing a read-only `CognitiveEvent`.
//!
//! Phase-1 deliberately ships a complete primitive surface (including pieces that the
//! current `main.rs` wiring does not consume yet). Unit tests exercise all of it; the
//! `dead_code` allowance keeps `cargo check --release` at zero warnings for the parts
//! that later phases will wire in.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// Optional environment variable pointing at the JSONL trace file.
pub const SESSION_TRACE_ENV: &str = "LUNAC_SESSION_TRACE";

/// Bound of the slow-loop ring queue. Bounded on purpose: a broken slow loop must
/// never grow memory without limit or back-pressure the fast loop.
pub const SLOW_LOOP_CAPACITY: usize = 256;

/// CMD-129D: how many re-read targets the trace records (`top_read_files`).
///
/// Capped at 3 on purpose: the metric answers "which files did the model keep coming
/// back to", and the 4th+ entries add trace bytes without changing that answer.
pub const TOP_READ_FILES: usize = 3;

/// CMD-129D: hard ceiling for `cache/logs/harness-trace.jsonl` before it is rotated.
///
/// 4 days of autonomous work appends thousands of events; without a cap the file grows
/// without limit and `read_jsonl` at the end of the run gets slower than the run itself.
pub const TRACE_ROTATE_BYTES: u64 = 10 * 1024 * 1024;

/// How many rotated generations to keep (`harness-trace.jsonl.1` … `.3`).
pub const TRACE_ROTATE_KEEP: usize = 3;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Deterministic 64-bit FNV-1a. Used for prefix fingerprints (zero extra deps).
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Extract a stable, human-readable key for a tool invocation.
///
/// The key feeds repeat-read detection: the same `Read` target observed twice in one
/// session means the model is re-reading the same evidence. Inputs without a common
/// location field fall back to a deterministic hash of the JSON payload.
pub fn target_key(tool: &str, input: &Value) -> String {
    const KEYS: [&str; 8] = [
        "file_path",
        "path",
        "notebook_path",
        "pattern",
        "command",
        "url",
        "query",
        "target",
    ];
    for key in KEYS {
        if let Some(value) = input.get(key).and_then(Value::as_str) {
            if !value.trim().is_empty() {
                return format!("{tool}:{value}");
            }
        }
    }
    let rendered = serde_json::to_string(input).unwrap_or_default();
    format!("{tool}:#{:016x}", fnv1a_64(rendered.as_bytes()))
}

fn is_read_tool(tool: &str) -> bool {
    matches!(
        tool,
        "Read" | "Glob" | "Grep" | "NotebookRead" | "ListDir"
    )
}

/// Turn one `target_key` into a privacy-safe, workspace-relative path (CMD-129D).
///
/// `target_key` is `"<Tool>:<value>"`; the value is whatever the tool was pointed at
/// (`Read` ⇒ a file path, `Grep` ⇒ a pattern, ...). Telemetry must never carry an
/// absolute home directory, so an absolute path is folded to its last two components
/// when it is not under the workspace root. Keys without a path-shaped value (the
/// `"#<hash>"` fallback for inputs with no location field) yield an empty string and
/// are simply not counted.
pub fn read_path_from_key(tool: &str, key: &str) -> String {
    let Some(value) = key.strip_prefix(tool).and_then(|rest| rest.strip_prefix(':')) else {
        return String::new();
    };
    let value = value.trim();
    if value.is_empty() || value.starts_with('#') {
        return String::new();
    }
    let unified = value.replace('\\', "/");
    let lower = unified.to_ascii_lowercase();
    // Workspace-relative already: keep as-is (this is the common, useful case).
    let looks_absolute = lower.starts_with('/') || lower.get(1..2) == Some(":");
    if !looks_absolute {
        return unified;
    }
    // Absolute: fold to the last two components so no user name leaks into the trace.
    let parts: Vec<&str> = unified.split('/').filter(|p| !p.is_empty()).collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].to_string(),
        n => format!("{}/{}", parts[n - 2], parts[n - 1]),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// CMD-100: unchanged-`Read` deduplication
// ─────────────────────────────────────────────────────────────────────────────

/// Stable identity of one `Read` range: path + offset + limit. Two calls with the same
/// key are comparable only when the backing file also kept the same fingerprint.
pub fn read_cache_key(input: &Value) -> Option<String> {
    let path = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)?
        .trim();
    if path.is_empty() {
        return None;
    }
    let offset = input
        .get("offset")
        .map(Value::to_string)
        .unwrap_or_default();
    let limit = input.get("limit").map(Value::to_string).unwrap_or_default();
    // `\u{1f}` (unit separator) cannot appear in a real Windows/POSIX path, so the key
    // stays unambiguous even for paths that contain spaces or pipes.
    Some(format!("{path}\u{1f}{offset}\u{1f}{limit}"))
}

/// File fingerprint captured after a successful `Read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadFingerprint {
    pub mtime_ms: u128,
    pub len: u64,
}

/// Normalise a path for comparison: separators unified, case folded (Windows paths are
/// case-insensitive), trailing separators dropped.
fn normalize_path_for_match(raw: &str) -> String {
    raw.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// `true` when two spellings point at the same file: identical after normalisation, or
/// one is the absolute form of the other (relative vs. absolute `Read` / `Write`).
fn same_file_spelling(cached: &str, target: &str) -> bool {
    let c = normalize_path_for_match(cached);
    let t = normalize_path_for_match(target);
    if c == t {
        return true;
    }
    let suffix = |abs: &str, rel: &str| {
        !rel.is_empty() && abs.len() > rel.len() && abs.ends_with(&format!("\\{rel}"))
    };
    suffix(&c, &t) || suffix(&t, &c)
}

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

// ─────────────────────────────────────────────────────────────────────────────
// Turn checkpoints (CMD-086)
// ─────────────────────────────────────────────────────────────────────────────

/// Environment variable naming the cross-restart turn checkpoint file.
pub const CHECKPOINT_ENV: &str = "LUNAC_CHECKPOINT_FILE";

/// Durable snapshot of the current turn, written when `LUNAC_CHECKPOINT_FILE` is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCheckpoint {
    pub session_id: String,
    pub turn: u64,
    pub last_completed_step: u64,
    pub status: String,
    pub workspace: String,
    pub updated_ms: u64,
}

impl TurnCheckpoint {
    pub fn new(
        session_id: impl Into<String>,
        turn: u64,
        last_completed_step: u64,
        status: impl Into<String>,
        workspace: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            turn,
            last_completed_step,
            status: status.into(),
            workspace: workspace.into(),
            updated_ms: now_ms(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "session_id": self.session_id,
            "turn": self.turn,
            "last_completed_step": self.last_completed_step,
            "status": self.status,
            "workspace": self.workspace,
            "updated_ms": self.updated_ms,
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            session_id: value.get("session_id")?.as_str()?.to_string(),
            turn: value.get("turn")?.as_u64()?,
            last_completed_step: value.get("last_completed_step")?.as_u64()?,
            status: value.get("status")?.as_str()?.to_string(),
            workspace: value.get("workspace")?.as_str()?.to_string(),
            updated_ms: value.get("updated_ms")?.as_u64()?,
        })
    }
}

/// Atomic checkpoint write: same-directory temp file, `sync_all`, then rename.
///
/// Windows cannot `rename` over an existing file, so the destination is removed first
/// only on that error path (the temp file still holds the complete new snapshot).
pub fn write_checkpoint(path: &Path, checkpoint: &TurnCheckpoint) -> io::Result<()> {
    let rendered = serde_json::to_string_pretty(&checkpoint.to_json())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut file = fs::File::create(&temp)?;
        file.write_all(rendered.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
    }
    match fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(path);
            fs::rename(&temp, path)
        }
    }
}

/// Read a checkpoint written by [`write_checkpoint`].
pub fn read_checkpoint(path: &Path) -> io::Result<TurnCheckpoint> {
    let raw = fs::read_to_string(path)?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    TurnCheckpoint::from_json(&value).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "checkpoint JSON missing required fields",
        )
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Scenario-aware tool surface (CMD-084 P0-2)
// ─────────────────────────────────────────────────────────────────────────────

/// Environment variable selecting the scenario-aware tool surface.
pub const TOOL_PROFILE_ENV: &str = "LUNAC_TOOL_PROFILE";

/// Environment variable carrying the selected model id (host-injected; a direct
/// `agent.exe` invocation is the one case where nothing else tells us the model).
pub const MODEL_ENV: &str = "LUNAC_AGENT_MODEL";

/// Strong-reasoning frontier model markers (lowercase substring match; the short
/// markers require a left word boundary). Kept value-for-value in sync with
/// `crates/lunac-core/src/agent.rs::FRONTIER_MODEL_MARKERS` so a daemon-routed run
/// and a direct CLI run reach the same tier for the same model.
const FRONTIER_MODEL_MARKERS: &[&str] = &[
    "claude",
    "gpt-5",
    "o1",
    "o3",
    "o4",
    "deepseek-v4",
    "deepseek-r1",
    "gemini-2.5-pro",
    "gemini-3",
    "gemini-4",
];

/// A short marker like `o1` only counts when the byte before it is a word
/// boundary, so `lunac-pro1` is not mistaken for `o1`.
fn contains_ascii_marker(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let boundary = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        if boundary {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

/// M3：宿主派生 `agent.exe` 子代理时注入的嵌套深度变量（父会话 = 未设 / 0）。
pub const SUBAGENT_DEPTH_ENV: &str = "LUNAC_SUBAGENT_DEPTH";

/// M3 深度护栏：本进程已是子代理（`LUNAC_SUBAGENT_DEPTH >= 1`）时，
/// 工具面里移除 `Agent`，从根上禁止「子代理再派子代理」。
pub fn subagent_depth_reached() -> bool {
    std::env::var(SUBAGENT_DEPTH_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .map(|depth| depth >= 1)
        .unwrap_or(false)
}

/// Slice U1-B：**统一 12 颗核心原语**——所有档位共用的顶层 `tools` 面。
///
/// 一次收口掉「三档各留一套工具名单」的历史：顶层永远只有这 12 件，
/// 因此 `tools` 数组在整个会话里逐字节不变（固定前缀 ⇒ Prompt Cache 命中率）。
/// 其余 40+ 件内置工具（`Cmd` / `DesktopUi` / `ComputerUse` / `Screenshot` /
/// `OcrImage` / `Cron*` / `Task*` / `Terminal*` / `Worktree*` / `Pet*` /
/// `ResourceHub*` / `MemorySearch` / `SessionSearch` / `Skill` / 代码符号工具 …）
/// 与全部外部 MCP 工具都**在册但不在顶层**，一律经
/// `ToolGateway(op="search" | "help" | "call", …)` 按需抵达。
///
/// 为什么 `Cmd` 下沉：Windows 上 `PowerShell` 是主 shell 原语，`Cmd` 只在需要
/// cmd.exe 特有语法（`dir` / `copy` / `.bat`）时才按需经网关调用 —— 少一件重复
/// shell 原语，固定前缀就少一份永久成本。
pub const UNIFIED_CORE_TOOL_NAMES: [&str; 12] = [
    "Read",
    "Write",
    "Edit",
    "ApplyPatch",
    "Glob",
    "Grep",
    "PowerShell",
    "WebSearch",
    "WebFetch",
    "TodoWrite",
    "AskUserQuestion",
    "ToolGateway",
];

/// `CleanCore` 的顶层工具面 = 统一 12 颗原语（保留旧名，调用方不炸）。
pub const CLEAN_CORE_TOOL_NAMES: [&str; 12] = UNIFIED_CORE_TOOL_NAMES;

/// `GuidedCore` 的顶层工具面 = 统一 12 颗原语（保留旧名，调用方不炸）。
pub const GUIDED_CORE_TOOL_NAMES: [&str; 12] = UNIFIED_CORE_TOOL_NAMES;

/// Backwards-compatible alias for the pre-Wave-2 `CodingCore` name.
pub const CORE_TOOL_NAMES: [&str; 12] = UNIFIED_CORE_TOOL_NAMES;

/// Deterministic host-side tool surface. Slice U1-B 起三档**共用同一张 12 颗原语的
/// 顶层表**（[`UNIFIED_CORE_TOOL_NAMES`]），档位之间只剩系统提示词形态的差别；
/// 枚举值本身保留，这样既有配置 / CLI 旗标 / `LUNAC_TOOL_PROFILE` 字符串永不报错。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolProfile {
    CleanCore,
    GuidedCore,
    #[default]
    DesktopFull,
}

impl ToolProfile {
    /// Legacy name kept so older tests / call sites compile. It is the same value
    /// as [`ToolProfile::GuidedCore`].
    #[allow(non_upper_case_globals)]
    pub const CodingCore: Self = Self::GuidedCore;

    /// Stable host-facing name (also the value written to `LUNAC_TOOL_PROFILE`).
    pub fn as_str(self) -> &'static str {
        match self {
            ToolProfile::CleanCore => "clean_core",
            ToolProfile::GuidedCore => "guided_core",
            ToolProfile::DesktopFull => "desktop_full",
        }
    }

    /// Read `LUNAC_TOOL_PROFILE`. Unknown values fall back to `DesktopFull` (fail-open:
    /// a typo in the host config must never silently hide tools).
    pub fn from_env() -> Self {
        Self::resolve(
            std::env::var(TOOL_PROFILE_ENV).ok().as_deref(),
            std::env::var(MODEL_ENV).ok().as_deref(),
        )
    }

    /// Host-side resolution used by `agent.exe` at startup (Dogfood-5).
    ///
    /// Three cases, in order:
    ///   ① `LUNAC_TOOL_PROFILE` explicitly set by the daemon → honoured verbatim
    ///      (a typo still falls back to `DesktopFull`);
    ///   ② variable absent **and** no model known → `DesktopFull` (an unknown
    ///      environment must not silently hide tools);
    ///   ③ variable absent but `LUNAC_AGENT_MODEL` known (a direct
    ///      `agent.exe --agent --print` invocation) → infer the tier from the
    ///      model, exactly like the daemon's router does. Without this, every
    ///      direct CLI run fell back to `DesktopFull` and shipped all 56 schemas
    ///      — the opposite of what `--print` wants.
    pub fn resolve(profile_raw: Option<&str>, model_raw: Option<&str>) -> Self {
        if let Some(raw) = profile_raw.map(str::trim).filter(|v| !v.is_empty()) {
            return Self::parse(Some(raw));
        }
        match model_raw.map(str::trim).filter(|v| !v.is_empty()) {
            Some(model) => Self::infer_from_model(model),
            None => Self::DesktopFull,
        }
    }

    /// Deterministic model → tier mapping (no model can pick its own surface).
    ///
    /// Frontier **families** get `CleanCore`; everything else (small / local /
    /// unknown) gets `GuidedCore`. `DesktopFull` is **never** returned here: it is
    /// reserved for an explicit request or a detected desktop-GUI intent, both of
    /// which are decided before this point.
    ///
    /// Matching is by family, not by speed suffix: `deepseek-v4.1-flash` and
    /// `gemini-3-flash` are still `deepseek-v4*` / `gemini-3*` and therefore
    /// CleanCore, while a bare `deepseek-flash` / `gpt-4o-mini` (no frontier
    /// family) is GuidedCore.
    pub fn infer_from_model(model_id: &str) -> Self {
        let model = model_id.trim().to_ascii_lowercase();
        if model.is_empty() {
            return Self::DesktopFull;
        }
        if FRONTIER_MODEL_MARKERS
            .iter()
            .any(|marker| contains_ascii_marker(&model, marker))
        {
            Self::CleanCore
        } else {
            Self::GuidedCore
        }
    }

    /// Pure parser. Slice U1-B 起**所有已知与未知档位字符串都落到统一 12 原语面**
    /// （[`UNIFIED_CORE_TOOL_NAMES`]），因此这里只需把合法的档位名收进对应枚举值即可 ——
    /// 老配置里的 `clean` / `guided` / `heavy` / `desktop` / `unified` 全部照常工作，绝不报错。
    ///   · `clean_core` / `clean` → `CleanCore`;
    ///   · `guided_core` / `guided` / `coding_core` / `coding-core` / `coding` / `core` / `heavy`
    ///     → `GuidedCore` (the legacy `CodingCore` spelling keeps working);
    ///   · `desktop_full` / `desktop-full` / `full` / `desktop` / `default` / `unified` /
    ///     `unified_core`, unset and unknown values → `DesktopFull`.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("clean_core") | Some("clean") => ToolProfile::CleanCore,
            Some("guided_core")
            | Some("guided")
            | Some("coding_core")
            | Some("coding-core")
            | Some("coding")
            | Some("core")
            | Some("heavy") => ToolProfile::GuidedCore,
            Some("desktop_full") | Some("desktop-full") | Some("full") | Some("desktop")
            | Some("default") | Some("unified") | Some("unified_core") => {
                ToolProfile::DesktopFull
            }
            _ => ToolProfile::DesktopFull,
        }
    }

    /// 顶层是否暴露 `ToolGateway`。Slice U1-B 起**三档都是 true** —— 统一 12 原语面里
    /// 网关是必留的一件（其余工具全靠它按需抵达）。
    pub fn includes_tool_gateway(self) -> bool {
        true
    }

    /// Whether a tool is exposed at the top level. 所有档位共用同一张 12 颗原语表。
    pub fn allows(self, name: &str) -> bool {
        let _ = self;
        UNIFIED_CORE_TOOL_NAMES.contains(&name)
    }

    /// Filter a schema list in place down to the unified 12-primitive surface.
    /// 三档同一张表 ⇒ 逐字节可复现的固定前缀。
    pub fn retain(self, defs: &mut Vec<Value>) {
        let _ = self;
        defs.retain(|def| {
            def.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| self.allows(name))
        });
    }
}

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

/// Explicit session -> turn -> step state machine with deterministic counters.
#[derive(Debug)]
pub struct SessionTracker {
    pub session_id: String,
    pub turn_index: u64,
    pub step_index: u64,
    pub phase: LifecyclePhase,
    pub metrics: SessionMetrics,
    read_keys: HashMap<String, u32>,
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

/// Append-only log. Disk is touched **only** when a sink path is configured; otherwise
/// events stay in memory (zero disk overhead).
#[derive(Debug, Clone)]
pub struct SessionLog {
    path: Option<PathBuf>,
    events: Vec<SessionEvent>,
}

impl SessionLog {
    /// Read `LUNAC_SESSION_TRACE`. Unset / empty => in-memory only.
    pub fn from_env() -> Self {
        match std::env::var(SESSION_TRACE_ENV) {
            Ok(path) if !path.trim().is_empty() => Self::at(path),
            _ => Self::disabled(),
        }
    }

    /// In-memory only (no file sink).
    pub fn disabled() -> Self {
        Self {
            path: None,
            events: Vec::new(),
        }
    }

    /// In-memory plus append-only JSONL sink at `path`.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            events: Vec::new(),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn enabled(&self) -> bool {
        self.path.is_some()
    }

    /// Append one immutable event. When a sink is configured, a complete line is written
    /// with a single `write_all` on an `append(true)` handle (one line per event).
    pub fn append(&mut self, event: SessionEvent) {
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // CMD-129D: rotate before writing so a 4-day run can never grow the trace
            // without bound. Checked with a cheap metadata call, not by reading the file.
            rotate_if_needed(path);
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                let mut line =
                    serde_json::to_string(&event.to_json()).unwrap_or_else(|_| "{}".into());
                line.push('\n');
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
        self.events.push(event);
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn events(&self) -> &[SessionEvent] {
        &self.events
    }
}

/// Rotate `path` to `path.1` (shifting `.1` → `.2`, …) once it reaches
/// [`TRACE_ROTATE_BYTES`], keeping at most [`TRACE_ROTATE_KEEP`] generations.
///
/// Why rotate on the write path rather than a timer: the agent runs unattended for days,
/// so the only reliable trigger is "the file I am about to append to is already big".
/// The check is one `metadata()` call per event — a stat, not a read. Any IO error is
/// swallowed: telemetry must never break the fast loop.
fn rotate_if_needed(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() < TRACE_ROTATE_BYTES {
        return;
    }
    // Drop the oldest generation, then shift every other one up by one.
    let oldest = rotated_path(path, TRACE_ROTATE_KEEP);
    let _ = std::fs::remove_file(&oldest);
    for generation in (1..TRACE_ROTATE_KEEP).rev() {
        let from = rotated_path(path, generation);
        let to = rotated_path(path, generation + 1);
        let _ = std::fs::rename(&from, &to);
    }
    let _ = std::fs::rename(path, rotated_path(path, 1));
}

/// `harness-trace.jsonl` + `1` => `harness-trace.jsonl.1`.
fn rotated_path(path: &Path, generation: usize) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{generation}"));
    PathBuf::from(name)
}

/// Read a JSONL trace file back into values (test / benchmark helper).
pub fn read_jsonl(path: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Prefix-cache-safe context assembly
// ─────────────────────────────────────────────────────────────────────────────

/// Result of comparing the observed prefix against the frozen baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixCheck {
    /// No baseline existed yet; this observation became the baseline.
    Frozen,
    /// Observed text matches the frozen prefix.
    Stable,
    /// Observed text drifted from the frozen prefix.
    Drifted { expected: u64, actual: u64 },
}

/// Immutable session prefix (system prompt + persona + static tool schemas).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenPrefix {
    text: String,
    fingerprint: u64,
}

impl FrozenPrefix {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let fingerprint = fnv1a_64(text.as_bytes());
        Self { text, fingerprint }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }
}

/// Non-accumulative per-turn dynamic context. Cleared at every turn boundary; never
/// mutates [`FrozenPrefix`] and never gets appended to the permanent message history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnOverlay {
    sections: Vec<(String, String)>,
}

impl TurnOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, kind: impl Into<String>, content: impl Into<String>) {
        self.sections.push((kind.into(), content.into()));
    }

    pub fn clear(&mut self) {
        self.sections.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.sections
            .iter()
            .all(|(_, content)| content.trim().is_empty())
    }

    pub fn len(&self) -> usize {
        self.sections.len()
    }

    /// Deterministic rendering (insertion order, blank sections skipped).
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (kind, content) in &self.sections {
            if content.trim().is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(kind);
            out.push_str("]\n");
            out.push_str(content);
        }
        out
    }
}

/// Frozen prefix + turn overlay. `verify_prefix` never rewrites the baseline.
#[derive(Debug, Clone)]
pub struct ContextAssembler {
    frozen: Option<FrozenPrefix>,
    overlay: TurnOverlay,
}

impl ContextAssembler {
    /// Start with an explicit baseline.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            frozen: Some(FrozenPrefix::new(prefix)),
            overlay: TurnOverlay::new(),
        }
    }

    /// Start without a baseline; the first `verify_prefix` call freezes it.
    pub fn unfrozen() -> Self {
        Self {
            frozen: None,
            overlay: TurnOverlay::new(),
        }
    }

    /// Freeze (or re-freeze explicitly at process start) the baseline.
    pub fn freeze(&mut self, prefix: impl Into<String>) -> u64 {
        let frozen = FrozenPrefix::new(prefix);
        let fingerprint = frozen.fingerprint();
        self.frozen = Some(frozen);
        fingerprint
    }

    pub fn frozen(&self) -> Option<&FrozenPrefix> {
        self.frozen.as_ref()
    }

    pub fn fingerprint(&self) -> Option<u64> {
        self.frozen.as_ref().map(FrozenPrefix::fingerprint)
    }

    /// Clear the overlay at the turn boundary (non-accumulative rule).
    pub fn begin_turn(&mut self) {
        self.overlay.clear();
    }

    pub fn overlay_mut(&mut self) -> &mut TurnOverlay {
        &mut self.overlay
    }

    pub fn overlay(&self) -> &TurnOverlay {
        &self.overlay
    }

    pub fn render_overlay(&self) -> String {
        self.overlay.render()
    }

    /// Compare `observed` with the frozen baseline.
    ///
    /// Lazy freeze: if no baseline exists yet, `observed` becomes it (returns `Frozen`).
    /// The baseline is never silently updated after that; drift is reported up.
    pub fn prefix_check(&mut self, observed: &str) -> PrefixCheck {
        match &self.frozen {
            None => {
                self.frozen = Some(FrozenPrefix::new(observed));
                PrefixCheck::Frozen
            }
            Some(frozen) if frozen.text == observed => PrefixCheck::Stable,
            Some(frozen) => PrefixCheck::Drifted {
                expected: frozen.fingerprint,
                actual: fnv1a_64(observed.as_bytes()),
            },
        }
    }

    /// `true` when the prefix is stable (or was just frozen).
    pub fn verify_prefix(&mut self, observed: &str) -> bool {
        !matches!(
            self.prefix_check(observed),
            PrefixCheck::Drifted { .. }
        )
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. Fast-loop / slow-loop isolation
// ─────────────────────────────────────────────────────────────────────────────

/// Read-only signal handed from the fast loop to the slow loop.
#[derive(Debug, Clone, PartialEq)]
pub enum CognitiveEvent {
    ToolObserved {
        tool: String,
        target_key: String,
        ok: bool,
    },
    TurnCompleted {
        turn: u64,
        stop_reason: String,
        steps: u64,
    },
    SessionCompleted {
        session_id: String,
        metrics: SessionMetrics,
    },
}

/// Bounded ring queue. `drain_on_boundary` is the **only** way out, and it refuses to
/// drain unless the lifecycle phase is `Idle` or `Ended` (anti-loop invariant).
#[derive(Debug, Clone)]
pub struct SlowLoopQueue {
    capacity: usize,
    items: VecDeque<CognitiveEvent>,
    dropped: u64,
}

impl SlowLoopQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Non-blocking push. When full, the oldest item is dropped.
    pub fn push(&mut self, event: CognitiveEvent) {
        if self.items.len() >= self.capacity {
            self.items.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.items.push_back(event);
    }

    /// Drain **only** at `Idle` / `Ended`. Mid-step calls return an empty vec and leave
    /// queued items untouched.
    pub fn drain_on_boundary(&mut self, phase: LifecyclePhase) -> Vec<CognitiveEvent> {
        if !phase.is_slow_loop_boundary() {
            return Vec::new();
        }
        self.items.drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Structured 5-stage tool pipeline
// ─────────────────────────────────────────────────────────────────────────────

/// Explicit stage ordering. The runner visits these in order and records each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStage {
    PreExecute,
    Guard,
    Execute,
    PostExecute,
    FormatResult,
}

impl ToolStage {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolStage::PreExecute => "pre_execute",
            ToolStage::Guard => "guard",
            ToolStage::Execute => "execute",
            ToolStage::PostExecute => "post_execute",
            ToolStage::FormatResult => "format_result",
        }
    }
}

/// Deterministic guard outcome. Safety policy lives strictly in `Guard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardVerdict {
    Allow,
    Deny(String),
    RequireApproval(String),
}

/// Normalized tool invocation handed to the pipeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecutionRequest {
    pub id: String,
    pub tool: String,
    pub target_key: String,
    pub input: Value,
}

impl ToolExecutionRequest {
    pub fn new(tool: impl Into<String>, target_key: impl Into<String>, input: Value) -> Self {
        let tool = tool.into();
        let target_key = target_key.into();
        let id = format!("call-{:016x}", fnv1a_64(target_key.as_bytes()));
        Self {
            id,
            tool,
            target_key,
            input,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

/// Pipeline outcome. `stages` is the exact visited prefix (useful for tests / audits).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecutionResult {
    pub tool: String,
    pub target_key: String,
    pub ok: bool,
    pub denied: bool,
    pub requires_approval: bool,
    pub output: String,
    pub stages: Vec<ToolStage>,
}

fn emit_stage(
    log: &mut SessionLog,
    session_id: &str,
    turn: u64,
    step: u64,
    request: &ToolExecutionRequest,
    stage: ToolStage,
    ok: Option<bool>,
    elapsed_ms: u64,
) {
    log.append(SessionEvent::ToolStage {
        session_id: session_id.to_string(),
        turn,
        step,
        tool: request.tool.clone(),
        stage: stage.as_str().to_string(),
        target_key: request.target_key.clone(),
        ok,
        elapsed_ms,
    });
}

/// Execute the five stages in order.
///
/// `PostExecute` **returns `()`**: it cannot inject a synchronous reflection loop or
/// alter the result. The runner then pushes exactly one read-only [`CognitiveEvent`]
/// into the slow-loop queue, which only drains on `Idle` / `Ended`.
///
/// `Guard(Deny)` / `Guard(RequireApproval)` short-circuit before `Execute`.
pub fn run_pipeline<P, G, E, O, F>(
    log: &mut SessionLog,
    slow_loop: &mut SlowLoopQueue,
    session_id: &str,
    turn: u64,
    step: u64,
    request: &ToolExecutionRequest,
    mut pre_execute: P,
    mut guard: G,
    mut execute: E,
    mut post_execute: O,
    mut format_result: F,
) -> ToolExecutionResult
where
    P: FnMut(&ToolExecutionRequest),
    G: FnMut(&ToolExecutionRequest) -> GuardVerdict,
    E: FnMut(&ToolExecutionRequest) -> (bool, String),
    O: FnMut(&ToolExecutionRequest, bool),
    F: FnMut(&ToolExecutionRequest, bool, String) -> String,
{
    let started = Instant::now();
    let mut stages = Vec::with_capacity(5);

    // Stage 1: PreExecute
    stages.push(ToolStage::PreExecute);
    pre_execute(request);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::PreExecute,
        None,
        started.elapsed().as_millis() as u64,
    );

    // Stage 2: Guard
    stages.push(ToolStage::Guard);
    let verdict = guard(request);
    let allowed = matches!(verdict, GuardVerdict::Allow);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::Guard,
        Some(allowed),
        started.elapsed().as_millis() as u64,
    );
    match verdict {
        GuardVerdict::Allow => {}
        GuardVerdict::Deny(reason) => {
            return ToolExecutionResult {
                tool: request.tool.clone(),
                target_key: request.target_key.clone(),
                ok: false,
                denied: true,
                requires_approval: false,
                output: reason,
                stages,
            };
        }
        GuardVerdict::RequireApproval(reason) => {
            return ToolExecutionResult {
                tool: request.tool.clone(),
                target_key: request.target_key.clone(),
                ok: false,
                denied: false,
                requires_approval: true,
                output: format!("approval required: {reason}"),
                stages,
            };
        }
    }

    // Stage 3: Execute
    stages.push(ToolStage::Execute);
    let (ok, raw_output) = execute(request);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::Execute,
        Some(ok),
        started.elapsed().as_millis() as u64,
    );

    // Stage 4: PostExecute — read-only observation only.
    stages.push(ToolStage::PostExecute);
    post_execute(request, ok);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::PostExecute,
        Some(ok),
        started.elapsed().as_millis() as u64,
    );
    slow_loop.push(CognitiveEvent::ToolObserved {
        tool: request.tool.clone(),
        target_key: request.target_key.clone(),
        ok,
    });

    // Stage 5: FormatResult
    stages.push(ToolStage::FormatResult);
    let output = format_result(request, ok, raw_output);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::FormatResult,
        Some(ok),
        started.elapsed().as_millis() as u64,
    );

    ToolExecutionResult {
        tool: request.tool.clone(),
        target_key: request.target_key.clone(),
        ok,
        denied: false,
        requires_approval: false,
        output,
        stages,
    }
}

/// Convenience runner bound to a trace context.
#[derive(Debug)]
pub struct ToolPipeline<'a> {
    pub log: &'a mut SessionLog,
    pub slow_loop: &'a mut SlowLoopQueue,
    pub session_id: &'a str,
    pub turn: u64,
    pub step: u64,
}

impl<'a> ToolPipeline<'a> {
    pub fn new(
        log: &'a mut SessionLog,
        slow_loop: &'a mut SlowLoopQueue,
        session_id: &'a str,
        turn: u64,
        step: u64,
    ) -> Self {
        Self {
            log,
            slow_loop,
            session_id,
            turn,
            step,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run<P, G, E, O, F>(
        &mut self,
        request: &ToolExecutionRequest,
        pre_execute: P,
        guard: G,
        execute: E,
        post_execute: O,
        format_result: F,
    ) -> ToolExecutionResult
    where
        P: FnMut(&ToolExecutionRequest),
        G: FnMut(&ToolExecutionRequest) -> GuardVerdict,
        E: FnMut(&ToolExecutionRequest) -> (bool, String),
        O: FnMut(&ToolExecutionRequest, bool),
        F: FnMut(&ToolExecutionRequest, bool, String) -> String,
    {
        run_pipeline(
            self.log,
            self.slow_loop,
            self.session_id,
            self.turn,
            self.step,
            request,
            pre_execute,
            guard,
            execute,
            post_execute,
            format_result,
        )
    }
}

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

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// CMD-129D: the Gen-7 block must appear in `SessionMetrics::to_json()` with the
    /// exact key names the 4-day dashboards read, and the older keys must survive.
    #[test]
    fn session_metrics_json_carries_the_gen7_trajectory_block() {
        let mut tracker = SessionTracker::new("sess-gen7");
        tracker.begin_turn();
        tracker.record_tool_call("Read", "Read:src/a.rs", true, 1);
        tracker.record_tool_call("Read", "Read:src/a.rs", true, 1);
        tracker.record_tool_call("Cmd", "Cmd:cargo test", false, 1);
        tracker.record_todo_plan(4, 1);
        tracker.metrics.todo_scrubs = 2;
        tracker.metrics.todo_scrub_chars_saved = 5_000;
        tracker.metrics.ext_dep_probe_hints = 1;
        tracker.metrics.ext_dep_probe_strongs = 1;
        tracker.metrics.ext_dep_probe_handbacks = 1;
        // `top_read_files` 是派生字段，由 `SessionHarness::metrics()` 物化；这里直接用
        // tracker 的快照，所以要自己填一次。
        tracker.metrics.top_read_files = tracker.top_read_files(TOP_READ_FILES);

        let json = tracker.metrics.to_json();
        assert_eq!(json["steps_total"], 0, "steps_total 就是 steps 的别名");
        assert_eq!(json["todo_total"], 4);
        assert_eq!(json["todo_completed"], 1);
        assert_eq!(json["todo_scrub_count"], 2, "todo_scrub_count = todo_scrubs");
        assert_eq!(json["read_total"], 2, "只有 Read 类工具计入 read_total");
        assert_eq!(json["repeat_read_hits"], 1);
        assert_eq!(json["ext_dep_probe_hints"], 1);
        assert_eq!(json["ext_dep_probe_strongs"], 1);
        assert_eq!(json["ext_dep_probe_handbacks"], 1);
        assert_eq!(json["tool_error_rate"], 1.0 / 3.0);
        let top = json["top_read_files"].as_array().expect("top_read_files 是数组");
        assert_eq!(top[0]["path"], "src/a.rs");
        assert_eq!(top[0]["count"], 2);
        // 旧键必须还在，否则既有的对比脚本会解析失败。
        assert_eq!(json["todo_scrubs"], 2);
        assert_eq!(json["repeat_reads"], 1);
        assert!(json.get("cache_hit_ratio").is_some());
    }

    /// CMD-129D privacy: an absolute path outside the workspace must be folded to its
    /// last two components — the trace must never carry a user name.
    #[test]
    fn read_paths_are_scrubbed_to_workspace_relative_form() {
        assert_eq!(read_path_from_key("Read", "Read:src/a.rs"), "src/a.rs");
        assert_eq!(
            read_path_from_key("Read", "Read:src\\nested\\b.rs"),
            "src/nested/b.rs"
        );
        assert_eq!(
            read_path_from_key("Read", r"Read:C:\Users\alice\secret\c.rs"),
            "secret/c.rs",
            "绝对路径只能留最后两段，不能带出用户名"
        );
        assert_eq!(
            read_path_from_key("Grep", "Grep:#0123456789abcdef"),
            "",
            "没有位置字段的哈希键不参与统计"
        );
    }

    /// CMD-129D: `top_read_files` keeps at most 3 rows and breaks ties by path so the
    /// output is byte-identical across runs.
    #[test]
    fn top_read_files_is_deterministic_and_capped() {
        let mut tracker = SessionTracker::new("sess-top");
        tracker.begin_turn();
        for path in ["src/z.rs", "src/y.rs", "src/x.rs", "src/w.rs"] {
            for _ in 0..3 {
                tracker.record_tool_call("Read", &format!("Read:{path}"), true, 1);
            }
        }
        for _ in 0..5 {
            tracker.record_tool_call("Read", "Read:src/hot.rs", true, 1);
        }
        let top = tracker.top_read_files(TOP_READ_FILES);
        assert_eq!(top.len(), 3);
        assert_eq!(top[0], ("src/hot.rs".to_string(), 5));
        assert_eq!(top[1], ("src/w.rs".to_string(), 3), "同分按路径升序");
        assert_eq!(top[2], ("src/x.rs".to_string(), 3));
    }

    /// CMD-129D: the trace file rotates at the cap and keeps only 3 generations.
    #[test]
    fn trace_rotates_at_the_cap_and_keeps_three_generations() {
        let path = temp_trace_path("rotate");
        // 先把主文件写到刚好够格（不真写 10MB，直接造一个超阈值的文件）。
        std::fs::write(&path, vec![b'x'; (TRACE_ROTATE_BYTES + 1) as usize]).unwrap();
        let mut log = SessionLog::at(&path);
        log.append(SessionEvent::SessionStarted {
            session_id: "s1".to_string(),
        });
        assert!(
            rotated_path(&path, 1).exists(),
            "超过 10MB 必须先轮转再追加"
        );
        let rotated = std::fs::metadata(rotated_path(&path, 1)).unwrap();
        assert_eq!(rotated.len(), TRACE_ROTATE_BYTES + 1);
        let written = read_jsonl(&path);
        assert_eq!(written.len(), 1, "轮转后新文件只应有这一条事件");
        assert_eq!(written[0]["type"], "session_started");
        // 连续轮转只保留 3 代，第 4 代被丢弃。
        for generation in 2..=(TRACE_ROTATE_KEEP + 2) {
            std::fs::write(&path, vec![b'y'; (TRACE_ROTATE_BYTES + 1) as usize]).unwrap();
            log.append(SessionEvent::SessionStarted {
                session_id: format!("s{generation}"),
            });
        }
        assert!(rotated_path(&path, TRACE_ROTATE_KEEP).exists());
        assert!(
            !rotated_path(&path, TRACE_ROTATE_KEEP + 1).exists(),
            "超过保留代数的最旧文件必须被删掉"
        );
        let _ = std::fs::remove_file(&path);
        for generation in 1..=TRACE_ROTATE_KEEP {
            let _ = std::fs::remove_file(rotated_path(&path, generation));
        }
    }

    /// CMD-129D: an unknown nudge label must not inflate an existing counter.
    #[test]
    fn ext_dep_probe_counters_ignore_unknown_labels() {
        let mut harness = SessionHarness::with_heuristics("sess-ext", HeuristicsConfig::parse(Some("0")));
        harness.record_ext_dep_probe("hint");
        harness.record_ext_dep_probe("strong");
        harness.record_ext_dep_probe("handback");
        harness.record_ext_dep_probe("something_new");
        let metrics = harness.metrics();
        assert_eq!(metrics.ext_dep_probe_hints, 1);
        assert_eq!(metrics.ext_dep_probe_strongs, 1);
        assert_eq!(metrics.ext_dep_probe_handbacks, 1);
    }

    fn temp_trace_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "lunac-harness-{tag}-{}-{nanos}.jsonl",
            std::process::id()
        ))
    }

    fn temp_checkpoint_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "lunac-checkpoint-{tag}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn lifecycle_transitions_and_counters() {
        let mut tracker = SessionTracker::new("sess-test");
        assert_eq!(tracker.phase, LifecyclePhase::Idle);
        assert_eq!(tracker.turn_index, 0);

        assert_eq!(tracker.begin_turn(), 1);
        assert_eq!(tracker.phase, LifecyclePhase::TurnRunning);
        assert_eq!(tracker.step_index, 0);

        assert_eq!(tracker.begin_step(), 1);
        assert_eq!(tracker.phase, LifecyclePhase::StepStreaming);
        assert_eq!(tracker.begin_step(), 2);

        tracker.record_tool_call("Read", "Read:a.rs", true, 5);
        assert_eq!(tracker.phase, LifecyclePhase::ToolExecuting);

        tracker.end_turn("success");
        assert_eq!(tracker.phase, LifecyclePhase::Idle);
        assert_eq!(tracker.step_index, 0);

        assert_eq!(tracker.begin_turn(), 2);
        assert_eq!(tracker.turn_index, 2);
        assert_eq!(tracker.begin_step(), 1);
        assert_eq!(tracker.metrics.turns, 2);
        assert_eq!(tracker.metrics.steps, 3);

        tracker.end_session();
        assert_eq!(tracker.phase, LifecyclePhase::Ended);
    }

    #[test]
    fn metrics_cache_hit_ratio_and_repeat_reads() {
        let mut tracker = SessionTracker::new("sess-metrics");
        tracker.record_usage(100, 900, 0, 50);
        assert!((tracker.metrics.cache_hit_ratio() - 0.9).abs() < f64::EPSILON);

        tracker.record_usage(0, 0, 100, 0);
        let ratio = tracker.metrics.cache_hit_ratio();
        assert!((ratio - 900.0 / 1100.0).abs() < 1e-9, "ratio={ratio}");
        assert_eq!(tracker.metrics.total_cache_create_tokens, 100);

        tracker.record_tool_call("Read", "Read:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 0);
        tracker.record_tool_call("Read", "Read:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 1);
        tracker.record_tool_call("Read", "Read:b.rs", false, 1);
        assert_eq!(tracker.metrics.repeat_reads, 1);
        tracker.record_tool_call("Read", "Read:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 2);
        // Non-read tools never count as repeat reads.
        tracker.record_tool_call("Edit", "Edit:a.rs", true, 1);
        tracker.record_tool_call("Edit", "Edit:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 2);

        assert_eq!(tracker.metrics.tool_calls, 6);
        assert_eq!(tracker.metrics.tool_failures, 1);
        assert_eq!(tracker.metrics.repeat_reads, 2);

        let json = tracker.metrics.to_json();
        assert_eq!(json["turns"], 0);
        assert_eq!(json["repeat_reads"], 2);
        assert!(json["cache_hit_ratio"].as_f64().is_some());
    }

    #[test]
    fn jsonl_append_and_replay_roundtrip() {
        let path = temp_trace_path("replay");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = SessionLog::at(&path);
            assert!(log.enabled());
            log.append(SessionEvent::SessionStarted {
                session_id: "sess-jsonl".into(),
            });
            log.append(SessionEvent::TurnStarted {
                session_id: "sess-jsonl".into(),
                turn: 1,
            });
            log.append(SessionEvent::TurnFinished {
                session_id: "sess-jsonl".into(),
                turn: 1,
                stop_reason: "success".into(),
                steps: 2,
            });
            assert_eq!(log.len(), 3);
            assert_eq!(log.events().len(), 3);
        }

        let lines = read_jsonl(&path);
        assert_eq!(lines.len(), 3, "one JSON line per event");
        assert_eq!(lines[0]["type"], "session_started");
        assert_eq!(lines[1]["type"], "turn_started");
        assert_eq!(lines[2]["type"], "turn_finished");
        assert_eq!(lines[2]["stop_reason"], "success");
        assert!(lines[0]["ts_ms"].as_u64().is_some());
        let _ = std::fs::remove_file(&path);

        // In-memory only: no sink, no path, still records.
        let mut memory_only = SessionLog::disabled();
        assert!(!memory_only.enabled());
        memory_only.append(SessionEvent::SessionStarted {
            session_id: "mem".into(),
        });
        assert_eq!(memory_only.len(), 1);
        assert!(memory_only.path().is_none());
    }

    #[test]
    fn token_budget_probe_event_flattens_into_one_line() {
        let event = SessionEvent::TokenBudgetProbe {
            session_id: "sess-probe".into(),
            turn: 2,
            probe: json!({
                "local_estimated_input_tokens": 10_000,
                "provider_reported_input_tokens": 9_500,
                "cache_hit_ratio": 0.5,
                "compaction_triggered": false,
            }),
        };
        assert_eq!(event.kind(), "token_budget_probe");
        let value = event.to_json();
        assert_eq!(value["type"], "token_budget_probe");
        assert_eq!(value["session_id"], "sess-probe");
        assert_eq!(value["turn"], 2);
        // Probe fields must be flattened (not nested under "probe").
        assert_eq!(value["local_estimated_input_tokens"], 10_000);
        assert_eq!(value["provider_reported_input_tokens"], 9_500);
        assert_eq!(value["cache_hit_ratio"], 0.5);
        assert!(value["probe"].is_null());
        assert!(value["ts_ms"].as_u64().is_some());
    }

    #[test]
    fn pipeline_runs_five_stages_in_order() {
        use std::cell::RefCell;

        let mut log = SessionLog::disabled();
        let mut slow = SlowLoopQueue::new(8);
        let request = ToolExecutionRequest::new(
            "Read",
            "Read:a.rs",
            json!({ "file_path": "a.rs" }),
        );
        let visited = RefCell::new(Vec::<&'static str>::new());

        let result = run_pipeline(
            &mut log,
            &mut slow,
            "sess-pipe",
            1,
            1,
            &request,
            |_req| visited.borrow_mut().push("pre"),
            |_req| {
                visited.borrow_mut().push("guard");
                GuardVerdict::Allow
            },
            |_req| {
                visited.borrow_mut().push("execute");
                (true, "done".to_string())
            },
            |_req, ok| {
                visited.borrow_mut().push("post");
                assert!(ok);
            },
            |_req, ok, raw| {
                visited.borrow_mut().push("format");
                assert!(ok);
                format!("OK:{raw}")
            },
        );

        assert_eq!(
            *visited.borrow(),
            vec!["pre", "guard", "execute", "post", "format"]
        );
        assert!(result.ok);
        assert!(!result.denied);
        assert!(!result.requires_approval);
        assert_eq!(result.output, "OK:done");
        assert_eq!(
            result.stages,
            vec![
                ToolStage::PreExecute,
                ToolStage::Guard,
                ToolStage::Execute,
                ToolStage::PostExecute,
                ToolStage::FormatResult,
            ]
        );
        // Five `ToolStage` events recorded.
        assert_eq!(log.len(), 5);
        assert!(log
            .events()
            .iter()
            .all(|event| matches!(event, SessionEvent::ToolStage { .. })));
        // PostExecute emitted exactly one read-only slow-loop event.
        assert_eq!(slow.len(), 1);
        assert!(slow.is_empty() == false);
        let drained = slow.drain_on_boundary(LifecyclePhase::Idle);
        assert_eq!(drained.len(), 1);
        assert!(matches!(
            drained[0],
            CognitiveEvent::ToolObserved { ok: true, .. }
        ));
    }

    #[test]
    fn pipeline_guard_deny_short_circuits_execute() {
        let mut log = SessionLog::disabled();
        let mut slow = SlowLoopQueue::new(4);
        let request =
            ToolExecutionRequest::new("Bash", "Bash:rm -rf /", json!({ "command": "rm -rf /" }));
        let mut executed = false;

        let result = run_pipeline(
            &mut log,
            &mut slow,
            "sess-deny",
            1,
            1,
            &request,
            |_req| {},
            |_req| GuardVerdict::Deny("blocked by safety".into()),
            |_req| {
                executed = true;
                (true, "should not run".to_string())
            },
            |_req, _ok| {},
            |_req, _ok, raw| raw,
        );

        assert!(!executed, "Guard(Deny) must never reach Execute");
        assert!(!result.ok);
        assert!(result.denied);
        assert_eq!(result.output, "blocked by safety");
        assert_eq!(result.stages, vec![ToolStage::PreExecute, ToolStage::Guard]);
        // No slow-loop event for a denied call (only Execute results are observed).
        assert!(slow.is_empty());

        // RequireApproval also short-circuits before Execute.
        let mut executed_approval = false;
        let approval = run_pipeline(
            &mut log,
            &mut slow,
            "sess-approval",
            1,
            1,
            &request,
            |_req| {},
            |_req| GuardVerdict::RequireApproval("needs a human".into()),
            |_req| {
                executed_approval = true;
                (true, "nope".to_string())
            },
            |_req, _ok| {},
            |_req, _ok, raw| raw,
        );
        assert!(!executed_approval);
        assert!(approval.requires_approval);
        assert!(!approval.ok);
    }

    #[test]
    fn frozen_prefix_stability_and_drift_detection() {
        let mut assembler = ContextAssembler::new("system+persona+tools");
        let baseline = assembler.fingerprint().expect("explicit baseline");
        assert_ne!(baseline, 0);
        assert!(assembler.verify_prefix("system+persona+tools"));
        assert!(assembler.verify_prefix("system+persona+tools"));
        assert!(!assembler.verify_prefix("system+persona+tools+mutated"));
        // The baseline is never silently repaired.
        assert_eq!(assembler.fingerprint(), Some(baseline));
        assert!(assembler.verify_prefix("system+persona+tools"));

        // Lazy freeze: first observation becomes the baseline.
        let mut lazy = ContextAssembler::unfrozen();
        assert_eq!(
            lazy.prefix_check("first-prefix"),
            PrefixCheck::Frozen
        );
        assert!(lazy.verify_prefix("first-prefix"));
        assert_eq!(
            lazy.prefix_check("second-prefix"),
            PrefixCheck::Drifted {
                expected: fnv1a_64(b"first-prefix"),
                actual: fnv1a_64(b"second-prefix"),
            }
        );

        // Harness-level drift is counted and traced.
        let mut harness = SessionHarness::new("sess-drift");
        assert!(harness.verify_prefix("stable-prefix"));
        assert!(harness.verify_prefix("stable-prefix"));
        assert_eq!(harness.tracker.metrics.prefix_drifts, 0);
        assert!(!harness.verify_prefix("changed-prefix"));
        assert_eq!(harness.tracker.metrics.prefix_drifts, 1);
        assert!(harness
            .log
            .events()
            .iter()
            .any(|event| matches!(event, SessionEvent::PrefixDriftDetected { .. })));
    }

    #[test]
    fn turn_overlay_is_non_accumulative() {
        let mut assembler = ContextAssembler::new("frozen-prefix");
        let frozen_before = assembler.frozen().cloned().expect("frozen");

        assembler.begin_turn();
        assembler
            .overlay_mut()
            .push("memory", "remembered fact from turn 1");
        assembler
            .overlay_mut()
            .push("workspace", "delta from turn 1");
        let first = assembler.render_overlay();
        assert!(first.contains("remembered fact from turn 1"));
        assert!(first.contains("delta from turn 1"));
        assert_eq!(assembler.overlay().len(), 2);

        // Next turn boundary clears the overlay completely.
        assembler.begin_turn();
        assert_eq!(assembler.overlay().len(), 0);
        assert!(assembler.overlay().is_empty());
        assert_eq!(assembler.render_overlay(), "");
        assert!(!assembler.render_overlay().contains("turn 1"));

        // Frozen prefix is untouched by overlay rendering.
        assert_eq!(assembler.frozen().cloned(), Some(frozen_before));
    }

    #[test]
    fn slow_loop_drains_only_on_idle_or_ended() {
        let mut queue = SlowLoopQueue::new(8);
        queue.push(CognitiveEvent::TurnCompleted {
            turn: 1,
            stop_reason: "success".into(),
            steps: 1,
        });
        queue.push(CognitiveEvent::ToolObserved {
            tool: "Read".into(),
            target_key: "Read:a.rs".into(),
            ok: true,
        });
        assert_eq!(queue.len(), 2);
        assert!(queue.is_empty() == false);

        // Mid-step / mid-turn: nothing leaves the queue.
        for phase in [
            LifecyclePhase::TurnRunning,
            LifecyclePhase::StepStreaming,
            LifecyclePhase::ToolExecuting,
            LifecyclePhase::Compacting,
        ] {
            let drained = queue.drain_on_boundary(phase);
            assert!(drained.is_empty(), "drained mid-step at {phase:?}");
            assert_eq!(queue.len(), 2);
        }

        assert_eq!(queue.drain_on_boundary(LifecyclePhase::Idle).len(), 2);
        assert!(queue.is_empty());

        // `Ended` is also a boundary.
        queue.push(CognitiveEvent::SessionCompleted {
            session_id: "sess".into(),
            metrics: SessionMetrics::default(),
        });
        assert_eq!(queue.drain_on_boundary(LifecyclePhase::Ended).len(), 1);

        // Bounded ring: oldest item is dropped when full.
        let mut bounded = SlowLoopQueue::new(2);
        for turn in 1..=3 {
            bounded.push(CognitiveEvent::TurnCompleted {
                turn,
                stop_reason: "success".into(),
                steps: 0,
            });
        }
        assert_eq!(bounded.len(), 2);
        assert_eq!(bounded.dropped(), 1);
        let items = bounded.drain_on_boundary(LifecyclePhase::Idle);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0],
            CognitiveEvent::TurnCompleted {
                turn: 2,
                stop_reason: "success".into(),
                steps: 0,
            }
        );
    }

    #[test]
    fn harness_session_summary_and_target_keys() {        let mut harness = SessionHarness::new("sess-summary");
        harness.begin_turn();
        harness.begin_step();
        harness.record_usage(1000, 9000, 0, 500);
        harness.record_tool_call(
            "Read",
            &target_key("Read", &json!({ "file_path": "src/main.rs" })),
            true,
            12,
        );
        harness.record_tool_call(
            "Read",
            &target_key("Read", &json!({ "file_path": "src/main.rs" })),
            true,
            9,
        );
        harness.record_compaction("auto");
        harness.end_turn("success");
        harness.end_session();

        let metrics = harness.metrics();
        assert_eq!(metrics.turns, 1);
        assert_eq!(metrics.steps, 1);
        assert_eq!(metrics.tool_calls, 2);
        assert_eq!(metrics.repeat_reads, 1);
        assert_eq!(metrics.compactions, 1);
        assert_eq!(metrics.total_input_tokens, 1000);
        assert_eq!(metrics.total_cache_read_tokens, 9000);
        assert_eq!(metrics.total_output_tokens, 500);
        assert!((metrics.cache_hit_ratio() - 0.9).abs() < 1e-9);
        assert!(metrics.wall_ms < 60_000);
        assert_eq!(harness.tracker.phase, LifecyclePhase::Ended);

        let json = harness.metrics_json();
        assert_eq!(json["turns"], 1);
        assert_eq!(json["repeat_reads"], 1);
        assert_eq!(json["compactions"], 1);
        assert!(json["cache_hit_ratio"].as_f64().unwrap() > 0.89);
        assert!(harness
            .log
            .events()
            .iter()
            .any(|event| matches!(event, SessionEvent::SessionEnded { .. })));

        // `target_key` extraction + deterministic fallback.
        assert_eq!(
            target_key("Read", &json!({ "file_path": "a.rs" })),
            "Read:a.rs"
        );
        assert_eq!(
            target_key("Bash", &json!({ "command": "cargo test" })),
            "Bash:cargo test"
        );
        let fallback_a = target_key("Mystery", &json!({ "value": 1 }));
        let fallback_b = target_key("Mystery", &json!({ "value": 1 }));
        assert_eq!(fallback_a, fallback_b);
        assert!(fallback_a.starts_with("Mystery:#"));
    }

    /// Slice U1-B：**统一 12 颗原语**。三档共享同一张顶层表白名单，历史档位字符串
    /// （`clean` / `guided` / `heavy` / `desktop` / `unified`）照旧解析成功，绝不报错。
    #[test]
    fn tool_profiles_route_clean_guided_and_desktop() {
        // ── parsing（旧字符串全部兼容）───────────────────────────────────
        assert_eq!(ToolProfile::parse(None), ToolProfile::DesktopFull);
        assert_eq!(ToolProfile::parse(Some("")), ToolProfile::DesktopFull);
        assert_eq!(ToolProfile::parse(Some("full")), ToolProfile::DesktopFull);
        assert_eq!(
            ToolProfile::parse(Some("desktop_full")),
            ToolProfile::DesktopFull
        );
        assert_eq!(ToolProfile::parse(Some("desktop")), ToolProfile::DesktopFull);
        assert_eq!(ToolProfile::parse(Some("turbo")), ToolProfile::DesktopFull);
        for unified in ["unified", " UNIFIED_CORE "] {
            assert_eq!(
                ToolProfile::parse(Some(unified)),
                ToolProfile::DesktopFull,
                "{unified} 必须照旧解析（统一 12 原语面）"
            );
        }
        assert_eq!(ToolProfile::parse(Some("clean")), ToolProfile::CleanCore);
        assert_eq!(
            ToolProfile::parse(Some(" CLEAN_CORE ")),
            ToolProfile::CleanCore
        );
        assert_eq!(
            ToolProfile::parse(Some("guided")),
            ToolProfile::GuidedCore
        );
        for legacy in [
            "coding",
            " CODING ",
            "coding_core",
            "CODING-CORE",
            "core",
            "heavy",
            " HEAVY ",
        ] {
            assert_eq!(
                ToolProfile::parse(Some(legacy)),
                ToolProfile::GuidedCore,
                "{legacy} 必须解析成 GuidedCore（CodingCore 兼容）"
            );
        }
        assert_eq!(ToolProfile::CodingCore, ToolProfile::GuidedCore);

        // ── 顶层表：三档同一张，21 字面上恰好 12 颗原语 ───────────────────
        assert_eq!(UNIFIED_CORE_TOOL_NAMES.len(), 12, "顶层只能留 12 颗核心原语");
        for profile in [
            ToolProfile::CleanCore,
            ToolProfile::GuidedCore,
            ToolProfile::DesktopFull,
        ] {
            assert!(
                profile.includes_tool_gateway(),
                "{profile:?} 必须把 ToolGateway 留在顶层"
            );
            for keep in UNIFIED_CORE_TOOL_NAMES {
                assert!(
                    profile.allows(keep),
                    "{keep} 必须保留在 {profile:?} 的顶层数组"
                );
            }
            // 延迟工具（其余 40+ 件）三档一律不在顶层。
            for drop in [
                "Cmd",
                "DesktopUi",
                "Screenshot",
                "ComputerUse",
                "WebBrowser",
                "OcrImage",
                "CronCreate",
                "TaskEnqueue",
                "TerminalStart",
                "PetControl",
                "Skill",
                "Agent",
                "SessionSearch",
                "MemorySearch",
                "CodeOutline",
                "FindSymbol",
                "ReadSymbol",
                "EnterPlanMode",
                "ExitPlanMode",
                "EnterWorktree",
                "SetWorkspace",
                "Preview",
                "NotebookEdit",
                "SandboxExec",
            ] {
                assert!(
                    !profile.allows(drop),
                    "{drop} 必须下沉到 ToolGateway（{profile:?}）"
                );
            }
        }
        for keep in ["Grep", "Glob", "ApplyPatch", "PowerShell"] {
            assert!(
                ToolProfile::CleanCore.allows(keep),
                "{keep} 必须进入 CleanCore 顶层数组"
            );
        }

        // ── retain ──────────────────────────────────────────────────────
        let mut defs = vec![
            json!({ "name": "Read" }),
            json!({ "name": "Preview" }),
            json!({ "name": "ApplyPatch" }),
            json!({ "name": "PetControl" }),
            json!({ "name": "ToolGateway" }),
            json!({ "name": "ComputerUse" }),
        ];
        ToolProfile::CleanCore.retain(&mut defs);
        let names: Vec<&str> = defs
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, vec!["Read", "ApplyPatch", "ToolGateway"]);

        // 真实的 `tools::defs()` 也必须按同一份白名单收口（防止两处名字漂移）。
        let real = crate::tools::defs(&[]);
        assert!(
            real.len() > 20,
            "内置注册表本身必须仍然含全部延迟工具，实得 {}",
            real.len()
        );
        let mut clean = real.clone();
        ToolProfile::CleanCore.retain(&mut clean);
        let clean_names = crate::tools::names(&clean);
        assert_eq!(
            clean_names,
            vec![
                "Read", "Write", "Edit", "PowerShell", "Glob", "Grep", "WebSearch",
                "WebFetch", "AskUserQuestion", "TodoWrite", "ApplyPatch"
            ],
            "顶层只留 11 件内置原语（ToolGateway 由宿主另加）"
        );
        for drop in ["Agent", "ComputerUse", "Cmd"] {
            assert!(
                clean_names.iter().all(|n| n != drop),
                "{drop} 必须剔掉（下沉到 ToolGateway）"
            );
        }
        for keep in ["Grep", "Glob"] {
            assert!(
                clean_names.iter().any(|n| n == keep),
                "{keep} 必须是顶层的原语"
            );
        }

        // GuidedCore / DesktopFull 共享同一张表（逐字节同形）。
        let mut guided = real.clone();
        ToolProfile::GuidedCore.retain(&mut guided);
        assert_eq!(
            crate::tools::names(&guided),
            clean_names,
            "三档必须共用同一张 12 原语表"
        );
        let mut desktop = real.clone();
        ToolProfile::DesktopFull.retain(&mut desktop);
        assert_eq!(
            crate::tools::names(&desktop),
            clean_names,
            "DesktopFull 也不得再回退到全量 50+ 件工具"
        );
        assert!(
            guided.len() < real.len(),
            "顶层数组必须真的比全量注册表小得多"
        );
        // schema 体积：12 原语面必须显著小于全量注册表（固定前缀 / Prompt Cache）。
        let full_chars = serde_json::to_string(&real).unwrap_or_default().chars().count();
        let core_chars = serde_json::to_string(&desktop).unwrap_or_default().chars().count();
        assert!(
            core_chars * 4 < full_chars,
            "12 原语 schema 必须远小于全量：{core_chars} vs {full_chars}"
        );
    }

    /// Dogfood-5: direct `agent.exe --agent --print` (no daemon, hence no
    /// `LUNAC_TOOL_PROFILE`) must not fall back to the full 56-tool surface just
    /// because the host never set the variable — the tier is inferred from
    /// `LUNAC_AGENT_MODEL` instead, deterministically.
    #[test]
    fn direct_cli_infers_tier_from_model_when_profile_is_unset() {
        // ① The exact contract: frontier model + unset profile ⇒ CleanCore.
        assert_eq!(
            ToolProfile::resolve(None, Some("deepseek-v4.1-flash")),
            ToolProfile::CleanCore,
            "直连 CLI（未设 LUNAC_TOOL_PROFILE）+ deepseek-v4.1-flash 必须解析成 CleanCore"
        );
        // The same resolution through the real environment readers, not just the
        // pure function — this is what `run()` actually calls.
        let clean = ToolProfile::resolve(None, Some("deepseek-v4"));
        assert_eq!(clean, ToolProfile::CleanCore);
        assert!(clean.includes_tool_gateway());
        assert!(clean.allows("Read"));
        // U1-B：统一 12 原语面 —— 桌面工具仍然不在顶层（只能经 ToolGateway）
        assert!(!clean.allows("ComputerUse"), "CleanCore 不得暴露桌面工具");
        assert!(!clean.allows("Cmd"), "Cmd 属于延迟工具");
        assert!(clean.allows("PowerShell"), "PowerShell 是唯一的顶层 shell 原语");
        assert!(ToolProfile::DesktopFull.includes_tool_gateway(), "三档都带网关");
        assert!(!ToolProfile::DesktopFull.allows("ComputerUse"), "DesktopFull 也只剩 12 原语");

        // Unset/blank values are the same as "not set by the daemon".
        for blank in [None, Some(""), Some("   ")] {
            assert_eq!(
                ToolProfile::resolve(blank, Some("claude-opus-4")),
                ToolProfile::CleanCore,
                "空 profile 值等同未设"
            );
        }

        // ② An explicit daemon value always wins, even against a frontier model.
        assert_eq!(
            ToolProfile::resolve(Some("full"), Some("deepseek-v4")),
            ToolProfile::DesktopFull
        );
        assert_eq!(
            ToolProfile::resolve(Some("guided_core"), Some("claude-opus-4")),
            ToolProfile::GuidedCore
        );
        assert_eq!(
            ToolProfile::resolve(Some("clean"), Some("qwen2.5-coder-7b")),
            ToolProfile::CleanCore
        );

        // ③ Nothing known at all ⇒ legacy DesktopFull (never silently hide tools).
        assert_eq!(ToolProfile::resolve(None, None), ToolProfile::DesktopFull);
        assert_eq!(
            ToolProfile::resolve(Some("  "), Some("  ")),
            ToolProfile::DesktopFull
        );

        // ④ Model mapping: frontier ⇒ CleanCore, small/local/flash ⇒ GuidedCore.
        // DesktopFull is never inferred from a model alone.
        for model in [
            "deepseek-v4.1-flash",
            "deepseek-v4.1",
            "anthropic/claude-opus-4",
            "gpt-5",
            "openai/o3-mini",
            "deepseek-r1",
            "gemini-2.5-pro",
            "gemini-3-flash",
            "gemini-4",
        ] {
            assert_eq!(
                ToolProfile::infer_from_model(model),
                ToolProfile::CleanCore,
                "{model} 必须推断成 CleanCore"
            );
        }
        for model in [
            "deepseek-flash",
            "gpt-4o-mini",
            "qwen2.5-coder-7b",
            "llama-3.2-3b",
            "lunac-pro1",
        ] {
            assert_eq!(
                ToolProfile::infer_from_model(model),
                ToolProfile::GuidedCore,
                "{model} 必须推断成 GuidedCore"
            );
        }
        assert_ne!(
            ToolProfile::infer_from_model("deepseek-v4.1-flash"),
            ToolProfile::DesktopFull,
            "直连 CLI 绝不能再默认吃满 56 件 DesktopFull 工具"
        );
    }

    /// CMD-084 P0-1：子代理完成时聚合 `subagent_runs` / `subagent_wall_ms`
    /// 并恰好发出一个 `subagent_finished` 事件。
    #[test]
    fn subagent_runs_are_aggregated_and_traced() {
        let mut harness = SessionHarness::new("sess-subagent");
        harness.record_subagent_run("explore", 1_200, true);
        harness.record_subagent_run("coding", 3_400, false);

        let metrics = harness.metrics();
        assert_eq!(metrics.subagent_runs, 2);
        assert_eq!(metrics.subagent_wall_ms, 4_600);
        assert_eq!(metrics.to_json()["subagent_runs"], 2);
        assert_eq!(metrics.to_json()["subagent_wall_ms"], 4_600);

        let finished: Vec<&SessionEvent> = harness
            .log
            .events()
            .iter()
            .filter(|event| matches!(event, SessionEvent::SubagentFinished { .. }))
            .collect();
        assert_eq!(finished.len(), 2, "每次完成恰好一条事件");
        assert_eq!(finished[0].kind(), "subagent_finished");
        let json = finished[0].to_json();
        assert_eq!(json["role"], "explore");
        assert_eq!(json["elapsed_ms"], 1_200);
        assert_eq!(json["ok"], true);
        assert_eq!(finished[1].to_json()["ok"], false);
    }

    // ── CMD-129B: todo_scrubbed telemetry ─────────────────────────────────

    /// 一次折叠恰好发一条 `todo_scrubbed`，字段齐全且聚合进 `SessionMetrics`。
    #[test]
    fn todo_scrub_is_aggregated_and_traced() {
        let mut harness = SessionHarness::new("sess-todo-scrub");
        harness.begin_turn();
        harness.record_todo_scrub("改标题", 2, 17_000, 640);
        harness.record_todo_scrub("加测试", 1, 5_000, 320);

        let metrics = harness.metrics();
        assert_eq!(metrics.todo_scrubs, 2);
        assert_eq!(metrics.todo_scrub_chars_saved, 21_040);
        assert_eq!(metrics.to_json()["todo_scrubs"], 2);
        assert_eq!(metrics.to_json()["todo_scrub_chars_saved"], 21_040);

        let scrubbed: Vec<&SessionEvent> = harness
            .log
            .events()
            .iter()
            .filter(|event| matches!(event, SessionEvent::TodoScrubbed { .. }))
            .collect();
        assert_eq!(scrubbed.len(), 2, "每次折叠恰好一条事件");
        assert_eq!(scrubbed[0].kind(), "todo_scrubbed");
        let json = scrubbed[0].to_json();
        assert_eq!(json["completed_todo"], "改标题");
        assert_eq!(json["folded_tool_results"], 2);
        assert_eq!(json["chars_before"], 17_000);
        assert_eq!(json["chars_after"], 640);
        assert!(json["ts_ms"].as_u64().is_some(), "事件必须带时间戳");
    }

    // ── 2026-12-05: 水位观测（只观测，不改阈值） ──────────────────────────

    /// 两道「过了线也不动」的闸门各自累计次数，水位取历史最高，且能出成 JSON。
    ///
    /// 用户看到的是「上下文长时间贴着水位不动」；这里只负责把这件事记下来 ——
    /// 若哪天有人调了 `COMPACT_MIN_GROWTH` 或缓存守卫，报告里的数字必须跟着变。
    #[test]
    fn water_hold_counts_and_peak_are_recorded() {
        let mut harness = SessionHarness::new("sess-water");
        harness.begin_turn();
        harness.record_water_hold("hysteresis", 0.74);
        harness.record_water_hold("hysteresis", 0.81);
        harness.record_water_hold("guard", 0.92);
        harness.record_water_hold("guard", 0.88); // 更低的水位不该覆盖峰值
        harness.record_water_hold("unknown", 0.99); // 未知 reason 一律忽略

        let metrics = harness.metrics();
        assert_eq!(metrics.water_hold_by_hysteresis, 2);
        assert_eq!(metrics.water_hold_by_guard, 2);
        assert_eq!(metrics.water_hold_peak_per_mille, 920);

        let json = metrics.to_json();
        assert_eq!(json["water_hold_by_hysteresis"], 2);
        assert_eq!(json["water_hold_by_guard"], 2);
        let peak = json["water_hold_peak_ratio"].as_f64().unwrap();
        assert!((peak - 0.92).abs() < 1e-9, "峰值以水位（非千分比）出报告");
    }

    /// 折叠开关同样受 `LUNAC_HARNESS_HEURISTICS=0` 一条命令关掉。
    #[test]
    fn todo_span_folding_detaches_with_heuristics() {
        assert!(HeuristicsConfig::parse(None).todo_span_folding);
        assert!(HeuristicsConfig::parse(Some("on")).todo_span_folding);
        assert!(!HeuristicsConfig::parse(Some("0")).todo_span_folding);
        assert!(!HeuristicsConfig::parse(Some("off")).todo_span_folding);
        assert!(
            !HeuristicsConfig::parse(Some("0")).enabled(),
            "关掉之后整个 heuristics 都不该认为自己是启用的"
        );
    }

    // ── CMD-129C: structure-card trigger ──────────────────────────────────

    /// 同一文件被读满 `FILE_CARD_REPEAT_READS` 次才值得建结构卡；关掉开关即静默。
    #[test]
    fn structure_card_trigger_needs_repeat_reads_and_respects_the_switch() {
        let mut harness = SessionHarness::new("sess-fmap");
        harness.begin_turn();
        let key = "Read:src/big.rs";
        for _ in 0..FILE_CARD_REPEAT_READS - 1 {
            harness.record_tool_call("Read", key, true, 1);
        }
        assert!(!harness.needs_structure_card(key), "还没读满门槛");
        harness.record_tool_call("Read", key, true, 1);
        assert!(harness.needs_structure_card(key), "读满门槛就该建卡");
        assert!(
            !harness.needs_structure_card("Read:src/other.rs"),
            "别的文件不算"
        );

        // 新回合重置 per-turn 计数 ⇒ 不误判。
        harness.end_turn("success");
        harness.begin_turn();
        assert!(!harness.needs_structure_card(key));

        // 开关关掉 ⇒ 永不动慢循环。
        let mut detached = SessionHarness::with_heuristics(
            "sess-fmap-off",
            HeuristicsConfig::parse(Some("0")),
        );
        detached.begin_turn();
        for _ in 0..(FILE_CARD_REPEAT_READS + 2) {
            detached.record_tool_call("Read", key, true, 1);
        }
        assert!(!detached.needs_structure_card(key));
    }

    /// 结构卡开关同样跟着 `LUNAC_HARNESS_HEURISTICS=0` 一起关。
    #[test]
    fn structure_card_switch_is_part_of_the_heuristics_bundle() {
        assert!(HeuristicsConfig::parse(None).structure_cards);
        assert!(HeuristicsConfig::parse(Some("on")).structure_cards);
        assert!(!HeuristicsConfig::parse(Some("0")).structure_cards);
    }

    // ── CMD-086: detachable heuristics ──────────────────────────────────────

    #[test]
    fn heuristics_config_parses_detach_switch() {
        assert_eq!(HeuristicsConfig::parse(None), HeuristicsConfig::default());
        assert!(HeuristicsConfig::parse(Some("1")).strip_interactive_pagers);
        assert_eq!(HeuristicsConfig::parse(Some("on")).repeat_read_nudge_threshold, 3);
        for detach in ["0", "off", "FALSE", " no ", "disabled"] {
            let cfg = HeuristicsConfig::parse(Some(detach));
            assert!(!cfg.strip_interactive_pagers, "{detach:?} 必须关掉 pager 清理");
            assert_eq!(cfg.repeat_read_nudge_threshold, 0);
            assert!(!cfg.enabled());
        }
    }

    #[test]
    fn sanitize_shell_command_strips_trailing_pagers_only() {
        for (raw, want) in [
            ("Get-Content build.log | more", "Get-Content build.log"),
            ("Get-Content build.log | more +0", "Get-Content build.log"),
            ("Get-Content build.log | less", "Get-Content build.log"),
            ("Get-Content build.log | less -R", "Get-Content build.log"),
            ("cargo test | LESS -r", "cargo test"),
            ("cargo test  |  more +0  ", "cargo test"),
        ] {
            let (cleaned, modified) = sanitize_shell_command(raw);
            assert!(modified, "{raw:?} 应被清理");
            assert_eq!(cleaned, want, "{raw:?}");
        }

        for normal in [
            "Get-ChildItem | findstr target",
            "Get-ChildItem | Select-String less",
            "cargo test | head -20",
            "echo \"a | less\"",
            "echo 'a | more'",
            "butterfly",
        ] {
            let (cleaned, modified) = sanitize_shell_command(normal);
            assert!(!modified, "{normal:?} 不该被改写");
            assert_eq!(cleaned, normal);
        }
    }

    #[test]
    fn repeat_read_nudge_fires_at_threshold_and_respects_detach() {
        let mut harness = SessionHarness::with_heuristics(
            "sess-nudge",
            HeuristicsConfig {
                strip_interactive_pagers: true,
                repeat_read_nudge_threshold: 3,
                dedup_unchanged_reads: true,
                todo_span_folding: true,
                structure_cards: true,
            },
        );
        harness.begin_turn();
        harness.begin_step();
        let key = "Read:src/main.rs";
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), None, "第 1 次不提示");
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), None, "第 2 次不提示");
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), Some(REPEAT_READ_NUDGE));

        // A new turn resets per-turn read counts (hint says 「本轮」).
        harness.end_turn("success");
        harness.begin_turn();
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), None);

        // Detached heuristics never nudge, even after many reads.
        let mut detached = SessionHarness::with_heuristics(
            "sess-nudge-off",
            HeuristicsConfig {
                strip_interactive_pagers: false,
                repeat_read_nudge_threshold: 0,
                dedup_unchanged_reads: false,
                todo_span_folding: false,
                structure_cards: false,
            },
        );
        detached.begin_turn();
        for _ in 0..5 {
            detached.record_tool_call("Read", key, true, 1);
        }
        assert_eq!(detached.repeat_read_nudge(key), None);
    }

    /// Phase-8 Wave P8-0：防碎步提醒的开关跟随 heuristics 总开关
    /// （`LUNAC_HARNESS_HEURISTICS=0` 时必须一并静默，否则「不留提示」的承诺失真）。
    #[test]
    fn fragmented_edit_nudge_switch_follows_heuristics_master_switch() {
        assert!(HeuristicsConfig::default().fragmented_edit_nudge());
        assert!(!HeuristicsConfig::parse(Some("0")).fragmented_edit_nudge());
        assert!(!HeuristicsConfig::parse(Some("off")).fragmented_edit_nudge());
        assert!(HeuristicsConfig::parse(Some("1")).fragmented_edit_nudge());
    }

    // ── CMD-086: turn checkpoints ───────────────────────────────────────────

    #[test]
    fn turn_checkpoint_round_trips_atomically() {
        let path = temp_checkpoint_path("roundtrip");
        let checkpoint = TurnCheckpoint::new("sess-cp", 7, 4, "running", "D:/cc/lunac-master");
        write_checkpoint(&path, &checkpoint).expect("write checkpoint");

        let read = read_checkpoint(&path).expect("read checkpoint");
        assert_eq!(read, checkpoint);
        assert_eq!(read.turn, 7);
        assert_eq!(read.last_completed_step, 4);
        assert_eq!(read.status, "running");
        assert_eq!(read.workspace, "D:/cc/lunac-master");

        // Overwrite in place must work on Windows (temp + rename path).
        let updated = TurnCheckpoint::new("sess-cp", 8, 5, "completed", "D:/cc/lunac-master");
        write_checkpoint(&path, &updated).expect("overwrite checkpoint");
        assert_eq!(read_checkpoint(&path).expect("read updated"), updated);

        // No temp file left behind.
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        assert!(!temp.exists(), "临时文件必须已被 rename 掉");

        let _ = fs::remove_file(&path);
    }

    // ── CMD-100: unchanged-Read deduplication ────────────────────────────────

    fn dedup_harness(dedup: bool) -> SessionHarness {
        SessionHarness::with_heuristics(
            "sess-dedup",
            HeuristicsConfig {
                strip_interactive_pagers: true,
                repeat_read_nudge_threshold: 3,
                dedup_unchanged_reads: dedup,
                todo_span_folding: true,
                structure_cards: true,
            },
        )
    }

    #[test]
    fn unchanged_read_hits_stub_and_changes_bypass_it() {
        let mut harness = dedup_harness(true);
        let input = json!({ "file_path": "src/a.rs", "offset": 1, "limit": 200 });
        let key = read_cache_key(&input).expect("key");
        let other_range = read_cache_key(&json!({ "file_path": "src/a.rs", "offset": 400 }))
            .expect("second key");
        assert_ne!(key, other_range, "offset 必须进 key");

        // First read: no fingerprint yet.
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 100, 10), None);
        harness.record_read_fingerprint(key.clone(), 100, 10);

        // Second identical read with an unchanged file: compact stub.
        let stub = harness
            .check_unchanged_read(&key, "src/a.rs", 100, 10)
            .expect("unchanged read must be deduplicated");
        assert!(stub.contains("[未变更已读]"), "{stub}");
        assert!(stub.contains("src/a.rs"), "{stub}");
        assert!(stub.contains("10 字节"), "{stub}");
        assert!(stub.chars().count() < 160, "stub 必须是一行短文本：{stub}");

        // mtime change bypasses the stub.
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 101, 10), None);
        // size change bypasses the stub.
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 100, 11), None);
    }

    #[test]
    fn mutating_tools_invalidate_cached_reads() {
        let input = json!({ "file_path": "src/a.rs" });
        let keys: Vec<(String, &str)> = vec![
            (read_cache_key(&input).unwrap(), "src/a.rs"),
            (
                read_cache_key(&json!({ "file_path": "src/keep.rs" })).unwrap(),
                "src/keep.rs",
            ),
        ];
        let seed = |h: &mut SessionHarness| {
            for (key, _) in &keys {
                h.record_read_fingerprint(key.clone(), 1, 1);
            }
        };

        for tool in ["Write", "Edit", "NotebookEdit"] {
            let mut harness = dedup_harness(true);
            seed(&mut harness);
            // Absolute vs. relative spelling must still evict the same file.
            harness.invalidate_read_cache_for(tool, &json!({ "file_path": "D:/ws/src/a.rs" }));
            assert_eq!(
                harness.check_unchanged_read(&keys[0].0, keys[0].1, 1, 1),
                None,
                "{tool} 必须让同文件缓存失效"
            );
            assert!(
                harness.check_unchanged_read(&keys[1].0, keys[1].1, 1, 1).is_some(),
                "{tool} 不该误伤别的文件"
            );
        }

        // Path cannot be parsed from the input: clear everything.
        let mut harness = dedup_harness(true);
        seed(&mut harness);
        harness.invalidate_read_cache_for("Write", &json!({}));
        assert_eq!(harness.check_unchanged_read(&keys[0].0, keys[0].1, 1, 1), None);
        assert_eq!(harness.check_unchanged_read(&keys[1].0, keys[1].1, 1, 1), None);

        for tool in ["Cmd", "PowerShell", "SandboxExec", "ApplyPatch"] {
            let mut harness = dedup_harness(true);
            seed(&mut harness);
            harness.invalidate_read_cache_for(tool, &json!({ "command": "cargo test" }));
            assert_eq!(
                harness.check_unchanged_read(&keys[0].0, keys[0].1, 1, 1),
                None,
                "{tool} 之后所有文件都必须重新读"
            );
            assert_eq!(harness.check_unchanged_read(&keys[1].0, keys[1].1, 1, 1), None);
        }
    }

    #[test]
    fn detached_heuristics_disable_read_dedup() {
        let detached = HeuristicsConfig::parse(Some("0"));
        assert!(!detached.dedup_unchanged_reads);
        assert!(!detached.enabled());

        let mut harness = dedup_harness(false);
        let input = json!({ "file_path": "src/a.rs" });
        let key = read_cache_key(&input).unwrap();
        // Even a recorded fingerprint must not produce a stub when detached.
        harness.record_read_fingerprint(key.clone(), 1, 1);
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 1, 1), None);
    }
}
