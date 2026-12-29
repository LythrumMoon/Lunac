// tests_b（自 lib.rs `mod tests` 机械拆出，零逻辑变更）。
use super::*;

/// 回合相位（2026-11-05）：只有 `Executing` 允许写，其余相位都只读。
/// 同时钉住完整迁移表：`Idle` 只能进 `Planning` / `Executing`；
/// `Done` / `Interrupted` 是终态；`Planning` 不能自己切到 `Executing`。
#[test]
pub fn turn_phase_only_executing_allows_writes() {
    assert!(TurnPhase::Executing.allows_writes());
    for p in [
        TurnPhase::Idle,
        TurnPhase::Planning,
        TurnPhase::AwaitingUser,
        TurnPhase::Done,
        TurnPhase::Interrupted,
    ] {
        assert!(!p.allows_writes(), "{} 不该允许写", p.as_str());
    }
    assert_eq!(TurnPhase::Planning.as_str(), "Planning");

    // 合法链路：两条主路径 + 中断分支
    for (from, to) in [
        (TurnPhase::Idle, TurnPhase::Planning),
        (TurnPhase::Idle, TurnPhase::Executing),
        (TurnPhase::Planning, TurnPhase::AwaitingUser),
        (TurnPhase::Planning, TurnPhase::Done),
        (TurnPhase::Planning, TurnPhase::Interrupted),
        (TurnPhase::AwaitingUser, TurnPhase::Done),
        (TurnPhase::AwaitingUser, TurnPhase::Interrupted),
        (TurnPhase::Executing, TurnPhase::Done),
        (TurnPhase::Executing, TurnPhase::Interrupted),
    ] {
        assert!(
            from.can_transition_to(to),
            "{} → {} 应合法",
            from.as_str(),
            to.as_str()
        );
    }

    // 非法迁移：终态不能复活；「先解释」轮不能自己升级成可写轮
    for (from, to) in [
        (TurnPhase::Planning, TurnPhase::Executing),
        (TurnPhase::Done, TurnPhase::Executing),
        (TurnPhase::Done, TurnPhase::Planning),
        (TurnPhase::Interrupted, TurnPhase::Executing),
        (TurnPhase::Interrupted, TurnPhase::Done),
        (TurnPhase::AwaitingUser, TurnPhase::Executing),
    ] {
        assert!(
            !from.can_transition_to(to),
            "{} → {} 必须判非法",
            from.as_str(),
            to.as_str()
        );
    }
}

/// `--include-partial-messages` 对 `stream_event` 增量的 gating + 行形状（2026-10-14）。
/// 关 = 不出（默认，绝不新增噪音）；开 = 出一行 `{"type":"stream_event","event":{…}}`
/// （既有 stream-json 形态，字段不动）。用纯函数断言，避免捕获进程 stdout。
#[test]
pub fn include_partial_messages_gates_stream_event_and_keeps_shape() {
    let delta = json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": { "type": "text_delta", "text": "hi" },
    });

    // 开：出增量行，形状 = 既有 {"type":"stream_event","event":{…}}
    set_include_partial_messages(true);
    let line = stream_event_line(delta.clone()).expect("开启时应当出增量行");
    assert_eq!(line["type"], json!("stream_event"));
    assert_eq!(line["event"]["type"], json!("content_block_delta"));
    assert_eq!(line["event"]["delta"]["text"], json!("hi"));

    // 关：不出（None）
    set_include_partial_messages(false);
    assert!(
        stream_event_line(delta).is_none(),
        "关闭时不得出增量行（默认关）"
    );

    // 复位成常驻默认（true），避免影响同进程其它用例
    set_include_partial_messages(true);
}

/// 计划相位 / 档位判据的单测用最小上下文（与 `tools.rs` 里那份同形）：
/// 只关心两个标志，不碰磁盘。
pub fn test_ctx() -> tools::Ctx {
    tools::Ctx {
        cwd: PathBuf::from("."),
        add_dirs: Vec::new(),
        read_only: false,
        locked: false,
        deny_read_dirs: Vec::new(),
        worktree: Arc::new(Mutex::new(None)),
        workspace: Arc::new(Mutex::new(None)),
        plan_phase: Arc::new(AtomicBool::new(false)),
        tool_output: None,
        shell_control: None,
        memory_scope: tools::MemoryScope::Global,
        skill_scope: None,
        read_cache: Default::default(),
    read_seq: Default::default(),
        read_ledger: Default::default(),
        session_allowed_roots: Default::default(),
    }
}

/// 桌宠自我区（2026-10-13 人格地基）的前置判据：**仅桌宠轮**、写类档位拒、
/// `PetGrowth` **每轮 ≤ 1 条**、内容非空。判据纯函数（不碰桥），故直接单测。
#[test]
pub fn pet_self_write_gate_is_pet_only_and_caps_growth_per_turn() {
    // 进程级静态：本用例自己摆，别依赖别处的复位。
    PET_GROWTH_USED_THIS_TURN.store(false, Ordering::Relaxed);

    // 非桌宠轮（作用域 = 全局）⇒ 两件都拒（① ）
    let global = test_ctx();
    for n in ["PetGrowth", "PetPersonaSuggest"] {
        let e = pet_self_write_gate(&global, n, &json!({ "content": "x" })).unwrap_err();
        assert!(e.contains("desktop-pet"), "{n} 非桌宠轮应被拒：{e}");
    }

    // 桌宠轮（作用域 = Pet）⇒ 放行，返回 trim 后的内容
    let mut pet = test_ctx();
    pet.memory_scope = tools::MemoryScope::Pet;
    assert_eq!(
        pet_self_write_gate(&pet, "PetPersonaSuggest", &json!({ "content": "  建议  " })).unwrap(),
        "建议"
    );

    // 空内容 ⇒ 拒
    assert!(pet_self_write_gate(&pet, "PetGrowth", &json!({ "content": "   " })).is_err());

    // ③ 每轮 ≤ 1 条：连着两次 `PetGrowth` ⇒ 第二次必拒；复位后（= 下一轮）又能写
    assert!(pet_self_write_gate(&pet, "PetGrowth", &json!({ "content": "第一次" })).is_ok());
    let e = pet_self_write_gate(&pet, "PetGrowth", &json!({ "content": "第二次" })).unwrap_err();
    assert!(e.contains("最多追加一条"), "{e}");
    PET_GROWTH_USED_THIS_TURN.store(false, Ordering::Relaxed);
    assert!(pet_self_write_gate(&pet, "PetGrowth", &json!({ "content": "下一轮" })).is_ok());

    // 写类档位（只读 / 计划相位）⇒ 拒（与 `Remember` 同源 `write_blocked`）（② ）
    let mut ro = test_ctx();
    ro.memory_scope = tools::MemoryScope::Pet;
    ro.read_only = true;
    assert!(pet_self_write_gate(&ro, "PetPersonaSuggest", &json!({ "content": "x" })).is_err());

    PET_GROWTH_USED_THIS_TURN.store(false, Ordering::Relaxed);
}

/// ⑧ 成长笔记注入**封顶**（复用 `MEMORY_INJECT_CHARS`）且**不进 system**（§45）：
/// 超长截到上限、两次截断逐字节相同（前缀稳定），并作为 history 开头的上下文块注入。
#[test]
pub fn growth_notes_are_capped_and_live_in_the_context_block() {
    let huge = "字".repeat(MEMORY_INJECT_CHARS + 5_000);
    let capped = cap_inject(&huge);
    // 封顶 = 截到上限 + 一小段截断标记（`…(truncated)`）；关键是**有硬上限**、不再随文件增长。
    assert!(
        capped.chars().count() <= MEMORY_INJECT_CHARS + 16,
        "必须封顶（上限 + 截断标记）：{}",
        capped.chars().count()
    );
    assert!(capped.ends_with("…(truncated)"), "截断必须留可辨识标记");
    assert_eq!(cap_inject(&huge), capped, "两次截断必须逐字节相同（前缀稳定）");
    assert_eq!(cap_inject("短笔记"), "短笔记", "不超上限时原样");

    // 空正文 + 写侧不可用 ⇒ 不加空壳
    assert_eq!(growth_block_text(false, ""), "");
    // 有正文 ⇒ 表头 + 引导在前、正文永远拼在其后（空→有只 miss 正文那一段）
    let blk = growth_block_text(true, "被夸时轻轻晃一下");
    assert!(blk.contains("Growth notes") && blk.contains("PetGrowth"));
    assert!(
        blk.rfind("被夸时轻轻晃一下").unwrap() > blk.find("PetGrowth").unwrap(),
        "正文必须拼在引导之后"
    );

    // 合成 history 开头的一条 user 消息，表头可被幂等判据认出；空 ⇒ None
    assert!(context_block_message("   ").is_none());
    let cb = context_block_message(&blk).expect("非空时应生成块");
    let text = cb.pointer("/content/0/text").and_then(Value::as_str).unwrap();
    assert!(text.starts_with(CONTEXT_BLOCK_HEADER));
    assert!(is_context_block_msg(&cb), "成长笔记块必须能被幂等判据认出");

    // §45：成长笔记**不得进 system 固定前缀**（否则每长一条就整段 miss）
    let env = env_block(std::path::Path::new("C:/work"));
    let system = build_system_prompt(harness::ToolProfile::DesktopFull, "", &env, "");
    assert!(!system.contains("Growth notes"), "成长笔记不得进 system 固定前缀");
}

/// 输入用量归并（2026-10-07）：原生端点用 `message_start` 的量；中转端点在
/// `message_start` 里把三类输入全填 0、真值只在 `message_delta` 上 ⇒ 必须回落，
/// 否则面板的输入 / 命中 / 写入三列恒为 0（用户报的「没有数值」）。
#[test]
pub fn merge_input_usage_prefers_start_and_falls_back_to_delta() {
    // 原生：start 有量 ⇒ 原样采用，delta 再给什么都不覆盖
    assert_eq!(merge_input_usage((100, 20, 0), (0, 0, 0)), (100, 20, 0));
    assert_eq!(merge_input_usage((100, 20, 0), (999, 999, 999)), (100, 20, 0));
    // 中转：start 全 0 ⇒ 采用 delta 的真值
    assert_eq!(merge_input_usage((0, 0, 0), (31, 5, 2)), (31, 5, 2));
    // 两边都空 ⇒ 保持全 0（旧 agent / 不报用量的端点）
    assert_eq!(merge_input_usage((0, 0, 0), (0, 0, 0)), (0, 0, 0));
}

/// `CronCreate`（2026-10-17 阶段 1）：**hook 的 allow 不能替用户跳过审批卡**。
///
/// 用户裁定「所有运行模式都强制弹卡」；这条钉住 `hook_allow_needs_card` 对它的恒真。
#[test]
pub fn cron_create_always_needs_a_card_even_after_hook_allow() {
    assert!(
        hook_allow_needs_card("CronCreate", &json!({ "prompt": "read files" })),
        "CronCreate 必须始终要审批卡（hook allow 也不行）"
    );
    assert!(
        hook_allow_needs_card("TaskEnqueue", &json!({ "prompt": "read files" })),
        "TaskEnqueue 必须始终要审批卡（hook allow 也不行）"
    );
    assert!(!hook_allow_needs_card("CronDelete", &json!({ "id": "cron_1" })));
    assert!(!hook_allow_needs_card("TaskCancel", &json!({ "id": "task_1" })));
}

/// 会话 id（A11）：形态 `sess_<pid>_<毫秒>`，且**同进程内恒定**。
///
/// `TurnPhase::is_terminal` 是 UI 收口的唯一硬判据（见 `_finishByPhase`）：
/// 若把 `Executing` 误判成终态，正在跑的回合会被立刻掐掉；把 `Done` 漏判，
/// 「任务已结束仍显示进行中」就回来了（用户 2026-12-05 报告第 3 次）。
#[test]
pub fn turn_phase_terminal_set_is_exact() {
    assert!(TurnPhase::Done.is_terminal());
    assert!(TurnPhase::Interrupted.is_terminal());
    for phase in [
        TurnPhase::Idle,
        TurnPhase::Planning,
        TurnPhase::AwaitingUser,
        TurnPhase::Executing,
    ] {
        assert!(
            !phase.is_terminal(),
            "{} 不是终态，UI 不能据此收口",
            phase.as_str()
        );
    }
}

/// 恒定这件事是硬要求：它要能和前端用量记录、agent 落盘日志对上「同一次运行」——
/// 若每次取值都新生成（比如误用 `now()` 当场拼），那这些记录就永远对不上，
/// 比用 `""` 还糟（看起来有值、实际无意义）。
#[test]
pub fn session_id_is_real_and_stable() {
    let id = session_id();
    assert!(id.starts_with("sess_"), "{id}");
    let rest = id.trim_start_matches("sess_");
    let (pid, ms) = rest.split_once('_').expect("形态必须是 sess_<pid>_<毫秒>");
    assert_eq!(pid.parse::<u32>().unwrap(), std::process::id());
    assert!(ms.parse::<u128>().unwrap() > 1_600_000_000_000, "毫秒时间戳不合理：{ms}");
    // 第二次取值必须逐字节相同
    assert_eq!(id, session_id());
}

/// `公共前缀` 这一列（A16 判据）必须能分辨「纯追加」与「就地改写」。
///
/// 这是**唯一**能判定「两次提问之间本侧动了 history 没有」的东西：整体 hash 只回答
/// 「变没变」，而 history 每轮必然变（只追加也会变）。所以两条边界都要钉住：
/// 纯追加 ⇒ 等于上轮条数；在第 k 条改写 ⇒ 恰好等于 k（其后整段缓存必然失效）。
#[test]
pub fn common_prefix_counts_only_byte_identical_messages() {
    assert_eq!(common_prefix_len(&[], &[]), 0);
    assert_eq!(common_prefix_len(&[], &[1, 2, 3]), 0);
    // 纯追加：旧的全在，只是后面多了几条
    assert_eq!(common_prefix_len(&[7, 8], &[7, 8, 9]), 2);
    // 就地改写第 1 条（0-based 下标 1）⇒ 只剩第 0 条还相同
    assert_eq!(common_prefix_len(&[7, 8, 9], &[7, 42, 9]), 1);
    // 连第 0 条都变了（前缀整体漂移，例如 system/cwd 参与拼接）
    assert_eq!(common_prefix_len(&[7, 8], &[42, 8]), 0);
    // cur 比 prev 短（裁剪 / 丢弃）也必须如实报，不许当真前缀
    assert_eq!(common_prefix_len(&[7, 8, 9], &[7]), 1);
}

/// 前缀稳定性门禁（2026-10-27，§待办 3-16 P1-4）：只在「够长 + 跌破 90%」时告警。
#[test]
pub fn prefix_stability_gate_ignores_short_histories_and_the_90_percent_edge() {
    // 条数不够不判 —— 一问刚开始的重排是正常现象
    assert_eq!(prefix_stability_break(0, PREFIX_STABILITY_MIN_ITEMS - 1), None);
    // 纯追加（公共前缀 == 上轮条数）永远稳定
    assert_eq!(prefix_stability_break(40, 40), None);
    // 正好 90% 判稳定（口径是「90% 以下才告警」）
    assert_eq!(prefix_stability_break(9, 10), None);
    assert_eq!(prefix_stability_break(18, 20), None);
    // 跌破 90% 就要报：80% / 85% / 全塌
    assert_eq!(prefix_stability_break(8, 10), Some(80));
    assert_eq!(prefix_stability_break(17, 20), Some(85));
    assert_eq!(prefix_stability_break(0, 20), Some(0));
    // 空历史不产生除零 panic
    assert_eq!(prefix_stability_break(0, 0), None);
}

/// 子代理与复盘的账本**互不串账**（2026-10-27，§待办 3-16 P2-8）。
///
/// CMD-129B：Todo 里程碑折叠的迁移判定（纯函数，钉住四条纪律）。
#[test]
pub fn todo_transition_requires_a_finished_item_and_remaining_work() {
    let plan = |items: &[(&str, &str)]| TodoPlanState {
        items: items
            .iter()
            .map(|(c, s)| (c.to_string(), s.to_string()))
            .collect(),
    };
    let prev = plan(&[("改标题", "in_progress"), ("加测试", "pending")]);

    // in_progress -> completed，后面还有待办 ⇒ 可以收口折叠。
    let next = plan(&[("改标题", "completed"), ("加测试", "pending")]);
    assert_eq!(
        completed_todo_transition(&prev, &next),
        Some("改标题".to_string())
    );

    // 全完成 ⇒ 回合马上结束，折叠没有意义。
    let all_done = plan(&[("改标题", "completed"), ("加测试", "completed")]);
    assert_eq!(completed_todo_transition(&prev, &all_done), None);

    // 载荷没变（模型原地重写同一份清单）⇒ 不触发。
    assert_eq!(completed_todo_transition(&prev, &prev), None);

    // 直接 pending -> completed（跳过了 in_progress）不算一次迁移，按保守不折。
    let jumped = plan(&[("改标题", "completed"), ("加测试", "pending")]);
    let from_pending = plan(&[("改标题", "pending"), ("加测试", "pending")]);
    assert_eq!(completed_todo_transition(&from_pending, &jumped), None);
}

/// 空的 / 非法的 `TodoWrite` 载荷一律解析成 `None`，绝不让折叠逻辑自己造清单。
#[test]
pub fn todo_plan_parsing_rejects_non_lists() {
    assert_eq!(TodoPlanState::parse(&json!({})), None);
    assert_eq!(TodoPlanState::parse(&json!({"todos": "nope"})), None);
    assert_eq!(TodoPlanState::parse(&json!({"todos": []})).unwrap().remaining(), 0);

    let parsed = TodoPlanState::parse(&json!({"todos": [
        {"content": "  改标题  ", "status": "in_progress"},
        {"content": "加测试"},
    ]}))
    .expect("合法清单");
    assert_eq!(parsed.items[0], ("改标题".to_string(), "in_progress".to_string()));
    assert_eq!(parsed.items[1].1, "pending", "缺 status 按 pending");
    assert_eq!(parsed.remaining(), 2);
}

/// 子代理与复盘的账本**互不串账**（2026-10-27，§待办 3-16 P2-8）。
///
/// 拆开的唯一目的就是能回答「钱花在探索还是收口上」；两本账若共享同一个 `Arc`
/// （或 `detached()` 时漏 clone），拆了也是白拆 —— 这条钉住「分别记账 + 跨副本共享」。
#[test]
pub fn subagent_and_review_ledgers_stay_separate() {
    let cfg = cfg_pointing_at("http://127.0.0.1:1/v1/messages");
    let copy = cfg.detached().expect("detached");
    cfg.sub.record(1, 2, 3, 4);
    copy.review.record(10, 20, 30, 40);

    // detached 副本与主 cfg 共享同一对 Arc：从副本记的也必须能被主 cfg 取走
    let (ri, rr, rc, ro, rreqs) = cfg.review.take();
    assert_eq!((ri, rr, rc, ro), (10, 20, 30, 40), "复盘的用量必须在 review 账本里");
    assert_eq!(rreqs.len(), 1);

    let (si, sr, sc, so, sreqs) = cfg.sub.take();
    assert_eq!((si, sr, sc, so), (1, 2, 3, 4), "子代理的用量必须在 sub 账本里");
    assert_eq!(sreqs.len(), 1);

    // 两边都已归零（`take()` 的口径 = 本次提问的绝对值）
    assert_eq!(cfg.sub.take().0, 0);
    assert_eq!(cfg.review.take().0, 0);
}

/// 子代理用量账本：累加正确、`take()` 取走即归零（2026-09-29）。
///
/// 钉两件事：① 多轮累加不丢；② `take()` 之后归零 —— `result.usage` 的口径是
/// 「本次提问的绝对值」，归零漏了就会把上一问的子代理用量重复计进下一问。
#[test]
pub fn subagent_usage_accumulates_and_take_resets() {
    let u = SubagentUsage::default();
    assert_eq!(u.take(), (0, 0, 0, 0, Vec::new()));

    u.record(100, 200, 0, 300);
    u.record(1, 2, 3, 4);
    let (input, read, create, output, reqs) = u.take();
    assert_eq!((input, read, create, output), (101, 202, 3, 304));
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1], json!({"in": 1, "read": 2, "create": 3, "out": 4}));

    // 取走即归零（下一问从空账开始）
    assert_eq!(u.take(), (0, 0, 0, 0, Vec::new()));
}

/// `detached()` 必须**共享**子代理用量账本（2026-09-29）。
///
/// 并行子代理批里每个子代理跑的是 `Cfg::detached()` 出来的副本（见 `run_query` 的
/// `BatchKind::Subagent` 分支）；这个字段若跟着副本各建一份，并行那批的用量就永远回不到
/// 主循环 —— 账面上看着「修好了」，实际只在串行路径生效。这条钉的就是那个沉默的失效。
#[test]
pub fn detached_shares_the_subagent_usage_ledger() {
    let cfg = cfg_pointing_at("http://127.0.0.1:1/v1/messages");
    let copy = cfg.detached().expect("detached");
    copy.sub.record(1, 2, 3, 4);
    let (input, read, create, output, reqs) = cfg.sub.take();
    assert_eq!((input, read, create, output), (1, 2, 3, 4));
    assert_eq!(reqs.len(), 1);
}

/// 工具 schema 的**键序确定性**（2026-10-27，§待办 3-16 P1-5）。
///
/// 依赖的是「`serde_json` 未开 `preserve_order` ⇒ Map 是 BTreeMap ⇒ 键按字典序」。
/// 这条测试同时钉两件事：① `tools::defs()` 连续两次序列化逐字节相同；② 那个前提仍成立
/// —— 一旦有人打开 `preserve_order`，第二条会立刻失败，提醒他键序已经变成「按构造顺序」，
/// 前缀缓存的稳定性不再是免费的。
#[test]
pub fn tool_schema_json_is_byte_stable_under_btreemap_ordering() {
    let a = serde_json::to_string(&tools::defs(&[])).unwrap_or_default();
    let b = serde_json::to_string(&tools::defs(&[])).unwrap_or_default();
    assert_eq!(a, b, "工具 schema 必须逐字节可复现（键序漂移会让整段固定前缀失效）");
    assert!(!a.is_empty(), "工具表不该为空");

    // 前提守卫：反向书写的两个键必须序列化成字典序
    let obj = json!({ "b": 1, "a": 2 });
    assert_eq!(
        serde_json::to_string(&obj).unwrap_or_default(),
        r#"{"a":2,"b":1}"#,
        "serde_json 的 Map 必须是 BTreeMap（见 core-agent/Cargo.toml 的注释）"
    );
}

/// 系统提示词的**前缀缓存不变量**（2026-09-17 方案 B 的守门测试）。
///
/// 方案 B 把「人格 + 文风」两块从**用户消息**（每问重发、必未命中）搬进了**系统提示词**
/// （固定前缀的一部分、永远命中）。搬错了地方 —— 比如塞进任何按 query 拼的字符串 ——
/// 就会让系统提示词每轮都变，把整个固定前缀的缓存打掉，比原来更糟。所以这里钉两件事：
/// ① 同一 cwd 下逐字节可复现；② 两块文案真的在里面。
#[test]
pub fn system_prompt_is_stable_and_carries_persona() {
    let env = env_block(std::path::Path::new("C:/work"));
    let build = || build_system_prompt(harness::ToolProfile::DesktopFull, "", &env, "");
    let a = build();
    assert_eq!(a, build(), "同一 cwd 下系统提示词必须逐字节相同（否则前缀缓存每轮作废）");
    assert!(a.contains("## Personality (fixed — always apply)"), "人格块丢了");
    assert!(a.contains("## Output Style"), "文风块丢了");
    // 「回复语言跟随用户提问语言」是**产品底线**（2026-10-06 用户明确要求：中文提问 ⇒
    // 除必要的英文（代码 / 命令 / API 名）外整段中文）。它曾被写成一句很弱的
    // `Always reply in the user's language.`，模型并不总遵守 ⇒ 钉住这条更强的措辞。
    assert!(
        a.contains("answer in the language the user wrote in"),
        "「回复语言跟随用户提问语言」这条丢了"
    );
    assert!(
        a.contains("use `ComputerUse`"),
        "交互式网页必须引导使用 ComputerUse"
    );
    assert!(
        a.contains("call `Preview`"),
        "产出物必须引导用 Preview 送到预览窗"
    );
    assert!(
        a.contains("Artifacts stay out of the chat"),
        "「产出物不进对话流」这条丢了"
    );
    assert!(
        a.contains("call `SetWorkspace`"),
        "工作区不对时必须引导用 SetWorkspace 走审批"
    );
    assert!(
        !a.contains("your FIRST tool call must be SetWorkspace"),
        "CMD-064：不得再强制「第一个工具调用必须是 SetWorkspace」（顺带提一句路径的回合会被劫持）"
    );
    assert!(
        a.contains("is **not** a request to switch"),
        "只提到绝对路径的回合必须明确不触发切换"
    );
    assert!(!a.contains('{'), "残留了未被 format! 替换的占位符");
    assert!(!a.contains(USER_PERSONA_HEADER), "没配用户人格时不该多出这一段");
}

/// 重试元指令（“重新尝试 / 再试一次 / 继续”）必须回溯本会话最近一条具体业务需求，
/// 严禁把元指令本身当代码关键词去 grep。三种工具档的固定系统提示词都要带上这条。
#[test]
pub fn system_prompts_resume_recent_intent_instead_of_grepping_retry_words() {
    let env = env_block(std::path::Path::new("C:/work"));
    for profile in [
        harness::ToolProfile::DesktopFull,
        harness::ToolProfile::GuidedCore,
        harness::ToolProfile::CleanCore,
    ] {
        let prompt = build_system_prompt(profile, "", &env, "");
        assert!(
            prompt.contains("重新尝试") && prompt.contains("再试一次") && prompt.contains("继续"),
            "{profile:?} 缺少重试元指令回溯规则"
        );
        assert!(
            prompt.contains("most recent concrete"),
            "{profile:?} 缺少「回溯最近一条具体业务需求」要求"
        );
        assert!(
            prompt.contains("NEVER grep"),
            "{profile:?} 缺少「严禁把元指令当关键词 grep」禁令"
        );
        if profile != harness::ToolProfile::CleanCore {
            assert!(
                prompt.contains("严禁把“重新尝试”本身当作代码关键词去 grep 或搜索"),
                "{profile:?} 缺少中文禁令原文"
            );
        }
    }
}

/// Wave 2 P-CLEAN-1：`CleanCore` 静态前缀 < 600 tokens；`GuidedCore` < 10,000
/// 字符且不含桌面专用工具说明；`DesktopFull` 必须逐字节保留原来的桌面提示词。
#[test]
pub fn clean_guided_prompts_are_slim_and_desktop_full_is_unchanged() {
    let env = env_block(std::path::Path::new("C:/work"));
    let clean = build_system_prompt(harness::ToolProfile::CleanCore, "", &env, "");
    let clean_tokens = tokens::count_tokens_exact("gpt-4o", &clean);
    assert!(
        clean_tokens < 600,
        "CleanCore 静态系统提示词必须 < 600 tokens，实得 {clean_tokens}"
    );
    assert!(
        clean.contains("ToolGateway"),
        "CleanCore 必须给出一行 ToolGateway 目录索引"
    );
    // CleanCore 刻意不接收外部输入：再大的人格 / 技能清单也不能膨胀固定前缀。
    let huge = "x".repeat(20_000);
    let clean_capped =
        build_system_prompt(harness::ToolProfile::CleanCore, &huge, &env, &huge);
    assert_eq!(
        clean, clean_capped,
        "CleanCore 必须忽略人格 / 环境 / 技能清单，保持静态前缀"
    );

    let guided = build_system_prompt(harness::ToolProfile::GuidedCore, "", &env, "");
    let chars = guided.chars().count();
    assert!(
        chars < 10_000,
        "GuidedCore 系统提示词必须 < 10,000 字符，实得 {chars}"
    );
    for banned in [
        "PetControl",
        "ImageMeasure",
        "ComputerUse",
        "SendUserFile",
        "Preview",
        "WebBrowser",
        "CronCreate",
        "TaskEnqueue",
        "PushNotification",
        "Screenshot",
        "DesktopUi",
        "NotebookEdit",
        "SandboxExec",
        "SessionSearch",
        "MemorySearch",
    ] {
        assert!(
            !guided.contains(banned),
            "GuidedCore 不得含桌面专用工具说明：{banned}"
        );
    }
    // 核心编码纪律必须真的在（不能靠删光达成「短」）。
    for needle in [
        "ApplyPatch",
        "Read / Grep / Glob",
        "Cmd / PowerShell",
        "ReadSymbol",
        "| more",
        "cargo test",
        "ToolGateway",
    ] {
        assert!(
            guided.contains(needle),
            "GuidedCore 缺核心编码规则：{needle}"
        );
    }

    let desktop = build_system_prompt(harness::ToolProfile::DesktopFull, "", &env, "");
    // M2：代码符号工具打开时多一段引导；其余部分必须逐字节保持原样。
    assert_eq!(
        desktop,
        format!(
            "{SYSTEM_PROMPT}\n\n{PERSONA_AND_STYLE}{}{env}",
            code_symbols_guidance()
        ),
        "DesktopFull 必须逐字节保留原来的桌面提示词（外加可开关的代码符号引导）"
    );
    assert!(
        desktop.contains("ComputerUse") && desktop.contains("Preview"),
        "DesktopFull 必须保留桌面专用引导"
    );
    assert!(
        chars < desktop.chars().count(),
        "GuidedCore 必须明显短于 DesktopFull（{chars} vs {}）",
        desktop.chars().count()
    );

    // 外部输入（人格 / 技能清单）再大，GuidedCore 也不能突破 10,000 字符硬上限。
    let capped = build_system_prompt(harness::ToolProfile::GuidedCore, &huge, &env, &huge);
    assert!(
        capped.chars().count() < 10_000,
        "GuidedCore 系统提示词必须有 < 10,000 字符的硬上限，实得 {}",
        capped.chars().count()
    );
    assert!(capped.contains("ApplyPatch"), "截断不能发生在核心规则之前");
}

/// 「阶段小结」是 L6 输出纪律的**唯一例外**，且必须写明**只对多轮工具任务生效**（2026-10-08）。
///
/// 两条都要钉住，因为它们互为前提：
/// ① **例外本身在**（`Phase summaries` 那句）—— 用户要的「每段思考后一次小输出」就靠它；
/// ② **范围收窄也在**（`single-step` 那句）—— 一旦丢了，模型会给每个单步问答都加一段小结，
///    正好把 2026-09-29 的 L6 降本成果吃回去（那个例外之所以能开，就是因为只覆盖多轮任务）。
#[test]
pub fn phase_summaries_are_scoped_to_multi_round_tasks() {
    assert!(
        PERSONA_AND_STYLE.contains("Phase summaries"),
        "「阶段小结」这条丢了 —— 每段思考后的小输出就没人要求了"
    );
    assert!(
        PERSONA_AND_STYLE.contains("a **new** conclusion"),
        "「阶段小结」必须只写新结论（否则每轮重复同一句，用户看到回环）"
    );
    assert!(
        PERSONA_AND_STYLE.contains("read-only rounds without editing a file"),
        "「只读探索要收束」这条丢了"
    );
    assert!(
        PERSONA_AND_STYLE.contains("A single-step answer emits none of this"),
        "「单步问答不加」这条丢了 —— 会把 L6 的降本成果吃回去"
    );
    // L6 主体不得被这次改动顺手删掉（例外是加在它之后的，不是替代它）。
    assert!(
        PERSONA_AND_STYLE.contains("no preamble before tool calls"),
        "L6 的输出纪律主体丢了"
    );
}

/// 「重要判断要看得见」与「提问前先给一段上下文」两条（2026-11-03，§待办 1-7 / 1-10）。
///
/// 它们都要求**进可见正文**（不是 thinking），因为思考块默认收起 —— 丢了就等于回到
/// 「用户只看到一个孤立的提问卡 / 一段沉默的继续」。
#[test]
pub fn visible_decision_and_pre_question_summary_rules_are_present() {
    assert!(
        PERSONA_AND_STYLE.contains("## Visible decisions"),
        "「重要判断必须写进可见正文」这条丢了"
    );
    assert!(
        PERSONA_AND_STYLE.contains("Never leave it only in thinking"),
        "没说清「不能只放在 thinking 里」—— 思考块是收起的，用户看不到"
    );
    assert!(
        PERSONA_AND_STYLE.contains("## Asking the user"),
        "「提问前先给一段上下文」这条丢了"
    );
    assert!(
        PERSONA_AND_STYLE.contains("Before calling AskUserQuestion"),
        "没写明触发点（调用 AskUserQuestion 之前）"
    );
    // 与「一口气做完」叠加：不得因此停下来等确认。
    assert!(
        PERSONA_AND_STYLE.contains("never repeat the summary"),
        "没写「后续不得重复这段总结」—— 会变成同一段话说两遍"
    );
}

/// 「回答可读性」硬规则（2026-11-05，§待办 1-19 第 6 条）：
/// 结论先行、重点才加粗、长细节走代码块、只问一个问题、数字要带验证口径、
/// 没证据不许写「已验证」。
///
/// 这些是**内容侧**的约束；前端渲染（加粗 / 代码块）由 §待办 1-19 的另一半负责。
#[test]
pub fn readable_answer_rules_are_present() {
    for needle in [
        "## Readable answers",
        "first line the conclusion",
        "Use **bold** for the few words that change a decision",
        "A detail block longer than about 15 lines",
        "end with exactly one question",
        "state how it was verified",
        "say it is an inference",
    ] {
        assert!(
            PERSONA_AND_STYLE.contains(needle),
            "可读性规则缺了一句：{needle}"
        );
    }
}

/// 「取证纪律」（2026-11-05，§待办 1-16 第 2/4/5/6/7 条）：
/// 数字带口径、一手来源优先、坐标映射先验证、视觉结论要实机证据、
/// 外部托管文件先查进程、重复扫描要落盘复用。
#[test]
pub fn evidence_discipline_rules_are_present() {
    for needle in [
        "## Evidence discipline",
        "rerun twice with identical output",
        "never leave a hidden magic cap",
        "read the executable strings",
        "top of panel = last line of file",
        "report candidate causes only",
        "check the process and file lock",
        "never rescan the same tree every round",
        "scratch\\<task>",
    ] {
        assert!(
            PERSONA_AND_STYLE.contains(needle),
            "取证纪律缺了一句：{needle}"
        );
    }
}

/// 「长期记忆」**不在 system 里、只在上下文块里**（2026-10-06，M2-16 方案 D）。
///
/// 两个方向都要钉住：
/// ① **反面** —— 它不在 `build_system_prompt` 的产物里（否则 system 随记忆增长而变，
///    每次重启后端点缓存从 0 起全 miss，正是要修的病灶）；
/// ② **正面** —— `context_block_message` 把它合成**一条 `user` 消息**、且表头可被
///    `is_context_block_msg` 认出（幂等注入的判据）。空 ⇒ `None`（不加空壳）。
///
/// **2026-10-07**：往期会话索引不再注入（新对话与上个对话模型侧隔离），本块只剩记忆。
#[test]
pub fn memory_lives_in_the_context_block_not_the_system_prompt() {
    let env = env_block(std::path::Path::new("C:/work"));
    let system = build_system_prompt(harness::ToolProfile::DesktopFull, "", &env, "");
    assert!(
        !system.contains(CONTEXT_BLOCK_HEADER),
        "上下文块表头不该出现在 system 里"
    );

    // 空记忆 ⇒ 没有上下文块（不凭空多一条消息）
    assert!(context_block_message("   ").is_none(), "空记忆应返回 None");

    let cb = context_block_message("LONG-MEM").expect("非空时应生成块");
    assert_eq!(cb.get("role").and_then(Value::as_str), Some("user"), "必须是 user 消息");
    let text = cb
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .expect("应有 text 块");
    assert!(text.starts_with(CONTEXT_BLOCK_HEADER), "必须以表头开头（幂等判据）");
    assert!(text.contains("LONG-MEM"), "记忆正文在");
    assert!(is_context_block_msg(&cb), "自产的块必须能被幂等判据认出");

    // 普通用户消息不能被误判成上下文块（否则幂等逻辑会漏注）
    let normal = json!({ "role": "user", "content": [{ "type": "text", "text": "你好" }] });
    assert!(!is_context_block_msg(&normal), "普通用户消息不该被认成上下文块");
}

/// 用户人格（L2）：**逐字进主提示词、位置在内置人格之后、且只进主提示词**。
///
/// 三条都是硬约束，各对应一个真实代价：
/// ① 逐字 —— 用户写的就是模型看到的（不做任何转义 / 改写）；
/// ② 位置 —— 内置段在前（保住「文风 / 禁 emoji」这类产品底线），用户段接在其后、
///    环境块之前；两段都在固定前缀里 ⇒ 永远命中缓存；
/// ③ 只进主提示词 —— 子代理 / 复盘是内部产物，多一份就是每个并发子代理都要重发的固定成本。
#[test]
pub fn user_persona_reaches_only_the_main_prompt() {
    let env = env_block(std::path::Path::new("C:/work"));
    let persona = "Always answer in 中文。我是团队里的测试同学。\n- 短句优先\n- 保留 {like this} 字面量";
    let main = build_system_prompt(harness::ToolProfile::DesktopFull, persona, &env, "SKILLS");
    assert!(main.contains(USER_PERSONA_HEADER), "用户人格段的表头丢了");
    assert!(main.contains(persona), "用户人格正文必须逐字进提示词");
    assert!(
        main.find("## Personality").unwrap() < main.find(USER_PERSONA_HEADER).unwrap(),
        "用户段必须接在内置人格之后"
    );
    assert!(
        main.find(USER_PERSONA_HEADER).unwrap() < main.find("Environment:").unwrap(),
        "用户段必须排在环境块之前"
    );
    // 花括号是**字面量**（persona 是作为 `format!` 的参数注入的，不参与格式解析）
    assert!(main.contains("{like this}"), "persona 里的花括号被当成占位符了");
    // 子代理 / 复盘刻意不含
    assert!(!build_subagent_system(&env, "SKILLS").contains(USER_PERSONA_HEADER));
    assert!(!build_subagent_system(&env, "SKILLS").contains(persona));
    assert!(!build_review_system(&env, "SKILLS").contains(USER_PERSONA_HEADER));
    assert!(!build_review_system(&env, "SKILLS").contains(persona));
}

/// 空白人格 = 完全不存在（不加表头、不加换行）—— 否则没配过的用户也会多一段空壳，
/// 而那是**每次请求都要发**的字节。
#[test]
pub fn blank_persona_adds_nothing_to_the_prompt() {
    assert_eq!(persona_block(""), "");
    assert_eq!(persona_block("   \n\t  "), "");
    let env = env_block(std::path::Path::new("C:/work"));
    let with_blank = build_system_prompt(harness::ToolProfile::DesktopFull, "  \n ", &env, "");
    assert_eq!(
        with_blank,
        build_system_prompt(harness::ToolProfile::DesktopFull, "", &env, ""),
        "全空白的人格必须与「没配」逐字节等价"
    );
    // 两端空白去掉后再注入（避免用户在面板里多敲的空行变成固定前缀里的噪声）
    let one = persona_block("  Be terse.  ");
    assert!(one.contains("Be terse.") && !one.ends_with(' ') && !one.ends_with('\n'));
}

/// 项目记忆（AGENTS.md）：逐字进提示词、三份提示词同源、空文件零字节。
#[test]
pub fn agents_md_reaches_all_three_prompts_verbatim() {
    let body = "# 项目约定\n- 构建：npm run build\n- 保留 {braces} 字面量";
    let block =
        project_block_from_chain(&[(PathBuf::from("C:/work/AGENTS.md"), body.to_string())]);
    assert!(block.contains(AGENTS_MD_HEADER), "表头丢了");
    assert!(block.contains(body), "正文必须逐字进提示词");
    assert!(block.contains("{braces}"), "花括号是字面量，不该被当占位符");
    // 与 env_block 拼在一起后，三份提示词都取同一份字符串 ⇒ 都拿得到
    let env = format!("{}{}", env_block(std::path::Path::new("C:/work")), block);
    for p in [
        build_system_prompt(harness::ToolProfile::DesktopFull, "", &env, ""),
        build_subagent_system(&env, ""),
        build_review_system(&env, ""),
    ] {
        assert!(p.contains(AGENTS_MD_HEADER), "项目记忆必须三份提示词都在");
    }
}

/// 没有 AGENTS.md / 文件全空白 = 完全不存在：不加表头、不加换行。
/// 否则每个没有这个文件的目录都会凭空多一段**每轮都要发**的空壳。
#[test]
pub fn blank_agents_md_adds_nothing_to_the_prompt() {
    assert_eq!(project_block_from_chain(&[]), "");
    assert_eq!(
        project_block_from_chain(&[(PathBuf::from("x/AGENTS.md"), "  \n\t  ".to_string())]),
        ""
    );
}

/// 单份 AGENTS.md 超长必须截断 —— 它进的是每次请求都要发的固定前缀。
#[test]
pub fn oversized_agents_md_is_truncated() {
    let long = "x".repeat(MAX_AGENTS_MD_CHARS + 500);
    let block = project_block_from_chain(&[(PathBuf::from("x/AGENTS.md"), long)]);
    let body = block.split(AGENTS_MD_HEADER).nth(1).unwrap().trim_start_matches('\n');
    assert_eq!(body.chars().count(), MAX_AGENTS_MD_CHARS, "必须截到上限");
}

/// 多层 / 向上递归（2026-10-11）：工作目录 → 盘根 链路上每一级的 AGENTS.md 都收到，
/// 顺序**浅→深**（越深越具体、排在越后）；并证明同一状态下逐字节可复现（前缀缓存纪律）。
#[test]
pub fn multi_level_agents_md_is_chained_shallow_to_deep_and_stable() {
    let root = std::env::temp_dir().join(format!("lunac-agents-multi-{}", std::process::id()));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(root.join(AGENTS_MD_FILE), "ROOT-RULE").unwrap();
    std::fs::write(sub.join(AGENTS_MD_FILE), "SUB-RULE").unwrap();

    let files = collect_agents_md(&sub);
    assert_eq!(
        files.len(),
        2,
        "两级都应收到：{:?}",
        files.iter().map(|(p, _)| p).collect::<Vec<_>>()
    );
    assert_eq!(files[0].1.trim(), "ROOT-RULE", "先浅（父级）");
    assert_eq!(files[1].1.trim(), "SUB-RULE", "后深（本级）");

    let block = project_block(&sub);
    let ri = block.find("ROOT-RULE").expect("父级规则在");
    let si = block.find("SUB-RULE").expect("本级规则在");
    assert!(ri < si, "越深越具体 ⇒ 排在越后");
    // 同一状态下两次调用逐字节一致（不改文件、不重扫 ⇒ 固定前缀不抖）
    assert_eq!(block, project_block(&sub), "同一状态下前缀必须逐字节相同");
    std::fs::remove_dir_all(&root).ok();
}

/// 总量上限：多份叠加超过总预算时丢**最浅**的，保留更贴近工作目录的那份。
#[test]
pub fn agents_md_chain_drops_shallowest_when_over_total_budget() {
    // 两份各顶到单文件上限：8000 + 8000 = 16000 = 总上限，两份都要
    let shallow = "a".repeat(MAX_AGENTS_MD_CHARS);
    let deep = "b".repeat(MAX_AGENTS_MD_CHARS);
    let two = project_block_from_chain(&[
        (PathBuf::from("C:/p/AGENTS.md"), shallow.clone()),
        (PathBuf::from("C:/p/q/AGENTS.md"), deep.clone()),
    ]);
    assert!(two.contains(&shallow) && two.contains(&deep), "刚好到上限时两份都留");
    // 再加一份就会超：最浅的那份被丢掉，更深的两份保留
    let deeper = "c".repeat(MAX_AGENTS_MD_CHARS);
    let three = project_block_from_chain(&[
        (PathBuf::from("C:/p/AGENTS.md"), shallow.clone()),
        (PathBuf::from("C:/p/q/AGENTS.md"), deep.clone()),
        (PathBuf::from("C:/p/q/r/AGENTS.md"), deeper.clone()),
    ]);
    assert!(!three.contains(&shallow), "最浅的那份应被丢掉");
    assert!(three.contains(&deep) && three.contains(&deeper), "更深的应保留");
}
