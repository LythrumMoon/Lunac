//! 权限 hooks 裁决口 + CLI 启动参数解析（moved verbatim out of `lib.rs`).
//!
//! Split Batch 15: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod hooks_cli; use hooks_cli::*;` in `lib.rs`.

use crate::bash_safety;
use crate::hooks;
use crate::log;
use crate::session_id;
use crate::stdout_emit::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

// ── 权限 hooks（A9，2026-09-20）───────────────────────────────────
//
// 用户在 `config\hooks.json` 里挂脚本，在 8 个事件上介入（契约与逐条纪律见
// docs/ai-spec.md §3.5「权限 hooks」与 §11 规则 61）。**事件的实际落点**：
//
// | 事件 | 落点 |
// |---|---|
// | `SessionStart` | `main()` 里 cfg 就绪之后、收 stdin 之前 |
// | `UserPromptSubmit` | stdin 循环的 `user` 分支，进 `run_query` 之前（可拦下整轮） |
// | `PreToolUse` | 主循环与子代理循环的「执行工具」段，**全部**工具调用都过一遍 |
// | `PermissionRequest` | 只在「本来要弹审批卡」的那一刻（hook 可代答） |
// | `PostToolUse` | `run_one_tool()` 内部，工具跑完之后（文本拼进 `tool_result` 内部） |
// | `PreCompact` | `compact_history()` 的三处调用点之前 |
// | `Stop` | `run_query()` 成功收尾、`result` 发出之后 |
// | `SessionEnd` | `main()` 退出前（stdin 关闭） |
//
// 所有「跑 + 上报」都收在下面这几个函数里，免得纪律散到 8 处。

/// hook 对一次工具调用的裁决。
pub(crate) enum HookGate {
    /// 没有 hook 表态 —— 照原逻辑（该弹卡就弹卡）
    Pass,
    /// hook 明确放行 —— 等价用户白名单：跳过审批卡，但**安全分析命中仍要弹**
    Allow,
    /// hook 明确拒绝 —— 工具不执行，原因以 is_error 的 tool_result 回给模型
    Deny(String),
}

/// 把一次 hook 运行的产出送到该去的地方：落盘日志 + 前端的 `system/hook_note`。
/// `tool` 只有工具类事件才有。
pub(crate) fn report_hook_run(event: &str, tool: Option<&str>, run: &hooks::Run) {
    if run.is_quiet() {
        return;
    }
    for it in &run.items {
        let line = format!(
            "hook {event}{} [{}] {}（{}）",
            tool.map(|t| format!(" {t}")).unwrap_or_default(),
            it.kind,
            it.text,
            it.command,
        );
        match it.kind {
            "error" => log::warn(line),
            _ => log::info(line),
        }
    }
    emit(json!({
        "type": "system",
        "subtype": "hook_note",
        // 字段名用 `hook_event`（不是 `event`）：`event` 已经被 `stream_event` 占用
        // （那是个对象），前端同一个 interface 里两个形状会打架。
        "hook_event": event,
        "tool_name": tool,
        "items": run
            .items
            .iter()
            .map(|i| json!({ "kind": i.kind, "text": i.text, "command": i.command }))
            .collect::<Vec<_>>(),
    }));
}

/// 工具类事件的 payload（与 Claude Code 同形：`tool_name` / `tool_input` / `tool_use_id`）。
pub(crate) fn hook_tool_payload(event: &str, cwd: &Path, tool: &str, id: &str, input: &Value) -> Value {
    json!({
        "session_id": session_id(),
        "hook_event_name": event,
        "cwd": cwd.display().to_string(),
        "tool_name": tool,
        "tool_input": input,
        "tool_use_id": id,
    })
}

/// 工具类事件的统一裁决口（PreToolUse / PermissionRequest 共用）。
pub(crate) fn hook_tool_gate(event: &str, cwd: &Path, tool: &str, id: &str, input: &Value) -> HookGate {
    let h = hooks::current();
    if h.is_empty() {
        return HookGate::Pass;
    }
    let run = hooks::fire(&h, event, &hook_tool_payload(event, cwd, tool, id, input));
    report_hook_run(event, Some(tool), &run);
    match run.decision {
        hooks::Decision::Pass => HookGate::Pass,
        hooks::Decision::Allow => HookGate::Allow,
        hooks::Decision::Deny(r) => HookGate::Deny(r),
    }
}

/// hook 说「放行」时还要过一遍**静态安全分析**：命中危险命令 / 写入内容里的凭据，
/// 就仍然要弹卡。这是 ai-spec 规则 14「任何一道闸门都不得为了少点一次同意而放宽」
/// 在 hooks 上的落点 —— hook 的 allow 只等于用户白名单，不等于绕过安全分析。
///
/// 口径与前端「自动」档一致：`opaque`（判不定）**不**强制弹卡，`dangerous` / 凭据命中才强制。
pub(crate) fn hook_allow_needs_card(tool: &str, input: &Value) -> bool {
    // `CronCreate` / `TaskEnqueue`（2026-10-17 / 2026-10-22）：**无论 hook 是否 allow，
    // 都必须走审批卡**。用户裁定「所有运行模式都强制弹卡」；hook 的 allow 只等于
    // 「跳过这一张卡」，不能把「持续产生 API 调用 + 写持久化任务」变成静默放行。
    if tool == "CronCreate" || tool == "TaskEnqueue" {
        return true;
    }
    if matches!(tool, "Cmd" | "PowerShell" | "SandboxExec") {
        if let Some(cmd) = input.get("command").and_then(Value::as_str) {
            return !bash_safety::analyze(cmd).dangerous.is_empty();
        }
    }
    // CMD-085：写入内容的本地凭据扫描（`content_safety`）已删除；写类工具不再因内容命中
    // 凭据形状而被强制弹卡，`hook` 的 allow 语义保持不变。
    false
}

/// 非工具类事件的统一入口：构造 payload → 跑 → 上报，返回这次运行（调用方看 `decision`）。
pub(crate) fn fire_plain_hook(event: &str, cwd: &Path, payload: Value) -> hooks::Run {
    let h = hooks::current();
    if h.is_empty() {
        return hooks::Run::default();
    }
    let mut payload = payload;
    payload["session_id"] = json!(session_id());
    payload["hook_event_name"] = json!(event);
    payload["cwd"] = json!(cwd.display().to_string());
    let run = hooks::fire(&h, event, &payload);
    report_hook_run(event, None, &run);
    run
}

// ── 启动参数 ─────────────────────────────────────────────────────
//
// src-tauri 传的是上游 CLI 风格命令行，这里只挑对 P1/P2 有意义的几个：
//   --add-dir <dir>                工作区之外追加可访问目录（可重复）
//   --permission-mode <mode>       plan = 只读；acceptEdits/其他 = 可写
//   --dangerously-skip-permissions 忽略工作区锁（full 档）
//   --unattended-allow <names>     单发逐工具放行（只认 Write/Edit/NotebookEdit，逗号分隔、可重复）
//   --permission-prompt-tool stdio 审批走 stdout/stdin 的 control 协议（P2）
//   --disallowedTools <name…>      variadic：这些工具不进请求体
//   --print / -p [query]           单发：跑恰好一轮提问后退出（见 single_shot）
//   --output-format <fmt>          单发模式的 stdout 形态（text / json / stream-json）
//   --include-partial-messages     单发 stream-json 下额外逐条输出流式增量（默认关）
//   --input-format stream-json     常驻 stdio 流式输入模式标志（宿主一直传它）
// 其余（--verbose …）一律接受并忽略。

/// `--continue` 的内置提问（2026-10-22，S2 跨回合续跑的最小闭环）。
///
/// 语义 = 「恢复检查点 + 让模型接着做」，**不要求用户重述任务**。它只解决「下一次提问说什么」，
/// 真正的调度（定时 / 循环调用）由外部（cron、CI、脚本）负责 —— 本进程不做自循环，
/// 避免无人在场时无限烧钱。
pub(crate) const CONTINUE_PROMPT: &str = "Continue the unfinished task from the restored conversation. \
Start from the first unfinished step, reuse what is already done, and keep going until every \
step is complete. Do NOT repeat or restate any text that is already in the conversation; only \
emit the new work and the final result. If everything is already done, summarize what changed \
in a few lines and say so.";

#[derive(Default)]
pub(crate) struct CliArgs {
    pub(crate) add_dirs: Vec<PathBuf>,
    pub(crate) permission_mode: String,
    pub(crate) skip_permissions: bool,
    /// `--unattended-allow Write,Edit,NotebookEdit`（2026-10-27，§待办 3-1d 阶段 2B）：
    /// 单发（无审批回包通道）下**逐工具**放行，而不是整批 skip-permissions。
    /// 可重复给、也可一条逗号分隔；超出写类三件的名字一律丢弃（见 `effective_unattended_allow`）。
    pub(crate) unattended_allow: Vec<String>,
    pub(crate) ask_permission: bool,
    pub(crate) disallowed: Vec<String>,
    /// `--mcp-server stdio:<exe 路径>` —— 上游把 lunac.exe 路径交给我们，
    /// 由 agent 侧拉起它的 MCP server（见 mcp.rs）
    pub(crate) mcp_server: Option<String>,
    /// `--print` / `-p`：单发模式。是否真生效还要看 `input_stream_json`（见 single_shot）。
    pub(crate) print: bool,
    /// `--print` 紧跟的那个非 flag 值（就是 query）。没给 = 从 stdin 读一次。
    pub(crate) print_query: Option<String>,
    /// `--output-format`（`text` / `json` / `stream-json`），默认 `text`。只在单发模式生效。
    pub(crate) output_format: String,
    /// `--include-partial-messages`：单发 stream-json 下额外逐条输出流式增量事件
    /// （`stream_event`）。默认 **关**；常驻模式不受它影响（见 `emit_stream_event`）。
    pub(crate) include_partial_messages: bool,
    /// `--input-format stream-json` —— 常驻 stdio 流式输入模式的标志（宿主 / e2e 脚本都传它）。
    pub(crate) input_stream_json: bool,
    /// `--checkpoint`：每个用户回合结束后把 history 落成检查点（默认关，见 `checkpoint.rs`）。
    pub(crate) checkpoint: bool,
    /// `--resume <session-id|latest>`：启动时恢复检查点（history / 提问序号 / 任务预算）。
    /// 裸 `--resume` 视为 `latest`。
    pub(crate) resume: Option<String>,
    /// `--resume-run <run_id>`：从 M7 turn journal 的最后一份 history 检查点续跑。
    pub(crate) resume_run: Option<String>,
    /// `--continue`：单发下隐含 `--resume latest` + `--checkpoint`，且**没显式给 query** 时
    /// 用 `CONTINUE_PROMPT` 作为本轮提问（跨回合续跑的最小闭环）。
    pub(crate) continue_task: bool,
}

impl CliArgs {
    pub(crate) fn parse(args: &[String]) -> Self {
        let mut out = CliArgs::default();
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--add-dir" => {
                    if let Some(v) = args.get(i + 1) {
                        out.add_dirs.push(PathBuf::from(v));
                        i += 1;
                    }
                }
                "--permission-mode" => {
                    if let Some(v) = args.get(i + 1) {
                        out.permission_mode = v.clone();
                        i += 1;
                    }
                }
                "--permission-prompt-tool" => {
                    // 只有 stdio 才能把审批路由到前端；没这个开关就别问，
                    // 否则会对着没人应答的通道干等（VSCode 扩展/桌面端都会传）
                    if let Some(v) = args.get(i + 1) {
                        out.ask_permission = v.starts_with("stdio");
                        i += 1;
                    }
                }
                "--dangerously-skip-permissions" => out.skip_permissions = true,
                "--unattended-allow" => {
                    if let Some(v) = args.get(i + 1) {
                        out.unattended_allow.push(v.clone());
                        i += 1;
                    }
                }
                "--print" | "-p" => {
                    out.print = true;
                    // 只有**紧跟在后面且不是 flag** 的那个 token 才算 query —— 否则
                    // `--print --verbose …`（宿主形态）会把 --verbose 误当提问。
                    if let Some(v) = args.get(i + 1) {
                        if !v.starts_with('-') {
                            out.print_query = Some(v.clone());
                            i += 1;
                        }
                    }
                }
                "--output-format" => {
                    if let Some(v) = args.get(i + 1) {
                        out.output_format = v.clone();
                        i += 1;
                    }
                }
                "--include-partial-messages" => out.include_partial_messages = true,
                "--input-format" => {
                    if let Some(v) = args.get(i + 1) {
                        out.input_stream_json = v == "stream-json";
                        i += 1;
                    }
                }
                "--checkpoint" => out.checkpoint = true,
                "--continue" => out.continue_task = true,
                "--resume" => {
                    // 值可省略（= latest）。**只吃「看起来像会话 id」的下一 token** ——
                    // `--print "<query>" --resume` 这类形态里的 query 已经挂在 --print 上了，
                    // 但别的 flag 后面也可能跟普通词，宁可认不出就按 latest，也不吞参数。
                    let mut value = "latest".to_string();
                    if let Some(v) = args.get(i + 1) {
                        if v == "latest" || v.starts_with("sess_") || v.ends_with(".json") {
                            value = v.clone();
                            i += 1;
                        }
                    }
                    out.resume = Some(value);
                }
                "--resume-run" => {
                    if let Some(v) = args.get(i + 1) {
                        out.resume_run = Some(v.clone());
                        i += 1;
                    }
                }
                "--mcp-server" => {
                    if let Some(v) = args.get(i + 1) {
                        out.mcp_server = Some(v.clone());
                        i += 1;
                    }
                }
                "--disallowedTools" => {
                    // variadic：吃到下一个 --flag 为止（与上游 commander 语义一致）
                    let mut j = i + 1;
                    while j < args.len() && !args[j].starts_with("--") {
                        out.disallowed.push(args[j].clone());
                        j += 1;
                    }
                    i = j.saturating_sub(1);
                }
                _ => {}
            }
            i += 1;
        }
        if out.output_format.is_empty() {
            out.output_format = "text".to_string();
        }
        out
    }

    /// 单发模式（--print）是否生效。
    ///
    /// 例外：`--print` + `--input-format stream-json` = 上游常驻 stdio 流式输入模式
    /// （宿主的 `start_cli_process` 一直这么传），必须保持常驻、绝不能退化成单发。
    /// 于是判据是「带 --print 且未显式声明 stream-json 输入」。
    pub(crate) fn single_shot(&self) -> bool {
        self.print && !self.input_stream_json
    }
}

