// tests_f（自 lib.rs `mod tests` 机械拆出，零逻辑变更）。
use super::*;

/// CMD-051：`Agent` 的三类事件都带齐六件专职字段（`tool_use_id` / `agent_name` /
/// `role` / `reused` / `custom_prompt` / `allowed_tools`），且工具名来自**裁剪后**的
/// 工具集 —— 前端靠它画能力标签，安全靠它证明「白名单只会收窄」。
#[test]
pub fn agent_events_carry_specialist_meta() {
    let resolved = subagent_role::ResolvedSpecialist {
        name: "SQL 迁移审计".into(),
        role: subagent_role::Role::Explore,
        system_prompt: "只报 blocking".into(),
        allowed_tools: vec!["Read".into(), "Grep".into(), "Write".into()],
        reused: true,
    };
    let defs = vec![json!({"name": "Read"}), json!({"name": "Grep"})];
    let meta = agent_event_meta(Some("tu-9"), &resolved, &defs);
    assert_eq!(meta["tool_use_id"], "tu-9");
    assert_eq!(meta["agent_name"], "SQL 迁移审计");
    assert_eq!(meta["role"], "explore");
    assert_eq!(meta["reused"], true);
    assert_eq!(meta["custom_prompt"], "只报 blocking");
    assert_eq!(
        meta["allowed_tools"],
        json!(["Read", "Grep"]),
        "事件里的工具名必须取自裁剪后的集合（Write 不在里面）"
    );

    // 事件合并：四个 subtype 都能挂上同一份字段。
    let ev = with_meta(json!({"type": "system", "subtype": "task_started"}), &meta);
    assert_eq!(ev["agent_name"], "SQL 迁移审计");
    let ev = with_meta(json!({"type": "system", "subtype": "task_progress"}), &meta);
    assert_eq!(ev["subtype"], "task_progress");
    assert_eq!(ev["tool_use_id"], "tu-9");
    let done = task_done_event("task-9", &Err("x".into()), 3, &meta);
    assert_eq!(done["agent_name"], "SQL 迁移审计");
    let bg = background_task_done_event("task-9", &Err("x".into()), 3, false, &meta);
    assert_eq!(bg["reused"], true);
    assert_eq!(bg["background"], true);
    // 没有 `tool_use_id` 时收敛成空串（前端判「挂不上」用同一判据）。
    let bare = agent_event_meta(None, &resolved, &defs);
    assert_eq!(bare["tool_use_id"], "");
}

/// 行为证据 ③（日志部分）：撞墙日志的单一真相源带齐 `task_id`、上限种类与用量
/// （轮数 / token 两条路径共用），使「撞墙必留日志」可被单测钉住。
#[test]
pub fn subagent_wall_note_names_task_limit_and_usage() {
    let rounds =
        subagent_wall_note("task-7", "rounds", MAX_SUBAGENT_ROUNDS as u64, MAX_SUBAGENT_ROUNDS, 123_456);
    assert!(rounds.contains("task-7"), "{rounds}");
    assert!(rounds.contains("rounds"), "要写清撞的是轮数上限: {rounds}");
    assert!(rounds.contains("123456"), "要带已花 token: {rounds}");

    let tokens = subagent_wall_note("task-7", "budget", SUBAGENT_BUDGET_TOKENS, 14, 300_001);
    assert!(tokens.contains("budget"), "要写清撞的是预算: {tokens}");
    assert!(tokens.contains("300001"), "要带已花 token: {tokens}");
    assert!(tokens.contains("14"), "要带触发轮次: {tokens}");
}

/// 2026-11-02：硬收尾必须留下**非空**的 final_text（之前模型只调工具时它是空串，
/// `result.result` 为空 ⇒ 前端没有任何可显示的内容，用户看到「无缘无故停了」）。
#[test]
pub fn hard_stop_reason_is_never_lost() {
    let mut empty = String::new();
    append_hard_stop(&mut empty, "本轮已停止：成本预算用尽。");
    assert_eq!(empty, "本轮已停止：成本预算用尽。");

    let mut with_text = "已经写好的正文".to_string();
    append_hard_stop(&mut with_text, "本轮已停止：工具轮次达到上限。");
    assert!(with_text.starts_with("已经写好的正文"), "不能覆盖已有正文: {with_text}");
    assert!(with_text.contains("工具轮次"), "要追加停止原因: {with_text}");
}

/// CMD-071：`SessionSearch` 的 `tag` / `turn_range` 参数必须真的进入宿主请求，
/// 且 `turn_range` 接受闭区间 / 单轮两种写法、拒绝 0 与倒序。
#[test]
pub fn session_search_params_carry_tag_and_turn_range() {
    let params = session_search_params(&json!({
        "query": "登录流程",
        "tag": "frontend",
        "tags": ["auth", "frontend", ""],
        "turn_range": " 12 - 18 ",
        "session": "2026-11-30",
    }))
    .expect("合法参数必须构造成功");
    assert_eq!(params["query"], "登录流程");
    assert_eq!(params["limit"], SESSION_SEARCH_DEFAULT_LIMIT);
    assert_eq!(params["tags"], json!(["auth", "frontend"]), "tag 必须并入 tags 并去重");
    assert_eq!(params["turn_range"], "12-18");
    assert_eq!(params["session"], "2026-11-30");

    let single = session_search_params(&json!({ "query": "x", "turn_range": "7" }))
        .expect("单轮写法合法");
    assert_eq!(single["turn_range"], "7");

    for bad in ["0", "18-12", "a-b"] {
        assert!(
            session_search_params(&json!({ "query": "x", "turn_range": bad })).is_err(),
            "非法 turn_range 必须报错: {bad}"
        );
    }
    assert!(session_search_params(&json!({ "query": "  " })).is_err(), "query 不能为空");
}

// ── Batch V4-1：In-Turn Thinking Continuity ─────────────────────────────────

#[test]
pub fn thinking_blocks_survive_between_tool_rounds_within_same_turn() {
    let mut history = vec![
        json!({"role":"user","content":[{"type":"text","text":"fix it"}]}),
        json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"plan A","signature":"sig-1"},
            {"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a.rs"}}
        ]}),
        json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":"ok"}
        ]}),
    ];
    assert_eq!(strip_completed_turn_thinking(&mut history), 0);
    assert!(history_has_thinking(&history));
    assert_eq!(history[1]["content"][0]["type"], "thinking");
    assert_eq!(history[1]["content"][0]["thinking"], "plan A");
    assert_eq!(history[1]["content"][0]["signature"], "sig-1");

    history.push(json!({"role":"assistant","content":[
        {"type":"thinking","thinking":"plan B","signature":"sig-2"},
        {"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"b.rs"}}
    ]}));
    assert_eq!(strip_completed_turn_thinking(&mut history), 0);
    assert_eq!(history[3]["content"][0]["thinking"], "plan B");
    assert_eq!(history[3]["content"][0]["signature"], "sig-2");
}

#[test]
pub fn strip_completed_turn_thinking_removes_prior_turns_only() {
    let mut history = vec![
        json!({"role":"user","content":[{"type":"text","text":"turn 1"}]}),
        json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"old thought","signature":"old-sig"},
            {"type":"text","text":"old answer"}
        ]}),
        json!({"role":"user","content":[{"type":"text","text":"turn 2"}]}),
        json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"active thought","signature":"active-sig"},
            {"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a.rs"}}
        ]}),
        json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":"ok"}
        ]}),
        json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"active thought 2","signature":"active-sig-2"},
            {"type":"text","text":"active answer"}
        ]}),
    ];
    let stripped = strip_completed_turn_thinking(&mut history);
    assert_eq!(stripped, 1, "只应剥离已完成轮次的 1 个 thinking 块");
    let prior = history[1]["content"].as_array().unwrap();
    assert!(prior.iter().all(|b| b["type"] != "thinking"));
    assert_eq!(prior[0]["type"], "text");
    assert_eq!(history[3]["content"][0]["type"], "thinking");
    assert_eq!(history[3]["content"][0]["signature"], "active-sig");
    assert_eq!(history[5]["content"][0]["thinking"], "active thought 2");
    assert!(history_has_thinking(&history), "当前活跃轮次的 thinking 必须保留");
}

#[test]
pub fn strip_all_thinking_handles_reasoning_content_and_empty_assistant() {
    let mut history = vec![
        json!({"role":"user","content":"q"}),
        json!({"role":"assistant","content":[{"type":"thinking","thinking":"only thinking"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"answer"}],"reasoning_content":"r"}),
    ];
    let removed = strip_all_thinking_from_history(&mut history);
    assert!(removed >= 2, "thinking 块 + reasoning_content 都要清理: {removed}");
    assert!(!history_has_thinking(&history));
    assert_eq!(history.len(), 2, "清理后变空的 assistant 消息要移除");
    assert_eq!(history[1]["content"][0]["text"], "answer");
    assert!(history[1].get("reasoning_content").is_none());
}

#[test]
pub fn thinking_replay_error_detection_and_endpoint_registry() {
    let ep = "https://thinking-replay-test.invalid/v1";
    assert!(endpoint_thinking_replay_allowed(ep));
    mark_endpoint_no_thinking_replay(ep);
    assert!(!endpoint_thinking_replay_allowed(&format!("{ep}/")));
    assert!(thinking_replay_related_error(
        "messages.3.content: thinking blocks require signature"
    ));
    assert!(thinking_replay_related_error(
        "reasoning_content is not supported in message history"
    ));
    assert!(!thinking_replay_related_error(
        "thinking is not supported for this model"
    ));
}

#[test]
pub fn clean_core_prompt_matches_the_unified_12_primitive_surface() {
    assert_eq!(
        harness::UNIFIED_CORE_TOOL_NAMES,
        [
            "Read", "Write", "Edit", "ApplyPatch", "Glob", "Grep", "PowerShell",
            "WebSearch", "WebFetch", "TodoWrite", "AskUserQuestion", "Remember",
            "MemorySearch", "ToolGateway",
        ]
    );
    let prompt = build_system_prompt(harness::ToolProfile::CleanCore, "", "", "");
    assert!(prompt.contains(
        "Top-level tools (14 primitives): Read, Write, Edit, ApplyPatch, Glob, Grep, \
         PowerShell, WebSearch, WebFetch, TodoWrite, AskUserQuestion, Remember, MemorySearch, ToolGateway."
    ));
    assert!(prompt.contains("ToolGateway(op=\"search\", query=\"...\")"));
    for deferred in [
        "Cmd", "DesktopUi", "ComputerUse", "Screenshot", "OcrImage", "Cron*",
        "Terminal*", "Worktree*", "Pet*", "MCP",
    ] {
        assert!(prompt.contains(deferred), "ToolGateway 检索说明缺 {deferred}");
    }
    for batch_rule in ["400-800", "ApplyPatch", "Edit(edits[])", "PowerShell"] {
        assert!(prompt.contains(batch_rule), "CleanCore 批处理纪律缺 {batch_rule}");
    }
    assert!(
        !prompt.contains("Top-level tools: Read, Write, Edit, ApplyPatch, Grep, Glob, Cmd"),
        "CleanCore 不得再保留旧的 9 工具清单"
    );
}
