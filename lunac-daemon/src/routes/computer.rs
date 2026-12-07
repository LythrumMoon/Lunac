//! Read-only Computer Use session view plus the pause / takeover control queue.
//!
//! The agent writes `temp/lunac-cu/<session>/latest.json`; the renderer polls
//! this route for the screenshot/step list and posts control actions back.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, parse_json_string_or, query_param, Response};

pub fn dispatch(_root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("GET", "" | "list") => {
            Response::ok(parse_json_string_or(&lunac_core::computer_use::list_json()))
        }
        ("GET", "frame") => {
            let session = query_param(target, "session").unwrap_or_default();
            if session.trim().is_empty() {
                return Response::error("400 Bad Request", "session query parameter is required");
            }
            Response::ok(parse_json_string_or(&lunac_core::computer_use::frame_json(&session)))
        }
        ("POST", "control") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let session = value
                .get("session")
                .or_else(|| value.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if session.trim().is_empty() {
                return Response::error("400 Bad Request", "session is required");
            }
            let action = value.get("action").cloned().unwrap_or_else(|| json!({}));
            let action_json = if action.is_string() {
                json!({ "action": action }).to_string()
            } else {
                action.to_string()
            };
            Response::ok(parse_json_string_or(&lunac_core::computer_use::control_json(
                session,
                &action_json,
            )))
        }
        _ => Response::error("404 Not Found", "unknown computer use action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_is_ok_and_not_an_error() {
        let response = dispatch(Path::new("."), "GET", "list", "", b"");
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("\"ok\":true"));
        assert!(response.body.contains("\"sessions\":["));
    }

    #[test]
    fn frame_requires_a_session() {
        let response = dispatch(Path::new("."), "GET", "frame", "", b"");
        assert_eq!(response.status, "400 Bad Request");
        assert!(response.body.contains("session"));
    }

    #[test]
    fn control_rejects_a_missing_session() {
        let response = dispatch(Path::new("."), "POST", "control", "", br#"{"action":"pause"}"#);
        assert_eq!(response.status, "400 Bad Request");
    }
}
