//! EM-02 integration tests: spawn the real daemon binary, authenticate, and hit
//! the HTTP routes against an isolated temporary `LUNAC_DATA_DIR`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::Value;

struct Daemon {
    child: Child,
    port: u16,
    token: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Closing stdin is the daemon's clean-shutdown signal.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn start_daemon() -> (Daemon, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "lunac-daemon-em02-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp root");

    let mut child = Command::new(env!("CARGO_BIN_EXE_lunac-daemon"))
        .args(["--port", "0"])
        .env("LUNAC_DATA_DIR", &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lunac-daemon");

    let stdout = child.stdout.take().expect("daemon stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("handshake line");
    let handshake: Value = serde_json::from_str(line.trim()).expect("handshake JSON");
    let port = handshake["port"].as_u64().expect("port") as u16;
    let token = handshake["token"].as_str().expect("token").to_string();
    assert!(port > 0, "ephemeral port");
    assert_eq!(token.len(), 64, "hex token");

    (Daemon { child, port, token }, root)
}

fn request(
    daemon: &Daemon,
    method: &str,
    path: &str,
    body: Option<&str>,
    authorized: bool,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", daemon.port)).expect("connect");
    let body = body.unwrap_or("");
    let auth = if authorized {
        format!("Authorization: Bearer {}\r\n", daemon.token)
    } else {
        String::new()
    };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.as_bytes().len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    stream.shutdown(std::net::Shutdown::Write).ok();

    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status code");
    let value = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, value)
}

#[test]
fn em02_routes_run_against_a_temp_data_root() {
    let (daemon, root) = start_daemon();

    let (status, health) = request(&daemon, "GET", "/health", None, true);
    assert_eq!(status, 200);
    assert_eq!(health["status"], "idle");

    let (status, _) = request(&daemon, "GET", "/health", None, false);
    assert_eq!(status, 401, "all routes require the bearer token");

    let (status, settings) = request(&daemon, "GET", "/api/settings", None, true);
    assert_eq!(status, 200, "{settings}");
    assert!(settings["searchEngine"].is_string());
    assert!(settings["appearance"].is_object());

    let (status, appearance) = request(
        &daemon,
        "POST",
        "/api/settings/appearance",
        Some(r#"{"themeId":"default","surfaceAlpha":0.8}"#),
        true,
    );
    assert_eq!(status, 200, "{appearance}");
    let (status, appearance) = request(&daemon, "GET", "/api/settings/appearance", None, true);
    assert_eq!(status, 200);
    assert_eq!(appearance["config"]["surfaceAlpha"], 0.8);

    let (status, themes) = request(&daemon, "GET", "/api/settings/themes", None, true);
    assert_eq!(status, 200);
    assert!(themes["themes"].is_array());

    let (status, update) = request(&daemon, "POST", "/api/settings/update", Some(r#"{"enabled":false}"#), true);
    assert_eq!(status, 200);
    assert_eq!(update["autoInstall"], false);

    let (status, hotkey) = request(&daemon, "GET", "/api/settings/hotkey", None, true);
    assert_eq!(status, 200);
    assert!(hotkey["combo"].is_string());

    let (status, auto_start) = request(&daemon, "GET", "/api/settings/auto-start", None, true);
    assert_eq!(status, 200);
    assert!(auto_start["info"].is_object());

    let (status, search) = request(&daemon, "GET", "/api/core/search?q=cmd", None, true);
    assert_eq!(status, 200, "{search}");
    assert_eq!(search["ok"], true);
    assert!(search["system"].is_array());

    let (status, catalog) = request(&daemon, "GET", "/api/core/system-catalog?q=cmd", None, true);
    assert_eq!(status, 200);
    assert!(catalog["items"].as_array().map(|items| !items.is_empty()).unwrap_or(false));

    let (status, recency) = request(&daemon, "GET", "/api/core/recency", None, true);
    assert_eq!(status, 200);
    assert!(recency["entries"].is_object());

    let (status, workspace) = request(&daemon, "GET", "/api/core/workspace", None, true);
    assert_eq!(status, 200);
    assert!(workspace["path"].is_string());

    let (status, _) = request(&daemon, "POST", "/api/core/workspace/pick", None, true);
    assert_eq!(status, 409, "interactive picker is shell-owned");

    // File picker listing (A3): defaults to the workspace and carries quick paths.
    let (status, fs_list) = request(&daemon, "GET", "/api/core/fs/list", None, true);
    assert_eq!(status, 200, "{fs_list}");
    assert!(fs_list["path"].is_string());
    assert!(fs_list["entries"].is_array());
    assert!(fs_list["quick"].is_array());

    // Chat settings (A5): approval mode persists and moves the permission profile.
    let (status, chat) = request(
        &daemon,
        "POST",
        "/api/ai/chat-settings",
        Some(r#"{"runMode":"auto"}"#),
        true,
    );
    assert_eq!(status, 200, "{chat}");
    assert_eq!(chat["chat"]["runMode"], "auto");
    assert_eq!(chat["chat"]["profile"], "full");
    let (status, _) = request(
        &daemon,
        "POST",
        "/api/ai/chat-settings",
        Some(r#"{"runMode":"bogus"}"#),
        true,
    );
    assert_eq!(status, 400, "invalid run modes are rejected");
    let (status, _) = request(
        &daemon,
        "POST",
        "/api/ai/chat-settings",
        Some(r#"{"runMode":"allowlist"}"#),
        true,
    );
    assert_eq!(status, 200);

    let (status, _) = request(&daemon, "GET", "/api/core/clipboard", None, true);
    assert_eq!(status, 200);

    let (status, models) = request(&daemon, "GET", "/api/ai/models", None, true);
    assert_eq!(status, 200);
    assert!(models["config"].is_object());

    let (status, personas) = request(&daemon, "GET", "/api/ai/personas", None, true);
    assert_eq!(status, 200);
    assert!(personas["personas"].is_object());

    let (status, skills) = request(&daemon, "GET", "/api/ai/skills", None, true);
    assert_eq!(status, 200);
    assert!(skills["skills"].is_object());

    let (status, mcp) = request(&daemon, "GET", "/api/ai/mcp", None, true);
    assert_eq!(status, 200);
    assert!(mcp["mcp"].is_object());

    let (status, blacklist) = request(&daemon, "GET", "/api/ai/blacklist", None, true);
    assert_eq!(status, 200);
    assert!(blacklist["toolBlacklist"].is_array());

    let (status, packs) = request(&daemon, "GET", "/api/ai/packs", None, true);
    assert_eq!(status, 200);
    assert!(packs["packs"].is_object());

    let (status, usage) = request(&daemon, "GET", "/api/ai/usage?dates=2026-12-05", None, true);
    assert_eq!(status, 200);
    assert!(usage["days"].is_array());

    let (status, pricing) = request(&daemon, "GET", "/api/ai/pricing", None, true);
    assert_eq!(status, 200);
    assert!(pricing["state"].is_object());

    let (status, mind) = request(
        &daemon,
        "POST",
        "/api/mind/retrieve",
        Some(r#"{"text":"hello","scope":"ai"}"#),
        true,
    );
    assert_eq!(status, 200, "{mind}");
    assert_eq!(mind["ok"], true);

    let (status, proposals) = request(&daemon, "GET", "/api/mind/proposals", None, true);
    assert_eq!(status, 200);
    assert!(proposals["proposals"].is_object());

    let (status, stats) = request(&daemon, "GET", "/api/mind/stats", None, true);
    assert_eq!(status, 200);
    assert!(stats["stats"].is_object());

    let (status, embed) = request(&daemon, "GET", "/api/mind/embed-stats", None, true);
    assert_eq!(status, 200);
    assert!(embed["stats"].is_object());

    let (status, reindex) = request(&daemon, "POST", "/api/mind/reindex", None, true);
    assert_eq!(status, 200);
    assert_eq!(reindex["ok"], true);

    let (status, _) = request(&daemon, "GET", "/api/nope", None, true);
    assert_eq!(status, 404);

    // The daemon must have created its own database under the temp root, not
    // under the repository or the real installation.
    assert!(root.join("state").exists(), "mind/chat state must be under LUNAC_DATA_DIR");
}
