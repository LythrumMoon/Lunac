//! lunac-daemon: a loopback-only HTTP/WS boundary around the existing
//! `lunac_core` crate for the Electron migration (EM-01).
//!
//! The process prints exactly one JSON handshake line on stdout:
//! `{"port":<u16>,"token":"<hex>","pid":<u32>}`.
//!
//! Every route requires `Authorization: Bearer <token>`. The daemon exits when
//! stdin reaches EOF (the Electron parent closes the pipe) or when an explicit
//! `--parent-pid` process disappears.

mod auth;
mod routes;
mod ws;

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::json;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const ACCEPT_POLL_MS: u64 = 25;
const PARENT_POLL_MS: u64 = 500;

#[derive(Debug, PartialEq, Eq)]
struct Args {
    port: u16,
    parent_pid: Option<u32>,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("lunac-daemon: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let token = auth::new_token();
    let root = routes::data_root();
    routes::prepare(&root);
    // Strategy 1: queued upstream extensions drain in the background; startup
    // never waits on the network.
    routes::market::kick_pending_installs(&root);
    let listener = TcpListener::bind(("127.0.0.1", args.port))
        .map_err(|e| format!("bind 127.0.0.1:{}: {e}", args.port))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?
        .port();

    let handshake = json!({
        "port": port,
        "token": token.clone(),
        "pid": std::process::id(),
    });
    println!("{handshake}");
    io::stdout()
        .flush()
        .map_err(|e| format!("flush handshake: {e}"))?;

    let shutdown = Arc::new(AtomicBool::new(false));
    spawn_stdin_watch(shutdown.clone());
    if let Some(parent) = args.parent_pid {
        spawn_parent_watch(shutdown.clone(), parent);
    }

    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let token = token.clone();
                let root = root.clone();
                thread::spawn(move || {
                    if let Err(err) = handle_connection(stream, &token, &root) {
                        eprintln!("lunac-daemon: connection: {err}");
                    }
                });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(ACCEPT_POLL_MS));
            }
            Err(err) => {
                eprintln!("lunac-daemon: accept: {err}");
                break;
            }
        }
    }
    Ok(())
}

fn parse_args() -> Result<Args, String> {
    let mut args = parse_args_from(std::env::args().skip(1))?;
    if args.parent_pid.is_none() {
        if let Ok(value) = std::env::var("LUNAC_DAEMON_PARENT_PID") {
            if let Ok(pid) = value.trim().parse::<u32>() {
                args.parent_pid = (pid != 0).then_some(pid);
            }
        }
    }
    Ok(args)
}

fn parse_args_from<I>(mut args: I) -> Result<Args, String>
where
    I: Iterator<Item = String>,
{
    let mut port = 0u16;
    let mut parent_pid = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("lunac-daemon [--port <u16>] [--parent-pid <u32>]");
            std::process::exit(0);
        }
        if let Some(value) = arg.strip_prefix("--port=") {
            port = value
                .parse()
                .map_err(|_| format!("invalid --port value: {value}"))?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--parent-pid=") {
            let pid: u32 = value
                .parse()
                .map_err(|_| format!("invalid --parent-pid value: {value}"))?;
            parent_pid = (pid != 0).then_some(pid);
            continue;
        }
        match arg.as_str() {
            "--port" => {
                let value = args.next().ok_or("--port requires a value")?;
                port = value
                    .parse()
                    .map_err(|_| format!("invalid --port value: {value}"))?;
            }
            "--parent-pid" => {
                let value = args.next().ok_or("--parent-pid requires a value")?;
                let pid: u32 = value
                    .parse()
                    .map_err(|_| format!("invalid --parent-pid value: {value}"))?;
                parent_pid = (pid != 0).then_some(pid);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args { port, parent_pid })
}

fn spawn_stdin_watch(shutdown: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut buffer = [0u8; 256];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        shutdown.store(true, Ordering::SeqCst);
    });
}

fn spawn_parent_watch(shutdown: Arc<AtomicBool>, parent: u32) {
    thread::spawn(move || {
        while !shutdown.load(Ordering::SeqCst) {
            if !process_alive(parent) {
                shutdown.store(true, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(PARENT_POLL_MS));
        }
    });
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
        fn CloseHandle(object: Handle) -> i32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

struct HttpRequest {
    method: String,
    target: String,
    headers: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> io::Result<HttpRequest> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed before headers",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request headers too large"));
        }
    };

    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut parts = headers
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request method"))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request target"))?
        .to_string();
    let _version = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP version"))?;

    let content_length = content_length(&headers)?;
    let body_start = header_end + 4;
    let mut body = buffer.get(body_start..).unwrap_or(&[]).to_vec();
    if body.len() < content_length {
        let mut rest = vec![0u8; content_length - body.len()];
        stream.read_exact(&mut rest)?;
        body.extend_from_slice(&rest);
    }
    body.truncate(content_length);
    Ok(HttpRequest { method, target, headers, body })
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n".as_slice())
}

fn content_length(headers: &str) -> io::Result<usize> {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("content-length") {
            continue;
        }
        let length = value
            .trim()
            .parse::<usize>()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid content-length"))?;
        if length > 2 * 1024 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request body too large"));
        }
        return Ok(length);
    }
    Ok(0)
}

fn http_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
         Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.as_bytes().len()
    )
}

fn cors_preflight_response() -> &'static str {
    "HTTP/1.1 204 No Content\r\n\
     Access-Control-Allow-Origin: *\r\n\
     Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
     Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\n\
     Access-Control-Max-Age: 600\r\n\
     Content-Length: 0\r\n\
     Connection: close\r\n\
     \r\n"
}

fn write_response(stream: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    stream.write_all(http_response(status, body).as_bytes())
}

/// Handle one accepted TCP connection. Public so the EM-01/EM-02 tests can
/// drive the real HTTP/WS paths without starting a detached process.
pub fn handle_connection(mut stream: TcpStream, token: &str, root: &Path) -> io::Result<()> {
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(_) => {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"bad_request"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
    };
    let path = routes::path_only(&request.target);

    // Browser renderers send a CORS preflight for Authorization/JSON calls.
    // Preflights never carry the token, so answer them before authentication.
    if request.method == "OPTIONS" {
        stream.write_all(cors_preflight_response().as_bytes())?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if !auth::authorized_request(&request.headers, &request.target, token) {
        write_response(&mut stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if request.method == "GET" && path == "/health" {
        write_response(&mut stream, "200 OK", r#"{"status":"idle"}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if request.method == "GET" && path == "/ws/events" {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        let key = ws::header_value(&request.headers, "sec-websocket-key").unwrap_or("");
        let accept = ws::accept_for(key);
        stream.write_all(ws::handshake_response(&accept).as_bytes())?;
        stream.write_all(&ws::text_frame(r#"{"type":"hello","status":"idle"}"#))?;
        stream.set_read_timeout(Some(Duration::from_millis(250)))?;
        loop {
            match ws::read_client_frame(&mut stream) {
                Ok(Some((0x8, _))) => {
                    stream.write_all(&ws::close_frame()).ok();
                    break;
                }
                Ok(Some((0x9, payload))) => {
                    stream.write_all(&ws::pong_frame(&payload))?;
                }
                Ok(Some((0x1, payload))) if payload.as_slice() == b"ping".as_slice() => {
                    stream.write_all(&ws::text_frame(r#"{"type":"pong"}"#))?;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(err)
                    if matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
                {
                    continue;
                }
                Err(_) => break,
            }
        }
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if let Some(slot) = path.strip_prefix("/ws/agent/") {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        return routes::agent::serve_ws(stream, slot, &request.headers, root);
    }

    if let Some(id) = path.strip_prefix("/ws/terminal/") {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        return routes::terminal::serve_ws(stream, id, &request.headers, root);
    }

    if path == "/ws/market" {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        return routes::market::serve_ws(stream, &request.headers);
    }

    if path.starts_with("/api/") {
        let response = routes::dispatch(root, &request.method, &request.target, &request.body);
        write_response(&mut stream, response.status, &response.body)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    write_response(&mut stream, "404 Not Found", r#"{"error":"not_found"}"#)?;
    stream.shutdown(Shutdown::Both).ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_once(token: &str) -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("local addr").port();
        let token = token.to_string();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_connection(stream, &token, Path::new(".")).expect("handle connection");
        });
        (port, handle)
    }

    fn raw_request(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.write_all(request.as_bytes()).expect("write");
        stream.shutdown(Shutdown::Write).ok();
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("read");
        out
    }

    fn raw_request_bytes(port: u16, request: &str) -> Vec<u8> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.write_all(request.as_bytes()).expect("write");
        stream.shutdown(Shutdown::Write).ok();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).expect("read");
        out
    }

    #[test]
    fn health_requires_bearer_and_returns_idle() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
        assert!(response.contains(r#"{"status":"idle"}"#), "{response}");
    }

    #[test]
    fn health_without_token_is_unauthorized() {
        let (port, handle) = spawn_once("test-token");
        let response = raw_request(
            port,
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "{response}");
        assert!(response.contains(r#"{"error":"unauthorized"}"#), "{response}");
    }

    #[test]
    fn unknown_route_is_404_after_auth() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 404 Not Found\r\n"), "{response}");
    }

    #[test]
    fn websocket_events_upgrades_and_sends_hello() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request_bytes(
            port,
            &format!(
                "GET /ws/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 101 Switching Protocols\r\n"), "{text}");
        assert!(
            text.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"),
            "{text}"
        );
        assert!(text.contains(r#"{"type":"hello","status":"idle"}"#), "{text}");
    }

    #[test]
    fn parse_args_accepts_both_forms() {
        let a = parse_args_from(vec!["--port".to_string(), "0".to_string()].into_iter()).expect("args");
        assert_eq!(a, Args { port: 0, parent_pid: None });
        let b = parse_args_from(
            vec![
                "--port=9123".to_string(),
                "--parent-pid=4242".to_string(),
            ]
            .into_iter(),
        )
        .expect("args");
        assert_eq!(b, Args { port: 9123, parent_pid: Some(4242) });
        assert!(parse_args_from(vec!["--wat".to_string()].into_iter()).is_err());
    }

    #[test]
    fn core_crate_is_linked() {
        assert!(lunac_core::mind_embed::DEFAULT_DIM > 0);
    }
}
