//! 人格库 -> 认知库镜像：`config/personas.json` 落进 `persona:<id>` 节点。

use std::path::Path;

use rusqlite::params;
use serde_json::Value;

use super::*;

// ── 人格库 -> 认知库镜像（Stage 3B / CMD-089）───────────────────────

pub(super) fn persona_scope_of(scope: &str) -> Option<&'static str> {
    match scope.trim() {
        "ai" => Some("ai"),
        "pet" => Some("pet"),
        // `both` 是人格库里的「通用」；认知库里叫 `global`（唯一被两边都允许读的作用域）。
        "both" | "global" => Some("global"),
        _ => None,
    }
}

/// 把 `config/personas.json` 镜像进 `mind_nodes`（`persona:<id>`）。
///
/// 作用域严格一对一：`ai -> ai`、`pet -> pet`、`both -> global`。`pet` 人格在
/// `ai` 检索里永远不可见（由 `scope_allows` 保证），不会发生跨域污染。
pub fn sync_personas_store(root: &Path, personas_json: &Value) -> Result<usize, String> {
    let items: Vec<Value> = personas_json
        .get("personas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let now = now_ms();
    let mut conn = open(root)?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开人格镜像事务失败: {e}"))?;

    let mut kept: Vec<String> = Vec::new();
    let mut synced = 0usize;
    for item in &items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let Some(scope) = item
            .get("scope")
            .and_then(Value::as_str)
            .and_then(persona_scope_of)
        else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        let prompt = item.get("prompt").and_then(Value::as_str).unwrap_or("");
        let body = clip_chars(
            &[role.trim(), prompt.trim()]
                .iter()
                .filter(|part| !part.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("\n"),
            SESSION_BODY_CHARS,
        );
        let node = NodeInput::new(
            format!("persona:{id}"),
            "persona",
            scope,
            clip_chars(name, SESSION_TITLE_CHARS),
            body,
        );
        upsert_node_in(&tx, &node, now)?;
        kept.push(node.id);
        synced += 1;
    }

    // 删掉人格库里已经不存在的人格镜像，并顺手清掉悬空边。
    let existing: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT id FROM mind_nodes WHERE kind = 'persona'")
            .map_err(|e| format!("读取人格镜像失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("读取人格镜像失败: {e}"))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(|e| format!("读取人格镜像失败: {e}"))?);
        }
        ids
    };
    for id in existing {
        if !kept.iter().any(|keep| keep == &id) {
            tx.execute("DELETE FROM mind_nodes WHERE id = ?1", params![id])
                .map_err(|e| format!("删除过期人格镜像失败: {e}"))?;
        }
    }
    tx.execute(
        "DELETE FROM mind_edges
          WHERE src_id NOT IN (SELECT id FROM mind_nodes)
             OR dst_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理人格镜像悬空边失败: {e}"))?;
    tx.execute(
        "DELETE FROM mind_embeddings WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理人格镜像悬空向量失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交人格镜像事务失败: {e}"))?;
    Ok(synced)
}
