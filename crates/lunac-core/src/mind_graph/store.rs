//! 连接与 schema（`mind_nodes` / `mind_edges` / `mind_embeddings` / `mind_proposals`）
//! 以及写路径：节点 / 边 upsert、原子摘除前缀。

use std::path::Path;

use rusqlite::{params, Connection};

use super::*;

// ── 连接 / schema ─────────────────────────────────────────────────────

pub(super) fn now_ms() -> i64 {
    crate::cron::now_ms() as i64
}

pub(super) fn open(root: &Path) -> Result<Connection, String> {
    let path = crate::library::db_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建认知库目录失败（{}）: {e}", parent.display()))?;
    }
    let conn = Connection::open(&path).map_err(|e| format!("打开认知库失败: {e}"))?;
    let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
    let _ = conn.busy_timeout(std::time::Duration::from_millis(3000));
    init_schema(&conn)?;
    Ok(conn)
}

pub(super) fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS mind_nodes (
            id           TEXT PRIMARY KEY,
            kind         TEXT NOT NULL,
            scope        TEXT NOT NULL,
            title        TEXT NOT NULL,
            body         TEXT NOT NULL,
            effect_class TEXT NOT NULL,
            tau_hours    REAL NOT NULL,
            surprise     REAL NOT NULL,
            confidence   REAL NOT NULL,
            hit_count    INTEGER NOT NULL,
            promoted     INTEGER NOT NULL,
            created_ms   INTEGER NOT NULL,
            last_hit_ms  INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_nodes_scope ON mind_nodes(scope);
        CREATE INDEX IF NOT EXISTS mind_nodes_kind  ON mind_nodes(kind);

        CREATE TABLE IF NOT EXISTS mind_edges (
            id             TEXT PRIMARY KEY,
            src_id         TEXT NOT NULL,
            dst_id         TEXT NOT NULL,
            kind           TEXT NOT NULL,
            scope_boundary TEXT NOT NULL,
            weight         REAL NOT NULL,
            tau_hours      REAL NOT NULL,
            verified_count INTEGER NOT NULL,
            promoted       INTEGER NOT NULL,
            updated_ms     INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_edges_src ON mind_edges(src_id);
        CREATE INDEX IF NOT EXISTS mind_edges_dst ON mind_edges(dst_id);
        CREATE INDEX IF NOT EXISTS mind_edges_kind ON mind_edges(kind);

        CREATE TABLE IF NOT EXISTS mind_proposals (
            id                TEXT PRIMARY KEY,
            kind              TEXT NOT NULL,
            scope             TEXT NOT NULL,
            title             TEXT NOT NULL,
            body              TEXT NOT NULL,
            source_episode_id TEXT NOT NULL,
            surprise          REAL NOT NULL,
            status            TEXT NOT NULL,
            created_ms        INTEGER NOT NULL,
            target_path       TEXT NOT NULL DEFAULT '',
            before_text       TEXT NOT NULL DEFAULT '',
            after_text        TEXT NOT NULL DEFAULT '',
            rationale         TEXT NOT NULL DEFAULT '',
            source_excerpt    TEXT NOT NULL DEFAULT '',
            novelty           REAL NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS mind_proposals_status ON mind_proposals(status);

        -- 真删除黑名单（S1b）：用户删掉的提案按内容指纹记在这里，
        -- 之后 `distill_recent_sessions` / 慢循环再提炼到同一句垃圾时直接跳过，永不复活。
        CREATE TABLE IF NOT EXISTS dismissed_fingerprints (
            fingerprint  TEXT PRIMARY KEY,
            dismissed_at INTEGER NOT NULL
        );

        -- Stage 5.1（CMD-095）混合检索的 int8 向量侧表：一个节点一条向量。
        -- 与 mind_nodes 同库同事务写入；摘除节点时同步清理，保证 0 孤儿向量。
        CREATE TABLE IF NOT EXISTS mind_embeddings (
            node_id    TEXT PRIMARY KEY,
            model      TEXT NOT NULL,
            dim        INTEGER NOT NULL,
            scale      REAL NOT NULL,
            vec        BLOB NOT NULL,
            updated_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_embeddings_model ON mind_embeddings(model, dim);

        -- CMD-129C：大文件结构索引卡的指纹表（`mtime_ms` 变了才重建卡片）。
        -- 卡片本体仍住 `mind_nodes`（`kind = semantic`，`id = fmap:…`），所以 FTS
        -- 检索 / Scope Firewall / LTC 衰减那一整套对它零改动即生效。
        CREATE TABLE IF NOT EXISTS mind_file_cards (
            node_id  TEXT PRIMARY KEY,
            path     TEXT NOT NULL,
            mtime_ms INTEGER NOT NULL,
            updated_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_file_cards_path ON mind_file_cards(path);

        -- 与 library.rs 的 entries_fts 同款：CJK 必须 trigram，unicode61 会把整段中文
        -- 当成一个 token。外部内容表 + 触发器，插入 / 更新 / 删除都自动同步。
        CREATE VIRTUAL TABLE IF NOT EXISTS mind_nodes_fts USING fts5(
            title, body,
            content='mind_nodes', content_rowid='rowid', tokenize='trigram'
        );
        CREATE TRIGGER IF NOT EXISTS mind_nodes_fts_ai AFTER INSERT ON mind_nodes BEGIN
            INSERT INTO mind_nodes_fts(rowid, title, body)
            VALUES (new.rowid, new.title, new.body);
        END;
        CREATE TRIGGER IF NOT EXISTS mind_nodes_fts_ad AFTER DELETE ON mind_nodes BEGIN
            INSERT INTO mind_nodes_fts(mind_nodes_fts, rowid, title, body)
            VALUES ('delete', old.rowid, old.title, old.body);
        END;
        CREATE TRIGGER IF NOT EXISTS mind_nodes_fts_au AFTER UPDATE ON mind_nodes BEGIN
            INSERT INTO mind_nodes_fts(mind_nodes_fts, rowid, title, body)
            VALUES ('delete', old.rowid, old.title, old.body);
            INSERT INTO mind_nodes_fts(rowid, title, body)
            VALUES (new.rowid, new.title, new.body);
        END;
        "#,
    )
    .map_err(|e| format!("初始化认知库失败: {e}"))?;
    migrate_proposal_columns(conn)
}

/// 结构化提案字段的向后兼容迁移：旧库原地 `ALTER TABLE`，老行保留默认空串。
pub(super) fn migrate_proposal_columns(conn: &Connection) -> Result<(), String> {
    for (column, ddl) in [
        ("target_path", "target_path TEXT NOT NULL DEFAULT ''"),
        ("before_text", "before_text TEXT NOT NULL DEFAULT ''"),
        ("after_text", "after_text TEXT NOT NULL DEFAULT ''"),
        ("rationale", "rationale TEXT NOT NULL DEFAULT ''"),
        ("source_excerpt", "source_excerpt TEXT NOT NULL DEFAULT ''"),
        ("novelty", "novelty REAL NOT NULL DEFAULT 0"),
    ] {
        ensure_column(conn, "mind_proposals", column, ddl)?;
    }
    Ok(())
}

pub(super) fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> Result<(), String> {
    let exists = {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|e| format!("读取 {table} 结构失败: {e}"))?;
        let mut rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| format!("读取 {table} 结构失败: {e}"))?;
        let mut exists = false;
        for name in rows.by_ref() {
            if name.map_err(|e| format!("读取 {table} 结构失败: {e}"))? == column {
                exists = true;
                break;
            }
        }
        exists
    };
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"))
            .map_err(|e| format!("迁移 {table}.{column} 失败: {e}"))?;
    }
    Ok(())
}

// ── 写路径 ───────────────────────────────────────────────────────────

/// 插入 / 更新一个节点（FTS 触发器自动同步）。
pub fn upsert_node(root: &Path, node: &NodeInput) -> Result<(), String> {
    let conn = open(root)?;
    upsert_node_in(&conn, node, now_ms())
}

pub(super) fn upsert_node_in(conn: &Connection, node: &NodeInput, now: i64) -> Result<(), String> {
    validate_node(node)?;
    conn.execute(
        "INSERT INTO mind_nodes
         (id, kind, scope, title, body, effect_class, tau_hours, surprise, confidence,
          hit_count, promoted, created_ms, last_hit_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            kind = excluded.kind,
            scope = excluded.scope,
            title = excluded.title,
            body = excluded.body,
            effect_class = excluded.effect_class,
            tau_hours = excluded.tau_hours,
            surprise = excluded.surprise,
            confidence = excluded.confidence,
            promoted = excluded.promoted",
        params![
            node.id,
            node.kind,
            node.scope,
            node.title,
            node.body,
            node.effect_class,
            node.tau_hours.max(0.01),
            node.surprise,
            node.confidence,
            if node.promoted { 1 } else { 0 },
            now,
            now,
        ],
    )
    .map_err(|e| format!("写入认知节点失败: {e}"))?;
    // Stage 5.1（CMD-095）：节点落库后同步写量化向量。向量只是加速索引，
    // 任何失败都必须 fail-open，绝不能挡住节点本身。
    let _ = upsert_embedding_in(conn, node, now);
    Ok(())
}

/// 为单个节点写入 / 刷新 int8 向量（`mind_embeddings` 与 `mind_nodes` 同事务）。
pub(super) fn upsert_embedding_in(conn: &Connection, node: &NodeInput, now: i64) -> Result<(), String> {
    let text = format!("{} {}", node.title, node.body);
    let vector = crate::mind_embed::embed_text(&text);
    let bytes = vector.to_bytes();
    conn.execute(
        "INSERT INTO mind_embeddings (node_id, model, dim, scale, vec, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(node_id) DO UPDATE SET
            model = excluded.model,
            dim = excluded.dim,
            scale = excluded.scale,
            vec = excluded.vec,
            updated_ms = excluded.updated_ms",
        params![
            node.id,
            &vector.model,
            vector.dim as i64,
            vector.scale as f64,
            bytes,
            now,
        ],
    )
    .map_err(|e| format!("写入认知向量失败: {e}"))?;
    Ok(())
}

/// 插入 / 更新一条有向边（先验证两端节点、边类型与作用域边界）。
pub fn upsert_edge(root: &Path, edge: &EdgeInput) -> Result<(), String> {
    let conn = open(root)?;
    upsert_edge_in(&conn, edge, now_ms())
}

pub(super) fn upsert_edge_in(conn: &Connection, edge: &EdgeInput, now: i64) -> Result<(), String> {
    validate_edge_kind(&edge.kind)?;
    if edge.id.trim().is_empty() {
        return Err("边 id 不能为空".to_string());
    }
    if edge.src_id == edge.dst_id {
        return Err("禁止自环边".to_string());
    }
    let (src_scope, _src_kind) = node_scope_kind(conn, &edge.src_id)?
        .ok_or_else(|| format!("边源头节点不存在: {}", edge.src_id))?;
    let (dst_scope, _dst_kind) = node_scope_kind(conn, &edge.dst_id)?
        .ok_or_else(|| format!("边目标节点不存在: {}", edge.dst_id))?;
    if !edge_scope_ok(&src_scope, &dst_scope, edge.promoted) {
        return Err(format!(
            "跨作用域边被拒绝: {} -> {}（必须经人工提升 promote=true）",
            src_scope, dst_scope
        ));
    }
    let boundary = if edge.scope_boundary.trim().is_empty() {
        src_scope.clone()
    } else {
        validate_scope(&edge.scope_boundary)?;
        edge.scope_boundary.clone()
    };
    let updated = edge.updated_ms.unwrap_or(now);
    conn.execute(
        "INSERT INTO mind_edges
         (id, src_id, dst_id, kind, scope_boundary, weight, tau_hours, verified_count,
          promoted, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
            src_id = excluded.src_id,
            dst_id = excluded.dst_id,
            kind = excluded.kind,
            scope_boundary = excluded.scope_boundary,
            weight = excluded.weight,
            tau_hours = excluded.tau_hours,
            verified_count = excluded.verified_count,
            promoted = excluded.promoted,
            updated_ms = excluded.updated_ms",
        params![
            edge.id,
            edge.src_id,
            edge.dst_id,
            edge.kind,
            boundary,
            edge.weight,
            edge.tau_hours.max(0.01),
            edge.verified_count.max(0),
            if edge.promoted { 1 } else { 0 },
            updated,
        ],
    )
    .map_err(|e| format!("写入认知边失败: {e}"))?;
    Ok(())
}

/// 原子摘除一个 id 前缀下的全部节点与边（卸载 CapabilityPack 时用）。
///
/// 先删节点（FTS 触发器跟着清），再扫掉任一端已悬空的边。整个动作在一个事务里，
/// 要么全成，要么什么都不动。
pub fn detach_prefix(root: &Path, prefix: &str) -> Result<DetachReport, String> {
    if prefix.trim().is_empty() {
        return Err("detach 前缀不能为空".to_string());
    }
    let mut conn = open(root)?;
    let prefix_len = prefix.chars().count() as i64;
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开摘除事务失败: {e}"))?;
    let nodes_removed = tx
        .execute(
            "DELETE FROM mind_nodes WHERE substr(id, 1, ?2) = ?1",
            params![prefix, prefix_len],
        )
        .map_err(|e| format!("摘除认知节点失败: {e}"))?;
    // 边按「id 命中前缀」或「任一端已悬空」两种条件一起清，保证 0 悬空边。
    let edges_removed = tx
        .execute(
            "DELETE FROM mind_edges
              WHERE substr(id, 1, ?2) = ?1
                 OR src_id NOT IN (SELECT id FROM mind_nodes)
                 OR dst_id NOT IN (SELECT id FROM mind_nodes)",
            params![prefix, prefix_len],
        )
        .map_err(|e| format!("摘除认知边失败: {e}"))?;
    // 向量侧同步清孤儿：节点没了，mind_embeddings 里绝不能留下悬空向量。
    tx.execute(
        "DELETE FROM mind_embeddings WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理认知向量失败: {e}"))?;
    tx.commit().map_err(|e| format!("提交摘除事务失败: {e}"))?;
    Ok(DetachReport {
        prefix: prefix.to_string(),
        nodes_removed,
        edges_removed,
    })
}
