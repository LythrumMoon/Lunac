//! Strategy 1 queued upstream extensions (`config/plugins/pending-install.json`).
//!
//! The installer deliberately performs **zero network work**: checked upstream
//! extensions are only written to this file. The daemon reads it on first launch
//! and downloads whatever has a URL in the background, while the Electron shell
//! surfaces the rest. Every write is atomic (temp file + rename) and merges by
//! id, so re-running the installer never resets an already-installed item.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// File name inside `config/plugins/`.
pub const PENDING_INSTALL_FILE: &str = "pending-install.json";
/// Current schema version written by the installer.
pub const PENDING_INSTALL_VERSION: u32 = 1;
/// Default lifecycle state of a newly queued item.
pub const STATUS_PENDING: &str = "pending";

fn default_version() -> u32 {
    PENDING_INSTALL_VERSION
}

fn default_status() -> String {
    STATUS_PENDING.to_string()
}

/// One queued upstream extension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingExtension {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Where the item came from (`upstream`, `resource-hub`, ...).
    #[serde(default)]
    pub source: String,
    /// Optional download URL. Empty means "surface only, no download".
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub requested_at: u64,
}

impl PendingExtension {
    /// A pending item with the required metadata filled in.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            source: "upstream".to_string(),
            status: STATUS_PENDING.to_string(),
            requested_at: now_secs(),
            ..Self::default()
        }
    }

    pub fn is_pending(&self) -> bool {
        self.status == STATUS_PENDING
    }
}

/// On-disk document (`version` / `updatedAt` / `items`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInstallFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub items: Vec<PendingExtension>,
}

impl Default for PendingInstallFile {
    fn default() -> Self {
        Self {
            version: PENDING_INSTALL_VERSION,
            updated_at: now_secs(),
            items: Vec::new(),
        }
    }
}

/// `<root>/config/plugins/pending-install.json`.
pub fn path(root: &Path) -> PathBuf {
    crate::paths::plugins_config_dir(root).join(PENDING_INSTALL_FILE)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Read the document; a missing or corrupt file is treated as empty.
pub fn load_file(root: &Path) -> PendingInstallFile {
    let Ok(text) = std::fs::read_to_string(path(root)) else {
        return PendingInstallFile::default();
    };
    let mut file = serde_json::from_str::<PendingInstallFile>(&text).unwrap_or_default();
    if file.version == 0 {
        file.version = PENDING_INSTALL_VERSION;
    }
    // Drop nameless entries: every consumer keys on id.
    file.items.retain(|item| !item.id.trim().is_empty());
    file
}

/// All queued items (any status).
pub fn load(root: &Path) -> Vec<PendingExtension> {
    load_file(root).items
}

/// Items still waiting for a download / user decision.
pub fn pending(root: &Path) -> Vec<PendingExtension> {
    load(root).into_iter().filter(PendingExtension::is_pending).collect()
}

/// Atomic write (temp + rename), creating `config/plugins` on demand.
pub fn save(root: &Path, file: &PendingInstallFile) -> Result<(), String> {
    let target = path(root);
    let parent = target.parent().ok_or("pending-install.json has no parent")?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("create {}: {e}", parent.display()))?;
    let text = serde_json::to_string_pretty(file)
        .map_err(|e| format!("serialize pending-install.json: {e}"))?;
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("replace {}: {e}", target.display()))?;
    Ok(())
}

/// Merge items by id and persist. Existing status / error / URL wins over an
/// incoming empty value, so an installer re-run cannot reset an install.
/// Returns how many new ids were added.
pub fn queue(root: &Path, incoming: &[PendingExtension]) -> Result<usize, String> {
    let mut file = load_file(root);
    let mut added = 0usize;
    for item in incoming {
        let id = item.id.trim();
        if id.is_empty() {
            continue;
        }
        if let Some(existing) = file.items.iter_mut().find(|entry| entry.id == id) {
            if !item.name.trim().is_empty() {
                existing.name = item.name.clone();
            }
            if !item.source.trim().is_empty() {
                existing.source = item.source.clone();
            }
            if !item.url.trim().is_empty() {
                existing.url = item.url.clone();
            }
            if !item.sha256.trim().is_empty() {
                existing.sha256 = item.sha256.clone();
            }
            continue;
        }
        let mut next = item.clone();
        next.id = id.to_string();
        if next.status.trim().is_empty() {
            next.status = STATUS_PENDING.to_string();
        }
        if next.requested_at == 0 {
            next.requested_at = now_secs();
        }
        file.items.push(next);
        added += 1;
    }
    file.version = PENDING_INSTALL_VERSION;
    file.updated_at = now_secs();
    save(root, &file)?;
    Ok(added)
}

/// Update one item's lifecycle state (`installed`, `failed`, `dismissed`, ...).
pub fn mark(root: &Path, id: &str, status: &str, error: &str) -> Result<bool, String> {
    let mut file = load_file(root);
    let Some(item) = file.items.iter_mut().find(|entry| entry.id == id) else {
        return Ok(false);
    };
    item.status = status.to_string();
    item.error = error.to_string();
    file.updated_at = now_secs();
    save(root, &file)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "lunac-pending-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn queue_merges_by_id_and_never_resets_status() {
        let temp = TempDir::new("merge");
        let first = vec![PendingExtension::new("web-search", "联网搜索")];
        assert_eq!(queue(&temp.0, &first).unwrap(), 1);
        assert!(mark(&temp.0, "web-search", "installed", "").unwrap());

        // Re-running the installer queues the same id again: no duplicate, no reset.
        assert_eq!(queue(&temp.0, &first).unwrap(), 0);
        let items = load(&temp.0);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].status, "installed");
        assert!(pending(&temp.0).is_empty());
    }

    #[test]
    fn corrupt_file_is_treated_as_empty() {
        let temp = TempDir::new("corrupt");
        std::fs::create_dir_all(path(&temp.0).parent().unwrap()).unwrap();
        std::fs::write(path(&temp.0), "{not json").unwrap();
        assert!(load(&temp.0).is_empty());
        assert_eq!(queue(&temp.0, &[PendingExtension::new("a", "A")]).unwrap(), 1);
        assert_eq!(load(&temp.0).len(), 1);
    }
}
