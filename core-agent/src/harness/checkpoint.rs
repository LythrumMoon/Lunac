use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde_json::{json, Value};

use super::keys::now_ms;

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
