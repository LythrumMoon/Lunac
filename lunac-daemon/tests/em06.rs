//! EM-06 integration test: browser-friendly daemon auth.
//!
//! Renderers cannot set an Authorization header on WebSockets, and they send a
//! CORS preflight before authenticated JSON requests. This drives the real
//! process to prove `?token=` and OPTIONS both work without weakening the
//! normal Bearer path.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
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
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn start_daemon() -> (Daemon, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "lunac-daemon-em06-{}-{}",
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

fn raw_request(daemon: &Daemon, method: &str, path: &str, auth: bool) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", daemon.port)).expect("connect");
    let auth_line = if auth {
        format!("Authorization: Bearer {}\r\n", daemon.token)
    } else {
        String::new()
    };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth_line}Content-Length: 0\r\nConnection: close\r\n\r\n"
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
    (status, head.to_string(), body.to_string())
}

fn ws_connect_with_query(daemon: &Daemon, slot: &str) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", daemon.port)).expect("connect ws");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .ok();
    let request = format!(
        "GET /ws/agent/{slot}?token={} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        daemon.token
    );
    stream.write_all(request.as_bytes()).expect("ws request");
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("ws header");
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).to_string();
    assert!(text.starts_with("HTTP/1.1 101"), "{text}");
    (stream, text)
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
fn em06_cors_preflight_query_token_and_ws_upgrade() {
    let (daemon, _root) = start_daemon();

    // Preflight is answered without the token and advertises CORS.
    let (status, head, _body) = raw_request(&daemon, "OPTIONS", "/api/agent/slots", false);
    assert_eq!(status, 204, "{head}");
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("access-control-allow-origin: *"), "{head}");
    assert!(lower.contains("access-control-allow-headers: authorization"), "{head}");

    // Normal HTTP requests still require the Bearer header; the query token
    // is accepted only for WebSocket upgrades.
    let (status, _head, _body) = raw_request(&daemon, "GET", "/health", false);
    assert_eq!(status, 401);
    let path = format!("/health?token={}", daemon.token);
    let (status, _head, _body) = raw_request(&daemon, "GET", &path, false);
    assert_eq!(status, 401);
    let (status, _head, body) = raw_request(&daemon, "GET", "/health", true);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"idle\""), "{body}");

    // Browser-style WebSocket upgrade uses only the query token.
    let (mut socket, _head) = ws_connect_with_query(&daemon, "main");
    let (opcode, payload) = ws_read_frame(&mut socket).expect("hello frame");
    assert_eq!(opcode, 0x1);
    let hello: Value = serde_json::from_slice(&payload).expect("hello JSON");
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["slot"], "main");
}
