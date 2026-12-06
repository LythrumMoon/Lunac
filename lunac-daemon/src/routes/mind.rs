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
