//! stdout emit + single-shot output policy (moved verbatim out of `lib.rs`).
//!
//! Split Batch 14: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod stdout_emit; use stdout_emit::*;` in `lib.rs`.

use serde_json::{json, Value};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

// ── stdout 输出（前端逐行 JSON.parse）────────────────────────────

/// 单发模式（--print）的 stdout 形态（2026-10-11）。
/// 常驻模式恒为 StreamJson（现行为，逐字节不变）——只有单发才可能切到 Text / Json。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputMode {
    /// 现有事件流：每行一条 JSON 事件（常驻模式与 --output-format stream-json 都用它）。
    StreamJson,
    /// 只把最终助手文本原样打到 stdout，不带任何 JSON 包装。
    Text,
    /// 只把**一条** result JSON 打到 stdout（含最终文本 + usage + 是否 error）。
    Json,
}

/// 单发模式（无审批回包通道）下「需审批工具」的处置策略（2026-10-11）。
/// 常驻模式恒为 Stdio（现状，逐字节不变）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalPolicy {
    /// 常驻：需审批的工具发 control_request，等前端回 control_response（现状）。
    Stdio,
    /// 单发默认：需审批的工具**直接拒绝**，绝不阻塞等待（无回包通道，等就是卡死）。
    UnattendedDeny,
    /// 单发 + --dangerously-skip-permissions：需审批的工具**直接放行**（用户显式承担）。
    UnattendedAllow,
}

pub(crate) static OUTPUT_MODE: AtomicU8 = AtomicU8::new(0);
pub(crate) static APPROVAL_POLICY: AtomicU8 = AtomicU8::new(0);
/// 角色常驻（§待办 3-22 分片 4）：是否读写「每个角色一份」的子代理会话。
///
/// 取值 = 本进程是否开检查点（`--checkpoint` / `--resume` / `--continue`），在 `main()` 里
/// 定型一次。为什么用静态而不是往 `Ctx` 加字段：这个开关与「派子代理」这件事同生命周期，
/// 且 `run_agent_tool` 在并发批里跑（`Fn` 闭包 + `&Ctx`），加字段要动所有构造点，收益为 0。
pub(crate) static SUBAGENT_RESIDENT: AtomicBool = AtomicBool::new(false);

/// 单发模式下「本轮失败（需非 0 退出）」的标志：任何 is_error 的 result 或
/// 因单发策略被拒的审批都会置它。常驻模式只写不读，对外不可见。
pub(crate) static SINGLE_SHOT_FAILED: AtomicBool = AtomicBool::new(false);

/// 单发（--print）的退出码（2026-10-22，S2 调度契约）。
///
///   · `0` = 正常结束，且没有未完成的 `TodoWrite` 清单；
///   · `1` = 本轮失败（`is_error` / 审批被拒 / 网络等）；
///   · `3` = **正常结束，但清单还有 `pending` / `in_progress`**。只有带检查点
///     （`--checkpoint` / `--resume` / `--continue`）时才可能出现 —— 外部调度器据此
///     再跑一次 `--continue`（见 `scripts\agent-task-loop.ps1`）。
///
/// **为什么 `3` 要挂在「可续跑」上**：不带检查点的单发没有上文可接，给出 `3` 只会让
/// 调用方以为「再跑一次就能接上」。默认路径保持 0 / 1 两态 ⇒ 既有调用方逐字节不变。
pub(crate) fn single_shot_exit_code(failed: bool, unfinished: bool, resumable: bool) -> i32 {
    if failed {
        1
    } else if resumable && unfinished {
        3
    } else {
        0
    }
}

/// `--include-partial-messages`（CLI 输出面）：`stream_event` 增量行是否落 stdout。
///
/// **初始值 = true 是「常驻现行为」**：宿主 / 前端一直靠这些增量做打字机效果
/// （`app/src/main.ts` 的 `cliSawStreamDelta` 是它的双渲染守卫），本任务**绝不改宿主协议**
/// —— 常驻模式不碰这个量，于是逐字节不变。只有单发（--print）会在 `main()` 里按 CLI 开关
/// 把它置成传入值；该开关**默认关** ⇒ 单发默认不出增量，只出最终完整消息。
pub(crate) static INCLUDE_PARTIAL_MESSAGES: AtomicBool = AtomicBool::new(true);

pub(crate) fn set_output_mode(m: OutputMode) {
    OUTPUT_MODE.store(m as u8, Ordering::Relaxed);
}

pub(crate) fn output_mode() -> OutputMode {
    match OUTPUT_MODE.load(Ordering::Relaxed) {
        1 => OutputMode::Text,
        2 => OutputMode::Json,
        _ => OutputMode::StreamJson,
    }
}

pub(crate) fn set_approval_policy(p: ApprovalPolicy) {
    APPROVAL_POLICY.store(p as u8, Ordering::Relaxed);
}

pub(crate) fn approval_policy() -> ApprovalPolicy {
    match APPROVAL_POLICY.load(Ordering::Relaxed) {
        1 => ApprovalPolicy::UnattendedDeny,
        2 => ApprovalPolicy::UnattendedAllow,
        _ => ApprovalPolicy::Stdio,
    }
}

pub(crate) fn set_subagent_resident(on: bool) {
    SUBAGENT_RESIDENT.store(on, Ordering::Relaxed);
}

/// 角色常驻是否可用（见 `SUBAGENT_RESIDENT`）。关闭时 `Agent` 行为与改造前逐字节一致。
pub(crate) fn subagent_resident() -> bool {
    SUBAGENT_RESIDENT.load(Ordering::Relaxed)
}

/// `--unattended-allow` 能放行的**唯一**工具集合（2026-10-27，§待办 3-1d 阶段 2B）。
///
/// 为什么写死这三件、而不是「用户给什么就放什么」：
///   · `Cmd` / `PowerShell` 的危险命令静态分析只挂在**审批卡**上；无人值守时没有卡，
///     放行它们等于绕过「危险命令任何档位都要人工确认」（`forbidden.md` §禁用 1.2）；
///   · `Agent` / `CronCreate` / `TaskEnqueue` / 全部 `mcp__*` 会放大成本或再派生任务；
///   · `WebFetch` / `WebSearch` 是外部出口，prompt 注入一旦成功就会变成磁盘副作用。
/// ⇒ 白名单**只覆盖写文件三件**，其余一律按 `UnattendedDeny` 拒绝。
pub(crate) const UNATTENDED_WRITE_TOOLS: &[&str] = &["Write", "Edit", "NotebookEdit"];

/// 进程级白名单（单发启动时定一次，进程内恒定）。
pub(crate) static UNATTENDED_ALLOW: OnceLock<Vec<String>> = OnceLock::new();

/// 把命令行的 `--unattended-allow` 收成**有效白名单**：逗号 / 重复都给，非法名字丢弃并留痕。
///
/// 纯函数（测试直接调它）：不读全局、不看环境。
pub(crate) fn effective_unattended_allow(requested: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in requested {
        for part in raw.split(',') {
            let name = part.trim();
            if name.is_empty() {
                continue;
            }
            if !UNATTENDED_WRITE_TOOLS.contains(&name) {
                crate::log::warn(format!(
                    "--unattended-allow 忽略 {name}：无人值守只放行 {}（命令类 / 外部出口 / 派生任务一律拒绝）",
                    UNATTENDED_WRITE_TOOLS.join(", ")
                ));
                continue;
            }
            if !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

pub(crate) fn set_unattended_allow(list: Vec<String>) {
    if !list.is_empty() {
        crate::log::info(format!(
            "无人值守白名单：{}（其余需审批的工具仍按默认拒绝）",
            list.join(", ")
        ));
    }
    let _ = UNATTENDED_ALLOW.set(list);
}

/// 该工具是否被用户的 `--unattended-allow` 显式放行。
///
/// **只看名单**：是否真的跳过审批由调用点决定（仅 `UnattendedDeny` 分支会问它），
/// 因此常驻模式（`Stdio`）即便带了参数也不会放宽任何东西。
pub(crate) fn unattended_allows(name: &str) -> bool {
    UNATTENDED_ALLOW
        .get()
        .map(|list| list.iter().any(|n| n == name))
        .unwrap_or(false)
}

pub(crate) fn set_include_partial_messages(on: bool) {
    INCLUDE_PARTIAL_MESSAGES.store(on, Ordering::Relaxed);
}

pub(crate) fn include_partial_messages() -> bool {
    INCLUDE_PARTIAL_MESSAGES.load(Ordering::Relaxed)
}

pub(crate) fn emit(line: Value) {
    // 任何 is_error 的 result 都意味着「本轮失败」⇒ 单发模式据此非 0 退出。
    if line.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        SINGLE_SHOT_FAILED.store(true, Ordering::Relaxed);
    }
    match output_mode() {
        // 常驻 / stream-json：每行一条 JSON 事件（现状）
        OutputMode::StreamJson => write_stdout_line(&line),
        // 单发 json：只落**最终 result** 一行（形状沿用既有 result 事件），其余事件不出 stdout
        OutputMode::Json => {
            if line.get("type").and_then(Value::as_str) == Some("result") {
                write_stdout_line(&line);
            }
        }
        // 单发 text：只把最终助手文本原样打出去（不带 JSON 包装）
        OutputMode::Text => {
            if line.get("type").and_then(Value::as_str) == Some("result") {
                if let Some(t) = line.get("result").and_then(Value::as_str) {
                    write_stdout_text(t);
                }
            }
        }
    }
}

pub(crate) fn write_stdout_line(v: &Value) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{v}");
    let _ = lock.flush();
}

/// 把一段文本原样写到 stdout（末尾没有换行就补一个）。
pub(crate) fn write_stdout_text(t: &str) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = write!(lock, "{t}");
    if !t.ends_with('\n') {
        let _ = writeln!(lock);
    }
    let _ = lock.flush();
}

/// 主循环空闲轮的间隔（2026-10-06）：只为及时发现「**回合外**改了 MCP 配置」——
/// 收到 user 消息那条路要等用户先提问才发现，那已经太晚（工具表已定死，只能白答一轮再重启）。
/// 1s 落在「用户改完文件 → 按下提问」的典型间隔之内；空闲时每拍两次 `metadata()`，开销可忽略。
pub(crate) const MCP_WATCH_TICK: Duration = Duration::from_millis(1000);

/// MCP 配置改动 → 交给前端在合适的时机重启 agent（2026-10-06）。
///
/// **一个进程只报一次**：报过就把 watch 丢掉（`Option` 置 `None`）—— 之后连这个函数都不会再
/// 被调用，前端也不会重复重启。新进程重新拍快照，只有**又**改了才会再报。
///
/// `idle = true` 表示「这拍是 agent 空闲时打的」，前端的处置**不同**：
///   · `idle: true` ⇒ 此刻没有回合在跑，**立即重启**（回合外改动应当零代价生效，不必白答一轮）；
///   · 不带 `idle`  ⇒ 这拍是收到 user 消息时打的（回合刚开），**等本回合 `result` 收尾**再重启。
/// 这个判据不依赖前端的 `isStreaming` / `agentState`：agent 侧的空闲分支**只可能**在真空闲时
/// 进入（`run_query` 同步阻塞主循环，期间根本不会超时醒来），所以 `idle` 是可靠的。
pub(crate) fn mcp_config_changed_event(watch: &mut Option<crate::mcp::ConfigWatch>, idle: bool) -> Option<Value> {
    let changed = watch.as_mut()?.changed();
    if changed.is_empty() {
        return None;
    }
    *watch = None; // 只报一次 ⇒ 之后不再碰文件系统
    crate::log::info(format!(
        "MCP 配置已改动（{}）—— 空闲={idle}，交由前端重启 agent",
        changed.join(" / ")
    ));
    Some(json!({
        "type": "system",
        "subtype": "mcp_config_changed",
        "files": changed,
        "idle": idle,
    }))
}

/// 组装一条 `stream_event` 增量行；`--include-partial-messages` 关闭时返回 `None`
/// （单发默认关 ⇒ 不出增量，只出最终完整消息；常驻恒开 ⇒ 逐字节不变）。
///
/// 抽成纯函数是为了单测能直接钉住「开关 gating + 行的形状」，不必去捕获进程 stdout。
/// 形状沿用既有 stream-json 形态（`{"type":"stream_event","event":{…}}`）—— 既有消费者
/// （前端 `cli-output` 的 `data.type === "stream_event"`）按此解析，**字段一个不改**。
pub(crate) fn stream_event_line(event: Value) -> Option<Value> {
    if !include_partial_messages() {
        return None;
    }
    Some(json!({ "type": "stream_event", "event": event }))
}

pub(crate) fn emit_stream_event(event: Value) {
    // 每行 flush 由 write_stdout_line 保证（emit → write_stdout_line）：无头管道下增量必须
    // 当场可见，不能被行缓冲吞。—。否则「流式」名不副实。
    if let Some(line) = stream_event_line(event) {
        emit(line);
    }
}

/// 命令类工具的**实时输出**回传（2026-09-30）：把一次工具调用的 stdout / stderr 分片
/// 逐条 emit 出去；宿主只转发以 `{` 开头的行 ⇒ 一行一条 JSON，前端按 `tool_use_id`
/// 找到那张命令卡并**追加**输出（见 app/src/main.ts 的 `cli-output` 监听）。
///
/// **为什么是一个回调**：真正读管道的是 `tools.rs` 的 drain 线程，而 `emit()` 是本文件的
/// 私有函数 —— 用 `tools::Ctx::tool_output` 把两者缝起来，闭包里绑死 `tool_use_id`，
/// 于是 `tools.rs` 完全不必知道协议长什么样（它只认识 `sink(stream, chunk)`）。
pub(crate) fn tool_output_sink(tool_use_id: &str) -> crate::tools::ToolOutputSink {
    let id = tool_use_id.to_string();
    Arc::new(move |stream: &str, chunk: &str| {
        emit(json!({
            "type": "tool_output",
            "tool_use_id": id,
            "stream": stream,
            "chunk": chunk,
        }));
    })
}
