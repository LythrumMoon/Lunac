//! EM-03 integration tests: real daemon HTTP routes plus agent/terminal WS.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct Daemon {
    child: Child,
    port: u16,
    token: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn start_daemon() -> (Daemon, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "lunac-daemon-em03-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("workspace").join("workspace")).expect("workspace");
    let mut child = Command::new(env!("CARGO_BIN_EXE_lunac-daemon"))
        .args(["--port", "0"])
        .env("LUNAC_DATA_DIR", &root)
        .env("LUNAC_TERMINAL_PIPES", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lunac-daemon");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("handshake");
    let handshake: Value = serde_json::from_str(line.trim()).expect("handshake JSON");
    let port = handshake["port"].as_u64().expect("port") as u16;
    let token = handshake["token"].as_str().expect("token").to_string();
    (Daemon { child, port, token }, root)
}

fn request(daemon: &Daemon, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", daemon.port)).expect("connect");
    let body = body.map(|value| value.to_string()).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        daemon.token,
        body.as_bytes().len()
    );
    stream.write_all(request.as_bytes()).expect("write");
    stream.shutdown(Shutdown::Write).ok();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read");
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn ws_connect(daemon: &Daemon, path: &str) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", daemon.port)).expect("connect ws");
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        daemon.token
    );
    stream.write_all(request.as_bytes()).expect("ws request");
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("ws header");
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head);
    assert!(text.starts_with("HTTP/1.1 101"), "{text}");
    stream
}

fn ws_send_text(stream: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81);
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    stream.write_all(&frame).expect("ws send");
}

fn ws_read_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).ok()?;
    let opcode = head[0] & 0x0f;
    let mut len = u64::from(head[1] & 0x7f);
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).ok()?;
        len = u64::from(u16::from_be_bytes(ext));
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).ok()?;
        len = u64::from_be_bytes(ext);
    }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).ok()?;
    Some((opcode, payload))
}

#[test]
fn em03_history_sandbox_review_agent_and_terminal() {
    let (daemon, root) = start_daemon();

    // ── chat history ────────────────────────────────────────────────
    let session = json!({
        "id": "s1",
        "title": "EM-03 session",
        "createdAt": 1,
        "updatedAt": 2,
        "messages": [{"role": "user", "content": "hello"}],
        "steps": [{"kind": "thinking", "text": "thinking"}],
    });
    let (status, body) = request(&daemon, "POST", "/api/chat/history", Some(&session));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true);

    let (status, body) = request(&daemon, "GET", "/api/chat/history", None);
    assert_eq!(status, 200, "{body}");
    assert!(body["sessions"].as_array().unwrap().iter().any(|item| item["id"] == "s1"));

    let (status, body) = request(&daemon, "GET", "/api/chat/history/s1", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["session"]["id"], "s1");

    let (status, body) = request(&daemon, "GET", "/api/chat/history/s1/export", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["export"]["ok"], true, "{body}");
    assert!(!body["export"]["path"].as_str().unwrap_or("").is_empty());

    let (status, body) = request(&daemon, "GET", "/api/chat/history/s1/trace", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["trace"]["ok"], true, "{body}");

    // ── sandbox workspace ───────────────────────────────────────────
    let (status, body) = request(
        &daemon,
        "POST",
        "/api/sandbox/file",
        Some(&json!({"path": "notes.txt", "text": "hello sandbox"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");

    let (status, body) = request(&daemon, "GET", "/api/sandbox/file?path=notes.txt", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], "hello sandbox");

    let (status, body) = request(&daemon, "GET", "/api/sandbox/tree", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");

    let (status, body) = request(
        &daemon,
        "POST",
        "/api/sandbox/rename",
        Some(&json!({"from": "notes.txt", "to": "moved.txt"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");

    let (status, body) = request(
        &daemon,
        "POST",
        "/api/sandbox/delete",
        Some(&json!({"path": "moved.txt"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");

    // ── change review: snapshot, diff, no_snapshot, revert ─────────
    let reviewed = root.join("reviewed.txt");
    std::fs::write(&reviewed, "one\n").expect("write reviewed");
    let reviewed_path = reviewed.to_string_lossy().to_string();
    let (status, body) = request(
        &daemon,
        "POST",
        "/api/review/snapshot",
        Some(&json!({"session": "s1", "path": reviewed_path, "turn": 1})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");

    std::fs::write(&reviewed, "two\n").expect("modify reviewed");
    let encoded = url_encode(&reviewed_path);
    let (status, body) = request(
        &daemon,
        "GET",
        &format!("/api/review/diff?session=s1&path={encoded}"),
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["added"], 1, "{body}");
    assert_eq!(body["removed"], 1, "{body}");

    let missing = root.join("missing.txt");
    let encoded = url_encode(&missing.to_string_lossy());
    let (status, body) = request(
        &daemon,
        "GET",
        &format!("/api/review/diff?session=s1&path={encoded}"),
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(body["code"], "no_snapshot", "{body}");

    let (status, body) = request(
        &daemon,
        "POST",
        "/api/review/revert",
        Some(&json!({"session": "s1", "path": reviewed_path})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(std::fs::read_to_string(&reviewed).unwrap(), "one\n");

    // ── agent slots (no agent.exe in temp root: clean error) ───────
    let (status, body) = request(&daemon, "GET", "/api/agent/slots", None);
    assert_eq!(status, 200, "{body}");
    assert!(body["slots"].is_array());

    let (status, body) = request(&daemon, "POST", "/api/agent/chat1/start", None);
    assert_eq!(status, 500, "{body}");
    assert_eq!(body["ok"], false);

    let (status, body) = request(
        &daemon,
        "POST",
        "/api/agent/chat1/send",
        Some(&json!({"line": "{}"})),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["ok"], false);

    let (status, body) = request(&daemon, "GET", "/api/agent/chat1/events", None);
    assert_eq!(status, 200, "{body}");
    assert!(body["events"].is_array());

    let mut agent_ws = ws_connect(&daemon, "/ws/agent/chat1");
    let (opcode, payload) = ws_read_frame(&mut agent_ws).expect("agent hello");
    assert_eq!(opcode, 1);
    let hello: Value = serde_json::from_slice(&payload).expect("agent hello json");
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["slot"], "chat1");
    let _ = agent_ws.shutdown(Shutdown::Both);

    // ── terminal WS echo ───────────────────────────────────────────
    #[cfg(windows)]
    {
        let (status, started) = request(
            &daemon,
            "POST",
            "/api/terminal/start",
            Some(&json!({"id": "em03probe", "shell": "cmd", "cols": 100, "rows": 30})),
        );
        eprintln!("probe start status={status} body={started}");
        let (status, written) = request(
            &daemon,
            "POST",
            "/api/terminal/write",
            Some(&json!({"id": "em03probe", "data": "echo lunac-probe-ok\r\n"})),
        );
        eprintln!("probe write status={status} body={written}");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut probe = String::new();
        while Instant::now() < deadline {
            let (status, read) = request(&daemon, "GET", "/api/terminal/read?id=em03probe", None);
            if let Some(data) = read.get("data").and_then(Value::as_str) {
                probe.push_str(data);
            }
            eprintln!("probe read status={status} body={read}");
            if probe.contains("lunac-probe-ok") {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        eprintln!("probe collected={probe:?}");
        let _ = request(
            &daemon,
            "POST",
            "/api/terminal/stop",
            Some(&json!({"id": "em03probe"})),
        );

        let mut term = ws_connect(&daemon, "/ws/terminal/em03");
        let (opcode, payload) = ws_read_frame(&mut term).expect("terminal hello");
        assert_eq!(opcode, 1);
        let hello: Value = serde_json::from_slice(&payload).expect("terminal hello json");
        assert_eq!(hello["type"], "hello", "{hello}");
        eprintln!("terminal hello: {hello}");
        ws_send_text(&mut term, "echo lunac-em03-ok\r\n");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = String::new();
        while Instant::now() < deadline {
            let Some((opcode, payload)) = ws_read_frame(&mut term) else {
                break;
            };
            eprintln!("terminal frame opcode={opcode} payload={}", String::from_utf8_lossy(&payload));
            if opcode != 1 {
                continue;
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&payload) {
                if let Some(data) = value.get("data").and_then(Value::as_str) {
                    seen.push_str(data);
                    if seen.contains("lunac-em03-ok") {
                        break;
                    }
                }
            }
        }
        assert!(seen.contains("lunac-em03-ok"), "terminal output: {seen:?}");
        let _ = term.shutdown(Shutdown::Both);
    }

    // ── chat history delete ────────────────────────────────────────
    let (status, body) = request(&daemon, "DELETE", "/api/chat/history/s1", None);
    assert_eq!(status, 200, "{body}");
    let (status, _) = request(&daemon, "GET", "/api/chat/history/s1", None);
    assert_eq!(status, 404);
}

fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
