//! `Agent` tool entry / background agent start / task event helpers (moved verbatim out of `lib.rs`).
//! Split Batch 17: pure mechanical move out of `lib.rs`, zero behavior change.
//!
//! Call sites keep using unprefixed names via `use subagent_*::*;` in `lib.rs`.

use super::*;

/// 把专职子代理的附加字段并进事件（CMD-051）。
///
/// `meta` 不是对象 ⇒ 原样返回（fork 技能 / 后台复盘的事件形状因此逐字节不变）。
pub(crate) fn with_meta(mut event: Value, meta: &Value) -> Value {
    if let (Some(obj), Some(extra)) = (event.as_object_mut(), meta.as_object()) {
        for (key, value) in extra {
            obj.insert(key.clone(), value.clone());
        }
    }
    event
}

/// 由 `run_agent_tool` 的解析结果构造事件附加字段（六件，见 `ForkSpec::event_meta`）。
pub(crate) fn agent_event_meta(
    tool_use_id: Option<&str>,
    resolved: &subagent_role::ResolvedSpecialist,
    role_defs: &[Value],
) -> Value {
    json!({
        "tool_use_id": tool_use_id.unwrap_or(""),
        "agent_name": resolved.name,
        "role": resolved.role.as_str(),
        "reused": resolved.reused,
        "custom_prompt": resolved.system_prompt,
        "allowed_tools": role_defs
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect::<Vec<_>>(),
    })
}

/// 由 `run_subagent` 的产出构造 `task_done` 事件（`Agent` 工具与 fork 技能共用）。
///
/// `partial` 字段（2026-10-16 新增）：撞轮数上限 / token 预算时为 `true` —— 交回的是
/// **部分报告**。前端据此提示用户（字段名与语义登记在协议契约表；前端兼容缺字段，
/// 缺失时按「非部分报告」处理）。`ok` 仍按 `Result::is_ok`（撞墙是 `Ok` 分支 ⇒ `ok` 为真）。
pub(crate) fn task_done_event(
    task_id: &str,
    out: &Result<SubagentOutcome, String>,
    ms: u64,
    meta: &Value,
) -> Value {
    with_meta(
        json!({
            "type": "system", "subtype": "task_done",
            "task_id": task_id, "ok": out.is_ok(),
            "partial": matches!(out, Ok(o) if o.partial),
            "ms": ms,
            // 后台子代理（§待办 3-28.7）：前端据此把这一行的「运行中」改成「已完成」，
            // 并给出「报告将在下一轮并入」的提示。前台永。false。
            "background": false,
        }),
        meta,
    )
}

/// 后台子代理的 `task_done`：与前台同一形状，只。`background: true` / `cancelled` / `spent`。
///
/// `spent` 是这一趟烧掉的加权单位（`subagent_usage_units` 累计）—。后台子代理活过了发起它的
/// 回合，日志与界面上必须能回答「谁在跑 / 花了多少」。
pub(crate) fn background_task_done_event(
    task_id: &str,
    out: &Result<SubagentOutcome, String>,
    ms: u64,
    cancelled: bool,
    meta: &Value,
) -> Value {
    with_meta(
        json!({
            "type": "system", "subtype": "task_done",
            "task_id": task_id, "ok": out.is_ok(),
            "partial": matches!(out, Ok(o) if o.partial),
            "ms": ms,
            "background": true,
            "cancelled": cancelled,
            "spent": match out { Ok(o) => o.spent, Err(_) => 0 },
        }),
        meta,
    )
}

/// `Agent` 工具的执行入口：校验参数 → 派子代理 → 把报告包成模型能读的 `tool_result`。
///
/// 只花**子代。*的上下文。6k 。一个中。`SKILL.md` 的量级），不碰主对话前缀。
/// 超预算时后面的技。*整条跳过并写。*，不静默。—。调用方与日志都能看出少了什么。
pub(crate) const SUBAGENT_SKILL_BUDGET_CHARS: usize = 16_000;

/// `Agent` 工具的执行入口：校验参数 → 派子代理 → 把报告包成模型能读的 `tool_result`。
///
/// · 空列。空表。
/// · 未知 key 。`Err` 列出可用。key。*不能静默忽略**：调用方以为它加载了，实际没有）。
pub(crate) fn preloaded_skill_refs<'a>(
    skills: &'a [skills::Skill],
    keys: &[String],
) -> Result<Vec<&'a skills::Skill>, String> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let available: Vec<&str> = skills.iter().map(|skill| skill.key.as_str()).collect();
    let mut picked: Vec<&skills::Skill> = Vec::new();
    for key in keys {
        let Some(skill) = skills.iter().find(|skill| skill.key == *key) else {
            return Err(format!(
                "未知的技。key「{key}」；可用的有：{}",
                if available.is_empty() {
                    "（没有装任何技能）".to_string()
                } else {
                    available.join(" / ")
                }
            ));
        };
        if !picked.iter().any(|seen| seen.key == skill.key) {
            picked.push(skill);
        }
    }
    Ok(picked)
}

/// 把点名的技能正文拼成一段注入子代理系统提示词的区块。
///
/// · 空列。空串（调用方不追加任何东西，行为与改造前逐字节一致）。
/// · 正文来自 `skills::instruction(skill, "")` —。`Skill` 工具注入同一份正文，
///   `$ARGUMENTS` 在预加载场景没有实参，替换成空串。
/// · 超预算：能放多少放多少（按字符截断并。`。truncated)`），后面的整条跳过并记一行。
pub(crate) fn render_preloaded_skills(preloaded: &[&skills::Skill]) -> String {
    if preloaded.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "# Preloaded skills\n\
         The caller preloaded these skills for you. Treat them as part of the task \
         instructions; their procedures apply to your work in this run.\n",
    );
    let mut used = out.chars().count();
    for skill in preloaded {
        let header = format!("\n## {}\n{}\n", skill.key, skill.description.trim());
        let body = skills::instruction(skill, "");
        let header_chars = header.chars().count();
        if used + header_chars >= SUBAGENT_SKILL_BUDGET_CHARS {
            out.push_str(&format!(
                "\n## {}\n(omitted: preloaded-skill budget reached)\n",
                skill.key
            ));
            continue;
        }
        out.push_str(&header);
        used += header_chars;
        let remain = SUBAGENT_SKILL_BUDGET_CHARS - used;
        let body_chars = body.chars().count();
        if body_chars <= remain {
            out.push_str(&body);
            if !body.ends_with('\n') {
                out.push('\n');
            }
            used += body_chars;
        } else {
            let head: String = body.chars().take(remain.saturating_sub(24)).collect();
            out.push_str(&head);
    out.push_str("\n…(truncated)\n");
            used = SUBAGENT_SKILL_BUDGET_CHARS;
        }
    }
    out
}

/// 技能级记忆区块（§待。3-28.10 ①）：只拼进**该技。fork 子代。*的系统提示词。
///
/// 措辞点明两件事：。这是**上一次跑这个技。*留下的笔记（不是本轮用户要求）；
/// 。更新它要。`Remember`，落点自动就是这个技能自己的命名空间。
pub(crate) fn render_skill_memory(key: &str, text: &str) -> String {
    format!(
        "\n\n# This skill's private memory\n\
         These notes were saved by earlier runs of the skill \"{key}\". Use them as \
         background for this run. To update them, call Remember 。inside this skill \
         run, its entries are stored in this skill's own namespace (not the main \
         long-term memory).\n\n{text}"
    )
}

/// `Agent` 工具的执行入口：校验参数 → 派子代理 → 把报告包成模型能读的 `tool_result`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_agent_tool(
    cfg: &Cfg,
    tctx: &tools::Ctx,
    subagent_defs: &[Value],
    skill_list: &[skills::Skill],
    subagent_system: &str,
    ask_permission: bool,
    tool_use_id: Option<&str>,
    input: &Value,
    denied: Option<&str>,
) -> (String, bool) {
    if let Some(msg) = denied {
        return (format!("User denied this tool call: {msg}"), true);
    }
    let prompt = input
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if prompt.is_empty() {
        return (
            "缺少 prompt 参数：Agent 需要一个自包含的任务说明（子代理看不到本对话）".into(),
            true,
        );
    }
    let desc = input
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("subtask")
        .trim();
    // 角色（2026-10-24）+ 专职子代理（CMD-051）：名字 / 专属提示词 / 工具白名单先解析，
    // 再按角色裁工具 —— 顺序不能反，交集只有叠在角色白名单之上才安全。
    let allowed_tools: Vec<String> = input
        .get("allowed_tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let resolved = subagent_role::resolve_specialist_session(&subagent_role::SpecialistInput {
        name: input.get("name").and_then(Value::as_str).unwrap_or(""),
        role: input.get("role").and_then(Value::as_str),
        system_prompt: input
            .get("system_prompt")
            .and_then(Value::as_str)
            .unwrap_or(""),
        allowed_tools: &allowed_tools,
    });
    let role = resolved.role;
    if resolved.reused {
        log::info(format!(
            "子代理专职档案自动复用：{}（role={}，专属提示词 {} 字）",
            resolved.name,
            role.as_str(),
            resolved.system_prompt.chars().count()
        ));
    }
    let mut role_defs = subagent_role_defs(subagent_defs, role);
    // 专职白名单（CMD-051）：**只做交集**。`role_defs` 已经过角色裁剪，所以名字里写
    // `Write` 也不会把只读角色升权 —— 它根本不在这一层里，加不回来。
    if !resolved.allowed_tools.is_empty() {
        let before = role_defs.len();
        role_defs = narrow_specialist_tools(role_defs, &resolved.allowed_tools);
        log::info(format!(
            "子代理工具集按专职白名单收窄：{before} → {} 件（{}）",
            role_defs.len(),
            resolved.allowed_tools.join(", ")
        ));
        if role_defs.is_empty() {
            log::warn(format!(
                "专职白名单 {} 与角色 {} 的白名单没有交集 —— 子代理将无工具可用",
                resolved.allowed_tools.join(", "),
                role.as_str()
            ));
        }
    }
    let role_system = if role.prompt().is_empty() {
        subagent_system.to_string()
    } else {
        format!("{subagent_system}\n{}", role.prompt())
    };
    // 预加载技能（§待办 3-28.10）：把指定技能的正文拼进**子代。*的系统提示词。
    // 只改子代理自己的上下文，主对话前缀一个字不动（前缀缓存不受影响）。
    let requested: Vec<String> = input
        .get("skills")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|key| key.trim().to_string())
                .filter(|key| !key.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let role_system = match preloaded_skill_refs(skill_list, &requested) {
        Ok(picked) if !picked.is_empty() => {
            // 技能级 `allowed-tools`（§待。3-28.10 ②）：与 fork 技。*同一份判。*
            // （`allowed_tools_subset`）—。预加载的技能说「只准用这几个工具」，
            // 这次子代理就只能用这几个；多条技能取并集；都没写 = 不限制。
            let before = role_defs.len();
            role_defs = allowed_tools_subset(&picked, &role_defs);
            if role_defs.len() != before {
                log::info(format!(
                    "子代理工具集按预加载技能的 allowed-tools 收窄：{before} → {} 件",
                    role_defs.len()
                ));
            }
            if role_defs.is_empty() {
                log::warn(format!(
                    "预加载技能 {} 的 allowed-tools 在内置工具里一个都没匹配上 —— 子代理将无工具可用",
                    requested.join(", ")
                ));
            }
            format!("{role_system}\n\n{}", render_preloaded_skills(&picked))
        }
        Ok(_) => role_system,
        Err(reason) => return (format!("Agent 参数有误：{reason}"), true),
    };
    // 专属提示词（CMD-051）**永远拼在最后**：`SUBAGENT_SYSTEM` + 角色契约 + 预加载技能
    // 都已经在上面就位。放在末尾 = 它只能补要求，不能覆盖基础安全规则与权限边界。
    let role_system = append_specialist_directive(role_system, &resolved.system_prompt);
    // 专职名字优先当 peer 名 / 事件标签，没有名字才回落 `desc`（旧形态）。
    let display_name = if resolved.name.is_empty() {
        desc.to_string()
    } else {
        resolved.name.clone()
    };
    let meta = agent_event_meta(tool_use_id, &resolved, &role_defs);
    let task_id = format!("task-{}", TASK_SEQ.fetch_add(1, Ordering::Relaxed) + 1);
    // 角色常驻（§待办 3-22 分片 4）：具名角色 + 检查点打开时，把上一段同角色会话接在前面。
    // 读失败一律按「新会话」继续（只 warn）—— 常驻是增强，不该让这次派发整个失败。
    let resumed = if subagent_resident() && role.is_resident() {
        match subagent_session::load(role.as_str()) {
            Ok(h) if !h.is_empty() => {
                log::info(format!(
                    "子代理角色 {} 接上上一段会话（{} 条消息）",
                    role.as_str(),
                    h.len()
                ));
                h
            }
            Ok(_) => Vec::new(),
            Err(e) => {
                log::warn(format!(
                    "读取角色 {} 的常驻会话失败，按新会话继续：{e}",
                    role.as_str()
                ));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    // 后台模式（§待。3-28.7）：整条 `run_subagent` 挪到独立线程，本回合立刻收尾。
    if input.get("background").and_then(Value::as_bool).unwrap_or(false) {
        return start_background_agent(
            cfg,
            tctx,
            task_id,
            display_name,
            desc.to_string(),
            role,
            role_defs,
            skill_list.to_vec(),
            role_system,
            ask_permission,
            prompt.to_string(),
            resumed,
            meta,
        );
    }
    emit(with_meta(
        json!({
            "type": "system", "subtype": "task_started",
            "task_id": task_id, "description": desc, "role": role.as_str(),
        }),
        &meta,
    ));
    log::info(format!(
        "子代理 {task_id} 启动（role={}，name={}）：{desc}",
        role.as_str(),
        resolved.name
    ));
    let started = Instant::now();
    let out = run_subagent(
        cfg,
        tctx,
        &ForkSpec {
            task_id: &task_id,
            system: &role_system,
            defs: &role_defs,
            skills: skill_list,
            ask_permission,
            max_rounds: role.round_caps().1,
            soft_rounds: role.round_caps().0,
            // CMD-084：只读 explore 子代理按父档降级思考，别的角色保持父档。
            thinking: Some(subagent_thinking_plan(role, cfg.thinking.get())),
            budget_tokens: SUBAGENT_BUDGET_TOKENS,
            emit_progress: true,
            // 用户可见的 `Agent` 工具调用 ⇒ 转发内部过程（E1 数据通道，E2 前端渲染）
            emit_subtask: AGENT_EMIT_SUBTASK,
            // 前台子代理登记进 peer 登记处（同批兄弟可互相 ListPeers / SendMessage）；
            // 有专职名字时用名字，兄弟看到的才是「SQL 迁移审计」而不是一句描述。
            peer: Some(display_name.as_str()),
            // 前台：生命周期就是这次工具调用，但**回合级停止键**也要能收住它
            // （CMD-038：用户按停时，正在跑的前台子代理必须当场收手，不许等到它自己
            // 跑完 20 轮）。句柄指向 `TURN_CANCEL`，每轮 / 每次工具前各看一次。
            cancel: Some(turn_cancel_handle()),
            usage: UsageKind::Subagent,
            event_meta: meta.clone(),
        },
        // 子代理**不接 MCP 桥**（硬约束：桥是单线程 stdio 通道，主循环还持有它；
        // 且一接就是全量用户工具 = 不受控的副作用面）。它的工具集里也因此剔掉了
        // 依赖桥的那几件，见 `subagent_tool_defs`。
        None,
        prompt,
        &resumed,
    );
    emit(task_done_event(
        &task_id,
        &out,
        started.elapsed().as_millis() as u64,
        &meta,
    ));
    let ms = started.elapsed().as_millis();
    match out {
        Ok(SubagentOutcome { text, history, .. }) => {
            log::info(format!("子代理 {task_id} 完成（{ms}ms，报告 {} 字）", text.chars().count()));
            // 常驻落盘（失败只 warn：这次工作已经做完，不能因为存不下就报失败）。
            if subagent_resident() && role.is_resident() {
                if let Err(e) = subagent_session::save(role.as_str(), &history, &text) {
                    log::warn(format!("保存角色 {} 的常驻会话失败：{e}", role.as_str()));
                }
            }
            // 按角色收口（2026-10-27，§待办 3-16 P0-1）：explore 1.5k / review 2k /
            // coding·research 3k / general 8k。`role` 就在这里，不必另存。
            let cap = role.report_chars();
            if text.chars().count() > cap {
                log::info(format!(
                    "子代理 {task_id} 报告超角色上限（role={}，{cap} 字），已裁剪",
                    role.as_str()
                ));
            }
            let clipped = clip_report(&text, cap);
            // 复核回执（§待办 3-22 分片 5）：只读 reviewer 改不了代码，报告要能被主线程
            // 直接决策 —— 回执把「有多少 file:line 证据 / 哪些未验证」放在报告**前面**。
            let body = if role == subagent_role::Role::Review {
                subagent_role::review_receipt(&clipped)
            } else {
                clipped
            };
            (
                format!("[{task_id}] subagent report:\n\n{body}"),
                false,
            )
        }
        Err(e) => {
            log::warn(format!("子代理 {task_id} 失败（{ms}ms）: {e}"));
            (format!("[{task_id}] subagent failed: {e}"), true)
        }
    }
}

/// 把一。`Agent` 派发挪到后台线程（§待。3-28.7）。
///
/// 与前。`run_agent_tool` **共用同一。`run_subagent`**，只换三样东西：
///   。入口在独立线程（`Cfg::detached()` + `Ctx` 克隆，两者都是现成的跨线程形态）。
///   。`ForkSpec::cancel` 给一个可。`tool_control` 置位的标志；
///   。报告不回本次 tool_result，而是攒进 `BACKGROUND_DONE`（后台命令同一条通路）。
///
/// 交给模型。tool_result 只说「已派出」—。**不假装任务已完成**，也不把预算 / 轮数
/// 说成「一定会跑完」。
///
/// CMD-051R：`label` 是**显示名**（专职名字优先，无名字回落 `description`），用于
/// `BgTask.label` 与日志；`description` 是模型这次真的写的 `description`，**与前台
/// 同名事件逐字一致**（原来把显示名塞进 `description`，同一个任务在两张卡上叫两个名字）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_background_agent(
    cfg: &Cfg,
    tctx: &tools::Ctx,
    task_id: String,
    label: String,
    description: String,
    role: subagent_role::Role,
    defs: Vec<Value>,
    skills: Vec<skills::Skill>,
    system: String,
    ask_permission: bool,
    prompt: String,
    resumed: Vec<Value>,
    event_meta: Value,
) -> (String, bool) {
    // 只读。/ 计划相位：与前台同一道闸 —。「挪到后台」不能变成绕过只读的旁路。
    if let Some(why) = tools::write_blocked(tctx, "Agent") {
        return (format!("[{task_id}] subagent failed: {why}"), true);
    }
    let owned_cfg = match cfg.detached() {
        Ok(owned) => owned,
        Err(e) => return (format!("[{task_id}] subagent failed: {e}"), true),
    };
    let mut owned_ctx = tctx.clone();
    // 后台线程不属于任何主回合：实时输出回调与命令控制块都绑着主回合的 `tool_use_id`。
    // 带过去会把它的命令输出画到主回合那张卡上，还可能被主回合收尾时误注销。
    owned_ctx.tool_output = None;
    owned_ctx.shell_control = None;
    let cancel = Arc::new(AtomicBool::new(false));
    let started_ms = now_ms();
    if let Ok(mut m) = BG_TASKS.lock() {
        m.insert(
            task_id.clone(),
            BgTask {
                label: label.clone(),
                role: role.as_str().to_string(),
                started_ms,
                cancel: Arc::clone(&cancel),
            },
        );
    }
    emit(with_meta(
        json!({
            "type": "system", "subtype": "task_started",
            "task_id": task_id, "description": description, "role": role.as_str(),
            "background": true, "started_ms": started_ms,
        }),
        &event_meta,
    ));
    log::info(format!(
            "后台子代理 {task_id} 启动（role={}，在跑 {} 个）：{label}",
        role.as_str(),
        background_subagent_count()
    ));

    let tid = task_id.clone();
    let worker_label = label.clone();
    let meta = event_meta.clone();
    // CMD-084：在 spawn 之前算好思考档 —— 线程闭包只捕获值，不再借用主循环的 `cfg`。
    let background_thinking = subagent_thinking_plan(role, cfg.thinking.get());
    std::thread::spawn(move || {
        let started = Instant::now();
        let out = run_subagent(
            &owned_cfg,
            &owned_ctx,
            &ForkSpec {
                task_id: &tid,
                system: &system,
                defs: &defs,
                skills: &skills,
                ask_permission,
                max_rounds: role.round_caps().1,
                soft_rounds: role.round_caps().0,
                // CMD-084：后台 `Agent` 与前台同一条降级规则。
                thinking: Some(background_thinking),
                budget_tokens: SUBAGENT_BUDGET_TOKENS,
                emit_progress: true,
                emit_subtask: AGENT_EMIT_SUBTASK,
                // 不登记为 peer：后台子代理会活过发起它的回合，兄弟批在收尾时就解散了，
                // 留着只会。`ListPeers` 看见一个没有兄弟的僵尸。
                peer: None,
                cancel: Some(Arc::clone(&cancel)),
                usage: UsageKind::Subagent,
                event_meta: meta.clone(),
            },
            // 同前台：后台子代理也不接 MCP 桥（桥是单线。stdio 通道，主循环持有它）
            None,
            &prompt,
            &resumed,
        );
        let ms = started.elapsed().as_millis() as u64;
        let cancelled = cancel.load(Ordering::Relaxed);
        emit(background_task_done_event(&tid, &out, ms, cancelled, &meta));
        match &out {
            Ok(SubagentOutcome {
                text,
                spent,
                history,
                ..
            }) => {
                log::info(format!(
            "后台子代理 {tid} 完成（{ms}ms，{spent} 加权单位，报告 {} 字）：{worker_label}",
                    text.chars().count()
                ));
                // 角色常驻与前台同口径；被取消的那次不落盘（它多半停在半句话上）。
                if !cancelled && subagent_resident() && role.is_resident() {
                    if let Err(e) = subagent_session::save(role.as_str(), history, text) {
                        log::warn(format!("保存角色 {} 的常驻会话失败：{e}", role.as_str()));
                    }
                }
                let cap = role.report_chars();
                let clipped = clip_report(text, cap);
                let body = if role == subagent_role::Role::Review {
                    subagent_role::review_receipt(&clipped)
                } else {
                    clipped
                };
                if let Ok(mut v) = BACKGROUND_DONE.lock() {
                    v.push(format!(
                        "[background subagent {tid}] {worker_label}\n\
                         (started in an earlier turn; you could not ask it questions)\n\n{body}"
                    ));
                }
            }
            Err(e) => {
                log::warn(format!(
            "后台子代理 {tid} 失败（{ms}ms，cancelled={cancelled}）：{e}"
                ));
                if !cancelled {
                    if let Ok(mut v) = BACKGROUND_DONE.lock() {
                        v.push(format!(
                            "[background subagent {tid}] {worker_label}\n\
                             failed: {e}\n\
                             (it may have been stopped, run out of budget, or hit an API error)"
                        ));
                    }
                }
            }
        }
        if let Ok(mut m) = BG_TASKS.lock() {
            m.remove(&tid);
        }
        log::info(format!(
            "后台子代理 {tid} 退出（仍在跑 {} 个）",
            background_subagent_count()
        ));
    });

    (
        format!(
            "[{task_id}] background subagent started (role={}). It keeps working after this \
             turn ends; its report is appended to a later turn automatically, and the user can \
             stop it from the activity panel.",
            role.as_str()
        ),
        false,
    )
}
