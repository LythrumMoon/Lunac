//! Tool dispatch helpers (plan-mode notes -> record_turn_modified) (moved verbatim out of `lib.rs`).
//!
//! Split Batch 18: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod tool_dispatch; use tool_dispatch::*;` in `lib.rs`.

use super::*;

// ── 计划相位（A7）：两件工具的**回执**（给模型看）──────────────────
//
// 为什么这两件工具的状态机写在 `main.rs` 而不是 `tools.rs`：状态本身在 `tools::Ctx`
// 里（这样写类判据只收口一次，见 `tools::write_blocked`），但**进 / 出的时机与
// 「通知前端」是主循环的事** —— `tools.rs` 是纯工具实现层，拿不到 `emit`。
//
// 免责声明给模型的那一段（「计划格式」）只在 schema 描述里写了一次，这里不重复
// 抄一遍格式要求：重复的格式说明会在上下文里出现两份，改一份忘一份。
pub(crate) const PLAN_MODE_ON_NOTE: &str = "Plan mode is ON — this lasts until the user approves a plan. \
Read-class tools still work; every write-class tool (Write / Edit / Cmd / PowerShell / Agent / \
MCP tools) is REFUSED until then. Gather what you need with Read / Glob / Grep, then present the \
COMPLETE plan with ExitPlanMode.";

pub(crate) const PLAN_MODE_OFF_NOTE: &str = "The user approved your plan. Plan mode is OFF — write-class \
tools work again. Execute the plan task by task in the order you wrote it, and keep the user \
posted with TodoWrite. If reality contradicts the plan (a file is not where you expected), say \
so instead of improvising silently.";

/// `PetGrowth` / `PetPersonaSuggest` 的**前置判据**（不碰桥，故可单测）：通过则返回要写的内容。
///
/// 三关（任一不过即拒，**不写任何东西**）：
///   ① **仅桌宠轮**（`tctx.memory_scope == Pet`）—— 非桌宠轮调用一律拒；
///   ② 写类档位（只读 / 计划相位）直接拒（与 `Remember` 同源 `write_blocked`）；
///   ③ `PetGrowth` **每轮 ≤ 1 条**（`PET_GROWTH_USED_THIS_TURN`）；内容非空。
pub(crate) fn pet_self_write_gate<'a>(
    tctx: &tools::Ctx,
    name: &str,
    input: &'a Value,
) -> Result<&'a str, String> {
    if tctx.memory_scope != tools::MemoryScope::Pet {
        return Err(format!(
            "{name} is only available during a desktop-pet turn (the user message must carry \
             source=\"pet\"); it does not apply to normal chat."
        ));
    }
    if let Some(why) = tools::write_blocked(tctx, name) {
        return Err(why);
    }
    let content = input.get("content").and_then(Value::as_str).unwrap_or("").trim();
    if content.is_empty() {
        return Err("缺少 content 参数：要记的内容不能为空".into());
    }
    if name == "PetGrowth" && PET_GROWTH_USED_THIS_TURN.swap(true, Ordering::Relaxed) {
        return Err("每轮最多追加一条成长笔记（本轮已追加过一条）。".into());
    }
    Ok(content)
}

/// M11：`ToolGateway` 的 MCP 懒加载分发。
///
/// 顶层 `tools` 数组里没有任何 `mcp__*` —— 模型先 `help`（`tool="mcp"` 看紧凑目录，
/// 或 `tool="mcp:<name>"` 取完整 schema），再 `call`。所有结果都落在 tool_result，
/// 固定前缀逐字节不变（P-CLEAN-1）。
pub(crate) fn gateway_mcp(
    tctx: &tools::Ctx,
    mcp_bridge: Option<&mut mcp::McpSet>,
    op: &str,
    tool: &str,
    input: &Value,
) -> Result<String, String> {
    let target = tool.trim();
    let listing = target.eq_ignore_ascii_case("mcp")
        || target == mcp::GATEWAY_PREFIX
        || target == "*";
    let Some(bridge) = mcp_bridge else {
        if listing && op == "help" {
            return Ok("No external MCP tool is configured in this session.".into());
        }
        return Err("MCP bridge is not connected, cannot reach external tools".into());
    };
    match op {
        "help" => bridge.gateway_help(target).ok_or_else(|| {
            format!(
                "Unknown MCP tool: {target}. Call ToolGateway(op=\"help\", tool=\"mcp\") to see \
                 the compact catalog, then retry with tool=\"mcp:<name>\"."
            )
        }),
        "call" => {
            if listing {
                return Err(
                    "ToolGateway(op=\"call\") needs a concrete MCP tool name; call \
                     op=\"help\", tool=\"mcp\" to list them."
                        .into(),
                );
            }
            // 写类档位判据（只读档 / 计划相位）：MCP 工具同样不许动手。
            if let Some(why) = tools::write_blocked(tctx, "MCP tools") {
                return Err(why);
            }
            let args = match input.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(map)) => Value::Object(map.clone()),
                Some(_) => return Err("ToolGateway \"args\" must be a JSON object".into()),
            };
            bridge.gateway_call(target, &args)
        }
        other => Err(format!(
            "Unknown ToolGateway op \"{other}\"; expected \"search\", \"help\" or \"call\"."
        )),
    }
}

pub(crate) fn dispatch_tool(
    tctx: &tools::Ctx,
    mcp_bridge: Option<&mut mcp::McpSet>,
    skill_list: &[skills::Skill],
    name: &str,
    input: &Value,
) -> Result<String, String> {
    // 结果**不在这里**截断 —— 单条输出预算统一由 run_tool 的
    // `tools::apply_budget` 收口（那里才知道工具名，超长要落盘）。

    // `CronCreate` 的**执行前硬闸**（2026-10-17 阶段 1）：即使用户加了
    // `--dangerously-skip-permissions`（= `UnattendedAllow`），也不得静默放行。
    // 它持续产生 API 调用并写持久化定义，用户已裁定「所有运行模式都强制弹卡」；
    // 单发 / 跳过审批的路径没有回包通道，因此只能**明确拒绝**（不是静默挂起）。
    // 常驻 stdio 路径（`Stdio`）的审批在前面的 `needs_approval_with` 已发出请求，
    // 走到这里说明用户已在卡上允许（或 hook allow，但 `hook_allow_needs_card` 对
    // CronCreate 恒为 true，故 hook 也翻不过去）。
    if name == "CronCreate" && approval_policy() != ApprovalPolicy::Stdio {
        return Err(
            "CronCreate requires an interactive approval card: it creates a recurring, \
             cost-producing task. It cannot be created from --print / \
             --dangerously-skip-permissions runs; ask the user to create it from an \
             interactive session instead."
                .into(),
        );
    }
    // `TaskEnqueue`（2026-10-22，S2 通用任务队列）：同一条硬闸 —— 单发 / skip-permissions
    // 没有回包通道，后台长任务必须由交互会话里的一次明确批准来创建。
    if name == "TaskEnqueue" && approval_policy() != ApprovalPolicy::Stdio {
        return Err(
            "TaskEnqueue requires an interactive approval card: it queues cost-producing \
             background work. It cannot be created from --print / \
             --dangerously-skip-permissions runs; ask the user to enqueue it from an \
             interactive session instead."
                .into(),
        );
    }
    // `SetWorkspace`（2026-12-01）：切换工作区必须让用户在卡上确认。`--print` /
    // `--dangerously-skip-permissions` 没有回包通道；即使后者会「放行一切」，也不该
    // 静默改工作区边界 —— 明确拒绝，让交互会话来做。
    if name == "SetWorkspace" && approval_policy() != ApprovalPolicy::Stdio {
        return Err(
            "SetWorkspace requires an interactive approval card: it changes the workspace \
             boundary. It cannot be used from --print / --dangerously-skip-permissions runs; \
             ask the user to switch the workspace from an interactive session instead."
                .into(),
        );
    }

    // 计划相位的入口（A7）：只置标志 + 通知前端，**没有本机副作用**，因此免审批。
    // 幂等（模型重复调用无妨）：置真就是「置真」，没有计数要维护。
    if name == "EnterPlanMode" {
        tctx.plan_phase.store(true, Ordering::Relaxed);
        emit(json!({
            "type": "system",
            "subtype": "plan_mode",
            "state": "on",
            "reason": input.get("reason").and_then(Value::as_str).unwrap_or("").trim(),
        }));
        return Ok(PLAN_MODE_ON_NOTE.into());
    }
    // 计划相位的出口（A7）：走到这里说明审批卡已经**批准**过（被拒的调用根本到不了
    // 这一层 —— `run_one_tool` 的 `denied` 早退把它变成了 is_error 的 tool_result）。
    if name == "ExitPlanMode" {
        // 只读档下**退出计划模式没有意义**：写类工具被用户档位永久拒绝，批准了计划也
        // 只读档下**退出计划模式没有意义**：写类工具被用户档位永久拒绝，批准了计划也
        // 执行不了 —— 说「批准后就能写」是把模型引到一个永远失败的动作上。
        if tctx.read_only {
            return Err(
                "ExitPlanMode is disabled in read-only (plan) mode — the user's security profile \
                 forbids writes, so approving a plan could not enable anything. Put the plan in \
                 your reply as text instead; to have it executed the user must switch the profile \
                 to \"project\" in Lunac settings."
                    .into(),
            );
        }
        tctx.plan_phase.store(false, Ordering::Relaxed);
        emit(json!({ "type": "system", "subtype": "plan_mode", "state": "off" }));
        // §待办 3-28.3：前端可以在批准前逐条改计。—。改过的计划经审批回包。
        // `updatedInput`（`{plan, edited: true}`）覆盖到这里。*它就是用户批准的那一。*。
        // 不把它交回模型，用户删掉的步骤照样会被执行，那张卡等于装饰。
        let edited_plan = input.get("plan").and_then(Value::as_str).unwrap_or("").trim();
        if input.get("edited").and_then(Value::as_bool) == Some(true) && !edited_plan.is_empty() {
            return Ok(format!(
                "{PLAN_MODE_OFF_NOTE}\n\nThe user edited this plan before approving it. Treat \
        this list as the authoritative tasks — do not run anything the user removed:\n\
                 {edited_plan}"
            ));
        }
        return Ok(PLAN_MODE_OFF_NOTE.into());
    }
    if name == "Skill" {
        return skills::run(skill_list, input);
    }
    // 往期会话检索（A2）：走 MCP 桥的**自定义方法**，因此要在 `is_mcp` 分支之前处理
    // （它不带 `mcp__` 前缀，也不会被 `needs_approval` 判成需审批）。
    if name == "SessionSearch" {
        return session_search(mcp_bridge, input);
    }
    // 长期记忆的只读检索（§待办 3-9 B 项）：同样走桥的自定义方法（`lunac/memory_read`），
    // 因此也要在 `is_mcp` 之前处理。**失败回空结果而不是硬错误**（桥不可用 / 记忆为空 /
    // 无匹配都带 reason）—— 与 `SessionSearch` 的「没桥就如实报错」不同，检索是锦上添花，
    // 不该为一条查不到的记忆把工具结果标成 is_error。
    if name == "MemorySearch" {
        return Ok(memory_search(mcp_bridge, input));
    }
    // 资源库来源（A5，2026-10-18）：读 / 写各走桥；校验 / 诊断是本地（读文件 + 一次请求）。
    // 与 MemorySearch 同一条纪律 —— 必须在 `needs_bridge` 之前处理（它们不带 `mcp__` 前缀）。
    if name == "ResourceHubSearch" {
        let Some(bridge) = mcp_bridge else {
            return Err(format!("MCP bridge is not connected, cannot call {name}"));
        };
        let raw = bridge.resource_hub_sources()?;
        return Ok(resource_hub_tools::filter_sources(&raw, input));
    }
    if name == "SourceValidate" {
        let path = input
            .get("file_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if path.is_empty() {
            return Err("缺少 file_path 参数".into());
        }
        return resource_hub_tools::validate_file(tctx, path).map(|v| v.to_string());
    }
    if name == "SourceDiagnose" {
        return resource_hub_tools::diagnose(tctx, input).map(|v| v.to_string());
    }
    // A7 对话入口（2026-10-27）：纯数据，不联网、不开窗、不写盘 ⇒ 只读档 / 单发都能用。
    // 真正的开窗由前端点结果卡时走宿主 `open_plugin_window`（工具不替用户弹窗）。
    if name == "ResourceHubOpen" {
        return resource_hub_tools::open_request(input);
    }
    if name == "SourceInstall" {
        // 写类：只读档 / 计划相位直接拒（这条早退绕过了 `tools::run` 的统一拦截）。
        if let Some(why) = tools::write_blocked(tctx, "SourceInstall") {
            return Err(why);
        }
        let path = input
            .get("file_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if path.is_empty() {
            return Err("缺少 file_path 参数".into());
        }
        let source = resource_hub_tools::read_source_file(tctx, path)?;
        let report = resource_hub_tools::validate_source(&source);
        if !report.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            return Err(format!("来源校验未通过，未安装：{report}"));
        }
        let Some(bridge) = mcp_bridge else {
            return Err(format!("MCP bridge is not connected, cannot call {name}"));
        };
        let force = input
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return bridge.resource_hub_install(&source, force);
    }
    // 走桥的工具（A3/A4）：同样走自定义方法 / 标准方法，所以也要在 `is_mcp` 之前处理。
    // **读类在 plan（只读）档放行** —— 与 `SessionSearch` 同理：只读本机自己的数据
    // （用户的工具定义文件），不是「动手工具」；**写类的 `Remember` 则必须自己拒**
    // （见下面的分支：这条早退绕过了 `tools::run` 的只读拦截）。
    // `Remember` 单独前置兜底：有宿主 MCP 桥优先走桥（保持 `lunac/memory_write` 完整校验与页管理）；
    // 没桥（或桥断连）但 `LUNAC_MEMORY_DIR` 可用时直接落盘到该目录，彻底避免「Remember 未注册 / 桥未连接导致记忆写不进」。
    if name == "Remember" && mcp_bridge.is_none() {
        if let Some(why) = tools::write_blocked(tctx, "Remember") {
            return Err(why);
        }
        let content = input
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if content.is_empty() {
            return Err("缺少 content 参数：要记的内容不能为空".into());
        }
        let Some(dir) = std::env::var_os("LUNAC_MEMORY_DIR").map(std::path::PathBuf::from) else {
            return Err("MCP bridge is not connected and LUNAC_MEMORY_DIR is unset".into());
        };
        let replace = input.get("replace").and_then(Value::as_bool).unwrap_or(false);
        let page = input
            .get("page")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let target = if let Some(page_name) = page {
            let safe: String = page_name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            let pages_dir = dir.join("pages");
            let _ = std::fs::create_dir_all(&pages_dir);
            pages_dir.join(format!("{}.md", if safe.is_empty() { "notes" } else { &safe }))
        } else {
            let _ = std::fs::create_dir_all(&dir);
            match tctx.memory_scope {
                tools::MemoryScope::Global => dir.join("MEMORY.md"),
                tools::MemoryScope::Pet => dir.join("pet-memory.md"),
            }
        };
        let scope_tag = tctx.memory_scope.as_str();
        let bullet = if content.starts_with("- ") {
            content.to_string()
        } else {
            format!("- [{scope_tag}] {content}")
        };
        if replace {
            std::fs::write(&target, format!("{bullet}\n"))
                .map_err(|e| format!("写入长期记忆失败：{e}"))?;
        } else {
            let mut existing = std::fs::read_to_string(&target).unwrap_or_default();
            if !existing.is_empty() && !existing.ends_with('\n') {
                existing.push('\n');
            }
            existing.push_str(&bullet);
            existing.push('\n');
            std::fs::write(&target, existing).map_err(|e| format!("追加长期记忆失败：{e}"))?;
        }
        return Ok(format!("Saved to long-term memory ({}).", target.display()));
    }
    if tools::needs_bridge(name) {
        let Some(bridge) = mcp_bridge else {
            return Err(format!("MCP bridge is not connected, cannot call {name}"));
        };
        // CMD-071：旧名（`*Tool`）在这里归一化成规范名；别名只用于兼容，
        // 工具表与事件里始终只有规范名。
        let name = tools::canonical_bridge_tool(name);
        return match name {
            "ListMcpResources" => bridge.list_resources(),
            "ReadMcpResource" => {
                let uri = input
                    .get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if uri.is_empty() {
                    Err("缺少 uri 参数：先调 ListMcpResources 拿一个 uri".into())
                } else {
                    bridge.read_resource(uri)
                }
            }
            // prompts 读侧（A13）：与 resources 读侧同型 —— 只读本机自己的
            // 提示词模板（`<exe 根>\prompts\*.md`）。
            "ListMcpPrompts" => bridge.list_prompts(),
            "GetMcpPrompt" => {
                let prompt_name = input
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if prompt_name.is_empty() {
                    Err("缺少 name 参数：先调 ListMcpPrompts 拿一个 prompt 名".into())
                } else {
                    let args = input.get("arguments").cloned().unwrap_or(json!({}));
                    bridge.get_prompt(&prompt_name, &args)
                }
            }
            // 长期记忆的写入侧（A4）。**写类判据必须在这里补一次** —— 它是写操作，
            // 但上面那条 `needs_bridge` 早退把 `tools::run` 里的拦截绕过去了，
            // 不在这一层补，只读档 / 计划相位就能改长期记忆（2026-09-20 A7 起共用
            // `tools::write_blocked`，两档的措辞自动分开）。
            // **写哪一份由本轮作用域决定**（`tctx.memory_scope`，桌宠轮 = 桌宠私有）。
            "Remember" => {
                if let Some(why) = tools::write_blocked(tctx, "Remember") {
                    Err(why)
                } else {
                    let content = input
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if content.is_empty() {
                        Err("缺少 content 参数：要记的内容不能为空".into())
                    } else {
                        let replace = input
                            .get("replace")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        // 记忆页（§待办 3-24）：只透传，形状由宿主 `parse_memory_page` 唯一校验
                        // （agent 侧不另抄一份规则，否则两处判据迟早漂移）。
                        let page = input
                            .get("page")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        bridge.memory_write(
                            content,
                            replace,
                            // 技。fork 里优先写技能命名空间（§待办 3-28.10 ①）。
                            // 写全局会污染主对话每轮都注入的那一份。
                            if tctx.skill_scope.is_some() { "skill" } else { tctx.memory_scope.as_str() },
                            tctx.skill_scope.as_deref(),
                            page,
                        )
                    }
                }
            }
            // 桌宠自我区（2026-10-13 人格地基）：两条都**只追加**、**只在桌宠轮可用**、
            // `PetGrowth` 每轮 ≤ 1 条。三关判据抽在 `pet_self_write_gate`（可单测，不碰桥）。
            // ⚠️ 这里**没有**任何写核心人格的分支 —— 建议只能进建议区，合并由用户在界面上做。
            "PetGrowth" | "PetPersonaSuggest" => match pet_self_write_gate(tctx, name, input) {
                Err(why) => Err(why),
                Ok(content) if name == "PetGrowth" => bridge.pet_growth_write(content),
                Ok(content) => bridge.persona_suggestion_write(content),
            },
            // 插件存储 / 工具链（CMD-052B）：两件都只走宿主（数据桶与工具链都在那边）。
            // **写类 action 必须在这里再拦一次** —— 上面那条 `needs_bridge` 早退绕过了
            // `tools::run` 的统一拦截，不在这一层补，只读档 / 计划相位就能写插件存储、
            // 跑插件构建（与 `Remember` 同一条纪律）。只读 action（`list`/`get`/`status`）放行。
            // 回给模型的是宿主已经格式化好的一行 JSON（见宿主 `mcp_bridge.rs` 的 `json_ok`），
            // 这里**不再二次序列化** —— 多包一层只会多一遍转义。
            // 桌宠模型数据（CMD-061）：与上面两组同一个拦法 —— 四个只读 action 放行，
            // 六个写 action 走 `write_blocked`（只读档 / 计划相位直接拒）。
            "PluginStorage" | "PluginToolchain" | "PetModelConfig" => {
                let blocked = if tools::plugin_action_writes(name, input) {
                    tools::write_blocked(tctx, name)
                } else {
                    None
                };
                match blocked {
                    Some(why) => Err(why),
                    None if name == "PluginStorage" => bridge.plugin_storage(input),
                    None if name == "PluginToolchain" => bridge.plugin_toolchain(input),
                    None => bridge.pet_model_data(input.clone()),
                }
            }
            // 显式兜底（**不要**写成 `_ => read_resource`）：`BRIDGE_TOOLS` 里新加一件却忘了
            // 在这里接线时，宁可回一句「实现缺失」，也不要静默地按 read_resource 去执行。
            other => Err(format!(
                "{other} 的桥实现缺失：tools::BRIDGE_TOOLS 与 dispatch_tool 不同步"
            )),
        };
    }
    // SendUserFile / PushNotification（A13，2026-10-11）：效果全在**前端**（一张文件卡 /
    // 一条桌面通知）。`tools.rs` 是纯实现层、拿不到 `emit`，所以结构化载荷在这里发成
    // `system` 事件，前端 `main.ts` 据此落卡 / 弹通知 —— 与 `PetControl` 同型。
    // 两件都免审批（判据见 `tools::needs_approval`），在只读档 / 计划相位下也放行。
    if name == "SendUserFile" {
        let (text, payload) = tools::send_user_file(tctx, input)?;
        emit(json!({ "type": "system", "subtype": "user_file", "file": payload }));
        return Ok(text);
    }
    if name == "PushNotification" {
        let (text, payload) = tools::push_notification(input)?;
        emit(json!({ "type": "system", "subtype": "push_notification", "notification": payload }));
        return Ok(text);
    }
    // Preview（预览窗标签。026-11-14）：。SendUserFile 同型 —。效果全在前端。
    // `tools.rs` 拿不。`emit`，所以这里补一。`system/preview_open`。
    // v2 聊天面板据此把标签放进预览窗队列；v1 前端不认识这。subtype，会忽略（不影响回答）。
    if name == "Preview" {
        let text = tools::preview_tab(input)?;
        emit(json!({ "type": "system", "subtype": "preview_open", "tab": input }));
        return Ok(text);
    }
    // CMD-064：落盘类工具（Write / Edit / ApplyPatch / NotebookEdit）不再特殊包装 ——
    // 原先会在第一次写入前偷偷发 `preview_open(kind: "workspace")` 抢焦点、并把整份
    // 文件复制进 `artifacts-<ms>/`（失败的编辑也会复制），回包还带「沙箱预览区」这类
    // 被明令禁止的措辞。现在它们与其它工具一样只走 `tools::run`，产出物由模型自己用
    // `Preview` 显式送入预览窗。
    // ComputerUse（CMD-041，2026-12-30）：首次为某个会话落地（`start`，或该会话的第一次
    // 调用）时，自动让预览窗切到那条后台标签 —— 用户不必先手动打开就能看见它在做什么，
    // 也才有地方「接管」。判据在 `computer_use::preview_hint`（那里能看到会话登记表）。
    // 只在**动作真正要跑**时才算 hint：审批被拒的调用走不到这里。
    let cu_preview = if name == "ComputerUse" {
        let (opens, id) = computer_use::preview_hint(input);
        if opens {
            emit(json!({
                "type": "system",
                "subtype": "preview_open",
                "tab": {
                    "title": format!("后台任务 · {id}"),
                    "kind": "computer",
                    "target": id,
                }
            }));
        }
        true
    } else {
        false
    };
    let _ = cu_preview;
    // SetWorkspace（2026-12-01）：工具只改 `Ctx.workspace`，预览窗/宿主需要知道结果。
    // 事件在**工具成功后**才发（审批被拒 / 路径不存在都不会走到这里）。
    if name == "SetWorkspace" {
        let text = tools::run(tctx, name, input)?;
        let path = tctx
            .workspace
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        if !path.is_empty() {
            emit(json!({
                "type": "system",
                "subtype": "workspace_changed",
                "path": path,
            }));
        }
        return Ok(text);
    }
    // M11：冻结前缀下的外部 MCP 工具入口。必须在 `tools::run` 之前接住 ——
    // `tools::run` 的 ToolGateway 只认识内置注册表，拿不到 MCP 桥。
    if name == "ToolGateway" {
        let op = input
            .get("op")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        // Slice U1-B：`op="search"` 同时检索内置延迟工具 + MCP 目录。
        if op == "search" {
            let catalog: Vec<(String, String)> = mcp_bridge
                .as_ref()
                .map(|b| {
                    mcp::McpCatalog::from_set(b)
                        .entries()
                        .iter()
                        .map(|e| (e.gateway_name.clone(), e.description.clone()))
                        .collect()
                })
                .unwrap_or_default();
            return Ok(tools::tool_gateway_search(input, &catalog));
        }
        let tool = input
            .get("tool")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let mcp_target = tool.starts_with(mcp::GATEWAY_PREFIX)
            || tool.eq_ignore_ascii_case("mcp")
            || tool == "*";
        if mcp_target {
            return gateway_mcp(tctx, mcp_bridge, op, tool, input);
        }
    }
    // `StickerSearch`（Batch 21）：只在**桌宠槽**可用 —— 判据与条件注册同源
    // （`pet_slot_enabled`）。注册侧已经收口，这一道是分发侧的兜底：`tools::run`
    // 对任何名字都放手，没有这一条，未注册的工具照样能被模型调起来。
    if name == "StickerSearch" && !pet_slot_enabled() {
        return Err(
            "StickerSearch is only available in the desktop-pet chat slot; it does not apply to \
             normal chat."
                .into(),
        );
    }
    if !mcp::is_mcp(name) {
        return tools::run(tctx, name, input);
    }
    // 写类档位判据（只读档 / 计划相位）：MCP 工具同样不许动手。
    // 判据与内置写类共用一处（`tools::write_blocked`），措辞自动分档。
    if let Some(why) = tools::write_blocked(tctx, "MCP tools") {
        return Err(why);
    }
    let Some(bridge) = mcp_bridge else {
        return Err(format!("MCP bridge is not connected, cannot call {name}"));
    };
    bridge.call(name, input)
}

/// `ComputerUse` 的帧路径是否**严格**落在 `<temp>/lunac-cu/` 之内（CMD-041）。
///
/// 为什么要 canonicalize：`screenshot` 返回的路径会进 `load_image_block`，
/// 那一步会真的读磁盘。若不校验，一个被污染的页面标题 / URL 就能让工具回一个
/// `<别的路径>` 的哨兵（`latest.json` 里 `framePath` 也来自同一个会话目录，
/// 但这条链路上有页面可控的字符串），把用户任何一张图灌进模型上下文。
/// canonicalize 之后再比：`..`、符号链接、8.3 短名都会被解析成真实路径，
/// 词法前缀比较才是可信的。
pub(crate) fn cu_frame_allowed(path: &Path) -> bool {
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    let Ok(root) = computer_use::session_root().canonicalize() else {
        return false;
    };
    computer_use::strictly_inside(&real, &root)
}

/// 组装回灌给模型的 `tool_result` 块。顺序必须与 `tool_use` 原顺序一致
/// （并行只改变执行时机，不改变回灌顺序）。
/// **Read 读到图片时**（2026-10-05，用户要求）：`tools::read` 会在文本最前面放
/// `tools::IMAGE_SENTINEL` + 绝对路径，这里把它换成**真正的 image 块** —— 视觉模型据此
/// 直接「看」到图，而不是读一串被 UTF-8 解坏的二进制。建块失败（超限 / 其实不是图片）
/// 就退回纯文本，绝不把 tool_result 弄空。
///
/// CMD-028 P1-27：**只有 `Read` 与 `ComputerUse` 的结果允许被升级成 image 块**
/// （`tool` 参数）。
/// 为什么必须钉死来源：哨兵是一个**普通字符串前缀**，任何能把任意文本塞进 tool_result
/// 的工具（`Bash` 的 stdout、`WebFetch` 的正文、MCP 工具的返回）都能伪造它。
/// 一旦伪造成功，模型会绕过 `guard_read` 收到一张它读不到的磁盘上的图 —— 而 `Read`
/// 自己那条路是要过读类闸（`deny_read_dirs` / 工作区锁）的。伪造的哨兵在这里**原样
/// 当文本**交回去，绝不落到 `load_image_block`。
///
/// CMD-041：`ComputerUse` 的 `screenshot` 也发这个哨兵（它就活在我们的临时目录里），
/// 但路径必须**严格落在 `<temp>/lunac-cu/` 之内** —— 否则一个被污染的页面标题就能让
/// 它把任意本地文件当图片灌进上下文（见 `cu_frame_allowed`）。
pub(crate) fn tool_result_block(tool: &str, id: &str, text: String, is_error: bool) -> Value {
    let image_sentinel_ok = matches!(tool, "Read" | "ComputerUse");
    if !is_error && image_sentinel_ok {
        if let Some(rest) = text.strip_prefix(tools::IMAGE_SENTINEL) {
            if let Some((path_line, note)) = rest.split_once('\n') {
                let path = path_line.trim();
                if tool == "ComputerUse" && !cu_frame_allowed(Path::new(path)) {
                    // 不升级、也不报错：原样当文本交回去，模型能看到路径但拿不到图。
                    return json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": text,
                    });
                }
                let blk =
                    json!({ "type": "image", "source": { "type": "file", "path": path } });
                return match load_image_block(&blk) {
                    Ok(image) => json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": [
                            { "type": "text", "text": note.trim() },
                            image,
                        ],
                    }),
                    Err(_) => json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": note.trim(),
                    }),
                };
            }
        }
    }
    let mut blk = json!({ "type": "tool_result", "tool_use_id": id, "content": text });
    if is_error {
        blk["is_error"] = json!(true);
    }
    blk
}

/// CMD-100：一次 `Read` 目标文件的 `(cache key, mtime_ms, len)`。
///
/// 解析路径与 `Read` 工具同源（[`tools::resolve_read_path`]，含越界/读类闸）；
/// 任何一步失败都返回 `None`，调用方按「没有指纹」处理（绝不因去重改变工具的报错）。
pub(crate) fn read_file_fingerprint(tctx: &tools::Ctx, input: &Value) -> Option<(String, u128, u64)> {
    let key = harness::read_cache_key(input)?;
    let path = input.get("file_path").and_then(Value::as_str)?;
    let resolved = tools::resolve_read_path(tctx, path).ok()?;
    let meta = std::fs::metadata(&resolved).ok()?;
    let mtime_ms = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some((key, mtime_ms, meta.len()))
}

/// Batch 5：把本回合写过的文件记进 `turn_modified_files`（去重）。
///
/// 路径一律换成**相对 `cwd` 的归一化形式**（`/` 分隔）—— 跨层自查按
/// `app-electron/src/renderer/` 这类相对前缀判定，绝对路径 / 反斜杠会全部漏判。
pub(crate) fn record_turn_modified(seen: &mut Vec<PathBuf>, cwd: &Path, raw: &str) {
    let abs = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        cwd.join(raw)
    };
    // 归一化：去掉 `.` / `..` 段（`canonicalize` 对尚未落盘的文件会失败，故手算）。
    let rel = abs.strip_prefix(cwd).map(|r| r.to_path_buf()).unwrap_or(abs);
    let normalized = rel
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect::<PathBuf>();
    if !normalized.as_os_str().is_empty() && !seen.contains(&normalized) {
        seen.push(normalized);
    }
}

