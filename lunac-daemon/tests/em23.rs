//! EM-23 gate: two real agent.exe slots against a local Anthropic-compatible
//! SSE mock. Proves zero crosstalk / zero lost deltas and a live Gen-7 trace.
//!
//! The mock server only speaks the small SSE subset the harness consumes; no
//! network, API key, or user config is touched.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const SLOT_A: &str = "SLOT_A_MARKER";
const SLOT_B: &str = "SLOT_B_MARKER";
const DELTAS: usize = 20;

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "lunac-em23-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn agent_exe() -> PathBuf {
    if let Ok(explicit) = std::env::var("LUNAC_AGENT_EXE") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return path;
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for candidate in [
        manifest.join("../core-agent/target/release/agent.exe"),
        manifest.join("../core-agent/target/debug/agent.exe"),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("agent.exe not built; run cargo build --release --manifest-path core-agent/Cargo.toml");
}

fn write_ai_config(root: &Path, port: u16) {
    let config = json!({
        "provider": "em23-mock",
        "url": format!("http://127.0.0.1:{port}"),
        "key": "em23-local-token",
        "model": "em23-mock-model",
    });
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(
        root.join("config").join("ai.json"),
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();
}

fn handle_connection(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut content_length = 0usize;
    let mut expect_continue = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
        if trimmed.eq_ignore_ascii_case("expect: 100-continue") {
            expect_continue = true;
        }
    }
    if expect_continue {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok();
    }
    let mut body = vec![0u8; content_length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request = String::from_utf8_lossy(&body);
    let marker = if request.contains("PROMPT_SLOT_A") {
        SLOT_A
    } else if request.contains("PROMPT_SLOT_B") {
        SLOT_B
    } else {
        return;
    };

    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        )
        .ok();
    let send = |stream: &mut TcpStream, value: Value| {
        let line = format!("data: {}\n\n", value);
        stream.write_all(line.as_bytes()).ok();
        stream.flush().ok();
    };
    send(
        &mut stream,
        json!({
            "type": "message_start",
            "message": { "usage": { "input_tokens": 11, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 2 } }
        }),
    );
    send(
        &mut stream,
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
    );
    for _ in 0..DELTAS {
        send(
            &mut stream,
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "text_delta", "text": format!("{marker} ") }
            }),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    send(
        &mut stream,
        json!({ "type": "content_block_stop", "index": 0 }),
    );
    send(
        &mut stream,
        json!({
            "type": "message_delta",
            "delta": { "stop_reason": "end_turn" },
            "usage": { "output_tokens": 20 }
        }),
    );
    send(&mut stream, json!({ "type": "message_stop" }));
    stream.flush().ok();
}

fn start_mock_server() -> (u16, Arc<AtomicBool>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock SSE");
    let port = listener.local_addr().unwrap().port();
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&shutdown);
    std::thread::spawn(move || {
        listener.set_nonblocking(true).ok();
        while !flag.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    std::thread::spawn(move || handle_connection(stream));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    (port, shutdown)
}

fn drain_slot(slot: &str, deadline: Instant) -> (String, bool) {
    let mut text = String::new();
    let mut finished = false;
    while Instant::now() < deadline {
        let mut saw = false;
        while let Some(line) = lunac_core::agent::poll_slot(slot) {
            saw = true;
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if value.get("type").and_then(Value::as_str) == Some("stream_event") {
                    let event = &value["event"];
                    if event.get("type").and_then(Value::as_str) == Some("content_block_delta")
                        && event["delta"].get("type").and_then(Value::as_str) == Some("text_delta")
                    {
                        if let Some(delta) = event["delta"].get("text").and_then(Value::as_str) {
                            text.push_str(delta);
                        }
                    }
                }
                if value.get("type").and_then(Value::as_str) == Some("result") {
                    finished = true;
                }
            }
        }
        if finished {
            break;
        }
        if !saw {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    (text, finished)
}

fn run_trace_agent(root: &Path, port: u16, trace: &Path) -> String {
    use std::process::{Command, Stdio};
    let mut child = Command::new(agent_exe())
        .args([
            "--print",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
        ])
        .current_dir(root)
        .env("LUNAC_AGENT_BASE_URL", format!("http://127.0.0.1:{port}"))
        .env("LUNAC_AGENT_TOKEN", "em23-local-token")
        .env("LUNAC_AGENT_MODEL", "em23-mock-model")
        .env("LUNAC_THINKING", "off")
        .env("LUNAC_SESSION_TRACE", trace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn trace agent");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        let line = json!({
            "type": "user",
            "session_id": "",
            "message": { "role": "user", "content": [{ "type": "text", "text": "PROMPT_SLOT_A" }] },
            "parent_tool_use_id": null
        });
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    let stdout = child.stdout.take().expect("stdout");
    let reader = BufReader::new(stdout);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut finished = false;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if serde_json::from_str::<Value>(&line)
            .ok()
            .map(|value| value.get("type").and_then(Value::as_str) == Some("result"))
            .unwrap_or(false)
        {
            finished = true;
        }
        if finished || Instant::now() > deadline {
            break;
        }
    }
    assert!(finished, "trace agent did not finish a turn");
    drop(child.stdin.take());
    let wait_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if Instant::now() > wait_deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::read_to_string(trace).unwrap_or_default()
}

#[test]
fn two_agent_slots_have_no_crosstalk_and_trace_gen7() {
    let root = temp_root("slots");
    let exe = agent_exe();
    std::env::set_var("LUNAC_AGENT_EXE", &exe);
    std::env::remove_var("LUNAC_SESSION_TRACE");

    let (port, shutdown) = start_mock_server();
    write_ai_config(&root, port);

    lunac_core::agent::start_slot(&root, "chat1").expect("start chat1");
    lunac_core::agent::start_slot(&root, "chat2").expect("start chat2");

    for (slot, prompt) in [("chat1", "PROMPT_SLOT_A"), ("chat2", "PROMPT_SLOT_B")] {
        let line = json!({
            "type": "user",
            "session_id": "",
            "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] },
            "parent_tool_use_id": null
        })
        .to_string();
        lunac_core::agent::send_slot(slot, &line).expect("send prompt");
    }

    let deadline = Instant::now() + Duration::from_secs(45);
    let (text_a, finished_a) = drain_slot("chat1", deadline);
    let (text_b, finished_b) = drain_slot("chat2", deadline);

    assert!(finished_a, "chat1 did not finish: {text_a}");
    assert!(finished_b, "chat2 did not finish: {text_b}");
    assert_eq!(
        text_a.matches(SLOT_A).count(),
        DELTAS,
        "chat1 lost deltas: {text_a}"
    );
    assert_eq!(
        text_b.matches(SLOT_B).count(),
        DELTAS,
        "chat2 lost deltas: {text_b}"
    );
    assert!(!text_a.contains(SLOT_B), "chat1 saw chat2 output");
    assert!(!text_b.contains(SLOT_A), "chat2 saw chat1 output");

    lunac_core::agent::stop_slot("chat1");
    lunac_core::agent::stop_slot("chat2");

    // SessionEnded (with the Gen-7 metrics) is only written on a clean stdin
    // EOF; run one direct long-lived agent and close its stdin gracefully.
    let trace = root.join("cache").join("logs").join("harness-trace-gen7.jsonl");
    let raw = run_trace_agent(&root, port, &trace);
    shutdown.store(true, Ordering::SeqCst);
    assert!(
        !raw.is_empty(),
        "harness trace was not created: {}",
        trace.display()
    );
    assert!(
        raw.matches("\"session_ended\"").count() >= 1,
        "expected a session_ended record, got: {raw}"
    );
    for key in [
        "repeat_read_hits",
        "water_hold_peak_ratio",
        "water_hold_by_guard",
        "todo_scrub_count",
    ] {
        assert!(raw.contains(key), "Gen-7 metric missing: {key}");
    }

    let _ = std::fs::remove_dir_all(root);
}
