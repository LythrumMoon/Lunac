// core-agent/src/tools_sandbox.rs
// Batch 10 (from tools.rs, pure mechanical move, zero behavior change): SandboxExec (CMD-040)
// + sandbox degradation / blocked-toolchain hint helpers.
//
// Every line below is moved verbatim from tools.rs; logic / error text / embedded tests unchanged.
// tools.rs re-exports so all callers stay untouched.

use std::io::Read;
use std::process::{ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::tools::{
    effective_cwd, resolve, str_arg, write_blocked, Ctx, ShellControl, ToolOutputSink,
    CMD_MAX_TIMEOUT_MS, CMD_TIMEOUT_MS, MAX_PIPE_BYTES, OUTPUT_JOIN_GRACE, SHELL_STRIPPED_ENV_VARS,
};
use crate::tools_repomap::apply_budget;
use crate::tools_r4::r4_guard_command;
use crate::tools_shell::sandbox_degradation_tail_for;

// ── SandboxExec（CMD-040，2026-12-29）────────────────────────────

/// 内核沙箱里跑一条命令。
///
/// 与 `Cmd` 的区别**不在命令文本上**：`bash_safety` 只看命令长什么样，这一件换的是
/// 进程拿到手的令牌（AppContainer / 受限令牌 / job_only，见 `sandbox_win.rs`）。
/// 输出第一行恒为 `[sandbox: <实际级别> | mode=… | net=… | exit=…]`，
/// 第三行起是 `honesty_note()`（这一级到底管住了什么、没管住什么）——
/// **降级必须让模型看见**，否则它会按「已经隔离」去描述这次运行。
pub(crate) fn sandbox_exec(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let command = str_arg(input, "command")?;
    // `SandboxExec` 也纳入统一命令硬闸（A-R4-1）：沙箱挡的是权限，挡不住
    // 「在权限范围之内读凭据 / 删系统目录」。这一条与 `Cmd` / `PowerShell` 同源。
    r4_guard_command(ctx, "SandboxExec", &command)?;
    let bypass = input
        .get("bypass_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mode_raw = input
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("workspace-write");
    let mode = crate::sandbox_win::SandboxMode::parse(mode_raw).ok_or_else(|| {
        format!(
            "invalid mode \"{mode_raw}\": use read-only, workspace-write or full-access"
        )
    })?;
    let network = input
        .get("network")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if network && !bypass {
        return Err(
            "SandboxExec: outbound network requires `bypass_sandbox: true` so the user sees an \
             explicit approval card; the default sandbox is workspace-write with no network."
                .into(),
        );
    }
    if mode == crate::sandbox_win::SandboxMode::FullAccess && !bypass {
        return Err(
            "SandboxExec: mode=full-access disables filesystem confinement. Pass \
             `bypass_sandbox: true` and get an explicit user approval; the default \
             workspace-write mode keeps the workspace as the only writable root."
                .into(),
        );
    }
    let timeout = input
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(CMD_TIMEOUT_MS)
        .clamp(1_000, CMD_MAX_TIMEOUT_MS);
    let cwd = match input.get("cwd").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() => Some(resolve(ctx, raw)),
        _ => Some(effective_cwd(ctx)),
    };
    if let Some(dir) = cwd.as_ref() {
        if !dir.is_dir() {
            return Err(format!("cwd is not a directory: {}", dir.display()));
        }
    }

    // 写类判定：只有 `read-only` 之外的两档才受「只读档 / 计划相位」拦（只读档**正好**
    // 是这两道闸想要的语义，所以照跑 —— 那是沙箱自己关得住的东西）。
    if mode != crate::sandbox_win::SandboxMode::ReadOnly {
        if let Some(why) = write_blocked(ctx, "SandboxExec") {
            return Err(why);
        }
    }

    // 命令文本仍然过一遍 `bash_safety`：沙箱挡的是权限，挡不住「在权限范围之内删掉
    // 整个工作区」。这一条只是**告警**（审批卡上已经给用户看过），不在这里拦。
    let report = crate::bash_safety::analyze(&command);
    if !report.dangerous.is_empty() {
        crate::log::warn(format!(
            "SandboxExec 危险命令（{}）：{}",
            report.dangerous.join(" / "),
            command.chars().take(120).collect::<String>()
        ));
    }
    // 永远给一个可写根（= 当前工作区）。`FullAccess` 也不能用 `None` 把文件系统
    // 约束整个关掉：越界需要 `bypass_sandbox: true` + 人工审批，而不是隐式全开。
    let workspace = Some(effective_cwd(ctx));
    let mut spec = crate::sandbox_win::SandboxSpec::new(mode, network, workspace);
    // P0.1：这条命令的 `lpCurrentDirectory` 与工作区根可能不是同一个目录
    // （`cwd` 参数覆盖 / worktree）⇒ 把真实 cwd 交给沙箱准备，缺的那条只读 ACE 由它补。
    spec.cwd = Some(cwd.clone().unwrap_or_else(|| effective_cwd(ctx)));
    let sandbox = crate::sandbox_win::Sandbox::prepare(spec);

    // 取消源：直接读这次调用的 `ShellControl`（前端「停止」位）+ 本回合取消位。
    let cancel = PolledCancel {
        ctl: ctx.shell_control.clone(),
        turn: crate::turn_cancel_handle(),
    };
    // 实时输出（与 `Cmd` 同一套 sink，见 `Ctx::tool_output`）：沙箱是一次性抓完再切片的，
    // 所以按行切给 sink —— 只影响「什么时候看见」，最终文本仍是同一份。
    let sink = ctx.tool_output.clone();

    let outcome = crate::sandbox_win::exec(
        &sandbox,
        &command,
        cwd.as_deref(),
        Duration::from_millis(timeout),
        MAX_PIPE_BYTES,
        &cancel,
    )?;

    // 实时回传：与 `Cmd` 同一套 sink（前端命令卡边跑边看）。
    if let Some(sink) = sink.as_ref() {
        for line in outcome.stdout.split_inclusive('\n') {
            sink("stdout", line);
        }
        for line in outcome.stderr.split_inclusive('\n') {
            sink("stderr", line);
        }
    }

    // Batch 24·M1#3：整段降级说明每进程只播一次；之后成功调用只留一行 header。
    let first_degradation_warning =
        crate::sandbox_win::claim_degradation_warning(outcome.meta.level);
    let mut text = outcome.header(mode, network);
    text.push('\n');
    if first_degradation_warning {
        text.push_str(&sandbox.honesty_note());
        text.push('\n');
        // 降级到「没有内核边界」那一级时，头部的 `mode=` / `net=` 只是**请求的档位**，
        // 没有任何东西在执行它 —— 这一句必须单独出现，否则模型会拿 `mode=read-only`
        // 当既成事实（那一行本身是准确的，但它回答的是「要什么」，不是「关住了什么」）。
        if !outcome.meta.level.is_kernel_confined() {
            text.push_str(
                "[sandbox] mode= and net= above are the REQUESTED profile; this level does not \
                 enforce either of them.\n",
            );
        }
    }
    if outcome.meta.truncated {
        text.push_str(&format!(
            "[output truncated at {MAX_PIPE_BYTES} bytes per stream; rerun with a narrower command]\n"
        ));
    }
    if !outcome.stdout.is_empty() {
        text.push_str(&outcome.stdout);
        if !outcome.stdout.ends_with('\n') {
            text.push('\n');
        }
    }
    if !outcome.stderr.is_empty() {
        text.push_str("[stderr]\n");
        text.push_str(&outcome.stderr);
        if !outcome.stderr.ends_with('\n') {
            text.push('\n');
        }
    }
    // 诚实降级提示只跟这一次 `tool_result` 走（尾部），不进系统提示词前缀。
    if let Some(tail) = sandbox_degradation_tail_for(
        outcome.meta.level,
        outcome.meta.exit_code,
        first_degradation_warning,
    ) {
        text.push_str(&tail);
        text.push('\n');
    }
    Ok(apply_budget("SandboxExec", text))
}

/// `SandboxExec` 的取消源：**直接轮询**这次调用的控制块。
///
/// 为什么不复用 `sandbox_win::ShellCancel`：`ShellControl.stop` 是 `AtomicBool`（不是
/// `Arc<AtomicBool>`）—— 前端置位的是**那一个**原子量，拷贝一份读数永远不会变化。
/// 所以这里持有 `Arc<ShellControl>` 的共享所有权、每次询问时现读（25ms 一次，代价可以忽略）。
pub(crate) struct PolledCancel {
    pub(crate) ctl: Option<Arc<ShellControl>>,
    pub(crate) turn: Arc<AtomicBool>,
}

impl crate::sandbox_win::CancelFlag for PolledCancel {
    fn stop(&self) -> bool {
        // CMD-053：改用控制块的统一判据 —— 回合级取消位要么走控制块、要么走下面
        // 那条 `turn`（两者指向同一份真相源），这里不能只读 `stop`。
        self.ctl
            .as_ref()
            .map(|c| c.is_stopped())
            .unwrap_or(false)
    }

    fn turn_cancelled(&self) -> bool {
        self.turn.load(Ordering::Relaxed)
    }
}

/// 起进程 → 读干输出 → 超时 kill → 拼结果文本。
/// `label` = 命令原文（截断后给「待办清单」里的后台区显示）—— 只用于转后台那一条路，
/// 其余情况一个字都不用。传进来而不是从 `cmd` 反推：`cmd` 是拼好的 `Command`，
/// 从它取原文要跨平台拆引号，得不偿失。
pub(crate) fn run_shell(ctx: &Ctx, cmd: &mut Command, timeout: u64, label: &str) -> Result<String, String> {
    let prog = cmd.get_program().to_string_lossy().to_string();
    // 交互式终端（2026-10-05）：只有装了控制块（= 有前端在看着这次调用）才把 stdin
    // 接成管道，让用户能把键入送进子进程；否则保持 `Stdio::null()`，与改造前逐字节一致
    //（单测 / 子代理 / 后台复盘都走后者）。
    let interactive = ctx.shell_control.is_some();
    // 有效工作目录（进了 worktree 就是 worktree 里，见 `effective_cwd`）——
    // 先绑定再借用，别让临时值只在链式调用里活。
    let shell_cwd = effective_cwd(ctx);
    cmd.current_dir(&shell_cwd)
        .stdin(if interactive { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // CMD-068：宿主私有变量（尤其是 `LUNAC_AI_CONFIG`）不得随 shell 命令下传 ——
    // 子进程（`cargo test` / 旧测试二进制 / 任意脚本）一旦拿到它，就能覆盖用户真实的
    // `config/ai.json`。子代理走 `Agent` 工具，不经过这里。
    for key in SHELL_STRIPPED_ENV_VARS {
        cmd.env_remove(key);
    }
    // CREATE_NO_WINDOW —— GUI 宿主下不加会闪黑框
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    // 三者都包一层 `Option`：转后台时要把**所有权移走**（交给后台注册表），而
    // 借用检查器不认识「移走之后不会再走回来」这件事 ⇒ 直接 move 会被判 use-after-move。
    let mut child = match cmd.spawn() {
        Ok(c) => Some(c),
        Err(e) => {
            // spawn 失败（解释器不存在 / 被拦）是最需要事后取证的一类错误
            let msg = format!("spawn failed: {e}");
            crate::log::warn(format!("shell[{prog}] {msg}"));
            return Err(msg);
        }
    };
    // 记下 PID（2026-10-08，用户要求「AI 跑的命令要能在任务管理器里找到」）：起的是
    // `cmd /C ...` / `powershell -Command ...`，**真正干活的程序常常是它的孙进程**，而
    // 任务管理器默认只显示映像名、不显示命令行 —— 只报「跑完了」等于没有可核对的锚点。
    // 这一行让「某条命令当时是什么 pid、还在不在」有据可查（转后台那条路还会带上 pid）。
    if let Some(c) = child.as_ref() {
        crate::log::info(format!("shell[{prog}] spawn pid={}", c.id()));
    }
    // CMD-028 P1-26：把子进程挂进 Windows Job Object（进程树回收）。
    //
    // 为什么 `Child::kill()` 不够：它只杀**直接子进程**（`cmd` / `powershell`），而
    // `npm run dev` 起的 `node`、`cargo build` 起的 `rustc` 全是孙进程 —— 超时 / 用户
    // 点「停止」之后它们继续跑、继续占端口，而模型已经被告知「已终止」。
    // `ProcessTree` 默认**武装**（`Drop` 时真杀整棵树），所以函数内提前 `return` 也不会漏；
    // 正常跑完 / 转后台时显式 `disarm()`（那两个含义都不是「该杀」）。
    let mut tree = child.as_ref().map(crate::process_tree::ProcessTree::attach);
    let out_pipe: Option<ChildStdout> = child.as_mut().and_then(|c| c.stdout.take());
    let err_pipe = child.as_mut().and_then(|c| c.stderr.take());
    // 交互式终端（2026-10-05）：把子进程 stdin 的写端交给控制块 —— 前端键入经
    // `tool_control` 找到它、由 `write_stdin` 落笔。不装控制块时 stdin 是 null，
    // `take()` 得到 `None`，这里整段是空操作。
    if let (Some(ctl), Some(w)) = (ctx.shell_control.as_ref(), child.as_mut().and_then(|c| c.stdin.take()))
    {
        ctl.set_stdin(w);
    }
    // 必须并发读干管道，否则子进程写满缓冲区后会卡死。
    // 实时回传（2026-09-30）：`ctx.tool_output` 只在 `run_one_tool` 里装上（见 Ctx 注释），
    // 没有它时 drain 的行为与改造前完全一致 —— 只是多一个恒为 None 的参数。
    let sink_out = ctx.tool_output.clone();
    let sink_err = ctx.tool_output.clone();
    let mut h_out = Some(thread::spawn(move || drain(out_pipe, sink_out, "stdout")));
    let mut h_err = Some(thread::spawn(move || drain(err_pipe, sink_err, "stderr")));

    let started = Instant::now();
    let mut timed_out = false;
    let mut stopped_by_user = false;
    let mut backgrounded: Option<String> = None;
    let status = loop {
        // ── 用户实时指令（2026-10-01）──────────────────────────────
        // **每一拍**都看这两个标志 —— 这是运行中的命令**唯一**能被协作式中断的地方。
        // 控制块只在 `run_one_tool` 里装（见 `Ctx::shell_control`）：单测 / 子代理 /
        // 后台复盘拿到的都是 `None`，走不到这里，行为与改造前逐字节一致。
        if let Some(ctl) = &ctx.shell_control {
            // CMD-053：判据收口到 `is_stopped()` —— 命令卡停止键与回合级暂停是
            // **两个独立的意图源**，任一置位都必须立刻收掉整棵进程树。
            if ctl.is_stopped() {
                if let Some(c) = child.as_mut() {
                    if let Some(t) = tree.as_ref() {
                        // 整棵树：`cmd` 下面挂着的 `node` / `python` 也一起收掉。
                        t.kill_all();
                    }
                    let _ = c.kill();
                    let _ = c.wait();
                }
                stopped_by_user = true;
                break None;
            }
            if ctl.background.load(Ordering::Relaxed) {
                // 转后台 = 把 `Child` 与两个读线程**移交**出去（本函数从此不再持有它们），
                // 这里立刻返回。**不 kill** —— 那正是「后台」的意思。
                // 先置「已移交」，再交出去 —— `run_one_tool` 收尾时按它决定**不注销**
                // 这张登记（见 `ShellControl::handed_off`）。
                ctl.handed_off.store(true, Ordering::Relaxed);
                // 后台是「**有意**留下」⇒ 解除武装，别让 `Drop` 在移交之后把它杀掉。
                if let Some(t) = tree.as_mut() {
                    t.disarm();
                }
                backgrounded = Some(crate::hand_off_to_background(crate::BackgroundJob {
                    child: child.take().expect("转后台时 child 必然还在"),
                    h_out: h_out.take(),
                    h_err: h_err.take(),
                    prog: prog.clone(),
                    label: label.to_string(),
                    ctl: Arc::clone(ctl),
                }));
                break None;
            }
        }
        let Some(c) = child.as_mut() else {
            break None;
        };
        match c.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if started.elapsed() > Duration::from_millis(timeout) {
                    // 超时同样按整棵树收（见上面 `ProcessTree` 的注释）。
                    if let Some(t) = tree.as_ref() {
                        t.kill_all();
                    }
                    let _ = c.kill();
                    let _ = c.wait();
                    timed_out = true;
                    break None;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    };
    // 命令**自己跑完了** ⇒ 解除武装：它启动的常驻服务是用户要的（ComfyUI / dev server），
    // 不该因为「命令结束」被连带杀掉。下面那条 `hand_off_now` 分支另行处理。
    if status.is_some() {
        if let Some(t) = tree.as_mut() {
            t.disarm();
        }
    }

    // ── 等读线程收尾：**有界**，且这一等期间仍然响应「停止 / 后台」（2026-10-03 修）────
    // 子进程退出 **≠** 输出读完：`drain` 要等管道 **EOF**。若命令里 **detached 启动了一个
    // 常驻进程**（ComfyUI / 后台服务），它会继承写端 ⇒ EOF 永不到来，而原先那句无条件
    // `h.join()` 会**永久阻塞**。更糟的是：上面那个控制循环此时已经退出 ⇒「停止 / 后台」
    // 两个标志**再没人看** —— 用户点了「后台运行」也毫无反应。
    // 实测（2026-10-03）：`tool_control: … 转后台` 06:43:57 就置了位，命令一直到 06:44
    // 被重启都没反应，工具调用永远不返回。
    // ⇒ 这一等循环同时看三件事：**读线程结束没有 / 用户控制 / 宽限期**。
    let join_start = Instant::now();
    let mut hand_off_now = false;
    loop {
        if let Some(ctl) = &ctx.shell_control {
            // CMD-053：同上 —— 回合级暂停在「等读线程收尾」这一拍也必须看得见，
            // 否则子进程已退出、管道被攥着时用户按停仍旧毫无反应。
            if ctl.is_stopped() {
                stopped_by_user = true;
                break;
            }
            if ctl.background.load(Ordering::Relaxed) {
                hand_off_now = true;
                break;
            }
        }
        let out_done = match &h_out {
            Some(h) => h.is_finished(),
            None => true,
        };
        let err_done = match &h_err {
            Some(h) => h.is_finished(),
            None => true,
        };
        if out_done && err_done {
            break;
        }
        if join_start.elapsed() >= OUTPUT_JOIN_GRACE {
            // 管道被别的进程攥着（或输出迟迟读不完）⇒ 按「转后台」移交，模型先被放走。
            hand_off_now = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if hand_off_now {
        // 子进程**已退出**，这里移交的是「还没读完的两个读线程」（`child` 仍在手上、
        // 但 `try_wait` 已见过它退出，交给后台只是让收尾线程按同一套逻辑收口）。
        // 解除武装：真凶是「管道被别的进程攥着」，不是这个已经退出的 `cmd`。
        if let Some(t) = tree.as_mut() {
            t.disarm();
        }
        if let (Some(child), Some(ctl)) = (child.take(), ctx.shell_control.clone()) {
            ctl.handed_off.store(true, Ordering::Relaxed);
            backgrounded = Some(crate::hand_off_to_background(crate::BackgroundJob {
                child,
                h_out: h_out.take(),
                h_err: h_err.take(),
                prog: prog.clone(),
                label: label.to_string(),
                ctl,
            }));
        }
    }

    // 转后台：`child` / 两个读线程的所有权已经交出去了 ⇒ **不能再 join、也不能拼结果**
    //（拼了就是两份输出，而且这一份必然是空壳）。如实告诉模型「它还在跑、别等它」。
    if let Some(id) = backgrounded {
        crate::log::info(format!("shell[{prog}] 已转后台 id={id}"));
        return Ok(format!(
            "Command moved to the background (id={id}). It is still running; its output will be \
             delivered to you automatically once it finishes. NEVER call `Start-Sleep`, \
             `timeout`, `sleep`, or polling loops to wait for it — either do independent work or \
             yield your turn without tool calls so the background result is delivered \
             immediately. The user can cancel it from the task list."
        ));
    }

    // 走到这里：要么两个读线程都结束了，要么是「用户停止」/宽限期（那两个分支不会继续等）。
    // **只 join 已经结束的** —— 没结束的（管道被别的进程攥着）绝不能再阻塞。
    let stdout = match h_out {
        Some(h) if h.is_finished() => h.join().unwrap_or_default(),
        _ => String::new(),
    };
    let stderr = match h_err {
        Some(h) if h.is_finished() => h.join().unwrap_or_default(),
        _ => String::new(),
    };

    let mut out = String::new();
    // 「用户停止」与「超时」**必须分开报**：前者是用户的决定（模型该换个做法，或者
    // 先问一句再动手），后者是命令自己的问题（该去查为什么慢）。混成一句话会让模型
    // 诊断错方向 —— 它会把「用户不要这么干」读成「这条命令有毛病，我再试一次」。
    if stopped_by_user {
        out.push_str("(stopped by the user — process killed; do not retry this command as-is)\n");
    }
    if timed_out {
        out.push_str(&format!("(timed out after {timeout} ms — process killed)\n"));
    }
    match status.and_then(|s| s.code()) {
        Some(code) => out.push_str(&format!("exit code: {code}\n")),
        None if !timed_out && !stopped_by_user => out.push_str("exit code: (none)\n"),
        None => {}
    }
    if !stdout.trim().is_empty() {
        out.push_str(&stdout);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    if !stderr.trim().is_empty() {
        out.push_str("[stderr]\n");
        out.push_str(&stderr);
    }
    if out.trim().is_empty() {
        out = "(no output)".into();
    }

    // shell 类工具的事后取证：退出码 / 是否超时 / 输出规模 / stderr 原文
    // （命令行本身由 main.rs 的 run_tool 在调用前后记录，这里补执行结果）
    let code = status.and_then(|s| s.code());
    crate::log::info(format!(
        "shell[{prog}] exit={} timeout={} stopped={} stdout={}B stderr={}B",
        code.map_or_else(|| "-".into(), |c| c.to_string()),
        timed_out,
        stopped_by_user,
        stdout.len(),
        stderr.len()
    ));
    if !stderr.trim().is_empty() {
        crate::log::warn(format!("shell[{prog}] stderr:\n{stderr}"));
    }

    Ok(out)
}

/// **有界**地收一个读线程的结果：`grace` 内结束就返回它的输出，否则返回空串（绝不阻塞）。
///
/// 存在的理由只有一条：`JoinHandle::join` 等的是**管道 EOF**，而写端可能被**别的进程**
/// 攥着（命令里 detached 启动的常驻进程）⇒ 无条件 `join()` 会永久挂住。后台收尾线程用
/// 它来防止「一条后台命令把收尾线程永远占住」（见 `main.rs::hand_off_to_background`）。
pub fn join_within(h: Option<thread::JoinHandle<String>>, grace: Duration) -> String {
    let Some(h) = h else { return String::new() };
    let deadline = Instant::now() + grace;
    while !h.is_finished() {
        if Instant::now() >= deadline {
            return String::new();
        }
        thread::sleep(Duration::from_millis(20));
    }
    h.join().unwrap_or_default()
}

/// 把管道读干（超上限后继续读但丢弃，防止子进程阻塞）
///
/// `sink` 非空时**边读边回传**（实时输出，2026-09-30）：命令还在跑，前端就能看到输出。
/// 回传上限同样是 `MAX_PIPE_BYTES`（与最终结果一份口径）—— 再多的部分既不进结果也不进
/// 实时流，避免一条 `Get-Content` 巨型文件把 webview 灌爆。
pub(crate) fn drain<R: Read>(pipe: Option<R>, sink: Option<ToolOutputSink>, stream: &'static str) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut sent = 0usize;
    // 跨 read 的分片会让多字节字符被劈成两半 —— 用这个夹具把「半截字符」留到下一片，
    // 避免实时流里出现一片替换字符（最终结果不受影响，它走 buf 整块解码）。
    let mut carry = Utf8Carry::default();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Some(cb) = &sink {
                    if sent < MAX_PIPE_BYTES {
                        let text = carry.push(&chunk[..n]);
                        if !text.is_empty() {
                            sent += text.len();
                            cb(stream, &text);
                        }
                    }
                }
                if buf.len() < MAX_PIPE_BYTES {
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
    }
    if let Some(cb) = &sink {
        let tail = carry.flush();
        if !tail.is_empty() {
            cb(stream, &tail);
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// UTF-8 分片夹具：只吐「确定收全了」的那部分，半截多字节字符留到下一片。
#[derive(Default)]
pub(crate) struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        match std::str::from_utf8(&self.pending) {
            Ok(s) => {
                let out = s.to_string();
                self.pending.clear();
                out
            }
            Err(e) => {
                let valid = e.valid_up_to();
                let out = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
                self.pending.drain(..valid);
                // ≥4 字节还凑不出一个完整字符 ⇒ 不是「半截」，是真乱码：老实吐替换字符，
                // 否则这段字节会一直卡在夹具里把后续输出也堵住。
                if self.pending.len() >= 4 {
                    let lossy = String::from_utf8_lossy(&self.pending).into_owned();
                    self.pending.clear();
                    return out + &lossy;
                }
                out
            }
        }
    }

    pub(crate) fn flush(&mut self) -> String {
        let out = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        out
    }
}

