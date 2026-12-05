//! Sandbox workspace and change-review endpoints.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, parse_json_string_or, query_param, Response};
use lunac_core::{change_review, chat_settings, sandbox};

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    if rest == "status" && method == "GET" {
        return Response::ok(parse_json_string_or(&sandbox::status_json(root)));
    }
    if rest == "tree" && method == "GET" {
        let rel = query_param(target, "path").unwrap_or_default();
        return Response::ok(parse_json_string_or(&sandbox::list_dir_json(root, &rel)));
    }
    if rest == "file" {
        return file(root, method, target, body);
    }
    if rest == "mkdir" && method == "POST" {
        let value = match body_json(body) {
            Ok(value) => value,
            Err(error) => return Response::error("400 Bad Request", error),
        };
        let Some(path) = value.get("path").and_then(Value::as_str) else {
            return Response::error("400 Bad Request", "path is required");
        };
        return Response::ok(parse_json_string_or(&sandbox::mkdir_json(root, path)));
    }
    if rest == "rename" && method == "POST" {
        let value = match body_json(body) {
            Ok(value) => value,
            Err(error) => return Response::error("400 Bad Request", error),
        };
        let (Some(from), Some(to)) = (
            value.get("from").and_then(Value::as_str),
            value.get("to").and_then(Value::as_str),
        ) else {
            return Response::error("400 Bad Request", "from and to are required");
        };
        return Response::ok(parse_json_string_or(&sandbox::rename_json(root, from, to)));
    }
    if rest == "delete" && method == "POST" {
        let value = match body_json(body) {
            Ok(value) => value,
            Err(error) => return Response::error("400 Bad Request", error),
        };
        let Some(path) = value.get("path").and_then(Value::as_str) else {
            return Response::error("400 Bad Request", "path is required");
        };
        return Response::ok(parse_json_string_or(&sandbox::delete_json(root, path)));
    }
    if rest == "clear" && method == "POST" {
        return Response::ok(parse_json_string_or(&sandbox::clear_json(root)));
    }
    if rest == "workspace" {
        return workspace(root, method, body);
    }
    if rest == "fingerprint" && method == "GET" {
        return Response::ok(parse_json_string_or(&sandbox::workspace_fingerprint_json(root)));
    }
    Response::error("404 Not Found", "unknown sandbox action")
}

fn file(root: &Path, method: &str, target: &str, body: &[u8]) -> Response {
    match method {
        "GET" => {
            let Some(path) = query_param(target, "path") else {
                return Response::error("400 Bad Request", "path query parameter is required");
            };
            Response::ok(parse_json_string_or(&sandbox::read_json(root, &path)))
        }
        "POST" => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(path) = value.get("path").and_then(Value::as_str) else {
                return Response::error("400 Bad Request", "path is required");
            };
            let text = value.get("text").and_then(Value::as_str).unwrap_or("");
            Response::ok(parse_json_string_or(&sandbox::write_json(root, path, text)))
        }
        _ => Response::error("405 Method Not Allowed", "method_not_allowed"),
    }
}

fn workspace(root: &Path, method: &str, body: &[u8]) -> Response {
    match method {
        "GET" => {
            let (path, locked) = sandbox::preview_root(root);
            Response::ok(json!({
                "ok": true,
                "path": path.to_string_lossy(),
                "locked": locked,
            }))
        }
        "POST" => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(path) = value.get("path").and_then(Value::as_str) else {
                return Response::error("400 Bad Request", "path is required");
            };
            match chat_settings::save_patch(root, &json!({ "workspace": path })) {
                Ok(_) => Response::ok(parse_json_string_or(&chat_settings::snapshot_json(root))),
                Err(error) => Response::error("400 Bad Request", error),
            }
        }
        _ => Response::error("405 Method Not Allowed", "method_not_allowed"),
    }
}

pub fn review_dispatch(_root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("POST", "snapshot") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let session = value.get("session").and_then(Value::as_str).unwrap_or("");
            let Some(path) = value.get("path").and_then(Value::as_str) else {
                return Response::error("400 Bad Request", "path is required");
            };
            let turn = value.get("turn").and_then(Value::as_u64).unwrap_or(0) as u32;
            Response::ok(parse_json_string_or(&change_review::snapshot(session, path, turn)))
        }
        ("GET", "diff") => {
            let session = query_param(target, "session").unwrap_or_default();
            let Some(path) = query_param(target, "path") else {
                return Response::error("400 Bad Request", "path query parameter is required");
            };
            Response::ok(parse_json_string_or(&change_review::diff(&session, &path)))
        }
        ("POST", "accept") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let session = value.get("session").and_then(Value::as_str).unwrap_or("");
            let path = value.get("path").and_then(Value::as_str).unwrap_or("");
            Response::ok(parse_json_string_or(&change_review::accept(session, path)))
        }
        ("POST", "revert") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let session = value.get("session").and_then(Value::as_str).unwrap_or("");
            if let Some(kept) = value.get("kept").and_then(Value::as_u64) {
                return Response::ok(parse_json_string_or(&change_review::revert_since(
                    session,
                    kept as u32,
                )));
            }
            let path = value.get("path").and_then(Value::as_str).unwrap_or("");
            Response::ok(parse_json_string_or(&change_review::revert(session, path)))
        }
        ("GET", "pending") => {
            let session = query_param(target, "session").unwrap_or_default();
            let path = query_param(target, "path").unwrap_or_default();
            Response::ok(parse_json_string_or(&change_review::pending(&session, &path)))
        }
        ("POST", "prune") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let keep: Vec<String> = value
                .get("keep")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Response::ok(parse_json_string_or(&change_review::prune(&keep)))
        }
        _ => Response::error("404 Not Found", "unknown review action"),
    }
}
