//! Live shell control + background commands / background subagents / turn-level cancel flag
//! (moved verbatim out of `lib.rs`).
//!
//! Split Batch 14: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod bg_runners; use bg_runners::*;` in `lib.rs`.

use crate::compaction::*;
use crate::context_budget::*;
use crate::thinking_config::*;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

// ── 运行中命令的实时控制 + 后台运行（2026-10-01，用户要求）──────────────
//
// 三条通路都拿 `tool_use_id` 当键（前端卡片上挂着 `data-tool-id`，多一层映射就多一
// 处能对不上的地方）：
//   · `SHELL_CONTROLS`  —— **正在跑**的命令（`run_shell` 每拍看它的两个标志）
//   · `BACKGROUND_CMDS` —— **已转后台**的命令（前端「待办清单」里那一区就是它）
//   · `BACKGROUND_DONE` —— 已完成、但**还没交给模型**的输出（攒着，下一轮带上）

/// 转后台时**一次性移交**的那一包东西（`run_shell` 的 `background` 分支构造它）。
///
/// 打成一个结构体而不是七参数：这里的字段全是「从 `run_shell` 手里拿走的所有权」，
/// 打包后调用点一眼能看出「这几样东西换了个主人」。
pub struct BackgroundJob {
    pub child: std::process::Child,
    /// 两个读线程。`Option` 是因为**「子进程退出后才转后台」**那条路（2026-10-03，管道被
    /// detached 进程攥着）可能已经有一个读线程结束了 —— 结束的没必要再移交。
    pub h_out: Option<std::thread::JoinHandle<String>>,
    pub h_err: Option<std::thread::JoinHandle<String>>,
    /// 解释器名（只进日志）
    pub prog: String,
    /// 命令原文（给用户看的那一行；入库前会截断）
    pub label: String,
    pub ctl: Arc<crate::tools::ShellControl>,
}

/// 正在执行的 shell 调用：`tool_use_id` → 控制块。
///
/// 只在 `run_one_tool` 里登记 / 注销，且只为 `Cmd` / `PowerShell` —— 其余调用点
/// （单测、子代理、后台复盘）拿到的 `Ctx::shell_control` 是 `None`，走不进来。
/// 走 `LazyLock` 而不是 `static Mutex<HashMap>`：`HashMap::new()` 在本仓的工具链上
/// **不是 const fn**，直接当 static 初值编译不过（`Mutex::new` 与 `Vec::new` 是）。
pub(crate) static SHELL_CONTROLS: std::sync::LazyLock<Mutex<HashMap<String, Arc<crate::tools::ShellControl>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// 已转后台的命令：后台 id → 给前端画那一行用的描述。同上走 `LazyLock`。
pub(crate) static BACKGROUND_CMDS: std::sync::LazyLock<Mutex<HashMap<String, BgCmd>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// 已完成、还没交给模型的后台输出（**按完成顺序**）。下一轮请求之前被取走。
pub(crate) static BACKGROUND_DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// CMD-116B：把 `BACKGROUND_CMDS` 的**实时**状态交给 `tools.rs` 的 S-5 轮询守卫。
///
/// `tools.rs` 反查不了本文件（`main` 是 `crate` 根，只能由它调进来），故由这里装一根
/// 函数指针（见 `main()` 里的 `tools::set_background_probe`）：`block_sleep_poll` 只在
/// 命中长等待命令时才问一句「现在有后台命令吗」，问不到一律放行。
pub(crate) fn any_background_cmd_running() -> bool {
    BACKGROUND_CMDS.lock().map(|m| !m.is_empty()).unwrap_or(false)
}

/// 后台命令的自增号（`bg_<pid>_<seq>`，形态同 `next_request_id`）
pub(crate) static BG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

// ── 后台子代理（§待办 3-28.7。026-11-15）────────────────────────────
//
// 为什么要有它：`Agent` 派出的子代理原先与本回合同生共死 —。回合收尾前它必须跑完。
// 20 轮的长活只能让主回合干等，用户也没法「先干别的，让它继续跑」。
// `background: true` 把整。`run_subagent` 挪到一条独立线程：
//   · 立刻回一。tool_result（模型知道「已派出」），本回合照常收尾。
//   · 状态进活动面板（`task_started` / `task_progress` / `task_done` 。`background: true`）；
//   · 报告攒进 `BACKGROUND_DONE`，在**下一次有工具调用的回。*并进 tool_result
//     —。与后台命令同一条通路，不新开第二套「异步结果怎么喂给模型」的机制。
//   · 三道闸一个不少：轮数 `MAX_SUBAGENT_ROUNDS`、预。`SUBAGENT_BUDGET_TOKENS`。
//     工具审批照旧（无人应就一直等，直到用户按停止 —— 见 `await_approval`）；
//   · 用户可一键终止（活动面板 。`tool_control` 。`stop_task`），每轮 / 每次工具调用前生效。

/// 正在跑的后台子代理：`task_id` 。状态。
pub(crate) static BG_TASKS: std::sync::LazyLock<Mutex<HashMap<String, BgTask>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// 一条后台子代理给前。/ 日志看的状态。
pub(crate) struct BgTask {
    /// 用户可见的短标签（`Agent` 。`description`。
    pub(crate) label: String,
    /// 角色名（`general` / `explore` …）
    pub(crate) role: String,
    /// 起点（epoch 毫秒。
    pub(crate) started_ms: i64,
    /// 终止标志（`route_tool_control` 置位，`run_subagent` 读）
    pub(crate) cancel: Arc<AtomicBool>,
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 当前在跑的后台子代理数（日志 / 单测用）。
pub(crate) fn background_subagent_count() -> usize {
    BG_TASKS.lock().map(|m| m.len()).unwrap_or(0)
}

/// 「本轮是否已追加过一条成长笔记」（2026-10-13 人格地基）：`PetGrowth` **每轮 ≤ 1 条**。
/// 每个 user 轮开始时复位（见提问循环里 `PET_GROWTH_USED_THIS_TURN.store(false, ..)`）；
/// 用进程级静态（与 `LAST_PUSH_NOTIFICATION` / `SHELL_CONTROLS` 同款）——「每轮」是主循环事实，
/// 不必塞进 `Ctx`。子代理拿不到桥（`PetGrowth` 在 `BRIDGE_TOOLS` 里被剔掉），故不受影响。
pub(crate) static PET_GROWTH_USED_THIS_TURN: AtomicBool = AtomicBool::new(false);

/// 一条后台命令给前端看的描述。
pub(crate) struct BgCmd {
    /// 发起它的那次工具调用 —— 前端按它把那张卡片标成「已在后台运行」。
    /// 当前只在登记时写入、由 id 键索引，字段本身暂未回读。
    #[allow(dead_code)]
    pub(crate) tool_use_id: String,
    /// 命令原文（已截断），保留给后续诊断展示。
    #[allow(dead_code)]
    pub(crate) label: String,
}

/// 接管一条要转后台的命令：**立刻**返回它的后台 id，收尾放到新线程里。
///
/// 三条纪律：
///   ① **不 kill** —— 「后台」的意思就是让它继续跑；
///   ② 收尾线程**仍在看 `ctl.stop`** —— 用户在「待办清单」里点取消时走的是**同一条**
///      通路（`route_tool_control` 按 id 置位），不必再单开一套「怎么把它杀掉」；
///   ③ 输出进 `BACKGROUND_DONE` **攒着**，不直接喂给模型 —— 主循环是单线程串行的，
///      从别的线程往里塞消息会撞坏 `emit` 的「stdout 一行一条 JSON」契约。
pub fn hand_off_to_background(job: BackgroundJob) -> String {
    let BackgroundJob { mut child, h_out, h_err, prog, label, ctl } = job;
    let id = format!("bg_{}_{}", std::process::id(), BG_SEQ.fetch_add(1, Ordering::Relaxed));
    // 命令进程的 PID（2026-10-08，用户要求「AI 跑的命令要能在任务管理器里找到」）：
    // 起的是 `cmd /C ...`，**真正干活的程序常常是它的孙进程**，而任务管理器默认只显示
    // 映像名（`cmd.exe`）、不显示命令行 ⇒ 用户找不到。把 PID 一起交出去，前端那一行就能
    // 显示「PID xxxxx」，用户按这个号在任务管理器里精确定位。
    let pid = child.id();
    let shown: String = label.chars().take(120).collect();
    if let Ok(mut m) = BACKGROUND_CMDS.lock() {
        m.insert(id.clone(), BgCmd { tool_use_id: ctl.tool_use_id.clone(), label: shown.clone() });
    }
    crate::emit(json!({
        "type": "system",
        "subtype": "background_started",
        "id": id,
        "pid": pid,
        "tool_use_id": ctl.tool_use_id,
        "label": shown,
    }));
    crate::log::info(format!("shell[{prog}] 转后台 id={id} pid={pid} cmd={shown}"));

    let id2 = id.clone();
    std::thread::spawn(move || {
        // CMD-028 P1-26：转后台的进程同样要按**整棵树**收（用户点取消时）。
        // 这里只 `Child::kill()` 会把 `npm run dev` 底下的 `node` 留在机器上 ——
        // 后台命令恰恰是最常见的那种「命令自己只是个壳」的形态。
        let mut tree = crate::process_tree::ProcessTree::attach(&child);
        // 等它退出 —— 每一拍看 `stop`：取消走的就是这个标志（与前台那套是同一份语义）
        let mut cancelled = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if ctl.stop.load(Ordering::Relaxed) {
                        tree.kill_all();
                        let _ = child.kill();
                        // 双保险：Job Object 终止失败（例如嵌套作业受限）时再按 pid 整树强杀。
                        crate::process_tree::kill_pid_tree(pid);
                        let _ = child.wait();
                        crate::log::info(format!(
                            "后台命令 {id2} 收到 stop，已强杀整棵进程树 pid={pid}"
                        ));
                        cancelled = true;
                        break None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(_) => break None,
            }
        };
        // 后台进程**自己跑完了** ⇒ 它启动的常驻服务是用户要的，解除武装。
        tree.disarm();
        // **有界**收尾：读线程等的是管道 EOF，而写端可能被别的进程攥着（detached 常驻进程）
        // ⇒ 无限 `join()` 会把这条后台命令永远挂在「运行中」。宽限期内读不完就放弃它的输出
        //（那部分早已经实时流回传过），让这条后台命令正常收口。
        let stdout = crate::tools::join_within(h_out, crate::tools::OUTPUT_JOIN_GRACE);
        let stderr = crate::tools::join_within(h_err, crate::tools::OUTPUT_JOIN_GRACE);
        let code = status.and_then(|s| s.code());

        let mut text = format!("[background command {id2}] {label}\n");
        if cancelled {
            text.push_str("(cancelled by the user — process killed)\n");
        }
        match code {
            Some(c) => text.push_str(&format!("exit code: {c}\n")),
            None if !cancelled => text.push_str("exit code: (none)\n"),
            None => {}
        }
        if !stdout.trim().is_empty() {
            text.push_str(&stdout);
            if !text.ends_with('\n') {
                text.push('\n');
            }
        }
        if !stderr.trim().is_empty() {
            text.push_str("[stderr]\n");
            text.push_str(&stderr);
        }

        // ── 后台输出**也必须过预算**（2026-10-02 补，backlog M2-16）──────────────
        // 这条路径原先把 stdout + stderr **原样拼接**就交给模型，**一次 `apply_budget`
        // 都没走**（前台工具结果走的是 `run_one_tool` 里那个唯一出口）。而它拼进的是
        // **已有 `tool_result` 的文本内部** ⇒ 等于按字节直接进上下文。
        // 实测事故：一条 `EdgeMap` 逐像素循环的 PowerShell 刷出 **512 KB stderr**
        // （524342B），history 一步从 `361,129 字` 涨到 **`841,816 字`**；此后每一轮都
        // 贴着丢弃水位、压缩每轮触发 ⇒ 前缀每轮全废（4 次请求 ≈ 71 万 miss token）。
        // 超过阈值时与前台同款：全文落盘，上下文只留头 + 尾 + 说明（模型要全文自己
        // `Read` / `Grep` 那个落盘文件）。
        let text = crate::tools::apply_budget(&format!("{prog} (background)"), text);

        // 这里记的是**原始**字节数（诊断依据），过预算与否看上面 `apply_budget` 自己那行日志。
        crate::log::info(format!(
            "shell[{prog}] 后台完成 id={id2} exit={code:?} cancelled={cancelled} \
             stdout={}B stderr={}B",
            stdout.len(),
            stderr.len()
        ));
        if let Ok(mut m) = BACKGROUND_CMDS.lock() {
            m.remove(&id2);
        }
        if let Ok(mut m) = SHELL_CONTROLS.lock() {
            m.remove(&ctl.tool_use_id);
        }
        // 攒着，等下一轮请求带上（见 `take_background_results`）
        if let Ok(mut v) = BACKGROUND_DONE.lock() {
            v.push(text);
        }
        crate::emit(json!({
            "type": "system",
            "subtype": "background_done",
            "id": id2,
            "tool_use_id": ctl.tool_use_id,
            "label": label,
            "exit_code": code,
            "cancelled": cancelled,
        }));
    });
    id
}

/// 处理前端发来的 `tool_control`（2026-10-01）。返回是否认领了这条消息。
///
/// 动作：`background` = 把**正在跑**的某条命令转后台；`stop` = 把某条命令杀掉
/// （后台的也算 —— 它仍在看同一个标志）；`stdin` = 把用户在终端里键入的字符
/// （2026-10-05，`data` 字段）灌进那条命令子进程的 stdin。**认不出来的动作一律忽略**
/// （认领但不报错）：这条通路以后还会加动作，老前端发来未知动作不该把 agent 搞挂。
pub(crate) fn route_tool_control(msg: &Value) -> bool {
    if msg.get("type").and_then(Value::as_str) != Some("tool_control") {
        return false;
    }
    let action = msg.get("action").and_then(Value::as_str).unwrap_or("");
    let id = msg.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
    // 后台子代理的终止（§待。3-28.7）：。`task_id` 寻址（兼容老前端只。tool_use_id），
    // 置位。`run_subagent` 在下一个检查点收工。*先于**。id 判断 —。这条动作不需。tool_use_id。
    if action == "stop_task" {
        let task = msg.get("task_id").and_then(Value::as_str).unwrap_or(id);
        let found = BG_TASKS.lock().ok().and_then(|m| {
            m.get(task).map(|t| {
                (
                    t.label.clone(),
                    t.role.clone(),
                    t.started_ms,
                    Arc::clone(&t.cancel),
                )
            })
        });
        match found {
            Some((label, role, started_ms, flag)) => {
                flag.store(true, Ordering::Relaxed);
                crate::log::info(format!(
                    "tool_control: 后台子代理 {task}（{label}，role={role}，已跑 {}s）收到终止请求",
                    (now_ms() - started_ms).max(0) / 1000
                ));
            }
            None => crate::log::warn(format!(
                "tool_control: stop_task 找不到在跑的后台子代理（task={task}）—— 忽略"
            )),
        }
        return true;
    }
    if id.is_empty() {
        return true;
    }
    let ctl = SHELL_CONTROLS.lock().ok().and_then(|m| m.get(id).cloned());
    match (action, ctl) {
        ("background", Some(c)) => {
            c.background.store(true, Ordering::Relaxed);
            crate::log::info(format!("tool_control: 命令 {id} 转后台"));
        }
        ("stop", Some(c)) => {
            c.stop.store(true, Ordering::Relaxed);
            crate::log::info(format!("tool_control: 命令 {id} 停止"));
        }
        ("stdin", Some(c)) => {
            // 交互式终端（2026-10-05）：把用户键入的字符灌进子进程 stdin。
            // **不逐次记日志** —— 每个按键一行会把 agent 日志冲垮。
            let data = msg.get("data").and_then(Value::as_str).unwrap_or("");
            c.write_stdin(data.as_bytes());
        }
        _ => crate::log::warn(format!(
            "tool_control: 动作 `{action}` 找不到对应的运行中命令（id={id}）—— 忽略"
        )),
    }
    true
}

/// 取走「已完成但还没交给模型」的后台输出（按完成顺序）。没有就返回空。
pub(crate) fn take_background_results() -> Vec<String> {
    BACKGROUND_DONE
        .lock()
        .map(|mut v| std::mem::take(&mut *v))
        .unwrap_or_default()
}

/// 本进程的会话 id。`--resume` 时由检查点里的原 id 提前写入（见 `adopt_session_id`），
/// 于是续跑进程的 `system/init` / `result` / 日志归因与被打断的那次**用同一个 id**。
pub(crate) static SESSION_ID: OnceLock<String> = OnceLock::new();

/// 本进程的**会话 id**（A11，2026-09-20）：进程启动时生成一次，此后全程不变。
///
/// 形态 `sess_<pid>_<启动时刻 epoch 毫秒>`：进程内唯一、可读、**不引 chrono / uuid**。
/// **它的语义是「一次 agent 运行」**，不是「一段对话」：宿主重启 agent（换模型 / 换思考档 /
/// 换工作区 / 回退时取消流式……）就是新会话。历史仍由前端经 `set_history` 灌进来
/// （§11 规则 30）—— 这个 id 不改那套机制，它只负责**归因**：stdout 的每条消息、agent 落盘
/// 日志、前端的用量记录三者从此能对上「哪些东西属于同一次 agent 运行」。
///
/// 为什么要有个 id 而不是继续用 `""`：`""` 让「本轮属于哪次运行」在日志里无法区分 ——
/// 排查「两轮之间发生了什么」时只能靠时间戳猜。
///
/// **覆盖范围（别误读）**：带 session 归因的是 `system/init`、`result`（成功与出错两条）、
/// 权限 hook 的 payload 与启动日志行。`task_id`（子代理 / 技能）**仍是**进程内短计数
/// `task-1` / `skill-1` —— 它会出现在给模型看的回灌文本里，短才好读（见约束②），
/// 所以不往里塞 session 前缀。
pub(crate) fn session_id() -> &'static str {
    SESSION_ID.get_or_init(|| {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("sess_{}_{}", std::process::id(), ms)
    })
}

/// 把本进程的会话 id 钉成检查点里的那个。**必须在任何 `session_id()` 调用之前**执行，
/// 否则 `OnceLock` 已定型，返回可读错误（调用方在启动阶段处理）。
pub(crate) fn adopt_session_id(id: String) -> Result<(), String> {
    SESSION_ID
        .set(id)
        .map_err(|_| "会话 id 已被占用（--resume 必须在首次使用前完成）".to_string())
}

/// system/init —— 前端据此把 agentState 从 starting 推进到 idle。
///
/// 超出 `LISTING_BUDGET_CHARS` 的技。*不会进系统提示词**，模型根本不知道它们存在 —。
/// 所以这件事必须可观测（启动日志 + 界面提示），不能只留在清单末尾那句英文里。
pub(crate) static SKILLS_LISTING: OnceLock<crate::skills::ListingStats> = OnceLock::new();

/// `--mcp-server` 的原样值（进程级只读）。
///
/// §待办 3-28.10 ①：技。fork 子代理默。*不接。*（主循环那条 `&mut McpSet` 归主线程），
/// 但开启「技能记忆」后它的 `Remember` 必须写到宿主。做法与复盘 fork 相同 —。
/// **自建一条短命桥**（多起一。`lunac.exe --mcp-server`，握完手就退出）。
pub(crate) static MCP_SERVER_SPEC: OnceLock<String> = OnceLock::new();

pub(crate) fn set_mcp_server_spec(spec: Option<&str>) {
    if let Some(spec) = spec.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = MCP_SERVER_SPEC.set(spec.to_string());
    }
}

/// 技能记忆写入用的桥；连不上就返。`None`（调用方照旧跑，只是写不进记忆）。
pub(crate) fn connect_memory_bridge() -> Option<crate::mcp::McpSet> {
    let spec = MCP_SERVER_SPEC.get()?;
    let set = crate::mcp::McpSet::connect(
        Some(spec.as_str()),
        &[],
        &[],
        Vec::new(),
        None,
        crate::sampling_handler_for,
    );
    if set.has_lunac() {
        Some(set)
    } else {
        crate::log::warn("技能记忆：MCP 桥没连上，Remember 写不进技能命名空间");
        None
    }
}

/// system/init —— 前端据此把 agentState 从 starting 推进到 idle。
/// 真实 CLI 每轮查询都会发一次，这里保持一致；`tools` 上报本轮可用工具名。
pub(crate) fn emit_init(model: &str, tool_names: &[String], system_prompt: &str, ctx_block: Option<&Value>) {
    let skills_stats = SKILLS_LISTING.get().copied().unwrap_or_default();
    let mut payload = json!({
        "type": "system",
        "subtype": "init",
        "session_id": session_id(),
        "model": model,
        "crate::tools": tool_names,
        // 后端兼容追加：本次运行选中的路由档位（clean_core / guided_core / desktop_full），
        // 前端只做展示，不参与任何路由决策。
        "tool_profile": crate::harness::ToolProfile::from_env().as_str(),
        // §待办 3-28.8 上下文水位条：把**同一份常。*发给界面 —。阈值只有一处定。
        // （`ELIDE_RATIO` / `DROP_RATIO`），前端不复制数字、也不自己估预算。
        "max_context_tokens": max_context_tokens(),
        "context_window": max_context_tokens(),
        "system_prompt_chars": system_prompt.chars().count(),
        "elide_ratio": ELIDE_RATIO,
        "summary_ratio": SUMMARY_RATIO,
        "drop_ratio": DROP_RATIO,
        // §待办 3-28.11 技能清单预算：`omitted > 0` = 有技能没进清单（界面该给提示）。
        "skills_listing": {
            "total": skills_stats.total,
            "listed": skills_stats.listed,
            "omitted": skills_stats.omitted(),
            "budget_chars": crate::skills::LISTING_BUDGET_CHARS,
        },
    });
    if let Some(map) = payload.as_object_mut() {
        if let Value::Object(stats) = init_prompt_stats(system_prompt, ctx_block) {
            for (key, value) in stats {
                map.insert(key, value);
            }
        }
    }
    crate::emit(payload);
}

/// `system/init` 。**SYSTEM / CONTEXT** 两栏（§待。3-28.12 ①）。
///
/// **口径决定。026-11-16。*：只。*字符。+ SHA-256 + 是否存在**，不发正。—。
/// 系统提示词里可能含用户的人格 / 记忆原文，界面没有逐字阅读它的需求；
/// 真要核对完整请求体可开 `LUNAC_DUMP_API`（那条调试链路本来就有）。
/// 哈希让「前缀缓存为什么失效」可被界面看见：同一份提示词 。同一串哈希。
pub(crate) fn init_prompt_stats(system_prompt: &str, ctx_block: Option<&Value>) -> Value {
    let (context_chars, context_sha, present) = match ctx_block {
        Some(block) => {
            let text = block.to_string();
            (
                text.chars().count() as u64,
                sha256_hex(text.as_bytes()),
                true,
            )
        }
        None => (0, String::new(), false),
    };
    json!({
        "system_prompt": {
            "chars": system_prompt.chars().count() as u64,
            "sha256": sha256_hex(system_prompt.as_bytes()),
        },
        "context_block": {
            "present": present,
            "chars": context_chars,
            "sha256": context_sha,
        },
    })
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// ── 回合级取消标志（CMD-038，2026-11-25）────────────────────────────
//
// 为什么需要它：原来「停止」只靠两条慢通路收口 —— 审批卡被 deny（立即）与
// 轮首 / 轮末安全点（**必须等当前这一轮请求、这条命令跑完**）。用户在长回复流式
// 期间按停止，界面要干等到下一次模型输出边界才动，实测能到十几秒。
//
// 现在 stdin 线程收到 `pause` 就**立刻**置位本标志，三处消费：
//   · SSE 读循环：`recv_timeout` 切成 100ms 片，每片看一次 ⇒ 停掉在飞的请求；
//   · 退避重试的 `sleep`：同样切片 ⇒ 停掉「正在等 8 秒后重试」；
//   · 前台 `ForkSpec.cancel`：前台子代理每轮 / 每次工具前都看它 ⇒ 一并收手。
//
// 复位点只有一个：`run_query` 入口（新一轮不可能一上来就该被取消）。
pub(crate) static TURN_CANCEL: AtomicBool = AtomicBool::new(false);

/// `TURN_CANCEL` 的**共享句柄**。存在理由只有一个：`ForkSpec.cancel` 的类型是
/// `Option<Arc<AtomicBool>>`（后台子代理要跨线程持有），静态原子量给不出 `Arc`。
///
/// 它**不是第二份事实**：除了下面这对函数，全仓没有任何地方写它 ——
/// `turn_cancelled()` 也只读 `TURN_CANCEL`，两者由同一对函数同步翻转。
pub(crate) static TURN_CANCEL_HANDLE: std::sync::LazyLock<Arc<AtomicBool>> =
    std::sync::LazyLock::new(|| Arc::new(AtomicBool::new(false)));

/// **此刻是否有一轮真的在跑**（CMD-053）。
///
/// 为什么需要它：stdin 线程收到 `pause` 时只知道「用户按了停止」，不知道主循环是在
/// 某一轮里（会自己收口并发 `result`）还是已经空闲（那一轮早结束了、`result` 已经
/// 发过）。空闲时不做任何事的话，前端永远等不到那条 `result` —— 用户看到的就是
/// 「正在停止…」一直转下去。
///
/// 置位 / 复位由 [`TurnActiveGuard`] 独占（RAII，`run_query` 进出各一次），所以
/// 「忘记复位」这种退化的后果被限制在「多补发一条 `stopped`」，而不是永久卡住。
pub(crate) static TURN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// `TURN_ACTIVE` 的 RAII 守卫：`run_query` 一进就建，怎么退出都会复位。
///
/// `Drop` 而不是在每个 `break` / `return` 前面手写复位：`run_query` 里有十几处收口
/// 分支（错误收尾、预算撞顶、轮次硬停、用户暂停…），漏一处就等于「空闲也说自己在跑」，
/// 而那正好把上面那条兜底挡掉。
pub(crate) struct TurnActiveGuard;

impl TurnActiveGuard {
    pub(crate) fn arm() -> Self {
        TURN_ACTIVE.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for TurnActiveGuard {
    fn drop(&mut self) {
        TURN_ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// 此刻是否有一轮在跑（只有 stdin 线程那条兜底路径会问）。
pub(crate) fn turn_active() -> bool {
    TURN_ACTIVE.load(Ordering::SeqCst)
}

/// 「本轮被用户停掉」的唯一置位入口（stdin 线程调用）。
pub(crate) fn request_turn_cancel() {
    TURN_CANCEL.store(true, Ordering::SeqCst);
    TURN_CANCEL_HANDLE.store(true, Ordering::SeqCst);
}

/// 唯一复位入口（`run_query` 入口调用）。
pub(crate) fn clear_turn_cancel() {
    TURN_CANCEL.store(false, Ordering::SeqCst);
    TURN_CANCEL_HANDLE.store(false, Ordering::SeqCst);
}

/// 本轮是否已经被要求停下。
pub(crate) fn turn_cancelled() -> bool {
    TURN_CANCEL.load(Ordering::SeqCst)
}

/// 前台子代理的取消句柄（`ForkSpec.cancel` 用）。
///
/// 也供 `tools::SandboxExec` 使用（CMD-040）：沙箱执行看的是**这一个**回合取消位 ——
/// 它只能有一处真相源，`tools.rs` 自己再存一份就必然与 `turn_cancelled()` 漂移。
pub(crate) fn turn_cancel_handle() -> Arc<AtomicBool> {
    Arc::clone(&TURN_CANCEL_HANDLE)
}

/// 取消检查的时间片。100ms 是「用户按下去到界面感觉到」与「空转开销」的折中：
/// 一个回合最多几次读等待，100ms 一次 `load` 的代价可以忽略。
pub(crate) const CANCEL_SLICE: Duration = Duration::from_millis(100);

/// 睡 `total`，但每 [`CANCEL_SLICE`] 看一次 `TURN_CANCEL`。
///
/// 返回 `true` = **被取消**（调用方必须立刻收口，不要再发请求 / 再等下一次重试）。
pub(crate) fn sleep_or_cancel(total: Duration) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if turn_cancelled() {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep((deadline - now).min(CANCEL_SLICE));
    }
}

/// CMD-100: result of [`send_with_header_timeout`].
pub(crate) enum SendOutcome {
    /// HTTP headers arrived; the body can be read as SSE.
    Response(reqwest::blocking::Response),
    /// No headers within [`HEADER_TIMEOUT_SECS`] — a transient failure worth retrying.
    TimedOut,
    /// The user pressed Stop while the request was waiting for headers.
    Cancelled,
    /// Builder-class error (bad URL / TLS config): retrying cannot succeed.
    BuilderFailed(String),
    /// Network-layer failure (connect / reset / client timeout): retryable.
    Failed(String),
}

/// CMD-100: execute `req.send()` on a worker thread and wait at most `timeout` for the
/// response **headers**, polling the turn-cancel flag every [`CANCEL_SLICE`].
///
/// Why a worker thread: `reqwest 0.12`'s blocking client only exposes a whole-request
/// timeout (`REQUEST_TIMEOUT_SECS` = 1800s), so a silent TTFB hang would block the turn
/// for up to 30 minutes. Waiting on an `mpsc::Receiver` lets us bound the header phase at
/// 90s **and** keep the Stop button responsive during TTFB.
pub(crate) fn send_with_header_timeout(
    req: reqwest::blocking::RequestBuilder,
    timeout: Duration,
) -> SendOutcome {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(req.send());
    });
    let mut waited = Duration::ZERO;
    loop {
        if turn_cancelled() {
            return SendOutcome::Cancelled;
        }
        match rx.recv_timeout(CANCEL_SLICE) {
            Ok(Ok(response)) => return SendOutcome::Response(response),
            Ok(Err(err)) => {
                // 在这里就展开 `source()` 链：转成 String 之后链条就没了，
                // 下游只能看到「error sending request」这一句。
                let detail = describe_reqwest_error(&err);
                return if err.is_builder() {
                    SendOutcome::BuilderFailed(detail)
                } else {
                    SendOutcome::Failed(detail)
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                waited += CANCEL_SLICE;
                if waited >= timeout {
                    return SendOutcome::TimedOut;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return SendOutcome::Failed("请求线程异常退出（未返回响应）".to_string());
            }
        }
    }
}

/// 停掉**所有前台** shell 命令（`pause` 时调用）。
///
/// 「前台」的判据是 `handed_off == false`：已移交后台的命令要活过本回合，用户是
/// 从待办清单里单独取消它，不能被一次「停止」顺手杀掉（那正是「后台」的意思）。
/// 返回置位的条数（只进日志）。
pub(crate) fn stop_foreground_shells() -> usize {
    let ctls: Vec<Arc<crate::tools::ShellControl>> = match SHELL_CONTROLS.lock() {
        Ok(m) => m.values().cloned().collect(),
        Err(_) => return 0,
    };
    let mut stopped = 0usize;
    for ctl in ctls {
        if !ctl.handed_off.load(Ordering::Relaxed) {
            ctl.stop.store(true, Ordering::Relaxed);
            stopped += 1;
        }
    }
    stopped
}

/// 把队列里**已经到达**的 `pause` 丢掉，其余消息原样留给主循环。
///
/// 为什么要它：快速取消会抢在 `drain_steering` 之前收口本回合，那条 `pause` 就留在
/// 队列里了 —— 不清理的话**下一次提问**会在轮首安全点立刻自我暂停（用户看到的是
/// 「刚发出去就被停」）。返回丢弃的条数。
pub(crate) fn drain_cancelled_pauses(rx: &mpsc::Receiver<Value>, backlog: &mut VecDeque<Value>) -> usize {
    let mut dropped = 0usize;
    loop {
        match rx.try_recv() {
            Ok(msg) => match stdin_kind(&msg) {
                StdinKind::Pause => dropped += 1,
                _ => backlog.push_back(msg),
            },
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
    dropped
}
