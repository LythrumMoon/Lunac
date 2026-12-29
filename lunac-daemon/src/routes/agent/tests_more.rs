use super::*;
use super::test_support::*;

/// M7: the resilience metrics route must expose every counter the gate
/// scrapes, and a mid-turn steer must be accepted (and counted) even when
/// the slot is not running, so the daemon can report the attempt.
#[test]
fn runtime_metrics_and_steer_report_m7_fields() {
    let root = temp_root("m7-runtime");
    // Seed a journal with non-default M7 counters to prove the route reads
    // the persisted values rather than only echoing defaults.
    let db_path = root.join("state").join("chat.db");
    let journal = turn_journal::Journal::open(&db_path).expect("open journal");
    journal
        .inc_metric("stream_reconnect_count", 3)
        .expect("inc reconnect");
    journal
        .inc_metric("stream_reconnect_success_count", 2)
        .expect("inc reconnect success");
    journal
        .inc_metric("turn_resume_count", 1)
        .expect("inc resume");
    journal
        .set_metric("recovery_latency_ms", 42)
        .expect("set recovery latency");
    journal
        .inc_metric("duplicate_tool_call_blocked", 4)
        .expect("inc duplicate");
    journal
        .inc_metric("unclean_exit_count", 1)
        .expect("inc unclean");
    drop(journal);

    let response = dispatch(
        &root,
        "GET",
        "runtime/metrics",
        "/api/agent/runtime/metrics",
        b"",
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let metrics: Value = serde_json::from_str(&response.body).expect("metrics JSON");
    assert_eq!(metrics["ok"], true);
    assert_eq!(metrics["stream_reconnect_count"], 3);
    assert_eq!(metrics["stream_reconnect_success_count"], 2);
    assert_eq!(metrics["turn_resume_count"], 1);
    assert_eq!(metrics["recovery_latency_ms"], 42);
    assert_eq!(metrics["duplicate_tool_call_blocked"], 4);
    assert_eq!(metrics["unclean_exit_count"], 1);
    assert_eq!(metrics["mid_turn_steer_count"], 0);
    assert_eq!(metrics["steer_apply_latency_ms"], 0);
    assert_eq!(metrics["unfinished_runs_count"], 0);

    // Steer must succeed (ok:true) and record the metric even though no
    // agent process is attached, so `delivered` is false but counted.
    let steer_body = json!({ "message": "focus on the failing test" }).to_string();
    let steer = dispatch(
        &root,
        "POST",
        "main/steer",
        "/api/agent/main/steer",
        steer_body.as_bytes(),
    );
    assert_eq!(steer.status, "200 OK", "{}", steer.body);
    let steer_json: Value = serde_json::from_str(&steer.body).expect("steer JSON");
    assert_eq!(steer_json["ok"], true);
    assert_eq!(steer_json["slot"], "main");
    assert!(steer_json["steer_apply_latency_ms"].is_u64());

    // The steer counter is now visible through the metrics route.
    let after = dispatch(
        &root,
        "GET",
        "runtime/metrics",
        "/api/agent/runtime/metrics",
        b"",
    );
    let after_json: Value = serde_json::from_str(&after.body).expect("metrics JSON");
    assert_eq!(after_json["mid_turn_steer_count"], 1);

    // An empty steering message is rejected before it can reach a live run.
    let empty = dispatch(
        &root,
        "POST",
        "main/steer",
        "/api/agent/main/steer",
        b"{}",
    );
    assert_eq!(empty.status, "400 Bad Request", "{}", empty.body);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn subagent_spawn_rejects_depth_one() {
    let root = temp_root("subagent-depth");
    let body = json!({
        "parentSessionId": "depth-parent",
        "role": "worker",
        "prompt": "nested spawn must be refused",
        "profile": "coding_worker",
        "depth": 1,
    })
    .to_string();
    let response = dispatch(
        &root,
        "POST",
        "subagents/spawn",
        "/api/agent/subagents/spawn",
        body.as_bytes(),
    );
    assert_eq!(response.status, "400 Bad Request", "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).expect("spawn error JSON");
    assert_eq!(value["ok"], false);
    assert!(
        value["error"]
            .as_str()
            .unwrap_or("")
            .contains("max subagent recursion depth (1) reached"),
        "unexpected error: {}",
        value["error"]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Batch 2 · 需求 2：真实的 `POST /api/chat/history` 落盘路径必须自己记回合双快照，
/// 随后 rewind 才能把文件真还原回去（不再依赖单测手动 `record_turn_snapshot`）。
#[test]
fn history_save_records_snapshot_and_rewind_restores_files() {
    let root = m8_gate_root("history-save-rewind");
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let file = workspace.join("demo.txt");
    let session_id = "history-save-session";
    let now = now_millis();
    let mut messages: Vec<Value> = Vec::new();

    for turn in 1u64..=2 {
        std::fs::write(&file, format!("turn-{turn}\n")).expect("write workspace file");
        messages.push(json!({"role": "user", "content": format!("question {turn}")}));
        messages.push(json!({"role": "assistant", "content": format!("answer {turn}")}));
        let session = json!({
            "id": session_id,
            "title": "history save snapshot",
            "createdAt": now,
            "updatedAt": now_millis(),
            "workspace": workspace.to_string_lossy(),
            "status": "completed",
            // 相对工作区的路径也必须解析到 workspace/demo.txt，而不是数据根。
            "modifiedFiles": ["demo.txt"],
            "messages": messages.clone(),
        });
        let save = dispatch(
            &root,
            "POST",
            "history",
            "/api/chat/history",
            session.to_string().as_bytes(),
        );
        assert_eq!(save.status, "200 OK", "{}", save.body);
        let snapshot = lunac_agent::checkpoint::latest_turn_snapshot(&root, session_id, turn)
            .expect("history_save must record the turn snapshot");
        assert_eq!(snapshot.files.len(), 1);
        assert!(snapshot.files[0].existed);
        assert_eq!(
            std::path::Path::new(&snapshot.files[0].path),
            file.as_path(),
            "relative modifiedFiles must resolve against session workspace"
        );
    }

    // 外部把文件改掉，再回滚到第 1 轮：文件与对话都必须回到 turn 1。
    std::fs::write(&file, "turn-2-follow-up-edit\n").unwrap();
    let rest = format!("session/{session_id}/rewind");
    let target = format!("/api/agent/{rest}");
    let body = json!({"turn": 1, "mode": "both"}).to_string();
    let rewind = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    assert_eq!(rewind.status, "200 OK", "{}", rewind.body);
    let value: Value = serde_json::from_str(&rewind.body).expect("rewind JSON");
    assert_eq!(value["ok"], true);
    assert_eq!(value["filesRestored"], 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "turn-1\n");
    let restored: Value =
        serde_json::from_str(&chat_history::session_json(&root, session_id)).unwrap();
    assert_eq!(chat_history::turn_count(&restored), 1);
    assert_eq!(message_count(&restored), 2);
    let _ = std::fs::remove_dir_all(&root);
}

/// M8 gate experiment 3: three turns editing four files, dry-run preview,
/// rewind(mode=both) to turn 1 (byte-exact + pre-rewind backup + <300 ms),
/// then fork an independent session cloned from turn 1.
#[test]
fn dual_snapshot_rewind_and_fork_restore_files_and_chat() {
    let root = m8_gate_root("rewind-fork");
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let session_id = "m8-rewind-session";
    let files: Vec<PathBuf> = (0..4)
        .map(|index| workspace.join(format!("src-{index}.txt")))
        .collect();
    let mut expected_turn1: Vec<String> = Vec::new();
    let now = now_millis();
    let mut chat = json!({
        "id": session_id,
        "title": "M8 dual snapshot",
        "createdAt": now,
        "updatedAt": now,
        "messages": [],
    });

    for turn in 1u64..=3 {
        let contents: Vec<String> = (0..4)
            .map(|index| format!("turn-{turn}-file-{index}\nsecond-line-{turn}\n"))
            .collect();
        for (file, content) in files.iter().zip(contents.iter()) {
            std::fs::write(file, content).expect("write workspace file");
        }
        if turn == 1 {
            expected_turn1 = contents;
        }
        if let Some(messages) = chat["messages"].as_array_mut() {
            messages.push(json!({"role": "user", "content": format!("turn {turn}")}));
            messages.push(json!({"role": "assistant", "content": format!("answer {turn}")}));
        }
        chat["updatedAt"] = json!(now_millis());
        chat_history::upsert(&root, &chat).expect("seed chat session");
        lunac_agent::checkpoint::record_turn_snapshot(
            &root,
            session_id,
            turn,
            &files,
            Some(&chat),
        )
        .expect("record turn snapshot");
    }

    // dryRun preview: the file list and chat truncation are reported without touching disk.
    let rest = format!("session/{session_id}/rewind");
    let target = format!("/api/agent/{rest}");
    let dry_body = json!({"turn": 1, "mode": "both", "dryRun": true}).to_string();
    let dry = dispatch(&root, "POST", &rest, &target, dry_body.as_bytes());
    assert_eq!(dry.status, "200 OK", "{}", dry.body);
    let dry_value: Value = serde_json::from_str(&dry.body).expect("dry run JSON");
    assert_eq!(dry_value["dryRun"], true);
    assert_eq!(dry_value["changedFiles"], 4);
    assert_eq!(dry_value["files"].as_array().unwrap().len(), 4);
    assert!(dry_value["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|file| file["changed"] == true));
    assert_eq!(dry_value["chat"]["currentTurns"], 3);
    assert_eq!(dry_value["chat"]["targetTurns"], 1);
    assert_eq!(dry_value["chat"]["messagesRemoved"], 4);
    for (index, file) in files.iter().enumerate() {
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            format!("turn-3-file-{index}\nsecond-line-3\n"),
            "dryRun must not mutate files"
        );
    }

    // Real rewind: pre-rewind backup first, then byte-exact restore + chat truncation.
    let body = json!({"turn": 1, "mode": "both"}).to_string();
    let rewind = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    assert_eq!(rewind.status, "200 OK", "{}", rewind.body);
    let rewind_value: Value = serde_json::from_str(&rewind.body).expect("rewind JSON");
    assert_eq!(rewind_value["ok"], true);
    assert_eq!(rewind_value["filesRestored"], 4);
    let restore_ms = rewind_value["rewind_restore_ms"].as_u64().unwrap_or(u64::MAX);
    assert!(restore_ms < 300, "rewind_restore_ms={restore_ms} must be < 300");
    let backup = PathBuf::from(
        rewind_value["preRewindBackup"]
            .as_str()
            .expect("preRewindBackup path"),
    );
    assert!(backup.exists(), "pre-rewind backup must exist: {}", backup.display());

    for (index, file) in files.iter().enumerate() {
        let restored = std::fs::read_to_string(file).unwrap();
        assert_eq!(restored, expected_turn1[index], "file {index} byte-for-byte");
        assert_eq!(
            lunac_agent::checkpoint::file_sha256(file).as_deref(),
            Some(lunac_agent::checkpoint::sha256_bytes(expected_turn1[index].as_bytes()).as_str()),
            "file {index} SHA-256"
        );
    }

    let restored_chat: Value = serde_json::from_str(&chat_history::session_json(&root, session_id))
        .expect("restored chat");
    assert_eq!(chat_history::turn_count(&restored_chat), 1);
    assert_eq!(message_count(&restored_chat), 2);

    let snapshots_dir =
        lunac_agent::checkpoint::snapshot_session_dir(&root, session_id).join("snapshots");
    let has_backup = std::fs::read_dir(&snapshots_dir)
        .unwrap()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("pre-rewind")
        });
    assert!(has_backup, "pre-rewind manifest must be persisted");

    // Fork from turn 1: independent clone of chat + checkpoint state.
    let rest = format!("session/{session_id}/fork");
    let target = format!("/api/agent/{rest}");
    let body = json!({"turn": 1}).to_string();
    let fork = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    assert_eq!(fork.status, "200 OK", "{}", fork.body);
    let fork_value: Value = serde_json::from_str(&fork.body).expect("fork JSON");
    let fork_id = fork_value["sessionId"].as_str().expect("fork session id");
    assert_ne!(fork_id, session_id, "fork must be a distinct session");
    assert_eq!(fork_value["turns"], 1);
    assert_eq!(fork_value["messageCount"], 2);
    assert!(fork_value["checkpointFilesCopied"].as_u64().unwrap_or(0) >= 1);
    let forked: Value = serde_json::from_str(&chat_history::session_json(&root, fork_id))
        .expect("forked chat");
    assert_eq!(forked["id"], fork_id);
    assert_eq!(forked["forkedFrom"], session_id);
    assert_eq!(forked["forkTurn"], 1);
    assert_eq!(chat_history::turn_count(&forked), 1);
    assert!(lunac_agent::checkpoint::latest_turn_snapshot(&root, fork_id, 1).is_ok());

    // Mutating the fork must not touch the source session.
    let mut fork_changed = forked.clone();
    if let Some(messages) = fork_changed["messages"].as_array_mut() {
        messages.push(json!({"role": "user", "content": "fork-only turn"}));
    }
    chat_history::upsert(&root, &fork_changed).expect("mutate fork");
    let source_after: Value = serde_json::from_str(&chat_history::session_json(&root, session_id))
        .expect("source after fork mutation");
    assert_eq!(chat_history::turn_count(&source_after), 1);
    assert_eq!(message_count(&source_after), 2);

    println!(
        "M8 rewind-gate: files={} restore_ms={restore_ms} fork={fork_id} snapshots_copied={}",
        files.len(),
        fork_value["checkpointFilesCopied"].as_u64().unwrap_or(0)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Batch 2 · 需求 2：没有回合文件快照的老会话（历史会话 / 纯问答轮次）也必须能
/// 回滚对话与分支，不再 404「这一轮没有可用的快照」。
#[test]
fn rewind_and_fork_work_without_turn_snapshots() {
    let root = m8_gate_root("no-snapshot-rewind-fork");
    let session_id = "legacy-no-snapshot";
    // 三轮纯问答：一个文件都没改过 ⇒ `record_turn_snapshot` 从未被调用。
    let mut messages: Vec<Value> = Vec::new();
    for turn in 1u64..=3 {
        messages.push(json!({"role": "user", "content": format!("问题 {turn}")}));
        messages.push(json!({"role": "assistant", "content": format!("回答 {turn}")}));
        // `turns` 是回合计数的另一套口径；这里显式带上让 `turn_count` 稳定。
        let chat = json!({
            "id": session_id,
            "title": "legacy",
            "createdAt": 1,
            "updatedAt": now_millis(),
            "messages": messages.clone(),
            "turns": (1..=turn).map(|n| json!({"turn": n})).collect::<Vec<_>>(),
        });
        chat_history::upsert(&root, &chat).expect("seed legacy session");
    }
    assert!(
        lunac_agent::checkpoint::latest_turn_snapshot(&root, session_id, 1).is_err(),
        "前提：这一轮确实没有任何快照"
    );

    // ① `rewind(chat_only)` 不得被缺文件快照挡住。
    let rest = format!("session/{session_id}/rewind");
    let target = format!("/api/agent/{rest}");
    let body = json!({"turn": 1, "mode": "chat_only"}).to_string();
    let rewind = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    assert_eq!(rewind.status, "200 OK", "{}", rewind.body);
    let rewind_value: Value = serde_json::from_str(&rewind.body).expect("rewind JSON");
    assert_eq!(rewind_value["ok"], true);
    assert_eq!(rewind_value["filesRestored"], 0, "没有文件快照就没有文件可还原");
    let after: Value =
        serde_json::from_str(&chat_history::session_json(&root, session_id)).expect("after");
    assert_eq!(chat_history::turn_count(&after), 1, "对话必须截断回第 1 轮");
    assert_eq!(message_count(&after), 2);

    // ② `fork` 同样不 404，基于 chat_history 截断出独立分支会话。
    let rest = format!("session/{session_id}/fork");
    let target = format!("/api/agent/{rest}");
    let body = json!({"turn": 1}).to_string();
    let fork = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    assert_eq!(fork.status, "200 OK", "{}", fork.body);
    let fork_value: Value = serde_json::from_str(&fork.body).expect("fork JSON");
    let fork_id = fork_value["sessionId"].as_str().expect("fork session id");
    assert_ne!(fork_id, session_id);
    assert_eq!(fork_value["turns"], 1);
    let forked: Value = serde_json::from_str(&chat_history::session_json(&root, fork_id))
        .expect("forked chat");
    assert_eq!(forked["forkedFrom"], session_id);
    assert_eq!(chat_history::turn_count(&forked), 1);
    assert_eq!(message_count(&forked), 2);

    // ③ `files_only` 仍然必须 404（没有文件基线就真的没东西可还原）。
    let rest = format!("session/{session_id}/rewind");
    let target = format!("/api/agent/{rest}");
    let body = json!({"turn": 1, "mode": "files_only"}).to_string();
    let files_only = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    assert_eq!(files_only.status, "404 Not Found", "{}", files_only.body);

    let _ = std::fs::remove_dir_all(&root);
}

/// 7.1-A：同一个 slot 换到另一个 session_id 必须被识别为「换会话」（要重启子进程
/// 清空内存 history）；首次绑定、同一会话的后续提问不得误触发重启。
#[test]
fn session_switch_detection_only_fires_on_a_different_bound_session() {
    assert!(!session_switched_slot(None, "new-session"));
    assert!(!session_switched_slot(Some("   "), "new-session"));
    assert!(!session_switched_slot(Some("s1"), "s1"));
    assert!(session_switched_slot(Some("s1"), "s2"));
    // 同一 slot 的新会话：绑定后旧会话的 id 不再被复用。
    let slot = "chat7";
    slot_session_ids().lock().unwrap().remove(slot);
    assert!(bound_session_id(slot).is_none());
    bind_session_id(slot, "session-a");
    assert!(session_switched_slot(bound_session_id(slot).as_deref(), "session-b"));
    slot_session_ids().lock().unwrap().remove(slot);
}

/// 2.7-A：`POST /api/agent/interrupt-active` 必须把 running / waiting_approval
/// 的会话收敛成 interrupted，并把 resumableRun（runId / lastStep / interruptedAt /
/// interruptedPrompt）落到会话 + 返回体里，不再残留任何 live 状态。
#[test]
fn interrupt_active_settles_live_sessions_and_keeps_resumable_run() {
    let root = temp_root("interrupt-active-route");
    // 1) 两个活跃会话（一个 running、一个 waiting_approval）。
    for (id, status) in [("live-running", "running"), ("live-waiting", "waiting_approval")] {
        chat_history::upsert(
            &root,
            &json!({
                "id": id,
                "title": id,
                "createdAt": 1,
                "updatedAt": 1,
                "status": status,
                "messages": [{ "role": "user", "content": "继续处理" }],
            }),
        )
        .expect("seed session");
    }
    // 2) turn_journal 里有一条仍标 running 的 run。
    let db_path = root.join("state").join("chat.db");
    let journal = turn_journal::Journal::open(&db_path).expect("open journal");
    journal
        .begin_run("run-live", "live-running", 2, r#"{"prompt_head":"重建索引"}"#)
        .expect("begin run");
    journal
        .append_event(
            "run-live",
            "running",
            "tool_use",
            r#"{"name":"Grep","text":"index rebuild"}"#,
        )
        .expect("append event");
    drop(journal);

    let response = dispatch(
        &root,
        "POST",
        "interrupt-active",
        "/api/agent/interrupt-active",
        b"{}",
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).expect("interrupt JSON");
    assert_eq!(body["ok"], true);
    let runs = body["interruptedRuns"].as_array().expect("interruptedRuns");
    assert_eq!(runs.len(), 1, "{}", response.body);
    assert_eq!(runs[0]["runId"], "run-live");
    assert_eq!(runs[0]["sessionId"], "live-running");
    assert_eq!(runs[0]["lastStep"], "Grep", "{}", runs[0]);
    assert_eq!(runs[0]["interruptedPrompt"], "重建索引");
    assert!(runs[0]["interruptedAt"].as_u64().unwrap_or(0) > 0);

    // chat.db：没有任何会话还停在 live 状态。
    let listing = listed(&root);
    for session in listing["sessions"].as_array().expect("sessions") {
        let status = session["status"].as_str().unwrap_or("");
        assert!(
            status != "running" && status != "waiting_approval",
            "interrupt-active 后不得残留 live 状态：{session}"
        );
    }
    let interrupted: Value =
        serde_json::from_str(&chat_history::session_json(&root, "live-running")).unwrap();
    assert_eq!(interrupted["status"], "interrupted");
    assert_eq!(interrupted["resumableRun"]["runId"], "run-live");
    assert_eq!(interrupted["resumableRun"]["interruptedPrompt"], "重建索引");
    let waiting: Value =
        serde_json::from_str(&chat_history::session_json(&root, "live-waiting")).unwrap();
    assert_eq!(waiting["status"], "interrupted");

    // turn_journal：run 从 running 翻到 suspended（可恢复）。
    let journal = turn_journal::Journal::open(&db_path).expect("reopen journal");
    assert!(journal.unfinished_runs().unwrap().iter().all(|run| run.state != "running"));

    // 幂等：第二次没有活的 run 可收口。
    let again = dispatch(
        &root,
        "POST",
        "interrupt-active",
        "/api/agent/interrupt-active",
        b"{}",
    );
    let again_json: Value = serde_json::from_str(&again.body).expect("again JSON");
    assert_eq!(again_json["sessionsInterrupted"], 0);
    let _ = std::fs::remove_dir_all(&root);
}

/// 2.3-A：两个并行 slot（chat0 / chat1）交错收尾时，各自的 session 状态严格隔离。
#[test]
fn two_slots_finalizing_interleaved_do_not_touch_each_other() {
    let root = temp_root("two-slot-finalize");
    // chat5 / chat6：专门避开 chat0（另一个单测的战位）与 chat9。
    for slot in ["chat5", "chat6"] {
        slot_session_ids().lock().unwrap().remove(slot);
    }
    let turn = |slot: &str, prompt: &str| {
        let body = json!({ "line": user_line(prompt) }).to_string();
        let rest = format!("{slot}/send");
        let target = format!("/api/agent/{slot}/send");
        let _ = dispatch(&root, "POST", &rest, &target, body.as_bytes());
    };
    turn("chat5", "session A question");
    turn("chat6", "session B question");
    let a = bound_session_id("chat5").expect("chat5 bound");
    let b = bound_session_id("chat6").expect("chat6 bound");
    assert_ne!(a, b, "两个 slot 必须绑定各自独立的 session");

    // chat5 先结束收尾。
    observe_agent_event(&root, "chat5", r#"{"type":"result","subtype":"success"}"#);
    let status_of = |id: &str| -> String {
        let session: Value =
            serde_json::from_str(&chat_history::session_json(&root, id)).unwrap();
        session["status"].as_str().unwrap_or_default().to_string()
    };
    assert_eq!(status_of(&a), "completed");
    assert_eq!(status_of(&b), "running", "chat5 收尾不得把 chat6 标成已完成");

    // chat6 随后收尾，两者互不影响。
    observe_agent_event(&root, "chat6", r#"{"type":"result","subtype":"success"}"#);
    assert_eq!(status_of(&b), "completed");
    assert_eq!(status_of(&a), "completed");
    for slot in ["chat5", "chat6"] {
        slot_session_ids().lock().unwrap().remove(slot);
    }
    let _ = std::fs::remove_dir_all(&root);
}
