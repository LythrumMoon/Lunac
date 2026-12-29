//! Shared fixtures for the agent route unit tests.

use super::*;

pub(super) fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lunac-daemon-agent-history-{tag}-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp root");
    dir
}

pub(super) fn user_line(prompt: &str) -> String {
    json!({
        "type": "user",
        "message": { "role": "user", "content": prompt },
    })
    .to_string()
}

pub(super) fn listed(root: &Path) -> Value {
    let response = history_list(root);
    assert_eq!(response.status, "200 OK");
    serde_json::from_str(&response.body).expect("history JSON")
}

pub(super) fn slots_listing(root: &Path) -> Value {
    let response = dispatch(root, "GET", "slots", "/api/agent/slots", b"");
    assert_eq!(response.status, "200 OK", "{}", response.body);
    serde_json::from_str(&response.body).expect("slots JSON")
}

pub(super) fn slot_names(value: &Value) -> Vec<String> {
    value["slots"]
        .as_array()
        .expect("slots array")
        .iter()
        .filter_map(|item| item["slot"].as_str().map(str::to_string))
        .collect()
}

pub(super) fn m8_gate_root(tag: &str) -> PathBuf {
    let base = std::env::var("LUNAC_M8_GATE_ROOT")
        .unwrap_or_else(|_| r"D:\Lunac-3\m8-gate".to_string());
    let candidate = PathBuf::from(base).join(format!(
        "daemon-m8-{}-{}-{tag}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::remove_dir_all(&candidate);
    if std::fs::create_dir_all(&candidate).is_ok() {
        return candidate;
    }
    let fallback = std::env::temp_dir().join(format!(
        "lunac-daemon-m8-{}-{}-{tag}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::remove_dir_all(&fallback);
    std::fs::create_dir_all(&fallback).expect("create fallback M8 gate root");
    fallback
}
