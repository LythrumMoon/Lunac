// tests_d（自 lib.rs `mod tests` 机械拆出，零逻辑变更）。
use super::*;

/// 复盘快照（A4）：只认三类块、工具结果有上限、超预算时**从最早处**丢。
#[test]
pub fn review_transcript_trims_from_the_oldest_end() {
    let history = vec![
        json!({ "role": "user", "content": [{ "type": "text", "text": "ANCIENT" }] }),
        json!({ "role": "assistant", "content": [
            { "type": "thinking", "thinking": "不该出现" },
            { "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "x" } },
        ] }),
        json!({ "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t1", "content": "y".repeat(500) },
        ] }),
        json!({ "role": "user", "content": [{ "type": "text", "text": "RECENT" }] }),
    ];
    let full = review_transcript(&history, 10_000);
    assert!(full.contains("ANCIENT") && full.contains("RECENT"), "预算足够时全都要在");
    assert!(full.contains("→ Read("), "工具调用要留一行摘要");
    assert!(!full.contains("不该出现"), "thinking 不进快照");
    assert!(full.contains("y…(truncated)"), "过长的工具结果要截断");
    assert!(full.contains("RECENT") && full.find("ANCIENT").unwrap() < full.find("RECENT").unwrap());

    // 预算压到只放得下最后一行 ⇒ 最早的那条必须被丢掉
    let tiny = review_transcript(&history, 20);
    assert!(tiny.contains("RECENT"), "最近的内容必须保住");
    assert!(!tiny.contains("ANCIENT"), "超预算时从最早处丢");
}

/// 复盘的提示词（A4）：当前记忆进的是**用户消息**（不是系统提示词），
/// 空记忆要显示成占位符而不是空白。
#[test]
pub fn review_prompt_carries_memory_and_limit() {
    let p = review_prompt("user: 聊了点东西", "- 用户偏好中文\n");
    assert!(p.contains("用户偏好中文"));
    assert!(p.contains("user: 聊了点东西"));
    assert!(p.contains(&REVIEW_MAX_ITEMS.to_string()), "要写明最多写几条");
    assert!(p.contains("NOTHING_TO_REMEMBER"), "要给出「什么都不用记」的出口");
    // P0-3（2026-10-27）：空转时**只回计数行**，不许解释 / 复述 / 列步骤 ——
    // 复盘绝大多数轮次都是空转，一句解释就是白花的输出 token。
    assert!(p.contains("no explanation"), "空转出口必须明令禁止解释");
    assert!(REVIEW_SYSTEM.contains("counter line"), "系统提示词同样要写明空转是计数行");
    assert!(
        !REVIEW_SYSTEM.contains("summarising what you saved"),
        "旧的「概括你存了什么」措辞会让空转也写一段正文"
    );
    assert!(review_prompt("x", "   ").contains("(nothing yet)"));
}

/// 复盘工具集（A4）= 从工具池里挑白名单子集。这条测试钉住两件事：
/// ① 白名单**不含**任何能改本机其它东西的工具（`Cmd` / `PowerShell` / `Agent` / MCP）；
/// ② 白名单里的每一件都在 `defs()` 或条件注册里真的存在（写错名字 = 静默少一件）。
#[test]
pub fn review_tool_whitelist_is_read_and_memory_only() {
    for forbidden in ["Cmd", "PowerShell", "WebFetch", "WebSearch", "Agent", "TodoWrite"] {
        assert!(
            !REVIEW_TOOL_WHITELIST.contains(&forbidden),
            "{forbidden} 不该进无人值守的后台复盘"
        );
    }
    // 模拟工具池：内置 + 条件注册的三件
    let mut pool = tools::defs(&[]);
    pool.push(skills::tool_def());
    pool.push(tools::remember_tool());
    pool.push(tools::read_resource_tool());
    let picked: Vec<String> = pool
        .iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str).map(String::from))
        .filter(|n| REVIEW_TOOL_WHITELIST.contains(&n.as_str()))
        .collect();
    // 这个池子里 7 件白名单工具**全在**（内置 5 + 条件注册的 `Skill` / `Remember`）
    assert_eq!(picked.len(), REVIEW_TOOL_WHITELIST.len(), "白名单与工具池对不上：{picked:?}");
    for n in &picked {
        assert!(
            tools::needs_bridge(n) || ["Read", "Glob", "Grep", "Write", "Edit", "Skill"].contains(&n.as_str()),
            "{n} 不在预期的白名单工具里"
        );
    }
    assert!(!picked.contains(&"Agent".to_string()), "防递归");
}

/// 回灌历史的三条规则各测一次。重点在**合并连续同角色**：回退到一条用户消息后
/// 紧接着的新提问会构成两条连续 `user`，不合并就是端点 400（这就是本次要修的场景）。
#[test]
pub fn normalize_history_merges_and_filters() {
    let msgs = vec![
        json!({ "role": "user", "content": "Q1" }),
        json!({ "role": "assistant", "content": "A1" }),
        // 回退到 Q2 后紧接着追问 → 连续两条 user，必须合并成一条
        json!({ "role": "user", "content": "Q2" }),
        json!({ "role": "user", "content": "Q2 追问" }),
        // 认不出的角色 / 空文本都要丢掉
        json!({ "role": "system", "content": "ignored" }),
        json!({ "role": "assistant", "content": "   " }),
    ];
    let out = normalize_history(msgs);
    assert_eq!(out.len(), 3, "user/assistant 交替 + 两条 user 合并");

    // 合并后仍是交替的 role 序列（端点的硬要求）
    let roles: Vec<&str> = out
        .iter()
        .map(|m| m.get("role").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "user"]);

    // 被合并的那条两段文本都在，且都是合法 text block
    let blocks = out[2].get("content").and_then(Value::as_array).unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].get("text").and_then(Value::as_str), Some("Q2"));
    assert_eq!(blocks[1].get("text").and_then(Value::as_str), Some("Q2 追问"));
    assert_eq!(
        blocks[0].get("type").and_then(Value::as_str),
        Some("text"),
        "必须是 type+text 的 block 形状，不能把裸字符串塞进 content 数组"
    );
}

/// 只读漂移判据（2026-12-01）：写文件即清零；6 轮只提示一次；**永不按轮数硬停**。
#[test]
pub fn no_edit_drift_hints_once_and_never_hard_stops() {
    assert!(is_file_edit_tool("Write"));
    assert!(is_file_edit_tool("Edit"));
    assert!(is_file_edit_tool("NotebookEdit"));
    assert!(is_file_edit_tool("ApplyPatch"));
    assert!(!is_file_edit_tool("Read"));
    assert!(!is_file_edit_tool("Grep"));
    assert!(!is_file_edit_tool("TodoWrite"));

    // 写文件立即清零（并允许下一次再次提示）。
    assert_eq!(no_edit_progress(7, true, true), (0, false, NoEditAction::None));

    // 前 5 轮什么都不做；第 6 轮提示一次。
    for n in 0..NO_EDIT_HINT_ROUNDS - 1 {
        let (streak, hint, action) = no_edit_progress(n, false, false);
        assert_eq!(streak, n + 1);
        assert!(!hint);
        assert_eq!(action, NoEditAction::None);
    }
    let (streak, hint, action) =
        no_edit_progress(NO_EDIT_HINT_ROUNDS - 1, false, false);
    assert_eq!(streak, NO_EDIT_HINT_ROUNDS);
    assert!(hint);
    assert_eq!(action, NoEditAction::Hint);

    // 提示过之后不再重复提示（非强提醒轮次）；无论多少轮都不存在硬停。
    for n in [NO_EDIT_HINT_ROUNDS, 11, 12, 100] {
        let (streak, hint, action) = no_edit_progress(n, true, false);
        assert_eq!(streak, n + 1);
        assert!(hint);
        assert_eq!(action, NoEditAction::None, "轮数不能触发硬停");
    }
}

/// CMD-112：只认「真的在翻外部依赖缓存」的调用；读工作区一律不算。
#[test]
pub fn ext_dep_probe_detects_cache_paths_and_ignores_workspace() {
    // 六个只读/执行工具都认（正斜杠写法）。
    for name in EXT_DEP_PROBE_TOOLS {
        assert!(
            is_ext_dep_probe(
                name,
                &json!({ "command": "Select-String -Path C:/Users/me/.cargo/registry/src/*/windows/lib.rs" })
            ),
            "`{name}` 在翻 .cargo/registry 时必须命中"
        );
    }
    // 每个标记单独都能命中（正斜杠与反斜杠写法都要走通）。
    for marker in EXT_DEP_MARKERS {
        let path = format!("C:/work/{marker}/some_file.rs");
        assert!(
            is_ext_dep_probe("Grep", &json!({ "path": path })),
            "标记 {marker} 必须命中"
        );
    }
    // 真实 Windows 路径：`Value::to_string()` 会把反斜杠转义成 `\\`，仍须命中。
    assert!(is_ext_dep_probe(
        "Read",
        &json!({ "file_path": r"C:\Users\me\.cargo\registry\src\windows-0.58.0\src\lib.rs" })
    ));
    assert!(is_ext_dep_probe(
        "PowerShell",
        &json!({ "command": r"Get-ChildItem -Recurse $env:USERPROFILE\.cargo\registry\src" })
    ));
    // 只读外层字段也能命中（pattern 字段单独指向缓存）。
    assert!(is_ext_dep_probe(
        "Grep",
        &json!({ "pattern": "pub fn", "path": "D:/proj/node_modules/.bin" })
    ));

    // 非读取类工具即使参数里出现缓存路径也不算「探缓存」。
    for name in ["Edit", "ApplyPatch", "Write", "TodoWrite", "TaskPhase"] {
        assert!(
            !is_ext_dep_probe(name, &json!({ "path": ".cargo/registry/src/x.rs" })),
            "`{name}` 不该被当成依赖缓存探测"
        );
    }
    // 工作区路径 / 普通关键词不算。
    assert!(!is_ext_dep_probe(
        "Read",
        &json!({ "file_path": "D:/cc/lunac-master/core-agent/src/main.rs" })
    ));
    assert!(!is_ext_dep_probe(
        "Grep",
        &json!({ "pattern": "registry", "path": "D:/cc/lunac-master/core-agent/src" })
    ));
    assert!(!is_ext_dep_probe("Grep", &json!({ "pattern": "cargo" })));
}

/// CMD-117（Option C）：第 3 轮软提示、第 6 轮强提醒、第 10 轮起每 6 轮（10/16/22…）
/// 交还控制权；写文件或没碰缓存立即清零。
#[test]
pub fn ext_dep_probe_progress_hints_at_3_and_strong_at_6_10_resets_on_edit() {
    // 没碰缓存 / 本轮写了工作区文件 ⇒ 清零。
    assert_eq!(
        ext_dep_probe_progress(5, false, false),
        (0, ExtDepAction::None)
    );
    assert_eq!(
        ext_dep_probe_progress(5, true, true),
        (0, ExtDepAction::None)
    );

    // 第 1、2 轮静默。
    for streak in [0usize, 1] {
        assert_eq!(
            ext_dep_probe_progress(streak, false, true),
            (streak + 1, ExtDepAction::None),
            "第 {} 轮不该提醒",
            streak + 1
        );
    }
    // 第 3 轮：软提示。
    assert_eq!(
        ext_dep_probe_progress(2, false, true),
        (3, ExtDepAction::Hint)
    );
    // 4、5 轮静默；第 6 轮强提醒。
    for streak in [3usize, 4] {
        assert_eq!(
            ext_dep_probe_progress(streak, false, true),
            (streak + 1, ExtDepAction::None),
            "第 {} 轮不该提醒",
            streak + 1
        );
    }
    assert_eq!(
        ext_dep_probe_progress(5, false, true),
        (6, ExtDepAction::Strong)
    );
    // 7、8、9 轮静默（强提醒已发过，交还控制权还没到点）。
    for streak in [6usize, 7, 8] {
        assert_eq!(
            ext_dep_probe_progress(streak, false, true),
            (streak + 1, ExtDepAction::None),
            "第 {} 轮不该提醒",
            streak + 1
        );
    }
    // 第 10 轮：交还控制权。
    assert_eq!(
        ext_dep_probe_progress(9, false, true),
        (10, ExtDepAction::Handback)
    );
    // 之后每 6 轮一次：16 / 22；中间的轮次静默。
    for start in [16usize, 22] {
        assert_eq!(
            ext_dep_probe_progress(start - 1, false, true),
            (start, ExtDepAction::Handback),
            "第 {start} 轮必须再交还一次控制权"
        );
        for skip in 1..EXT_DEP_HANDBACK_EVERY {
            let round = start + skip;
            assert_eq!(
                ext_dep_probe_progress(round - 1, false, true),
                (round, ExtDepAction::None),
                "第 {round} 轮不该提醒"
            );
        }
    }
    // 无论多少轮都不存在硬停（只有 `Hint` / `Strong` / `Handback`）。
    for streak in [30usize, 100, 500] {
        let (_, action) = ext_dep_probe_progress(streak, false, true);
        assert!(
            matches!(
                action,
                ExtDepAction::None | ExtDepAction::Hint | ExtDepAction::Strong
            ) || matches!(action, ExtDepAction::Handback),
            "第 {} 轮只能是静默 / 提示 / 交还控制权",
            streak + 1
        );
    }
    // 中途写一次文件 ⇒ 从 0 重新计。
    assert_eq!(
        ext_dep_probe_progress(EXT_DEP_HANDBACK_ROUNDS + 2, true, true),
        (0, ExtDepAction::None)
    );

    // 文案钉住：必须指向缓存目录、要求先 Grep 工作区、占位符替换干净。
    let hint = EXT_DEP_HINT.replace("{rounds}", "3");
    assert!(hint.contains("Grep"));
    assert!(hint.contains("cargo check"));
    assert!(hint.contains("已连续 3 轮"), "轮数必须写进提示：{hint}");
    assert!(!hint.contains("{rounds}"), "占位符必须被替换干净");
    let strong = EXT_DEP_STRONG_HINT.replace("{rounds}", "6");
    assert!(strong.contains(".cargo/registry"));
    assert!(strong.contains(".pub-cache"));
    assert!(strong.contains("node_modules"));
    assert!(strong.contains("已连续 6 轮"));
    assert!(!strong.contains("{rounds}"), "占位符必须被替换干净");
    // 交还控制权文案：要求停手、写清卡点、给出可选下一步，且轮数替换干净。
    let handback = EXT_DEP_HANDBACK_HINT.replace("{rounds}", "10");
    assert!(handback.contains("10 consecutive rounds"), "轮数必须写进提示：{handback}");
    assert!(handback.contains("hand control back"));
    assert!(handback.contains("next-step choices"));
    assert!(!handback.contains("{rounds}"), "占位符必须被替换干净");
}

/// CMD-104（S-3）：第 10 轮强收敛提醒，之后每 6 轮（16/22/28…）再来一次；
/// 一写文件立即复位到 0。同样**没有硬停**。
#[test]
pub fn read_only_convergence_strong_hint_fires_at_10_then_every_6() {
    // 第 6 轮仍是软提示（不是强提醒）。
    assert_eq!(
        no_edit_progress(NO_EDIT_HINT_ROUNDS - 1, false, false),
        (NO_EDIT_HINT_ROUNDS, true, NoEditAction::Hint)
    );
    // 7 / 8 / 9 轮什么都不发（软提示已发过，强提醒还没到点）。
    for streak in NO_EDIT_HINT_ROUNDS..NO_EDIT_STRONG_ROUNDS - 1 {
        let (_, hint, action) = no_edit_progress(streak, true, false);
        assert!(hint);
        assert_eq!(
            action,
            NoEditAction::None,
            "第 {} 轮不该提醒",
            streak + 1
        );
    }
    // 第 10 轮：强收敛提醒。
    assert_eq!(
        no_edit_progress(NO_EDIT_STRONG_ROUNDS - 1, true, false),
        (NO_EDIT_STRONG_ROUNDS, true, NoEditAction::Strong)
    );
    // 之后每 6 轮一次：16 / 22 / 28；中间的轮次静默。
    for start in [16usize, 22, 28] {
        assert_eq!(
            no_edit_progress(start - 1, true, false),
            (start, true, NoEditAction::Strong),
            "第 {start} 轮必须再发强提醒"
        );
        for skip in 1..NO_EDIT_STRONG_EVERY {
            let round = start + skip;
            let (_, _, action) = no_edit_progress(round - 1, true, false);
            assert_eq!(action, NoEditAction::None, "第 {round} 轮不该提醒");
        }
    }
    // 写文件 ⇒ 立即清零，软/强提示都可以从头重来。
    assert_eq!(
        no_edit_progress(NO_EDIT_STRONG_ROUNDS + 3, true, true),
        (0, false, NoEditAction::None)
    );
    assert_eq!(
        no_edit_progress(0, false, false),
        (1, false, NoEditAction::None)
    );
    // 文案钉住：必须硬要求「立刻落盘第一处改动」，且占位符替换干净。
    let text = NO_EDIT_STRONG_HINT.replace("{rounds}", "10");
    assert!(text.contains("已连续 10 轮只读探索"));
    assert!(text.contains("ApplyPatch"));
    assert!(text.contains("Edit"));
    assert!(!text.contains("{rounds}"), "占位符必须被替换干净");
}

/// CMD-117（Option C）：高轮次只读漂移（≥ 22 轮）升级为「交还控制权 / 立即动手」，
/// 10 / 16 轮仍是原强提醒；判据本身不变 —— **绝不按轮数硬停**。
#[test]
pub fn no_edit_drift_handback_text_kicks_in_at_22_rounds() {
    assert_eq!(NO_EDIT_HANDBACK_ROUNDS, 22);
    // 10 / 16 轮仍是原来的强收敛提醒（既有契约不变）。
    for round in [10usize, 16] {
        assert_eq!(
            no_edit_strong_hint(round),
            NO_EDIT_STRONG_HINT,
            "第 {round} 轮必须沿用原强提醒"
        );
    }
    // 22 轮起换成交还控制权 / 立即动手。
    for round in [22usize, 28, 100] {
        assert_eq!(
            no_edit_strong_hint(round),
            NO_EDIT_HANDBACK_HINT,
            "第 {round} 轮必须升级为交还控制权文案"
        );
    }
    // 判据本身没变：第 22 轮仍然只是 `Strong`（不是 Stop）。
    assert_eq!(
        no_edit_progress(NO_EDIT_HANDBACK_ROUNDS - 1, true, false),
        (NO_EDIT_HANDBACK_ROUNDS, true, NoEditAction::Strong)
    );
    // 文案钉住：停止扩展搜索 / 立即改文件 / 缺信息就提问交还控制权 / 禁止只读空转。
    let text = NO_EDIT_HANDBACK_HINT.replace("{rounds}", "22");
    assert!(text.contains("已连续 22 轮只读探索"), "{text}");
    assert!(text.contains("停止继续扩展搜索"), "{text}");
    assert!(text.contains("Edit") && text.contains("ApplyPatch"), "{text}");
    assert!(text.contains("交还控制权"), "{text}");
    assert!(text.contains("提问"), "{text}");
    assert!(text.contains("只读空转"), "{text}");
    assert!(!text.contains("{rounds}"), "占位符必须被替换干净");
}

/// CMD-069：thinking 只进 `display`，绝不作为 assistant 文本块回灌 history
/// （那会让模型模仿 `[reasoning digest ...]` 标记，把英文内心独白吐进回复）。
/// 这里钉住系统提示词里的硬规则，防止文案被改弱。
#[test]
pub fn system_prompt_forbids_reasoning_digest_leak() {
    let prompt = build_system_prompt(harness::ToolProfile::DesktopFull, "", "", "");
    assert!(
        prompt.contains("must strictly match the language of the user's latest message"),
        "用户语言一致性硬规则丢了"
    );
    assert!(
        prompt.contains("[reasoning digest ...]"),
        "禁止泄露思考标记的规则丢了"
    );
    assert!(
        prompt.contains("kind: \"app\""),
        "Preview app 指引丢了"
    );
}

/// 进展判据：新文件/新参数 = 有进展；同一组参数重复 = 无进展；非证据工具不计。
#[test]
pub fn progress_round_counts_only_new_evidence() {
    let mut seen = std::collections::HashSet::new();
    let call = |name: &str, path: &str| {
        (format!("id-{name}"), name.to_string(), json!({ "file_path": path }))
    };
    assert_eq!(
        progress_round(&mut seen, &[call("Read", "a.rs")], false),
        Some((1, 0))
    );
    assert_eq!(
        progress_round(&mut seen, &[call("Read", "a.rs")], false),
        Some((0, 1)),
        "同一参数重复读 = 没有新证据"
    );
    assert_eq!(
        progress_round(&mut seen, &[call("Read", "b.rs")], false),
        Some((1, 0)),
        "新文件 = 有新证据"
    );
    assert_eq!(
        progress_round(
            &mut seen,
            &[call("Read", "b.rs"), call("Read", "b.rs")],
            false
        ),
        Some((0, 2)),
        "一轮里重复两次也只算重复证据"
    );
    assert_eq!(
        progress_round(&mut seen, &[("t".into(), "TodoWrite".into(), json!({}))], false),
        None,
        "非证据工具不计数"
    );
    assert_eq!(
        progress_round(&mut seen, &[call("Read", "c.rs")], true),
        None,
        "写操作轮不计数"
    );
}

/// 卡住判据（2026-10-01）：**同工具 + 同指纹**才判；差一个字都不算。
#[test]
pub fn stuck_needs_same_tool_and_same_fingerprint() {        let w = |items: &[(&str, &str)]| -> std::collections::VecDeque<(String, String)> {
        items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    };
    // 不够长 ⇒ 不判（前几轮本来就没有「重复」可言）
    assert!(!is_stuck(&w(&[("Read", "x"), ("Read", "x"), ("Read", "x")])));
    // 四条同工具同指纹 ⇒ 卡住
    assert!(is_stuck(&w(&[("Read", "x"), ("Read", "x"), ("Read", "x"), ("Read", "x")])));
    // 工具名不同 ⇒ 模型在换手段，不判
    assert!(!is_stuck(&w(&[("Read", "x"), ("Grep", "x"), ("Read", "x"), ("Read", "x")])));
    // 结果不同 ⇒ 在读不同的东西，不判（「连读 4 个文件」就是这个形态，绝不能误伤）
    assert!(!is_stuck(&w(&[("Read", "a"), ("Read", "b"), ("Read", "c"), ("Read", "d")])));

    // 指纹取**头部去空白**：不同文件的开头就不同 ⇒ 不会被误判成同一次调用；
    // 而同一份结果的空白差异不该造成两副面孔（落盘/trim 的差别是噪音）
    let fp_a = result_fingerprint(&["/a/b.rs\nline1\nline2".to_string()]);
    let fp_b = result_fingerprint(&["/a/c.rs\nline1\nline2".to_string()]);
    let fp_c = result_fingerprint(&["  /a/b.rs  \n line1 \nline2 ".to_string()]);
    assert_ne!(fp_a, fp_b);
    assert_eq!(fp_a, fp_c);
}

/// 提示的落点（2026-10-01）：**拼进最后一条 `tool_result` 的文本内部** ——
/// 消息条数与内容块数量都不能变（2026-09-20 单变量实测钉死的形态）。
#[test]
pub fn hint_is_appended_inside_the_last_tool_result() {
    let mut history = vec![
        json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
        json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":"OLD"}
        ]}),
    ];
    let before = history.len();
    assert!(append_hint_to_last_tool_result(&mut history, "HINT"));
    assert_eq!(history.len(), before, "不许新增消息");
    let blocks = history[1]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 1, "不许新增内容块");
    assert_eq!(blocks[0]["type"].as_str(), Some("tool_result"), "块类型不许变");
    assert_eq!(blocks[0]["content"].as_str(), Some("OLD\n\nHINT"));

    // 末尾不是工具消息 ⇒ 拼不上。调用方据此**不置**「已提示」，
    // 否则那句提示永远发不出去（而状态位已经消耗掉了）。
    let mut plain = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
    assert!(!append_hint_to_last_tool_result(&mut plain, "HINT"));
}

/// 「预算撞顶不中止」的闸门判据（2026-10-09）：**只有清单里还有 `pending` /
/// `in_progress` 才放宽**（见 `budget_extension_allowed`）。钉住四条，
/// 最后一条最要紧 —— 没有计划时必须**保守**，不能把普通问答也变成无底洞。
#[test]
pub fn budget_gate_opens_only_when_the_plan_is_unfinished() {
    let mk = |status: &str| {
        json!({"role":"assistant","content":[{
            "type":"tool_use","id":"t","name":"TodoWrite",
            "input":{"todos":[{"content":"做完这个","status":status,"activeForm":"做"}]}
        }]})
    };
    assert!(todo_has_unfinished(&[mk("pending")]), "pending ⇒ 计划未完成");
    assert!(todo_has_unfinished(&[mk("in_progress")]), "in_progress ⇒ 计划未完成");
    assert!(!todo_has_unfinished(&[mk("completed")]), "全 completed ⇒ 计划已完成");
    assert!(!todo_has_unfinished(&[]), "没有清单 ⇒ 不放宽（保守）");
}

/// 任务级预算（S2 第一刀，2026-10-22）：钉住「跨提问累计」「0 = 关闭」「坏值退回关闭」
/// 三条 —— 任何一条被改坏，都会让用户的环境变量变成「悄悄掐死长任务」。
#[test]
pub fn task_budget_accumulates_across_turns_and_is_off_by_default() {
    // 0 = 关闭：记录多少都不算撞顶（旧行为逐字节不变）。
    let mut off = TaskBudget::new(0);
    off.record(10_000_000);
    assert!(!off.over(), "limit=0 必须等同于「没有这条闸门」");

    // 跨提问累计：两笔分别来自不同提问，加在一起才撞顶。
    let mut on = TaskBudget::new(1_000);
    on.record(600);
    assert!(!on.over(), "单笔未到上限不撞顶");
    on.record(400);
    assert!(on.over(), "跨提问累计到上限即撞顶");
    on.record(1);
    assert!(on.over(), "撞顶后保持（不会因为再记一笔而回落）");

    // 饱和：异常大的数值不 panic、不回绕。
    let mut sat = TaskBudget::new(1);
    sat.record(u64::MAX);
    sat.record(u64::MAX);
    assert!(sat.over());
}

#[test]
pub fn task_budget_env_parsing_falls_back_to_off() {
    assert_eq!(parse_task_budget(None), 0, "未设置 ⇒ 关闭");
    assert_eq!(parse_task_budget(Some("  ")), 0, "空值 ⇒ 关闭");
    assert_eq!(parse_task_budget(Some("abc")), 0, "坏值 ⇒ 关闭（不掐长任务）");
    assert_eq!(parse_task_budget(Some(" 250000 ")), 250_000, "合法值去空白");
}

/// 没有未完成计划时：任务级撞顶一票否决、续命次数用满即停（旧语义）。
#[test]
pub fn task_budget_over_disables_extensions_without_plan() {
    assert!(
        budget_extension_allowed(true, false, 0, 6, false, false),
        "正常：压动了且还有额度"
    );
    assert!(
        !budget_extension_allowed(true, false, 0, 6, true, false),
        "任务级撞顶后即使压动了也不续命"
    );
    assert!(
        !budget_extension_allowed(false, false, 0, 6, false, false),
        "压不动不续命"
    );
    assert!(
        !budget_extension_allowed(true, false, 6, 6, false, false),
        "额度用满不续命"
    );
}

/// 2026-11-03 用户口径：**计划未完成 ⇒ 预算不终止** ——
/// 任务级撞顶、续命次数用满都不再否决，只看上下文是否还能安全继续。
#[test]
pub fn unfinished_plan_ignores_budget_caps_but_respects_context() {
    assert!(
        budget_extension_allowed(true, false, 99, 6, true, true),
        "计划未完成：压动了就继续，忽略次数与任务级预算"
    );
    assert!(
        budget_extension_allowed(false, true, 99, 2, true, true),
        "计划未完成：上下文宽裕就继续"
    );
    assert!(
        !budget_extension_allowed(false, false, 0, 6, false, true),
        "压不动且上下文不宽裕 ⇒ 仍要收口（否则会 400）"
    );
}

/// 2026-11-02：上下文仍宽裕时，**不压缩也必须能续命** —— 这正是把「续命」与
/// 「强制压缩」解耦的判据。否则又退化成「一撞预算就丢 31–55 条消息」。
#[test]
pub fn roomy_context_allows_extension_without_compaction() {
    assert!(
        budget_extension_allowed(false, true, 0, 2, false, false),
        "上下文宽裕：不压缩也续命"
    );
    assert!(
        !budget_extension_allowed(false, true, 0, 2, true, false),
        "任务级撞顶仍然一票否决（无计划时）"
    );
    assert!(
        !budget_extension_allowed(false, true, 2, 2, false, false),
        "次数用满仍然不续命（无计划时）"
    );
}

/// 预算压缩的三条否决理由：本轮已压过 / 上下文宽裕 / 本问额度用满。
/// （轮距规则只在额度 > 1 时才生效；当前 `MAX_BUDGET_COMPACTS_PER_TURN = 1`，
/// 它作为把上限调大时的护栏保留。）
#[test]
pub fn budget_compaction_is_throttled_and_skipped_when_roomy() {
    assert!(should_budget_compact(false, false, 0, 0), "首次且上下文紧张 ⇒ 压");
    assert!(!should_budget_compact(true, false, 0, 0), "本轮已压过 ⇒ 不再压");
    assert!(!should_budget_compact(false, true, 0, 0), "上下文宽裕 ⇒ 不压");
    assert!(
        !should_budget_compact(false, false, MAX_BUDGET_COMPACTS_PER_TURN, 99),
        "本问额度用满 ⇒ 不压"
    );
}

/// 预算计点：缓存命中按 `CACHE_READ_PRICE_PCT`（当前 2%）折算，账面用量不变。
#[test]
pub fn cache_read_tokens_are_discounted_in_budget_points() {
    assert_eq!(budget_points(1000, 0, 0), 1000, "未命中全额");
    assert_eq!(
        budget_points(0, 1000, 0),
        1000 * CACHE_READ_PRICE_PCT / 100,
        "命中按权重折算"
    );
    assert_eq!(budget_points(100, 50, 10), 111, "in+create 全额，read 折算");
    assert_eq!(budget_points(0, 9, 0), 0, "不足一个折算单位时为 0（整数除）");
}

// ── 摘要式压缩（backlog §8.2）─────────────────────────────────────

/// 测试用的 `Cfg`。端点指向一个必然连不上的本机端口 —— 只用于「**不该发请求**」的断言：
/// 万一哪天守卫被改坏、请求真发出去了，用例会因连接失败而变红，而不是悄悄通过。
pub fn cfg_for_tests() -> Cfg {
    cfg_pointing_at("http://127.0.0.1:1/v1/messages")
}

/// 测试用的 `Cfg`（客户端走 `build_http_client`，与生产同一个构造口 ——
/// 回环 stub 因此同样 `.no_proxy()`，不会因为本机开了系统代理而红）。
pub fn cfg_pointing_at(endpoint: &str) -> Cfg {
    Cfg {
        client: build_http_client(endpoint, 5, 5).expect("build test client"),
        endpoint: endpoint.to_string(),
        // 单测路径一律走默认（Anthropic）—— 与生产默认值一致，逐字节不变。
        protocol: protocol::ApiProtocol::AnthropicMessages,
        token: "test".to_string(),
        extra_headers: Vec::new(),
        model: "test-model".to_string(),
        thinking: Cell::new(Thinking::Disabled),
        last_input: Cell::new(0),
        last_compact: Cell::new(0),
        sub: Arc::new(SubagentUsage::default()),
        review: Arc::new(SubagentUsage::default()),
    }
}

/// 回环端点必须被认出（否则 Windows 系统代理会把本机请求接走），远端名字不能被误认。
///
/// `https://localhost.example.com/v1` 是关键反例：前缀是 `localhost` 但它是真远端，
/// 误判成回环会让用户配的企业代理在这条域名上失效。
#[test]
pub fn is_loopback_url_detects_local_hosts_and_ignores_remote() {
    for local in [
        "http://127.0.0.1:8080/v1/messages",
        "http://localhost:11434/anthropic",
        "http://[::1]:8000",
    ] {
        assert!(is_loopback_url(local), "应当判为回环：{local}");
    }
    for remote in [
        "https://api.deepseek.com/anthropic",
        "https://localhost.example.com/v1",
    ] {
        assert!(!is_loopback_url(remote), "不该判为回环：{remote}");
    }
}

#[test]
pub fn is_transient_error_covers_network_eof_tls_dns_timeout_and_http_5xx() {
    for msg in [
        "Network connection lost",
        "connection reset by peer",
        "unexpected eof while reading",
        "tls handshake failed",
        "dns error: failed to lookup address",
        "operation timed out",
        "HTTP 429 Too Many Requests",
        "HTTP 500 Internal Server Error",
        "HTTP 502 Bad Gateway",
        "HTTP 503 Service Unavailable",
        "HTTP 504 Gateway Timeout",
    ] {
        assert!(is_transient_error(msg), "{msg} 应判为可重试瞬时错误");
    }
    assert!(!is_transient_error("HTTP 401 Unauthorized"));
    assert!(!is_transient_error("invalid request parameter"));
}

#[test]
pub fn retries_only_transient_statuses() {
    // 限流与服务端故障才重试（529 是部分兼容端点表示「过载」的写法）
    for code in [429u16, 500, 502, 503, 504, 529, 599] {
        assert!(retryable_status(code), "{code} 应当重试");
    }
    // 4xx（除 429）重试也不会变：鉴权/参数错、以及专门分支处理的 400
    for code in [400u16, 401, 403, 404, 422, 499] {
        assert!(!retryable_status(code), "{code} 不该重试");
    }
}

#[test]
pub fn backoff_schedule_is_capped_and_honours_retry_after() {
    // Batch 2B：2s → 5s → 10s（最多 3 次原地退避重试）。
    assert_eq!(MAX_API_RETRIES, 3, "最多退避重试 3 次");
    assert_eq!(retry_delay_ms(1, None), 2_000);
    assert_eq!(retry_delay_ms(2, None), 5_000);
    assert_eq!(retry_delay_ms(3, None), 10_000);
    assert_eq!(retry_delay_ms(64, None), 10_000, "超过 3 次也不超过 10s");

    // 端点给的 Retry-After 优先，且被上限夹住。
    assert_eq!(retry_delay_ms(1, Some(7)), 7_000);
    assert_eq!(retry_delay_ms(1, Some(9_999)), RETRY_MAX_MS);
}

/// 人造错误链：用来验证 `format_error_chain` 的拼接规则（不依赖真实网络）。
#[derive(Debug)]
pub struct TestErr {
    msg: &'static str,
    source: Option<Box<TestErr>>,
}

impl std::fmt::Display for TestErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.msg)
    }
}

impl std::error::Error for TestErr {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|e| e.as_ref() as &(dyn std::error::Error + 'static))
    }
}

pub fn chain_of(msgs: &[&'static str]) -> TestErr {
    let mut iter = msgs.iter().rev();
    let mut node = TestErr { msg: iter.next().copied().unwrap(), source: None };
    for msg in iter {
        node = TestErr { msg, source: Some(Box::new(node)) };
    }
    node
}

#[test]
pub fn error_chain_is_flattened_for_retry_logs() {
    // DNS 失败的三层链：外层只是「error sending request」，关键在中间那层。
    let err = chain_of(&[
        "error sending request",
        "dns error",
        "failed to lookup address information",
    ]);
    assert_eq!(
        format_error_chain(&err),
        "error sending request -> dns error -> failed to lookup address information"
    );

    // 单层（没有 source）时退化成原样一行，不加多余箭头。
    assert_eq!(format_error_chain(&chain_of(&["connection reset"])), "connection reset");

    // 相邻重复的一环只保留一次（reqwest 有时同一句话包两层）。
    let dup = chain_of(&["connect failed", "connect failed", "proxy refused"]);
    assert_eq!(format_error_chain(&dup), "connect failed -> proxy refused");

    // 深度有上限：无限链也只展开固定层数，不会卡死或撑爆日志。
    let deep = chain_of(&["l0", "l1", "l2", "l3", "l4", "l5", "l6", "l7", "l8", "l9"]);
    assert_eq!(format_error_chain(&deep), "l0 -> l1 -> l2 -> l3 -> l4 -> l5 -> l6 -> l7");
}

// CMD-064：`archive_artifacts` / `PREVIEW_OPENED` 已删除 —— 原先的
// `writes_files` / `touched_files` 判据也随之一并移除（落盘工具不再自动归档 /
// 自动开预览窗），所以这里不再有那两个单测。

/// 思考只有开/关两态：只有明确的「关」才是关，认不出来的值一律当开
// 这些断言本身就是「把常量钉住」的回归护栏，常量折叠是刻意的。
#[allow(clippy::assertions_on_constants)]
#[test]
pub fn thinking_is_a_two_state_switch() {        for off in ["off", " 0 ", "false"] {
        assert_eq!(thinking_from(Some(off)), Thinking::Disabled, "{off} 应为关");
    }
    for on in ["on", "", "8192", "whatever"] {
        assert_eq!(
            thinking_from(Some(on)),
            Thinking::Budget(THINKING_BUDGET),
            "{on:?} 应为开"
        );
    }
    // 注入漏了（env 不存在）→ 开，与前端默认档一致
    assert_eq!(thinking_from(None), Thinking::Budget(THINKING_BUDGET));

    // 开档的 budget 必须严格小于它抬起来的 max_tokens，否则端点判参数非法
    assert!(THINKING_BUDGET < max_tokens_for(Thinking::Budget(THINKING_BUDGET)));

    // 思考与答复**共用一个 max_tokens 池子**：预算之外必须真给答复留出 HEADROOM，
    // 否则「思考用满 + 大段代码」就会撞上限被截断。实测 2026-10-07 撞过 12288（旧值
    // = 8192 + 4096），不得回退到那个数。
    assert_eq!(
        max_tokens_for(Thinking::Budget(THINKING_BUDGET)),
        THINKING_BUDGET + THINKING_HEADROOM_TOKENS
    );
    assert!(THINKING_HEADROOM_TOKENS > 4096, "余量被改回会被截断的旧值");
    // 关档（无思考抢池子）仍用手收紧的基线
    assert_eq!(max_tokens_for(Thinking::Disabled), BASE_MAX_TOKENS);
    // 关档的降级终点是「不发字段」，绝不退到 adaptive（那等于反手把思考打开）
    assert_eq!(Thinking::Disabled.next(), Some(Thinking::Omit));
    assert_eq!(Thinking::Disabled.to_json(), Some(json!({ "type": "disabled" })));
}

/// BE-1 P1-7：SSE 读空闲与 TTFB 都收紧，卡住的收口轮能更快恢复 / 重试。
#[test]
pub fn sse_idle_and_header_timeouts_are_tightened() {
    assert_eq!(SSE_READ_TIMEOUT_SECS, 60);
    assert_eq!(HEADER_TIMEOUT_SECS, 45);
    assert!(
        HEADER_TIMEOUT_SECS < SSE_READ_TIMEOUT_SECS,
        "TTFB 应该比读空闲更早判死"
    );
}
