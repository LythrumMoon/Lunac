// core-agent/src/tools/policy.rs
//
// 从 core-agent/src/tools.rs 原样切出（阶段 1 · D2，纯机械搬运，零行为变更）：
// 工具开关（代码符号）、`ToolGateway` 分发、审批 / 只读 / 并行判据、`run` 分发内核与
// `summarize_args`。

use super::*;
use serde_json::{json, Value};

// ── 工具定义（Anthropic Messages API 的 tools schema）─────────────

/// M2 代码符号工具的总开关（`LUNAC_CODE_SYMBOLS`，默认 **on**）。
///
/// `off` / `0` / `false` / `no` 时 **不注册** `CodeOutline` / `FindSymbol` /
/// `ReadSymbol` 三件工具，便于在同一份二进制上跑干净的 A/B 实验。
/// 其余值（含未设置、空串、拼写错误）一律按 on 处理 —— 与 `ToolProfile` 的
/// fail-open 约定一致：配置写错不应该悄悄把能力藏起来。
pub fn code_symbols_on() -> bool {
    code_symbols_flag(std::env::var("LUNAC_CODE_SYMBOLS").ok().as_deref())
}

pub(crate) fn code_symbols_flag(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("off") | Some("0") | Some("false") | Some("no")
    )
}


pub(crate) fn tool_gateway(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let op = input
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    // Slice U1-B：`op="search"` —— 按关键词找延迟工具，不需要 `tool` 名。
    // 内置注册表全量传入（不是顶层 `tools`），MCP 目录由 `tool_dispatch` 追加。
    if op == "search" {
        return Ok(tool_gateway_search(input, &[]));
    }
    let tool = input
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if tool.is_empty() {
        return Err("ToolGateway requires a non-empty \"tool\" name".into());
    }
    match op {
        "help" => tool_gateway_help(tool).ok_or_else(|| {
            format!(
                "Unknown tool: {tool}. Call ToolGateway(op=\"help\", tool=\"<Name>\") with a \
                 name from the built-in tool registry."
            )
        }),
        "call" => {
            if tool.eq_ignore_ascii_case("ToolGateway") {
                return Err(
                    "ToolGateway cannot call itself: recursive gateway calls are rejected.".into(),
                );
            }
            let args = match input.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(map)) => Value::Object(map.clone()),
                Some(_) => return Err("ToolGateway \"args\" must be a JSON object".into()),
            };
            // 关键：直接落到统一分发内核。R4 预检 / permissions.json / OS 沙箱
            // 在 `run` 入口对目标工具再跑一遍，与直接调用完全同源。
            run(ctx, tool, &args)
        }
        other => Err(format!(
            "Unknown ToolGateway op \"{other}\"; expected \"search\", \"help\" or \"call\"."
        )),
    }
}

/// `ToolGateway(op="search", query="…")` 的收口：在内置注册表（+ 调用方给的 MCP 目录）
/// 里检索延迟工具。**绝不触碰顶层 `tools` 数组**。
pub fn tool_gateway_search(input: &Value, mcp_catalog: &[(String, String)]) -> String {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if query.is_empty() {
        return "ToolGateway(op=\"search\") requires a non-empty \"query\" (a tool name, a \
                purpose, or a Chinese/English alias such as 截图 / browser / cron / terminal)."
            .to_string();
    }
    let defs_all = defs(&[]);
    crate::gateway_search::search_text(
        query,
        &defs_all,
        mcp_catalog,
        crate::gateway_search::parse_limit(input),
    )
}


/// 这三件桥工具的 action 是不是**只读**（`PluginStorage` 的 `list` / `get`、
/// `PluginToolchain` 的 `status`、`PetModelConfig` 的四个 `list_*` / `get_aliases`）。
///
/// 为什么必须逐 action 判：同一件工具的两类 action 副作用完全不同 —— `list` 只是读一份
/// 本机 JSON（与 `Read` 同级，白弹一张卡只会磨掉用户对卡的注意力），而 `build` 会在用户
/// 机器上跑插件声明的构建命令。判不出来的一律按写类算（缺 action / 未知 action ⇒ false）：
/// 宁可多问一次，也不能让「猜错」变成静默放行。
pub fn plugin_read_only_action(name: &str, input: &Value) -> bool {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    match name {
        "PluginStorage" => matches!(action, "list" | "get"),
        "PluginToolchain" => action == "status",
        "PetModelConfig" => matches!(
            action,
            "get_aliases" | "list_motions" | "list_motion_chains" | "list_chains"
        ),
        _ => false,
    }
}

/// 这三件桥工具在当前 action 下要不要按**写类**拦（只读档 / 计划相位直接拒）。
///
/// 与 [`plugin_read_only_action`] 严格互补，但**只对这三个工具名成立** —— 别的工具名一律
/// `false`（它们走 `tools::run` 里那条统一拦截，这里不重复判）。
pub fn plugin_action_writes(name: &str, input: &Value) -> bool {
    matches!(name, "PluginStorage" | "PluginToolchain" | "PetModelConfig")
        && !plugin_read_only_action(name, input)
}

/// `DesktopUi`（CMD-093）当前 action 是否**只读**。
///
/// `list_windows` / `inspect_controls` / `snapshot` 只枚举窗口树、与 `Read` 同级 ⇒
/// 自动放行；`focus_window` 会抢前台（可逆写）⇒ 走名字级审批。判据的真源在
/// [`crate::uia_hand::action_effect`]，这里只做「是不是 DesktopUi」的窄化，避免
/// 工具层与动作层各抄一张 action 表。缺 action / 未知 action ⇒ false（从严）。
pub fn desktop_ui_read_only_action(name: &str, input: &Value) -> bool {
    if name != "DesktopUi" {
        return false;
    }
    let action = input.get("action").and_then(Value::as_str).unwrap_or("");
    crate::uia_hand::action_effect(action).is_read_only()
}

/// 是否需要先过用户审批（P2 的 `can_use_tool`）。
///
/// 只读四件（`Read`/`Glob`/`Grep`/`WebFetch`）里的前三件不需要 —— 工作区锁
/// 已是硬边界；`WebFetch` 不算，它是**唯一会把数据发往外部**的内置工具，
/// 由前端 `classifyRequest()` 决定「白名单自动放行」还是「弹卡片」。
/// 写类四件（`Write`/`Edit`/`Cmd`/`PowerShell`）一律先问 —— 前端会自行处理
/// 「白名单 / 内置安全前缀自动放行」与「危险命令只给手动确认」，所以 agent
/// 侧不做二次判断，问就完了。
/// `AskUserQuestion` 也必须问：**交互本身就是它的功能**（答案经审批卡的
/// `updatedInput` 回传，不问就拿不到答案）。
/// `TodoWrite` **不问**：它只改前端那块待办面板，不碰本机任何东西。
/// `PetControl` **不问**（2026-10-10）：它只让桌宠形象动一下（前端收到 `tool_use` 后广播给
/// 桌宠窗），agent 侧无任何本机副作用 —— 与 `TodoWrite` 同一条判据。
/// 走桥的只读工具（`SessionSearch` / `MemorySearch` / resources 读侧 / prompts 读侧）**也不问**
/// —— 它们只读本机自己的数据（会话库 / 长期记忆 / 用户写的工具定义与提示词模板），
/// 与 `Read`/`Grep` 同级；**不构成先例**：判据仍是「执行会不会改变本机或把数据带出」。
///
/// `plan` 档下的例外见 [`gated_in_read_only`]。
pub fn needs_approval(name: &str) -> bool {
    matches!(
        name,
        "Write"
            | "Edit"
            // `NotebookEdit`（2026-10-11）**要问**：它是写类 —— 改的是磁盘上的 `.ipynb`。
            // 与 `Edit` 同一条判据。
            | "NotebookEdit"
            | "Cmd"
            | "PowerShell"
            | "WebSearch"
            | "WebFetch"
            // `WebBrowser`（2026-10-23）**要问**：与 `WebFetch` 同判据 —— 它是**外部数据出口**
            // （浏览器会把 URL / 页面里的凭据带出去），只是把「取页面」换成了「跑 JS 再取」。
            | "WebBrowser"
            | "AskUserQuestion"
            // `Remember` **要问**：它写的是**跨会话长期记忆**，而记忆会在用户没看见的
            // 时候被注入以后的每一次对话 —— 副作用比「改一个文件」更持久。
            // 问不代表每次都弹卡：前端按运行方式决定（自动档静默放行），复盘 fork 的
            // 写入也走同一条路（见 main.rs 的 `run_review_fork`）。
            | "Remember"
            // ⚠️ `PetGrowth` / `PetPersonaSuggest`（S1b 桌宠人格自举分流）**刻意不在这里**：
            //   · `PetGrowth` 已在 `tool_dispatch.rs` 的 `pet_self_write_gate` 里被严格限定
            //     只在 `slot == "pet"` 生效、每轮 <= 1 条；无审批弹窗的桌宠对话流里，审批闸
            //     会把这条自举路径直接卡死。
            //   · `PetPersonaSuggest` 只写一条「建议」、不改任何会被注入的内容 —— 建议要用户
            //     之后亲手「接受 → 合并」才生效（合并那道门仍要人裁决），判据：**只写建议
            //     ≠ 直接改人格**。
            // `Agent` **要问**：它自己不直接碰本机，但它派生的是一个**能写文件、能跑命令**
            // 的子代理 —— 「派一个代理出去干活」这个决定本身值得确认。
            // 子代理内部的每次写操作**仍会各自再走一次审批**（见 `run_subagent`），
            // 所以这不是「一次批准、后面全放行」。
            | "Agent"
            // `ExitPlanMode` **要问**（2026-09-20 A7）：**这张卡就是它的产品** ——
            // 用户必须在卡上读到整份计划再裁决（允许 = 解除计划相位、放行写类；
            // 拒绝 = 留在计划相位继续改）。它**没有任何本机副作用**，走审批通道与
            // `Skill` fork 同型：**为的是那个「允许 / 拒绝」的裁决点，不是因为有危害**。
            | "ExitPlanMode"
            // `ImageGen`（A13，2026-10-03）**要问**：① 它把 prompt 与参考图发往外部服务
            // （与 `WebFetch` 同类的外部数据出口），② 它写本机文件，③ **按张计费** ——
            // 花的是用户的钱，更该在花之前让用户看见。
            | "ImageGen"
            // `EnterWorktree` / `ExitWorktree`（A13，2026-10-11）**要问**：它们的语义是
            // 「改仓库状态」—— 前者建一个 git worktree + 一条新分支、并把有效工作目录切过去；
            // 后者把有效工作目录切回来。都视作**写类**（与 `Write` / `Edit` 同级判据），
            // 只读档 / 计划相位下由 [`write_blocked`] 直接拒（见 `run()`），不进
            // [`gated_in_read_only`]（只读档该拒、而不是「问了再做」）。
            | "EnterWorktree"
            | "ExitWorktree"
            // `SetWorkspace`（2026-12-01）：切换 agent 的有效工作目录 + 预览根。
            // 它不写磁盘，但会改变后续所有路径的边界，必须让用户在卡上明确同意。
            | "SetWorkspace"
            // `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）**要问**：它是**写类** ——
            // 在磁盘上生成一张新 PNG。判据与 `Write` 完全相同（那正是它做的事，只是内容
            // 由 GDI+ 画出来），只读档 / 计划相位下由 [`write_blocked`] 直接拒。
            // ⚠️ 与它成对的 `ImageMeasure` **刻意不在这里**：那件只读一个本地图片、
            // 纯 CPU 算像素，与 `Read` 同级（与 `SendUserFile` 同一条判据）。
            | "ImageAnnotate"
            // `Screenshot`（§待办 3-28.5，2026-11-16）**要问**：它读的是**用户的屏幕**（隐私），
            // 与 `WebFetch` 同一条判据 —— 数据可能包含聊天窗口 / 密码框 / 其他应用的内容。
            // 与 `ImageMeasure` 的区别：后者只读一个用户明确指定的文件；抓屏是「把眼前的一切拍下来」。
            // 产物只落系统临时目录，不写工作区 ⇒ 不进 `write_blocked`，但要进
            // `gated_in_read_only`（计划相位也会问）。
            | "Screenshot"
            // `CronCreate`（2026-10-17 阶段 1）**必须问**：它持续产生 API 调用（成本副作用）
            // 并写持久化文件；而且用户已裁定「所有运行模式都强制弹卡（不因自动档跳过）」。
            // 单发 / `--dangerously-skip-permissions` 路径另有一道硬拒绝（见 main.rs 的
            // `dispatch_tool`），不靠这里单独兜住。
            // `CronDelete` **刻意不在这里**（免审批）：它只删一条本地定义，幂等；
            // 只读档仍由 `write_blocked` 拒（见 `run()`）。
            | "CronCreate"
            // `TaskEnqueue`（2026-10-22，S2 通用任务队列）：与 CronCreate 同判据 ——
            // 它会让宿主在后台持续花 API 钱，用户必须在卡上明确同意。
            | "TaskEnqueue"
            // 资源库来源（A5，2026-10-18）：
            //   · `SourceInstall` 要问 —— 写持久文件（用户资产），与 `Remember` 同判据；
            //   · `SourceDiagnose` 要问 —— 它向来源站点发一次真实请求（外部数据出口，
            //     与 `WebFetch` 同判据）；
            //   · `SourceValidate` / `ResourceHubSearch` 都是纯本地读，**不问**。
            | "SourceInstall"
            | "SourceDiagnose"
            // `RunScript`（§待办 3-28.15 PTC）**必须问**：它跑的是**模型写的代码**。
            // 绑定表只有只读三件（脚本内部的每一次调用都免审批），但「批准这段脚本」
            // 终究是用户对「一段程序要在我的机器上跑」的裁决 —— 与 `Agent` 同型：
            // 外层这次卡就是唯一的裁决点，卡上带着完整脚本正文。
            | "RunScript"
            // `ApplyPatch`（CMD-040，2026-12-29）**要问**：它一次改多个文件，与 `Write` /
            // `Edit` 同一条判据（写磁盘），只是把「一次一个」换成「一次一批」。
            // 只读档 / 计划相位下由 `write_blocked` 直接拒（见 `apply_patch`），不问。
            | "ApplyPatch"
            // `SandboxExec`（CMD-040，2026-12-29）**要问**：它是**命令类**，与 `Cmd` /
            // `PowerShell` 完全同级判据 —— 沙箱只是把它关的**更紧**，不改变「一条命令要
            // 在用户机器上跑」这件事；卡上照常带 `bash_safety` 的危险命令清单。
            | "SandboxExec"
            // Wave 3 P-TERM-1 持久交互会话：与 `Cmd` / `PowerShell` 同级 ——
            // 起 shell / 往里写命令 / 关会话都是在用户机器上动手，必须让用户看见。
            // `TerminalRead` / `TerminalResize` 只读本地缓冲、不执行命令，免审批。
            | "TerminalStart"
            | "TerminalWrite"
            | "TerminalStop"
            // `ComputerUse`（CMD-041，2026-12-30）**要问**：它起一个**真浏览器**去访问真网址、
            // 并且会往页面里写字、点按钮（可能是转账 / 下单 / 发帖）。判据与 `WebBrowser`
            // 同源（外部出口），但更进一步：「点了什么」的结果在用户看来就是他的操作。
            | "ComputerUse"
            // 插件存储 / 工具链（CMD-052B，2026-12-29）在这里按**最坏的那一类 action** 记账：
            // 这两件既有只读 action（`list` / `get` / `status`），也有写盘 / 下二进制 /
            // 跑构建的 action。名字级的判据只能给「要问」，逐 action 的细分在
            // [`plugin_read_only_action`] —— 调用方（main.rs 的 `needs_approval_with`）
            // 先用它把只读 action 摘出去，才轮到这里。所以：**这两条不能删**，
            // 删了 `set` / `build` 就静默免审批。
            // `PetModelConfig`（CMD-061）同一条判据：四个 `list_*` / `get_aliases` 只读，
            // 其余六个写进用户的模型文件夹。
            | "PluginStorage"
            | "PluginToolchain"
            | "PetModelConfig"
            // `DesktopUi`（CMD-093，Stage 4B）：四件里只有 `focus_window` 是写类（切前台，
            // 可逆），但它会抢走用户正在用的焦点 ⇒ 必须让用户看见。**逐 action 判**：
            // 三件读动作由 [`desktop_ui_read_only_action`] 在 main.rs 的
            // `needs_approval_with` 里提前摘出去，不会白弹卡；这里按最坏那一类记账，
            // 删掉这条会让 `focus_window` 静默免审批。
            | "DesktopUi"
    )
}

/// `SendUserFile` / `PushNotification`（A13，2026-10-11）**刻意不在这里** —— **都不需要审批**：
///   · `SendUserFile` 只是**读**一个本地文件的元信息（resolve + stat，与 `Read` 同源路径处理），
///     既不改本机、也不把内容带出本机（可选预览也只在**本地**界面上显示）。既有约定里
///     **`Read` 不需要审批** ⇒ 与它同级，本工具同样不需要；若给它加审批，反而会变成「绕过
///     `Read` 审批的旁路」的反面误读（真正的旁路是**读得到但审不到**，这里既不读全文也不外发）。
///   · `PushNotification` 只是向前端发一条 `system` 事件，前端弹一条**本地**通知 —— 无本机副作用、
///     无外部出口，与 `TodoWrite` / `PetControl` 同级（都免审批）。
/// 两件在**只读档 / 计划相位**下也都**放行**（读元信息 / 弹本机通知都不是「动手」）⇒ 也**不进**
/// [`gated_in_read_only`]（那一列是「只读档仍要问」的交互类工具，见下）。
///
/// `EnterPlanMode` **刻意不在这里**（2026-09-20 A7）：它只把 agent 进程内的一个标志
/// 置真、再给前端发一条状态事件 —— 既不碰本机也不改前端数据，比 `TodoWrite` 还轻
/// （连面板都不重绘）。问它等于让用户批准「我要开始思考了」。
/// 真正需要用户点头的是**出口**（`ExitPlanMode`），见上面的分支。
///
/// `Skill` **刻意不在这里**（2026-09-20 A5）：它两种模式的副作用完全不同 ——
/// inline 是纯读 `SKILL.md`（不该弹卡），fork 才派生能写文件、跑命令的子代理（该弹卡），
/// 而判据藏在**入参**（`skill` 指向哪个技能）里，只看名字判不出来。
/// 带输入的版本见 main.rs 的 `needs_approval_with()`。
///
/// 只读（plan）档下**仍需**审批的工具。
///
/// 只读档对写类工具免于询问，是因为它们会被 `run()` 直接拒绝（问了白问）。
/// 下面这几件在只读档是**放行**的，且都必须经过前端交互：
///   · `WebSearch` —— 会把查询词发往外部搜索源
///   · `WebFetch` —— 外部数据出口（`Read` 到的文件内容能拼进 URL 带出）
///   · `WebBrowser`（2026-10-23）—— 同 `WebFetch` 的外部出口，只是先跑 JS 再取页面；
///     它只写一个用完即删的临时浏览器 profile，不改用户文件
///   · `AskUserQuestion` —— 交互就是它的功能；不问等于拿不到答案
///   · `SourceDiagnose`（CMD-028 P1-27）—— 向来源站点发**一次真实请求**（外部数据出口，
///     与 `WebFetch` 同判据）。它在 `needs_approval` 里已经要问，但只读档 / 计划相位
///     原来**静默放行**：`needs_approval` 的注释写着「与 WebFetch 同判据」，而实际漏了
///     这一列 —— 用户以为计划相位什么都不发出去，诊断却把请求打出去了。
///     同族的 `SourceInstall`（写持久文件）不必在这里：只读档下它被 `write_blocked` 拒。
pub fn gated_in_read_only(name: &str) -> bool {
    matches!(
        name,
        "WebSearch"
            | "WebFetch"
            | "WebBrowser"
            | "AskUserQuestion"
            // `Screenshot`（§待办 3-28.5，2026-11-16）：抓屏是**读用户屏幕**（隐私），
            // 不是「改本机」—— 计划相位不该因为它不是写类就静默放行。
            | "Screenshot"
            // `RunScript`（§待办 3-28.15）：只读绑定在只读档也确实无害，但它是**模型写的代码**，
            // 与 `Agent` 同一条纪律 —— 「跑一段程序」这个决定在全档位都要用户点头；
            // 只读档若静默放行，等于把唯一的裁决点也省掉了。
            | "RunScript"
            // `SandboxExec`（CMD-040，2026-12-29）：与 `Cmd` / `PowerShell` **同为命令类**，
            // 只读档也照跑（`read-only` 档位正是它的正经用法）⇒ 必须走这张卡，
            // 否则「只读档静默放行一条命令」就成了绕过审批的旁路。
            | "SandboxExec"
            // Wave 3 P-TERM-1：持久会话与一次命令同判据 —— 只读档也要让用户看见
            // 「要起一个能持续执行命令的 shell」。`TerminalRead` / `TerminalResize`
            // 不执行任何东西，不进这张表。
            | "TerminalStart"
            | "TerminalWrite"
            | "TerminalStop"
            // `ComputerUse`（CMD-041，2026-12-30）：与 `WebBrowser` 同一条外部出口判据，
            // 而且它真的会**改**页面状态（点 / 打字）⇒ 计划相位也不许静默放行。
            | "ComputerUse"
            // `SetWorkspace`（2026-12-01）：切换后所有读写边界都变了；即使只读档
            // 也必须让用户看到「要从 A 切到 B」这张卡。
            | "SetWorkspace"
            // `SourceDiagnose`（CMD-028 P1-27）：外部数据出口，见上。
            | "SourceDiagnose"
    )
}

/// 该工具是否**只读且互不干扰** —— 可以与其他只读工具**并行**执行（见 main.rs
/// 的 `plan_tool_batches`）。
///
/// 判据是「不碰本机可写状态、不依赖与别的调用的先后」：
///   · `Read` / `Glob` / `Grep` —— 纯读本地
///   · `WebSearch` / `WebFetch` —— 纯网络读取（慢的就是它们；无副作用）
///   · `TodoWrite` —— 只回一段待办清单文本，不碰本机
///
/// 以下**一律串行**，别往这里加：
///   · `Write` / `Edit` / `Cmd` / `PowerShell` —— 有副作用，且「写文件 → 读该文件」
///     的相对顺序必须保持（并行批绝不允许跨越它们，见 `plan_tool_batches`）
///   · `Skill` —— **两种模式一读一写，按最坏的那种算**（2026-09-20 A5）：
///     inline 技能确实只读 `SKILL.md`，但 `context: fork` 的技能会派生一个**能写文件、
///     能跑命令**的子代理去发自己的 API 请求。白名单是**只看名字**的，判不出是哪一种，
///     所以整体串行 —— 代价只是少一次并行，判错的代价是并发发 API + 并发写文件。
///   · MCP 工具 —— 副作用未知，且共用一条 stdio JSON-RPC 通道
///   · `SessionSearch` —— **只读，但同样串行**：它也走那条 stdio 通道
///     （`Bridge::request` 是单线程「发一条、按 id 等一条」，并发只会互相排队甚至错配）。
///     同理还有 `MemorySearch`（长期记忆检索）与 resources / prompts 读侧的
///     `ListMcpResources` / `ReadMcpResource`
///     / `ListMcpPrompts` / `GetMcpPrompt` 与写入侧的 `Remember`
///     —— **判据是「要不要走桥」，不是「是不是只读」**（见 [`BRIDGE_TOOLS`]）。
///   · `AskUserQuestion` —— 要等人回答，并发弹问没有意义
///   · `ExitPlanMode` —— 同 `AskUserQuestion`：它的结果**就是**用户的那一次裁决，
///     并发弹两张计划卡只会让「批准了哪一份」变得无法回答；顺带它还会改 `plan_phase`
///     这个全局标志（2026-09-20 A7）
pub fn parallel_safe(name: &str) -> bool {
    matches!(
        name,
        "Read" | "Glob" | "Grep" | "WebSearch" | "WebFetch" | "TodoWrite"
        // `StickerSearch`（Batch 21）：纯网络读取、不写盘、无副作用 ⇒ 与 `WebSearch`
        // 同级，收进并行白名单。
        | "StickerSearch"
        // `ImageMeasure`（§待办 3-19，2026-10-30）：纯读一个本地图片文件 + 纯 CPU 统计，
        // 不写盘、不发请求，也不依赖别的调用的先后 ⇒ 收进白名单。
        | "ImageMeasure"
        // `ImageDiff`（§待办 3-28.5，2026-11-16）：只读两张本地图片 + 纯 CPU 比对，
        // 不写盘、不发请求 ⇒ 与 `ImageMeasure` 同级，收进白名单。
        // `Screenshot` **刻意不收**：它读的是实时屏幕，两张并发抓帧只会互相干扰。
        | "ImageDiff"
        // `OcrImage`（CMD-113）：只读一个本地图片文件 + 纯本地 WinRT 识别，不写盘、
        // 不发请求；每次调用各自初始化自己的 MTA 套间，互不共享状态 ⇒ 与
        // `ImageMeasure` 同级，收进白名单。
        | "OcrImage"
        // `PetControl`（桌宠动作，2026-10-10）：agent 侧无副作用（效果全在前端广播），
        // 与 `TodoWrite` 同级 ⇒ 收进白名单（前端按到达顺序执行，动作不会乱序）。
        | "PetControl"
        // `Preview`（预览窗标签，2026-11-14）：同样只发前端事件，不碰本机。
        | "Preview"
        // `ListPeers`（A13，2026-10-05）：纯读进程内的 peer 登记处，不写盘、不发请求 ⇒
        // 收进白名单。`SendMessage` **刻意不收** —— 它会改共享的收件箱（有副作用），
        // 与白名单「只收纯读工具」的口径不符。
        | "ListPeers"
        // M2 代码符号三件套（2026-12-08）：只读本地源文件 / 只查进程内索引缓存，
        // 不写盘、不发请求 ⇒ 与 `Read` / `Grep` 同级，收进并行白名单。
        // 三者共享的索引缓存在锁内只做内存读写，并发调用不会互相阻塞磁盘 IO。
        | "CodeOutline"
        | "FindSymbol"
        | "ReadSymbol"
    )
}

// `SendUserFile` / `PushNotification`（A13，2026-10-11）**刻意不进**上面这张只读并行白名单：
//   · 两件都要在 `main.rs` 的 `dispatch_tool` 里发 `system` 事件（卡片 / 通知），**串行执行**
//     才能保证事件与周围工具卡的出现顺序确定（并行批在 worker 线程里跑）；
//   · `PushNotification` 还要读写进程级节流时间戳（`LAST_PUSH_NOTIFICATION`），并发会绕过节流。
// 代价只是少一次并行 —— 它们的实际开销是 stat / 一次锁，可忽略。

// ── 分发 ─────────────────────────────────────────────────────────

/// 执行一个工具调用。Err 会成为 is_error=true 的 tool_result
/// （模型看得见，可自行纠正），而不是中断整轮对话。
/// 统一内部工具分发内核的安全闸（A-R4-1 / P-SANDBOX-1 §5）。
///
/// 放在 `tools::run` 的入口而不是只放在宿主审批循环里：Wave 2 的
/// `ToolGateway` 解包后同样落到 `run`，因此自动继承 R4 硬拒，不会因为换了
/// 一条分发路径就绕过 `state/` / 凭据路径。
///
/// 只拦 `Deny`：`Ask` 已由审批闸处理（批准后才会走到这里），这里再拦会把
/// 用户明确批准的操作也挡掉。沙箱降级提示**不进**系统提示词，只随单次
/// `tool_result` 尾部返回（见 `sandbox_exec` / `run_command_sandboxed`）。
pub(crate) fn r4_dispatch_gate(ctx: &Ctx, name: &str, input: &Value) -> Result<(), String> {
    match r4_preflight(ctx, name, input) {
        R4Preflight::Deny(reason) => Err(reason),
        _ => Ok(()),
    }
}

pub fn run(ctx: &Ctx, name: &str, input: &Value) -> Result<String, String> {
    r4_dispatch_gate(ctx, name, input)?;
    match name {
        // Wave 2 P-CLEAN-1：冻结前缀网关。op="call" 内部再走 `run`，因此目标工具的
        // R4 预检 / permissions.json / OS 沙箱与直接调用 100% 同源。
        "ToolGateway" => tool_gateway(ctx, input),
        "Read" => read(ctx, input),
        // `ImageMeasure`（§待办 3-19 第一步，2026-10-30）：确定性像素测量。
        // 只读 / 本地 / 免审批（不进 `needs_approval` / `gated_in_read_only`）。
        "ImageMeasure" => crate::image_measure::run(ctx, input),
        // `OcrImage`（CMD-113）：系统自带的 WinRT OCR（文字 + 每行像素包围盒）。
        // 判据与 `ImageMeasure` 完全相同：只读一个用户明确指定的本地图片、纯本地
        // ⇒ 免审批、不进 `gated_in_read_only`，也不写盘。
        "OcrImage" => crate::ocr_image::run(ctx, input),
        // `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）：按规格 JSON 画线 / 箭头 / 中文文本。
        // **写类** —— 要审批（见 `needs_approval`），只读档 / 计划相位由 `resolve_write_path`
        // 里的 `write_blocked` 直接拒；不进并行白名单。
        "ImageAnnotate" => crate::image_annotate::run(ctx, input),
        // `Screenshot`（§待办 3-28.5，2026-11-16）：抓虚拟桌面 / 像素矩形 → PNG 到临时目录。
        // **要审批**（隐私），计划相位也问（见 `needs_approval` / `gated_in_read_only`）；
        // 不写工作区，所以不走 `write_blocked`。
        "Screenshot" => crate::screenshot::run(ctx, input),
        // `ImageDiff`（§待办 3-28.5，2026-11-16）：golden 图逐像素比对，只读免审批。
        "ImageDiff" => crate::image_diff::run(ctx, input),
        "Write" => write(ctx, input),
        "Edit" => edit(ctx, input),
        // NotebookEdit（2026-10-11）：写类 —— 按 cell 编辑 `.ipynb`，拦法与 `Edit` 同源。
        "NotebookEdit" => notebook_edit(ctx, input),
        // ApplyPatch（CMD-040，2026-12-29）：多文件、一次事务。
        // 拦法与写类同源：`write_blocked` 先挡只读档 / 计划相位；**每个涉及路径**再过
        // `guard`（含 `Move to` 的目标 —— 否则「改到工作区外」只要写一条 Move 就绕过去了）。
        // 两阶段原子由 `apply_patch::apply` 保证：校验不全过 ⇒ 磁盘一个字节都不动。
        "ApplyPatch" => apply_patch(ctx, input),
        // SandboxExec（CMD-040，2026-12-29）：命令类。判据不在命令文本上，在内核令牌上
        // （AppContainer / 受限令牌 / job_only，三级如实降级）。实时输出与停止按钮走
        // `tool_output` / `shell_control`，与 `Cmd` 同一套（`main.rs` 的注册表按名字放行）。
        "SandboxExec" => sandbox_exec(ctx, input),
        // Wave 3 P-TERM-1：持久交互会话（经 ToolGateway 按需调用，不在 CleanCore 顶层）。
        // 起会话 / 键入 / 关闭都是「在用户机器上动手」，只读档 / 计划相位按写类直接拒。
        "TerminalStart" => match write_blocked(ctx, "TerminalStart") {
            Some(why) => Err(why),
            None => terminal_start(ctx, input),
        },
        "TerminalWrite" => match write_blocked(ctx, "TerminalWrite") {
            Some(why) => Err(why),
            None => terminal_write(input),
        },
        "TerminalRead" => terminal_read(input),
        "TerminalResize" => terminal_resize(input),
        "TerminalStop" => match write_blocked(ctx, "TerminalStop") {
            Some(why) => Err(why),
            None => terminal_stop(input),
        },
        // ComputerUse（CMD-041，2026-12-30）：后台浏览器。与 `WebBrowser` 的分工是
        // 「一次渲染 vs 一个活会话」；`main.rs` 会为首次落地发 `preview_open`，
        // 让预览窗自动切到那一帧。会话号写进结果的收尾行，方便多会话时对账。
        "ComputerUse" => {
            let out = crate::computer_use::run(input)?;
            let id = input
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("default");
            // 收尾行让模型一眼看到「还有几个会话活着」—— 忘了 close 就会一直占着内存。
            Ok(format!(
                "{out}\n[cu {id}; {} live session(s)]",
                crate::computer_use::active_sessions()
            ))
        }
        // DesktopUi（CMD-093，Stage 4B）：UIA 语义手。三件读动作（list_windows /
        // inspect_controls / snapshot）只读、免审批；`focus_window` 是可逆写，只读档 /
        // 计划相位按写类直接拒（读动作仍放行）。审批卡由 main.rs 逐 action 判，
        // 见 `desktop_ui_read_only_action`。
        "DesktopUi" => {
            let action = input.get("action").and_then(Value::as_str).unwrap_or("");
            if !crate::uia_hand::action_effect(action).is_read_only() {
                if let Some(why) = write_blocked(ctx, "DesktopUi") {
                    return Err(why);
                }
            }
            crate::uia_hand::run(ctx, input)
        }
        "Cmd" => cmd(ctx, input),
        "PowerShell" => powershell(ctx, input),
        "Glob" => glob(ctx, input),
        "Grep" => grep(ctx, input),
        // Wave 4 P-M4-DIFFUSE-1：语义检索只读本地 daemon（int8 + BM25 + 墨滴扩散）。
        // 免审批 / 只读档放行，与 `SessionSearch` 同级；不属于 MCP 桥工具。
        "SemanticSearch" => semantic_search(input),
        "WebSearch" => web_search(input),
        "WebFetch" => webfetch(input),
        // WebBrowser（2026-10-23，A13 最后一项）：**外部网络出口** —— 起本机无头 Edge/Chrome
        // 渲染一次、取跑完 JS 的 DOM。写盘只有一次性临时 profile（用完即删）；要审批、
        // 只读档也要问（见 `needs_approval` / `gated_in_read_only`）。
        "WebBrowser" => crate::webbrowser::run(input),
        "AskUserQuestion" => ask_user_question(input),
        "TodoWrite" => todo_write(input),
        // TaskPhase（2026-11-21）：只回回执、不碰本机；真正的效果在前端分节渲染。
        // `start` = 开一条「小待办任务」，`done` = 它的「小总结输出」。
        "TaskPhase" => task_phase(input),
        // PTC / Code Mode（§待办 3-28.15）：一次跑完多次只读调用。只读绑定 + 硬预算
        // 在 `ptc.rs` 里；外层审批在 `needs_approval`。开关关着时它不在工具表里，
        // 但这里仍保留分支 —— 手工构造的调用会走进 `ptc::run` 自己那道预算与白名单。
        "RunScript" => crate::ptc::run(ctx, input),
        // PetControl（桌宠动作，2026-10-10）：**不碰本机、不落盘、免审批** —— agent 侧只回一句
        // 回执，真正的效果由前端执行（见 `pet_control` 的函数注释）。
        "PetControl" => pet_control(input),
        // StickerSearch（Batch 21）：桌宠专用贴纸直链搜索 —— 只读网络，免审批。
        // 槽位闸在 `lib.rs` 的 `dispatch_tool`（非桌宠槽直接拒），这里只管实现。
        "StickerSearch" => crate::sticker_search::run(input),
        // Preview（预览窗标签，2026-11-14）：与 `PetControl` 同型 —— 效果全在前端，
        // 结构化载荷由 main.rs 发成 `system/preview_open`。
        "Preview" => preview_tab(input),
        // 多代理通信（A13，2026-10-05）：**无本机副作用** —— 只读写进程内的 peer 登记处，
        // 因此免审批、只读档放行（`needs_approval` / `gated_in_read_only` 里都没有它们）。
        "ListPeers" => list_peers(input),
        "SendMessage" => send_message(input),
        // SendUserFile / PushNotification（A13，2026-10-11）：效果全在前端（一张文件卡 / 一条
        // 桌面通知），这里只回回执；结构化载荷由 `main.rs` 的 `dispatch_tool` 发成 `system`
        // 事件（`tools.rs` 拿不到 `emit`）。两件都免审批（见 `needs_approval`）。
        "SendUserFile" => send_user_file(ctx, input).map(|(text, _)| text),
        "PushNotification" => push_notification(input).map(|(text, _)| text),
        // RepoMap（2026-10-14）：**只读、本地、免审批** —— 它只读工作区里的源文件、回一张
        // 符号骨架；不写盘、不发请求。按需调用 ⇒ 不进固定前缀（见下方实现段注释）。
        "RepoMap" => repo_map(ctx, input),
        // M2 代码符号三件套（2026-12-08）：只读本地源码，不写盘、不发请求 ⇒ 与 `Read` /
        // `Grep` 同级（免审批、只读档放行）。开关 `LUNAC_CODE_SYMBOLS=off` 时它们不在
        // 工具表里；这里保留分支只是让手工构造的调用得到明确结果，而不是 "Unknown tool"。
        "CodeOutline" => code_outline(ctx, input),
        "FindSymbol" => find_code_symbol(ctx, input),
        "ReadSymbol" => read_code_symbol(ctx, input),
        // LSP（2026-10-23，A13 剩余能力）：**只读、本地、免审批** —— 起本机语言服务器取
        // 一个文件的诊断。不写用户文件、不发网络请求；没装服务器时回 JSON（reason=no-server），
        // 不抛硬错误（见 `lsp.rs` 文件头）。
        "LSP" => crate::lsp::run(ctx, input),
        // CronCreate / CronDelete（2026-10-17 阶段 1）：都写 `<LUNAC_CRON_DIR>\cron.json`，
        // 只读档 / 计划相位下按写类直接拒（与 `Write` 同源）。`CronCreate` 还需要用户审批
        // （见 `needs_approval`）；`CronDelete` 免审批（幂等，只删本地定义）。
        "CronCreate" => match write_blocked(ctx, "CronCreate") {
            Some(why) => Err(why),
            None => cron_create(ctx, input),
        },
        "CronDelete" => match write_blocked(ctx, "CronDelete") {
            Some(why) => Err(why),
            None => cron_delete(input),
        },
        // CronList（2026-10-17 阶段 0/1）：**只读、免审批** —— 只读 `LUNAC_CRON_DIR` 下的
        // `cron.json` + `cron-state.json` 并合并；不写盘、不触发任何执行。输出恒为 JSON 文本。
        "CronList" => cron_list(input),
        // TaskEnqueue / TaskCancel / TaskList（2026-10-22，S2 通用任务队列）：
        // 前两件是写类（只读档 / 计划相位按写类直接拒），TaskEnqueue 还要审批卡；
        // TaskList 只读、免审批。
        "TaskEnqueue" => match write_blocked(ctx, "TaskEnqueue") {
            Some(why) => Err(why),
            None => task_enqueue(ctx, input),
        },
        "TaskCancel" => match write_blocked(ctx, "TaskCancel") {
            Some(why) => Err(why),
            None => task_cancel(input),
        },
        "TaskList" => task_list(input),
        // ImageGen（A13，2026-10-03）：**写类** —— 它往 `temp\images\` 落图。
        // 只读档 / 计划相位的拦法与 Write 同源（`write_blocked`），但**不**进
        // `gated_in_read_only`：只读档下它该被**拒绝**，而不是「问了再做」。
        "ImageGen" => match write_blocked(ctx, "ImageGen") {
            Some(why) => Err(why),
            None => crate::image::run(input),
        },
        // EnterWorktree / ExitWorktree（A13，2026-10-11）：**写类** —— 会改仓库状态
        // （建 worktree + 分支、切换有效工作目录）。只读档 / 计划相位的拦法与 Write 同源
        // （`write_blocked`），不进 `gated_in_read_only`（只读档该直接拒，而不是「问了再做」）。
        "EnterWorktree" => match write_blocked(ctx, "EnterWorktree") {
            Some(why) => Err(why),
            None => enter_worktree(ctx, input),
        },
        "ExitWorktree" => match write_blocked(ctx, "ExitWorktree") {
            Some(why) => Err(why),
            None => exit_worktree(ctx),
        },
        // SetWorkspace（2026-12-01）：不写磁盘，但改工作区边界；审批卡由 main.rs 的
        // needs_approval 负责，这里只做「路径存在 + 不在 worktree 内」的落地校验。
        "SetWorkspace" => set_workspace(ctx, input),
        other => Err(format!("Unknown tool: {other}")),
    }
}

/// 工具参数摘要：单行、截断、**脱敏** —— 供日志使用。
/// 参数里可能带 API key（WebSearch）或整段文件内容（Write），不脱敏就等于
/// 把凭据写进日志文件，用户一贴出来就泄漏了。
pub fn summarize_args(input: &Value) -> String {
    let raw = input.to_string();
    let masked = crate::log::mask_secrets(&raw);
    crate::log::truncate_chars(&masked, 400).replace(['\r', '\n'], " ")
}
