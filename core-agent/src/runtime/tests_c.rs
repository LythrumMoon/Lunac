// tests_c（自 lib.rs `mod tests` 机械拆出，零逻辑变更）。
use super::*;

// ── 子目录记忆懒加载：注入层单测（2026-10-13，§待办 3-1a 子目录级）──────────
//
// 判据层（`touched_dir` / `eligible_subdir`）已在 `tools.rs` 单测覆盖；这里测**注入层**
// ——`subdir_memory_block` / `subdir_memory_injected` / `subdir_memory_count` /
// `append_text_to_tool_result` / `inject_subdir_memory` 的落点与去重。全部用临时目录夹具。

/// 造一个「Read 一条子目录里的文件」调用（触达目录 = 该文件的父目录）。
pub fn read_call(file: &Path) -> (String, String, Value) {
    (
        "t1".to_string(),
        "Read".to_string(),
        json!({ "file_path": file.display().to_string() }),
    )
}

/// 单一子目录命中 ⇒ 注入进**对应那条** `tool_result`，带表头与来源行 `### <绝对路径>`；
/// 原结果文本保留在前、未新增消息 / 块（固定前缀纪律）。
#[test]
pub fn subdir_memory_hit_is_injected_into_its_tool_result() {
    let root = std::env::temp_dir().join(format!("lunac-subdir-hit-{}", std::process::id()));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join(AGENTS_MD_FILE), "SUB-RULE").unwrap();

    let calls = vec![read_call(&sub.join("a.txt"))];
    let run_inputs = vec![calls[0].2.clone()];
    let denieds = vec![None];
    let mut results = vec![tool_result_block("Read", "t1", "ORIGINAL".into(), false)];

    inject_subdir_memory(&root, &[], &calls, &run_inputs, &denieds, &mut results);

    let content = results[0].get("content").and_then(Value::as_str).unwrap();
    assert!(content.starts_with("ORIGINAL"), "原结果文本必须保留在前：{content}");
    assert!(content.contains(SUBDIR_MEMORY_HEADER), "要带子目录记忆表头：{content}");
    let marker = format!("### {}", sub.join(AGENTS_MD_FILE).display());
    assert!(content.contains(&marker), "要带来源行 {marker}：{content}");
    assert!(content.contains("SUB-RULE"), "要带上该目录的 AGENTS.md 正文");
    assert!(
        content.find(SUBDIR_MEMORY_HEADER).unwrap() < content.find(&marker).unwrap(),
        "表头应在来源行之前"
    );
    // 未新增消息 / 块，content 仍是字符串（图块数组那种才不拼）。
    assert_eq!(results.len(), 1);
    assert!(results[0].get("content").unwrap().is_string());

    std::fs::remove_dir_all(&root).ok();
}

/// 同一目录每会话只注一次；且 `set_history` 回退（history 换成不含来源行的版本）后能补回
/// ——与 `context_block_message` 同一条纪律（去重判据活在 history 里，回退即随之消失）。
#[test]
pub fn subdir_memory_is_injected_once_per_session_and_restored_after_set_history() {
    let root = std::env::temp_dir().join(format!("lunac-subdir-dedup-{}", std::process::id()));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join(AGENTS_MD_FILE), "SUB-RULE").unwrap();

    let calls = vec![read_call(&sub.join("a.txt"))];
    let run_inputs = vec![calls[0].2.clone()];
    let denieds = vec![None];

    // 第一次：注入，并把这条带来源行的结果当作「已留在 history 里」。
    let mut first = vec![tool_result_block("Read", "t1", "ORIGINAL".into(), false)];
    inject_subdir_memory(&root, &[], &calls, &run_inputs, &denieds, &mut first);
    assert!(first[0]["content"].as_str().unwrap().contains("SUB-RULE"));
    let history = vec![json!({ "role": "user", "content": [ first[0].clone() ] })];

    // 第二次（同会话）：history 已含该目录来源行 ⇒ 不再注入。
    let mut again = vec![tool_result_block("Read", "t2", "ORIGINAL2".into(), false)];
    inject_subdir_memory(&root, &history, &calls, &run_inputs, &denieds, &mut again);
    assert!(
        !again[0]["content"].as_str().unwrap().contains("SUB-RULE"),
        "同目录每会话只注一次"
    );

    // set_history 回退：history 换成不含该来源行的版本 ⇒ 下次触碰能补回。
    let rolled_back = vec![json!({ "role": "user", "content": [
        { "type": "text", "text": "hi" }
    ] })];
    let mut restored = vec![tool_result_block("Read", "t3", "ORIGINAL3".into(), false)];
    inject_subdir_memory(&root, &rolled_back, &calls, &run_inputs, &denieds, &mut restored);
    assert!(
        restored[0]["content"].as_str().unwrap().contains("SUB-RULE"),
        "回退后应能补回"
    );

    std::fs::remove_dir_all(&root).ok();
}

/// 已达每会话目录数上限 ⇒ 停注（`inject_subdir_memory` 同时落一行 warn；本用例只管
/// 「不注入」这个可断言的结果，warn 是日志副作用、不在单测断言范围）。
#[test]
pub fn subdir_memory_stops_at_session_dir_cap() {
    let root = std::env::temp_dir().join(format!("lunac-subdir-cap-{}", std::process::id()));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join(AGENTS_MD_FILE), "SUB-RULE").unwrap();

    let calls = vec![read_call(&sub.join("a.txt"))];
    let run_inputs = vec![calls[0].2.clone()];
    let denieds = vec![None];

    // 造 `MAX_SUBDIR_MEMORY_DIRS` 个「已注入过」的历史块（计数判据 = 表头出现次数）。
    let history: Vec<Value> = (0..MAX_SUBDIR_MEMORY_DIRS)
        .map(|i| {
            json!({ "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": format!("old{i}"),
                  "content": format!("{SUBDIR_MEMORY_HEADER}\n### fake/{i}") },
            ]})
        })
        .collect();
    assert_eq!(subdir_memory_count(&history), MAX_SUBDIR_MEMORY_DIRS);

    let mut results = vec![tool_result_block("Read", "t1", "ORIGINAL".into(), false)];
    inject_subdir_memory(&root, &history, &calls, &run_inputs, &denieds, &mut results);
    assert_eq!(
        results[0]["content"].as_str().unwrap(),
        "ORIGINAL",
        "达每会话上限后不得再注入"
    );

    std::fs::remove_dir_all(&root).ok();
}

/// 不合格目录（超深度 / 在 `SKIP_DIRS` / 等于 cwd）一律不注 —— 注入层必须过
/// `tools::eligible_subdir` 这道筛。每例都真放了 AGENTS.md，确保「没注入」是筛掉了、
/// 不是「文件不存在」。
#[test]
pub fn subdir_memory_skips_ineligible_dirs() {
    let root = std::env::temp_dir().join(format!("lunac-subdir-skip-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();

    // 超深度：cwd 下 9 层（> MAX_SUBDIR_MEMORY_DEPTH = 8）
    let mut deep = root.clone();
    for i in 0..9 {
        deep = deep.join(format!("d{i}"));
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join(AGENTS_MD_FILE), "DEEP-RULE").unwrap();

    // 在忽略名单里（`node_modules` 之下的子目录也一并跳过）
    let skipped = root.join("node_modules").join("pkg");
    std::fs::create_dir_all(&skipped).unwrap();
    std::fs::write(skipped.join(AGENTS_MD_FILE), "SKIP-RULE").unwrap();

    // 等于 cwd 本身（那是固定前缀那一层，不归懒加载管）
    std::fs::write(root.join(AGENTS_MD_FILE), "CWD-RULE").unwrap();

    let cases = [
        ("超深度", deep.join("a.txt"), "DEEP-RULE"),
        ("SKIP_DIRS", skipped.join("a.txt"), "SKIP-RULE"),
        ("等于 cwd", root.join("a.txt"), "CWD-RULE"),
    ];
    for (label, file, marker) in cases {
        let calls = vec![read_call(&file)];
        let run_inputs = vec![calls[0].2.clone()];
        let denieds = vec![None];
        let mut results = vec![tool_result_block("Read", "t1", "ORIGINAL".into(), false)];
        inject_subdir_memory(&root, &[], &calls, &run_inputs, &denieds, &mut results);
        assert_eq!(results[0]["content"].as_str().unwrap(), "ORIGINAL", "{label} 不应注入");
        assert!(
            !results[0]["content"].as_str().unwrap().contains(marker),
            "{label} 不应注入"
        );
    }

    std::fs::remove_dir_all(&root).ok();
}

/// 子目录注入与后台结果回流**共存在同一块** `tool_result` 文本里：现顺序是子目录先
/// （`inject_subdir_memory`）、后台结果后（`run_query` 里 `results.last_mut()` 三行内联追加）。
/// 后台那段落点是内联在 `run_query` 里的、不是可单测的纯函数 ⇒ 这里复刻它那三行追加，
/// 验证「同一块字符串上两次追加互不覆盖、顺序不串」（能测的最小子集，未改生产代码）。
#[test]
pub fn subdir_memory_and_background_result_share_one_tool_result() {
    let root = std::env::temp_dir().join(format!("lunac-subdir-bg-{}", std::process::id()));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join(AGENTS_MD_FILE), "SUB-RULE").unwrap();

    let calls = vec![read_call(&sub.join("a.txt"))];
    let run_inputs = vec![calls[0].2.clone()];
    let denieds = vec![None];
    let mut results = vec![tool_result_block("Read", "t1", "ORIGINAL".into(), false)];

    inject_subdir_memory(&root, &[], &calls, &run_inputs, &denieds, &mut results);
    // 复刻 run_query 的后台回流落点（拼进最后一条 tool_result 的文本内部）。
    let bg = "[background] BUILD DONE";
    let last = results.last_mut().expect("非空");
    let prev = last.get("content").and_then(Value::as_str).unwrap().to_string();
    last["content"] = json!(format!("{prev}\n\n{bg}"));

    let content = results[0]["content"].as_str().unwrap();
    assert!(content.contains("SUB-RULE"), "子目录块仍在：{content}");
    assert!(content.contains(bg), "后台结果也在同一块：{content}");
    assert!(
        content.find("SUB-RULE").unwrap() < content.find(bg).unwrap(),
        "顺序须是子目录先、后台结果后"
    );
    assert_eq!(results.len(), 1, "仍是同一块，未新增消息 / 块");

    std::fs::remove_dir_all(&root).ok();
}

/// 子代理工具集的守门测试（2026-09-20 复查补，A7 扩了一类）。
///
/// 原实现只剔了 `Agent`，把 `mcp__*` 与 `SessionSearch` 一起发给了子代理 —— 而子代理
/// **不接 MCP 桥**，那两件事在里面必然失败（`mcp__*` 还会先弹一张注定白问的审批卡）。
/// 这条测试钉住「剔哪三类、留哪些、顺序不变」。
#[test]
pub fn subagent_tool_defs_drops_agent_and_bridge_only_tools() {
    // 模拟主对话的工具池：内置（含 SessionSearch 与计划相位两件）+ 条件注册的
    // Skill / Remember + 两个 MCP 用户工具
    let mut defs = tools::defs(&[]);
    defs.push(skills::tool_def());
    defs.push(tools::remember_tool());
    defs.push(json!({
        "name": "mcp__deploy", "description": "x",
        "input_schema": { "type": "object", "properties": {} },
    }));
    defs.push(json!({
        "name": "mcp__notify", "description": "x",
        "input_schema": { "type": "object", "properties": {} },
    }));

    let names: Vec<String> = subagent_tool_defs(&defs)
        .iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str).map(String::from))
        .collect();

    assert!(!names.contains(&"Agent".to_string()), "防递归：子代理不能再派子代理");
    assert!(
        !names.contains(&"SessionSearch".to_string()),
        "它走 MCP 桥，子代理没有桥"
    );
    assert!(
        !names.contains(&"Remember".to_string()),
        "它走 MCP 桥（`lunac/memory_write`），子代理没有桥"
    );
    for plan_tool in ["EnterPlanMode", "ExitPlanMode"] {
        assert!(
            !names.contains(&plan_tool.to_string()),
            "{plan_tool} 改的是主循环的全局相位，且子代理问不了用户"
        );
    }
    for wt_tool in ["EnterWorktree", "ExitWorktree"] {
        assert!(
            !names.contains(&wt_tool.to_string()),
            "{wt_tool} 改的是主循环的有效工作目录（跨线程共享），子代理改它会把主代理的解析带走"
        );
    }
    assert!(
        !names.contains(&"SetWorkspace".to_string()),
        "SetWorkspace 改的是主循环的会话级工作区（`Ctx::workspace` 跨线程共享），子代理不能改"
    );
    for fe_tool in ["SendUserFile", "PushNotification"] {
        assert!(
            !names.contains(&fe_tool.to_string()),
            "{fe_tool} 的效果是主进程前端的卡片 / 通知，子代理里调用只会冒出一张无上下文的卡"
        );
    }
    assert!(
        !names.contains(&"CronList".to_string())
            && !names.contains(&"CronCreate".to_string())
            && !names.contains(&"CronDelete".to_string()),
        "定时任务三件是用户级持续成本配置，子代理不接"
    );
    for task_tool in ["TaskEnqueue", "TaskList", "TaskCancel"] {
        assert!(
            !names.contains(&task_tool.to_string()),
            "{task_tool} 是用户级后台任务配置，子代理里不读也不入队"
        );
    }
    assert!(
        !names.iter().any(|n| n.starts_with("mcp__")),
        "MCP 工具在子代理里必然失败（无桥 + 白问一次审批）"
    );
    assert!(
        names.contains(&"Read".to_string()) && names.contains(&"Write".to_string()),
        "内置工具必须原样保留"
    );
    assert!(names.contains(&"Skill".to_string()), "技能是纯本地能力，不依赖 MCP 桥");

    // 顺序即前缀（ai-spec §11 规则 18）：剔除后必须保持原有相对顺序
    // 过滤条件用 `tools::needs_bridge()` 而不是再抄一遍工具名 —— 走桥的清单只有
    // `BRIDGE_TOOLS` 一处真相源，抄一遍就等于给「以后新增走桥工具」留了个漏改点。
    let expected: Vec<String> = defs
        .iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str).map(String::from))
        .filter(|n| {
            !matches!(
                n.as_str(),
                "Agent"
                    | "EnterPlanMode"
                    | "ExitPlanMode"
                    | "PetControl"
                    | "EnterWorktree"
                    | "ExitWorktree"
                    | "SetWorkspace"
                    | "SendUserFile"
                    | "PushNotification"
                    | "CronList"
                    | "CronCreate"
                    | "CronDelete"
                    | "TaskEnqueue"
                    | "TaskList"
                    | "TaskCancel"
            )
                && !tools::needs_bridge(n)
                && !n.starts_with("mcp__")
        })
        .collect();
    assert_eq!(names, expected, "剔除不得改变工具顺序");
}

/// 角色裁工具（2026-10-24）：在 `subagent_tool_defs()` 之后执行，`general` 不裁。
#[test]
pub fn subagent_role_defs_narrow_tool_pool_per_role() {
    let mut defs = tools::defs(&[]);
    defs.push(skills::tool_def());
    let base = subagent_tool_defs(&defs);

    let names = |role: crate::subagent_role::Role| -> Vec<String> {
        subagent_role_defs(&base, role)
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str).map(String::from))
            .collect()
    };

    assert_eq!(names(crate::subagent_role::Role::General), {
        base.iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str).map(String::from))
            .collect::<Vec<_>>()
    }, "general 必须逐字节保持旧工具池");

    let explore = names(crate::subagent_role::Role::Explore);
    assert!(explore.contains(&"Read".into()));
    assert!(!explore.contains(&"Write".into()) && !explore.contains(&"Cmd".into()));

    let coding = names(crate::subagent_role::Role::Coding);
    assert!(coding.contains(&"Write".into()) && coding.contains(&"PowerShell".into()));
    assert!(!coding.contains(&"WebFetch".into()));

    let review = names(crate::subagent_role::Role::Review);
    assert!(review.contains(&"Cmd".into()));
    assert!(!review.contains(&"Write".into()), "review 不许改文件");

    let research = names(crate::subagent_role::Role::Research);
    assert!(research.contains(&"WebSearch".into()));
    assert!(!research.contains(&"Write".into()) && !research.contains(&"Cmd".into()));
}

/// 专职白名单只做交集（CMD-051R）：安全不变量**直接**打真实函数。
///
/// 这是「只读角色不能被升权」的第一道断言：模型同时写 `role: explore` 和
/// `allowed_tools: [Read, Write, Cmd, Agent]`，结果必须只剩 `Read`。
#[test]
pub fn narrow_specialist_tools_never_elevates_a_readonly_role() {
    let defs = subagent_role_defs(
        &tools::defs(&[]),
        crate::subagent_role::Role::Explore,
    );
    let names = |v: &[Value]| -> Vec<String> {
        v.iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str).map(String::from))
            .collect()
    };
    assert!(
        names(&defs).contains(&"Read".to_string()),
        "前置条件：explore 的工具池里本来就有 Read"
    );

    let want = ["Read", "Write", "Cmd", "Agent"].map(str::to_string);
    let narrowed = narrow_specialist_tools(defs, &want);
    assert_eq!(
        names(&narrowed),
        vec!["Read".to_string()],
        "只读角色 + 写类白名单 ⇒ 只剩 Read（绝不升权）"
    );

    // 空名单 = 不裁（保持角色的工具池，不是清空）。
    let untouched = narrow_specialist_tools(tools::defs(&[]), &[]);
    assert_eq!(
        names(&untouched).len(),
        tools::defs(&[]).len(),
        "空白名单不裁工具"
    );
}

/// 专属提示词只能追加（CMD-051R）：**永远在 base 之后**，空提示词原样返回。
#[test]
pub fn append_specialist_directive_appends_after_base() {
    let base = "BASE RULES: never write outside the workspace".to_string();
    let out = append_specialist_directive(base.clone(), "只审计迁移，按风险排序");
    assert!(
        out.starts_with(&base),
        "基础安全规则必须原样留在最前面（不得被覆盖）"
    );
    let base_at = out.find(&base).expect("base 必须还在");
    let head_at = out
        .find("## Specialized Directive")
        .expect("专属指令必须有小节标题");
    assert!(head_at > base_at, "专属指令必须落在 base 之后");
    assert!(out.contains("只审计迁移，按风险排序"), "正文要带上");

    // 空 / 纯空白提示词 ⇒ 逐字节返回 base。
    assert_eq!(append_specialist_directive(base.clone(), ""), base);
    assert_eq!(append_specialist_directive(base.clone(), "  \n\t "), base);
}

/// Batch 21: `StickerSearch` 只在桌宠槽可用 —— 槽位判据是 `LUNAC_PET_SLOT`。
///
/// 测的是纯判据（`pet_slot_enabled`）与分发侧那道闸。改 env 会污染同进程其它用例，
/// 所以这里只钉「没有这个变量 ⇒ 判否」这一半，并在分发侧验「非桌宠槽必被拒」。
#[test]
pub fn sticker_search_is_gated_to_the_pet_slot() {
    // 测试进程里不设 `LUNAC_PET_SLOT` ⇒ 判据为假（主聊天 / 侧对话 / 子代理同理）。
    assert!(!pet_slot_enabled(), "非桌宠槽不该被认成桌宠槽");
    let ctx = test_ctx();
    let err = dispatch_tool(&ctx, None, &[], "StickerSearch", &json!({"query": "猫"}))
        .expect_err("非桌宠槽调用 StickerSearch 必须被拒");
    assert!(
        err.contains("desktop-pet"),
        "拒绝理由要说清是槽位限制：{err}"
    );
}

/// 计划相位的状态机（A7）：只有两件工具能翻转它，且**出口只认批准**。
///
/// 「被拒」那条路径不在这里测 —— 它压根到不了 `dispatch_tool`：`run_one_tool` 见到
/// `denied` 就直接回错误文本（见那两处的注释与 `await_approval`）。
#[test]
pub fn plan_phase_flips_only_through_the_two_tools() {
    let ctx = test_ctx();
    let plan = json!({"plan": "# 实现计划\n\n### Task 1: …"});

    // 出口在没进过计划相位时也能用（幂等：置假就是置假）
    assert!(!ctx.plan_phase.load(Ordering::Relaxed));
    assert!(dispatch_tool(&ctx, None, &[], "ExitPlanMode", &plan).is_ok());
    assert!(!ctx.plan_phase.load(Ordering::Relaxed));

    // 入口：免审批，且立刻生效
    let note = dispatch_tool(&ctx, None, &[], "EnterPlanMode", &json!({"reason": "任务较大"}))
        .expect("进入计划模式不该失败");
    assert!(ctx.plan_phase.load(Ordering::Relaxed), "EnterPlanMode 必须立刻生效");
    assert!(
        note.contains("ExitPlanMode"),
        "回执要告诉模型怎么出去，实际是：{note}"
    );

    // 计划相位里写类一律被拒，且拒因指向「出计划、等批准」
    for (n, args) in [
        ("Write", json!({"file_path": "a.txt", "content": "x"})),
        ("Edit", json!({"file_path": "a.txt", "old_string": "a", "new_string": "b"})),
        ("Cmd", json!({"command": "echo hi"})),
        ("PowerShell", json!({"command": "echo hi"})),
    ] {
        let err = dispatch_tool(&ctx, None, &[], n, &args).expect_err("计划相位必须拦住写类");
        assert!(
            err.contains("ExitPlanMode"),
            "{n} 的拒因该指向 ExitPlanMode（用户该做的是批准，不是改设置），实际是：{err}"
        );
    }
    // 免审批那些照常可用（否则「先看代码再出计划」就做不成了）
    assert!(dispatch_tool(&ctx, None, &[], "Glob", &json!({"pattern": "*"})).is_ok());

    // 出口：批准后解除
    let note = dispatch_tool(&ctx, None, &[], "ExitPlanMode", &plan).expect("批准后必须能出去");
    assert!(!ctx.plan_phase.load(Ordering::Relaxed), "ExitPlanMode 批准后必须解除");
    assert!(note.contains("approved"), "回执要说明计划已获批，实际是：{note}");
}

/// 只读档（用户在设置里选的「只读」）与计划相位是**两回事**，在出口上尤其明显：
/// 只读档下 `ExitPlanMode` 是**被拒**的 —— 批准了计划也执行不了，说「批准后就能写」
/// 会把模型引到一个必然失败的动作上。
#[test]
pub fn read_only_profile_refuses_the_plan_exit() {
    let mut ctx = test_ctx();
    ctx.read_only = true;
    // 只读档下仍可**进入**计划相位（它不碰本机），但必须由正文交代计划
    assert!(dispatch_tool(&ctx, None, &[], "EnterPlanMode", &json!({})).is_ok());
    let err = dispatch_tool(&ctx, None, &[], "ExitPlanMode", &json!({"plan": "# p"}))
        .expect_err("只读档下计划相位退不出去");
    assert!(
        err.contains("settings"),
        "要做的是去设置里改档位，拒因必须这么说，实际是：{err}"
    );
    assert!(ctx.plan_phase.load(Ordering::Relaxed), "被拒时相位不得被清掉");
}

/// 复盘触发（A4，2026-10-11 方案 B：按会话 + 按时间）。四类边界：
/// 写侧不可用（enabled=false）永不触发；本会话已复盘过（≤ 1 次）不再触发；
/// 距上次不到 30 分钟不触发、到点触发；从未复盘过（None）且写侧可用则触发；
/// 时钟回拨（last_ts 在未来）按「还没到时间」处理。
#[test]
pub fn review_gate_is_per_session_and_time_capped() {
    use tools::MemoryScope;
    let gap = REVIEW_MIN_GAP_SECS;
    let now = 1_700_000_000i64;
    let none = [false, false];
    // 正常触发：写侧可用、本会话没复盘过、从未复盘 or 已过间隔。
    assert!(
        should_review(true, none, None, now, MemoryScope::Global),
        "从未复盘 + 本会话未复盘 ⇒ 触发"
    );
    assert!(
        should_review(true, none, Some(now - gap), now, MemoryScope::Global),
        "恰好满 30 分钟 ⇒ 触发"
    );
    // 不到间隔 ⇒ 不触发（差 1 秒也不行）。
    assert!(
        !should_review(true, none, Some(now - gap + 1), now, MemoryScope::Global),
        "差 1 秒不满间隔 ⇒ 不触发"
    );
    // 每会话 ≤ 1 次 ⇒ 本会话已复盘过一律不触发（即便过了很久）。
    assert!(
        !should_review(true, [true, false], Some(now - gap * 10), now, MemoryScope::Global),
        "本会话已复盘过 ⇒ 不再触发"
    );
    // 写侧不可用（没桥 / 记忆关 / Remember 被裁）⇒ 永不触发。
    assert!(
        !should_review(false, none, None, now, MemoryScope::Global),
        "写侧不可用 ⇒ 不触发"
    );
    // 时钟回拨（last_ts 在未来）按「没到时间」处理，不狂调模型。
    assert!(
        !should_review(true, none, Some(now + 3600), now, MemoryScope::Global),
        "时钟回拨 ⇒ 当作没到时间"
    );
}

/// 复盘配额按作用域拆（2026-10-13 折中）：**每会话每 scope ≤ 1 次**、**30 分钟时间闸共享**。
/// 关键差异：一个作用域复盘过，不再压制另一个作用域的「会话配额」——但它仍受共享时间闸约束。
#[test]
pub fn review_gate_splits_session_quota_by_scope_and_shares_time_gate() {
    use tools::MemoryScope;
    let gap = REVIEW_MIN_GAP_SECS;
    let now = 1_700_000_000i64;

    // 时间闸已放行（None = 从未复盘）时，两侧配额独立：
    // · 全新会话 ⇒ global / pet 各自都能触发一次
    assert!(should_review(true, [false, false], None, now, MemoryScope::Global));
    assert!(should_review(true, [false, false], None, now, MemoryScope::Pet));
    // · global 已复盘 ⇒ global 不再触发，pet 首启**仍可**触发（旧实现会一起压制）
    assert!(
        !should_review(true, [true, false], None, now, MemoryScope::Global),
        "global 已复盘 ⇒ global 本会话不再触发"
    );
    assert!(
        should_review(true, [true, false], None, now, MemoryScope::Pet),
        "global 已复盘不得压制 pet 的会话配额"
    );
    // · 反向亦然
    assert!(
        !should_review(true, [false, true], None, now, MemoryScope::Pet),
        "pet 已复盘 ⇒ pet 本会话不再触发"
    );
    assert!(
        should_review(true, [false, true], None, now, MemoryScope::Global),
        "pet 已复盘不得压制 global 的会话配额"
    );

    // 30 分钟时间闸**两侧共享**：任一作用域刚复盘过（last_ts = now），另一侧即便会话配额
    // 未消耗，也在 30 分钟内不跑（防总成本翻倍）。
    assert!(!should_review(true, [true, false], Some(now), now, MemoryScope::Pet));
    assert!(!should_review(true, [false, true], Some(now), now, MemoryScope::Global));
    // 满 30 分钟后恢复：pet 那一份未消耗 ⇒ 可触发；差 1 秒仍被共享闸挡住。
    assert!(should_review(true, [true, false], Some(now - gap), now, MemoryScope::Pet));
    assert!(!should_review(true, [true, false], Some(now - gap + 1), now, MemoryScope::Pet));
}

/// 长期记忆的冷启动死锁回归（方案 D，2026-10-11）：记忆为空但写侧可用时**仍要注入
/// Remember 引导**（否则全新安装永远学不会主动写）。引导是固定前缀、正文拼在其后。
#[test]
pub fn memory_block_injects_guidance_when_memory_is_empty() {
    use tools::MemoryScope;
    // 空记忆 + 写侧可用 ⇒ 注入表头 + 引导（没有正文）。
    let empty = memory_block_text(true, "", MemoryScope::Global);
    assert!(empty.contains("# Long-term memory"), "空记忆也要注入表头");
    assert!(
        empty.contains("Add a fact with the `Remember` tool"),
        "空记忆也要注入 Remember 引导（冷启动死锁的回归防线）"
    );
    // 空记忆 + 写侧不可用 ⇒ 无可注入（不拿一句空话污染前缀）。
    assert!(
        memory_block_text(false, "", MemoryScope::Global).is_empty(),
        "空记忆 + 写侧不可用 ⇒ 空串"
    );
    // 有正文时行为不变，且正文必须落在引导**之后**（缓存前缀纪律：前缀逐字节稳定）。
    let full = memory_block_text(true, "- prefers tabs", MemoryScope::Global);
    assert!(full.contains("Add a fact with the `Remember` tool"));
    assert!(full.ends_with("- prefers tabs"), "正文必须拼在引导之后");
    // 逐字节稳定性：空记忆的块必须是「有正文的块」的前缀（引导段一字不差）。
    assert!(
        full.starts_with(&empty),
        "空记忆的块必须是有记忆块的前缀（引导段不随正文变）"
    );
}

/// 记忆注入 A/B 开关（2026-11-21）：`full` 默认、逐字节兼容；`index` 只注入
/// 「页名 + 首行摘要」目录并提示用 `MemorySearch` 取正文。
#[test]
pub fn memory_mode_switch_and_index_directory() {
    use tools::MemoryScope;
    // 解析：缺省 / 空 / full / 非法值都落回 full（笔误不能悄悄改线上行为）。
    assert_eq!(parse_memory_mode(None), MemoryMode::Full);
    assert_eq!(parse_memory_mode(Some("")), MemoryMode::Full);
    assert_eq!(parse_memory_mode(Some("full")), MemoryMode::Full);
    assert_eq!(parse_memory_mode(Some("INDEX")), MemoryMode::Index);
    assert_eq!(parse_memory_mode(Some(" index ")), MemoryMode::Index);
    assert_eq!(parse_memory_mode(Some("weird")), MemoryMode::Full);

    // 目录：保留页名与每条首行，丢掉续行 / refs；条目文字不改。
    let body = "- [2026-11-20 · global] 构建用 cargo\n## build\n- 先跑 flutter test\n- 记忆额度 24000\n→ refs: other\n";
    let index = memory_index_text(body);
    assert!(index.contains("- [2026-11-20 · global] 构建用 cargo"));
    assert!(index.contains("## build"));
    assert!(index.contains("- 先跑 flutter test"));
    assert!(!index.contains("→ refs:"), "refs 行不进目录");

    // 长条目压成首行摘要 ⇒ 目录远小于正文。
    let long = format!("- {}\n", "x".repeat(500));
    let short = memory_index_text(&long);
    assert!(short.chars().count() < 200, "长条目必须被截短：{short}");
    assert!(short.contains('…'));

    // 预算：超限时停止并标注还有多少条未展开。
    let many = (0..300)
        .map(|n| format!("- entry-{n}\n"))
        .collect::<String>();
    let capped = memory_index_text(&many);
    assert!(
        capped.chars().count() <= MEMORY_INDEX_CHARS + 200,
        "目录必须有硬上限：{} 字",
        capped.chars().count()
    );
    assert!(capped.contains("more entries are not shown"), "{capped}");

    // index 注入段：MemorySearch 说明 + 目录；full 段不得出现该说明（缓存逐字节兼容）。
    let full_block = memory_block_text_mode(MemoryMode::Full, true, &index, MemoryScope::Global);
    let idx_block = memory_block_text_mode(MemoryMode::Index, true, &index, MemoryScope::Global);
    assert!(idx_block.contains("call the `MemorySearch` tool"), "{idx_block}");
    assert!(!full_block.contains("MemorySearch"), "{full_block}");
    assert!(idx_block.ends_with(&index), "目录必须拼在引导之后");
    let empty = memory_block_text_mode(MemoryMode::Index, true, "", MemoryScope::Global);
    assert!(
        idx_block.starts_with(&empty),
        "空目录的块必须是有目录块的前缀（固定前缀纪律）"
    );
    // 空记忆 + 写侧可用：index 模式仍要有 Remember 冷启动引导。
    assert!(empty.contains("Add a fact with the `Remember` tool"), "{empty}");
}

/// A/B 的体积侧回归：写满额度（约 24k 字）的真实形状语料，index 注入必须显著小于 full。
///
/// 这条测试只证明「上下文占用」这一半；答对率仍要真实会话（见 docs/todo.md §6-3）。
#[test]
pub fn index_mode_shrinks_a_full_memory_block() {
    use tools::MemoryScope;
    let mut body = String::new();
    for page in 0..6 {
        body.push_str(&format!("## page-{page}\n"));
        for n in 0..10 {
            body.push_str(&format!(
                "- [2026-11-20 · global] 条目 {}：{}\n",
                page * 10 + n,
                "记忆内容".repeat(85)
            ));
        }
    }
    let full_body = cap_inject(&body);
    let index_body = memory_index_text(&body);
    let full_block =
        memory_block_text_mode(MemoryMode::Full, true, &full_body, MemoryScope::Global);
    let index_block =
        memory_block_text_mode(MemoryMode::Index, true, &index_body, MemoryScope::Global);
    let full_chars = full_block.chars().count();
    let index_chars = index_block.chars().count();
    elog!(
        "A/B 注入体积（合成语料）：full={full_chars} 字，index={index_chars} 字（目录 {} 字）",
        index_body.chars().count()
    );
    assert!(
        index_body.chars().count() <= MEMORY_INDEX_CHARS + 200,
        "目录必须有硬上限：{} 字",
        index_body.chars().count()
    );
    assert!(
        index_chars * 5 < full_chars,
        "index 至少要压到 full 的 1/5：full={full_chars} index={index_chars}"
    );
}

/// 作用域（2026-10-13）：全局与桌宠各一段、表头可区分（互不掺入）；本轮作用域由
/// user 消息的 `source` 推出，**只认 `pet`**，其余（含缺省 / 坏值）一律全局。
#[test]
pub fn memory_scope_is_selected_by_turn_source() {
    use tools::MemoryScope;
    // 表头区分：全局段不含桌宠后缀；桌宠段带上私有说明。
    let g = memory_block_text(true, "- a", MemoryScope::Global);
    let p = memory_block_text(true, "- a", MemoryScope::Pet);
    assert!(g.contains("# Long-term memory\n"), "{g}");
    assert!(
        p.contains("desktop pet — private notes"),
        "桌宠段要有可区分的表头：{p}"
    );
    assert!(!g.contains("private notes"), "全局段不得混入桌宠措辞");

    // source 解析：只认 `pet`（大小写不敏感），其余一律全局。
    assert_eq!(
        turn_memory_scope(&json!({ "type": "user", "source": "pet" })),
        MemoryScope::Pet
    );
    assert_eq!(
        turn_memory_scope(&json!({ "type": "user", "source": "PET" })),
        MemoryScope::Pet
    );
    assert_eq!(
        turn_memory_scope(&json!({ "type": "user", "thinking": "off" })),
        MemoryScope::Global,
        "缺省 source ⇒ 全局"
    );
    assert_eq!(
        turn_memory_scope(&json!({ "type": "user", "source": "chat" })),
        MemoryScope::Global,
        "无法识别 ⇒ 退回全局（绝不误判成桌宠轮）"
    );
}

/// 记忆块的「来源 / 时间」说明行（B2，2026-10-13）：属**固定前缀**（同 scope 逐字节稳定）、
/// 位于正文之前（正文仍拼在其后）、按 scope 措辞点明归属（桌宠段点明「桌宠私有」）。
#[test]
pub fn memory_block_provenance_line_is_byte_stable_and_precedes_body() {
    use tools::MemoryScope;
    // 同 scope 两次调用完全相等（固定前缀不变量：不随轮次 / 内容变化）。
    let a = memory_block_text(true, "- prefers tabs", MemoryScope::Global);
    let b = memory_block_text(true, "- prefers tabs", MemoryScope::Global);
    assert_eq!(a, b, "同 scope 两次调用必须逐字节相同（前缀缓存不变量）");
    // 说明行在正文之前：空记忆块是有记忆块的前缀（正文不混进前缀）。
    let empty = memory_block_text(true, "", MemoryScope::Global);
    assert!(a.starts_with(&empty), "正文必须拼在说明行之后");
    assert!(a.ends_with("- prefers tabs"), "正文仍在最末，bullet 格式未变");
    // 全局段点明「主 AI 保存」；桌宠段点明「桌宠私有」；两段说明行不同。
    assert!(a.contains("main assistant"), "全局段要说明来源：{a}");
    assert!(!a.contains("desktop pet"), "全局段不得混入桌宠措辞");
    let p = memory_block_text(true, "- prefers tabs", MemoryScope::Pet);
    assert!(p.contains("desktop pet's own private memory"), "桌宠段要点明私有：{p}");
    assert_ne!(a, p, "两侧说明行不同");
    // 说明行描述 B1 的新格式（日期 = 最后确认）并交代「无前缀 = 更早的背景」。
    assert!(a.contains("[YYYY-MM-DD · global]"), "全局段要写清前缀格式：{a}");
    assert!(p.contains("[YYYY-MM-DD · pet]"), "桌宠段要写清前缀 scope：{p}");
    assert!(a.contains("last confirmed"), "要交代日期 = 最后确认时间");
    assert!(a.contains("undated"), "要交代无前缀者视为更早的背景");
}

/// Batch 2-2：跨会话长期记忆的**边界标记**必须存在、在正文之前、且逐字节稳定
/// （缓前缀纪律），否则重启后一句「重新尝试一下」就会把长期记忆当成自己的上一轮操作。
#[test]
pub fn memory_block_carries_cross_session_boundary_marker() {
    use tools::MemoryScope;
    let block = memory_block_text(true, "- prefers tabs", MemoryScope::Global);
    assert!(
        block.contains("跨会话长期记忆参考"),
        "必须带上跨会话边界标记：{block}"
    );
    assert!(block.contains("严禁当作当前会话的上一轮操作"), "{block}");
    assert!(
        block.contains("必须先向用户确认具体目标"),
        "指代不明短句要先问用户：{block}"
    );
    assert!(
        block.ends_with("- prefers tabs"),
        "边界标记必须在正文之前（正文仍拼接在最末）：{block}"
    );
    // 固定前缀：同一 scope 两次调用逐字节相同，且空记忆块仍是有记忆块的前缀。
    let again = memory_block_text(true, "- prefers tabs", MemoryScope::Global);
    assert_eq!(block, again);
    let empty = memory_block_text(true, "", MemoryScope::Global);
    assert!(block.starts_with(&empty), "边界标记属于固定前缀：{empty}");
    assert!(
        memory_block_text(true, "", MemoryScope::Pet).contains("跨会话长期记忆参考"),
        "桌宠段同样要带边界标记"
    );
}

/// 7.1-A：上下文块必须声明硬边界 —— 长期记忆只作背景参考，无主语指令只能指向
/// 当前会话的上一轮；且该规则必须位于正文之前（固定前缀 / 缓存纪律）。
#[test]
pub fn context_block_declares_the_subjectless_instruction_boundary() {
    let block = context_block_message("- 旧会话：ComputerUse 测试通过").expect("非空记忆应生成块");
    let text = block
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .expect("文本框");
    assert!(text.starts_with(CONTEXT_BLOCK_HEADER), "{text}");
    assert!(
        text.contains("以下长期记忆仅作背景偏好参考"),
        "必须写入硬边界规则：{text}"
    );
    assert!(
        text.contains("必须严格指向当前会话的上一轮对话"),
        "无主语指令只能指向当前会话上一轮：{text}"
    );
    assert!(
        text.contains("严禁跨会话套用历史测试或旧任务"),
        "要显式禁掉跨会话套用：{text}"
    );
    let rule_at = text.find(CONTEXT_BOUNDARY_RULE).expect("规则行");
    let body_at = text.find("旧会话：ComputerUse 测试通过").expect("正文");
    assert!(rule_at < body_at, "硬边界规则必须在记忆正文之前：{text}");
    // 幂等判据仍认得它（回退 / 恢复后能认出并补回）。
    assert!(is_context_block_msg(&block));
}

/// 压缩边界刷新（§待办 3-9 C）：新块与旧块不同 ⇒ 写回快照 + **原地**替换 history 开头
/// （长度不变，回滚锚点 `base` 不受影响）。
#[test]
pub fn snapshot_refresh_replaces_head_block_in_place() {
    let old = context_block_message("- OLD-MEM").expect("非空记忆应生成块");
    let mut history = vec![
        old.clone(),
        json!({ "role": "user", "content": [{ "type": "text", "text": "hi" }] }),
    ];
    let mut snapshot = Some(old);
    let fresh = context_block_message("- NEW-MEM");
    assert!(apply_refreshed_snapshot(&mut history, &mut snapshot, fresh));

    assert_eq!(history.len(), 2, "原地替换，不改变消息条数（锚点 base 不动）");
    assert!(is_context_block_msg(&history[0]), "开头仍是可识别的上下文块");
    let expected = format!("{CONTEXT_BLOCK_HEADER}\n{CONTEXT_BOUNDARY_RULE}\n\n- NEW-MEM");
    assert_eq!(
        history[0].pointer("/content/0/text").and_then(Value::as_str),
        Some(expected.as_str()),
        "开头块的正文必须换成新记忆"
    );
    assert_eq!(snapshot.as_ref(), Some(&history[0]), "快照要写回（下一轮不能退回旧块）");
}

/// 刷新拿到空块（记忆被清空 / 桥临时不可用）⇒ **保留旧块**：删块会换掉 history 第一条、
/// 还让本会话少一份已注入的背景。
#[test]
pub fn snapshot_refresh_keeps_old_block_when_memory_is_empty() {
    let old = context_block_message("- OLD-MEM").expect("非空记忆应生成块");
    let mut history = vec![old.clone()];
    let mut snapshot = Some(old.clone());
    assert!(!apply_refreshed_snapshot(&mut history, &mut snapshot, None));
    assert_eq!(history, vec![old.clone()], "历史逐字节不变");
    assert_eq!(snapshot, Some(old), "快照保持不变");
}

/// 内容没变（本次压缩与上次刷新之间没有新记忆）⇒ 什么都不做，不制造无意义的前缀变更。
#[test]
pub fn snapshot_refresh_is_a_noop_when_content_is_unchanged() {
    let old = context_block_message("- SAME-MEM").expect("非空记忆应生成块");
    let mut history = vec![old.clone()];
    let mut snapshot = Some(old);
    assert!(!apply_refreshed_snapshot(
        &mut history,
        &mut snapshot,
        context_block_message("- SAME-MEM")
    ));
    assert_eq!(history.len(), 1);
}

/// 本来就没有上下文块（记忆被关 / 桥不在）⇒ 不凭空造一个：那等于改注入策略。
/// 这里故意传 `bridge=None` —— 提前返回也保证**不去读记忆**。
#[test]
pub fn snapshot_refresh_does_nothing_without_an_existing_block() {
    let mut history = vec![json!({ "role": "user", "content": [
        { "type": "text", "text": "hi" }
    ] })];
    let before = history.clone();
    let mut snapshot: Option<Value> = None;
    assert!(!refresh_memory_snapshot(
        &mut history,
        &mut snapshot,
        None,
        true,
        false,
        tools::MemoryScope::Global
    ));
    assert!(snapshot.is_none(), "不得凭空生成块");
    assert_eq!(history, before, "历史不得被改动");
}
