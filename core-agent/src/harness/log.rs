use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::*;

/// Optional environment variable pointing at the JSONL trace file.
pub const SESSION_TRACE_ENV: &str = "LUNAC_SESSION_TRACE";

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
pub(super) fn rotated_path(path: &Path, generation: usize) -> PathBuf {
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
