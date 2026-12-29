//! 读路径：FTS / LIKE + 向量混合召回与 1 跳图扩展（受四条边界规则约束）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use rusqlite::{params, Connection, OptionalExtension};

use super::*;

// ── 读路径 ───────────────────────────────────────────────────────────

/// 单次调用完成「种子 FTS/LIKE + 向量召回 + 1 跳图扩展」，全程受 4 条边界规则约束。
pub fn retrieve(root: &Path, query: &MindQuery) -> Result<MindRecall, String> {
    let started = Instant::now();
    let conn = open(root)?;
    retrieve_in(&conn, query).map(|(primary, linked, mode)| MindRecall {
        primary_nodes: primary,
        linked_nodes: linked,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        retrieval_mode: mode,
    })
}

pub(super) fn retrieve_in(
    conn: &Connection,
    query: &MindQuery,
) -> Result<(Vec<MindNode>, Vec<MindNode>, String), String> {
    let now = query.now_ms.unwrap_or_else(now_ms);
    let limit = query.limit.clamp(1, 32);
    let seed_cap = MAX_SEEDS.min(limit.saturating_mul(8).max(32));

    // 1) 词法种子（FTS5 trigram + LIKE）与向量种子（int8 余弦）并行收集。
    let lexical_nodes = seed_nodes(conn, &query.text, seed_cap)?;
    let lexical_ids: Vec<String> = lexical_nodes
        .iter()
        .map(|node| node.id.clone())
        .collect();
    // 词法种子已经带完整行，融合时直接复用，避免逐个重新查库。
    let mut lexical_by_id: HashMap<String, MindNode> = lexical_nodes
        .into_iter()
        .map(|node| (node.id.clone(), node))
        .collect();
    let vector_ids: Vec<(String, f32)> = if query.text.trim().is_empty() {
        Vec::new()
    } else {
        let query_vector = crate::mind_embed::embed_text(&query.text);
        vector_seed_ids(conn, &query_vector, limit.saturating_mul(4).max(4))?
    };
    let retrieval_mode = if vector_ids.is_empty() {
        "lexical"
    } else {
        "hybrid_rrf"
    };

    // 2) RRF 融合后按融合顺序逐条应用 4 条边界规则，取前 `limit` 个主节点。
    let mut primary: Vec<MindNode> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (id, _score) in crate::mind_embed::rrf_fuse(&lexical_ids, &vector_ids, RRF_K) {
        let node = match lexical_by_id.remove(&id) {
            Some(node) => node,
            None => match load_node(conn, &id)? {
                Some(node) => node,
                None => continue,
            },
        };
        if !scope_allows(&query.scope, query.project.as_deref(), &node.scope) {
            continue;
        }
        if node.kind == "capability" && !capability_allowed(&node, &query.allowed_tools) {
            continue;
        }
        if node_contradicted(conn, &node.id, now)? {
            continue;
        }
        if seen.insert(node.id.clone()) {
            primary.push(node);
        }
        if primary.len() >= limit {
            break;
        }
    }

    // 3) 1 跳图扩展：作用域 / 权限 / 矛盾 / LTC 衰减与改造前完全一致。
    let mut linked: Vec<MindNode> = Vec::new();
    for seed in &primary {
        for (edge, other_id) in neighbor_edges(conn, &seed.id)? {
            // 即使边被人工提升过，也仍然要过作用域防火墙：提升只意味着「允许存在于库里」。
            if !scope_allows(&query.scope, query.project.as_deref(), &edge.scope_boundary) {
                continue;
            }
            if edge.kind == "contradicts" {
                continue;
            }
            let decayed = decayed_weight(
                edge.weight,
                edge.tau_hours,
                edge.verified_count,
                edge.updated_ms,
                now,
            );
            if decayed < DECAY_CUTOFF {
                continue;
            }
            if seen.contains(&other_id) {
                continue;
            }
            let Some(node) = load_node(conn, &other_id)? else {
                continue;
            };
            if !scope_allows(&query.scope, query.project.as_deref(), &node.scope) {
                continue;
            }
            if node.kind == "capability" && !capability_allowed(&node, &query.allowed_tools) {
                continue;
            }
            if node_contradicted(conn, &node.id, now)? {
                continue;
            }
            if seen.insert(node.id.clone()) {
                linked.push(node);
            }
            if primary.len() + linked.len() >= limit.saturating_mul(2) {
                return Ok((primary, linked, retrieval_mode.to_string()));
            }
        }
    }
    Ok((primary, linked, retrieval_mode.to_string()))
}

pub(super) fn seed_nodes(conn: &Connection, text: &str, cap: usize) -> Result<Vec<MindNode>, String> {
    let trimmed = text.trim();
    let mut out: Vec<MindNode> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if trimmed.is_empty() {
        let sql = format!(
            "SELECT {NODE_COLUMNS} FROM mind_nodes \
             ORDER BY hit_count DESC, last_hit_ms DESC LIMIT ?1"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("准备认知检索失败: {e}"))?;
        let rows = stmt
            .query_map(params![cap as i64], row_to_node)
            .map_err(|e| format!("读取认知节点失败: {e}"))?;
        for row in rows {
            let node = row.map_err(|e| format!("读取认知节点失败: {e}"))?;
            if seen.insert(node.id.clone()) {
                out.push(node);
            }
        }
        return Ok(out);
    }

    // FTS5 trigram 至少要 3 个字符；短词（中文两字）走 LIKE，和 library.rs 同口径。
    // ① **精确子串命中排最前**（CMD-129C 结构卡的召回路径）。
    //
    // 顺序不能反：查询 `src/module_42/handler.rs` 这种整条相对路径时，trigram FTS 会把
    // 共享 `src/`、`handler.rs` 的几十张卡一起命中，`cap` 又按 `hit_count/confidence`
    // 排序（对这些卡全相等，等于随机），真命中的那一张会被挤到 `cap` 之后；再经 RRF
    // 融合就彻底掉出 `limit`。整串 LIKE 是「就是它」的强信号，必须先占位。
    let like = format!("%{trimmed}%");
    let sql = format!(
        "SELECT {NODE_COLUMNS} FROM mind_nodes
          WHERE title LIKE ?1 OR body LIKE ?1
          ORDER BY hit_count DESC, confidence DESC
          LIMIT ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备认知检索失败: {e}"))?;
    let rows = stmt
        .query_map(params![like, cap as i64], row_to_node)
        .map_err(|e| format!("读取认知节点失败: {e}"))?;
    for row in rows {
        let node = row.map_err(|e| format!("读取认知节点失败: {e}"))?;
        if seen.insert(node.id.clone()) {
            out.push(node);
        }
    }

    // ② 再补 trigram FTS 的模糊命中（`cap` 满了就不再追加）。
    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    let long_terms: Vec<&str> = terms
        .iter()
        .copied()
        .filter(|term| term.chars().count() >= 3)
        .collect();
    if !long_terms.is_empty() && out.len() < cap {
        let fts_query = long_terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let sql = format!(
            "SELECT {NODE_COLUMNS} FROM mind_nodes m
              JOIN mind_nodes_fts f ON f.rowid = m.rowid
              WHERE mind_nodes_fts MATCH ?1
              ORDER BY m.hit_count DESC, m.confidence DESC
              LIMIT ?2"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(params![fts_query, cap as i64], row_to_node) {
                for row in rows.flatten() {
                    if out.len() >= cap {
                        break;
                    }
                    if seen.insert(row.id.clone()) {
                        out.push(row);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// 扫描 `mind_embeddings`，按 int8 余弦相似度取前 `cap` 个候选。
///
/// 这里刻意**不在 SQL 里做作用域过滤**：向量只是「召回候选」，Scope Firewall /
/// 权限单调 / 矛盾截断 / LTC 衰减仍由 `retrieve_in` 对每个候选逐条执行，口径不变。
pub(super) fn vector_seed_ids(
    conn: &Connection,
    query_vector: &crate::mind_embed::QuantizedVec,
    cap: usize,
) -> Result<Vec<(String, f32)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT node_id, model, dim, scale, vec
               FROM mind_embeddings
              WHERE model = ?1 AND dim = ?2",
        )
        .map_err(|e| format!("准备向量召回失败: {e}"))?;
    let rows = stmt
        .query_map(
            params![&query_vector.model, query_vector.dim as i64],
            |row| {
                let node_id: String = row.get(0)?;
                let model: String = row.get(1)?;
                let dim: i64 = row.get(2)?;
                let scale: f64 = row.get(3)?;
                let bytes: Vec<u8> = row.get(4)?;
                Ok((node_id, model, dim, scale, bytes))
            },
        )
        .map_err(|e| format!("读取向量召回失败: {e}"))?;

    let mut candidates: Vec<(String, f32)> = Vec::new();
    for row in rows {
        let (node_id, model, dim, scale, bytes) =
            row.map_err(|e| format!("读取向量召回失败: {e}"))?;
        let Some(stored) = crate::mind_embed::QuantizedVec::from_bytes(
            model,
            dim.max(0) as usize,
            scale as f32,
            &bytes,
        ) else {
            continue;
        };
        let similarity = crate::mind_embed::cosine_int8(query_vector, &stored);
        if similarity >= VECTOR_SIM_FLOOR {
            candidates.push((node_id, similarity));
        }
    }
    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    candidates.truncate(cap.max(1));
    Ok(candidates)
}

pub(super) struct StoredEdge {
    src_id: String,
    dst_id: String,
    kind: String,
    scope_boundary: String,
    weight: f64,
    tau_hours: f64,
    verified_count: i64,
    updated_ms: i64,
}

pub(super) fn neighbor_edges(conn: &Connection, node_id: &str) -> Result<Vec<(StoredEdge, String)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT src_id, dst_id, kind, scope_boundary, weight, tau_hours, verified_count,
                    updated_ms
               FROM mind_edges WHERE src_id = ?1 OR dst_id = ?1",
        )
        .map_err(|e| format!("准备邻接查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![node_id], |row| {
            Ok(StoredEdge {
                src_id: row.get(0)?,
                dst_id: row.get(1)?,
                kind: row.get(2)?,
                scope_boundary: row.get(3)?,
                weight: row.get(4)?,
                tau_hours: row.get(5)?,
                verified_count: row.get(6)?,
                updated_ms: row.get(7)?,
            })
        })
        .map_err(|e| format!("读取邻接边失败: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        let edge = row.map_err(|e| format!("读取邻接边失败: {e}"))?;
        let other = if edge.src_id == node_id {
            edge.dst_id.clone()
        } else {
            edge.src_id.clone()
        };
        out.push((edge, other));
    }
    Ok(out)
}

pub(super) fn node_contradicted(conn: &Connection, node_id: &str, now: i64) -> Result<bool, String> {
    let mut stmt = conn
        .prepare(
            "SELECT weight, tau_hours, verified_count, updated_ms
               FROM mind_edges WHERE dst_id = ?1 AND kind = 'contradicts'",
        )
        .map_err(|e| format!("准备矛盾边查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![node_id], |row| {
            Ok((
                row.get::<_, f64>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| format!("读取矛盾边失败: {e}"))?;
    for row in rows {
        let (weight, tau, verified, updated) = row.map_err(|e| format!("读取矛盾边失败: {e}"))?;
        if decayed_weight(weight, tau, verified, updated, now) >= DECAY_CUTOFF {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn capability_allowed(node: &MindNode, allowed_tools: &[String]) -> bool {
    allowed_tools.iter().any(|tool| {
        tool.eq_ignore_ascii_case(node.id.trim()) || tool.eq_ignore_ascii_case(node.title.trim())
    })
}

pub(super) fn node_scope_kind(conn: &Connection, id: &str) -> Result<Option<(String, String)>, String> {
    conn.query_row(
        "SELECT scope, kind FROM mind_nodes WHERE id = ?1",
        params![id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| format!("读取认知节点失败: {e}"))
}

pub(super) fn load_node(conn: &Connection, id: &str) -> Result<Option<MindNode>, String> {
    let sql = format!("SELECT {NODE_COLUMNS} FROM mind_nodes WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_node)
        .optional()
        .map_err(|e| format!("读取认知节点失败: {e}"))
}

pub(super) fn row_to_node(row: &rusqlite::Row<'_>) -> rusqlite::Result<MindNode> {
    Ok(MindNode {
        id: row.get(0)?,
        kind: row.get(1)?,
        scope: row.get(2)?,
        title: row.get(3)?,
        body: row.get(4)?,
        effect_class: row.get(5)?,
        tau_hours: row.get(6)?,
        surprise: row.get(7)?,
        confidence: row.get(8)?,
        hit_count: row.get(9)?,
        promoted: row.get::<_, i64>(10)? != 0,
        created_ms: row.get(11)?,
        last_hit_ms: row.get(12)?,
    })
}
