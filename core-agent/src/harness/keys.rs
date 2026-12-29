use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub(super) fn now_ms() -> u64 {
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

pub(super) fn is_read_tool(tool: &str) -> bool {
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
pub(super) fn same_file_spelling(cached: &str, target: &str) -> bool {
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
