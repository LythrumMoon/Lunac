//! Write-through hot config cache.
//!
//! Polled JSON config files (tuning, music queues, pet/agent config, music
//! state) used to be read from disk on every renderer poll. This keeps one
//! process-wide in-memory copy keyed by absolute path: readers hit memory, and
//! every writer in the crate updates both disk and cache (or invalidates the
//! entry after an atomic temp-file rename).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

type CacheMap = HashMap<PathBuf, String>;

fn cache() -> &'static RwLock<CacheMap> {
    static CACHE: OnceLock<RwLock<CacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn key_of(path: &Path) -> PathBuf {
    // Make relative paths absolute without resolving symlinks/8.3 names, so a
    // key written before the file exists matches the key used to read it later.
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Read a config file through the cache. On a miss the file is read once from
/// disk and the text is stored for subsequent polls.
pub fn read_cached_string(path: &Path) -> Option<String> {
    let key = key_of(path);
    if let Ok(guard) = cache().read() {
        if let Some(text) = guard.get(&key) {
            return Some(text.clone());
        }
    }
    let text = std::fs::read_to_string(path).ok()?;
    if let Ok(mut guard) = cache().write() {
        guard.insert(key, text.clone());
    }
    Some(text)
}

/// Write `content` to disk and update the cached copy under the same lock, so
/// concurrent readers never observe a stale cached value after a write.
pub fn write_cached_string(path: &Path, content: &str) -> io::Result<()> {
    let key = key_of(path);
    let mut guard = cache()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::fs::write(path, content)?;
    guard.insert(key, content.to_string());
    Ok(())
}

/// Record content already written by an external temp-file + rename path.
pub fn store_cached_string(path: &Path, content: &str) {
    let key = key_of(path);
    let mut guard = cache()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.insert(key, content.to_string());
}

/// Drop a cached entry (used after deletes/renames or failed writes).
pub fn invalidate_cached_path(path: &Path) {
    let key = key_of(path);
    let mut guard = cache()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.remove(&key);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "lunac-hot-config-{name}-{}-{nonce}.json",
            std::process::id()
        ))
    }

    #[test]
    fn hot_config_cache_reads_disk_once_and_serves_cached_copy() {
        let path = temp_path("read");
        std::fs::write(&path, r#"{"v":1}"#).unwrap();
        assert_eq!(read_cached_string(&path).as_deref(), Some(r#"{"v":1}"#));

        // External edits are invisible while the cache entry is valid.
        std::fs::write(&path, r#"{"v":2}"#).unwrap();
        assert_eq!(read_cached_string(&path).as_deref(), Some(r#"{"v":1}"#));
        invalidate_cached_path(&path);
        assert_eq!(read_cached_string(&path).as_deref(), Some(r#"{"v":2}"#));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hot_config_cache_write_through_updates_disk_and_cache() {
        let path = temp_path("write");
        std::fs::write(&path, r#"{"v":1}"#).unwrap();
        assert_eq!(read_cached_string(&path).as_deref(), Some(r#"{"v":1}"#));

        write_cached_string(&path, r#"{"v":3}"#).unwrap();
        assert_eq!(read_cached_string(&path).as_deref(), Some(r#"{"v":3}"#));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"v":3}"#);

        invalidate_cached_path(&path);
        assert_eq!(read_cached_string(&path).as_deref(), Some(r#"{"v":3}"#));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hot_config_cache_missing_file_returns_none() {
        let path = temp_path("missing");
        invalidate_cached_path(&path);
        assert!(read_cached_string(&path).is_none());
    }
}
