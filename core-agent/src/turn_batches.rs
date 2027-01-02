//! Tool-batch planning + approval predicates (moved verbatim out of `lib.rs`).
//!
//! Split Batch 18: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod turn_batches; use turn_batches::*;` in `lib.rs`.

use super::*;

/// 执行单条工具调用 → (回灌文本, 是否错误)。
/// `denied` 非空 = 用户在审批卡上拒绝，直接回错误文本、不执行。
pub(crate) fn run_one_tool(
    tctx: &tools::Ctx,
    mcp_bridge: Option<&mut mcp::McpSet>,
    skill_list: &[skills::Skill],
    tool_use_id: &str,
    name: &str,
    run_input: &Value,
    denied: Option<&str>,
) -> (String, bool) {
    if let Some(msg) = denied {
        return (format!("Error: {msg}"), true);
    }
    // CMD-086：可关闭的启发式 —— 命令末尾的交互式分页器（`| more` / `| less -R`）
    // 在无 tty 的子进程里必然把命令卡到超时。只剥「最后一个未加引号的管道段」，
    // `| findstr` / `| Select-String` 等正常管道逐字节保留。`LUNAC_HARNESS_HEURISTICS=0`
    // 可整体拆掉。清理后的命令同时用于执行与 PostToolUse hook，二者看到的是同一份。
    let mut sanitized_input: Option<Value> = None;
    if matches!(name, "Cmd" | "PowerShell")
        && harness::HeuristicsConfig::from_env().strip_interactive_pagers
    {
        if let Some(cmd) = run_input.get("command").and_then(Value::as_str) {
            let (cleaned, modified) = harness::sanitize_shell_command(cmd);
            if modified {
                let mut owned = run_input.clone();
                owned["command"] = json!(cleaned);
                sanitized_input = Some(owned);
            }
        }
    }
    let run_input = sanitized_input.as_ref().unwrap_or(run_input);
    // 2026-09-19 日志精简：这里原来有一行 `elog!("[agent] 执行工具 {name}")`。
    // 它是**纯重复** —— 同一件事在 `run_tool()` 里已经由 `tool {name} ok (…ms, out … chars)
    // args=…` 记全了（连耗时和参数摘要都有），而它走 eprintln ⇒ 宿主把它以 **warn**
    // 级再镜像一遍。实测这一行 + `等待审批` 合计占 dev 日志行数的三分之一。
    // 命令类工具的实时输出（2026-09-30）：为**这一次调用**装上一个绑死 `tool_use_id` 的
    // 回传回调，前端因此能边跑边看到输出。只给 Cmd / PowerShell 装 —— 其余工具没有
    // 「边跑边出」这回事，装上就只是白白克隆一次 Ctx。
    let mut call_ctx = tctx.clone();
    // `SandboxExec`（CMD-040，2026-12-29）与 `Cmd` / `PowerShell` 同一套：实时输出 +
    // 可打断。它自己抓完管道再按行喂 sink，控制块的 `stop` 位由沙箱执行循环每 25ms 看一次。
    if matches!(name, "Cmd" | "PowerShell" | "SandboxExec") {
        call_ctx.tool_output = Some(tool_output_sink(tool_use_id));
        // 实时控制块（2026-10-01）：**先登记再跑** —— 用户点「后台运行 / 停止」时，
        // `route_tool_control` 就是靠这张表按 `tool_use_id` 找回这条命令的。
        // 只为 shell 类工具建：别的工具没有「跑一半可以打断」这回事。
        let ctl = Arc::new(tools::ShellControl {
            // 回合取消位：`run_shell` 的每一拍都看它，所以「会话级暂停」不必等
            // `stop_foreground_shells()` 那一轮扫表就能立刻打断命令。
            turn_cancel: Some(turn_cancel_handle()),
            ..tools::ShellControl::new(tool_use_id)
        });
        if let Ok(mut m) = SHELL_CONTROLS.lock() {
            m.insert(tool_use_id.to_string(), Arc::clone(&ctl));
        }
        // CMD-053：**注册竞态**。用户可能正好在这两行之间按下停止 —— 那时
        // `stop_foreground_shells()` 扫表看不到这条，而 `run_shell` 起来之后也再没人
        // 给它置位。回合取消位是共享句柄，插完立刻补看一次，把窗口关掉。
        if turn_cancelled() {
            ctl.stop.store(true, Ordering::Relaxed);
        }
        call_ctx.shell_control = Some(ctl);
    }
    match journal::tool_begin(tool_use_id, name, run_input) {
        Some(turn_journal::ToolBegin::Committed(record)) => {
            log::info(format!(
                "M7 tool {name} ({tool_use_id}) already committed; reusing recorded result"
            ));
            return (record.result_text, record.is_error);
        }
        Some(turn_journal::ToolBegin::Pending(record)) => {
            return (
                format!(
                    "Error: tool {name} ({}) was left pending by a previous attempt. \
                     Its side effect may already have happened; inspect the target before retrying.",
                    record.tool_call_id
                ),
                true,
            );
        }
        _ => {}
    }
    let (mut text, is_error) = match run_tool(&call_ctx, mcp_bridge, skill_list, name, run_input) {
        Ok(s) => (s, false),
        Err(e) => (format!("Error: {e}"), true),
    };
    if is_error {
        journal::tool_fail(tool_use_id, &text);
    } else {
        journal::tool_commit(tool_use_id, &text, false);
    }
    // 收尾注销：跑完 / 被停的必须摘掉（否则表里留僵尸），**转后台的那条绝不能摘** ——
    // 命令还在跑，用户仍要从待办清单里取消它，而取消走的就是这张表。
    // 转后台那条由后台收尾线程负责摘（见 `hand_off_to_background`）。
    if let Some(ctl) = &call_ctx.shell_control {
        if !ctl.handed_off.load(Ordering::Relaxed) {
            if let Ok(mut m) = SHELL_CONTROLS.lock() {
                m.remove(tool_use_id);
            }
        }
    }

    // ── PostToolUse hook（A9）──
    // 工具**已经跑完**，所以这里没有「拦」这回事：hook 的 stdout（以及退出码 2 的反馈）
    // 一律**拼进 `tool_result` 的文本内部**回给模型 —— content 数组的形状与块数量都不变
    // （规则 23），前端也照常能从 `system/hook_note` 看到。子代理与 fork 技能走的也是
    // 这里，所以它们的工具调用同样有 PostToolUse。
    let h = hooks::current();
    if !h.is_empty() {
        let mut payload =
            hook_tool_payload("PostToolUse", &tctx.cwd, name, tool_use_id, run_input);
        // 回灌文本可能很长（已由 apply_budget 截断过），这里再取一段给 hook：
        // hook 关心的是「发生了什么」，不必看全文。
        let brief: String = text.chars().take(4000).collect();
        payload["tool_response"] = json!({ "is_error": is_error, "text": brief });
        let run = hooks::fire(&h, "PostToolUse", &payload);
        report_hook_run("PostToolUse", Some(name), &run);
        if let Some(note) = run.model_note() {
            text = format!("{text}\n\n[PostToolUse hook]\n{note}");
        }
    }
    // M8：>16 KiB 或 >250 行的工具结果落盘，只把「总行数/字节数 + 前 80 行 +
    // 后 80 行 + 绝对路径指针」回灌给模型。落点在 `<root>/cache/tool-outputs/`，
    // 绝不写进用户工作区 `.git`；读写失败保持原文，绝不弄空结果。
    if !is_error {
        let root = install_root_dir().unwrap_or_else(|| tctx.cwd.clone());
        match prompt_layout::spill_tool_output(&root, session_id(), tool_use_id, &text) {
            Ok(outcome) if outcome.spilled => {
                if let Ok(mut tracker) = prompt_layout::global_tracker().lock() {
                    tracker.record_spill(outcome.total_bytes, outcome.summary_bytes);
                }
                log::info(format!(
                    "M8 tool output spilled: {name} {tool_use_id} lines={} bytes={} saved={}",
                    outcome.total_lines, outcome.total_bytes, outcome.bytes_saved
                ));
                text = outcome.text;
            }
            Ok(_) => {}
            Err(error) => log::warn(format!("M8 tool output spill failed: {error}")),
        }
    }
    (text, is_error)
}

/// 跑一个「自己发 API 请求」的调用（`Agent` / fork 技能），返回 `(tool_result 文本, is_error)`。
///
/// 存在的理由：串行批与子代理并行批**必须走同一条实现**。此前这段 `if forked { … } else
/// if Agent { … }` 长在批循环里，A14 要再写一遍并发版 —— 两处各判一次「哪个是 fork」，
/// 迟早一边改一边忘。现在判定收口到 `subagent_call()`、执行收口到这里。
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_subagent_call(
    cfg: &Cfg,
    tctx: &tools::Ctx,
    subagent_defs: &[Value],
    skill_list: &[skills::Skill],
    subagent_system: &str,
    ask_permission: bool,
    tool_use_id: Option<&str>,
    kind: SubagentCall<'_>,
    input: &Value,
    denied: Option<&str>,
) -> (String, bool) {
    match kind {
        SubagentCall::Fork(sk) => run_forked_skill(
            cfg,
            tctx,
            subagent_defs,
            skill_list,
            subagent_system,
            ask_permission,
            sk,
            input,
            denied,
        ),
        SubagentCall::Agent => run_agent_tool(
            cfg,
            tctx,
            subagent_defs,
            skill_list,
            subagent_system,
            ask_permission,
            tool_use_id,
            input,
            denied,
        ),
    }
}

/// 一批工具调用的执行方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchKind {
    /// 一个一个来（写类 / 命令 / MCP / 单个调用）。顺序即语义，不能重排。
    Serial,
    /// 批内并行 —— **只读工具**（`tools::parallel_safe` 白名单）。
    ReadOnly,
    /// 批内并行 —— **子代理**（`Agent` / fork 技能，A14）：各自发自己的 API 请求、
    /// 跑独立工具循环。并发上限 `SUBAGENT_PARALLELISM`（比只读批低得多，见常量注释）。
    Subagent,
}

/// 一次调用的「自己发 API 请求」归属：`Agent` 与 fork 技能是**同一族**
/// （都要 `cfg` + 独立循环），所以判定与执行都必须走同一份结论 —— 各判各的必然漂移。
#[derive(Clone, Copy)]
pub(crate) enum SubagentCall<'a> {
    Agent,
    Fork(&'a skills::Skill),
}

/// 判定一次调用是不是子代理，并**解析出**它的形态（`None` = 普通工具调用）。
///
/// `Skill` 只有 **fork 模式**才算（`context: fork` 会派能写文件、能跑命令的子代理）；
/// inline 技能只是把 md 正文交回主循环，与 `Read` 同级 ⇒ 走普通通道。
/// 判据来源与 `needs_approval_with()` 一致 —— 都是「看入参里指向哪个技能」。
pub(crate) fn subagent_call<'a>(
    name: &str,
    input: &Value,
    skills: &'a [skills::Skill],
) -> Option<SubagentCall<'a>> {
    if name == "Agent" {
        return Some(SubagentCall::Agent);
    }
    if name == "Skill" {
        let want = input.get("skill").and_then(Value::as_str).unwrap_or("");
        return skills::find(skills, want).filter(|s| s.fork).map(SubagentCall::Fork);
    }
    None
}

/// 把一轮的工具调用切成执行批：**连续的**只读调用 / **连续的**子代理调用各自合成一批
/// （批内并行），其余各自成批（串行）。返回 `(批类型, 下标区间)`，区间按原顺序无缝覆盖全部调用。
///
/// **为什么必须是「连续」段**：批内会被重排，所以绝不允许跨越写类调用 —— 否则
/// 「写 A → 读 A」会被重排成「读 A（旧内容）→ 写 A」，错得无声无息。子代理同理由：
/// 它可能写文件（`Agent` 有 `Write` / `Cmd`），与前后调用之间存在真实的先后依赖。
/// 单元素段不标并行：省一次线程 spawn，行为与串行完全一致。
///
/// `subagents[i]` = 第 i 个调用解析出的子代理形态（`subagent_call()` 的结论，**只算一次**）：
/// 判定与执行共用它，避免「规划说是串行、执行却走了另一条分支」这类漂移。
pub(crate) fn plan_tool_batches(
    calls: &[(String, String, Value)],
    subagents: &[Option<SubagentCall<'_>>],
) -> Vec<(BatchKind, std::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < calls.len() {
        if subagents[i].is_some() {
            let start = i;
            while i < calls.len() && subagents[i].is_some() {
                i += 1;
            }
            out.push((if i - start > 1 { BatchKind::Subagent } else { BatchKind::Serial }, start..i));
        } else if tools::parallel_safe(&calls[i].1) {
            let start = i;
            while i < calls.len() && subagents[i].is_none() && tools::parallel_safe(&calls[i].1) {
                i += 1;
            }
            out.push((if i - start > 1 { BatchKind::ReadOnly } else { BatchKind::Serial }, start..i));
        } else {
            out.push((BatchKind::Serial, i..i + 1));
            i += 1;
        }
    }
    out
}

/// 子代理的工具集：从本轮的 `tool_defs` 里**剔掉三类它用不了的**。
///
/// | 剔掉的 | 为什么 |
/// |---|---|
/// | `Agent` | 防无限递归（约束⑤）—— 子代理不能再派子代理 |
/// | `EnterPlanMode` / `ExitPlanMode`（A7） | 计划相位是**主循环**的状态。子代理**问不了用户**（它的提示词就是这么写的），`ExitPlanMode` 在里面只会弹一张无人能负责的卡；而 `EnterPlanMode` 若被子代理调用，等于它替主代理改了全局相位 —— 一个只该由主循环做的决定 |
/// | `EnterWorktree` / `ExitWorktree`（2026-10-11） | 有效工作目录是**主循环**的状态（`Ctx::worktree` 跨线程共享）。子代理若改它，会把主代理的相对路径解析一起带走 —— 同 `EnterPlanMode` 的判据 |
/// | `PetControl`（2026-10-10） | 它的效果由**主进程前端**读**助手流**里的 `tool_use` 后广播给桌宠窗执行；子代理的 tool_use 只以 `task_event` 转发（纯展示，不触发效果处理器）⇒ 在里面调它是**保证的空操作** |
/// | 走 MCP 桥的（`tools::needs_bridge`） | 子代理**不接 MCP 桥**（`run_one_tool(…, None, …)`：桥是 `&mut` 单线程 stdio 通道，主循环还持有它）。留在工具表里就是**保证失败**：`mcp__*` 的 `needs_approval` 恒真 ⇒ 会先弹一张注定白问的审批卡，然后回 `MCP bridge is not connected`；`SessionSearch` / resources 读侧同样无桥可用 |
///
/// 桥那一类走 `tools::BRIDGE_TOOLS` 这个**唯一真相源**，不在这里另写字符串 ——
/// 2026-09-20 复查发现原实现只剔了 `Agent`，与工具循环里「子代理的工具集里没有 `mcp__*`」
/// 那句注释不符；集中到一处后就不会再各改各的。守门单测 `subagent_tool_defs_…` 钉住。
pub(crate) fn subagent_tool_defs(tool_defs: &[Value]) -> Vec<Value> {
    tool_defs
        .iter()
        .filter(|d| {
            let name = d.get("name").and_then(Value::as_str).unwrap_or("");
            !matches!(
                name,
                // `PetControl`（2026-10-10）：效果由**主进程前端**读**助手流**里的 `tool_use` 后
                // 广播给桌宠窗；子代理的 tool_use 只以 `task_event` 转发（纯展示，**不触发**
                // 前端的效果处理器）⇒ 在里面调它仍是**保证的空操作**，与走桥那一类同理，剔掉。
                "Agent" | "EnterPlanMode" | "ExitPlanMode" | "PetControl"
                    // `EnterWorktree` / `ExitWorktree`（2026-10-11）：有效工作目录是**主循环**的
                    // 状态（`Ctx::worktree` 跨线程共享），子代理改它会把主代理的相对路径解析
                    // 一起带走 —— 同 `EnterPlanMode` 的判据，剔掉。
                    | "EnterWorktree" | "ExitWorktree"
                    // `SetWorkspace`（2026-12-01）：它改的是主循环的会话级工作区
                    // （`Ctx.workspace` 跨线程共享），子代理改了会把主代理的路径解析
                    // 一起带走 —— 同 `EnterWorktree` 的判据，剔掉。
                    | "SetWorkspace"
                    // `SendUserFile` / `PushNotification`（2026-10-11）：效果是**主进程前端**
                    // 的卡片 / 桌面通知（由 `dispatch_tool` 发 `system` 事件驱动）；子代理的
                    // 工具调用只以 `task_event` 转发（纯展示）⇒ 在里面调它只会**凭空冒出一张
                    // 无上下文的卡**。同 `PetControl` 的判据，剔掉。
                    | "SendUserFile" | "PushNotification"
                    // `CronList`（2026-10-17 阶段 0）：cron job 是**用户级**的持续成本配置，
                    // 子代理「同批并发、跑完即散」，不该让它在里面读到 / 引用定时任务；
                    // 阶段 1 的 `CronCreate` / `CronDelete` 同样在这里被剔掉。
                    | "CronList" | "CronCreate" | "CronDelete"
                    // 通用任务队列（2026-10-22）：同样是**用户级**后台成本配置，
                    // 子代理里既不该读也不该入队 / 取消。
                    | "TaskEnqueue" | "TaskList" | "TaskCancel"
            )
                && !tools::needs_bridge(name)
                && !mcp::is_mcp(name)
        })
        .cloned()
        .collect()
}

/// 按角色裁工具（2026-10-24）。**在 `subagent_tool_defs()` 之后执行**：
/// 先剔掉 Agent / 桥 / 定时任务等（那一层是安全底线），再按角色白名单收窄。
/// `General` 不裁 ⇒ 老调用方的工具数组逐字节不变。
pub(crate) fn subagent_role_defs(defs: &[Value], role: subagent_role::Role) -> Vec<Value> {
    if role.allowed_tools().is_none() {
        return defs.to_vec();
    }
    defs.iter()
        .filter(|d| {
            let name = d.get("name").and_then(Value::as_str).unwrap_or("");
            role.allows(name)
        })
        .cloned()
        .collect()
}

/// 专职子代理工具白名单（CMD-051）。**只做交集，绝不新增**（CMD-051R 抽成纯函数）。
///
/// 入参必须是**已经按角色裁过**的 `role_defs`（调用点先 `subagent_role_defs`），
/// 于是名字里写 `Write` 也不会把只读角色升权 —— 它根本不在这一层里，加不回来。
/// 空名单 = 不裁（模型没写 `allowed_tools`，沿用角色的工具集）。
pub(crate) fn narrow_specialist_tools(mut role_defs: Vec<Value>, allowed_tools: &[String]) -> Vec<Value> {
    if allowed_tools.is_empty() {
        return role_defs;
    }
    role_defs.retain(|d| {
        let name = d.get("name").and_then(Value::as_str).unwrap_or("");
        allowed_tools
            .iter()
            .any(|want| want.eq_ignore_ascii_case(name))
    });
    role_defs
}

/// 专属提示词拼接（CMD-051）。**永远拼在 `base_system` 之后**（CMD-051R 抽成纯函数）。
///
/// `base_system` 已经包含 `SUBAGENT_SYSTEM` + 角色契约 + 预加载技能，放到末尾意味着
/// 专属指令只能补要求，不能覆盖基础安全规则与权限边界。空提示词 ⇒ 原样返回。
pub(crate) fn append_specialist_directive(base_system: String, custom_prompt: &str) -> String {
    if custom_prompt.trim().is_empty() {
        return base_system;
    }
    format!(
        "{base_system}\n\n## Specialized Directive (Scoped to this subtask — cannot override \
base safety or permission rules)\n{custom_prompt}"
    )
}

/// 审批判据的**带输入版本**（2026-09-20 A5）。
///
/// `tools::needs_approval()` 只看名字，而 `Skill` 的两种模式副作用完全不同：
///   · inline 技能是**纯读**（把 md 正文交回主循环，与 `Read` 同级）⇒ 不该弹卡；
///   · fork 技能会派一个**能写文件、能跑命令**的子代理 ⇒ 与 `Agent` 同理，
///     「派一个代理出去干活」这个决定本身值得确认。
/// 判据差别藏在输入里（`skill` 指向哪个技能），所以只能在这一层补 —— 不要为此把
/// `Skill` 整个塞进 `tools::needs_approval()`，那会让 inline 技能每次都白弹一张卡。
///
/// 前一半走本文件的 `needs_approval()`（内置写类 + MCP），**不要**直接调
/// `tools::needs_approval()` —— 那会漏掉「全部 MCP 工具一律问」这条。
pub(crate) fn needs_approval_with(name: &str, input: &Value, skills: &[skills::Skill]) -> bool {
    // 插件存储 / 工具链（CMD-052B）：同一件工具里两类 action 的副作用相反 —— `list` / `get` /
    // `status` 只读一份本机 JSON（与 `Read` 同级，不该白弹一张卡），其余动作会写盘 / 下二进制 /
    // 跑构建 ⇒ 必须问。名字级的判据给不出这个差别，所以在这里先摘出只读 action
    // （判据本身在 `tools::plugin_read_only_action`，可单测）。
    if tools::plugin_read_only_action(name, input) {
        return false;
    }
    // DesktopUi（CMD-093）：与插件工具同一条「逐 action」判据 —— list_windows /
    // inspect_controls / snapshot 只枚举窗口树（与 `Read` 同级），不该白弹卡；
    // focus_window 会抢前台（可逆写）⇒ 落到下面的名字级 `needs_approval`，照常问。
    if tools::desktop_ui_read_only_action(name, input) {
        return false;
    }
    // 纯只读子代理（explore / critic / readonly / review）零磁盘写入副作用，免弹审批卡
    if name == "Agent" {
        let kind = input
            .get("subagent_type")
            .or_else(|| input.get("type"))
            .or_else(|| input.get("role"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if matches!(kind.as_str(), "explore" | "critic" | "readonly" | "read_only" | "review") {
            return false;
        }
    }
    if needs_approval(name) {
        return true;
    }
    if name == "Skill" {
        let want = input.get("skill").and_then(Value::as_str).unwrap_or("");
        return matches!(skills::find(skills, want), Some(s) if s.fork);
    }
    false
}

