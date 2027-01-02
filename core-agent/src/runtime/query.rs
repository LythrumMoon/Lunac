// query（自 lib.rs 机械拆出，零行为变更）。
use super::*;

pub(crate) fn run_query(
    cfg: &Cfg,
    history: &mut Vec<Value>,
    // 上一次请求的 history 逐条指纹（**跨提问**存活，见 `main()` 里那处声明的注释）：
    // 每问的首请求因此能和**上一问的末请求**比，A16 的判据才立得住。
    prev_hist_hashes: &mut Vec<u64>,
    // 第几次用户提问（只进日志：`请求前缀` / `请求用量` 两行都带它）
    question_seq: u64,
    // S2 检查点是否开启（`--checkpoint` / `--resume` / `--continue`）；也决定中间态是否落盘。
    checkpointing: bool,
    // 审批 / 工作区口径（随中间态检查点一起落盘）。
    approval: &checkpoint::ApprovalContext,
    // 任务级预算（跨提问累计，见 `TaskBudget`）。`0` = 关闭 ⇒ 本参数全程只记录不拦。
    task_budget: &mut TaskBudget,
    prompt: &str,
    raw_images: &[Value],
    tctx: &tools::Ctx,
    tool_defs: &[Value],
    tool_names: &[String],
    ask_permission: bool,
    mut mcp_bridge: Option<&mut mcp::McpSet>,
    skill_list: &[skills::Skill],
    system_prompt: &str,
    subagent_system: &str,
    // 上下文块（长期记忆，见 `context_block_message`）。**不在 system 里**
    // —— 它随本问幂等注入 history 开头（2026-10-06，M2-16 方案 D）。
    // 可变：压缩边界会重读记忆并**写回**它（`refresh_memory_snapshot`，§待办 3-9 C）——
    // 全局轮传的是主循环跨提问持有的那一份，写回后下一轮才不会退回旧快照。
    ctx_block: &mut Option<Value>,
    // 「按轮思考覆盖」（2026-10-09）：`Some(_)` = 本条提问**只用这个形态**（不读全局开关；
    // 400 降级也只在本轮内前进、**不写回** `cfg.thinking` 缓存）；`None` = 用全局开关（现状）。
    thinking_override: Option<Thinking>,
    // ── 中途三态控制（§待办 3-28.1）──────────────────────────────
    // stdin 的接收端：**只在轮首** `try_recv` 一次（见 `drain_steering`）。不用
    // `recv_timeout` —— 回合不能被「没有输入」拖慢。
    steer_rx: &mpsc::Receiver<Value>,
    // 回合中分流出来的**非插入**消息（set_history / 普通 user / …）：本回合不处理，
    // 原样留给主循环，保证不丢、不乱序。
    steer_backlog: &mut VecDeque<Value>,
    // Phase-1 Harness（CMD-083）：会话级生命周期 / 事件 / 指标 / 前缀指纹记账。
    harness: &mut harness::SessionHarness,
) {
    let started = Instant::now();
    // CMD-083：显式开启 Turn（同时清空上一轮的 TurnOverlay，保证非累积）。
    harness.begin_turn();
    // Phase 8 · Wave P8-0：本回合的零开销遥测采集器（纯内存，回合末才落一次盘）。
    let mut turn_telemetry = telemetry::TelemetryCollector::new(session_id(), &tctx.cwd);
    // M7：每个用户回合 = 一条持久化 run；工具级 pending/committed 由 `run_one_tool` 写。
    let mut turn_guard = journal::begin_turn(session_id(), question_seq, prompt);
    // CMD-086：`LUNAC_CHECKPOINT_FILE` 开启时，轮首落一份 `running` 快照。
    write_turn_checkpoint(harness, &tctx.cwd, "running", 0);
    // CMD-053：本回合的**存在性**标记。stdin 线程靠它区分「这一轮会自己发 result」
    // 与「已经空闲，得补发一条合成 stopped」—— 少了它，空闲时按停止就是永久转圈。
    // RAII：`run_query` 的十几条收口分支（含提前 return）都自动复位。
    let _turn_active = TurnActiveGuard::arm();
    // 本条提问的思考覆盖（可变：400 降级时在本轮内推进）。
    let mut thinking_override = thinking_override;
    emit_init(&cfg.model, tool_names, system_prompt, ctx_block.as_ref());

    // 写侧工具是否真的在池里（= 条件注册的结果；压缩边界刷新记忆时，注入文案里的
    // 「用 `Remember` 追加」必须与它同源，见 §11 规则 56「停注与注册必须同源」）。
    let remember_on = tool_names.iter().any(|n| n == "Remember");
    let pet_growth_on = tool_names.iter().any(|n| n == "PetGrowth");

    // 图片附件（A8）：先按路径解析成 base64 块，再在 init 之后**如实上报**没能发出的那些
    // （放在 init 之后是因为前端的状态机要由 init 推进到本轮，提示行才有地方落）。
    let (image_blocks, image_notes) = collect_image_blocks(raw_images);
    if !image_notes.is_empty() {
        for n in &image_notes {
            log::warn(format!(
                "附件未随本轮发送: {}（{}）",
                n.get("path").and_then(Value::as_str).unwrap_or("?"),
                n.get("reason").and_then(Value::as_str).unwrap_or("?"),
            ));
        }
        emit(json!({ "type": "system", "subtype": "attachment_note", "skipped": image_notes }));
    }
    if !image_blocks.is_empty() {
        let b64_kb: usize = image_blocks
            .iter()
            .map(|b| {
                b.pointer("/source/data")
                    .and_then(Value::as_str)
                    .map(str::len)
                    .unwrap_or(0)
            })
            .sum::<usize>()
            .div_ceil(1024);
        log::info(format!(
            "图片附件 {} 张（base64 合计约 {} KB）随本轮提问发出",
            image_blocks.len(),
            b64_kb
        ));
    }

    // 单条输入过长就直接截断：一次粘贴可能把整个上下文窗口顶爆，
    // 与其让端点 400 不如先留个明确的截断标记。
    let prompt_owned;
    let prompt = if prompt.chars().count() > MAX_USER_CHARS {
        elog!("[agent] 用户输入过长（> {MAX_USER_CHARS} 字符），已截断");
        prompt_owned = format!(
            "{}\n\n[truncated: input exceeded {MAX_USER_CHARS} chars]",
            prompt.chars().take(MAX_USER_CHARS).collect::<String>()
        );
        prompt_owned.as_str()
    } else {
        prompt
    };

    // 「先解释后执行」闸（2026-11-05）：逐轮判定，不写全局状态、不新增事件；
    // 下一轮用户确认后自然解除（新的 prompt 重新计算）。
    let explain_first = explain_first_requested(prompt) && explain_first_enabled();
    // 回合状态机：每轮从 Idle 起步，再进「只读计划轮（先解释）」或「正常执行轮」。
    let mut turn_phase = TurnPhase::Idle;
    set_turn_phase(
        &mut turn_phase,
        if explain_first {
            TurnPhase::Planning
        } else {
            TurnPhase::Executing
        },
        question_seq,
    );
    if explain_first {
        log::info("explain-first 闸：本轮按只读计划轮处理（写类工具会在审批前被拒）");
    }

    // ── 上下文块幂等注入（2026-10-06，M2-16 方案 D）────────────────────
    // 注在 history **开头**（位置选择的理由见 `context_block_message`）。
    // 做法：先摘掉任何在册的旧注入块、再把本轮这块放到开头 —— 于是
    //   · 全局轮（块内容**只在压缩边界**才变）：稳态下与「只注一次」逐字节等价，缓存不变量不受影响；
    // 做法：先摘掉任何在册的旧注入块、再把本轮这块放到开头 —— 于是
    //   · `set_history`（回退 / 恢复会话）整份换掉 history 后，这里能把它补回去
    // 做法：先摘掉任何在册的旧注入块、再把本轮这块放到开头 —— 于是
    // **必须排在 `base` 之前**：`base` 是「本轮压入的消息」的起点，注入的这条不属于本轮。
    if let Some(cb) = ctx_block.as_ref() {
        history.retain(|m| !is_context_block_msg(m));
        history.insert(0, cb.clone());
    }

    // Batch V4-1：新用户轮开始前，清掉上一轮（已完成轮次）的 thinking /
    // reasoning_content，防止多轮会话里思考块越长越大；当前轮内的 thinking 在
    // 工具往返之间保留（见 hist.push 与 protocol::push_openai_message）。
    if history_has_thinking(history) {
        let stripped = strip_all_thinking_from_history(history);
        if stripped > 0 {
            log::info(format!(
                "跨回合思考清理：从已完成轮次移除 {stripped} 个 thinking/reasoning 块"
            ));
        }
    }

    // 回滚锚点：本轮压入的所有消息（user / assistant / tool_result）都在其后。
    // 压缩会丢掉历史开头的消息，锚点需同步左移（见 compact_history 的返回值）。
    let mut base = history.len();

    // ── P0.2：空会话裸重试前置短路 ───────────────────────────────
    // 「继续」/「再试一次」在**没有上一轮**时没有任何主语可依：模型只能靠扫目录去猜，
    // 猜出来的任务还会进记忆。这里在入口直接回一句提示，零工具调用、零请求、零记忆写入。
    // 带图片附件的「继续」不算：附件本身就是主语（`image_blocks` 非空即放行）。
    if image_blocks.is_empty() && is_bare_retry_without_context(has_conversation_history(history), prompt)
    {
        finish_bare_retry(history, base, started, harness, &mut turn_guard, tctx);
        return;
    }

    // 文本在前、图片按原顺序在后（端点侧图文顺序有语义；且 history 第一条**必须**是
    // 文本块 —— 前缀缓存与前端的标题推导都吃这条不变量，见 §11 规则 18 ①）。
    // CMD-064：**不再**在这里按 prompt 里的 Windows 路径注入「你的第一个工具调用必须是
    // SetWorkspace」。那条注入把「顺带提了一句某个日志路径」的回合也一起劫持成了切工作区，
    // 且与审批卡的语义冲突（用户没要求切换）。是否切换只由模型按系统提示词自行判断。
    let mut user_content: Vec<Value> = vec![json!({ "type": "text", "text": prompt })];
    // 2026-11-15：本轮契约锚点（用户最新要。+ 「它优先于旧计划」）。空消息不加。
    if let Some(anchor) = goal_anchor(prompt) {
        user_content.push(json!({ "type": "text", "text": anchor }));
    }
    user_content.extend(image_blocks);
    history.push(json!({
        "role": "user",
        "content": user_content,
    }));

    // Track 3.1：水位比 `ratio` 的分母是**有效输入预算**（总窗口先扣掉输出与系统提示词/
    // 工具 Schema 的固定开销），不再直接用总窗口 —— 否则大工具输出会直接顶穿上游硬上限。
    // 400 超窗后会下调运行时感知上限 ⇒ 这里用 `mut`，重试前重新取一次。
    let mut budget = effective_input_budget();

    // 子代理的工具集：剔掉 `Agent`（防递归）与两件**必须有 MCP 桥才能跑**的工具。
    // 在循环外算一次：它被所有子代理复用，因此每个子代理的 `tools` 数组逐字节一致
    // —— 多个子代理之间于是能共享端点侧的 prompt cache（它们是各自独立的会话，
    // 但前缀同形）。
    let subagent_defs: Vec<Value> = subagent_tool_defs(tool_defs);

    // 整轮累计用量（跨多次往返；前端按累计值做差，故不能只报最后一次）
    let mut in_tokens: u64 = 0;
    let mut out_tokens: u64 = 0;
    let mut cache_read: u64 = 0;
    let mut cache_create: u64 = 0;
    // 每次 API 请求的用量明细（**对账粒度**）：平台上「一次带工具的提问」就是**多行**，
    // 而本地按提问只落一行 → 命中率无法逐行对齐（见 ai-spec §11 规则 23 的粒度差提醒）。
    // 这里把每次请求的 in/read/create/out 也带上，前端写进 usage-*.jsonl。
    let mut req_log: Vec<Value> = Vec::new();
    let mut cur_in: u64 = 0;
    let mut cur_read: u64 = 0;
    let mut cur_create: u64 = 0;
    let mut cur_out: u64 = 0;

    // ── 本次提问的成本预算（2026-10-01；2026-11-02 改加权计点）──────────
    // `turn_tokens` 累计该提问内所有请求的**加权计点**（口径见
    // `DEFAULT_TURN_BUDGET_TOKENS` 与 `budget_points` 的注释）。撞到后先「续命」再
    // 清零计点；`budget_extensions` 数的是续过几次（真上限在它，不在预算值）。
    let turn_budget = turn_budget_tokens();
    let mut turn_tokens: u64 = 0;
    let mut budget_extensions = 0usize;
    // 预算触发的强制压缩：本问已用几次 / 上一次发生在第几轮（见 `should_budget_compact`）。
    let mut budget_compacts = 0usize;
    let mut last_budget_compact_round = 0usize;

    // ── 端点侧缓存冷/热（2026-10-01）────────────────────────────
    // 上次**发出请求**的时刻（不是响应返回的时刻：缓存是发出去那一刻开始算的）。
    // `None` = 本次提问还没发过请求 —— 那时保守按「热」处理（不激进压）。
    let mut last_req_at: Option<std::time::Instant> = None;
    let cache_ttl_secs = cache_ttl();

    // ── 卡住检测窗口（2026-10-01）──────────────────────────────
    // 每个元素 = 一轮的（唯一工具名, 结果指纹）。`push/take` 都按轮来，
    // 判据见 `STUCK_ROUNDS` 那一段。`stuck_hint_sent` 保证**只提示一次**。
    let mut stuck_window: std::collections::VecDeque<(String, String)> =
        std::collections::VecDeque::new();
    let mut stuck_hint_sent = false;
    // ── Todo 里程碑折叠（CMD-129B）────────────────────────────────────
    // `todo_plan` = 最近一次 `TodoWrite` 的清单；`todo_span_start` = 当前待办开始时的
    // history 长度（折叠只动这段新增消息，冻结前缀在它之前，`prefix_drifts` 恒为 0）。
    let mut todo_plan: Option<TodoPlanState> = None;
    let mut todo_span_start = history.len();
    // ── 只读探索漂移（2026-12-01）────────────────────────────────
    // 连续「没有调用 Write/Edit/NotebookEdit/ApplyPatch」的工具轮数；第 6 轮提示一次，
    // **不按轮数硬停**（大型项目几十轮只读是正常的）。见 `NO_EDIT_HINT_ROUNDS`。
    let mut no_edit_streak: usize = 0;
    // U1-A：连续「没有成功写文件」的轮数（硬闸依据）。新用户回合从 0 起算；
    // 任何写类工具成功 ⇒ 立即清零（见 `read_only_rounds_progress`）。
    let mut read_only_rounds: usize = 0;
    // V2：只读漂移阶梯提醒阶段（0 = 未提醒 / 1 = 第 10 轮轻提醒已发 / 2 = 第 16 轮强提醒已发）。
    // 写类工具成功 ⇒ 复位为 0（见下方 `round_wrote` 分支）。
    let mut read_only_nudge_stage: u8 = 0;
    // S2-P1：防只读死循环守卫 —— 连续「整轮只读」的步数，以及这一串只读步里访问过的
    // 文件 / 行区间 / 符号摘要（去重、最多 12 条）。出现任意写 / 改 / 执行类工具即归零
    // （见 `readonly_steps_progress`；第 8 步起每 4 步附一段收敛提醒）。
    let mut consecutive_readonly_steps: usize = 0;
    let mut readonly_visits: Vec<String> = Vec::new();
    // Batch V4-1：信息增益护栏 + 意图自动豁免（只读 Q&A / 审查 / 解释 / 日志诊断）。
    let read_only_intent = is_read_only_user_intent(prompt);
    let mut info_gain = InfoGainGuard::new();
    let mut no_edit_hint_sent = false;
    // ── Batch 5：模糊需求先收敛（第 3 轮，每回合最多 1 次）──────────
    // 提示词本身没有落点时才启用（见 `quality_gates::is_ambiguous_user_prompt`）。
    let ambiguous_prompt = quality_gates::is_ambiguous_user_prompt(prompt);
    let mut intent_converge_sent = false;
    // G3-2：写前 4 行契约门禁是否已经拦过一次（整回合硬幂等）。
    let mut pre_write_contract_enforced = false;
    // G3-2：本回合**所有轮次**的助手正文拼起来（契约可能写在动手前的任意一轮）。
    let mut contract_text = String::new();
    // ── Batch 5：跨层改动清单自查（收口前最多 1 次，绝不死循环）────────
    // `turn_modified_files` = 本回合写过的文件（只看写类工具入参，不扫盘）；
    // `turn_ran_ui_gate` = 本回合是否跑过 `check:ui-gate`；
    // `turn_closure_audited` 严格限一次。
    let mut turn_modified_files: Vec<PathBuf> = Vec::new();
    let mut turn_ran_ui_gate = false;
    // Plan A · P1-A：本回合是否跑过后端回归门禁（`cargo check --tests` /
    // `cargo test` / `check-backend-gate`）。跑过 ⇒ 不再提醒补跑（见跨层自查那处过滤）。
    let mut turn_ran_rust_gate = false;
    let mut turn_closure_audited = false;
    // ── Batch 25 · 轻量自查闸（单次，`LUNAC_SELF_REVIEW=0` 关）────────────
    // 严格限一次：置真后本会话不会再触发第二次（绝不循环）。
    let mut self_review_fired = false;
    // ── 外部依赖缓存空转（CMD-112）──────────────────────────────
    // 连续「本轮有工具调用命中了 `.cargo/registry` 之类缓存路径」且没写工作区文件的轮数；
    // 第 3 轮软提示、第 6 轮强提醒、第 10 轮起每 6 轮交还控制权（CMD-117）。
    // 见 `EXT_DEP_HINT_ROUNDS` / `EXT_DEP_HANDBACK_ROUNDS`。
    let mut ext_dep_streak: usize = 0;
    // 2026-12-06：同类报错循环熔断状态（防连续 14 轮死磕同一个环境报错）。
    let mut same_error_fp: Option<String> = None;
    let mut same_error_streak: usize = 0;
    // ── G4-1（P2）：长任务卡死观测 / 软引导状态机（同类报错连续 5 轮软提醒）────
    // 默认开启；`LUNAC_STALL_GUARD=0` 可关闸。纯内存状态机，见 `stall_guard.rs`。
    // 只读探索只做观测，不再硬停；重复读取的收敛交给 evidence_seen / no_progress_rounds。
    let stall_guard_on = stall_guard_enabled();
    let mut stall_guard = StallGuard::new();
    // 进展判据：同一组 Read/Glob/Grep 参数反复出现才计「无新证据」。
    let mut evidence_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut no_progress_rounds: usize = 0;
    let mut no_progress_hint_sent = false;
    // ── 工具连续失败计数。026-11-15）─────────────────────────────
    // `(工具。 连续失败轮数)`；只统计「单工具轮且结果。is_error」。判据与处置。
    // `TOOL_FAIL_HINT_ROUNDS` 那一段。`fail_hint_sent` 同样保证提示只发一次。
    let mut fail_streak: Option<(String, usize)> = None;
    let mut fail_hint_sent = false;
    let mut fail_force_handback_sent = false;
    // Batch 2B：默认只保留两条静默底线（严格死循环熔断 + 改代码后验证提醒）；
    // 旧教官式提醒默认关闭，`LUNAC_LEGACY_COACHING=1` 显式回退。
    let legacy_coach = legacy_coaching_enabled();
    let no_edit_converge_on = no_edit_converge_enabled();
    let mut loop_breaker_state = loop_breaker::LoopBreaker::new();
    let mut edit_verify = edit_verify::EditVerifyGate::new();
    let mut verify_reminder_sent = false;
    // ── 提示缓存断点。026-11-15）──────────────────────────────────
    // 端点若明确拒。`cache_control`。00），这里会被。false 并在本次提问内保。—。
    // 避免每轮都拿同一。400 再试一次。新提问重新按开关取值。
    let mut cache_markers = prompt_cache_enabled();
    // ── B 类崩塌归因（2026-09-20）：history 的**逐条**指纹 ──────────────
    // 整体 hash 只能回答「history 变没变」；而 history 每轮必然变（只追加也会变），
    // 所以它对「本侧有没有就地改写」**没有分辨力**。实测三条记录里，第 17 轮的
    // `read` 从 48000 掉到 8448，而同轮 history 只多了 3 条 / 528 字 —— 此时整体
    // hash 变了、字数也变了，按旧埋点完全无法定性是本侧改写还是端点侧淘汰。
    // 逐条指纹给出判据：`公共前缀/上轮条数`
    //   · 等于上轮条数 ⇒ 纯追加，本侧无责（read 掉了就是端点侧）；
    //   · 小于上轮条数 ⇒ **本侧就地改写了历史**，改在第 N 条，其后整段缓存必然失效。
    // **A16 起它跨提问存活**（由 `main()` 持有、按 `&mut` 传进来）：每一问的首请求
    // 直接与上一问的末请求比 —— 「两次提问之间本侧改没改 history」才能被判出来，
    // 局部声明时这里永远是 `0/0条`。
    // 直接与上一问的末请求比 —— 「两次提问之间本侧改没改 history」才能被判出来，
    // （`message_stop` 时取最后一条随用量落盘）。用 Vec 而不是标量：一来避开
    // 「赋初值后必被覆盖」的 unused_assignments 警告，二来重试路径（send 前
    // `continue` 回来会再算一次）天然留下多条，正好能看出是哪次尝试断的。
    let mut common_log: Vec<usize> = Vec::new();
    let mut final_text = String::new();
    let mut turns = 0usize;
    let mut rounds = 0usize;
    let mut hint_sent = false;
    // CMD-087：本回合已自动恢复过几次被截断的 tool_use（上限 `MAX_TRUNCATED_TOOL_RECOVERIES`）。
    let mut truncated_tool_recoveries = 0usize;
    // 本回合**连续**几次工具参数 JSON 截断/非法。独立计数：与「工具前 max_tokens」
    // 互不挤占；任何一轮成功解析出工具参数就清零（见 `StreamVerdict::Ok` 之后）。
    let mut malformed_tool_recoveries = 0usize;
    // Batch B：本回合已自动续推过几次「只预告、不发工具调用」的空转（上限 2）。
    let mut announcement_recoveries = 0usize;
    // Batch B：本回合已因 SSE 传输层瞬断重发过几次请求（上限 2，见 `MAX_SSE_RETRIES`）。
    let mut sse_retries = 0usize;
    // 中途三态控制（§待办 3-28.1）：本轮是否被用户暂停 / 插入了多少条。
    let mut paused_now = false;
    let mut steer_count = 0usize;
    // 上一轮在审批上被暂停留下的标记不能带进这一轮。
    PAUSED_AT_APPROVAL.store(false, Ordering::SeqCst);
    // CMD-038：新一轮不可能一上来就该被取消 —— 上一轮遗留的取消信号在这里清掉
    // （`main()` 的收尾路径也会清一次，这里兜住「上一轮走的是错误收尾」那条路）。
    clear_turn_cancel();

    // 调试转储开关（LUNAC_DUMP_API，默认关）：关时本问全程零开销 —— 下面的 req_id 拼接
    // 与报文序列化都被它短路（见 log::dump_api）。
    let dump_on = log::dump_api_enabled();

    // ── 任务级预算（S2 第一刀，2026-10-22）────────────────────────
    // 本问**开始前**是否已经撞顶：区分「本问内刚撞」（要收口）与「早先就撞了」
    // 本问**开始前**是否已经撞顶：区分「本问内刚撞」（要收口）与「早先就撞了」
    let task_over_at_start = task_budget.over();
    let mut task_over_hint_sent = false;
    if task_over_at_start {
        // 撞顶也可能发生在**上一问的最后一个请求**上（那时循环已结束、收口闸没机会跑）。
        // 所以「一次性上报」在这里补一次：否则用户永远看不到任何信号。
        if !task_budget.warned {
            task_budget.warned = true;
            emit(json!({
                "type": "system",
                "subtype": "budget_exhausted",
                "extensions": 0,
            }));
            log::info(format!(
                "任务级预算撞顶（{} tokens），本进程不再续命预算",
                task_budget.describe()
            ));
        }
        log::warn(format!(
            "任务级预算已用尽（{} tokens），本回合禁用预算续命（仍可作答）",
            task_budget.describe()
        ));
    }

    // CMD-100：本问已用掉的「瞬时失败重试」次数。**故意放在轮循环外**：零载荷 SSE
    // 断流要靠 `continue` 回到轮首重新发请求，若计数器随轮重置就会无限重试。
    // 每个**新鲜的**模型往返（不是重试）开始时复位到 0。
    let mut transient_attempt = 0usize;
    // CMD-100：当前这次轮首是「零载荷 SSE 断流」触发的重试，计数器必须保留。
    let mut sse_retry_pending = false;

    loop {
        if !sse_retry_pending {
            transient_attempt = 0;
        }
        sse_retry_pending = false;
        // ── 轮首安全点：中途插入 / 暂停（§待办 3-28.1）──────────────
        // 位置不变量与压缩同一处：上一批工。*全部回灌。*、下一次请。*还没。*。
        // 此处 history 是静止的 ⇒ 注入一条 user 消息不会拆坏 `tool_use` / `tool_result` 配对；
        // 反过来在工具批中途插消息会被端点直接判 400。
        let steer = drain_steering(steer_rx, steer_backlog);
        apply_steering(steer.inserts, history, question_seq, &mut steer_count);
        // 回合进行中收到 `/compact`：就在当前轮首安全点（所有 tool_result 已回灌、
        // 下一次请求尚未发出）立即压缩，不再干等整轮结束。
        if let Some(focus) = steer.compact_focus {
            let compacted = manual_compact(
                cfg,
                history,
                &tctx.cwd,
                tctx.memory_scope,
                focus.as_deref(),
            );
            base = base.min(history.len());
            if compacted {
                harness.record_compaction("manual_mid_turn");
                refresh_memory_snapshot(
                    history,
                    ctx_block,
                    mcp_bridge.as_deref_mut(),
                    remember_on,
                    pet_growth_on,
                    tctx.memory_scope,
                );
            }
        }
        if steer.paused {
            paused_now = true;
        }
        // CMD-038：快速取消的第二个安全点（第一个在 SSE 读循环里）。停在这一格意味着
        // 「上一批工具结果已全部回灌、下一次请求还没发」—— 正是能干净收口的位置。
        if turn_cancelled() {
            if !paused_now {
                let stale = drain_cancelled_pauses(steer_rx, steer_backlog);
                log::info(format!(
                    "pause=q{question_seq} at=round_head（TURN_CANCEL，丢弃 {stale} 条残留 pause）"
                ));
            }
            paused_now = true;
        }
        if paused_now {
            // 暂停 = 在安全点收口，**不回溯**已完成的工作、不丢 history；强制落一份检查点，
            // 进程退出后 `--resume` 仍能接着跑（不依赖宿主是否传了 --checkpoint）。
            log::info(format!("pause=q{question_seq} at=round_head（轮首安全点收口）"));
            set_turn_phase(&mut turn_phase, TurnPhase::Interrupted, question_seq);
            save_checkpoint(true, question_seq, task_budget.used, approval, history);
            emit(json!({ "type": "system", "subtype": "paused" }));
            break;
        }
        turns += 1;
        // CMD-083：每个模型往返 = 一个 Step（3 级生命周期的第 3 级）。
        harness.begin_step();
        // CMD-086：step 边界把**上一个 step** 记为已完成（跨重启续跑的最小进度事实）。
        write_turn_checkpoint(
            harness,
            &tctx.cwd,
            "running",
            harness.tracker.step_index.saturating_sub(1),
        );
        // 本次请求的转储关联 id：q<第几次提问>-r<本问第几个请求>。r 的序号与
        // result.usage.requests[] 同序（本问第 K 个请求 = requests[K-1]，同为本问第 K 条
        // usage_delta）；同一次请求的重试再加 -a<n> 区分（a1 = 首次尝试）。
        let dump_seq = req_log.len() + 1;
        let mut dump_attempt: u32 = 0;

        // ── 端点侧缓存还热不热（2026-10-01）──────────────────────
        // 距上次**发出请求**已超过 TTL ⇒ 端点侧那份前缀缓存本来就过期了 ⇒ 此时
        // 动历。*零额外代。*，可以让「每轮微清理」上场、并免掉滞回。
        // 动历史**零额外代价**，可以让「每轮微清理」上场、并免掉滞回。
        // `None`（本次提问还没发过请求）按「热」处理 —— 没有依据就别激进。
        let cache_cold = last_req_at
            .map(|t| t.elapsed().as_secs() >= cache_ttl_secs)
            .unwrap_or(false);

        // ── 上下文水位检查（发请求之前）─────────────────────────
        // 用上一轮实测的输入体积作基准（比按字符估算准），过了 ELIDE 水位
        // 先瘦身、过了 DROP 水位才允许丢弃。
        //
        // ── 上下文压缩（**轮首**，2026-10-27 明文化 §待办 3-16 P1-6）──────────
        //
        // **时机不变量**：这段只在「上一批工具已经跑完、下一次请求还没发」的位置执行
        // （`run_query` 的轮循环顶部）。三个理由，任何一个都要求它留在这里：
        //   · 此刻 history 是**静止**的 —— 批次中途压会把同一轮里还没回灌的
        //     `tool_use` / `tool_result` 配对拆坏（端点硬校验）；
        //   · 压缩必然改写前缀，紧跟着就发请求 ⇒ 只废一次；要是压在两次工具调用之间，
        //     那一轮剩下的调用就全都落在「改过的前缀」上，白废多份缓存；
        //   · `cfg.last_input` 只有在上一次请求返回后才更新，轮首读到的才是「刚测过的水位」。
        // ⚠️ **别把它挪进工具批里**：C 组实测紧邻压缩的请求出现 miss 尖峰（9,858 / 8,497）。
        //
        // **顺序不变量**：`compact_history` 内部是「① 先瘦可重取的 tool_result →
        // ② 只在瘦不下来时才丢整条消息」（`can_drop = (elided == 0)`，见那里的注释）。
        // 反过来先丢消息会把还能用的证据一起丢掉，且一条都省不回来。
        //
        // 滞回（`last_compact`）：瘦身档必须间隔足够远才允许再动历史 ——
        // 否则每轮都有旧消息跨过保留尾部被瘦身，前缀每轮都变、缓存每轮归零。
        // 丢弃档（0.95）不受滞回约束：到了那个水位不压就可能 400，安全性优先。
        let measured = cfg.last_input.get();
        // 本轮是否真压动过 —— 预算续命拿它避免「重复压一次、压不动了误判成压不动」
        let mut compacted_this_round = false;
        // 2026-12-06（实测缓存反杀 Bug 修复）：只有真正**丢弃/折叠了历史头部**（`dropped > 0`）
        // 才刷新 `history[0]` 的长期记忆快照。纯 `Elide`（中后段瘦身 1–2 个 tool_result）
        // 绝不能原地改写 `history[0]`，否则会把前 200+ 条消息的 KV 前缀缓存打成 0%。
        let mut prefix_reset_this_round = false;
        let midturn_elide = midturn_elide_enabled();
        // ── Track 3.2：桌宠槽专属 16k–24k 滚动压缩（`LUNAC_PET_SLOT=1`）────────
        // 与主 AI 的水位逻辑完全分开：**只有桌宠槽**进这里，主 AI 会话逐字节不变。
        // 判据是 history 自身的 CJK 感知体积 —— 桌宠大量轮次根本没有工具调用，
        // `last_input` 常常还是上一轮的旧值。
        if crate::pet_slot_enabled() {
            let pet = pet_compact_history(history);
            if pet.moved() {
                base = adjust_pet_rollback_anchor(base, &pet);
                log::info(format!(
                    "桌宠滚动压缩：丢 {} 轮过旧瞬时感知（{} 条消息），折叠 {} 轮旧手动对话，\
                     截断 {} 条超长正文；体积 {} → {} tokens",
                    pet.dropped_transient_rounds,
                    pet.dropped_messages,
                    pet.folded_manual_rounds,
                    pet.trimmed_messages,
                    pet.tokens_before,
                    pet.tokens_after
                ));
            }
        }
        if measured > 0 {
            let ratio = measured as f64 / budget as f64;
            // Batch V4-2：65% 高水位先钉一张确定性 `<structured-handoff>` 事实卡
            // （只插一次；真正压缩时 `restore_after_compaction` 会刷新为最新事实）。
            if handoff_reset_due(ratio) {
                let before_len = history.len();
                if maybe_handoff_reset(history, ratio) {
                    base += history.len().saturating_sub(before_len);
                }
            }
            let grew_enough =
                measured > cfg.last_compact.get() + (budget as f64 * COMPACT_MIN_GROWTH) as u64;
            // 2026-12-06：高水位线（>= 0.90）突破滞回闸，防「上次微瘦身把 last_compact 钉在 0.83
            // 导致 0.83+0.15=0.98 之前一直被滞回挡住、直接撞 400」的死锁。
            let urgent_waterline = ratio >= HIGH_WATERLINE_RATIO;
            if midturn_elide && ratio > ELIDE_RATIO && !grew_enough && !urgent_waterline {
                harness.record_water_hold("hysteresis", ratio);
            }
            // 默认严格 Append-Only：0.82 高水位前绝不中途改写历史；到水位直接做一次
            // 干净的 Summarize 摘要压缩，开启下一段冻结前缀。`LUNAC_MIDTURN_ELIDE=1`
            // 可回退旧的 Elide / ElideCold 行为。
            let compact_trigger = if midturn_elide {
                (ratio > ELIDE_RATIO && grew_enough) || urgent_waterline
            } else {
                ratio >= MIDTURN_SUMMARIZE_WATERLINE && (grew_enough || urgent_waterline)
            };
            if compact_trigger {
                let mut after = measured;
                if midturn_elide {
                // ① **无损瘦身优先**（0.72 水位）：只把可重现的大块 tool_result 换成占位符，
                //    不删消息、不动对话结构，也不额外调模型。瘦下来就够用时**绝不**再压一层。
                //
                //    滞回（`last_compact`）：瘦身档必须间隔足够远才允许再动历史 ——
                //    否则每轮都有旧消息跨过保留尾部被瘦身，前缀每轮都变、缓存每轮归零。
                let out = compact_history(history, Compact::Elide, measured);
                base = adjust_rollback_anchor(base, &out);
                // 同冷档：瘦身不丢整条 ⇒ 无摘要、无重注入（返回 0）；也不写占位结论。
                let restore = restore_after_compaction(
                    cfg,
                    history,
                    &out.dropped_msgs,
                    &out.elided_msgs,
                    tctx.memory_scope,
                    question_seq,
                    &conclusions::default_dir(),
                    None,
                );
                base += restore.added;
                if (out.elided > 0 || out.dropped > 0)
                    && should_emit_compaction_card(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                    )
                {
                    emit(compaction_event(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                        &restore.conclusions,
                        restore.pointers_count,
                        None,
                    ));
                }
                cfg.last_input.set(compaction_estimate(measured, out.freed));
                // 闸门判定「不值得」时什么都没改 —— 那时**不推进滞回时钟**，
                // 否则会白等一个 15% 增长窗口才重新评估（压缩次数统计也不会被污染）。
                if out.elided > 0 {
                    // CMD-028 P1-24：基准 = 压缩**后**的估计体积（见 Drop 档的长注释）。
                    cfg.last_compact.set(compaction_estimate(measured, out.freed));
                }
                compacted_this_round = out.elided + out.dropped > 0;
                after = compaction_estimate(measured, out.freed);
                }

                // ② **瘦身之后**仍高于摘要水位（0.85）才允许花一次调用做摘要压缩。
                //    ⚠️ 顺序不能反（CMD-064）：先摘要会让「瘦一点就够」的轮次白付 20s
                //    与一次前缀改写；摘要也只需概括**瘦身也省不下来**的那部分历史。
                //
                //    ⚠️ 丢弃档**同样要过滞回**（2026-10-02 补，原为「安全性优先，不受滞回约束」）。
                //    实测事故（backlog M2-16）：体积在**对话本身**（一条 83 万字的 tool_result
                //    落在保留尾部里）时，`Drop` 每次只能丢 2 条、体积根本不降 ⇒ 水位实测值
                //    一直贴着 0.95 ⇒ **每轮都触发一次**，而每次都会 drain + 钉快照 ⇒ **前缀每轮
                //    全废**。日志连出四条「本侧就地改写了历史」，4 次请求 `read` 只剩 4352
                //    （命中率 7.4% → 2.3%）。`grew_enough` 在外层已经把关。
                //    真正的 400 兜底仍在（下面「上下文超限」那条强制 `Compact::Force`）——
                //    那是**按端点实际报错**触发，比「按我们猜的水位反复压」可靠得多。
                let ratio_after = after as f64 / budget as f64;
                let summary_due = if midturn_elide {
                    ratio_after > SUMMARY_RATIO
                } else {
                    ratio_after >= MIDTURN_SUMMARIZE_WATERLINE
                };
                if summary_due {
                    // CMD-069：**缓存守卫**。先只读预检这次到底能丢多少 —— 只丢 2 条、
                    // 摘要还回退 0 字时，摘要压缩省不了 token，却把 98%+ 的前缀缓存整段
                    // 作废（`agent-2026-12-02.log` 06:32:43Z 实测）。不值得就直接跳过，
                    // 等水位到紧急线（DROP_RATIO）或下轮长够 15% 再评估。
                    // 默认 Append-Only 档在 0.82 高水位才触发一次干净摘要，不再二次挑剔。
                    let (droppable, droppable_chars) = droppable_summary_window(history);
                    let guard_ok = !midturn_elide
                        || summary_compaction_worthwhile(droppable, droppable_chars, ratio_after);
                    if !guard_ok {
                        // 水位观测（2026-12-05）：第二处「过了线也不动」的闸门。
                        harness.record_water_hold("guard", ratio_after);
                        log::info(format!(
                            "跳过摘要压缩：可丢 {droppable} 条 / {droppable_chars} 字 \
                             （阈值 {SUMMARY_MIN_SUMMARY_DROPPED_MSGS} 条 / \
                             {SUMMARY_MIN_INPUT_CHARS} 字），水位 {ratio_after:.2} \
                             未到紧急线 {DROP_RATIO:.2} —— 为几条消息废掉整段前缀缓存不划算"
                        ));
                    } else {
                        // PreCompact hook（A9）：压缩**之前**发，让用户脚本能记录「这次压了什么水位」
                        fire_plain_hook("PreCompact", &tctx.cwd, json!({ "trigger": "summary" }));
                        // 记忆候选抽取（S1 第二切片）：压缩事件同样触发一次；**只落账本**、不改压缩行为。
                        extract_candidates(history, tctx.memory_scope, question_seq);
                        // append-only 全量（P6 全量形态，**默认关**）：同一水位触发，但先只瘦不丢；
                        // 折算后仍可能撞预算才回落 Drop（回落发生在 `compact_history` 内部 ⇒ 事件只发一次）。
                        let mode = if compact_append_only_enabled() {
                            Compact::AppendOnly
                        } else {
                            Compact::Summarize
                        };
                        let sum_out = compact_history(history, mode, after);
                        base = adjust_rollback_anchor(base, &sum_out);
                        // 摘要压缩（backlog §8.2）+ 结论索引写入 + 检索重注入：丢弃档是「结论被丢」的
                        // 主战场，三者都在 `restore_after_compaction` 里做（单一入口）。
                        // 返回值 = 插回历史的合成消息条数（摘要 / 结论块）⇒ 回滚锚点要加回来。
                        let restore = restore_after_compaction(
                            cfg,
                            history,
                            &sum_out.dropped_msgs,
                            &sum_out.elided_msgs,
                            tctx.memory_scope,
                            question_seq,
                            &conclusions::default_dir(),
                            None,
                        );
                        base += restore.added;
                        // CMD-045R：自动档以前**不发**事件（`compact_history` 已不自己发），
                        // 所以运行中的自动压缩在界面上零卡片。真摘要 / 真丢弃就在这里补发一条；
                        // 纯机械瘦身（CMD-075）不发，避免伪造「沉淀 N 条结论」卡片。
                        if (sum_out.elided > 0 || sum_out.dropped > 0)
                            && should_emit_compaction_card(
                                sum_out.elided,
                                sum_out.dropped,
                                (!restore.summary.is_empty())
                                    .then_some(restore.summary.as_str()),
                            )
                        {
                            emit(compaction_event(
                                sum_out.elided,
                                sum_out.dropped,
                                (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                                &restore.conclusions,
                                restore.pointers_count,
                                None,
                            ));
                        }
                        let moved = sum_out.elided + sum_out.dropped > 0;
                        if moved {
                            // 估算必须把**新注入**的摘要 / 结论 / 指针加回去（CMD-064）：只扣
                            // 「省下的」会让水位立刻显示已回落，下一轮马上又压一次。
                            let est = compaction_estimate_with_added(
                                after,
                                sum_out.freed,
                                restore.added_volume,
                            );
                            cfg.last_input.set(est);
                            cfg.last_compact.set(est);
                        }
                        compacted_this_round |= moved;
                        prefix_reset_this_round |= sum_out.dropped > 0;
                    }
                }
            } else if cache_cold && midturn_elide {
                // ── 冷缓存微清理（2026-10-01，用户要求的「每轮微清理」）──────
                // 缓存已过期 ⇒ **不看水位、不看滞回、不算成本模型**（Δ 的代价是 0，
                // 判据恒成立，算了也白算）。这正是 Claude Code `microCompact` 的
                // 冷路径：缓存本来就没了，此刻改内容不额外花钱。
                //
                // 为什么敢「每轮」都做：动作范围被三重收窄 —— 只动 `COMPACT_KEEP_TAIL`
                // 之外的、只动**可重现**工具的结果（`elidable_tool`）、只动超过
                // `ELIDE_TOOL_RESULT_CHARS` 的大块。所以它是**渐进**的，不是一次清空。
                let out = compact_history(history, Compact::ElideCold, measured);
                base = adjust_rollback_anchor(base, &out);
                // 瘦身档不丢整条 ⇒ 无摘要、无重注入（返回 0）；也不写占位结论。
                let restore = restore_after_compaction(
                    cfg,
                    history,
                    &out.dropped_msgs,
                    &out.elided_msgs,
                    tctx.memory_scope,
                    question_seq,
                    &conclusions::default_dir(),
                    None,
                );
                base += restore.added;
                if (out.elided > 0 || out.dropped > 0)
                    && should_emit_compaction_card(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                    )
                {
                    emit(compaction_event(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                        &restore.conclusions,
                        restore.pointers_count,
                        None,
                    ));
                }
                cfg.last_input.set(compaction_estimate(measured, out.freed));
                compacted_this_round = out.elided + out.dropped > 0;
                if out.elided > 0 {
                    // CMD-028 P1-24：基准同 Drop 档 —— 压缩**后**的估计体积。
                    cfg.last_compact.set(compaction_estimate(measured, out.freed));
                }
            }
        }

        // CMD-083：自动压缩（瘦身 / 摘要 / 冷缓存微清理）成功压动即记一次 CompactionTriggered。
        if compacted_this_round {
            harness.record_compaction("auto");
        }

        // ── 压缩边界刷新长期记忆快照（§待办 3-9 C，2026-12-06 收紧）──────────────
        // 仅在真正**折叠/丢弃了历史前段**（`prefix_reset_this_round`）时重读记忆：
        // 纯 `Elide`（中后段瘦身几个 tool_result）绝不改写 `history[0]`，保住前段 KV 缓存。
        if compacted_this_round {
            evidence_seen.clear();
            no_progress_rounds = 0;
            no_progress_hint_sent = false;
        }
        if prefix_reset_this_round {
            refresh_memory_snapshot(
                history,
                ctx_block,
                mcp_bridge.as_deref_mut(),
                remember_on,
                pet_growth_on,
                tctx.memory_scope,
            );
        }

        // ── 任务级预算（S2 第一刀，2026-10-22）──────────────────────
        // 只在「**本问内**刚撞顶」时收口：要么提示一次（拼进最后一条 tool_result，
        // 与 `TURN_BUDGET_HINT` 同一落点纪律），要么上次提示后模型仍在调工具 ⇒ 硬收。
        // 早先就撞顶（`task_over_at_start`）时这里不插手 —— 新提问仍要能作答，
        // 只是续命已在下面那条闸里被永久关闭。
        //
        // 2026-11-03 用户口径：**任务清单还没做完 ⇒ 预算不终止对话**。此时只保留
        // 「撞顶」这条日志/事件，不提示收口、不硬收；是否继续由下面 `budget_extension_allowed`
        // 按「上下文是否还安全」决定。
        let task_over = task_budget.over();
        let plan_unfinished = todo_has_unfinished(history);
        if task_over && !task_over_at_start && !plan_unfinished {
            if task_over_hint_sent {
                elog!("[agent] 任务级预算用尽且已给过收口机会，提前收尾");
                log::info(format!(
                    "任务级预算用尽且收口提示无效，硬收尾（累计 {} tokens）",
                    task_budget.describe()
                ));
                // 2026-11-02：同 `append_hard_stop` —— 不让对话静默停住。
                append_hard_stop(
                    &mut final_text,
                    &format!(
                        "本轮已停止：任务级成本预算用尽（{}）。已完成的改动都保留。",
                        task_budget.describe()
                    ),
                );
                emit(json!({
                    "type": "system",
                    "subtype": "budget_hard_stop",
                    "scope": "task",
                    "tokens": task_budget.used,
                }));
                // 断点说明：否则用户说「继续」时模型会把上一段重播一遍（见 `CUT_OFF_NOTE`）。
                append_hint_to_last_tool_result(history, CUT_OFF_NOTE);
                set_turn_phase(&mut turn_phase, TurnPhase::Done, question_seq);
                break;
            }
            task_over_hint_sent = true;
            if !append_hint_to_last_tool_result(history, TASK_BUDGET_HINT) {
                log::warn("任务级预算用尽但历史末尾不是工具消息，收口提示未能挂载");
            }
            // 与回合预算共用「本问已提示」标志：一句话只提示一次，不叠加两种收口。
            hint_sent = true;
            if !task_budget.warned {
                task_budget.warned = true;
                emit(json!({
                    "type": "system",
                    "subtype": "budget_exhausted",
                    "extensions": budget_extensions,
                }));
                log::info(format!(
                    "任务级预算撞顶（{} tokens），本进程不再续命预算",
                    task_budget.describe()
                ));
            }
        }

        // ── 单次提问的成本预算（2026-10-01；2026-11-02 改加权计点 + 免压缩续命）──
        // 放在水位检查**之后**：先把「可能撞 400」的隐患处理掉，再谈省钱。
        // 首次进入时 `turn_tokens == 0`（它在请求完成后才累加）⇒ 天然不触发。
        if turn_budget > 0 && turn_tokens >= turn_budget {
            // 预算撞顶先决定「这次要不要压缩」（2026-11-02）：
            //   · 上下文还不到 60% ⇒ 压缩只会白丢消息（实测 58 次全落在这个区间）；
            //   · 本问已压过一次 / 距上次不足 `BUDGET_COMPACT_MIN_ROUNDS` 轮 ⇒ 不再压；
            //   · 本轮轮首已经压过 ⇒ 直接算「压动过」。
            // 不压缩时续命依然成立（`roomy`）—— 这正是把「续命」与「压缩」解耦的地方。
            let measured_now = cfg.last_input.get();
            // 默认 Append-Only：0.82 高水位以下不做 Force 压缩，预算续命照常放行；
            // 高水位 / 400 兜底才允许改写历史。
            let roomy_ratio = if midturn_elide {
                BUDGET_EXTEND_ROOMY_RATIO
            } else {
                MIDTURN_SUMMARIZE_WATERLINE
            };
            let roomy = measured_now > 0
                && (measured_now as f64) < (budget as f64) * roomy_ratio;
            let rounds_since_last = rounds.saturating_sub(last_budget_compact_round);
            let compressed = if compacted_this_round {
                true
            } else if should_budget_compact(false, roomy, budget_compacts, rounds_since_last) {
                fire_plain_hook("PreCompact", &tctx.cwd, json!({ "trigger": "budget" }));
                // 记忆候选抽取（S1 第二切片）：压缩事件同样触发一次；**只落账本**、不改压缩行为。
                extract_candidates(history, tctx.memory_scope, question_seq);
                log::info(format!(
                    "成本预算撞顶且上下文占 {:.0}%（measured={measured_now}），执行强制压缩",
                    measured_now as f64 / budget as f64 * 100.0
                ));
                let out = compact_history(history, Compact::Force, measured_now);
                base = adjust_rollback_anchor(base, &out);
                let restore = restore_after_compaction(
                    cfg,
                    history,
                    &out.dropped_msgs,
                    &out.elided_msgs,
                    tctx.memory_scope,
                    question_seq,
                    &conclusions::default_dir(),
                    None,
                );
                base += restore.added;
                if (out.elided > 0 || out.dropped > 0)
                    && should_emit_compaction_card(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                    )
                {
                    emit(compaction_event(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                        &restore.conclusions,
                        restore.pointers_count,
                        None,
                    ));
                }
                // CMD-028 P1-24：Force 档同样以压缩**后**的估计值为滞回基准。
                // CMD-064：把 restore 新注入的摘要 / 结论 / 指针算回去，否则下一轮
                // 一算水位就「又超了」，立刻再压一次（每轮白废一段前缀缓存）。
                let est = compaction_estimate_with_added(
                    measured_now,
                    out.freed,
                    restore.added_volume,
                );
                cfg.last_input.set(est);
                cfg.last_compact.set(est);
                budget_compacts += 1;
                last_budget_compact_round = rounds;
                // 同上：这一档也是压缩边界（§待办 3-9 C）。`compacted_this_round` 只在
                // 上面那段里被更新，这里是它之外的第二个 Force 调用点，得自己刷。
                if out.elided + out.dropped > 0 {
                    // CMD-083：预算触发的强制压缩也是一次 CompactionTriggered。
                    harness.record_compaction("budget_force");
                    refresh_memory_snapshot(
                        history,
                        ctx_block,
                        mcp_bridge.as_deref_mut(),
                        remember_on,
                        pet_growth_on,
                        tctx.memory_scope,
                    );
                }
                out.elided + out.dropped > 0
            } else {
                false
            };
            // 「计划未完成 ⇒ 预算只当**节流阀**，不当**终止符**」（2026-10-09 用户口径
            // 「预算撞顶不中止」，见 backlog §4.1.3）。判据 = 最近的 TodoWrite 清单里还有
            // `pending` / `in_progress` 的项。**检查点就是压缩本身** —— `Compact::Force`
            // 会把最近一条清单钉回历史（`latest_todo_snapshot`），所以续跑不丢任务方向。
            // 对**没有计划**的提问保持原上限（2 次），避免把普通问答也变成无底洞。
            let unfinished = todo_has_unfinished(history);
            let cap = MAX_BUDGET_EXTENSIONS;
            if budget_extension_allowed(
                compressed,
                roomy,
                budget_extensions,
                cap,
                task_over,
                unfinished,
            ) {
                budget_extensions += 1;
                turn_tokens = 0;
                // 新的一段预。又要重新给一次收口机会（旧实现不重置，导。
                // 新的一段预算 ⇒ 又要重新给一次收口机会（旧实现不重置，导致
                hint_sent = false;
                emit(json!({
                    "type": "system",
                    "subtype": "budget_extended",
                    "times": budget_extensions,
                    "max": cap,
                    "task_unfinished": unfinished,
                }));
                log::info(format!(
                    "成本预算撞顶（{turn_budget} 计点；上下文 {:.0}%，{}）⇒ {}续命第 \
                     {budget_extensions} 次，计点清零继续",
                    measured_now as f64 / budget as f64 * 100.0,
                    if compressed { "已压缩" } else { "跳过压缩" },
                    if unfinished {
                        "计划未完成，不设续命上限"
                    } else {
                        ""
                    }
                ));
            } else if hint_sent {
                // 已经给过收口机会、这次也确实续不动了 ⇒ 硬收（与轮次档同一形态）
                elog!("[agent] 提问成本预算用尽且已给过收口机会，提前收尾");
                log::info(format!(
                    "成本预算用尽且收口提示无效，硬收尾（累计 {turn_tokens} 计点）"
                ));
                // 2026-11-02：硬收尾不能静默 —— 见 `append_hard_stop` 的头注释。
                append_hard_stop(
                    &mut final_text,
                    &format!(
                        "本轮已停止：提问成本预算用尽（累计 {turn_tokens} 计点，续命已用满 \
                         {budget_extensions} 次）。已完成的改动都保留。"
                    ),
                );
                emit(json!({
                    "type": "system",
                    "subtype": "budget_hard_stop",
                    "scope": "turn",
                    "tokens": turn_tokens,
                    "extensions": budget_extensions,
                }));
                // 断点说明：否则用户说「继续」时模型会把上一段重播一遍（见 `CUT_OFF_NOTE`）。
                append_hint_to_last_tool_result(history, CUT_OFF_NOTE);
                set_turn_phase(&mut turn_phase, TurnPhase::Done, question_seq);
                break;
            } else {
                // 续不动了：给模型一次收口机会（与 `TOOL_BUDGET_HINT` 同一落点纪律）
                hint_sent = true;
                append_hint_to_last_tool_result(history, TURN_BUDGET_HINT);
                emit(json!({
                    "type": "system",
                    "subtype": "budget_exhausted",
                    "extensions": budget_extensions,
                }));
                log::info(format!(
                    "成本预算用尽（{}），要求模型收口作答",
                    if task_over {
                        "任务级预算已撞顶，本进程不再续命".to_string()
                    } else if !unfinished && budget_extensions >= cap {
                        format!("续命已用满 {budget_extensions}/{cap}")
                    } else {
                        // 还有额度却续不动：上下文不宽裕、本轮又压不。体积在对话本身。
                        "且压不动（体积在对话本身）".to_string()
                    }
                ));
            }
        }

        // 记下「请求发出的时刻」—— 下一轮拿它判端点侧那份前缀缓存还热不热
        // （2026-10-01）。用**发出**而不是响应返回：缓存是发出去那一刻开始算的，
        // 而一轮里工具可能跑几十秒，用返回时刻会把 TTL 凭空缩短。
        last_req_at = Some(std::time::Instant::now());

        // ── CMD-083：冻结前缀指纹校验（LLM 请求组装之前）──────────────
        // 固定前缀 = 系统提示词 + 人格 + 静态工具 schema。进程内不得中途变化；
        // 首次观测即冻结基线，之后只**报告**漂移（绝不在本侧偷偷「修」回去）。
        {
            let tools_prefix = serde_json::to_string(tool_defs).unwrap_or_default();
            let observed_prefix = format!("{system_prompt}\n{tools_prefix}");
            if !harness.verify_prefix(&observed_prefix) {
                log::warn(format!(
                    "会话固定前缀发生漂移（问#{}）：前缀缓存可能失效 —— 检查回合中途是否改写了 \
                     系统提示词 / 人格 / 工具 schema",
                    question_seq
                ));
            }
            // M8：同一份不可变前缀（system + 冻结工具 schema + 静态技能清单）按确定性字节序
            // 取 SHA-256，跨轮对比；非预期变化只记 `prefix_drift_detected` + WARN，绝不回写"修正"。
            let skill_catalog: Vec<String> = skill_list.iter().map(|skill| skill.key.clone()).collect();
            let m8_prefix = prompt_layout::ImmutablePrefix::new(system_prompt, tool_defs, &skill_catalog);
            let drifted = prompt_layout::global_tracker()
                .lock()
                .map(|mut tracker| tracker.observe_turn(&m8_prefix))
                .unwrap_or(false);
            if drifted {
                log::warn(format!(
                    "WARN: prefix_drift 问#{}（M8 前缀指纹变化，Prompt Cache 可能整体失效）",
                    question_seq
                ));
            }
        }

        // 兜底：本轮内被 400 判为上下文超限时，强制压缩后再试一次
        let mut compacted_for_retry = false;
        // CMD-100：`transient_attempt` 已提到轮循环外（见那里的注释），此处不再重置。
        // 本次请求（含重试尝试）的转储关联 id：循环内赋值，循环外（流式响应转储）要读。
        let mut dump_rid = String::new();
        // M1（2026-12-08）：本次请求发出前的本地精确估算（原始 token 数）。
        // 每个 send 尝试前都会重算（400 上下文超限的兜底压缩会改写 history）；
        // 在 `message_stop` 拿到 Provider 实报 usage 后，用**当时的**比例尺换算成
        // 校准值，再与原始值一起组成预算探针。
        // 用 `Cell` 而不是 `mut` 局部量：赋值发生在重试循环内部，`mut` 会触发
        // 「初始值从未被读取」的 dead-assignment 警告。
        let local_est: std::cell::Cell<u64> = std::cell::Cell::new(0);

        // U2-A：本轮带图且配了视觉槽位 ⇒ 整套请求（端点 / 模型 / 凭据）切到视觉槽位；
        // 纯文本轮次照旧走主 `cfg`。整个回合只解析一次（重试环内复用同一份）。
        let vision_cfg = vision_turn_cfg(cfg, history.as_slice());
        let turn_cfg: &Cfg = vision_cfg.as_ref().unwrap_or(cfg);

        // 发送（思考形态可降级重试 / 瞬时失败退避重试）：只有「与 thinking 相关的
        // 400」才沿降级链前进一次，并把可用形态写回 cfg 缓存，后续轮次不再试错。
        // CMD-038：这个循环现在可能**被取消**（退避 sleep 切片），所以它返回
        // `Option<Response>` —— `None` = 用户按了停止，由下面的统一收口走 `paused`。
        let resp = loop {
            // 按轮覆盖优先（2026-10-09）：桌宠轮 = `Disabled`，与全局开关无关。
            let plan = thinking_override.unwrap_or_else(|| cfg.thinking.get());
            // 任务锚定只在请求体里附一个临时副本，绝不改 `history`。
            let anchored_messages = turn_anchor::request_messages_with_anchor(history);
            let request_messages = anchored_messages
                .as_ref()
                .map(Vec::as_slice)
                .unwrap_or(history.as_slice());
            let mut body = json!({
                "model": turn_cfg.model,
                "max_tokens": request_max_tokens(&turn_cfg.model, &turn_cfg.endpoint, plan),
                "stream": true,
                "system": system_value(system_prompt, cache_markers),
                "messages": request_messages,
            });
            if let Some(arr) = body.get_mut("messages").and_then(Value::as_array_mut) {
                let redacted = secret_guard::sanitize_outbound_messages(&turn_cfg.endpoint, arr);
                if redacted > 0 {
                    log::warn(format!("secret_guard: 出站请求已自动脱敏 {redacted} 处疑似凭据"));
                }
            }
            if !tool_defs.is_empty() {
                body["tools"] = tools_value(tool_defs, cache_markers);
            }
            if let Some(t) = plan.to_json() {
                body["thinking"] = t;
            }

            // 调试转储：本次发送的请求体（已脱敏；请求头一个都不记，见 log::dump_api）。
            // req_id 供与 usage_delta / result.usage.requests[] 对账（同序）。
            if dump_on {
                dump_attempt += 1;
                dump_rid = if dump_attempt == 1 {
                    format!("q{question_seq}-r{dump_seq}")
                } else {
                    format!("q{question_seq}-r{dump_seq}-a{dump_attempt}")
                };
                log::dump_api("request", &dump_rid, &cfg.model, None, None, &body);
            }

            // ── 请求前缀指纹（2026-09-17，ai-spec §11 规则 23 的归因埋点）──────
            // 要回答的问题：同会话内跨提问时，上一次请求明明命中到 `read=N`，下一次的
            // `read` 却回落到 2048 / 2304（实测 `usage-2026-09-16.jsonl`：记录 6 末次
            // `read=3712` → 记录 7 首次 `read=2304`，丢 1408；记录 8→9 丢 3584）。
            // 静态读用量日志**无法判定**这是「本侧前缀被改写」还是「端点侧淘汰了已落盘
            // 的缓存单元」—— 两者的 read 曲线一模一样。
            // 所以每次请求前把三块前缀的**指纹 + 体积**落一行（只记哈希不记原文，
            // 前缀里可能含用户文件内容，哈希天然脱敏）：
            //     （system = 身份/环境块/技能清单，tools = 工具 schema，history = 历史）。
            // 放在 send 之前：重试路径 `continue` 回来会再记一行，正好能看出「同一次
            // 请求的多次尝试之间，公共前缀掉了多少」。
            {
                let tools_json = serde_json::to_string(&tool_defs).unwrap_or_default();
                let hist_json = serde_json::to_string(history).unwrap_or_default();
                // 逐条指纹 → 与上一轮的公共前缀条数（B 类归因的判据，见变量声明处注释）
                let cur_hashes: Vec<u64> = history
                    .iter()
                    .map(|m| log::hash64(&serde_json::to_string(m).unwrap_or_default()))
                    .collect();
                let cur_common = common_prefix_len(prev_hist_hashes, &cur_hashes);
                let prev_len = prev_hist_hashes.len();
                *prev_hist_hashes = cur_hashes;
                common_log.push(cur_common);
                log::info(format!(
                    "请求前缀 问#{} #{} system={:016x}/{}字 tools={:016x}/{}字 history={:016x}/{}条/{}字 公共前缀={}/{}条{}",
                    question_seq,
                    turns,
                    log::hash64(system_prompt),
                    system_prompt.chars().count(),
                    log::hash64(&tools_json),
                    tools_json.chars().count(),
                    log::hash64(&hist_json),
                    history.len(),
                    hist_json.chars().count(),
                    cur_common,
                    prev_len,
                    if prev_len > 0 && cur_common < prev_len {
                        " ← 本侧就地改写了历史（其后整段前缀缓存必然失效）"
                    } else {
                        ""
                    },
                ));
                // ── 前缀稳定性门禁（2026-10-27，§待办 3-16 P1-4）──────────────
                // 上面那行只是**记账**，人得主动去读日志；这里在跌破 90% 时主动告警。
                // 压缩是**正当**的下跌（`上下文压缩` 那几档），故只记 info；没压缩却塌了
                // 才是真的问题 —— 去查是哪一处就地改写了 history。
                if let Some(pct) = prefix_stability_break(cur_common, prev_len) {
                    let compacted = compacted_this_round || compacted_for_retry;
                    let detail = format!(
                        "prefix={pct}%（{cur_common}/{prev_len} 条，问#{question_seq} #{}）",
                        turns
                    );
                    if compacted {
                        log::info(format!("前缀稳定性：{detail} —— 本轮刚压缩，预期内"));
                    } else {
                        log::warn(format!(
                            "前缀稳定性：{detail} —— 未压缩却跌破 {PREFIX_STABILITY_MIN_PERCENT}%，\
                             本侧就地改写了 history（其后整段缓存作废）"
                        ));
                    }
                }
                // M1：本地精确预算估算（系统提示词 + 工具 schema + 全部消息内容块）。
                // 纯函数 + 惰性词表，首次调用后就是一次内存编码，不产生磁盘 IO。
                // 每次 send 尝试都重算：400 兜底压缩会改写 history，旧值不能复用。
                let raw = tokens::count_messages_tokens(
                    &cfg.model,
                    system_prompt,
                    &tools_json,
                    history,
                );
                local_est.set(raw);
            }

            // Batch 24·M1#1：滚动折叠——比尾部更旧的大块 `tool_result` 换成一行指针。
            // 只改正文、保留 `tool_use_id` 与消息条数 ⇒ 配对不破。历史没超过尾部保留
            // 条数时整段跳过，小对话与改造前逐字节一致。
            if midturn_elide && history.len() > FOLD_KEEP_RECENT_MSGS {
                let folded = fold_stale_tool_results(
                    history,
                    FOLD_KEEP_RECENT_MSGS,
                    FOLD_MIN_CHARS,
                );
                if folded > 0 {
                    log::info(format!(
                        "滚动折叠：折叠 {folded} 个旧 tool_result（尾部保留 {FOLD_KEEP_RECENT_MSGS} 条）"
                    ));
                }
            }

            // Plan A · P1-A：OpenAI 兼容端点必须发 OpenAI 请求体；Anthropic 路径
            // **原样**发 `body`（`wire_body` 就是 `&body`），逐字节不变。
            let openai_body: Option<Value> =
                if turn_cfg.protocol == protocol::ApiProtocol::OpenAiChat {
                    Some(protocol::anthropic_body_to_openai(&body))
                } else {
                    None
                };
            let wire_body: &Value = openai_body.as_ref().unwrap_or(&body);

            let sent = send_with_header_timeout(
                model_post(turn_cfg)
                    .header("authorization", format!("Bearer {}", turn_cfg.token))
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json")
                    .header("accept", "text/event-stream")
                    .json(wire_body),
                Duration::from_secs(HEADER_TIMEOUT_SECS),
            );

            let r = match sent {
                SendOutcome::Response(r) => r,
                // CMD-100：TTFB 期间也能被 Stop 打断。回到统一收口走 `paused`。
                SendOutcome::Cancelled => {
                    log::info("TURN_CANCEL：等待响应头期间被用户停止");
                    break None;
                }
                // builder 类错误（URL 非法、TLS 配置错）重试也不会成功，直接失败。
                SendOutcome::BuilderFailed(e) => {
                    if dump_on {
                        log::dump_api(
                            "response",
                            &dump_rid,
                            &cfg.model,
                            None,
                            Some(&e),
                            &Value::Null,
                        );
                    }
                    write_turn_checkpoint(
                        harness,
                        &tctx.cwd,
                        "error",
                        harness.tracker.step_index.saturating_sub(1),
                    );
                    harness.end_turn("error");
                    return finish_error(
                        history,
                        base,
                        &format!("请求失败: {e}"),
                        started,
                        turns,
                    );
                }
                // CMD-100：90s 内没拿到响应头 ⇒ 当成瞬时失败退避重试，绝不再干等 1800s。
                SendOutcome::TimedOut => {
                    let why = format!(
                        "请求超时: {HEADER_TIMEOUT_SECS}s 内未收到响应头（TTFB）"
                    );
                    if dump_on {
                        log::dump_api(
                            "response",
                            &dump_rid,
                            &cfg.model,
                            None,
                            Some(&why),
                            &Value::Null,
                        );
                    }
                    if transient_attempt < MAX_API_RETRIES {
                        transient_attempt += 1;
                        let delay = retry_delay_ms(transient_attempt, None);
                        emit_api_retry(transient_attempt, None, delay, &why);
                        log::warn(format!("{why}，第 {transient_attempt} 次退避重试"));
                        if sleep_or_cancel(Duration::from_millis(delay)) {
                            log::info("TURN_CANCEL：退避重试被用户停止");
                            break None;
                        }
                        continue;
                    }
                    write_turn_checkpoint(
                        harness,
                        &tctx.cwd,
                        "error",
                        harness.tracker.step_index.saturating_sub(1),
                    );
                    harness.end_turn("error");
                    return finish_error(history, base, &why, started, turns);
                }
                // 网络层瞬时故障（连接失败 / 重置 / 超时 / EOF / TLS / DNS）→ 退避重试。
                SendOutcome::Failed(e) => {
                    if dump_on {
                        log::dump_api(
                            "response",
                            &dump_rid,
                            &cfg.model,
                            None,
                            Some(&e),
                            &Value::Null,
                        );
                    }
                    if is_transient_error(&e) && transient_attempt < MAX_API_RETRIES {
                        transient_attempt += 1;
                        let delay = retry_delay_ms(transient_attempt, None);
                        emit_api_retry(transient_attempt, None, delay, &e);
                        // CMD-038：退避要能被停止键打断（最坏 8s + jitter）。被打断时
                        // 这条循环交回 `None`，由下面的统一收口走 `paused` —— 绝不能落到
                        // 「请求失败」那条错误收尾上。
                        if sleep_or_cancel(Duration::from_millis(delay)) {
                            log::info("TURN_CANCEL：退避重试被用户停止");
                            break None;
                        }
                        continue;
                    }
                    write_turn_checkpoint(
                        harness,
                        &tctx.cwd,
                        "error",
                        harness.tracker.step_index.saturating_sub(1),
                    );
                    harness.end_turn("error");
                    return finish_error(
                        history,
                        base,
                        &format!("请求失败: {e}"),
                        started,
                        turns,
                    );
                }
            };
            if r.status().is_success() {
                break Some(r);
            }

            let status = r.status();
            // `Retry-After`（秒）由端点给出时优先采用；非数字形态（HTTP-date）忽略
            let retry_after = r
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let detail = r.text().unwrap_or_default();
            if dump_on {
                log::dump_api(
                    "response",
                    &dump_rid,
                    &cfg.model,
                    Some(status.as_u16()),
                    None,
                    &Value::String(detail.clone()),
                );
            }
            // Batch V4-1：端点拒收历史里的 thinking / signature / reasoning_content
            // ⇒ 清掉历史中的思考块、把该端点记为 no-replay 后干净重试。
            if status == 400 && history_has_thinking(history) && thinking_replay_related_error(&detail) {
                let stripped = strip_all_thinking_from_history(history);
                mark_endpoint_no_thinking_replay(&turn_cfg.endpoint);
                log::warn(format!(
                    "端点拒收历史 thinking/signature/reasoning_content，已清理 {stripped} 个思考块并标记 no-replay"
                ));
                if stripped > 0 {
                    continue;
                }
            }
            if status == 400 && thinking_related_error(&detail) {
                if let Some(next) = plan.next() {
                    elog!("[agent] 端点不接受 thinking={plan:?} → 降级为 {next:?}");
                    // 按轮覆盖。*只在本轮。*前进（不污染全局缓存 —。否则桌宠轮的降级。
                    // 把普通聊天已跑通的形态改掉）；全局档照旧写回缓存，后续提问不再试错。
                    match thinking_override.as_mut() {
                        Some(ov) => *ov = next,
                        None => cfg.thinking.set(next),
                    }
                    continue;
                }
            }
            // 上下文超限：强制压缩后再试一次（水位估算失准时靠这条兜底）。
            if status == 400 && !compacted_for_retry && context_related_error(&detail) {
                compacted_for_retry = true;
                fire_plain_hook("PreCompact", &tctx.cwd, json!({ "trigger": "force" }));
                // 记忆候选抽取（S1 第二切片）：压缩事件同样触发一次；**只落账本**、不改压缩行为。
                extract_candidates(history, tctx.memory_scope, question_seq);
                // Track 3.1：上游仍报 400 超窗 ⇒ 自适应下调本会话的运行时感知窗口上限
                // （触发体积 × 0.85，保底 16_000），后续轮次按新上限算水位，不再反复撞 400。
                // 必须在 compress 之前：`compact_history` 与后续 round 的 `ratio` 都读它。
                let triggered_tokens = cfg.last_input.get();
                let adapted_limit = adapt_context_limit_after_overflow(triggered_tokens);
                budget = effective_input_budget();
                log::info(format!(
                    "400 超窗自动重试：触发体积 {triggered_tokens} tokens ⇒ 本会话窗口上限\
                     降为 {adapted_limit}（有效输入预算 {budget}）"
                ));
                let out = compact_history(history, Compact::Force, cfg.last_input.get());
                base = adjust_rollback_anchor(base, &out);
                // 兜底档也做「摘要 + 结论索引 + 重注入」—— 这一档丢弃量最大（连尾部都瘦），
                let restore = restore_after_compaction(
                    cfg,
                    history,
                    &out.dropped_msgs,
                    &out.elided_msgs,
                    tctx.memory_scope,
                    question_seq,
                    &conclusions::default_dir(),
                    None,
                );
                base += restore.added;
                if (out.elided > 0 || out.dropped > 0)
                    && should_emit_compaction_card(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                    )
                {
                    emit(compaction_event(
                        out.elided,
                        out.dropped,
                        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
                        &restore.conclusions,
                        restore.pointers_count,
                        None,
                    ));
                }
                let measured_force = cfg.last_input.get();
                // CMD-028 P1-24：400 兜底这条同样是滞回基准 —— 压缩**后**的估计值。
                // CMD-064：新注入的摘要 / 结论 / 指针同样占体积，必须一起算回来。
                let est = compaction_estimate_with_added(
                    measured_force,
                    out.freed,
                    restore.added_volume,
                );
                cfg.last_compact.set(est);
                cfg.last_input.set(est);
                // 压缩边界刷新记忆快照（§待办 3-9 C）：与上面两档同一条口径 —— 只有真压动才重读。
                if out.elided + out.dropped > 0 {
                    refresh_memory_snapshot(
                        history,
                        ctx_block,
                        mcp_bridge.as_deref_mut(),
                        remember_on,
                        pet_growth_on,
                        tctx.memory_scope,
                    );
                }
                elog!("[agent] 端点回报上下文超限 → 压缩 {} 条后重试", out.dropped);
                continue;
            }
            // 缓存断点被端点拒绝：摘掉断点重试一次（2026-11-15）。
            // 顺序放在 thinking / 上下文两条专门分支之后：那两条各有自己的降级语义。
            // 不能被这里吃掉。只降级一次：第二次仍。400 就按真实错误返回。
            if status == 400
                && cache_markers
                && !thinking_related_error(&detail)
                && !context_related_error(&detail)
            {
                cache_markers = false;
                let brief: String = detail.trim().chars().take(200).collect();
                log::warn(format!(
                "端点不接受 cache_control，本次提问改为不带缓存断点重试：{brief}"
                ));
                continue;
            }
            // 429 / 5xx：端点侧瞬时故障 → 退避重试（尊重 Retry-After）
            if retryable_status(status.as_u16()) && transient_attempt < MAX_API_RETRIES {
                transient_attempt += 1;
                let delay = retry_delay_ms(transient_attempt, retry_after);
                let brief: String = detail.trim().chars().take(200).collect();
                emit_api_retry(transient_attempt, Some(status.as_u16()), delay, &brief);
                // CMD-038：同网络层那条 —— 退避期间按下停止就立刻收口成 `paused`。
                if sleep_or_cancel(Duration::from_millis(delay)) {
                    log::info("TURN_CANCEL：退避重试被用户停止");
                    break None;
                }
                continue;
            }
            let detail: String = detail.trim().chars().take(800).collect();
            write_turn_checkpoint(
                harness,
                &tctx.cwd,
                "error",
                harness.tracker.step_index.saturating_sub(1),
            );
            harness.end_turn("error");
            return finish_error(history, base, &format!("HTTP {status}: {detail}"), started, turns);
        };
        // 用户按下停止（退避期间）⇒ 本轮按「暂停」收口：不发错误、不写 history。
        let Some(resp) = resp else {
            log::info(format!("pause=q{question_seq} at=retry（用户停止，退避中收口）"));
            set_turn_phase(&mut turn_phase, TurnPhase::Interrupted, question_seq);
            save_checkpoint(true, question_seq, task_budget.used, approval, history);
            emit(json!({ "type": "system", "subtype": "paused" }));
            paused_now = true;
            break;
        };
        // 成功响应（2xx）的状态码，供转储用；下面 BufReader::new(resp) 会消费 resp。
        let resp_status = resp.status().as_u16();

        // ── 流式解析：把每个 content block 收齐 ──────────────────
        let mut blocks: Vec<Block> = Vec::new();
        let mut api_error: Option<String> = None;
        // SSE 健壮性三件套（CMD-028 P1-25，2026-12-27）：
        //   · `saw_message_stop`：流是否走到了**协议终点**。没走到 = 连接中途断了，
        //     此时手里攒的 tool_use 可能只有半个 JSON —— 绝不能拿它去执行。
        //   · `stream_broken`：读流出错 / 读空闲超时 / 行缓冲溢出。同样是「不完整」。
        //   · `bad_tool_json`：某个 tool_use 的累积 JSON 解析失败。原先的处理是
        //     `json!({})` 兜底 —— 那等于**把空参数当成模型的意图**去执行（`Bash` 收到
        //     `{}` 会拿默认参数真跑）。改成整轮拒执行并返回错误。
        let mut saw_message_stop = false;
        let mut stream_broken: Option<String> = None;
        let mut bad_tool_json: Option<String> = None;
        // CMD-100：这条 SSE 流有没有真的吐出过 text / thinking / tool_use 载荷。
        // 零载荷断流可以安全重发（没有任何内容被流给前端，重发不会产生重复文本）。
        let mut sse_emitted_any = false;
        // CMD-087：端点回报的停止原因（`message_delta.delta.stop_reason`），只用于判定
        // 这段半截 JSON 是不是被输出长度上限截断的（⇒ 可自动恢复）。
        let mut stop_reason: Option<String> = None;
        // CMD-087：第一个解析失败的 tool_use 的（工具名, 错误），恢复消息要带工具名。
        let mut bad_tool_call: Option<(String, String)> = None;

        // SSE：只关心 `data:` 载荷；`event:`/空行/注释行一律跳过。
        //
        // **为什么不是 `BufReader::lines()`**：`Lines` 会等到一个 `\n` 才返回，而
        // 「对端半开、一个字节都不再吐」的形态下它会**无限阻塞**（reqwest 的 blocking
        // reader 没有读空闲超时可用 —— 0.12 的 blocking builder 只有总超时）。这里把
        // 响应体本身放进一条读线程，主线程按 `recv_timeout` 收行：**读空闲
        // [`SSE_READ_TIMEOUT_SECS`] 秒就判死**。`buf.len() > SSE_MAX_LINE_BYTES`
        // 也要判死（恶意/损坏端点狂吐不含换行的字节，`Vec` 会一路涨）。
        let (raw_tx, raw_rx) = mpsc::channel::<Result<String, String>>();
        {
            // Plan A · P1-A：把协议判定拍成一个 bool 再 move 进线程 —— `Cfg` 含 `Cell`
            // 不是 `Sync`，`&Cfg` 进不了这条线程；而这个 bool 就是线程需要的全部信息。
            let openai_stream = turn_cfg.protocol == protocol::ApiProtocol::OpenAiChat;
            let mut reader = BufReader::new(resp);
            thread::spawn(move || {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                // `None` = Anthropic 原生路径（行原样透传，逐字节不变）。
                let mut adapter = if openai_stream {
                    Some(protocol::OpenAiStreamAdapter::new())
                } else {
                    None
                };
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => break, // EOF
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            // 逐行切出去（`\n` 前的部分算一行，末尾 `\r` 去掉）
                            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                                let mut line: Vec<u8> = buf.drain(..=pos).collect();
                                line.pop(); // `\n`
                                if line.last() == Some(&b'\r') {
                                    line.pop();
                                }
                                let text = String::from_utf8_lossy(&line).into_owned();
                                for out_line in wire_lines(adapter.as_mut(), &text) {
                                    if raw_tx.send(Ok(out_line)).is_err() {
                                        return; // 主线程已经放弃（超时 / 中断）
                                    }
                                }
                            }
                            if buf.len() > SSE_MAX_LINE_BYTES {
                                let _ = raw_tx.send(Err(format!(
                                    "SSE 单行超过 {SSE_MAX_LINE_BYTES} 字节仍未见换行"
                                )));
                                return;
                            }
                        }
                        Err(e) => {
                            let _ = raw_tx.send(Err(e.to_string()));
                            return;
                        }
                    }
                }
                // 收尾：缓冲区里剩下的半行也要交出去（正常都是空）
                if !buf.is_empty() {
                    let _ = raw_tx.send(Ok(String::from_utf8_lossy(&buf).into_owned()));
                }
                // OpenAI 流在 EOF 时补一次收口：对端只发 finish_reason、不发 `[DONE]`
                // 的形态下，没有这一步主循环会把完整回复判成「流被截断」。
                if let Some(a) = adapter.as_mut() {
                    for ev in a.finish_at_eof() {
                        if let Ok(s) = serde_json::to_string(&ev) {
                            let _ = raw_tx.send(Ok(format!("data: {s}")));
                        }
                    }
                }
            });
        }

        let idle_limit = Duration::from_secs(SSE_READ_TIMEOUT_SECS);
        loop {
            // CMD-038：`recv_timeout` 一次等满 `idle_limit` 是不可接受的中断
            // 时延 —— 用户按下停止后界面要干等到下一行 SSE 才动。切成 100ms 片：
            // 每片先看取消标志，再看「这条流是否真的读空闲超时了」。
            let mut idle_spent = Duration::ZERO;
            let line = loop {
                if turn_cancelled() {
                    log::info("TURN_CANCEL：正在读的 SSE 流被用户停止");
                    break None;
                }
                match raw_rx.recv_timeout(CANCEL_SLICE) {
                    Ok(v) => break Some(v),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        idle_spent += CANCEL_SLICE;
                        if idle_spent < idle_limit {
                            continue;
                        }
                        let why = format!("SSE 读空闲超过 {}s", SSE_READ_TIMEOUT_SECS);
                        log::warn(format!("{why}，判定这条流已死（对端半开 / NAT 超时）"));
                        stream_broken = Some(why);
                        break None;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                }
            };
            // 取消优先于「流断了」：用户主动停下不是流故障，不许判成 `stream_broken`
            // （那会让收口走「拒执行 + 报错」那条路，前端显示成错误）。
            if turn_cancelled() {
                paused_now = true;
                break;
            }
            let Some(line) = line else {
                break;
            };
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    // 读流出错（连接被掐断 / 对端重置）。这里**不能**退避重试 —— 前面已经
                    // 把部分内容流给前端了，重来会产生重复文本。至少留一条可查的日志。
                    log::warn(format!("SSE 流中断，本轮回复可能不完整: {e}"));
                    stream_broken = Some(e);
                    break;
                }
            };
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(data) else {
                continue;
            };

            match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                "message_start" => {
                    let u = &ev["message"]["usage"];
                    let req_in = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let req_read = u
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let req_create = u
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    // 真实上下文体积 = 三类输入之和（input_tokens 不含缓存那两项），
                    // 水位检查用这个值比按字符估算准得多。
                    cfg.last_input.set(req_in + req_read + req_create);
                    in_tokens += req_in;
                    cache_read += req_read;
                    cache_create += req_create;
                    // 成本预算计点（2026-11-02）：`in + create + out` 全额，`read` 按
                    // `CACHE_READ_BUDGET_WEIGHT_PCT` 折算 —— 见 `budget_points`。
                    let points = budget_points(req_in, req_read, req_create);
                    turn_tokens += points;
                    // 任务级预算（2026-10-22）：同一笔用量同时累进**跨提问**的计数器。
                    task_budget.record(points);
                    // 本次请求的明细（message_stop 时整条推入 req_log）
                    cur_in = req_in;
                    cur_read = req_read;
                    cur_create = req_create;
                    cur_out = 0;
                }
                "content_block_start" => {
                    let cb = &ev["content_block"];
                    let ty = cb
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("text")
                        .to_string();
                    // CMD-028 P1-25：`index` 是端点给的**外部数字**，直接
                    // `resize_with(i + 1)` 会被一个 2^40 的 index 当场换掉内存（OOM）。
                    // 上限取 `SSE_MAX_BLOCK_INDEX`：一条消息不可能有 256 个块，
                    // 超了就跳过这条事件（内容仍在后续 delta 里照常收）。
                    let i = match sse_block_index(&ev) {
                        Some(i) => i,
                        None => continue,
                    };
                    if blocks.len() <= i {
                        blocks.resize_with(i + 1, Block::default);
                    }
                    let mut blk = Block {
                        kind: ty.clone(),
                        ..Block::default()
                    };
                    match ty.as_str() {
                        "thinking" => {
                            blk.signature = cb
                                .get("signature")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            emit_stream_event(json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": { "type": "thinking" },
                            }))
                        }
                        "tool_use" => {
                            sse_emitted_any = true;
                            blk.id = cb
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            blk.name = cb
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            blk.input = cb.get("input").cloned().unwrap_or(Value::Null);
                            emit_stream_event(json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": {
                                    "type": "tool_use",
                                    "id": blk.id,
                                    "name": blk.name,
                                },
                            }));
                        }
                        _ => emit_stream_event(json!({
                            "type": "content_block_start",
                            "index": i,
                            "content_block": { "type": "text", "text": "" },
                        })),
                    }
                    blocks[i] = blk;
                }
                "content_block_delta" => {
                    let delta = &ev["delta"];
                    let i = match sse_block_index(&ev) {
                        Some(i) => i,
                        None => continue,
                    };
                    // delta 的 index 可能先于 start 到（或者 start 被上限跳过）：
                    // 补一个空块再写，内容不丢。
                    if blocks.len() <= i {
                        blocks.resize_with(i + 1, Block::default);
                    }
                    match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            let text = delta.get("text").and_then(Value::as_str).unwrap_or("");
                            if !text.is_empty() {
                                sse_emitted_any = true;
                            }
                            if blocks[i].kind.is_empty() {
                                blocks[i].kind = "text".into();
                            }
                            blocks[i].text.push_str(text);
                            emit_stream_event(json!({
                                "type": "content_block_delta",
                                "index": i,
                                "delta": { "type": "text_delta", "text": text },
                            }));
                        }
                        "thinking_delta" => {
                            let thinking = delta
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if !thinking.is_empty() {
                                sse_emitted_any = true;
                            }
                            if blocks[i].kind.is_empty() {
                                blocks[i].kind = "thinking".into();
                            }
                            blocks[i].text.push_str(thinking);
                            emit_stream_event(json!({
                                "type": "content_block_delta",
                                "index": i,
                                "delta": { "type": "thinking_delta", "thinking": thinking },
                            }));
                        }
                        "signature_delta" => {
                            let sig = delta.get("signature").and_then(Value::as_str).unwrap_or("");
                            if blocks[i].kind.is_empty() {
                                blocks[i].kind = "thinking".into();
                            }
                            blocks[i].signature.push_str(sig);
                        }
                        "input_json_delta" => {
                            let partial = delta
                                .get("partial_json")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if !partial.is_empty() {
                                sse_emitted_any = true;
                            }
                            if blocks[i].kind.is_empty() {
                                blocks[i].kind = "tool_use".into();
                            }
                            blocks[i].json.push_str(partial);
                            emit_stream_event(json!({
                                "type": "content_block_delta",
                                "index": i,
                                "delta": { "type": "input_json_delta", "partial_json": partial },
                            }));
                        }
                        _ => {}
                    }
                }
                "content_block_stop" => {
                    emit_stream_event(json!({
                        "type": "content_block_stop",
                        "index": sse_block_index(&ev).unwrap_or(0),
                    }));
                }
                "message_delta" => {
                    // CMD-087：`stop_reason` 只在这里出现；`max_tokens` = 输出被上限截断。
                    if let Some(sr) = ev
                        .pointer("/delta/stop_reason")
                        .and_then(Value::as_str)
                        .or_else(|| ev.pointer("/message/stop_reason").and_then(Value::as_str))
                    {
                        if !sr.is_empty() {
                            stop_reason = Some(sr.to_string());
                        }
                    }
                    if let Some(u) = ev.get("usage") {
                        if let Some(n) = u.get("output_tokens").and_then(Value::as_u64) {
                            // CMD-028 P1-25：`message_delta.output_tokens` 是**本条消息的
                            // 累计值**，同一条消息可能来很多次。原先是
                            // `out_tokens += n` —— 把累计值当增量加，五条 delta
                            // （10/20/30/40/50）会算出 **150**，实际只用 50。
                            // 多算的部分直接进成本预算与用量对账，属于「账目错了」。
                            //
                            // 正确口径：绝对值用 `cur_out = n`（下面那行），
                            // **增量** = `n` 与「已计过的 `cur_out`」之差，且必须
                            // `saturating_sub`（端点回退计数或乱序时不能出现负数/回绕）。
                            let delta = n.saturating_sub(cur_out);
                            out_tokens += delta;
                            // 成本预算计点（2026-10-01）：输出也计入本次提问的花费
                            turn_tokens += delta;
                            // 任务级预算：输出同样计入跨提问的累计（口径与上一行逐字一致）。
                            task_budget.record(delta);
                            cur_out = n;
                        }
                        // 输入侧兜底（2026-10-07，见 `merge_input_usage`）：原生端点在
                        // `message_start` 给了量 ⇒ 这里幂等跳过；**中转端点**（实测
                        // api.moonobscura.com）在那里全填 0、真值只在这条上 ⇒ 在此采用，
                        // 否则输入 / 命中 / 写入三列永远是 0。
                        let d = (
                            u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                            u.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0),
                            u.get("cache_creation_input_tokens").and_then(Value::as_u64).unwrap_or(0),
                        );
                        let m = merge_input_usage((cur_in, cur_read, cur_create), d);
                        if m != (cur_in, cur_read, cur_create) {
                            in_tokens += m.0.saturating_sub(cur_in);
                            cache_read += m.1.saturating_sub(cur_read);
                            cache_create += m.2.saturating_sub(cur_create);
                            // 只补「新增的计点」：用同一套加权口径对新旧值求差。
                            let added = budget_points(m.0, m.1, m.2)
                                .saturating_sub(budget_points(cur_in, cur_read, cur_create));
                            turn_tokens += added;
                            // 任务级预算：中转端点补报的输入量同样计入（与上一行同口径）。
                            task_budget.record(added);
                            cfg.last_input.set(m.0 + m.1 + m.2);
                            cur_in = m.0;
                            cur_read = m.1;
                            cur_create = m.2;
                        }
                    }
                }
                "message_stop" => {
                    saw_message_stop = true;
                    // CMD-083：每个模型往返的用量样本进入 Harness 指标（只记账）。
                    harness.record_usage(cur_in, cur_read, cur_create, cur_out);
                    // Phase 8 · Wave P8-0：同一份样本进回合遥测（零模型开销）。
                    turn_telemetry.on_usage(cur_in, cur_read, cur_out);
                    // M8：同一份用量样本同时进入前缀稳定跟踪器，暴露
                    // cache_read_tokens / cache_hit_ratio 等 trace 指标。
                    if let Ok(mut tracker) = prompt_layout::global_tracker().lock() {
                        tracker.record_usage(cur_in, cur_read, cur_create);
                    }
                    // ── M1：上下文预算探针（2026-12-08）──────────────────────────
                    // Provider 实报总输入 = 直付 + 缓存读 + 缓存写。探针必须在
                    // `observe` **之前**构造，才能如实测量「学习前」的预测误差；
                    // 学到的比例尺只影响下一轮。
                    let provider_total_input = cur_in
                        .saturating_add(cur_read)
                        .saturating_add(cur_create);
                    if provider_total_input > 0 {
                        let local_est_tokens = local_est.get();
                        let calibrator = tokens::global_calibrator();
                        let local_est_calibrated = calibrator.apply(local_est_tokens);
                        let probe = tokens::TokenBudgetProbe::build_probe(
                            local_est_tokens,
                            local_est_calibrated,
                            provider_total_input,
                            cur_read,
                            cur_create,
                            calibrator.scale_permille(),
                            compacted_this_round || compacted_for_retry,
                        );
                        if let Ok(line) = serde_json::to_string(&probe) {
                            log::info(format!("token_budget_probe {line}"));
                        }
                        // 有 trace sink（`LUNAC_SESSION_TRACE`）时落 JSONL；未配置时
                        // 仅留在内存，零磁盘开销（与 harness 其余事件同一条纪律）。
                        let session_id = harness.tracker.session_id.clone();
                        let turn = harness.tracker.turn_index;
                        harness.log.append(harness::SessionEvent::TokenBudgetProbe {
                            session_id,
                            turn,
                            probe: serde_json::to_value(&probe).unwrap_or(Value::Null),
                        });
                        // 先探针、后学习：本轮的 probe 是「预测」，不是「马后炮」。
                        calibrator.observe(local_est_tokens, provider_total_input);
                    }
                    // 一次 API 请求 = 一条对账明细（与平台用量页逐行对齐）
                    req_log.push(json!({
                        "in": cur_in,
                        "read": cur_read,
                        "create": cur_create,
                        "out": cur_out,
                    }));
                    // 逐请求**当场上报**（2026-10-06）：回合被取消 / 中断 / agent 被强杀时拿不到
                    // 收尾的 `result.usage`，前端就一条账都不落 —— 而平台照计费。实测 2026-10-02：
                    // agent 日志 389 次请求、平台 401 次、本地 `usage-*.jsonl` 只有 308 次（有一轮
                    // 36 次请求整轮没落账）。前端把这条累计起来；**正常收尾仍以 `result.usage`
                    // 为准**（那是权威值，还含子代理），只有异常收尾才用累计值兜底。
                    emit(json!({
                        "type": "usage_delta",
                        "usage": {
                            "in": cur_in,
                            "read": cur_read,
                            "create": cur_create,
                            "out": cur_out,
                        },
                    }));
                    // 逐请求命中率 + 本侧是否改写前缀：两截证据落在同一行，离线即可归因，
                    // 不必再去前端 usage-*.jsonl 里对齐（2026-09-20，规则 23 的归因埋点）
                    let ctx = cur_in + cur_read + cur_create;
                    log::info(format!(
                        "请求用量 问#{} #{} in={} read={} create={} out={} 命中率={:.1}% 公共前缀={}条",
                        question_seq,
                        req_log.len(),
                        cur_in,
                        cur_read,
                        cur_create,
                        cur_out,
                        if ctx > 0 {
                            cur_read as f64 / ctx as f64 * 100.0
                        } else {
                            0.0
                        },
                        common_log.last().copied().unwrap_or(0),
                    ));
                    emit_stream_event(json!({ "type": "message_stop" }));
                }
                "error" => {
                    api_error = Some(
                        ev.pointer("/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("未知流错误")
                            .to_string(),
                    );
                }
                _ => {}
            }
        }
        // 读线程可能还攥着管道：把它放开（主循环不 join —— EOF 与否都不影响结论）。
        drop(raw_rx);

        // CMD-100：**零载荷** SSE 断流（一个 text/thinking/tool_use 字节都没吐出来）时，
        // 重发不会产生重复文本 ⇒ 用同一套瞬时失败退避环干净地重试，而不是直接把回合
        // 判死。已经吐过内容（或端点明确回了 `error`）就绝不重发。
        if stream_broken.is_some()
            && !sse_emitted_any
            && api_error.is_none()
            && transient_attempt < MAX_API_RETRIES
        {
            let why = stream_broken.clone().unwrap_or_default();
            transient_attempt += 1;
            let delay = retry_delay_ms(transient_attempt, None);
            emit_api_retry(transient_attempt, None, delay, &why);
            log::warn(format!(
                "SSE 零载荷断流（{why}），第 {transient_attempt} 次退避重试"
            ));
            if sleep_or_cancel(Duration::from_millis(delay)) {
                log::info("TURN_CANCEL：零载荷 SSE 重试退避被用户停止");
                paused_now = true;
            } else {
                // 计数器在轮首保留（见 `sse_retry_pending` 声明处）。
                sse_retry_pending = true;
                continue;
            }
        }

        // CMD-038：用户在流式期间按了停止 ⇒ 就在这里收口。**不能**走下去 ——
        // 下面 `stream_verdict` 会因为「没走到 message_stop」判成 `Refuse`，
        // 于是本轮变成 `error_during_execution`（界面上是一条错误），而用户要的是
        // 「已暂停」。history 此刻尚未追加本轮的 assistant 消息，收口点是干净的。
        if paused_now {
            log::info(format!("pause=q{question_seq} at=stream（用户停止，中断在飞的回复）"));
            set_turn_phase(&mut turn_phase, TurnPhase::Interrupted, question_seq);
            save_checkpoint(true, question_seq, task_budget.used, approval, history);
            emit(json!({ "type": "system", "subtype": "paused" }));
            break;
        }

        // 调试转储：流式响应记「累积后的最终报文」（content 块 + usage），不记原始 SSE 行。
        // 为什么不记原始行：一轮回复的 text/thinking 增量可达数千行，tool_use 的
        // input_json_delta 更是逐字符事件，原始行会把转储撑大几十倍且几乎不可读；最终报文
        // 既能看清端点回了什么，又天然被体积上限兜住。需要逐字时序时另有 stream.jsonl。
        if dump_on {
            let content: Vec<Value> = blocks
                .iter()
                .filter_map(|b| match b.kind.as_str() {
                    "text" if !b.text.is_empty() => Some(json!({ "type": "text", "text": b.text })),
                    "thinking" if !b.text.is_empty() => {
                        Some(json!({ "type": "thinking", "thinking": b.text }))
                    }
                    "tool_use" => Some(json!({
                        "type": "tool_use", "id": b.id, "name": b.name, "input_json": b.json,
                    })),
                    _ => None,
                })
                .collect();
            let resp_body = json!({
                "content": content,
                "usage": { "in": cur_in, "read": cur_read, "create": cur_create, "out": cur_out },
            });
            log::dump_api("response", &dump_rid, &cfg.model, Some(resp_status), None, &resp_body);
        }

        if let Some(err) = api_error {
            write_turn_checkpoint(
                harness,
                &tctx.cwd,
                "error",
                harness.tracker.step_index.saturating_sub(1),
            );
            harness.end_turn("error");
            return finish_error(history, base, &err, started, turns);
        }

        // ── 组装本轮块 ──────────────────────────────────────────
        // display = 发给前端展示（含 thinking）；hist = 写回上下文。
        // Batch V4-1：同一用户回合内的工具往返保留 thinking（含 signature /
        // OpenAI reasoning_content），让模型不必每步重新推导；端点拒收时自动降级。
        let replay_thinking = endpoint_thinking_replay_allowed(&turn_cfg.endpoint);
        let mut display: Vec<Value> = Vec::new();
        let mut hist: Vec<Value> = Vec::new();
        let mut calls: Vec<(String, String, Value)> = Vec::new();

        for b in &blocks {
            match b.kind.as_str() {
                "thinking" if !b.text.is_empty() || !b.signature.is_empty() => {
                    display.push(json!({ "type": "thinking", "thinking": b.text }));
                    if replay_thinking {
                        let mut blk = json!({ "type": "thinking", "thinking": b.text });
                        if !b.signature.is_empty() {
                            blk["signature"] = json!(b.signature);
                        }
                        hist.push(blk);
                    }
                }
                "text" if !b.text.is_empty() => {
                    final_text = b.text.clone();
                    contract_text.push_str(&b.text);
                    contract_text.push('\n');
                    let blk = json!({ "type": "text", "text": b.text });
                    display.push(blk.clone());
                    hist.push(blk);
                }
                "tool_use" => {
                    // 优先用 input_json_delta 累积出来的完整 JSON —— 兼容端点
                    // （如 DeepSeek 的 Anthropic 层）会在 content_block_start
                    // 里先塞一个占位 `"input": {}`，只看它会拿到空参数。
                    let input = if !b.json.trim().is_empty() {
                        match serde_json::from_str::<Value>(&b.json) {
                            Ok(v) if v.is_object() => v,
                            Ok(_) => {
                                // 合法 JSON 但不是对象：参数形态不对，同样不许猜。
                                if bad_tool_json.is_none() {
                                    bad_tool_json =
                                        Some(format!("{} 的参数不是 JSON 对象", b.name));
                                    bad_tool_call =
                                        Some((b.name.clone(), "参数不是 JSON 对象".to_string()));
                                }
                                Value::Null
                            }
                            Err(e) => {
                                elog!("[agent] tool_use input 不是合法 JSON（{e}）");
                                if bad_tool_json.is_none() {
                                    bad_tool_json = Some(format!("{}：{e}", b.name));
                                    bad_tool_call = Some((b.name.clone(), e.to_string()));
                                }
                                Value::Null
                            }
                        }
                    } else if b.input.is_object() {
                        b.input.clone()
                    } else {
                        // 既没有 delta、start 里也没有对象：这就是「没有参数」。
                        // 保留 `{}`（部分工具确实无参），但**只有**在流完整性通过时才走到执行。
                        json!({})
                    };
                    let blk = json!({
                        "type": "tool_use",
                        "id": b.id,
                        "name": b.name,
                        "input": input,
                    });
                    display.push(blk.clone());
                    hist.push(blk);
                    calls.push((b.id.clone(), b.name.clone(), input));
                }
                _ => {}
            }
        }

        // 流不完整 ⇒ 拒执行。**display 照常发给前端**（用户要看到模型说了什么、
        // 差点调什么），但 `calls` 清空 ⇒ 下面走「没有工具调用」的收尾分支并回错误。
        if let StreamVerdict::Refuse(why) = stream_verdict(
            saw_message_stop,
            stream_broken.as_deref(),
            bad_tool_json.as_deref(),
        ) {
            // CMD-087：截断/非法的 `tool_use`（`max_tokens` / EOF 半截 JSON / 语法错误）
            // 先自愈 —— 不执行坏调用、不结束回合，追加一条纠偏 user 消息让模型精简思考后
            // 把大写入拆小重发。只有连续两次都用完才退回下面的 `finish_error`。
            if let Some((tool, err)) = bad_tool_call.as_ref() {
                if let Some(recovery) = tool_json_recovery(
                    tool,
                    err,
                    stop_reason.as_deref(),
                    malformed_tool_recoveries,
                ) {
                    malformed_tool_recoveries += 1;
                    log::warn(format!(
                        "工具参数 JSON 截断/非法（{tool}），自动恢复 {}/{} 次：{err}",
                        malformed_tool_recoveries, MAX_TRUNCATED_TOOL_RECOVERIES
                    ));
                    // 半截 assistant 轮照常给前端看，但**不写进 history**（见下面的理由）。
                    emit(json!({
                        "type": "assistant",
                        "message": { "role": "assistant", "content": display },
                    }));
                    // 追加到 history 末尾，不进固定前缀；下一轮直接重发同一调用。
                    history.push(json!({ "role": "user", "content": recovery }));
                    continue;
                }
            }
            if !calls.is_empty() {
                log::warn(format!(
                    "SSE 流不完整，拒绝执行 {} 个工具调用：{why}",
                    calls.len()
                ));
            }
            // ── Batch B：SSE 传输层瞬断自动退避重试 ────────────────────
            // 上游半途中掐断（`request or response body error` / `unexpected EOF` /
            // 流没走到 `message_stop`）时，半截 assistant 输出**整包丢弃**（既不写
            // history 也不发给前端 —— 否则重发会产生重复文本），退避 1500ms / 3000ms
            // 后自动重发同一轮请求。只有连续 `MAX_SSE_RETRIES` 次都断才把错误交给用户。
            // 前置条件严格：
            //   · 只有**传输层**断流才算（`bad_tool_json` 是模型输出问题，走上面的
            //     `tool_json_recovery`，不能靠重发掩盖）；
            //   · 用户未取消；
            //   · **必须 `!sse_emitted_any`** —— `text_delta` 一到就 `emit_stream_event`
            //     发给前端了，前端 `appendStreamedText` 是**累加**语义且没有撤回事件，
            //     已经吐过内容再重发会让用户看到两份重复文本（CMD-100 的同一条约束，
            //     见上面零载荷重试块）。所以这里只补 CMD-100 接不住的那一类：
            //     流干净 EOF 但**没走到 `message_stop`**（`stream_broken` 为 None）。
            if bad_tool_json.is_none()
                && !sse_emitted_any
                && !paused_now
                && !turn_cancelled()
                && sse_retries < MAX_SSE_RETRIES
            {
                sse_retries += 1;
                let delay_ms = SSE_RETRY_BACKOFF_MS
                    .get(sse_retries - 1)
                    .copied()
                    .unwrap_or(*SSE_RETRY_BACKOFF_MS.last().unwrap_or(&3000));
                log::warn(format!(
                    "SSE 传输层瞬断（{why}），丢弃本轮半截输出，第 {}/{} 次退避重发（{delay_ms}ms）",
                    sse_retries, MAX_SSE_RETRIES
                ));
                emit(json!({
                    "type": "system",
                    "subtype": "api_retry",
                    "attempt": sse_retries,
                    "max_retries": MAX_SSE_RETRIES,
                    "error_status": Value::Null,
                    "delay_ms": delay_ms,
                }));
                if sleep_or_cancel(Duration::from_millis(delay_ms)) {
                    log::info("TURN_CANCEL：SSE 瞬断重试退避被用户停止");
                    paused_now = true;
                    break;
                }
                // history 此刻未被污染（本轮 assistant 还没写回），轮首重发干净。
                continue;
            }
            calls.clear();
            // 立刻报错收尾：不把这条半残的 assistant 轮写进 history（写进去等于让模型
            // 下一轮看到「我说过要调工具、但什么都没有」，它会试着再调一次或用文字圆场，
            // 都比直接告诉用户「流断了，重试」差）。
            emit(json!({
                "type": "assistant",
                "message": { "role": "assistant", "content": display },
            }));
            write_turn_checkpoint(
                harness,
                &tctx.cwd,
                "error",
                harness.tracker.step_index.saturating_sub(1),
            );
            harness.end_turn("error");
            return finish_error(history, base, &why, started, turns);
        }

        // 走到这里说明本轮工具参数全部解析成功（或本轮根本没有工具调用）——
        // 「连续失败」链断了，下一条坏 JSON 重新从 1/2 开始计。
        malformed_tool_recoveries = 0;
        // Batch B：本轮干净收尾 ⇒ 传输层瞬断重试预算复位（下一轮断流重新从 1/2 开始）。
        sse_retries = 0;

        // assistant 整包：前端在没有任何增量时拿它兜底，同时作为后续轮次的上下文
        emit(json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": display },
        }));
        if !hist.is_empty() {
            history.push(json!({ "role": "assistant", "content": hist }));
        }

        // ── G3-2：跨层 / 复杂任务的「写前 4 行契约」硬门禁（默认开）────────────
        // 只在**首次**要落盘 Write / Edit / ApplyPatch 之前拦一次：本轮有写类工具、
        // 且（任务命中复杂词 或 目标跨 ≥ 2 个架构层）、且模型这段文字里没写清
        // ① 调用链端点 ② 不变量 / 单一状态源 ③ 边界文件 ④ 验证命令 ⇒ 不执行写操作，
        // 改把 4 行模板作为一条 user 消息推进 history，让模型先补契约再动手。
        // `pre_write_contract_enforced` 先置真 ⇒ 整回合最多拦 1 次（绝不死循环）。
        // `LUNAC_PRE_WRITE_CONTRACT=0` 关闸；单文件 / 同层小改动不触发。
        if pre_write_contract_enabled()
            && !pre_write_contract_enforced
            && !paused_now
            && !turn_cancelled()
            && calls
                .iter()
                .any(|(_, name, _)| is_file_edit_tool(name.as_str()))
        {
            let targets: Vec<PathBuf> = calls
                .iter()
                .filter(|(_, name, _)| is_file_edit_tool(name.as_str()))
                .filter_map(|(_, _, input)| {
                    input
                        .get("file_path")
                        .or_else(|| input.get("path"))
                        .or_else(|| input.get("notebook_path"))
                        .and_then(Value::as_str)
                        .map(PathBuf::from)
                })
                .collect();
            if quality_gates::requires_pre_write_contract(&prompt, &targets)
                && !quality_gates::has_four_line_contract(&contract_text)
            {
                pre_write_contract_enforced = true;
                log::warn(format!(
                    "写前契约门禁：跨层/复杂任务未先出 4 行契约，已拦下本轮 {} 个写调用",
                    calls.len()
                ));
                emit(json!({
                    "type": "system",
                    "subtype": "pre_write_contract",
                }));
                history.push(json!({
                    "role": "user",
                    "content": quality_gates::pre_write_contract_nudge(),
                }));
                continue;
            }
        }

        // 没有工具调用 ⇒ 本轮本应结束。但若用户在这段**最终回答流式期间**插入了消息，
        // 就在这个安全点注入并再跑一轮（同一个回合、同一份 result）：否则消息会掉到
        // 主循环里，变成一次「前端没有回合状态」的自动提问（§待办 3-28.1）。
        if calls.is_empty() {
            let steer = drain_steering(steer_rx, steer_backlog);
            let injected = apply_steering(steer.inserts, history, question_seq, &mut steer_count);
            if steer.paused {
                paused_now = true;
            }
            // CMD-038：第三个安全点。stdin 线程消费掉那条 `pause` 之后，`steer.paused`
            // 不会再置位 —— 只看队列就会漏掉「流已经读完、用户刚好在轮末按停」。
            if turn_cancelled() {
                if !paused_now {
                    let stale = drain_cancelled_pauses(steer_rx, steer_backlog);
                    log::info(format!(
                        "pause=q{question_seq} at=round_end（TURN_CANCEL，丢弃 {stale} 条残留 pause）"
                    ));
                }
                paused_now = true;
            }
            if paused_now {
                log::info(format!("pause=q{question_seq} at=round_end（轮末安全点收口）"));
                set_turn_phase(&mut turn_phase, TurnPhase::Interrupted, question_seq);
                save_checkpoint(true, question_seq, task_budget.used, approval, history);
                emit(json!({ "type": "system", "subtype": "paused" }));
                break;
            }
            if injected > 0 {
                continue;
            }
            // ── Batch B：预告停机自愈 ────────────────────────────────
            // 症状：模型只说了「接下来我会读取 …」却没发出任何工具调用，旧实现直接
            // 按 `Done` 收口 ⇒ 用户看到一句预告、任务静默丢失。这里追加一条纠偏
            // user 消息让它立刻补上工具调用；上限 2 次，避免变成新的死循环。
            // 顺序在 `paused_now` / `injected` 之后（那两条已经 break / continue），
            // 也在跨层自查与自查闸之前 —— 只说不做时不该先跑审计。
            if looks_like_unfinished_announcement(&final_text)
                && announcement_recoveries < MAX_ANNOUNCEMENT_RECOVERIES
            {
                announcement_recoveries += 1;
                log::warn(format!(
                    "本轮只有预告没有工具调用（正文 {} 字符），自动续推 {}/{} 次",
                    final_text.trim().chars().count(),
                    announcement_recoveries,
                    MAX_ANNOUNCEMENT_RECOVERIES
                ));
                history.push(json!({
                    "role": "user",
                    "content": "你刚才只预告了下一步操作，但没有发出工具调用。请立即调用对应工具，或直接给出最终结论。",
                }));
                continue;
            }
            // ── Batch 5：跨层改动清单自查（每回合最多 1 次，绝不死循环）────────
            // 即使本回合没经过写类工具（`turn_modified_files` 为空）也要跑一次：收尾审计
            // 还要检测仓库根目录有没有用 PowerShell / Python 临时脚本改盘后留下的残渣
            // （`stray-temp-script`）。把警告列表发给前端；若有阻塞级警告
            // （tsx-css-missing / forbidden-pattern / ipc-mismatch）就把清单当作一条
            // 用户侧自检提示推进 history，允许模型再收口修 1 轮。
            // `turn_closure_audited` 先置真 ⇒ 这一轮修完无论结果如何都不会再触发第二次。
            // 用户按停 / 本回合已中断时不插手（那两条分支已经在上面 `break` 走了）。
            if !paused_now && !turn_cancelled() && !turn_closure_audited {
                turn_closure_audited = true;
                let found = quality_gates::audit_cross_layer_closure(
                    &turn_modified_files,
                    &tctx.cwd,
                );
                // 本回合已经跑过 `check:ui-gate` 就不再提醒跑它（提醒本身是幂等的，
                // 只是没必要往上下文里多塞一行）。
                // 同理：本回合已经跑过 Rust 门禁就不再提醒补跑（`rust-gate-reminder`）。
                let mut audit: Vec<quality_gates::ClosureWarning> = found
                    .into_iter()
                    .filter(|w| {
                        !(w.category == "ui-gate-reminder" && turn_ran_ui_gate)
                            && !(w.category == "rust-gate-reminder" && turn_ran_rust_gate)
                    })
                    .collect();
                // G2-1：改动落在真实运行态目录（app-electron / crates / lunac-daemon /
                // scripts/hot-deploy.ps1）时，收口前强制实跑一遍 L1 运行态冒烟；
                // 失败就以阻塞级 `runtime-smoke-failed` 打回模型修复。
                if let Some(smoke) =
                    quality_gates::run_runtime_smoke_gate(&turn_modified_files, &tctx.cwd)
                {
                    audit.push(smoke);
                }
                let nudge = quality_gates::format_closure_audit_nudge(&audit);
                if nudge.is_some() {
                    emit(json!({
                        "type": "system",
                        "subtype": "closure_audit",
                        "blocking": quality_gates::has_blocking_warning(&audit),
                        "warnings": audit.iter().map(|w| json!({
                            "category": w.category,
                            "file": w.file,
                            "message": w.message,
                        })).collect::<Vec<_>>(),
                    }));
                }
                if quality_gates::has_blocking_warning(&audit) {
                    let blocking = audit
                        .iter()
                        .filter(|w| quality_gates::BLOCKING_CATEGORIES.contains(&w.category))
                        .count();
                    log::warn(format!(
                        "跨层自查：本回合改过 {} 个文件，发现 {} 条阻塞级警告，已要求模型补一轮收口",
                        turn_modified_files.len(),
                        blocking
                    ));
                    history.push(json!({
                        "role": "user",
                        "content": nudge.unwrap_or_default(),
                    }));
                    continue;
                }
            }
            // 默认 Append-Only 档先给一次验证提醒；之后正常收尾。
            if !paused_now && !turn_cancelled() && !verify_reminder_sent {
                if edit_verify.needs_verify() {
                    if let Some(reminder) = edit_verify.reminder() {
                        verify_reminder_sent = true;
                        edit_verify.mark_reminded();
                        emit(json!({
                            "type": "system",
                            "subtype": "verify_reminder",
                            "internal_phase": "verify_followup",
                        }));
                        log::info(
                            "改代码后验证底线：最后一次写入后未成功编译/类型检查，收尾前轻提醒",
                        );
                        history.push(json!({
                            "role": "user",
                            "content": reminder,
                        }));
                        continue;
                    }
                }
            }
            // CMD-107（S-4）：`max_tokens` 把输出截断在「只说了开场白、工具一个都没发」的
            // 位置时，旧实现直接按 `success` 收口 —— 用户看到半句话，任务静默丢失。
            // 这里同 `tool_json_recovery` 一样先自愈、只兜底 `MAX_TRUNCATED_TOOL_RECOVERIES`
            // 次：追加一条纠偏 user 消息后重跑本回合，用完才继续按正常收尾。
            // 顺序**故意**在 `paused_now` / `injected` 之后：用户按停或刚插入消息时，
            // 那两条分支已经 `break` / `continue`，不该被自愈抢走。
            if should_recover_pre_tool_max_tokens(
                stop_reason.as_deref(),
                !calls.is_empty(),
                &final_text,
                truncated_tool_recoveries,
            ) {
                truncated_tool_recoveries += 1;
                log::warn(format!(
                    "输出在发出工具调用前触及 max_tokens（正文 {} 字符），自动恢复 {}/{} 次",
                    final_text.trim().chars().count(),
                    truncated_tool_recoveries,
                    MAX_TRUNCATED_TOOL_RECOVERIES
                ));
                // 这一轮的正文已经 emit 给前端；history 里那一条 assistant 也照常保留 ——
                // 与截断 tool_use 的路径不同，这里的轮次是**完整可读**的（只是太短），
                // 删掉它会让模型看不到自己刚说过什么而重复开场白。
                history.push(json!({
                    "role": "user",
                    "content": "上一轮因输出触及 max_tokens 截断，尚未发出工具调用。请大幅精简思考过程，直接发出下一步工具调用或给出完整最终结论。",
                }));
                continue;
            }
            // ── Batch 25 · 轻量自查闸（单次）────────────────────────────
            // 只在本回合**确实改过代码类文件**时问一次：「有没有把临时改动留在盘上」。
            // `self_review_fired` 先置真 ⇒ 本会话绝不会触发第二次（不循环）。
            let review_files: Vec<String> = turn_modified_files
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .filter(|p| is_reviewable_project_source(p, &tctx.cwd))
                .collect();
            if should_trigger_self_review(
                review_files.len(),
                self_review_fired,
                self_review_enabled(),
            ) {
                self_review_fired = true;
                crate::elog!(
                    "[self-review] triggered once for {} modified file(s)",
                    review_files.len()
                );
                history.push(json!({
                    "role": "user",
                    "content": build_self_review_prompt(&review_files),
                }));
                continue;
            }
            set_turn_phase(&mut turn_phase, TurnPhase::Done, question_seq);
            break;
        }

        // ── 执行工具 → 回灌 tool_result ─────────────────────────
        // 写类工具先请用户审批（P2）：一批先全部发出，前端才能把连续 Cmd
        // 合并成一行（findLastCmdGroup）一次决定；随后按顺序阻塞等回包。
        // 工具报错不中断整轮：转成 is_error=true 的 tool_result，模型可自行纠正。
        //
        // plan（只读）档的豁免只对写类工具有效 —— 它们会被 tools::run 直接拒绝，
        // 问了也是白问。放行的那三件（WebSearch / WebFetch / AskUserQuestion）
        // 必须照问：搜索查询词与抓取的目标 URL 都是外部出口，后者的答案只能
        // 从卡片上取（见 gated_in_read_only）。
        // ── PreToolUse hooks（A9）──
        // 这一遍覆盖**全部**工具调用（不只是要审批的那些）：hook 的 deny 对只读工具
        // 同样有效。它与工作区锁、审批卡是「与」关系，谁都不能把谁抵掉。
        let hook_gates: Vec<HookGate> = calls
            .iter()
            .map(|(id, name, input)| hook_tool_gate("PreToolUse", &tctx.cwd, name, id, input))
            .collect();

        // Batch V4-1：信息增益护栏（取代固定 25 轮硬闸）；每轮最多一条合并提示。
        let info_gain_exempt = tctx.read_only
            || tctx.plan_phase.load(Ordering::Relaxed)
            || read_only_intent;
        let info_gain_decision = info_gain.decide_round(&calls, info_gain_exempt);
        let info_gain_notice_idx = info_gain_decision.block.iter().position(|b| *b);
        let mut info_gain_blocked: Vec<bool> = vec![false; calls.len()];
        if let Some(notice) = info_gain_decision.notice.as_ref() {
            log::warn(format!(
                "信息增益护栏：连续 {} 轮无新证据、共 {} 轮只读，本轮拦下 {} 个重复只读调用",
                info_gain.zero_novelty_streak(),
                info_gain.read_rounds(),
                info_gain_decision.blocked_count()
            ));
            emit(json!({
                "type": "system",
                "subtype": "info_gain_guard",
                "zero_novelty_rounds": info_gain.zero_novelty_streak(),
                "read_rounds": info_gain.read_rounds(),
                "blocked": info_gain_decision.blocked_count(),
                "notice": notice.clone(),
            }));
        }
        let mut pendings: Vec<Option<Pending>> = Vec::with_capacity(calls.len());
        let mut hook_denied: Vec<Option<String>> = Vec::with_capacity(calls.len());
        for (idx, ((id, name, input), gate)) in calls.iter().zip(hook_gates).enumerate() {
            let mut pending = None;
            let mut denied = None;
            // 「先解释」闸：必须在 **hook 之后、审批卡之前** 判 —— 否则前端会先弹出
            // 一张写类工具卡，用户点了允许也执行不了（与只读档同一个优先级）。
            // 相位不是 `Executing` 就一律按只读轮处理（`AwaitingUser` 也一样：
            // 用户还没答应继续，模型不能换个工具再试）。
            let mut explain_denial = if turn_phase.allows_writes() {
                None
            } else {
                explain_first_denial(true, name, input, skill_list)
            };
            // Batch V4-1：信息增益护栏（执行前拦截）。仅拦重复 Read 区间 / 冗余 Grep
            // （未见文件最多 2 次宽限读取）；**绝不能并进 `explain_denial`**：那条分支
            // 会把 `turn_phase` 翻成 `AwaitingUser`，造成「只读没得读、写又不让写」死锁。
            let info_gain_denial = if info_gain_decision.block.get(idx).copied().unwrap_or(false) {
                info_gain_blocked[idx] = true;
                if Some(idx) == info_gain_notice_idx {
                    info_gain_decision.notice.clone()
                } else {
                    Some("suppressed duplicate read-only call (see the single consolidated info-gain guard notice in this round)".to_string())
                }
            } else {
                None
            };
            match gate {
                HookGate::Deny(r) => denied = Some(format!("Denied by PreToolUse hook: {r}")),
                // 护栏：不弹卡、不执行、不改相位，只回一条错工具结果。
                _ if info_gain_denial.is_some() => denied = info_gain_denial,
                _ if explain_denial.is_some() => {
                    log::info(format!(
                        "explain-first 闸：拒绝 {name}（用户要求先解释，再决定是否继续）"
                    ));
                    set_turn_phase(&mut turn_phase, TurnPhase::AwaitingUser, question_seq);
                    denied = explain_denial.take();
                }
                _ => {
                    // R4 预检先于审批：Deny 不弹卡；Ask 强制人工确认（auto 档也不例外）。
                    let r4 = tools::r4_preflight(&tctx, name, input);
                    let force_user_confirmation = matches!(r4, tools::R4Preflight::Ask(_));
                    let outside_workspace = matches!(
                        &r4,
                        tools::R4Preflight::Ask(reason)
                            if tools::r4_ask_is_outside_workspace(reason)
                    );
                    if let tools::R4Preflight::Deny(reason) = &r4 {
                        denied = Some(reason.clone());
                    } else {
                        // hook 放行 ⇒ 只剩「安全分析命中」这一种情况还能把卡叫回来；
                        // R4 的 Ask 不可被 hook 的 allow 覆盖。
                        let allowed = matches!(gate, HookGate::Allow)
                            && !hook_allow_needs_card(name, input)
                            && !force_user_confirmation;
                        let mode_allows_write =
                            !tctx.read_only || tools::gated_in_read_only(name);
                        let session_granted =
                            tools::session_grant_covers_call(&tctx, name, input);
                        let needs_card = !session_granted
                            && ((needs_approval_with(name, input, skill_list)
                                && mode_allows_write)
                                || (force_user_confirmation && mode_allows_write));
                        if !allowed && needs_card {
                            match approval_policy() {
                                // 单发：没有回包通道 ⇒ 需审批的工具直接拒（绝不静默挂起）。
                                // 例外 = 用户 `--unattended-allow` 点名的写类工具（阶段 2B），
                                // 且凭据扫描必须干净（`hook_allow_needs_card` 为假）。
                                ApprovalPolicy::UnattendedDeny
                                    if unattended_allows(name)
                                        && !hook_allow_needs_card(name, input)
                                        && !force_user_confirmation => {}
                                ApprovalPolicy::UnattendedDeny => {
                                    denied = Some(unattended_deny_reason(name))
                                }
                                // 单发 + --dangerously-skip-permissions：用户显式承担 ⇒ 放行；
                                // 但 R4 的 Ask 仍然没有人工通道 ⇒ 拒绝，绝不静默落盘。
                                ApprovalPolicy::UnattendedAllow if force_user_confirmation => {
                                    denied = Some(format!(
                                        "SecurityGuard requires user confirmation for {name}, and this \
                                         channel has no approval UI. Run it from the desktop app."
                                    ))
                                }
                                ApprovalPolicy::UnattendedAllow => {}
                                // 常驻：现状（需 stdio 审批开关）
                                ApprovalPolicy::Stdio if ask_permission => {
                                    // PermissionRequest（A9）：只在「本来就要弹卡」的这一刻问 ——
                                    // 它能替用户答这一问（allow = 免卡，deny = 直接拒）
                                    match hook_tool_gate("PermissionRequest", &tctx.cwd, name, id, input)
                                    {
                                        HookGate::Deny(r) => {
                                            denied =
                                                Some(format!("Denied by PermissionRequest hook: {r}"))
                                        }
                                        HookGate::Allow
                                            if !hook_allow_needs_card(name, input)
                                                && !force_user_confirmation => {}
                                        // 第二模型预审（§待。3-28.14）：只可能「拒」或「交给人」。
                                        // 。与用户点拒绝同一条路（理由进工具结果 / 对话流）。
                                        // 交给。照旧弹卡。*没有 allow 这一。*。
                                        _ => match second_review::gate(name, input) {
                                            Some(reason) => denied = Some(reason),
                                            None => {
                                                pending = Some(open_approval(
                                                    name,
                                                    id,
                                                    input,
                                                    None,
                                                    force_user_confirmation,
                                                    outside_workspace,
                                                ))
                                            }
                                        },
                                    }
                                }
                                ApprovalPolicy::Stdio => {}
                            }
                        }
                    }
                }
            }
            pendings.push(pending);
            hook_denied.push(denied);
        }

        // 先把审批**按原顺序**全部解完（审批是阻塞等用户，且顺序不能乱：前端按
        // 「未应答行」合并同一批命令，乱序会打乱卡片与合并结果）。
        let mut interrupted = false;
        let mut run_inputs: Vec<Value> = Vec::with_capacity(calls.len());
        let mut denieds: Vec<Option<String>> = Vec::with_capacity(calls.len());
        for (i, ((_id, name, input), pending)) in calls.iter().zip(pendings).enumerate() {
            let mut run_input = input.clone();
            // hook 的拒绝先落座；审批卡只可能再补一个拒绝，不可能把它翻回来
            let mut denied: Option<String> = hook_denied[i].clone();
            if let Some(p) = pending {
                match await_approval(p, input) {
                    Decision::Allow(approved) => run_input = approved,
                    Decision::AllowWithSessionGrant(approved) => {
                        tools::grant_session_outside_for_call(tctx, name, input);
                        log::info(format!(
                            "审批：本次会话允许 {name} 访问工作区外目标目录"
                        ));
                        run_input = approved;
                    }
                    Decision::Deny(msg, stop) => {
                        interrupted |= stop;
                        denied = Some(msg);
                    }
                }
            }
            run_inputs.push(run_input);
            denieds.push(denied);
        }

        // ── CMD-100：未变更 `Read` 去重（起批前预扫描）─────────────────────
        // 只读工具在并行线程里执行，线程里借不到 `&mut harness`；因此在起批之前就把命中
        // 的 stub 算好，命中项**不再真正读文件**（省的是 token，也省一次 IO）。
        let mut read_stubs: Vec<Option<String>> = vec![None; calls.len()];
        if harness.heuristics.dedup_unchanged_reads {
            // 批按调用原顺序执行 ⇒ 只要**前面**出现过可能改文件的调用，后面的 Read
            // 一律不走缓存（否则会拿到本轮修改前的旧内容）。保守起见被拒绝的写类
            // 调用也算「可能改过」—— 只损失一次优化，绝不返回陈旧文本。
            let mut seen_mutation = false;
            let mut seen_batch_reads: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for (i, (_id, name, _input)) in calls.iter().enumerate() {
                if matches!(
                    name.as_str(),
                    "Write"
                        | "Edit"
                        | "NotebookEdit"
                        | "ApplyPatch"
                        | "Cmd"
                        | "PowerShell"
                        | "SandboxExec"
                ) {
                    seen_mutation = true;
                    continue;
                }
                if name != "Read" || denieds[i].is_some() || seen_mutation {
                    continue;
                }
                // BE-1 P1-5：优先用工具层的 `(canonical_path, offset, limit)` 缓存，短桩
                // 文案与 `tools::read` 完全同源；未命中再退回 CMD-100 的 harness 缓存。
                if let Some(stub) = tools::unchanged_read_stub(tctx, &run_inputs[i]) {
                    let path = run_inputs[i]
                        .get("file_path")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    log::info(format!("未变更 Read 去重命中：{path}"));
                    read_stubs[i] = Some(stub);
                    continue;
                }
                let Some(key) = harness::read_cache_key(&run_inputs[i]) else {
                    continue;
                };
                let Some(path) = run_inputs[i].get("file_path").and_then(Value::as_str)
                else {
                    continue;
                };
                let bypass = run_inputs[i]
                    .get("bypass_read_cache")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !bypass && !seen_batch_reads.insert(key.clone()) {
                    let off = run_inputs[i]
                        .get("offset")
                        .and_then(Value::as_u64)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "1".to_string());
                    let lim = run_inputs[i]
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "default".to_string());
                    log::info(format!("同批重复 Read 去重命中：{path}"));
                    read_stubs[i] = Some(format!(
                        "[unchanged since previous Read in this session (path={path}, offset={off}, limit={lim}); reuse prior context and proceed to Edit/ApplyPatch]"
                    ));
                    continue;
                }
                // 与 `Read` 工具同一条路径解析/越界闸；解析失败就交给真正的工具去报错。
                let Ok(resolved) = tools::resolve_read_path(tctx, path) else {
                    continue;
                };
                let Ok(meta) = std::fs::metadata(&resolved) else {
                    continue;
                };
                let Ok(modified) = meta.modified() else {
                    continue;
                };
                let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH) else {
                    continue;
                };
                if let Some(stub) =
                    harness.check_unchanged_read(&key, path, since.as_millis(), meta.len())
                {
                    log::info(format!(
                        "未变更 Read 去重命中：{path}（{} 字节）",
                        meta.len()
                    ));
                    read_stubs[i] = Some(stub);
                }
            }
        }

        // 按批执行：**连续的**只读调用 / **连续的**子代理调用各自并行（上限分别是
        // `TOOL_PARALLELISM` / `SUBAGENT_PARALLELISM`），其余串行。
        // 结果一律按下标回填 ⇒ 回灌顺序恒等于 tool_use 的原顺序。
        //
        // 「谁是自己发 API 请求的那种调用」**只判定一次**（`subagent_call()`），规划与执行
        // 共用这份结论 —— 此前判定散在批循环里，A14 再加一处并发分支就会出现
        // 共用这份结论 —— 此前判定散在批循环里，A14 再加一处并发分支就会出现
        let subagent_kinds: Vec<Option<SubagentCall<'_>>> = calls
            .iter()
            .map(|(_id, name, input)| subagent_call(name, input, skill_list))
            .collect();
        let mut slots: Vec<Option<(String, bool)>> = vec![None; calls.len()];
        // CMD-083：整批工具的执行耗时（含审批等待）；只用于 Harness 指标 / trace。
        let tools_started = Instant::now();
        for (kind, range) in plan_tool_batches(&calls, &subagent_kinds) {
            // CMD-053：用户按了停止 ⇒ **后面的批一条都不许再起**。
            // 原先只有「正在跑的那条」会被打断，同批里排在后面的调用照旧依次启动 ——
            // 用户看到的是「点了停止还在往下跑」。留空的槽位由下面统一填成
            // `tool was not executed` 的错误结果，模型据此知道这些没跑。
            if turn_cancelled() {
                log::info(format!(
                    "pause：批次 {:?}[{}..{}] 因回合取消未执行",
                    kind, range.start, range.end
                ));
                continue;
            }
            if kind == BatchKind::Subagent {
                // ── 子代理并行批（A14）──
                // 每个子代理一条线程、**各自一份 `Cfg`**：`Cfg` 里有 `Cell`（思考形态、
                // 实测体积缓存）⇒ 不是 `Sync`，`&Cfg` 过不了线程边界。用给后台复盘准备的
                // `detached()`；它复制的是**当前已跑通并缓存**的思考形态，所以子代理不会
                // 退回到一个端点不认的形态（同 `run_subagent` 的既有做法）。
                // 必须在 spawn **之前**建好 —— 建 client 要 `&Cfg`，而它只活在主线程上。
                let mut jobs: Vec<(usize, Cfg, SubagentCall<'_>)> = Vec::with_capacity(range.len());
                let mut spawn_err: Option<String> = None;
                for i in range.clone() {
                    match cfg.detached() {
                        Ok(c) => jobs.push((i, c, subagent_kinds[i].expect("并行批内必有形态"))),
                        Err(e) => {
                            spawn_err = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = spawn_err {
                    // 建不出 http client（极罕见）⇒ 这一批**退回串行**用主 cfg 跑完：
                    // 宁可慢，也不能把调用静默丢成空结果。
                    log::warn(format!("子代理并行批准备失败（{e}），退回串行执行"));
                    for i in range.clone() {
                        slots[i] = Some(run_subagent_call(
                            cfg,
                            tctx,
                            &subagent_defs,
                            skill_list,
                            subagent_system,
                            ask_permission,
                            Some(calls[i].0.as_str()),
                            subagent_kinds[i].expect("并行批内必有形态"),
                            &run_inputs[i],
                            denieds[i].as_deref(),
                        ));
                    }
                    continue;
                }
                // 引用是 Copy，`move` 闭包拷进去的是引用本身（不会把 `subagent_defs`
                // 整个移走 —— 后面几批还要用）。
                let (defs_ref, skills_ref, sys_ref, calls_ref, inputs_ref, denieds_ref) = (
                    &subagent_defs,
                    skill_list,
                    subagent_system,
                    &calls,
                    &run_inputs,
                    &denieds,
                );
                log::info(format!(
                    "子代理并行批 {} 条（并发上限 {SUBAGENT_PARALLELISM}）: {}",
                    range.len(),
                    range
                        .clone()
                        .map(|i| calls[i].1.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                let mut jobs = jobs.into_iter();
                loop {
                    let chunk: Vec<(usize, Cfg, SubagentCall<'_>)> =
                        jobs.by_ref().take(SUBAGENT_PARALLELISM).collect();
                    if chunk.is_empty() {
                        break;
                    }
                    let done: Vec<(usize, String, bool)> = thread::scope(|s| {
                        let handles: Vec<_> = chunk
                            .into_iter()
                            .map(|(i, my_cfg, k)| {
                                (
                                    i,
                                    s.spawn(move || {
                                        let (text, is_error) = run_subagent_call(
                                            &my_cfg,
                                            tctx,
                                            defs_ref,
                                            skills_ref,
                                            sys_ref,
                                            ask_permission,
                                            Some(calls_ref[i].0.as_str()),
                                            k,
                                            &inputs_ref[i],
                                            denieds_ref[i].as_deref(),
                                        );
                                        (i, text, is_error)
                                    }),
                                )
                            })
                            .collect();
                        handles
                            .into_iter()
                            .map(|(i, h)| {
                                h.join().unwrap_or_else(|_| {
                                    (i, "Error: subagent worker panicked".into(), true)
                                })
                            })
                            .collect()
                    });
                    // 回填仍按下标 ⇒ 报告回灌顺序恒等于 tool_use 原顺序（与只读批同一条纪律）
                    for (i, text, is_error) in done {
                        slots[i] = Some((text, is_error));
                    }
                }
                continue;
            }
            if kind == BatchKind::ReadOnly {
                // 只读批里只可能出现内置工具（白名单见 tools::parallel_safe）⇒ 不需要
                // MCP 桥，也就绕开了 `&mut Bridge` 无法跨线程共享的问题。
                // 并发上限靠**分块 + 块内 join** 实现，不引信号量。
                // 先把三个只读切片取成 `&`（引用是 Copy，`move` 闭包拷进去的是引用
                // 本身，不会把 `calls` 整个移走 —— 后面还要用它组装回灌结果）。
                let (calls_ref, inputs_ref, denieds_ref, stubs_ref) =
                    (&calls, &run_inputs, &denieds, &read_stubs);
                log::info(format!(
                    "只读工具并行批 {} 条（并发上限 {TOOL_PARALLELISM}）: {}",
                    range.len(),
                    range
                        .clone()
                        .map(|i| calls[i].1.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                let mut start = range.start;
                while start < range.end {
                    let end = (start + TOOL_PARALLELISM).min(range.end);
                    let done: Vec<(usize, String, bool)> = thread::scope(|s| {
                        let handles: Vec<_> = (start..end)
                            .map(|i| {
                                (
                                    i,
                                    s.spawn(move || {
                                        if let Some(stub) = &stubs_ref[i] {
                                            return (i, stub.clone(), false);
                                        }
                                        let (text, is_error) = run_one_tool(
                                            tctx,
                                            None,
                                            skill_list,
                                            &calls_ref[i].0,
                                            &calls_ref[i].1,
                                            &inputs_ref[i],
                                            denieds_ref[i].as_deref(),
                                        );
                                        (i, text, is_error)
                                    }),
                                )
                            })
                            .collect();
                        handles
                            .into_iter()
                            .map(|(i, h)| {
                                h.join()
                                    .unwrap_or_else(|_| (i, "Error: tool worker panicked".into(), true))
                            })
                            .collect()
                    });
                    for (i, text, is_error) in done {
                        slots[i] = Some((text, is_error));
                    }
                    start = end;
                }
                continue;
            }
            // ── 串行批 ──
            let i = range.start;
            slots[i] = Some(match subagent_kinds[i] {
                Some(k) => run_subagent_call(
                    cfg,
                    tctx,
                    &subagent_defs,
                    skill_list,
                    subagent_system,
                    ask_permission,
                    Some(calls[i].0.as_str()),
                    k,
                    &run_inputs[i],
                    denieds[i].as_deref(),
                ),
                None => match read_stubs[i].as_deref() {
                    Some(stub) => (stub.to_string(), false),
                    None => run_one_tool(
                        tctx,
                        mcp_bridge.as_deref_mut(),
                        skill_list,
                        &calls[i].0,
                        &calls[i].1,
                        &run_inputs[i],
                        denieds[i].as_deref(),
                    ),
                },
            });
        }

        let mut results: Vec<Value> = Vec::with_capacity(calls.len());
        // U1-A：与 `results` 同下标的「这条工具结果是不是错误」（不是错误 = 成功）。
        let mut slots_failed: Vec<bool> = vec![false; calls.len()];
        let tool_elapsed_ms = tools_started.elapsed().as_millis() as u64;
        for (idx, ((id, name, input), slot)) in calls.iter().zip(slots).enumerate() {
            let (mut text, mut is_error) =
                slot.unwrap_or_else(|| ("Error: tool was not executed".into(), true));
            // Batch V4-1：同一轮里只保留一条合并护栏提示；其余被拦的并行调用
            // 用非错误的短桩占位，避免 N 条相同 error 刷屏。
            if info_gain_blocked[idx] && Some(idx) != info_gain_notice_idx {
                text = "[suppressed duplicate read-only call: see the single info-gain guard notice earlier in this round]".into();
                is_error = false;
            }
            // U1-A：本轮的失败位（硬闸计数只看「成功」的写类工具）。
            if is_error {
                slots_failed[idx] = true;
            }
            // CMD-083：工具完成即记账（重复读取检测依赖稳定的 target_key）。
            let target = harness::target_key(name, input);
            harness.record_tool_call(name, &target, !is_error, tool_elapsed_ms);
            // Phase 8 · Wave P8-0：回合行为遥测 + 防碎步触发器（同一文件连续单点
            // `Edit` ⇒ 一行引导拼进已有 `tool_result` 内部，固定前缀一字不动）。
            let edit_target = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(Value::as_str);
            if let Some(hint) =
                turn_telemetry.on_tool_call(rounds as u32, name.as_str(), edit_target, is_error)
            {
                if harness.heuristics.fragmented_edit_nudge() {
                    text.push('\n');
                    text.push_str(&hint.message());
                }
            }
            // CMD-086：同一文件本回合被读 >= 3 次时，把一行提示**拼进已有 tool_result
            // 内部**（不新增消息 / 块 ⇒ 固定前缀不动）。`LUNAC_HARNESS_HEURISTICS=0` 时静默。
            if name == "Read" {
                if let Some(hint) = harness.repeat_read_nudge(&target) {
                    text.push('\n');
                    text.push_str(hint);
                }
            }
            // CMD-100：成功读到内容后记下 (mtime, len)，下一次同范围请求才可去重；
            // 命中去重（`read_stubs[idx]` 为 `Some`）时缓存已经是新鲜的，不重复记。
            let effective_input = &run_inputs[idx];
            if name == "Read" && !is_error && read_stubs[idx].is_none() {
                if let Some((key, mtime_ms, len)) =
                    read_file_fingerprint(tctx, effective_input)
                {
                    harness.record_read_fingerprint(key, mtime_ms, len);
                }
            }
            // CMD-100：任何可能改文件的工具之后，旧指纹必须失效（shell / patch 全清）。
            harness.invalidate_read_cache_for(name, effective_input);
            // ── Batch 5：记下本回合写过的文件（收口前跑一次跨层自查）──────────
            // 只认写类工具的成功调用；路径相对 cwd 解析，失败则原样保留。
            // `ApplyPatch` 一次改多个文件：入参是整段 patch 文本，按 `*** ` 头把路径抠出来。
            if !is_error && name == "ApplyPatch" {
                let raw = effective_input
                    .get("patch")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Ok(parsed) = apply_patch::parse(raw) {
                    for p in parsed.paths() {
                        edit_verify.note_write(&p);
                        record_turn_modified(&mut turn_modified_files, &tctx.cwd, &p);
                    }
                }
            }
            if !is_error && is_file_edit_tool(name.as_str()) {
                if let Some(p) = effective_input
                    .get("file_path")
                    .or_else(|| effective_input.get("path"))
                    .or_else(|| effective_input.get("notebook_path"))
                    .and_then(Value::as_str)
                {
                    edit_verify.note_write(p);
                    record_turn_modified(&mut turn_modified_files, &tctx.cwd, p);
                }
            }
            // Shell 命令结果：成功的编译 / 类型检查会清除待验证状态。
            if matches!(
                name.as_str(),
                "Bash" | "PowerShell" | "Shell" | "Cmd" | "SandboxExec"
            ) {
                let cmd = effective_input
                    .get("command")
                    .or_else(|| effective_input.get("script"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !cmd.is_empty() {
                    let succeeded = edit_verify::command_succeeded(&text, is_error);
                    edit_verify.note_command(cmd, succeeded);
                }
            }
            // `check:ui-gate` 是否在本回合内跑过（Bash / 后台命令都算）。
            if name == "Bash" || name == "PowerShell" || name == "Shell" {
                let cmd = effective_input
                    .get("command")
                    .or_else(|| effective_input.get("script"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if cmd.contains("check:ui-gate") {
                    turn_ran_ui_gate = true;
                }
                // Plan A · P1-A：后端快速回归门禁的三种跑法都算「本回合跑过」。
                if cmd.contains("cargo check --tests")
                    || cmd.contains("cargo test")
                    || cmd.contains("check-backend-gate")
                {
                    turn_ran_rust_gate = true;
                }
            }
            // CMD-084 P0-1：`Agent` 完成时把子代理运行回合数 / 墙钟时间并进会话指标，
            // 并发出 `subagent_finished` trace 事件（角色取自本次入参，缺省 general）。
            if name == "Agent" {
                let role = subagent_role::Role::parse(
                    input.get("role").and_then(Value::as_str).unwrap_or(""),
                );
                harness.record_subagent_run(role.as_str(), tool_elapsed_ms, !is_error);
            }
            results.push(tool_result_block(name, id, text, is_error));
        }

        // ── 子目录记忆懒加载（2026-10-12，§待办 3-1a 子目录级）──────────────
        // 对本轮**真正触碰过**的合格子目录，把其 AGENTS.md 拼进**对应 tool_result 的文本内部**
        // （不新增消息 / 块 ⇒ 固定前缀一字不动；判据链与落点纪律见 `inject_subdir_memory`）。
        inject_subdir_memory(
            &tctx.cwd,
            history.as_slice(),
            &calls,
            &run_inputs,
            &denieds,
            &mut results,
        );

        // ── 后台结果回流（2026-10-01，用户选的形态：「攒着，下次工具调用时带上」）──
        // 已跑完的后台命令，输出在这里**随 tool_result 一起**交给模型。
        // **不单独 push 一条消息**：那会改变 `history` 末尾的消息形态，把端点侧前缀缓存
        // 整段打掉（见 `TOOL_BUDGET_HINT` 上方那张表）。拼进**已有**的 tool_result 内部
        // 则只有它自己那条。—。而它本来就是这一轮新产生、还没被缓存过的内容。
        //
        // ⚠️ 已知边界（如实记）：模型**不再调工具**（直接作答收尾）时这一轮没有
        // tool_result 可挂，那条后台输出会留在队列里，等到**下一次**有工具调用时才交付。
        let bg = take_background_results();
        if !bg.is_empty() && !results.is_empty() {
            let extra = bg.join("\n\n");
            let last = results.last_mut().expect("上面刚判过非空");
            if let Some(prev) = last.get("content").and_then(Value::as_str) {
                last["content"] = json!(format!("{prev}\n\n{extra}"));
                log::info(format!("后台结果已随 tool_result 交给模型（{} 条）", bg.len()));
            }
        }
        // ── 卡住检测 · 第 1 步：更新窗口并判定（2026-10-01）──────────
        // 旧滚动卡住检测默认关闭（`LUNAC_LEGACY_COACHING=1` 回退）；默认由严格的
        // 「完全相同工具 + 参数 + 报错连续 ≥ 4 次」熔断接管。
        let stuck_now = if legacy_coach {
            let fp_texts: Vec<String> = results
                .iter()
                .filter_map(|b| b.get("content").and_then(Value::as_str).map(str::to_string))
                .collect();
            if calls.len() == 1 {
                stuck_window.push_back((calls[0].1.to_string(), result_fingerprint(&fp_texts)));
                while stuck_window.len() > STUCK_ROUNDS {
                    stuck_window.pop_front();
                }
                !stuck_hint_sent && is_stuck(&stuck_window)
            } else {
                stuck_window.clear();
                false
            }
        } else {
            false
        };
        let loop_breaker_fired = loop_breaker_state.observe_round(&calls, &results);

        let tool_msg = json!({ "role": "user", "content": results });
        let tool_event = json!({ "type": "user", "message": tool_msg.clone() });
        // CMD-085：A17 的写入内容安全告警（`security_warnings`）随 `content_safety` 一并删除。
        // 事件仍只挂原始 `message`，不向 `history` 写任何非标准键。
        emit(tool_event);
        history.push(tool_msg);

        // ── 严格死循环熔断（静默底线 1）──────────────────────────────
        if loop_breaker_fired
            && append_hint_to_last_tool_result(history, loop_breaker::LOOP_BREAKER_HINT)
        {
            emit(json!({
                "type": "system",
                "subtype": "loop_guard",
                "rounds": loop_breaker::LOOP_BREAKER_THRESHOLD,
                "tool": calls[0].1,
            }));
            log::warn(format!(
                "严格循环熔断：`{}` 相同参数 + 相同报错连续 {} 次，已轻提示 1 句",
                calls[0].1,
                loop_breaker::LOOP_BREAKER_THRESHOLD
            ));
        }

        // ── Todo 里程碑折叠（CMD-129B）────────────────────────────────
        // 位置：`history.push` 之后 ⇒ 这批结果已落座、**还没发出去过**，改它不废任何
        // 缓存；`todo_span_start` 之前是更早的待办段与冻结前缀，一律不动。
        // 判据：`in_progress -> completed` 且后面还有活，且本段累计可折叠字符过阈值。
        if let Some((_, _, input)) = calls.iter().find(|(_, n, _)| *n == "TodoWrite") {
            if let Some(next) = TodoPlanState::parse(input) {
                // 严格 Append-Only 默认关闭里程碑折叠（会改写已发送过的旧前缀）；
                // `LUNAC_MIDTURN_ELIDE=1` 时兼容回退。
                if harness.heuristics.todo_span_folding && midturn_elide {
                    let completed = todo_plan
                        .as_ref()
                        .and_then(|prev| completed_todo_transition(prev, &next));
                    if let Some(completed) = completed {
                        let pending_chars = foldable_chars_since(history, todo_span_start);
                        if pending_chars >= TODO_FOLD_MIN_CHARS {
                            let span_end = history.len();
                            let outcome = fold_completed_todo_span(
                                history,
                                todo_span_start,
                                span_end,
                                &completed,
                            );
                            if outcome.is_effective() {
                                harness.record_todo_scrub(
                                    &completed,
                                    outcome.folded_tool_results,
                                    outcome.chars_before,
                                    outcome.chars_after,
                                );
                                log::info(format!(
                                    "待办里程碑折叠：`{completed}` 收口，折叠 {} 条只读结果，省 {} 字符",
                                    outcome.folded_tool_results,
                                    outcome.chars_saved()
                                ));
                            }
                            todo_span_start = history.len();
                        }
                    }
                }
                // CMD-129D：把最新一份计划的规模记进遥测（`todo_total` /
                // `todo_completed`）。与「这一跳有没有折叠」无关。
                let total = next.items.len() as u64;
                let completed = next
                    .items
                    .iter()
                    .filter(|(_, status)| status == "completed")
                    .count() as u64;
                harness.record_todo_plan(total, completed);
                todo_plan = Some(next);
            }
        }

        // ── 卡住检测 · 第 2 步：提示（2026-10-01）──────────────────
        // 落点：**刚 push、还没发出去过**的那条 `tool_result` —— 它不在任何已缓存
        // 前缀里，改它一个字都不废（见 `TOOL_BUDGET_HINT` 上方那条「零代价落点」）。
        // 只提示一次（`stuck_hint_sent`）：之后若仍无进展，交给预算 / 轮次闸门收口 ——
        // 反复提示只会往上下文里灌噪音，还白花钱。
        if legacy_coach && stuck_now && append_hint_to_last_tool_result(history, STUCK_HINT) {
            stuck_hint_sent = true;
            stuck_window.clear();
            emit(json!({
                "type": "system",
                "subtype": "stuck_detected",
                "tool": calls[0].1,
                "rounds": STUCK_ROUNDS,
            }));
            log::info(format!(
                "卡住检测：连续 {STUCK_ROUNDS} 轮只调用 `{}` 且结果头部相同，已提示模型换思路",
                calls[0].1
            ));
        }

        // ── 工作区提示（CMD-064 已移除）────────────────────────────────
        // 原实现会在「用户消息里点了名、但模型第一轮先 Read/Glob」时，把同一句
        // 「第一个工具调用必须是 SetWorkspace」再钉进 tool_result。它和那条注入同源，
        // 同样会把「只是提到某个路径」的回合劫持成切工作区，故一并删除。

        // ── 只读探索漂移：6 轮提示、不按轮数收口（2026-12-01）──────────
        // 只数「没有调用写文件工具」的连续轮次。证据见 `NO_EDIT_HINT_ROUNDS` 上方：
        // 两个真实会话分别是 182 轮 / 120 轮只读才出现第一次写。卡住检测要求
        // 「同工具 + 同结果」，这种每轮读不同文件的探索它抓不到；这里补上。
        let round_edited = calls
            .iter()
            .any(|(_, name, _)| is_file_edit_tool(name.as_str()));
        // 本轮有没有调用真的指向外部依赖缓存（`.cargo/registry` 等）。
        let round_hit_ext_dep = calls
            .iter()
            .any(|(_, name, input)| is_ext_dep_probe(name.as_str(), input));

        // ── 进展闸门：没有新证据才收口（2026-12-01）────────────────────
        // 旧教官式提醒默认关闭（`LUNAC_LEGACY_COACHING=1` 回退）。
        if legacy_coach {
            if round_edited {
                evidence_seen.clear();
                no_progress_rounds = 0;
                no_progress_hint_sent = false;
            } else if let Some((new_evidence, repeated)) =
                progress_round(&mut evidence_seen, &calls, false)
            {
                if new_evidence > 0 {
                    no_progress_rounds = 0;
                    no_progress_hint_sent = false;
                } else if repeated > 0 {
                    no_progress_rounds += 1;
                }
            } else {
                // 本轮没有读/搜证据调用（或参数形态变化）：不能沿用上一轮的「无进展」计数。
                no_progress_rounds = 0;
                no_progress_hint_sent = false;
            }
            if no_progress_rounds >= NO_PROGRESS_HINT_ROUNDS
                && !no_progress_hint_sent
                && !interrupted
                && append_hint_to_last_tool_result(history, NO_PROGRESS_HINT)
            {
                no_progress_hint_sent = true;
                emit(json!({
                    "type": "system",
                    "subtype": "no_progress_drift",
                    "rounds": no_progress_rounds,
                }));
                log::warn(format!(
                    "进展闸门：连续 {} 轮没有新证据，已提示换方法",
                    no_progress_rounds
                ));
            }
            if no_progress_rounds >= NO_PROGRESS_STOP_ROUNDS && !interrupted && !round_edited {
                append_hard_stop(
                    &mut final_text,
                    &format!(
                        "本轮已停止：连续 {no_progress_rounds} 轮没有新证据（一直在重复同一组读取）。\
                         已完成的检查与结论都保留；请基于现有证据继续，或明确要我换哪个方向。",
                    ),
                );
                emit(json!({
                    "type": "system",
                    "subtype": "no_progress_hard_stop",
                    "rounds": no_progress_rounds,
                }));
                append_hint_to_last_tool_result(history, CUT_OFF_NOTE);
                log::warn(format!(
                    "进展闸门：连续 {} 轮没有新证据，硬收口",
                    no_progress_rounds
                ));
                save_checkpoint(
                    checkpointing,
                    question_seq,
                    task_budget.used,
                    approval,
                    history.as_slice(),
                );
                set_turn_phase(&mut turn_phase, TurnPhase::Done, question_seq);
                break;
            }
        }

        let (next_streak, next_hint, no_edit_action) = if no_edit_converge_on {
            no_edit_progress(no_edit_streak, no_edit_hint_sent, round_edited)
        } else {
            (0, false, NoEditAction::None)
        };
        no_edit_streak = next_streak;
        no_edit_hint_sent = next_hint;
        // ── 只读漂移计数与阶梯收敛提醒（硬闸已由 info_gain_guard 取代）─────────
        // 只看「本轮有没有**成功**写类工具」：写成功 ⇒ 清零；否则 +1。拦截在执行工具
        // 之前（见 `info_gain.decide_round`），这里负责记账与软提醒。
        let round_wrote = calls.len() == results.len()
            && calls
                .iter()
                .zip(slots_failed.iter())
                .any(|((_id, name, _input), failed)| {
                    !*failed && is_file_edit_tool(name.as_str())
                });
        // Batch V4-1：信息增益护栏记账（豁免档只读 / 计划相位 / 只读意图）。
        let info_gain_exempt = tctx.read_only
            || tctx.plan_phase.load(Ordering::Relaxed)
            || read_only_intent;
        if info_gain_exempt {
            info_gain.reset();
        } else {
            // V2：只读探查工具 **或** 只读 `PowerShell`（`bash_safety` 可证只读）都算只读轮；
            // 执行 / 构建类 `PowerShell`（`cargo test` / `npm run build`）不算 ⇒ 那一轮只暂停计数。
            let read_only_round = !calls.is_empty()
                && calls.iter().all(|(_, name, input)| {
                    is_read_only_tool(name.as_str())
                        || (matches!(name.as_str(), "PowerShell" | "Bash" | "Shell" | "Cmd")
                            && input
                                .get("command")
                                .and_then(Value::as_str)
                                .map(|cmd| bash_safety::analyze(cmd).readonly)
                                .unwrap_or(false))
                });
            let _novelty =
                info_gain.observe_round(&calls, &slots_failed, read_only_round, round_wrote);
            if info_gain.zero_novelty_streak() >= ZERO_NOVELTY_HARD_GATE_ROUNDS {
                log::warn(format!(
                    "信息增益护栏：连续 {} 轮零新证据（{} 轮只读），精确护栏已激活",
                    info_gain.zero_novelty_streak(),
                    info_gain.read_rounds()
                ));
            }
        }
        read_only_rounds = read_only_rounds_progress(read_only_rounds, round_wrote);
        // V2：写文件成功 ⇒ 阶梯阶段同步复位（原先的布尔只发一次，写完也不复位）。
        if round_wrote {
            read_only_nudge_stage = 0;
        }
        // 该发哪一级：1 = 第 10 轮轻提醒；2 = 第 16 轮强提醒。`read_only_nudge_due`
        // （>= 15 轮且尚未送达）作为兜底：轻提醒被 stuck / interrupted 压掉时，第 15 轮起
        // 直接发强提醒。
        let nudge_stage_due: u8 = if read_only_nudge_stage >= 2 {
            0
        } else if read_only_rounds >= READ_ONLY_NUDGE_STRONG_ROUNDS
            || read_only_nudge_due(read_only_rounds, read_only_nudge_stage >= 1)
        {
            2
        } else if read_only_nudge_stage == 0 && read_only_rounds >= READ_ONLY_NUDGE_LIGHT_ROUNDS {
            1
        } else {
            0
        };
        if nudge_stage_due > 0 && !info_gain_exempt && !stuck_now && !interrupted {
            let hint = if nudge_stage_due == 1 {
                READ_ONLY_NUDGE_LIGHT_HINT.replace("{rounds}", &read_only_rounds.to_string())
            } else {
                format!(
                    "{} （强提醒：已连续 {} 轮未写文件，逼近第 {} 轮只读软上限。下一轮必须执行 \
                     Edit / ApplyPatch / Write，或明确回报阻塞原因。）",
                    READ_ONLY_NUDGE_HINT.replace("{rounds}", &read_only_rounds.to_string()),
                    read_only_rounds,
                    SOFT_CONSECUTIVE_READ_ROUNDS
                )
            };
            if append_hint_to_last_tool_result(history, &hint) {
                read_only_nudge_stage = nudge_stage_due;
                emit(json!({
                    "type": "system",
                    "subtype": "read_only_convergence_nudge",
                    "rounds": read_only_rounds,
                    "stage": read_only_nudge_stage,
                }));
                log::warn(format!(
                    "只读漂移：连续 {} 轮没有写文件，已发第 {} 级收敛提醒（轻 {} 轮 / 强 {} 轮 / 软天花板 {} 轮）",
                    read_only_rounds,
                    read_only_nudge_stage,
                    READ_ONLY_NUDGE_LIGHT_ROUNDS,
                    READ_ONLY_NUDGE_STRONG_ROUNDS,
                    SOFT_CONSECUTIVE_READ_ROUNDS
                ));
            }
        }
        // ── S2-P1：防只读死循环守卫（连续只读步数 → 8 / 12 / 16… 步收敛提醒）──────
        // 与上面的「只读轮数」是两把尺子：这里只数**整轮调用全部是只读类工具**的步数，
        // 任意写 / 改 / 执行类工具（`Edit` / `Write` / `ApplyPatch` / `PowerShell` …）
        // 立即归零。提醒照样拼进**最后一条 `tool_result` 内部**（固定前缀一字不动）。
        let round_all_readonly = round_is_all_readonly(&calls);
        consecutive_readonly_steps = readonly_steps_progress(
            consecutive_readonly_steps,
            round_all_readonly,
            !calls.is_empty(),
        );
        if round_all_readonly {
            record_readonly_visits(&mut readonly_visits, &calls);
        } else if !calls.is_empty() {
            // 出现了写 / 改 / 执行类工具 ⇒ 这串只读步结束，访问摘要一并作废。
            readonly_visits.clear();
        }
        if readonly_step_nudge_due(consecutive_readonly_steps)
            && !stuck_now
            && !interrupted
            && append_hint_to_last_tool_result(
                history,
                &readonly_step_nudge_hint(consecutive_readonly_steps, &readonly_visits),
            )
        {
            emit(json!({
                "type": "system",
                "subtype": "readonly_step_guard",
                "steps": consecutive_readonly_steps,
                "visited": readonly_visits.len(),
            }));
            log::warn(format!(
                "防只读死循环：已连续 {} 步只读探索，已附带收敛提醒（首次第 {} 步，之后每 {} 步一次）",
                consecutive_readonly_steps,
                READONLY_STEP_NUDGE_FIRST,
                READONLY_STEP_NUDGE_EVERY
            ));
        }
        // ── Batch 5：模糊需求先收敛（比 `no_edit_drift` 第 6 轮更早一次）──────
        // 只在用户提示本身没有落点时启用，整回合**最多 1 次**；`no_edit_streak`
        // 跨过第 3 轮后不再重复（`intent_converge_sent` 是硬幂等）。
        if legacy_coach
            && ambiguous_prompt
            && !intent_converge_sent
            && no_edit_streak >= INTENT_CONVERGE_ROUNDS
            && !stuck_now
            && !interrupted
            && append_hint_to_last_tool_result(
                history,
                &quality_gates::intent_converge_hint(INTENT_CONVERGE_ROUNDS),
            )
        {
            intent_converge_sent = true;
            emit(json!({
                "type": "system",
                "subtype": "intent_converge",
                "rounds": INTENT_CONVERGE_ROUNDS,
            }));
            log::warn(format!(
                "模糊需求：连续 {} 轮只读且提示词无落点，已要求先写清目标文件 + 根因假设",
                INTENT_CONVERGE_ROUNDS
            ));
        }
        match no_edit_action {
            NoEditAction::Hint if !stuck_now && !interrupted => {
                let hint = NO_EDIT_HINT.replace("{rounds}", &no_edit_streak.to_string());
                if append_hint_to_last_tool_result(history, &hint) {
                    emit(json!({
                        "type": "system",
                        "subtype": "no_edit_drift",
                        "rounds": no_edit_streak,
                    }));
                    turn_telemetry.on_no_edit_nudge();
                    log::warn(format!(
                        "只读漂移：连续 {} 轮没有写文件，已提示模型收束探索",
                        no_edit_streak
                    ));
                } else {
                    // 这一轮没有工具结果可贴 ⇒ 不算「已提示」，下一轮再试。
                    no_edit_hint_sent = false;
                }
            }
            NoEditAction::Hint => {
                // CMD-064：第 6 轮正好撞上 `stuck_now` / 用户打断时，这张提示**没发出去**。
                // 原来把 `hint_sent` 一并置真 ⇒ 之后永远不再提示，模型只读漂移到回合结束。
                // 现在如实复位：等卡住解除后重新触发一次。
                no_edit_hint_sent = false;
            }
            NoEditAction::Strong if !stuck_now && !interrupted => {
                // CMD-104（S-3）：第 10 轮起每 6 轮的强收敛提醒 —— 比软提示更硬，但**仍不是停**。
                // CMD-117（Option C）：第 22 轮起换成交还控制权 / 立即动手，避免继续只读空转。
                let hint = no_edit_strong_hint(no_edit_streak)
                    .replace("{rounds}", &no_edit_streak.to_string());
                if append_hint_to_last_tool_result(history, &hint) {
                    emit(json!({
                        "type": "system",
                        "subtype": "no_edit_converge",
                        "rounds": no_edit_streak,
                    }));
                    log::warn(format!(
                        "只读漂移：连续 {} 轮没有写文件，已下发强收敛提醒",
                        no_edit_streak
                    ));
                }
                // 本轮没有工具结果可贴 ⇒ 不改 `hint_sent`：软提示已经发过，重发只会更吵；
                // 轮数到点（10/16/22…）强提醒自己会再来。
            }
            NoEditAction::Strong => {}
            NoEditAction::None => {}
        }

        // ── 旧教官式提醒（默认关闭，仅 `LUNAC_LEGACY_COACHING=1` 回退）──────
        if legacy_coach {
        // ── 外部依赖缓存空转：3 轮软提示、6 轮强提醒、10 轮起每 6 轮交还控制权
        //    （CMD-112 → CMD-117 Option C）──────────────────────────────────
        // 与「只读漂移」互补：那边只数「有没有写文件」，这边辨「读的是不是工作区」。
        // 目标场景（standalone 接不熟的 crate）里模型会连着十几轮 PowerShell grep
        // `.cargo/registry`，每轮 grep 不同文件 ⇒ `no_progress` 抓不到，只有这里看得见。
        // 第 10 轮起不再加码催促，而是要求它停手、写清已核实的事实与卡点、把控制权交回来。
        let (next_ext_streak, ext_dep_action) =
            ext_dep_probe_progress(ext_dep_streak, round_edited, round_hit_ext_dep);
        ext_dep_streak = next_ext_streak;
        match ext_dep_action {
            ExtDepAction::Hint | ExtDepAction::Strong if !stuck_now && !interrupted => {
                let strong = matches!(ext_dep_action, ExtDepAction::Strong);
                let template = if strong {
                    EXT_DEP_STRONG_HINT
                } else {
                    EXT_DEP_HINT
                };
                let hint = template.replace("{rounds}", &ext_dep_streak.to_string());
                if append_hint_to_last_tool_result(history, &hint) {
                    harness.record_ext_dep_probe(if strong { "strong" } else { "hint" });
                    emit(json!({
                        "type": "system",
                        "subtype": "ext_dep_probe_drift",
                        "rounds": ext_dep_streak,
                        "strong": strong,
                    }));
                    log::warn(format!(
                        "外部依赖缓存空转：连续 {} 轮在翻依赖缓存且未改工作区，已提示先 Grep 工作区 / 落草稿让编译器报签名",
                        ext_dep_streak
                    ));
                }
            }
            ExtDepAction::Hint | ExtDepAction::Strong => {}
            ExtDepAction::Handback if !stuck_now && !interrupted => {
                let hint = EXT_DEP_HANDBACK_HINT.replace("{rounds}", &ext_dep_streak.to_string());
                if append_hint_to_last_tool_result(history, &hint) {
                    harness.record_ext_dep_probe("handback");
                    emit(json!({
                        "type": "system",
                        "subtype": "ext_dep_probe_handback",
                        "rounds": ext_dep_streak,
                    }));
                    log::warn(format!(
                        "外部依赖缓存空转：连续 {} 轮在翻依赖缓存且未改工作区，已交还控制权（要求写清已核实事实与卡点）",
                        ext_dep_streak
                    ));
                }
            }
            ExtDepAction::Handback => {}
            ExtDepAction::None => {}
        }

        // ── 同类错误循环熔断（2026-12-06，对应 12-05 `[171..184]` 14 轮重复报错）──
        let cur_err_fp = extract_last_error_fingerprint(history);
        let (next_err_fp, next_err_streak, err_action) = same_error_loop_progress(
            same_error_fp.as_deref(),
            same_error_streak,
            cur_err_fp.as_deref(),
        );
        same_error_fp = next_err_fp;
        same_error_streak = next_err_streak;
        match err_action {
            SameErrorAction::PivotHint if !stuck_now && !interrupted => {
                let hint = SAME_ERROR_PIVOT_HINT.replace("{rounds}", &same_error_streak.to_string());
                if append_hint_to_last_tool_result(history, &hint) {
                    emit(json!({
                        "type": "system",
                        "subtype": "same_error_loop",
                        "rounds": same_error_streak,
                        "action": "pivot",
                    }));
                    log::warn(format!(
                        "同类报错循环：连续 {} 轮命中相同错误指纹，已提示切换策略",
                        same_error_streak
                    ));
                }
            }
            SameErrorAction::Handback if !stuck_now && !interrupted => {
                let hint =
                    SAME_ERROR_HANDBACK_HINT.replace("{rounds}", &same_error_streak.to_string());
                if append_hint_to_last_tool_result(history, &hint) {
                    emit(json!({
                        "type": "system",
                        "subtype": "same_error_loop",
                        "rounds": same_error_streak,
                        "action": "handback",
                    }));
                    log::warn(format!(
                        "同类报错循环：连续 {} 轮命中相同错误指纹，已要求停止空转并向用户汇报卡点",
                        same_error_streak
                    ));
                }
            }
            SameErrorAction::PivotHint | SameErrorAction::Handback | SameErrorAction::None => {}
        }

        // ── G4-1（P2）：同类报错软引导（不再硬 break）──────────────────────
        // 纯状态机（`stall_guard.rs`）。默认开启，`LUNAC_STALL_GUARD=0` 关闸。
        // StallGuard 只返回 SoftNudge；提示拼进最后一条 tool_result，让模型自然收口。
        if !interrupted {
            let round_tool_names: Vec<String> =
                calls.iter().map(|(_, name, _)| name.clone()).collect();
            // 阶段判据与 `stall_guard.rs` / `FILE_EDIT_TOOLS` 同源，避免两处硬编码漂移。
            let stall_action = if stall_guard_on {
                stall_guard.observe_round_calls(&calls, &results, cur_err_fp.as_deref())
            } else {
                StallAction::None
            };
            // 阶段进度摘要：只落 stderr，绝不污染 stdout JSON 流。
            let stage = if round_edited {
                "edit"
            } else if !round_tool_names.is_empty()
                && round_tool_names.iter().all(|n| is_read_only_tool(n))
            {
                "read"
            } else {
                "test"
            };
            if stall_guard_on {
                elog!(
                    "{}",
                    format_stage_progress(
                        stage,
                        &format!(
                            "round={} tools={} err_streak={} ro_streak={}",
                            rounds,
                            round_tool_names.len(),
                            stall_guard.same_error_streak(),
                            stall_guard.read_only_streak(),
                        )
                    )
                );
            }
            if let StallAction::SoftNudge { reason, hint } = stall_action {
                if append_hint_to_last_tool_result(history, &hint) {
                    emit(json!({
                        "type": "system",
                        "subtype": "stall_guard_soft_nudge",
                        "reason": reason,
                        "hint": hint,
                    }));
                }
                log::warn(format!(
                    "StallGuard 软引导（{reason}）：连续 {} 轮相同报错，提示模型暂停盲目重试",
                    stall_guard.same_error_streak()
                ));
            }
        }

        // ── 工具连续失败熔断（2026-11-15）────────────────────────────
        // 与上面的卡住检。*互补**：这里只。`is_error`，不看结果文本（错误文本每轮都不。
        // 。`is_stuck` 抓不到）。判据与处置。`TOOL_FAIL_HINT_ROUNDS` 那一段。
        let round_all_failed = !results.is_empty()
            && results.iter().all(|block| {
                block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            });
        if calls.len() == 1 && round_all_failed {
            fail_streak = next_fail_streak(fail_streak, Some(calls[0].1.as_str()));
        } else {
            fail_streak = next_fail_streak(fail_streak, None);
        }
        let fail_rounds = fail_streak.as_ref().map(|(_, count)| *count).unwrap_or(0);
        if fail_streak.is_none() {
            fail_hint_sent = false;
            fail_force_handback_sent = false;
        }
        if fail_rounds >= TOOL_FAIL_HINT_ROUNDS && !fail_hint_sent {
            fail_hint_sent = true;
            if append_hint_to_last_tool_result(history, TOOL_FAIL_HINT) {
                emit(json!({
                    "type": "system",
                    "subtype": "tool_fail_circuit",
                    "tool": calls[0].1,
                    "rounds": fail_rounds,
                }));
                log::info(format!(
                    "工具失败熔断：`{}` 已连续 {fail_rounds} 轮失败，已提示模型换方法或如实说明",
                    calls[0].1
                ));
            }
        }
        if fail_rounds >= TOOL_FAIL_FORCE_HANDBACK_ROUNDS
            && !fail_force_handback_sent
            && fail_rounds < TOOL_FAIL_STOP_ROUNDS
        {
            fail_force_handback_sent = true;
            if append_hint_to_last_tool_result(history, FORCE_HANDBACK_HINT) {
                emit(json!({
                    "type": "system",
                    "subtype": "tool_fail_handback",
                    "tool": calls[0].1,
                    "rounds": fail_rounds,
                }));
                log::warn(format!(
                    "工具失败熔断：`{}` 已连续 {fail_rounds} 轮失败，已要求停止调用工具并总结卡点",
                    calls[0].1
                ));
            }
        }
        if fail_rounds >= TOOL_FAIL_STOP_ROUNDS {
            let name = calls[0].1.clone();
            append_hard_stop(
                &mut final_text,
                "工具连续多次未成功，已暂停自动重试，你可以直接补充指示继续对话。",
            );
            emit(json!({
                "type": "system",
                "subtype": "tool_fail_hard_stop",
                "tool": name,
                "rounds": fail_rounds,
            }));
            append_hint_to_last_tool_result(history, CUT_OFF_NOTE);
            log::warn(format!(
                "工具失败熔断：`{name}` 连续 {fail_rounds} 轮失败，保底收口",
            ));
        // 也不在上一份检查点里，模型会重新发起）。
            save_checkpoint(
                checkpointing,
                question_seq,
                task_budget.used,
                approval,
                history.as_slice(),
            );
            set_turn_phase(&mut turn_phase, TurnPhase::Done, question_seq);
            break;
        }
        } // end if legacy_coach

        // S2 检查点（2026-10-22，中间态）：这一批工具结果已经完整写进 history
        // ⇒ 立刻落一份。进程随后被杀 / 崩溃时，续跑能看到这批结果、**不会重跑**
        // 已完成的工具；最多重跑「尚未回灌结果」的那一批（那批的 assistant 消息
        // 也不在上一份检查点里，模型会重新发起）。
        save_checkpoint(checkpointing, question_seq, task_budget.used, approval, history.as_slice());

        // 用户点了「拒绝并中断」→ 结果已回灌，本轮到此为止
        if interrupted {
            elog!("[agent] 用户要求中断本轮");
            // 这次中断若是「审批卡弹出时点暂停」触发的，如实把本轮标记。paused。
            if PAUSED_AT_APPROVAL.swap(false, Ordering::SeqCst) {
                paused_now = true;
                emit(json!({ "type": "system", "subtype": "paused" }));
            }
            set_turn_phase(&mut turn_phase, TurnPhase::Interrupted, question_seq);
            break;
        }

        rounds += 1;
        // 默认 0 = 不设上限。026-11-14 用户口径：完成前不因工具额度暂停）。
        let max_rounds = max_tool_rounds();
        if max_rounds > 0 && rounds >= max_rounds {
            if hint_sent {
                elog!("[agent] 工具轮次达上限，提前收尾");
                // 2026-11-02：轮次硬收尾也要给用户一句话（同 `append_hard_stop`）。
                append_hard_stop(
                    &mut final_text,
                    &format!(
                        "本轮已停止：工具轮次达到兜底上限（{max_rounds} 轮）。已完成的改动都保留。",
                    ),
                );
                emit(json!({
                    "type": "system",
                    "subtype": "rounds_hard_stop",
                    "rounds": max_rounds,
                }));
                // 同预算硬收尾：把断点写进模型下一轮读得到的位置（见 `CUT_OFF_NOTE`）。
                append_hint_to_last_tool_result(history, CUT_OFF_NOTE);
                set_turn_phase(&mut turn_phase, TurnPhase::Done, question_seq);
                break;
            }
            // 给模型一次「收口」的机会：只出文本，不再调工具。
            // 落点见 `TOOL_BUDGET_HINT` 的注释 —— 拼进**上一条 `tool_result` 的文本内部**，
            // content 数组的形状与块数量都不变。第 17 轮照常发出（这一轮 `hint_sent`
            // 是刚置上的，`break` 要等下一轮进来才命中），模型因此仍有机会收口。
            hint_sent = true;
            append_hint_to_last_tool_result(history, TOOL_BUDGET_HINT);
            // 界面要**如实**说一句（2026-10-01 用户要求）：原先只有 stderr 一行，
            // 用户看到的是「AI 自己停了」，不知道发生了什么、也不知道可以继续追问。
            emit(json!({
                "type": "system",
                "subtype": "rounds_exhausted",
                "rounds": max_rounds,
            }));
            log::info(format!(
                "工具轮次达兜底上限（{max_rounds} 轮），要求模型收口作答",
            ));
        }
    }

    // 子代理 / 后台复盘的用量并入本次提问（2026-09-29）。**不归并 = 本地账少一截**：
    // 平台照收它们的钱，而 `result.usage` 此前只有主循环那几轮（实测平台 24 次请求
    // vs 本地 17 次）。`take()` 顺带归零，保证「本次提问的绝对值」这个口径不被带到下问。
    // 顺序说明：它们在提问内并发完成，追加到 `requests[]` 末尾的先后由线程调度决定；
    // 平台对账按「条数 + 合计」对齐，不依赖顺序。
    //
    // 2026-10-27（§待办 3-16 P2-8）：**拆成两本账、两行日志** —— 混在一行时无法回答
    // 「钱花在探索（子代理）还是收口（复盘）上」。
    let (sub_in, sub_read, sub_create, sub_out, sub_reqs) = cfg.sub.take();
    let (rev_in, rev_read, rev_create, rev_out, rev_reqs) = cfg.review.take();
    let sub_requests = sub_reqs.len();
    let rev_requests = rev_reqs.len();
    if sub_in + sub_read + sub_create + sub_out > 0 {
        log::info(format!(
            "子代理用量并入本次提问 in={sub_in} read={sub_read} create={sub_create} \
             out={sub_out} 请求={sub_requests}"
        ));
    }
    if rev_in + rev_read + rev_create + rev_out > 0 {
        log::info(format!(
            "复盘用量并入本次提问 in={rev_in} read={rev_read} create={rev_create} \
             out={rev_out} 请求={rev_requests}"
        ));
    }
    in_tokens += sub_in + rev_in;
    cache_read += sub_read + rev_read;
    cache_create += sub_create + rev_create;
    out_tokens += sub_out + rev_out;
    req_log.extend(sub_reqs);
    req_log.extend(rev_reqs);

    // CMD-071（Bug #6）：这一行必须是「最终 assistant 文本完成、且没有待执行工具调用」之后的
    // **第一件对外事件**。上面的用量归并只读原子计数；任何可能阻塞的收尾（Stop hook、记忆候选
    // 抽取、结论落盘、复盘派发）都排在它之后，否则前端会一直停在停止按钮 `■` 上。
    // CMD-083：Turn 在 `result` 发出前收口（`paused` 是正常收口，不是错误）。
    // CMD-086：先落最终检查点（`step_index` 在 `end_turn` 里会归零）。
    write_turn_checkpoint(
        harness,
        &tctx.cwd,
        if paused_now { "interrupted" } else { "completed" },
        harness.tracker.step_index,
    );
    harness.end_turn(if paused_now { "paused" } else { "success" });
    // Phase 8 · Wave P8-0：回合收口后静默落盘（IO 失败一律丢弃，绝不阻断 Agent）。
    {
        let record = turn_telemetry.finish(started.elapsed().as_millis() as u64, paused_now);
        let data_root = install_root_dir().unwrap_or_else(|| tctx.cwd.clone());
        let _ = telemetry::append_telemetry(&data_root, &record);
        // Phase 8 · Wave P8-2：落盘后顺手跑自动闭环评判 —— 灰度试炼（`Shadow` → `Active`）
        // 与恶化自愈回滚（`Active` → `RolledBack`）。任何 IO 失败都静默返回 0。
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let _ = self_learning::apply_turn_feedback(&data_root, &record, now_ms);
    }
    if let Some(guard) = turn_guard.as_mut() {
        guard.checkpoint(history);
        guard.complete(paused_now);
    }
    emit(json!({
        "type": "result",
        // 暂停是**正常收口**（不是错误）：前端据 subtype 显示「已暂停」，而不是错误行。
        "subtype": if paused_now { "paused" } else { "success" },
        "is_error": false,
        "duration_ms": started.elapsed().as_millis() as u64,
        "num_turns": turns,
        "result": final_text,
        "session_id": session_id(),
        "total_cost": cost_json(in_tokens, cache_read, cache_create, out_tokens),
        "usage": {
            "input_tokens": in_tokens,
            "output_tokens": out_tokens,
            "cache_read_input_tokens": cache_read,
            "cache_creation_input_tokens": cache_create,
            // 归因（「这问的钱有多少是子代理烧的」）。消费者**不得**把它再加一次。
            // 归因（「这问的钱有多少是子代理烧的」）。消费者**不得**把它再加一次。
            // 2026-10-27 起拆成 `subagent` / `review` 两份（§待办 3-16 P2-8）。
            "subagent": {
                "input_tokens": sub_in,
                "output_tokens": sub_out,
                "cache_read_input_tokens": sub_read,
                "cache_creation_input_tokens": sub_create,
                "requests": sub_requests,
            },
            "review": {
                "input_tokens": rev_in,
                "output_tokens": rev_out,
                "cache_read_input_tokens": rev_read,
                "cache_creation_input_tokens": rev_create,
                "requests": rev_requests,
            },
            // 每次 API 请求一行（顺序 = 请求顺序）。前端写进本地用量日志，
            // 与 DeepSeek 平台用量页按请求对账；旧消费者忽略即可。
            "requests": req_log,
        },
    }));

    // ── Stop hook（A9）──
    // 只在**成功收尾**时发（出错走 finish_error，本轮是被放弃的，不该报「回答完成」）。
    // 暂停同样不算「回答完成」：用户主动按下的收口，脚本不该收到 Stop（§待办 3-28.1）。
    // CMD-071：hook 可能起进程 / 等脚本，放到后台线程里 fire-and-forget —— `result` 已经
    // 发完，绝不能让它把主循环（以及下一次提问）卡在 `run_query` 的尾部。
    if !paused_now {
        let cwd = tctx.cwd.clone();
        thread::spawn(move || fire_plain_hook("Stop", &cwd, json!({})));
    }
}

// ── S2-P1：防只读死循环守卫（纯函数，单测覆盖）────────────────────────
//
// 与 `read_only_rounds`（只看「本轮有没有成功写过文件」，任何工具都计数）不同：这里只数
// **整轮调用全是只读类工具**的步数，任意写 / 改 / 执行类工具（`Edit` / `Write` /
// `ApplyPatch` / `PowerShell` …）立即归零；第 8 步起每 4 步（8 / 12 / 16 …）附一段收敛
// 提醒，并列出这串只读步里读过的关键文件 / 行区间 / 符号摘要（去重、最多 12 条）。

/// 计入「连续只读步数」的只读类工具（`PowerShell` 等执行类不算，且会把计数归零）。
pub(crate) const READONLY_STEP_TOOLS: [&str; 7] = [
    "Read",
    "Grep",
    "Glob",
    "CodeOutline",
    "FindSymbol",
    "ReadSymbol",
    "SemanticSearch",
];
/// 连续只读步数首次触发收敛提醒的步数。
pub(crate) const READONLY_STEP_NUDGE_FIRST: usize = 8;
/// 首次触发后每隔几步再提醒一次。
pub(crate) const READONLY_STEP_NUDGE_EVERY: usize = 4;
/// 只读访问摘要去重后最多保留几条（新的挤掉最旧的）。
pub(crate) const READONLY_STEP_VISIT_CAP: usize = 12;

/// 这一轮是不是「整轮只读」：非空，且每个调用都落在 [`READONLY_STEP_TOOLS`] 里。
pub(crate) fn round_is_all_readonly(calls: &[(String, String, Value)]) -> bool {
    !calls.is_empty()
        && calls
            .iter()
            .all(|(_, name, _)| READONLY_STEP_TOOLS.contains(&name.as_str()))
}

/// 连续只读步数推进（纯函数）：
///   · 本轮**有调用**且全部只读 ⇒ +1；
///   · 本轮出现了读书之外的任何工具（写 / 改 / 执行 / 询问 …）⇒ 立即归零；
///   · 本轮没有任何工具调用（模型直接作答收尾）⇒ 不变。
pub(crate) fn readonly_steps_progress(
    steps: usize,
    round_all_readonly: bool,
    round_has_calls: bool,
) -> usize {
    if !round_has_calls {
        return steps;
    }
    if round_all_readonly {
        steps.saturating_add(1).min(999)
    } else {
        0
    }
}

/// 第 8 / 12 / 16 … 步该发提醒（首次 8 步，之后每 4 步一次）。
pub(crate) fn readonly_step_nudge_due(steps: usize) -> bool {
    steps >= READONLY_STEP_NUDGE_FIRST
        && (steps - READONLY_STEP_NUDGE_FIRST) % READONLY_STEP_NUDGE_EVERY == 0
}

/// 一条只读调用 → 一行「读过哪里」的摘要（拿不到路径 / 关键词就返回 `None`，不硬凑）。
pub(crate) fn readonly_visit_summary(name: &str, input: &Value) -> Option<String> {
    let text_arg = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    match name {
        "Read" => {
            let path = text_arg("file_path").or_else(|| text_arg("path"))?;
            let offset = input.get("offset").and_then(Value::as_u64);
            let limit = input.get("limit").and_then(Value::as_u64);
            let range = match (offset, limit) {
                (Some(start), Some(len)) => format!(
                    " L{start}-L{}",
                    start.saturating_add(len.saturating_sub(1)).max(start)
                ),
                (Some(start), None) => format!(" L{start}+"),
                _ => String::new(),
            };
            match text_arg("symbol") {
                Some(symbol) => Some(format!("Read {path}{range} ({symbol})")),
                None => Some(format!("Read {path}{range}")),
            }
        }
        "Grep" => {
            let pattern = text_arg("pattern")?;
            let path = text_arg("path");
            Some(match path {
                Some(path) => format!("Grep \"{pattern}\" in {path}"),
                None => format!("Grep \"{pattern}\""),
            })
        }
        "Glob" => {
            let pattern = text_arg("pattern")?;
            Some(match text_arg("path") {
                Some(path) => format!("Glob {pattern} in {path}"),
                None => format!("Glob {pattern}"),
            })
        }
        "CodeOutline" | "ReadSymbol" => {
            let path = text_arg("path").or_else(|| text_arg("file_path"))?;
            Some(match text_arg("symbol") {
                Some(symbol) => format!("{name} {symbol} @ {path}"),
                None => format!("{name} {path}"),
            })
        }
        "FindSymbol" => {
            let query = text_arg("query")?;
            Some(match text_arg("scope") {
                Some(scope) => format!("FindSymbol {query} in {scope}"),
                None => format!("FindSymbol {query}"),
            })
        }
        "SemanticSearch" => {
            let query = text_arg("query")?;
            Some(format!("SemanticSearch \"{query}\""))
        }
        _ => None,
    }
}

/// 记一条访问摘要：去重（同一条挪到最尾部），超过 [`READONLY_STEP_VISIT_CAP`] 丢最旧的。
pub(crate) fn readonly_visit_push(visits: &mut Vec<String>, summary: String) {
    if let Some(pos) = visits.iter().position(|v| v == &summary) {
        visits.remove(pos);
    }
    visits.push(summary);
    if visits.len() > READONLY_STEP_VISIT_CAP {
        let overflow = visits.len() - READONLY_STEP_VISIT_CAP;
        visits.drain(..overflow);
    }
}

/// 把这一轮只读调用的访问摘要全部记进去（非只读类工具自动跳过）。
pub(crate) fn record_readonly_visits(
    visits: &mut Vec<String>,
    calls: &[(String, String, Value)],
) {
    for (_, name, input) in calls {
        if let Some(summary) = readonly_visit_summary(name, input) {
            readonly_visit_push(visits, summary);
        }
    }
}

/// 只读步数收敛提醒正文（拼进最后一条 `tool_result` 内部，固定前缀一字不动）。
pub(crate) fn readonly_step_nudge_hint(steps: usize, visits: &[String]) -> String {
    let mut out = format!(
        "[防只读死循环] 已连续只读探索 {steps} 步，请直接收敛进入编辑或给出结论，避免继续重复读取。"
    );
    if !visits.is_empty() {
        out.push_str(" 这串只读步里已读过：");
        out.push_str(&visits.join("；"));
        out.push('。');
    }
    out.push_str(
        " 下一步：用 Edit / ApplyPatch 落盘第一处改动（重复文本可用 `symbol` 参数锚定），\
         或在可见回复里直接给出结论。",
    );
    out
}

#[cfg(test)]
mod readonly_step_guard_tests {
    use super::*;

    fn call(name: &str, input: Value) -> (String, String, Value) {
        ("t".to_string(), name.to_string(), input)
    }

    #[test]
    fn consecutive_readonly_steps_count_and_reset_on_write() {
        // 连续 7 轮只读 ⇒ 计数 7；写类 / 执行类工具出现 ⇒ 立即归零。
        let mut steps = 0usize;
        for _ in 0..7 {
            steps = readonly_steps_progress(steps, true, true);
        }
        assert_eq!(steps, 7);
        // 非只读轮（写 / 改 / 执行）⇒ 归零。
        assert_eq!(readonly_steps_progress(steps, false, true), 0);
        // 没有工具调用的收尾轮 ⇒ 原样不动（既不加也不清）。
        assert_eq!(readonly_steps_progress(7, false, false), 7);
        // 归零后重新累计。
        assert_eq!(readonly_steps_progress(0, true, true), 1);
    }

    #[test]
    fn readonly_nudge_fires_at_8_then_every_4_steps() {
        let fired: Vec<usize> = (1..=20).filter(|step| readonly_step_nudge_due(*step)).collect();
        assert_eq!(fired, vec![8, 12, 16, 20]);
        assert!(!readonly_step_nudge_due(0));
        assert!(!readonly_step_nudge_due(7));
        assert!(!readonly_step_nudge_due(9));
    }

    #[test]
    fn round_all_readonly_matches_the_seven_readonly_tools() {
        let readonly = vec![
            call("Read", json!({"file_path": "a.rs"})),
            call("Grep", json!({"pattern": "fn"})),
            call("Glob", json!({"pattern": "**/*.rs"})),
            call("CodeOutline", json!({"path": "a.rs"})),
            call("FindSymbol", json!({"query": "main"})),
            call("ReadSymbol", json!({"path": "a.rs", "symbol": "main"})),
            call("SemanticSearch", json!({"query": "权限报错"})),
        ];
        assert!(round_is_all_readonly(&readonly));
        // 空轮不算只读轮（否则「直接作答」也会把步数推上去）。
        assert!(!round_is_all_readonly(&[]));
        // 任何写 / 改 / 执行类工具混进来 ⇒ 不算只读轮（计数归零）。
        for name in ["Edit", "Write", "ApplyPatch", "PowerShell", "Cmd", "NotebookEdit"] {
            let mixed = vec![call("Read", json!({"file_path": "a.rs"})), call(name, json!({}))];
            assert!(!round_is_all_readonly(&mixed), "{name} 不得算只读轮");
        }
    }

    #[test]
    fn readonly_step_nudge_hint_lists_visited_targets_dedup_and_capped() {
        let mut visits: Vec<String> = Vec::new();
        let calls = vec![
            call("Read", json!({"file_path": "core-agent/src/lib.rs", "offset": 100, "limit": 50})),
            call("CodeOutline", json!({"path": "core-agent/src/tools_edit.rs"})),
            call("FindSymbol", json!({"query": "parse_header"})),
            // 重复读同一段 ⇒ 去重（挪到尾部，不重复出现）。
            call("Read", json!({"file_path": "core-agent/src/lib.rs", "offset": 100, "limit": 50})),
        ];
        record_readonly_visits(&mut visits, &calls);
        assert_eq!(visits.len(), 3, "重复读取同一区间必须去重：{visits:?}");
        assert_eq!(visits[2], "Read core-agent/src/lib.rs L100-L149");
        assert_eq!(visits[0], "CodeOutline core-agent/src/tools_edit.rs");
        assert_eq!(visits[1], "FindSymbol parse_header");

        // 上限 12 条：新摘要挤掉最旧的。
        for i in 0..20 {
            readonly_visit_push(&mut visits, format!("Read src/f{i}.rs"));
        }
        assert_eq!(visits.len(), READONLY_STEP_VISIT_CAP);
        assert_eq!(visits.last().unwrap(), "Read src/f19.rs");

        let hint = readonly_step_nudge_hint(8, &visits);
        assert!(hint.contains("已连续只读探索 8 步"), "{hint}");
        assert!(hint.contains("Read src/f19.rs"), "{hint}");
        assert!(hint.contains("symbol"), "要提示可用 symbol 锚定：{hint}");
    }
}
