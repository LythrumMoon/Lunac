//! `download_hub` 的测试（独立测试文件，保持主模块 ≤ 450 行）。

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use super::*;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lunac-dl-{tag}-{}-{}", now_ms(), next_seq()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_server(payload: Vec<u8>, ranges: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let payload = payload.clone();
            thread::spawn(move || serve(stream, payload, ranges));
        }
    });
    format!("http://{addr}/sample.bin")
}

fn serve(mut stream: TcpStream, payload: Vec<u8>, ranges: bool) {
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    if n == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&buf[..n]).to_string();
    let head_only = request.starts_with("HEAD ");
    let range = request.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        lower.strip_prefix("range:").map(|r| r.trim().to_string())
    });
    let (start, end, partial) = match (ranges, range) {
        (true, Some(spec)) => {
            let raw = spec.trim_start_matches("bytes=");
            let (a, b) = raw.split_once('-').unwrap_or(("0", ""));
            let start: usize = a.parse().unwrap_or(0);
            let end = if b.is_empty() {
                payload.len().saturating_sub(1)
            } else {
                b.parse::<usize>().unwrap_or(payload.len().saturating_sub(1))
            }
            .min(payload.len().saturating_sub(1));
            (start, end, true)
        }
        _ => (0, payload.len().saturating_sub(1), false),
    };
    let body = if partial { &payload[start..=end] } else { &payload[..] };
    let length = if head_only { payload.len() } else { body.len() };
    let status = if partial { "206 Partial Content" } else { "200 OK" };
    let mut headers = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nAccept-Ranges: {}\r\n",
        if ranges { "bytes" } else { "none" }
    );
    if partial {
        headers.push_str(&format!(
            "Content-Range: bytes {start}-{end}/{}\r\n",
            payload.len()
        ));
    }
    headers.push_str("\r\n");
    let _ = stream.write_all(headers.as_bytes());
    if !head_only {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn wait_state(id: &str, expected: &str) -> DownloadEntry {
    for _ in 0..200 {
        if let Some(entry) = list_entries(Path::new(".")).into_iter().find(|e| e.id == id) {
            if entry.state == expected {
                return entry;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("download {id} did not reach {expected}");
}

#[test]
fn ranged_download_writes_exact_bytes() {
    let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let url = spawn_server(payload.clone(), true);
    let root = temp_root("range");
    let id = start_download(&root, &url, Some("sample.bin"), None, "agent").unwrap();
    let entry = wait_state(&id, "completed");
    assert_eq!(entry.total_bytes, payload.len() as u64);
    assert_eq!(entry.received_bytes, payload.len() as u64);
    assert_eq!(fs::read(&entry.save_path).unwrap(), payload);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn falls_back_to_single_stream_without_range_support() {
    let payload = b"single-stream-payload".repeat(1000);
    let url = spawn_server(payload.clone(), false);
    let root = temp_root("single");
    let id = start_download(&root, &url, Some("single.bin"), None, "pet").unwrap();
    let entry = wait_state(&id, "completed");
    assert_eq!(entry.source, "pet");
    assert_eq!(fs::read(&entry.save_path).unwrap(), payload);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn report_external_and_actions_are_reflected_in_list() {
    let root = temp_root("external");
    let entry = report_external(
        "agent",
        "ext-1",
        "a.zip",
        "https://example.com/a.zip",
        4,
        10,
        "downloading",
        None,
    );
    assert_eq!(entry.source, "agent");
    let listed = list_entries(&root);
    assert!(listed.iter().any(|e| e.id == "ext-1" && e.received_bytes == 4));
    action("ext-1", "remove").unwrap();
    assert!(!list_entries(&root).iter().any(|e| e.id == "ext-1"));
    report_external(
        "agent",
        "ext-2",
        "b.zip",
        "https://example.com/b.zip",
        10,
        10,
        "completed",
        None,
    );
    action("", "clear_completed").unwrap();
    assert!(!list_entries(&root).iter().any(|e| e.id == "ext-2"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn cancel_marks_download_cancelled() {
    let payload = vec![7u8; 4096];
    let url = spawn_server(payload, true);
    let root = temp_root("cancel");
    let id = start_download(&root, &url, Some("cancel.bin"), None, "agent").unwrap();
    action(&id, "cancel").unwrap();
    let entry = wait_state(&id, "cancelled");
    assert_eq!(entry.error, None);
    let _ = fs::remove_dir_all(root);
}
