// tests_e（自 lib.rs `mod tests` 机械拆出，零逻辑变更）。
use super::*;

/// CMD-078：`LUNAC_THINKING_EFFORT` 四档映射；未知 / 空值完全退回旧开关，
/// 不改变历史默认（`LUNAC_THINKING` 未设 = 开 8192）。
#[test]
pub fn thinking_effort_env_maps_to_budget_tokens() {
    assert_eq!(
        thinking_from_env_values(Some("off"), Some("on")),
        Thinking::Disabled,
        "显式 off 优先于旧开关的 on"
    );
    assert_eq!(
        thinking_from_env_values(Some(" low "), None),
        Thinking::Budget(1_536)
    );
    assert_eq!(
        thinking_from_env_values(Some("medium"), None),
        Thinking::Budget(4_096)
    );
    assert_eq!(
        thinking_from_env_values(Some("HIGH"), None),
        Thinking::Budget(8_192),
        "大小写不敏感"
    );
    assert_eq!(
        THINKING_EFFORT_OFF, 0,
        "off 档的预算固定为 0（由 Disabled 表达）"
    );
    // 未知力度 ⇒ 旧开关生效
    assert_eq!(
        thinking_from_env_values(Some("turbo"), Some("off")),
        Thinking::Disabled
    );
    // 力度缺失（未设置）⇒ 与改造前完全一致
    assert_eq!(
        thinking_from_env_values(None, None),
        Thinking::Budget(THINKING_BUDGET)
    );
    assert_eq!(
        thinking_from_env_values(Some(""), Some("on")),
        Thinking::Budget(THINKING_BUDGET)
    );
    // BE-1 P0-2：三个档位的预算值是硬上限，不许再回到旧的大数。
    assert_eq!(THINKING_EFFORT_LOW, 1_536);
    assert_eq!(THINKING_EFFORT_MEDIUM, 4_096);
    assert_eq!(THINKING_EFFORT_HIGH, 8_192);

    // 每一档都必须满足 budget_tokens < max_tokens，且答复至少还剩 8192 token。
    for budget in [
        THINKING_EFFORT_LOW,
        THINKING_EFFORT_MEDIUM,
        THINKING_EFFORT_HIGH,
    ] {
        let plan = Thinking::Budget(budget);
        assert!(
            budget < max_tokens_for(plan),
            "budget {budget} 必须小于抬高后的 max_tokens"
        );
        assert!(
            max_tokens_for(plan) >= budget + THINKING_MIN_ANSWER_TOKENS,
            "budget {budget} 必须给答复留出至少 {THINKING_MIN_ANSWER_TOKENS} token"
        );
        for endpoint in ["https://opencode.ai/inference/go", "https://api.deepseek.com"] {
            let actual = request_max_tokens("deepseek-chat", endpoint, plan);
            assert!(
                actual >= budget + 8_192,
                "端点 {endpoint} 的 max_tokens={actual} 必须 >= budget({budget}) + 8192"
            );
            assert!(
                actual >= 16_384,
                "端点 {endpoint} 开思考时 max_tokens={actual} 必须 >= 16384"
            );
        }
    }
}

/// CMD-084 P0-1：只读 explore 子代理自动降档 —— 父代理 medium/high ⇒ low；
/// 父代理 low/off ⇒ off；非 explore 角色保持父档。
#[test]
pub fn explore_subagents_downgrade_thinking_effort() {
    assert_eq!(
        subagent_thinking_plan(
            crate::subagent_role::Role::Explore,
            Thinking::Budget(THINKING_EFFORT_MEDIUM)
        ),
        Thinking::Budget(THINKING_EFFORT_LOW),
        "父代理 medium ⇒ explore 降到 low"
    );
    assert_eq!(
        subagent_thinking_plan(
            crate::subagent_role::Role::Explore,
            Thinking::Budget(THINKING_EFFORT_HIGH)
        ),
        Thinking::Budget(THINKING_EFFORT_LOW),
        "父代理 high ⇒ explore 降到 low"
    );
    assert_eq!(
        subagent_thinking_plan(
            crate::subagent_role::Role::Explore,
            Thinking::Budget(THINKING_EFFORT_LOW)
        ),
        Thinking::Disabled,
        "父代理 low ⇒ explore 直接关档"
    );
    assert_eq!(
        subagent_thinking_plan(crate::subagent_role::Role::Explore, Thinking::Disabled),
        Thinking::Disabled,
        "父代理 off ⇒ explore 保持 off"
    );
    for role in [
        crate::subagent_role::Role::General,
        crate::subagent_role::Role::Coding,
        crate::subagent_role::Role::Review,
        crate::subagent_role::Role::Research,
    ] {
        assert_eq!(
            subagent_thinking_plan(role, Thinking::Budget(THINKING_EFFORT_HIGH)),
            Thinking::Budget(THINKING_EFFORT_HIGH),
            "{} 必须保留父代理的思考档",
            role.as_str()
        );
    }
}

/// 「按轮思考覆盖」：`off` / `low` / `medium` 三档（Batch 21 起桌宠可选上限），
/// 其余值一律 `None`（用全局开关）。按轮「开高档」刻意不支持 —— 全局开关已经能开。
#[test]
pub fn per_turn_thinking_override_caps_the_pet_tier_only() {
    for off in ["off", " 0 ", "false"] {
        assert_eq!(
            thinking_override_from(Some(off)),
            Some(Thinking::Disabled),
            "{off} 应为「按轮关」"
        );
    }
    assert_eq!(
        thinking_override_from(Some("low")),
        Some(Thinking::Budget(THINKING_EFFORT_LOW))
    );
    assert_eq!(
        thinking_override_from(Some(" MEDIUM ")),
        Some(Thinking::Budget(THINKING_EFFORT_MEDIUM))
    );
    for other in ["on", "", "8192", "whatever", "high"] {
        assert_eq!(thinking_override_from(Some(other)), None, "{other:?} 不该覆盖");
    }
    assert_eq!(thinking_override_from(None), None, "不带字段 ⇒ 用全局开关");
}

/// stdin 输入类型判定（2026-10-11）：compact 必须被识别；既有三种不变；
/// 未知 / 缺 type 仍落 Unknown（主循环照旧打「忽略输入类型」）。
#[test]
pub fn stdin_input_types_are_classified() {
    assert!(matches!(stdin_kind(&json!({"type":"user"})), StdinKind::User));
    assert!(matches!(
        stdin_kind(&json!({"type":"set_history"})),
        StdinKind::SetHistory
    ));
    assert!(matches!(
        stdin_kind(&json!({"type":"control_response"})),
        StdinKind::ControlResponse
    ));
    assert!(matches!(
        stdin_kind(&json!({"type":"compact"})),
        StdinKind::Compact
    ));
    assert!(matches!(
        stdin_kind(&json!({"type":"pause"})),
        StdinKind::Pause
    ));
    assert!(matches!(
        stdin_kind(&json!({"type":"network_refresh"})),
        StdinKind::NetworkRefresh
    ));
    assert!(matches!(
        stdin_kind(&json!({"type":"foo"})),
        StdinKind::Unknown(Some("foo"))
    ));
    assert!(matches!(stdin_kind(&json!({})), StdinKind::Unknown(None)));
}

/// 中途三态控制（§待办 3-28.1）：只有显式 `steer=insert` 的 user 被注入；
/// 其余消息（普通 user / compact）原样进 backlog；pause 只置位、不进 backlog。
#[test]
pub fn steering_splits_inserts_pause_and_backlog_in_arrival_order() {
    let (tx, rx) = mpsc::channel();
    tx.send(json!({
        "type": "user",
        "steer": "insert",
        "message": { "role": "user", "content": [{ "type": "text", "text": "换方向" }] },
    }))
    .unwrap();
    tx.send(json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": "普通提问" }] },
    }))
    .unwrap();
    tx.send(json!({"type":"pause"})).unwrap();
    tx.send(json!({"type":"compact"})).unwrap();
    let mut backlog = VecDeque::new();
    let s = drain_steering(&rx, &mut backlog);
    assert_eq!(s.inserts.len(), 1);
    assert_eq!(s.inserts[0].0, "换方向");
    assert!(s.paused);
    assert!(s.compact_focus.is_some(), "回合进行中收到 compact 应在轮首安全点消费");
    assert_eq!(backlog.len(), 1, "普通 user 消息必须原样留给主循环");
    assert!(matches!(stdin_kind(&backlog[0]), StdinKind::User));

    // 插入消息压进 history 后必须是**新的一条 user**（不改上一条 tool_result）。
    let mut history = vec![json!({"role":"user","content":[
        {"type":"tool_result","tool_use_id":"t1","content":"ok"}
    ]})];
    push_steering_message(&mut history, "换方向", &[]);
    assert_eq!(history.len(), 2);
    assert_eq!(history[1]["role"], "user");
    assert_eq!(history[1]["content"][0]["text"], "换方向");
    assert_eq!(history[0]["content"][0]["tool_use_id"], "t1");
}

// ── CMD-038：回合级取消（`TURN_CANCEL`）────────────────────────

/// `TURN_CANCEL` 是**进程级**事实，本模块的几条取消测试必须串行跑。
pub static CANCEL_TEST_LOCK: Mutex<()> = Mutex::new(());

// Plan A·P2：`approval.rs` 的审批等待测试与本模块共用这把锁（`TURN_CANCEL` 是进程级事实），
// 故放宽到 `pub(crate)`，锁与语义原样不动。
pub fn cancel_test_guard() -> std::sync::MutexGuard<'static, ()> {
    CANCEL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 置位 / 复位 / 句柄读写必须是**同一份事实**：置位后静态量与 `Arc` 句柄都读到 true。
///
/// 这条钉住的是「两处各存一份状态」这个最可能的退化：那样 stdin 线程置位、
/// `ForkSpec` 看到的却还是 false，前台子代理照跑不误。
#[test]
pub fn turn_cancel_flag_and_handle_are_one_fact() {
    let _g = cancel_test_guard();
    clear_turn_cancel();
    let handle = turn_cancel_handle();
    assert!(!turn_cancelled());
    assert!(!handle.load(Ordering::SeqCst));

    request_turn_cancel();
    assert!(turn_cancelled(), "静态量必须被置位");
    assert!(handle.load(Ordering::SeqCst), "ForkSpec 看到的句柄必须同时为真");

    clear_turn_cancel();
    assert!(!turn_cancelled());
    assert!(!handle.load(Ordering::SeqCst));
}

/// `TURN_ACTIVE` 必须只在 `run_query` 内部为真，退出（含提前 `return` / panic
/// 之外的任意路径）后立刻复位。
///
/// stdin 线程那条兜底判的就是它：为真 ⇒ 本轮自己会发 `result`，别插手；为假 ⇒
/// 已经空闲，必须补发合成 `result{subtype:stopped}`，否则前端永远停在「正在停止…」。
/// 退化的后果是单向的 —— 忘记复位会让兜底永远不触发，正好是那个 bug 本身。
#[test]
pub fn turn_active_is_true_only_inside_a_turn() {
    let _g = cancel_test_guard();
    assert!(!turn_active(), "测试起点必须空闲");
    {
        let _guard = TurnActiveGuard::arm();
        assert!(turn_active(), "进入回合后必须为真");
    }
    assert!(!turn_active(), "守卫 Drop 之后必须复位（提前 return 也走这条路）");
}

/// 退避等待必须**在取消后立刻返回 true**，不许等满整个退避；
#[test]
pub fn sleep_or_cancel_aborts_promptly_on_cancel() {
    let _g = cancel_test_guard();
    clear_turn_cancel();
    // 没被取消：睡满 150ms（大于 100ms 的时间片，走过一次「看标志」）。
    let t0 = Instant::now();
    assert!(!sleep_or_cancel(Duration::from_millis(150)));
    assert!(t0.elapsed() >= Duration::from_millis(150));

    // 另一个线程在 50ms 后按下停止：必须**在一个时间片内**返回，而不是等满 5s。
    let t1 = Instant::now();
    let ticker = thread::spawn(|| {
        thread::sleep(Duration::from_millis(50));
        request_turn_cancel();
    });
    assert!(sleep_or_cancel(Duration::from_secs(5)), "取消后必须返回 true");
    ticker.join().unwrap();
    assert!(
        t1.elapsed() < Duration::from_secs(1),
        "取消必须立刻生效，实测 {:?}",
        t1.elapsed()
    );
    clear_turn_cancel();
}

/// 快速取消会抢在 `drain_steering` 之前收口，队列里可能留着一条 `pause`：
/// 它必须被丢掉，**否则下一次提问一进轮首就自我暂停**；其他消息一条都不许丢。
#[test]
pub fn cancelled_turn_drops_only_stale_pauses() {
    let _g = cancel_test_guard();
    let (tx, rx) = mpsc::channel();
    tx.send(json!({"type":"pause"})).unwrap();
    tx.send(json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": "下一问" }] },
    }))
    .unwrap();
    tx.send(json!({"type":"pause"})).unwrap();
    tx.send(json!({"type":"compact"})).unwrap();
    let mut backlog = VecDeque::new();
    let dropped = drain_cancelled_pauses(&rx, &mut backlog);
    assert_eq!(dropped, 2, "两条 pause 都必须被丢");
    assert_eq!(backlog.len(), 2, "非 pause 消息必须原样留给主循环");
    assert!(matches!(stdin_kind(&backlog[0]), StdinKind::User));
    assert!(matches!(stdin_kind(&backlog[1]), StdinKind::Compact));
}

/// 「停止」只杀**前台**命令：已移交后台的那条必须原封不动（用户从待办清单单独取消）。
///
/// 表是进程级全局量，测完清空，避免影响其他用例。
#[test]
pub fn pause_stops_foreground_shells_but_spares_backgrounded_ones() {
    let _g = cancel_test_guard();
    let fg = Arc::new(tools::ShellControl::new("tool-fg"));
    let bg = Arc::new(tools::ShellControl::new("tool-bg"));
    bg.handed_off.store(true, Ordering::Relaxed);
    {
        let mut m = SHELL_CONTROLS.lock().unwrap_or_else(|e| e.into_inner());
        m.clear();
        m.insert("tool-fg".to_string(), Arc::clone(&fg));
        m.insert("tool-bg".to_string(), Arc::clone(&bg));
    }
    assert_eq!(stop_foreground_shells(), 1, "只有前台那一条该被置位");
    assert!(fg.stop.load(Ordering::Relaxed), "前台命令必须被置 stop");
    assert!(
        !bg.stop.load(Ordering::Relaxed),
        "已移交后台的命令不许被回合级停止顺手杀掉"
    );
    {
        let mut m = SHELL_CONTROLS.lock().unwrap_or_else(|e| e.into_inner());
        m.clear();
    }
}

pub fn call(name: &str) -> (String, String, Value) {
    ("id".into(), name.into(), json!({}))
}

/// 技能调用（`Skill` 的入参指向哪个技能决定它是不是子代理）
pub fn skill_call(key: &str) -> (String, String, Value) {
    ("id".into(), "Skill".into(), json!({ "skill": key }))
}

/// 把一轮调用解析成 `plan_tool_batches()` 要的 `subagents` 切片（判定只算一次）
pub fn subagents<'a>(
    calls: &[(String, String, Value)],
    skills: &'a [skills::Skill],
) -> Vec<Option<SubagentCall<'a>>> {
    calls.iter().map(|(_, n, i)| subagent_call(n, i, skills)).collect()
}

/// 批次切分：区间无缝覆盖全部调用，且**只读批绝不跨越写类调用**
#[test]
pub fn batches_never_span_a_writing_call() {
    let calls = vec![
        call("Read"),
        call("Grep"),
        call("Write"), // 写类：必须打断只读批
        call("Read"),
        call("Glob"),
    ];
    let none = subagents(&calls, &[]);
    let batches = plan_tool_batches(&calls, &none);

    // 区间必须无缝覆盖 [0, len)
    assert_eq!(batches[0].1.start, 0);
    assert_eq!(batches.last().unwrap().1.end, calls.len());
    for w in batches.windows(2) {
        assert_eq!(w[0].1.end, w[1].1.start, "相邻批之间不许有空隙/重叠");
    }

    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0], (BatchKind::ReadOnly, 0..2), "Read+Grep 连续只读 → 并行批");
    assert_eq!(batches[1], (BatchKind::Serial, 2..3), "Write 必须独占一批");
    assert_eq!(batches[2], (BatchKind::ReadOnly, 3..5));
}

/// 单元素的只读段不标并行（省一次线程 spawn，行为与串行完全一致）
#[test]
pub fn single_read_only_call_is_not_marked_parallel() {
    for calls in [
        vec![call("Read")],
        vec![call("Cmd"), call("Read")],
        vec![call("Read"), call("Cmd")],
    ] {
        let none = subagents(&calls, &[]);
        for (kind, _) in plan_tool_batches(&calls, &none) {
            assert_eq!(kind, BatchKind::Serial, "批内只有一个只读调用时不该标并行");
        }
    }
    assert!(plan_tool_batches(&[], &[]).is_empty());
}

/// `Agent` 与 fork 技能是**同一族**（都要 `cfg` + 独立工具循环），
/// 所以连续的它们合成**同一个** `Subagent` 批；inline 技能不是子代理。
#[test]
pub fn consecutive_subagents_form_one_parallel_batch() {
    let skills = vec![
        skills::test_skill("forked", "---\nname: forked\ncontext: fork\n---\nbody"),
        skills::test_skill("inline", "---\nname: inline\n---\nbody"),
    ];

    // 两个 Agent 相邻 ⇒ 一个 Subagent 批
    let calls = vec![call("Agent"), call("Agent")];
    let subs = subagents(&calls, &skills);
    assert_eq!(plan_tool_batches(&calls, &subs), vec![(BatchKind::Subagent, 0..2)]);

    // fork 技能与 Agent 同类，相邻也是同一批（三种写法混着来）
    let calls = vec![call("Agent"), skill_call("forked"), skill_call("forked")];
    let subs = subagents(&calls, &skills);
    assert_eq!(plan_tool_batches(&calls, &subs), vec![(BatchKind::Subagent, 0..3)]);

    // inline 技能与 Read 同级 ⇒ 不是子代理；未知技能回落普通通道（由 Skill 自己报错）
    let calls = vec![skill_call("inline"), skill_call("nope")];
    let subs = subagents(&calls, &skills);
    assert!(subs.iter().all(Option::is_none), "inline / 未知技能不得当子代理");
}

/// 单个子代理不标并行（与只读批同一条不变量：单元素段省掉线程 spawn）
#[test]
pub fn single_subagent_is_not_marked_parallel() {
    let calls = vec![call("Agent")];
    let subs = subagents(&calls, &[]);
    assert_eq!(plan_tool_batches(&calls, &subs), vec![(BatchKind::Serial, 0..1)]);
}

/// 子代理可能写文件 / 跑命令 ⇒ 与前后调用之间存在**真实的先后依赖**，
/// 子代理批与只读批都必须被别的调用打断，谁也不许跨过去重排。
#[test]
pub fn subagent_batches_break_on_either_side() {
    let skills = vec![skills::test_skill("f", "---\nname: f\ncontext: fork\n---\nbody")];
    // Agent, Read, Agent, fork ⇒ 两个单元素串行批 + 末尾的子代理批
    let calls = vec![call("Agent"), call("Read"), call("Agent"), skill_call("f")];
    let subs = subagents(&calls, &skills);
    assert_eq!(
        plan_tool_batches(&calls, &subs),
        vec![
            (BatchKind::Serial, 0..1),
            (BatchKind::Serial, 1..2),
            (BatchKind::Subagent, 2..4),
        ]
    );

    // 反过来：只读批也不许跨过中间的 Agent
    let calls = vec![call("Read"), call("Grep"), call("Agent"), call("Read"), call("Glob")];
    let subs = subagents(&calls, &skills);
    assert_eq!(
        plan_tool_batches(&calls, &subs),
        vec![
            (BatchKind::ReadOnly, 0..2),
            (BatchKind::Serial, 2..3),
            (BatchKind::ReadOnly, 3..5),
        ]
    );
}

/// 图片附件（A8）：**只认魔术字节**、按路径读字节转 base64、失败与超限都如实上报。
#[test]
pub fn image_blocks_are_resolved_by_path_and_limited() {
    // 类型判定只看字节，不看扩展名
    assert_eq!(
        image_media_type(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0]),
        Some("image/png")
    );
    assert_eq!(image_media_type(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
    assert_eq!(image_media_type(b"GIF89a....."), Some("image/gif"));
    assert_eq!(
        image_media_type(b"RIFF____WEBPVP8 "),
        Some("image/webp"),
        "WebP 要同时看 RIFF 与 WEBP 两处"
    );
    assert_eq!(image_media_type(b"BM......"), None, "BMP 不该被放行");
    assert_eq!(image_media_type(b"II*\0"), None, "TIFF 不该被放行");
    assert_eq!(image_media_type(b"not an image"), None);

    // BMP 不再被「跳过」：读进来就转成 PNG 发给端点（用户 2026-12-05 口径）。
    let mut bmp_path = std::env::temp_dir();
    bmp_path.push(format!("lunac-bmp-{}.bmp", std::process::id()));
    ::image::RgbaImage::from_pixel(6, 4, ::image::Rgba([12, 34, 56, 255]))
        .save_with_format(&bmp_path, ::image::ImageFormat::Bmp)
        .expect("写测试 BMP");
    let bmp_block = json!({
        "type": "image",
        "source": { "type": "file", "path": bmp_path.to_string_lossy().to_string() },
    });
    let (bmp_blocks, bmp_notes) = collect_image_blocks(&[bmp_block]);
    assert!(bmp_notes.is_empty(), "BMP 不该再产生「附件被跳过」");
    assert_eq!(bmp_blocks.len(), 1);
    assert_eq!(bmp_blocks[0]["source"]["media_type"], "image/png");
    let converted = base64::engine::general_purpose::STANDARD
        .decode(bmp_blocks[0]["source"]["data"].as_str().unwrap())
        .unwrap();
    assert!(
        converted.starts_with(&[0x89, b'P', b'N', b'G']),
        "转码后要是真 PNG"
    );
    assert_eq!(
        ::image::load_from_memory(&converted).unwrap().to_rgba8(),
        ::image::RgbaImage::from_pixel(6, 4, ::image::Rgba([12, 34, 56, 255])),
        "像素要逐点一致（无损伤）"
    );
    let _ = std::fs::remove_file(&bmp_path);

    let dir = std::env::temp_dir().join(format!("lunac-img-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
    let png = dir.join("real.png");
    std::fs::write(&png, &png_bytes).unwrap();
    let liar = dir.join("liar.png"); // 扩展名是 png，内容不是
    std::fs::write(&liar, b"not an image").unwrap();

    let block = |path: String| json!({ "type": "image", "source": { "type": "file", "path": path } });
    let raw = vec![
        block(png.to_string_lossy().to_string()),
        block(liar.to_string_lossy().to_string()),
        block(dir.join("missing.png").to_string_lossy().to_string()),
        block(dir.to_string_lossy().to_string()), // 目录
        json!({ "type": "image", "source": { "type": "url", "url": "https://x/y.png" } }),
    ];
    let (blocks, notes) = collect_image_blocks(&raw);

    assert_eq!(blocks.len(), 1, "五条里只有那张真 PNG 能过");
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["source"]["type"], "base64");
    assert_eq!(blocks[0]["source"]["media_type"], "image/png");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(blocks[0]["source"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, png_bytes, "base64 必须能原样还原字节");

    assert_eq!(notes.len(), 4, "四种失败各自成一条说明（不静默丢）");
    assert!(
        notes
            .iter()
            .all(|n| n.get("reason").and_then(Value::as_str).is_some_and(|r| !r.is_empty())),
        "每条说明都要有非空 reason"
    );

    // 张数上限：超出的进说明，已收下的顺序不变
    let many: Vec<Value> = (0..MAX_IMAGE_FILES + 2)
        .map(|_| block(png.to_string_lossy().to_string()))
        .collect();
    let (blocks, notes) = collect_image_blocks(&many);
    assert_eq!(blocks.len(), MAX_IMAGE_FILES);
    assert_eq!(notes.len(), 2);
    assert!(
        notes[0]["reason"].as_str().unwrap_or_default().contains("more than"),
        "超出上限的说明要写清是张数问题"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Read 遇图哨兵：`read()` 返回的标记文本会被 `tool_result_block` 换成 `[text, image]`
/// 块；路径不可读时退回纯文本，绝不把「哨兵 + 乱码」泄给模型。
#[test]
pub fn read_image_sentinel_becomes_image_block() {
    let dir = std::env::temp_dir().join(format!("lunac-read-img-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 7, 7, 7];
    let png = dir.join("shot.png");
    std::fs::write(&png, &png_bytes).unwrap();

    let note = "[image image/png, 0 KB] look at it directly; this line is only metadata.";
    let text = format!("{}{}\n{}\n", tools::IMAGE_SENTINEL, png.display(), note);
    let blk = tool_result_block("Read", "t1", text, false);
    assert_eq!(blk["type"], "tool_result");
    let content = blk["content"].as_array().expect("哨兵命中应产出块数组");
    assert_eq!(content.len(), 2, "先是说明文本，再是图片块");
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], note);
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["source"]["type"], "base64");
    assert_eq!(content[1]["source"]["media_type"], "image/png");

    // 路径不存在 ⇒ 退回纯文本
    let missing =
        format!("{}{}\n note\n", tools::IMAGE_SENTINEL, dir.join("nope.png").display());
    let blk = tool_result_block("Read", "t2", missing, false);
    assert!(blk["content"].is_string(), "读图失败应退回字符串内容");

    // 普通文本照旧、is_error 时不走哨兵
    assert_eq!(tool_result_block("Read", "t3", "hello".into(), false)["content"], "hello");
    let as_err = format!("{}{}\n note\n", tools::IMAGE_SENTINEL, png.display());
    assert!(tool_result_block("Read", "t4", as_err, true)["content"].is_string());

    std::fs::remove_dir_all(&dir).ok();
}

// ── E1 子代理内部过程转发：数据通道契约（2026-10-16）──────────────────
//
// 纯逻辑单测：`SubtaskForward::events()` 不碰 stdout，直接钉住「标识 / 类别 / 保序 /
// 单条与整段上限 / 静默」五条不变量。真实发送走 `send()`（薄到只有一句 `for emit`）。

/// 一条 assistant 内部消息 → 一个 `task_event`：带 `task_id`，块类型与顺序原样保留，
/// 字段名与主流程 `assistant` 事件**逐字对齐**（`message.content[].type` 等）。
#[test]
pub fn subtask_forward_tags_identifier_and_preserves_order() {
    let mut f = SubtaskForward::new();
    let evs = f.events(
        "task-7",
        "assistant",
        &[
            json!({"type":"thinking","thinking":"先想一下"}),
            json!({"type":"text","text":"说一句"}),
            json!({"type":"tool_use","id":"tu1","name":"Read","input":{"file_path":"a.rs"}}),
        ],
    );
    assert_eq!(evs.len(), 1, "一条内部消息 = 一个 task_event");
    let ev = &evs[0];
    assert_eq!(ev["type"], "system");
    assert_eq!(ev["subtype"], "task_event");
    assert_eq!(ev["task_id"], "task-7", "每条都必须带子任务标识");
    assert_eq!(ev["message"]["role"], "assistant");
    let c = ev["message"]["content"].as_array().unwrap();
    assert_eq!(c.len(), 3);
    assert_eq!(c[0]["type"], "thinking");
    assert_eq!(c[0]["thinking"], "先想一下");
    assert_eq!(c[1]["type"], "text");
    assert_eq!(c[2]["type"], "tool_use");
    assert_eq!(c[2]["name"], "Read");
    assert_eq!(c[2]["input"]["file_path"], "a.rs");
}

/// 工具结果消息 → user 角色 `task_event`，逐块带 `tool_use_id`；`is_error` 只在为真时出现。
#[test]
pub fn subtask_forward_carries_tool_results() {
    let mut f = SubtaskForward::new();
    let evs = f.events(
        "task-1",
        "user",
        &[
            json!({"type":"tool_result","tool_use_id":"tu1","content":"ok"}),
            json!({"type":"tool_result","tool_use_id":"tu2","content":"boom","is_error":true}),
        ],
    );
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["task_id"], "task-1");
    assert_eq!(evs[0]["message"]["role"], "user");
    let c = evs[0]["message"]["content"].as_array().unwrap();
    assert_eq!(c.len(), 2, "按调用顺序原样保留");
    assert_eq!(c[0]["type"], "tool_result");
    assert_eq!(c[0]["tool_use_id"], "tu1");
    assert!(c[0].get("is_error").is_none(), "成功结果不带 is_error");
    assert_eq!(c[1]["tool_use_id"], "tu2");
    assert_eq!(c[1]["is_error"], true);
}

/// 单条超长文本 ⇒ 按 `SUBAGENT_EVENT_ITEM_CHARS` 截断并带 `…(truncated)` 标记（不静默丢）。
#[test]
pub fn subtask_forward_truncates_long_text_with_marker() {
    let mut f = SubtaskForward::new();
    let long = "x".repeat(SUBAGENT_EVENT_ITEM_CHARS + 500);
    let evs = f.events("task-1", "assistant", &[json!({"type":"text","text":long})]);
    let text = evs[0]["message"]["content"][0]["text"].as_str().unwrap();
    assert!(text.ends_with("…(truncated)"), "超长必须带明确标记: {text}");
    assert_eq!(text.chars().count(), SUBAGENT_EVENT_ITEM_CHARS + "…(truncated)".chars().count());
}

/// 超大 tool_use 入参 ⇒ **保持对象结构**、只截断超长字符串叶子；短字段（如 `file_path`）
/// 原样存活 —— 前端据此解析改动文件、采到回退原件（E4）。
#[test]
pub fn subtask_forward_keeps_tool_input_shape_and_path() {
    let mut f = SubtaskForward::new();
    let big = "z".repeat(SUBAGENT_EVENT_ITEM_CHARS * 2);
    let evs = f.events(
        "task-1",
        "assistant",
        &[json!({
            "type":"tool_use","id":"t","name":"Write",
            "input":{"file_path":"C:\\a\\b.rs","content":big}
        })],
    );
    let input = &evs[0]["message"]["content"][0]["input"];
    assert!(input.is_object(), "入参必须保持对象，否则路径解析不出来: {input}");
    assert_eq!(input["file_path"], "C:\\a\\b.rs", "短路径字段须原样存活");
    let content = input["content"].as_str().unwrap();
    assert!(content.ends_with("…(truncated)"), "超长内容须带标记: {content}");
    assert_eq!(
        content.chars().count(),
        SUBAGENT_EVENT_ITEM_CHARS + "…(truncated)".chars().count()
    );
}

/// 整段超预算 ⇒ 发**一条** `truncated:true` 标记后**不再出内容事件**（封顶 + 明确标记）。
#[test]
pub fn subtask_forward_total_budget_marks_then_stops() {
    let mut f = SubtaskForward::new();
    let chunk = "y".repeat(SUBAGENT_EVENT_ITEM_CHARS * 3);
    let mut content_events = 0;
    let mut markers = 0;
    for _ in 0..20 {
        for ev in f.events(
            "task-1",
            "assistant",
            &[
                json!({"type":"text","text":chunk}),
                json!({"type":"text","text":chunk}),
                json!({"type":"text","text":chunk}),
            ],
        ) {
            if ev.get("truncated").and_then(Value::as_bool).unwrap_or(false) {
                markers += 1;
            } else {
                assert_eq!(markers, 0, "标记之后不得再出内容事件");
                content_events += 1;
            }
        }
    }
    assert!(content_events > 0, "预算内应有内容事件");
    assert_eq!(markers, 1, "整段预算用尽只发一条标记");
}

/// 整段上限须与「子代理轮数上限」**匹配**（防止后人再把整段上限调回与轮数脱节的过小值）：
/// 至少要覆盖 `MAX_SUBAGENT_ROUNDS` 轮 × 每轮最多 2 条转发消息 × 单条上限
/// `SUBAGENT_EVENT_ITEM_CHARS`。轮数从 8 提到 20 后，旧的 2_000_000（≈10 条满额块）会在
/// 正常的多轮子代理上更早撞顶 ⇒ 本断言把「上限 ↔ 轮数」的匹配关系钉住。
#[allow(clippy::assertions_on_constants)]
#[test]
pub fn subtask_forward_total_budget_matches_max_rounds() {
    assert!(
        SUBAGENT_EVENT_TOTAL_CHARS >= MAX_SUBAGENT_ROUNDS * 2 * SUBAGENT_EVENT_ITEM_CHARS,
        "整段上限须覆盖「轮数上限 × 每轮 2 条 × 单条上限」：{} < {}",
        SUBAGENT_EVENT_TOTAL_CHARS,
        MAX_SUBAGENT_ROUNDS * 2 * SUBAGENT_EVENT_ITEM_CHARS,
    );
}

/// 转发策略（单一真相源）：`Agent` 工具调用与 fork 技能都开（前端都有落点）、后台复盘保持静默
///（静默不变量：无人值守的后台过程零 `task_event`）。
#[test]
pub fn subtask_forward_policy_per_path() {
    assert!(
        subtask_forwarder(AGENT_EMIT_SUBTASK).is_some(),
        "用户可见的 Agent 工具调用必须转发"
    );
    assert!(
        subtask_forwarder(FORK_SKILL_EMIT_SUBTASK).is_some(),
        "fork 技能现在也转发内部过程"
    );
    assert!(
        subtask_forwarder(REVIEW_EMIT_SUBTASK).is_none(),
        "后台复盘必须保持零 task_event"
    );
}

// ── 子代理撞墙：轮数上限 / 收口提示 / 部分报告可见性（2026-10-16）──────────

/// 行为证据 ①＋④（CMD-084 收紧）：默认硬上限 = 15 轮（explore 由角色取 10），
/// 复盘 fork 仍 4 轮且保持静默。
#[test]
#[allow(clippy::assertions_on_constants)]
pub fn subagent_round_ceiling_is_15_and_review_stays_4_silent() {
    assert_eq!(MAX_SUBAGENT_ROUNDS, 15, "子代理默认硬上限应为 15");
    assert_eq!(MAX_REVIEW_ROUNDS, 4, "复盘 fork 的轮数上限必须保持 4");
    assert!(!REVIEW_EMIT_SUBTASK, "复盘 fork 必须保持静默（零 task_event）");
    assert!(AGENT_EMIT_SUBTASK && FORK_SKILL_EMIT_SUBTASK, "前台两条路径都转发");
}

/// CMD-084 P0-1：`explore` 软收口在第 6 轮、硬上限第 10 轮；实现类 10/15。
#[test]
pub fn explore_subagent_soft_wrap_fires_at_round_six() {
    let (soft, hard) = crate::subagent_role::Role::Explore.round_caps();
    assert_eq!((soft, hard), (6, 10));
    let due: Vec<usize> = (1..=hard)
        .filter(|round| subagent_soft_wrap_due(*round, soft))
        .collect();
    assert_eq!(due, vec![6], "软收口只在第 6 轮触发一次");

    let (soft, hard) = crate::subagent_role::Role::Coding.round_caps();
    assert_eq!((soft, hard), (10, 15));
    assert!(subagent_soft_wrap_due(10, soft));
    assert!(!subagent_soft_wrap_due(9, soft));
}

/// 行为证据 ②：收口提示**恰在倒数第二轮**（`round == max_rounds - 1`）注入一次，
/// 且只拼进那一轮的 `tool_result` 文本内部，别的消息一个字不动。
#[test]
pub fn wrap_hint_fires_once_on_penultimate_round_only() {
    let max = MAX_SUBAGENT_ROUNDS;
    let due: Vec<usize> =
        (1..=max).filter(|r| subagent_wrap_hint_due(*r, max)).collect();
    assert_eq!(due, vec![max - 1], "只在倒数第二轮触发，且只触发一次");

    // 模拟每轮入口：只有 round == max-1 那一轮末条 tool_result 被改。
    let mut history = vec![
        json!({"role":"user","content":[{"type":"text","text":"task"}]}),
        json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":"R1"}
        ]}),
    ];
    for round in 1..=max {
        if subagent_wrap_hint_due(round, max) {
            assert!(append_hint_to_last_tool_result(&mut history, SUBAGENT_WRAP_HINT));
        }
    }
    let blocks = history[1]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 1, "不许新增内容块");
    let text = blocks[0]["content"].as_str().unwrap();
    assert!(text.starts_with("R1\n\n"), "是拼进既有 tool_result 文本内部");
    // 按**常量原文**计数：改收口语的措辞不该让这条测试失效（2026-10-27 三段式收口）。
    assert_eq!(text.matches(SUBAGENT_WRAP_HINT).count(), 1, "全程只注入一次");
    assert_eq!(history[0]["content"][0]["text"], "task", "别的消息不许动");

    // 只有一轮的 fork 没有「最后一轮」可言 ⇒ 不注入。
    assert!(!subagent_wrap_hint_due(1, 1));
    assert!(!subagent_wrap_hint_due(0, 1));
}

/// 预算口径（2026-10-24）：缓存命中只按 1/50 计，输出按 4 倍计。
/// 旧口径下 5M cache_read 会把 300k 预算一口气吃光；新口径只算 100k。
#[test]
pub fn subagent_budget_weights_cache_read_and_output() {
    assert_eq!(subagent_usage_units(1_000, 0, 0, 0), 1_000);
    assert_eq!(subagent_usage_units(0, 100, 0, 0), 400);
    assert_eq!(subagent_usage_units(0, 0, 5_000, 0), 100);
    assert_eq!(subagent_usage_units(0, 0, 0, 400), 500);
    assert_eq!(subagent_usage_units(0, 0, 5_000_000, 0), 100_000);
}

/// 收口线：预算用掉 80% 即触发（与轮数倒数第二取先到者）。
#[test]
pub fn budget_wrap_fires_at_eighty_percent() {
    let budget = SUBAGENT_BUDGET_TOKENS;
    assert!(!subagent_budget_wrap_due(0, budget));
    assert!(!subagent_budget_wrap_due(budget * 79 / 100, budget));
    assert!(subagent_budget_wrap_due(budget * 80 / 100, budget));
    assert!(subagent_budget_wrap_due(budget, budget));
    assert!(!subagent_budget_wrap_due(10, 0), "零预算不应反复触发");
}

/// 角色常驻（§待办 3-22 分片 4）：旧会话**原样前置**、本轮提问**恰好是最后一条**。
/// 顺序错了子代理会把上一轮的报告当成本轮的答案。
#[test]
pub fn subagent_seed_history_appends_the_prompt_after_the_resumed_turns() {
    let prompt = "next task";
    let fresh = subagent_seed_history(&[], prompt);
    assert_eq!(fresh.len(), 1, "没有旧会话时与改造前完全一致");
    assert_eq!(fresh[0]["role"], "user");
    assert_eq!(fresh[0]["content"][0]["text"], prompt);

    let prior = vec![
        json!({"role":"user","content":[{"type":"text","text":"q1"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"a1"}]}),
    ];
    let seeded = subagent_seed_history(&prior, prompt);
    assert_eq!(&seeded[..2], &prior[..], "旧消息必须逐字段前置");
    assert_eq!(seeded.len(), 3);
    assert_eq!(seeded[2]["role"], "user");
    assert_eq!(seeded[2]["content"][0]["text"], prompt);
}

/// 行为证据 ③（值部分）：`task_done.partial` 只在撞墙（`Ok` 且 `partial=true`）时为真；
/// 自然收尾（`partial=false`）与整体失败（`Err`）都不是 `true`。
#[test]
pub fn task_done_event_marks_partial_only_on_wall() {
    let full: Result<SubagentOutcome, String> = Ok(SubagentOutcome {
        text: "done".into(),
        partial: false,
        history: Vec::new(),
        spent: 0,
    });
    let ev = task_done_event("task-1", &full, 12, &Value::Null);
    assert_eq!(ev["type"], "system");
    assert_eq!(ev["subtype"], "task_done");
    assert_eq!(ev["task_id"], "task-1");
    assert_eq!(ev["ok"], true);
    assert_eq!(ev["partial"], false, "未撞墙时 partial 不为 true");
    assert_eq!(ev["ms"], 12);
    assert!(
        ev.get("agent_name").is_none(),
        "无专职字段时事件形状必须与改造前一致"
    );

    let wall: Result<SubagentOutcome, String> = Ok(SubagentOutcome {
        text: "partial".into(),
        partial: true,
        history: Vec::new(),
        spent: 0,
    });
    let ev = task_done_event("task-2", &wall, 34, &Value::Null);
    assert_eq!(ev["ok"], true, "撞墙仍是 Ok 分支 ⇒ ok 为真");
    assert_eq!(ev["partial"], true, "撞墙时 partial 必须为 true");

    let err: Result<SubagentOutcome, String> = Err("boom".into());
    let ev = task_done_event("task-3", &err, 5, &Value::Null);
    assert_eq!(ev["ok"], false);
    assert_eq!(ev["partial"], false, "失败不是「部分报告」");
}
