//! `chat.db` store helpers.
//!
//! The SQLite chat history implementation lives in `chat_history`; this module
//! exposes the idle-memory hook under the store name used by the performance
//! profile (`PRAGMA cache_size = -2000;` + `PRAGMA shrink_memory;`).

pub use crate::chat_history::shrink_memory;

/// Page-cache cap declared on every `chat.db` connection (2 MB).
pub const CHAT_DB_CACHE_SIZE_KB: i64 = 2000;
