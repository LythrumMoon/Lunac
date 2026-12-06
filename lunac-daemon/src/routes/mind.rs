//! Mind Graph endpoints: retrieve, proposals, review, embedding stats and reindex.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::mind_graph;

pub fn retrieve(root: &Path, body: &[u8]) -> Response {
    let raw = match std::str::from_utf8(body) {
        Ok(raw) => raw,
        Err(error) => return Response::error("400 Bad Request", format!("body is not UTF-8: {error}")),
    };
    let query = match mind_graph::MindQuery::from_json(raw) {
        Ok(query) => query,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match mind_graph::retrieve(root, &query) {
        Ok(recall) => {
            let mut value = recall.to_json();
            value["ok"] = json!(true);
            value["error"] = json!("");
            Response::ok(value)
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn proposals(root: &Path, target: &str) -> Response {
    let status = query_param(target, "status").unwrap_or_default();
    Response::ok(json!({
        "ok": true,
        "proposals": super::parse_json_string_or(&mind_graph::list_proposals_json(root, &status)),
    }))
}

pub fn review(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    let approve = value.get("approve").and_then(Value::as_bool).unwrap_or(false);
    let edited = value
        .get("text")
        .or_else(|| value.get("afterText"))
        .and_then(Value::as_str);
    let result = mind_graph::review_proposal_with_text_json(root, id, approve, edited);
    Response::ok(json!({
        "ok": true,
        "result": super::parse_json_string_or(&result),
    }))
}

pub fn embed_stats(root: &Path) -> Response {
    match mind_graph::embedding_stats_json(root) {
        Ok(value) => Response::ok(json!({ "ok": true, "stats": value })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn reindex(root: &Path) -> Response {
    match mind_graph::reindex_embeddings(root) {
        Ok(count) => Response::ok(json!({ "ok": true, "reindexed": count })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn stats(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "stats": super::parse_json_string_or(&mind_graph::stats_json(root)),
    }))
}

/// `GET /api/mind/checkpoints?session=<id>`：当前会话仍活跃的情景检查点目录。
///
/// 只返回 `status = active` 的卡片（`superseded` / `cold` 已被
/// `active_checkpoint_catalog` 过滤），供前端展示「这次长任务还记得哪些章节」。
pub fn checkpoints(root: &Path, target: &str) -> Response {
    let session = query_param(target, "session").unwrap_or_default();
    let session = session.trim();
    if session.is_empty() {
        return Response::error("400 Bad Request", "session is required");
    }
    match lunac_core::active_checkpoint_catalog(root, session, 50) {
        Ok(items) => {
            let catalog: Vec<Value> = items
                .into_iter()
                .map(|(id, title, tags)| json!({ "id": id, "title": title, "tags": tags }))
                .collect();
            Response::ok(json!({
                "ok": true,
                "session": session,
                "active_checkpoint_catalog": catalog,
            }))
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_route_returns_the_active_catalog() {
        let root = std::env::temp_dir().join(format!(
            "lunac-daemon-mind-cp-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let id = lunac_core::archive_checkpoint(
            &root,
            "sess-cp",
            "长程迁移",
            "压缩归档",
            "## Goal\n迁移 Electron v3",
            &[],
            None,
        )
        .unwrap();
        let response = checkpoints(&root, "/api/mind/checkpoints?session=sess-cp");
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["session"], json!("sess-cp"));
        assert_eq!(value["active_checkpoint_catalog"][0]["id"], json!(id));
        assert_eq!(value["active_checkpoint_catalog"][0]["title"], json!("压缩归档"));

        let missing = checkpoints(&root, "/api/mind/checkpoints");
        assert!(missing.status.starts_with("400"), "缺 session 必须 400");
        let _ = std::fs::remove_dir_all(&root);
    }
}
