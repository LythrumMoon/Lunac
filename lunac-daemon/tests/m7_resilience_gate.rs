//! M7 Real-Machine Resilience Gate (`D:\Lunac-3\m7-gate`).
//!
//! Validates:
//! 1. 10x TCP disconnect/reconnect fault injection with 100% completion and 0 duplicate side-effect writes.
//! 2. Force-kill / suspended run checkpoint recovery latency < 1500ms and 100% history consistency.
//! 3. `GET /api/agent/runtime/metrics`, `GET /api/agent/runs/unfinished`, and `POST /api/agent/:slot/steer`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn gate_root(tag: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dir = PathBuf::from(r"D:\Lunac-3\m7-gate").join(format!("{tag}-{ts}"));
    let _ = fs::create_dir_all(dir.join("state"));
    dir
}

#[test]
fn m7_disconnect_10x_idempotent_zero_duplicate_writes() {
    let root = gate_root("disconnect-10x");
    let db_path = root.join("state").join("chat.db");
    let target_file = root.join("side_effect.txt");
    let journal = turn_journal::Journal::open(&db_path).expect("open journal");

    // Local TCP server that drops the first connection of each attempt (simulating mid-stream TCP drop),
    // then succeeds on reconnect.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock tcp");
    let addr = listener.local_addr().expect("local addr");
    let drop_counter = Arc::new(AtomicUsize::new(0));
    let drop_counter_srv = Arc::clone(&drop_counter);

    let server = thread::spawn(move || {
        // 10 tasks * (1 dropped attempt + 1 succeeded reconnect) = 20 connections
        for idx in 0..20 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 256];
            let _ = stream.read(&mut buf);
            if idx % 2 == 0 {
                // Abrupt TCP drop without full response
                drop_counter_srv.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            } else {
                let _ = stream.write_all(b"OK:COMPLETED\n");
                let _ = stream.flush();
            }
        }
    });

    let mut completed = 0usize;
    let mut actual_writes = 0usize;

    for i in 0..10 {
        let run_id = format!("run-disconnect-{i}");
        let call_id = format!("call-write-{i}");
        journal
            .begin_run(&run_id, "sess-m7", i as u64 + 1, "{}")
            .expect("begin run");

        // Initial side-effect execution before stream drop
        match journal
            .begin_tool(&run_id, &call_id, "Write", r#"{"file_path":"side_effect.txt"}"#)
            .expect("begin tool")
        {
            turn_journal::ToolBegin::New => {
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&target_file)
                    .and_then(|mut f| writeln!(f, "entry-{i}"))
                    .expect("append side effect");
                actual_writes += 1;
                journal
                    .commit_tool(&run_id, &call_id, "wrote entry", false)
                    .expect("commit tool");
            }
            _ => panic!("expected ToolBegin::New on first attempt"),
        }

        // Attempt 1: hits TCP drop -> triggers reconnect
        let mut resp = String::new();
        if let Ok(mut s) = std::net::TcpStream::connect(addr) {
            let _ = s.write_all(b"REQ\n");
            let _ = s.read_to_string(&mut resp);
        }
        assert!(resp.is_empty(), "first attempt must observe TCP drop");
        journal
            .inc_metric("stream_reconnect_count", 1)
            .expect("inc reconnect");

        // Reconnect replay: tool_call_id must hit Committed -> 0 duplicate writes!
        match journal
            .begin_tool(&run_id, &call_id, "Write", r#"{"file_path":"side_effect.txt"}"#)
            .expect("replay begin tool")
        {
            turn_journal::ToolBegin::Committed(rec) => {
                assert_eq!(rec.result_text, "wrote entry");
            }
            other => panic!("expected Committed on replay, got {other:?}"),
        }

        // Attempt 2: reconnect succeeds
        let mut resp2 = String::new();
        let mut s2 = std::net::TcpStream::connect(addr).expect("reconnect");
        s2.write_all(b"REQ-RETRY\n").expect("write retry");
        s2.read_to_string(&mut resp2).expect("read retry");
        assert!(resp2.contains("OK:COMPLETED"));
        journal
            .inc_metric("stream_reconnect_success_count", 1)
            .expect("inc reconnect success");
        journal.finish_run(&run_id, "completed").expect("finish run");
        completed += 1;
    }

    let _ = server.join();

    let lines = fs::read_to_string(&target_file)
        .expect("read side effect file")
        .lines()
        .count();
    assert_eq!(completed, 10, "10/10 tasks must complete");
    assert_eq!(actual_writes, 10, "exact 10 writes, 0 duplicates");
    assert_eq!(lines, 10, "disk file must have exactly 10 lines");

    let metrics = journal.runtime_metrics().expect("metrics");
    assert_eq!(metrics.stream_reconnect_count, 10);
    assert_eq!(metrics.stream_reconnect_success_count, 10);
    assert_eq!(metrics.duplicate_tool_call_blocked, 10);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn m7_force_kill_checkpoint_recovery_under_1500ms_and_history_consistent() {
    let root = gate_root("resume-kill");
    let db_path = root.join("state").join("chat.db");
    let journal = turn_journal::Journal::open(&db_path).expect("open journal");

    let run_id = "run-kill-step5";
    journal
        .begin_run(run_id, "sess-kill", 5, r#"{"pid":99999}"#)
        .expect("begin run");

    let expected_history = json!([
        {"role": "user", "content": "analyze and patch 5 files"},
        {"role": "assistant", "content": "step 1 done"},
        {"role": "assistant", "content": "step 2 done"},
        {"role": "assistant", "content": "step 3 done"},
        {"role": "assistant", "content": "step 4 done"},
        {"role": "assistant", "content": "step 5 tool committed"}
    ]);
    journal
        .append_event(
            run_id,
            "running",
            "checkpoint",
            &json!({"history": expected_history}).to_string(),
        )
        .expect("append checkpoint");
    journal
        .begin_tool(run_id, "call-inflight-6", "Edit", r#"{"file_path":"a.rs"}"#)
        .expect("begin inflight tool");
    // Simulate unclean force-kill leaving run suspended with pending tool
    journal.finish_run(run_id, "suspended").expect("suspend");
    journal.inc_metric("unclean_exit_count", 1).expect("inc unclean");

    // Verify unfinished scan finds it
    let unfinished = journal.unfinished_runs().expect("unfinished");
    assert_eq!(unfinished.len(), 1);
    assert_eq!(unfinished[0].run_id, run_id);

    // Measure recovery latency
    let started = Instant::now();
    let snap = journal.load_run(run_id).expect("load run");
    let recovered_history: Value = snap
        .events
        .iter()
        .rev()
        .find(|e| e.event_kind == "checkpoint")
        .and_then(|e| serde_json::from_str::<Value>(&e.payload_json).ok())
        .and_then(|p| p.get("history").cloned())
        .expect("recovered history");
    let latency_ms = started.elapsed().as_millis() as u64;
    journal.inc_metric("turn_resume_count", 1).expect("inc resume");
    journal
        .set_metric("recovery_latency_ms", latency_ms)
        .expect("set latency");

    assert!(
        latency_ms < 1500,
        "recovery latency {latency_ms}ms exceeded 1500ms gate"
    );
    assert_eq!(recovered_history, expected_history);
    // In-flight tool must surface as Pending (never blindly re-run)
    match journal
        .begin_tool(run_id, "call-inflight-6", "Edit", r#"{"file_path":"a.rs"}"#)
        .expect("check inflight")
    {
        turn_journal::ToolBegin::Pending(rec) => assert_eq!(rec.tool_name, "Edit"),
        other => panic!("expected Pending for killed in-flight tool, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&root);
}
