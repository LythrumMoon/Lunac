//! 提案（人类主权闸）：待审列表、批准 / 拒绝、物理删除与黑名单指纹。

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use super::*;

/// 待审提案列表（`status` 为空 / `all` = 全部）。
pub fn list_proposals_json(root: &Path, status_filter: &str) -> String {
    match list_proposals(root, status_filter) {
        Ok(items) => json!({ "ok": true, "proposals": items, "error": "" }).to_string(),
        Err(reason) => json!({ "ok": false, "proposals": [], "error": reason }).to_string(),
    }
}

pub(super) fn list_proposals(root: &Path, status_filter: &str) -> Result<Value, String> {
    let conn = open(root)?;
    let filter = status_filter.trim().to_ascii_lowercase();
    let sql = if filter.is_empty() || filter == "all" {
        "SELECT id, kind, scope, title, body, source_episode_id, surprise, status, created_ms,
                target_path, before_text, after_text, rationale, source_excerpt, novelty
           FROM mind_proposals ORDER BY created_ms DESC"
    } else {
        "SELECT id, kind, scope, title, body, source_episode_id, surprise, status, created_ms,
                target_path, before_text, after_text, rationale, source_excerpt, novelty
           FROM mind_proposals WHERE status = ?1 ORDER BY created_ms DESC"
    };
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备提案查询失败: {e}"))?;
    let collect = |row: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
        Ok(json!({
            "id": row.get::<_, String>(0)?,
            "kind": row.get::<_, String>(1)?,
            "scope": row.get::<_, String>(2)?,
            "title": row.get::<_, String>(3)?,
            "body": row.get::<_, String>(4)?,
            "sourceEpisodeId": row.get::<_, String>(5)?,
            "surprise": row.get::<_, f64>(6)?,
            "status": row.get::<_, String>(7)?,
            "createdMs": row.get::<_, i64>(8)?,
            "targetPath": row.get::<_, String>(9)?,
            "beforeText": row.get::<_, String>(10)?,
            "afterText": row.get::<_, String>(11)?,
            "rationale": row.get::<_, String>(12)?,
            "sourceExcerpt": row.get::<_, String>(13)?,
            "novelty": row.get::<_, f64>(14)?,
        }))
    };
    let mut items = Vec::new();
    if filter.is_empty() || filter == "all" {
        let rows = stmt
            .query_map([], collect)
            .map_err(|e| format!("读取提案失败: {e}"))?;
        for row in rows {
            items.push(row.map_err(|e| format!("读取提案失败: {e}"))?);
        }
    } else {
        let rows = stmt
            .query_map(params![filter], collect)
            .map_err(|e| format!("读取提案失败: {e}"))?;
        for row in rows {
            items.push(row.map_err(|e| format!("读取提案失败: {e}"))?);
        }
    }
    Ok(Value::Array(items))
}

/// Human Sovereignty Gate：`approve=true` 原子晋升为活跃节点，`false` 干净拒绝。
pub fn review_proposal_json(root: &Path, proposal_id: &str, approve: bool) -> String {
    review_proposal_with_text_json(root, proposal_id, approve, None)
}

/// 带「微调采纳」的审批：`edited_text` 非空时以它作为写入正文，并回写 `after_text`。
pub fn review_proposal_with_text_json(
    root: &Path,
    proposal_id: &str,
    approve: bool,
    edited_text: Option<&str>,
) -> String {
    match review_proposal(root, proposal_id, approve, edited_text) {
        Ok(value) => value.to_string(),
        Err(reason) => json!({ "ok": false, "error": reason }).to_string(),
    }
}

pub(super) fn review_proposal(
    root: &Path,
    proposal_id: &str,
    approve: bool,
    edited_text: Option<&str>,
) -> Result<Value, String> {
    let id = proposal_id.trim();
    if id.is_empty() {
        return Err("提案 id 不能为空".to_string());
    }
    let mut conn = open(root)?;
    let now = now_ms();
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开提案事务失败: {e}"))?;
    let row = tx
        .query_row(
            "SELECT kind, scope, title, body, source_episode_id, surprise, status
               FROM mind_proposals WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, f64>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("读取提案失败: {e}"))?;
    let Some((kind, scope, title, body, source, surprise, status)) = row else {
        return Err(format!("提案不存在: {id}"));
    };
    if status != "pending" {
        return Err(format!("提案已处理（当前状态 {status}），不能重复审批"));
    }
    let edited = edited_text.map(str::trim).filter(|text| !text.is_empty());
    if approve {
        let final_body = edited.map(str::to_string).unwrap_or(body);
        let node = NodeInput {
            id: id.to_string(),
            kind,
            scope,
            title,
            body: final_body.clone(),
            effect_class: "read_only".to_string(),
            tau_hours: DEFAULT_TAU_HOURS,
            surprise,
            confidence: 0.9,
            promoted: true,
        };
        upsert_node_in(&tx, &node, now)?;
        if edited.is_some() {
            tx.execute(
                "UPDATE mind_proposals
                    SET status = 'approved', body = ?2, after_text = ?2
                  WHERE id = ?1",
                params![id, final_body],
            )
            .map_err(|e| format!("审批提案失败: {e}"))?;
        } else {
            tx.execute(
                "UPDATE mind_proposals SET status = 'approved' WHERE id = ?1",
                params![id],
            )
            .map_err(|e| format!("审批提案失败: {e}"))?;
        }
    } else {
        tx.execute(
            "UPDATE mind_proposals SET status = 'rejected' WHERE id = ?1",
            params![id],
        )
        .map_err(|e| format!("拒绝提案失败: {e}"))?;
    }
    tx.commit().map_err(|e| format!("提交提案事务失败: {e}"))?;
    Ok(json!({
        "ok": true,
        "id": id,
        "status": if approve { "approved" } else { "rejected" },
        "promoted": approve,
        "sourceEpisodeId": source,
    }))
}

/// 提案内容指纹：标题 + 正文的归一化哈希。同一条垃圾提案重新提炼时指纹一致，
/// 所以删过一次就再也不会被写回来（永不复活）。
pub(super) fn proposal_fingerprint(title: &str, body: &str) -> String {
    short_hash(&format!(
        "{}\n{}",
        normalize_text(title),
        normalize_text(body)
    ))
}

pub(super) fn fingerprint_dismissed(conn: &Connection, fingerprint: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT 1 FROM dismissed_fingerprints WHERE fingerprint = ?1",
        params![fingerprint],
        |_| Ok(()),
    )
    .optional()
    .map(|hit| hit.is_some())
    .map_err(|e| format!("读取删除指纹失败: {e}"))
}

/// 真删除一条提案：先把内容指纹写进 `dismissed_fingerprints`（永不复活），
/// 再物理删掉 `mind_proposals` 里的那一行。
pub fn delete_proposal_json(root: &Path, proposal_id: &str) -> String {
    match delete_proposal(root, proposal_id) {
        Ok(value) => value.to_string(),
        Err(reason) => json!({ "ok": false, "deleted": false, "error": reason }).to_string(),
    }
}

pub(super) fn delete_proposal(root: &Path, proposal_id: &str) -> Result<Value, String> {
    let id = proposal_id.trim();
    if id.is_empty() {
        return Err("提案 id 不能为空".to_string());
    }
    let mut conn = open(root)?;
    let now = now_ms();
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开删除提案事务失败: {e}"))?;
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT title, after_text, body FROM mind_proposals WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("读取提案失败: {e}"))?;
    let Some((title, after_text, body)) = row else {
        return Err(format!("提案不存在: {id}"));
    };
    // 与写入时同一口径：after_text 为空时提案正文就是落库的 body。
    let text = if after_text.trim().is_empty() {
        body
    } else {
        after_text
    };
    let fingerprint = proposal_fingerprint(&title, &text);
    tx.execute(
        "INSERT INTO dismissed_fingerprints (fingerprint, dismissed_at) VALUES (?1, ?2)
         ON CONFLICT(fingerprint) DO UPDATE SET dismissed_at = excluded.dismissed_at",
        params![fingerprint, now],
    )
    .map_err(|e| format!("记录删除指纹失败: {e}"))?;
    tx.execute("DELETE FROM mind_proposals WHERE id = ?1", params![id])
        .map_err(|e| format!("删除提案失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交删除提案事务失败: {e}"))?;
    Ok(json!({ "ok": true, "deleted": true, "id": id }))
}
