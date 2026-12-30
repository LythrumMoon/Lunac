use super::*;
use super::test_support::*;

/// Batch 2 / 用量：一帧带 `usage` 的 `result` 必须落进当日账本，且
/// `usage::read_range` 能读出非零请求数、命中率与输出 token。
#[test]
fn result_frame_appends_usage_record_readable_by_read_range() {
    let root = temp_root("usage-result");
    let before = lunac_core::usage::read_range(&root, &[local_today()], 480);
    assert!(before.is_empty(), "空目录应当没有用量");

    observe_agent_event(
        &root,
        "main",
        &json!({
            "type": "result",
            "subtype": "success",
            "session_id": "usage-session",
            "usage": {
                "input_tokens": 400,
                "output_tokens": 250,
                "reasoning_tokens": 128,
                "cache_read_input_tokens": 600,
                "cache_creation_input_tokens": 50,
            },
        })
        .to_string(),
    );

    let today = local_today();
    let days = lunac_core::usage::read_range(&root, &[today.clone()], 480);
    assert_eq!(days.len(), 1, "当日账本应当有一行: {days:?}");
    let day = &days[0];
    assert_eq!(day.date, today);
    assert_eq!(day.turns, 1);
    assert_eq!(day.requests, 1, "一帧 result 记一次请求");
    assert_eq!(day.input, 400);
    assert_eq!(day.output, 250);
    assert_eq!(day.cache_read, 600);
    assert_eq!(day.cache_create, 50);

    // 命中率 = 命中 / (未命中 + 命中 + 写缓存) = 600 / 1050 ≈ 57%。
    let total_input = day.input + day.cache_read + day.cache_create;
    assert!(total_input > 0);
    let hit_percent = day.cache_read * 100 / total_input;
    assert_eq!(hit_percent, 57, "缓存命中率应当非零可算");
    assert_eq!(day.models.len(), 1);
    assert_eq!(day.models[0].model, "", "未配置模型时模型名留空");
    assert_eq!(day.models[0].output, 250);

    // OpenAI 口径：`prompt_tokens` 含缓存，必须减掉避免双计。
    observe_agent_event(
        &root,
        "main",
        &json!({
            "type": "result",
            "usage": {
                "prompt_tokens": 1000,
                "completion_tokens": 30,
                "prompt_tokens_details": { "cached_tokens": 800 },
            },
        })
        .to_string(),
    );
    let days = lunac_core::usage::read_range(&root, &[today.clone()], 480);
    let day = &days[0];
    assert_eq!(day.turns, 2);
    assert_eq!(day.input, 400 + 200, "prompt_tokens 要减去缓存命中部分");
    assert_eq!(day.cache_read, 600 + 800);
    assert_eq!(day.output, 250 + 30);

    // 没带 usage 的 result 不该多记一行。
    observe_agent_event(
        &root,
        "main",
        r#"{"type":"result","subtype":"success"}"#,
    );
    let days = lunac_core::usage::read_range(&root, &[today.clone()], 480);
    assert_eq!(days[0].turns, 2, "无 usage 帧不记账");

    let _ = std::fs::remove_dir_all(&root);
}

/// Batch 2C：`POST /api/agent/side/start` 带 `cwd` / `model` / `provider` 时，
/// 这些值必须被解析并记成该槽位的启动覆盖（前端切模型 + 切工作目录）。
#[test]
fn side_start_remembers_model_provider_and_cwd_override() {
    let root = temp_root("side-override");
    let workdir = root.join("workspace");
    std::fs::create_dir_all(&workdir).unwrap();
    agent::remember_slot_launch_override(agent::SLOT_SIDE, agent::SlotLaunchOverride::default());

    let body = json!({
        "sessionId": "side-override-1",
        "cwd": workdir.display().to_string(),
        "model": "gpt-5",
        "provider": "openai",
    })
    .to_string();
    let response = dispatch(
        &root,
        "POST",
        "side/start",
        "/api/agent/side/start",
        body.as_bytes(),
    );
    // 测试机上没有 agent.exe，所以这里只关心「覆盖已经被记下来」；
    // 启动本身报不报错是另一条链路的事。
    assert!(
        response.status == "200 OK" || response.status == "500 Internal Server Error",
        "unexpected status {}: {}",
        response.status,
        response.body
    );

    assert_eq!(
        agent::slot_launch_override(agent::SLOT_SIDE),
        Some(agent::SlotLaunchOverride {
            model: Some("gpt-5".to_string()),
            provider: Some("openai".to_string()),
            cwd: Some(workdir.display().to_string()),
        })
    );

    // 再发一次只带 model 的请求：合并，不能把 cwd / provider 抹掉。
    let body = json!({ "sessionId": "side-override-1", "model": "deepseek-v4" }).to_string();
    let _ = dispatch(
        &root,
        "POST",
        "side/start",
        "/api/agent/side/start",
        body.as_bytes(),
    );
    let merged = agent::slot_launch_override(agent::SLOT_SIDE).expect("override kept");
    assert_eq!(merged.model.as_deref(), Some("deepseek-v4"));
    assert_eq!(merged.provider.as_deref(), Some("openai"));
    assert_eq!(
        merged.cwd.as_deref(),
        Some(workdir.display().to_string().as_str())
    );

    agent::remember_slot_launch_override(agent::SLOT_SIDE, agent::SlotLaunchOverride::default());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn chat0_send_persists_a_session_that_history_lists_immediately() {
    let root = temp_root("chat0");
    slot_session_ids().lock().unwrap().remove("chat0");
    let prompt = "Refactor daemon chat history";

    let body = json!({ "line": user_line(prompt) }).to_string();
    let response = dispatch(
        &root,
        "POST",
        "chat0/send",
        "/api/agent/chat0/send",
        body.as_bytes(),
    );
    // No agent.exe is running in this test, but the user turn must already
    // be durable when send reports that the slot is not started.
    assert_eq!(response.status, "409 Conflict", "{}", response.body);

    let listing = listed(&root);
    let sessions = listing["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1, "the send must create exactly one row");
    let session = &sessions[0];
    assert_eq!(session["title"], prompt);
    assert_eq!(session["messageCount"], 1);
    assert_eq!(session["status"], "running");
    assert!(session["updatedAt"].as_u64().unwrap_or(0) > 0);
    let id = session["id"].as_str().expect("session id").to_string();

    let saved: Value =
        serde_json::from_str(&chat_history::session_json(&root, &id)).expect("saved session");
    assert_eq!(saved["messages"][0]["role"], "user");
    assert_eq!(saved["messages"][0]["content"], prompt);

    // A second prompt on the same slot extends the bound row instead of
    // creating another session, and keeps the first-prompt title.
    let second = json!({ "line": user_line("Add a regression test") }).to_string();
    let _ = dispatch(
        &root,
        "POST",
        "chat0/send",
        "/api/agent/chat0/send",
        second.as_bytes(),
    );
    let listing = listed(&root);
    let sessions = listing["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], id);
    assert_eq!(sessions[0]["messageCount"], 2);
    assert_eq!(sessions[0]["title"], prompt);

    let saved: Value =
        serde_json::from_str(&chat_history::session_json(&root, &id)).expect("saved session");
    assert_eq!(saved["messages"][1]["content"], "Add a regression test");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn explicit_session_id_and_plain_prompt_are_persisted() {
    let root = temp_root("explicit");
    let body = json!({
        "sessionId": "session-from-electron",
        "prompt": "Plain prompt body without a stream-json line",
    })
    .to_string();
    let response = dispatch(
        &root,
        "POST",
        "main/send",
        "/api/agent/main/send",
        body.as_bytes(),
    );
    assert_eq!(response.status, "409 Conflict", "{}", response.body);

    let listing = listed(&root);
    let sessions = listing["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], "session-from-electron");
    assert_eq!(sessions[0]["title"], "Plain prompt body without a stream-json line");
    assert_eq!(sessions[0]["messageCount"], 1);

    let _ = std::fs::remove_dir_all(&root);
}

/// A finished or stopped turn must not leave `status: "running"` behind.
///
/// The daemon only recognised `result` as the end of a turn, so an agent
/// that finished with `turn_end` / `done` / `error` left the row running and
/// the history sidebar listed a finished conversation as 运行中. A killed
/// agent emits no frame at all, so `POST stop` has to settle the row itself.
///
/// Runs on its own slot: `chat0` is bound by `chat0_send_persists_...` and
/// the binding map is process-wide, so sharing it made that test read this
/// one's session.
#[test]
fn stop_and_terminal_frames_settle_the_stored_status() {
    let root = temp_root("settle");
    let slot = "chat9";
    slot_session_ids().lock().unwrap().remove(slot);
    let body = json!({ "line": user_line("settle the row") }).to_string();
    let send = |root: &Path| {
        let target = format!("/api/agent/{slot}/send");
        let rest = format!("{slot}/send");
        dispatch(root, "POST", &rest, &target, body.as_bytes())
    };
    let _ = send(&root);

    let status_of = |root: &Path| -> String {
        let listing = listed(root);
        listing["sessions"][0]["status"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(status_of(&root), "running", "send marks the row running");

    // Every terminal shape the agent may pick must settle it.
    for line in [
        r#"{"type":"turn_end"}"#,
        r#"{"type":"done"}"#,
        r#"{"type":"error","error":"boom"}"#,
        r#"{"type":"result","subtype":"success"}"#,
        r#"{"type":"agent_stopped"}"#,
    ] {
        let _ = send(&root);
        assert_eq!(status_of(&root), "running");
        observe_agent_event(&root, slot, line);
        assert_eq!(status_of(&root), "completed", "frame {line} must settle the row");
    }

    // A killed agent emits nothing: the stop route must settle it.
    let _ = send(&root);
    assert_eq!(status_of(&root), "running");
    let rest = format!("{slot}/stop");
    let target = format!("/api/agent/{slot}/stop");
    let response = dispatch(&root, "POST", &rest, &target, b"");
    assert_eq!(response.status, "200 OK", "{}", response.body);
    assert_eq!(status_of(&root), "completed", "stop must settle the row");

    slot_session_ids().lock().unwrap().remove(slot);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn slots_lists_fixed_and_known_agent_slots() {
    let root = temp_root("slots");
    let value = slots_listing(&root);
    assert_eq!(value["ok"], true);
    let names = slot_names(&value);
    for fixed in [agent::SLOT_MAIN, agent::SLOT_PET, agent::SLOT_SIDE] {
        assert!(names.iter().any(|name| name == fixed), "missing {fixed}");
    }
    for item in value["slots"].as_array().expect("slots array") {
        assert!(
            item["running"].is_boolean(),
            "running must be a boolean: {}",
            item["running"]
        );
    }

    // Only GET is the slots surface; other methods stay unknown actions.
    let response = dispatch(&root, "POST", "slots", "/api/agent/slots", b"{}");
    assert_eq!(response.status, "404 Not Found", "{}", response.body);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn compact_line_accepts_empty_and_focus_bodies() {
    assert_eq!(
        compact_line(b"").expect("empty body"),
        json!({ "type": "compact" }).to_string()
    );
    assert_eq!(
        compact_line(b"{}").expect("empty object"),
        json!({ "type": "compact" }).to_string()
    );
    // 纯空白 focus 等同于没给：不能把空字符串塞给 core-agent。
    assert_eq!(
        compact_line(br#"{"focus":"   "}"#).expect("blank focus"),
        json!({ "type": "compact" }).to_string()
    );
    assert_eq!(
        compact_line(r#"{"focus":"  todo 列表 "}"#.as_bytes()).expect("focus"),
        json!({ "type": "compact", "focus": "todo 列表" }).to_string()
    );
    assert!(compact_line(b"not json").is_err());
}

/// 控制面字段（`sessionId` / `cwd` / `modelId`）只用于空闲自启与槽位覆盖，
/// 绝不能混进发给 core-agent 的 compact 行里。
#[test]
fn compact_line_ignores_control_plane_fields() {
    let body = json!({
        "sessionId": "sess-42",
        "session_id": "sess-43",
        "cwd": "D:/work",
        "modelId": "heavy-core",
        "model_id": "clean-core",
    })
    .to_string();
    assert_eq!(
        compact_line(body.as_bytes()).expect("sessionId only"),
        json!({ "type": "compact" }).to_string()
    );
    let with_focus = json!({
        "focus": "  待办事项  ",
        "sessionId": "sess-42",
        "cwd": "D:/work",
        "modelId": "heavy-core",
    })
    .to_string();
    assert_eq!(
        compact_line(with_focus.as_bytes()).expect("focus + extra fields"),
        json!({ "type": "compact", "focus": "待办事项" }).to_string()
    );
    // 空白 sessionId 等同于没给：仍是干净的 compact 行。
    assert_eq!(
        compact_line(br#"{"sessionId":"   ","cwd":"  "}"#).expect("blank sessionId"),
        json!({ "type": "compact" }).to_string()
    );
}

#[test]
fn compact_route_reports_idle_status_when_no_live_slot() {
    let root = temp_root("compact");
    // 同进程其它单测可能绑过 chat0：先摘掉，保证「无会话 ⇒ idle」这条断言确定。
    slot_session_ids().lock().unwrap().remove("chat0");
    // F3：没有跑起来的 core-agent 时不再 409 —— 空闲是正常状态，返回
    // 结构化 `status: "idle"`。前端只在上下文面板里就地显示，绝不往对话流
    // 里插一条假的「上下文压缩失败」助手气泡。
    let response = dispatch(
        &root,
        "POST",
        "chat0/compact",
        "/api/agent/chat0/compact",
        r#"{"focus":"最近对话"}"#.as_bytes(),
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).expect("idle JSON");
    assert_eq!(value["ok"], true, "value={value}");
    assert_eq!(value["status"], "idle");
    assert_eq!(value["idle"], true);
    assert_eq!(value["dispatched"], false);
    assert!(value["message"].as_str().is_some_and(|m| !m.is_empty()));

    // 坏 body 先在解析层挡住，不当作「已经发给 agent」。
    let response = dispatch(
        &root,
        "POST",
        "chat0/compact",
        "/api/agent/chat0/compact",
        b"{oops",
    );
    assert_eq!(response.status, "400 Bad Request", "{}", response.body);
    slot_session_ids().lock().unwrap().remove("chat0");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn network_refresh_succeeds_for_a_stopped_slot_and_registers_it() {
    let root = temp_root("refresh");
    let response = dispatch(
        &root,
        "POST",
        "chat0/network-refresh",
        "/api/agent/chat0/network-refresh",
        b"",
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).expect("refresh JSON");
    assert_eq!(value["ok"], true);
    assert_eq!(value["slot"], "chat0");
    assert_eq!(value["refreshed"], true);

    let names = slot_names(&slots_listing(&root));
    assert!(
        names.iter().any(|name| name == "chat0"),
        "network-refresh must register chat0: {names:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn side_and_pet_sends_do_not_pollute_history() {
    let root = temp_root("side-pet");
    for slot in ["side", "pet"] {
        let body = json!({ "line": user_line("transient helper turn") }).to_string();
        let target = format!("/api/agent/{slot}/send");
        let rest = format!("{slot}/send");
        let response = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(response.status, "409 Conflict", "{}", response.body);
    }
    let listing = listed(&root);
    assert_eq!(listing["sessions"].as_array().expect("sessions").len(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn subagent_worktrees_route_reports_empty_slice_and_metrics() {
    let root = temp_root("subagent-worktrees");
    let parent = format!("worktrees-parent-{}", now_millis());
    let target = format!("/api/agent/subagents/worktrees?parentSessionId={parent}");
    let response = dispatch(&root, "GET", "subagents/worktrees", &target, b"");
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).expect("worktrees JSON");
    assert_eq!(value["ok"], true);
    assert!(value["items"].as_array().expect("items array").is_empty());
    // The metrics block reuses `WorktreeMetricsSnapshot` (camelCase keys).
    assert!(value["metrics"]["worktreeCreateMs"].is_u64());
    assert!(value["metrics"]["mergeCleanCount"].is_u64());
    assert!(value["metrics"]["mergeConflictCount"].is_u64());
    assert!(value["metrics"]["orphanWorktreeReclaimed"].is_u64());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn worktree_item_maps_conflicts_and_merge_status() {
    let record = subagent::SubagentRecord {
        child_id: "sub-conflict".to_string(),
        parent_session_id: "parent-conflict".to_string(),
        role: "worker".to_string(),
        profile: subagent::SubagentProfile::CodingWorker,
        workspace_mode: subagent::WorkspaceMode::Worktree,
        pid: 4242,
        state: subagent::SubagentState::Completed,
        started_at_ms: 1,
        finished_at_ms: 2,
        elapsed_ms: 1,
        timeout_secs: 30,
        budget_tokens: 0,
        exit_code: Some(0),
        summary: String::new(),
        error: String::new(),
        worktree_path: "D:/lunac/cache/worktrees/sub-conflict".to_string(),
    };
    let trace = json!({
        "type": "worktree_merge",
        "childId": "sub-conflict",
        "ok": false,
        "appliedFiles": ["src/clean.rs"],
        "conflicts": [{
            "path": "src/lib.rs",
            "reason": "overlapping_edits",
            "baseSha256": "base",
            "oursSha256": "ours",
            "theirsSha256": "theirs"
        }],
        "error": "",
    });
    let item = worktree_item(&record, Some(&trace));
    assert_eq!(item["workspaceMode"], "worktree");
    assert_eq!(item["mergeStatus"], "conflict");
    assert_eq!(item["changedFiles"].as_array().expect("changed").len(), 2);
    assert_eq!(item["conflicts"][0]["path"], "src/lib.rs");
    assert_eq!(item["conflicts"][0]["reason"], "overlapping_edits");
    assert_eq!(item["conflicts"][0]["childId"], "sub-conflict");

    // A clean merge becomes 已合并; an inherit child stays readonly.
    let clean = json!({
        "type": "worktree_merge",
        "childId": "sub-conflict",
        "ok": true,
        "appliedFiles": ["src/clean.rs"],
        "conflicts": [],
        "error": "",
    });
    let merged = worktree_item(&record, Some(&clean));
    assert_eq!(merged["mergeStatus"], "merged");
    assert_eq!(merged["conflicts"].as_array().expect("conflicts").len(), 0);

    let mut readonly = record.clone();
    readonly.workspace_mode = subagent::WorkspaceMode::Inherit;
    readonly.state = subagent::SubagentState::Running;
    let readonly_item = worktree_item(&readonly, None);
    assert_eq!(readonly_item["workspaceMode"], "readonly");
    assert_eq!(readonly_item["mergeStatus"], "readonly");
}

#[test]
fn subagent_worktrees_route_reads_merge_trace_for_a_child() {
    let root = temp_root("worktrees-trace");
    let logs = lunac_core::paths::logs_dir(&root);
    std::fs::create_dir_all(&logs).expect("logs dir");
    let trace = json!({
        "type": "worktree_merge",
        "childId": "sub-child",
        "ok": true,
        "appliedFiles": ["a.txt"],
        "conflicts": [],
        "error": "",
    });
    std::fs::write(
        logs.join("subagent-trace.jsonl"),
        format!("{trace}\n"),
    )
    .expect("write trace");
    // The pure trace reader keeps the newest entry per child id.
    let traces = worktree_merge_trace(&root);
    assert_eq!(traces.len(), 1);
    assert_eq!(traces["sub-child"]["ok"], true);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn subagent_metrics_route_reports_a_parent_slice() {
    let root = temp_root("subagent-metrics");
    let parent = format!("metrics-parent-{}", now_millis());
    let target = format!("/api/agent/subagents/metrics?parentSessionId={parent}");
    let response = dispatch(&root, "GET", "subagents/metrics", &target, b"");
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let value: Value = serde_json::from_str(&response.body).expect("metrics JSON");
    assert_eq!(value["ok"], true);
    assert_eq!(value["metrics"]["activeCount"], 0);
    assert_eq!(value["metrics"]["totalSpawned"], 0);
    assert_eq!(value["metrics"]["completedCount"], 0);
    assert_eq!(value["metrics"]["timeoutCount"], 0);
    assert_eq!(value["metrics"]["killedCount"], 0);
    assert_eq!(value["metrics"]["maxConcurrentObserved"], 0);
    assert!(value["metrics"]["children"]
        .as_array()
        .expect("children array")
        .is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
