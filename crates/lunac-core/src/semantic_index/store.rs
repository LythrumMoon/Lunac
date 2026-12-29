//! SQLite 存储层：库路径、Schema 初始化、只读/写连接、块写入与版本探测。

use super::*;

// ── 库路径 / Schema ─────────────────────────────────────────────────

/// `<root>/cache/index/semantic-index.db`。
pub fn semantic_index_path(root: &Path) -> PathBuf {
    crate::paths::index_cache_dir(root).join(DB_FILE_NAME)
}

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS semantic_chunks (
    chunk_id    TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL,
    path        TEXT NOT NULL,
    symbol      TEXT NOT NULL DEFAULT '',
    start_line  INTEGER NOT NULL,
    end_line    INTEGER NOT NULL,
    mtime_secs  INTEGER NOT NULL,
    content     TEXT NOT NULL,
    model       TEXT NOT NULL,
    dim         INTEGER NOT NULL,
    scale       REAL NOT NULL,
    vec_blob    BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS semantic_chunks_kind ON semantic_chunks(source_kind);
CREATE INDEX IF NOT EXISTS semantic_chunks_path ON semantic_chunks(path);

-- 增量索引的 mtime 账本：文件内容没变时连读盘都省掉。
CREATE TABLE IF NOT EXISTS semantic_files (
    path        TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL,
    mtime_secs  INTEGER NOT NULL
);

-- 与 mind_graph 的 mind_nodes_fts 同款：CJK 必须 trigram，unicode61 会把整段
-- 中文当成一个 token，自然语言查询直接漏召回。外部内容表 + 触发器自动同步。
CREATE VIRTUAL TABLE IF NOT EXISTS semantic_chunks_fts USING fts5(
    path, symbol, body,
    content='semantic_chunks', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER IF NOT EXISTS semantic_chunks_fts_ai AFTER INSERT ON semantic_chunks BEGIN
    INSERT INTO semantic_chunks_fts(rowid, path, symbol, body)
    VALUES (new.rowid, new.path, new.symbol, new.content);
END;
CREATE TRIGGER IF NOT EXISTS semantic_chunks_fts_ad AFTER DELETE ON semantic_chunks BEGIN
    INSERT INTO semantic_chunks_fts(semantic_chunks_fts, rowid, path, symbol, body)
    VALUES ('delete', old.rowid, old.path, old.symbol, old.content);
END;
CREATE TRIGGER IF NOT EXISTS semantic_chunks_fts_au AFTER UPDATE ON semantic_chunks BEGIN
    INSERT INTO semantic_chunks_fts(semantic_chunks_fts, rowid, path, symbol, body)
    VALUES ('delete', old.rowid, old.path, old.symbol, old.content);
    INSERT INTO semantic_chunks_fts(rowid, path, symbol, body)
    VALUES (new.rowid, new.path, new.symbol, new.content);
END;
"#;

pub(super) fn open_store(root: &Path) -> Result<Connection, String> {
    let path = semantic_index_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("创建语义索引目录失败: {error}"))?;
    }
    let conn = Connection::open(&path).map_err(|error| format!("打开语义索引失败: {error}"))?;
    let _ = conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY;",
    );
    let _ = conn.busy_timeout(Duration::from_millis(3_000));
    init_schema(&conn)?;
    Ok(conn)
}

/// 只读打开语义索引：**绝不**执行 `PRAGMA journal_mode=WAL` / `CREATE TABLE`。
///
/// 写连接（[`open_store`]）的 DDL 与 WAL pragma 会改写 `-wal` 的 mtime / len，
/// 关闭时还会 checkpoint 并删除 `-wal`；如果读查询也走它，[`db_version`] 每次
/// 都会变化，向量缓存 100% 失效。这里用只读连接，保证热路径完全不动 `-wal`。
/// 库文件尚不存在时才回落到写连接（首次建库）。
pub(super) fn open_store_readonly(root: &Path) -> Result<Connection, String> {
    let path = semantic_index_path(root);
    if !path.is_file() {
        return open_store(root);
    }
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("只读打开语义索引失败: {error}"))?;
    let _ = conn.busy_timeout(Duration::from_millis(3_000));
    Ok(conn)
}

pub(super) fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA)
        .map_err(|error| format!("初始化语义索引失败: {error}"))
}

pub(super) fn count_chunks(conn: &Connection) -> Result<u64, String> {
    conn.query_row("SELECT COUNT(*) FROM semantic_chunks", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|count| count.max(0) as u64)
    .map_err(|error| format!("统计语义分块失败: {error}"))
}

pub(super) fn indexed_mtime(conn: &Connection, source_kind: &str, path: &str) -> Option<i64> {
    conn.query_row(
        "SELECT mtime_secs FROM semantic_files WHERE source_kind = ?1 AND path = ?2",
        params![source_kind, path],
        |row| row.get::<_, i64>(0),
    )
    .ok()
}

pub(super) fn chunk_id_for(source_kind: &str, chunk: &CodeChunk) -> String {
    let key = format!(
        "{source_kind}|{}|{}|{}|{}",
        chunk.path, chunk.symbol, chunk.start_line, chunk.end_line
    );
    format!("ck_{:016x}", fnv1a_64(key.as_bytes()))
}

pub(super) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub(super) fn insert_chunk(
    conn: &Connection,
    source_kind: &str,
    chunk: &CodeChunk,
    mtime: i64,
    embedder: &HybridEmbedder,
) -> Result<(), String> {
    let vector = embedder.embed_for_index(&chunk.content);
    let chunk_id = chunk_id_for(source_kind, chunk);
    conn.execute(
        "INSERT INTO semantic_chunks \
         (chunk_id, source_kind, path, symbol, start_line, end_line, mtime_secs, content, model, dim, scale, vec_blob) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            chunk_id,
            source_kind,
            chunk.path,
            chunk.symbol,
            chunk.start_line as i64,
            chunk.end_line as i64,
            mtime,
            chunk.content,
            vector.model,
            vector.dim as i64,
            f64::from(vector.scale),
            vector.to_bytes(),
        ],
    )
    .map_err(|error| format!("写入语义分块失败: {error}"))?;
    Ok(())
}

pub(super) fn wal_path(path: &Path) -> PathBuf {
    let mut raw = path.as_os_str().to_os_string();
    raw.push("-wal");
    PathBuf::from(raw)
}

pub(super) fn db_version(path: &Path) -> DbVersion {
    let main = file_version(path);
    let wal = file_version(&wal_path(path));
    (main.0, main.1, wal.0, wal.1)
}

pub(super) fn source_kind_byte(source: Option<&str>) -> Option<u8> {
    match source {
        Some(value) if value.eq_ignore_ascii_case("memory") => Some(1),
        Some(value) if value.eq_ignore_ascii_case(SOURCE_KIND_IMAGE) => Some(2),
        Some(value) if value.eq_ignore_ascii_case("code") => Some(0),
        Some(_) => None,
        None => None,
    }
}

/// 数据库里的 `source_kind` 文本 → 紧凑 u8 编码（0 = code，1 = memory，2 = image）。
pub(super) fn source_kind_code(source_kind: &str) -> u8 {
    if source_kind.eq_ignore_ascii_case("memory") {
        1
    } else if source_kind.eq_ignore_ascii_case(SOURCE_KIND_IMAGE) {
        2
    } else {
        0
    }
}
