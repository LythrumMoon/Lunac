//! 维护与统计：向量回填、向量覆盖统计、认知库计数。

use std::path::Path;

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::*;

/// 回填 / 刷新 `mind_embeddings`：补齐所有缺失或模型过期的节点向量。
///
/// 返回本次真正重新编码的节点数；顺带清掉任何悬空向量，保证统计 100% 覆盖。
pub fn reindex_embeddings(root: &Path) -> Result<usize, String> {
    let mut conn = open(root)?;
    let active_model = crate::mind_embed::active_model();
    let pending: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT n.id, n.title, n.body
                   FROM mind_nodes n
                   LEFT JOIN mind_embeddings e ON e.node_id = n.id
                  WHERE e.node_id IS NULL OR e.model <> ?1",
            )
            .map_err(|e| format!("准备向量回填失败: {e}"))?;
        let rows = stmt
            .query_map(params![active_model], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| format!("读取待回填节点失败: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("读取待回填节点失败: {e}"))?);
        }
        out
    };

    let now = now_ms();
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开向量回填事务失败: {e}"))?;
    let mut reindexed = 0usize;
    for (id, title, body) in pending {
        let vector = crate::mind_embed::embed_text(&format!("{title} {body}"));
        let bytes = vector.to_bytes();
        tx.execute(
            "INSERT INTO mind_embeddings (node_id, model, dim, scale, vec, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(node_id) DO UPDATE SET
                model = excluded.model,
                dim = excluded.dim,
                scale = excluded.scale,
                vec = excluded.vec,
                updated_ms = excluded.updated_ms",
            params![
                id,
                &vector.model,
                vector.dim as i64,
                vector.scale as f64,
                bytes,
                now,
            ],
        )
        .map_err(|e| format!("写回认知向量失败: {e}"))?;
        reindexed += 1;
    }
    tx.execute(
        "DELETE FROM mind_embeddings WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理悬空认知向量失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交向量回填事务失败: {e}"))?;
    Ok(reindexed)
}

/// 向量覆盖率快照：`{total_nodes, embedded_nodes, model, dim, backend}`。
pub fn embedding_stats_json(root: &Path) -> Result<Value, String> {
    let conn = open(root)?;
    let total_nodes: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_nodes", [], |row| row.get(0))
        .map_err(|e| format!("统计认知节点失败: {e}"))?;
    let embedded_nodes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_embeddings e
               JOIN mind_nodes n ON n.id = e.node_id",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计认知向量失败: {e}"))?;
    let actual: Option<(String, i64)> = conn
        .query_row(
            "SELECT e.model, e.dim
               FROM mind_embeddings e
               JOIN mind_nodes n ON n.id = e.node_id
              GROUP BY e.model, e.dim
              ORDER BY COUNT(*) DESC
              LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("读取认知向量模型失败: {e}"))?;
    let (model, dim) = actual.unwrap_or_else(|| {
        (
            crate::mind_embed::active_model(),
            crate::mind_embed::active_dim() as i64,
        )
    });
    Ok(json!({
        "total_nodes": total_nodes,
        "embedded_nodes": embedded_nodes,
        "model": model,
        "dim": dim,
        "backend": crate::mind_embed::backend_name(),
    }))
}

/// 节点 / 边 / 待审提案的体量快照。
pub fn stats_json(root: &Path) -> String {
    match stats(root) {
        Ok(value) => value.to_string(),
        Err(reason) => json!({ "ok": false, "error": reason }).to_string(),
    }
}

pub(super) fn stats(root: &Path) -> Result<Value, String> {
    let conn = open(root)?;
    let nodes: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_nodes", [], |row| row.get(0))
        .map_err(|e| format!("统计认知节点失败: {e}"))?;
    let edges: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_edges", [], |row| row.get(0))
        .map_err(|e| format!("统计认知边失败: {e}"))?;
    let proposals: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_proposals", [], |row| row.get(0))
        .map_err(|e| format!("统计认知提案失败: {e}"))?;
    let pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_proposals WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计待审提案失败: {e}"))?;
    Ok(json!({
        "ok": true,
        "nodes": nodes,
        "edges": edges,
        "proposals": proposals,
        "pendingProposals": pending,
        "error": "",
    }))
}
