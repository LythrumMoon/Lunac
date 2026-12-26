// core-agent/src/tools_shell.rs
// Batch 10 (from tools.rs, pure mechanical move, zero behavior change): CMD-116 S-5 background-cmd wait poll guard
// + Cmd / PowerShell (incl. OS sandbox exec path) + ApplyPatch.
//
// Every line below is moved verbatim from tools.rs; logic / error text / embedded tests unchanged.
// tools.rs re-exports so all callers stay untouched.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::tools::{
    effective_cwd, resolve, str_arg, write_blocked, Ctx, CMD_MAX_TIMEOUT_MS, CMD_TIMEOUT_MS,
    MAX_PIPE_BYTES,
};
use crate::tools_edit::{write_lock_shard_index, write_lock_shards};
use crate::tools_read::{clear_read_cache, guard_stale_write, refresh_read_ledger};
use crate::tools_repomap::apply_budget;
use crate::tools_r4::{r4_guard_command, r4_guard_write};
use crate::tools_sandbox::{run_shell, PolledCancel};

// ── CMD-116 S-5：别拿 Start-Sleep 去「等」后台命令 ──────────────────
//
// 事故（CMD-113 实测）：后台在跑的 `cargo test` 还没结束，模型发了一条
// `PowerShell { Start-Sleep -Seconds 120; Select-String ... }` 去**轮询**它的结果 ——
// 白等 120s、撞满超时，而那条命令的输出来了我就会**自动**送到下一轮。
//
// 判据只有一条：**有没有后台命令在跑**。它只存在于 main.rs 的 `BACKGROUND_CMDS`，
// 而本文件不能反向依赖（main 是 `crate` 根，只能由它调进来）。故这里只在
// `is_long_sleep_poll_command` 命中时才向 main.rs 问一句「现在有后台命令吗」，问不到
// （没有钩子 / 拿到锁失败）一律**放行** —— 宁可漏拦一条 `Start-Sleep`，也不能把
// 本该执行的命令误拦。


#[cfg(test)]
std::thread_local! {
    /// 单测用的替身「后台命令数」：`Some(n)` = 本次调用按 n 判定，不碰宿主真台账。
    ///
    /// 存在的理由：单测里**不能**替 main.rs 装那根全局钩子（见 [`background_probe`]），
    /// 否则同一份测试二进制里别的用例（后台命令 / 后台子代理）会被它永久改写判定。
    static FAKE_BACKGROUND: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// 「现在有一条命令正在后台跑吗」—— 由 `main.rs` 在 `main()` 开头装上。
///
/// 用函数指针而不是 static `bool`：判定是**动态**的（后台命令会结束），钩子后面读的
/// 是那张按 id 增删的表（`main::BACKGROUND_CMDS`）。
pub(crate) static BACKGROUND_PROBE: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

/// 安装 [`BACKGROUND_PROBE`] —— 装配点见 `main.rs`（本文件的判据只读它）。
pub fn set_background_probe(probe: fn() -> bool) {
    // 返回 `Result` 而不是直接 `unwrap`：重复安装（同一个进程跑两次 main 的测试号）
    // 只该保留第一根，不该 panic。
    let _ = BACKGROUND_PROBE.set(probe);
}

/// 是否真有后台命令在跑。**任何不确定都返回 `false`**（见上：只许漏拦、不许误拦）。
pub(crate) fn background_cmd_running() -> bool {
    #[cfg(test)]
    if let Some(n) = FAKE_BACKGROUND.with(std::cell::Cell::get) {
        return n > 0;
    }
    BACKGROUND_PROBE.get().is_some_and(|probe| probe())
}

/// 段首关键字：命中后**整段**都不能出现等待 / 轮询命令。
///
/// 为什么不止拦段首：真实事故正是 `Start-Sleep -Seconds 120; Select-String ...` ——
/// `;` 之后还有活要干，只拦「整条就以 sleep 开头」会漏掉它。而 `Start-Sleep; echo ok`
/// 这种段首 + 后续只读拼接，同样是空等。
pub(crate) const WAIT_SEGMENT_STARTS: [&str; 7] =
    ["start-sleep", "sleep ", "timeout ", "ping ", "wait-event", "wait-process", "while "];

/// 段内出现这些**「后面还在往下干活」**的组合符 ⇒ 这一小段不是空等
/// （`sleep 5 && cargo test`、`Get-Content x | Select-String y`）。
pub(crate) const WAIT_SEGMENT_HINTS: [&str; 3] = ["&&", "|", ">"];

/// 段首是 `timeout` 时的空等形态：cmd 自带的定时器 `timeout /t 60`（`/t` = 等几秒）。
/// 反例 `timeout 30 cargo test` 是 GNU 那套「给命令设上限」，**不是空等**，必须放行。
pub(crate) fn is_timeout_poll(seg: &str) -> bool {
    seg.contains("/t")
}

/// 拆成命令段：按 `;` / `&&` / `||` / 换行切，丢掉空段。双引号里的分隔符不切。
pub(crate) fn shell_segments(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                cur.push(ch);
            }
            ';' | '\n' | '\r' if !quoted => {
                out.push(std::mem::take(&mut cur));
            }
            '&' | '|' if !quoted => {
                if chars.peek() == Some(&ch) {
                    let _ = chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out.retain(|s| !s.trim().is_empty());
    out
}

/// 这条命令是不是「拿睡等去等别的东西」—— 命中即拦（前提：有后台命令在跑）。
///
/// 认三种形态：
///   ① 任一段以 `start-sleep` / `sleep ` / `timeout ` 打头（大小写无关、已 trim）；
///   ② 任一段以 `ping` / `wait-event` / `wait-process` / `while` 打头 —— 同属空等；
///   ③ 整条命令里出现时长 >= 15s 的 `Start-Sleep`（`-s` / `-seconds` / `-milliseconds`）。
/// 「普通命令」一律 `false`：`cargo test` / `Get-Content foo.log` / `git status` 不会被误伤。
pub fn is_long_sleep_poll_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    // ③ 时长 >= 15s 的睡等：哪怕它藏在 `& { ... }` / 管道中间，也算在等。
    for (marker, unit_ms) in
        [("-seconds", 1000u64), ("-milliseconds", 1), ("-s ", 1000), ("-s=", 1000)]
    {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(marker) {
            let start = from + pos + marker.len();
            let digits: String = lower[start..]
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(value) = digits.parse::<u64>() {
                if value.saturating_mul(unit_ms) >= 15_000 {
                    return true;
                }
            }
            from = start;
        }
    }
    // ①② 逐段看段首关键字。
    shell_segments(command).iter().any(|segment| {
        let seg = segment.trim().to_ascii_lowercase();
        if !WAIT_SEGMENT_STARTS.iter().any(|kw| seg.starts_with(kw)) {
            return false;
        }
        // `timeout` 另有自己的判据（见 `is_timeout_poll`）：GNU 那套设上限不算空等。
        if seg.starts_with("timeout") {
            return is_timeout_poll(&seg);
        }
        !WAIT_SEGMENT_HINTS.iter().any(|hint| seg.contains(hint))
    })
}

/// `is_long_sleep_poll_command` 的**拦截出口**：真的在空等后台命令时回一条拒信，
/// 不再起进程（省掉整段等待）。其余情况返回 `None`，调用方照常执行。
pub(crate) fn block_sleep_poll(command: &str) -> Option<String> {
    if !is_long_sleep_poll_command(command) || !background_cmd_running() {
        return None;
    }
    crate::log::info("shell: 拒绝 Start-Sleep/sleep 轮询（后台命令在跑，结果会自动送达）");
    Some(
        "Do not call Start-Sleep/sleep/timeout while a background command is running; its output \
         is delivered automatically when it finishes. Yield or do other work instead."
            .to_string(),
    )
}

// ── Cmd / PowerShell ────────────────────────────────────────────
//
// 两个工具除了「怎么起进程」之外完全一样：并发读干管道防死锁、超时 kill、
// 结果拼成「exit code + stdout + stderr」再走同一个上限截断，故共用 run_shell。

pub(crate) fn cmd(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "Cmd") {
        return Err(why);
    }
    let command = str_arg(input, "command")?;
    r4_guard_command(ctx, "Cmd", &command)?;
    // CMD-116 S-5：后台命令在跑时，别拿 `timeout /t 60` / `sleep 30` 在这儿空等。
    if let Some(why) = block_sleep_poll(&command) {
        return Err(why);
    }
    // Windows cmd.exe 默认按控制台代码页（中文 Windows = 936）输出内建命令文本，
    // 而宿主把管道当 UTF-8 解码 ⇒ 中文整片变成替换字符。只在本进程切换代码页，
    // 不改变命令本身的语义与退出码。
    let shell_command = cmd_with_utf8_code_page(&command);
    let timeout = timeout_arg(input);
    let bypass = input
        .get("bypass_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !bypass {
        let mut run = run_command_sandboxed(ctx, &shell_command, timeout, None)?;
        if is_sandbox_init_failure(run.exit_code) {
            run = run_command_sandboxed(
                ctx,
                &shell_command,
                timeout,
                Some(crate::sandbox_win::SandboxLevel::RestrictedToken),
            )?;
        }
        if is_sandbox_init_failure(run.exit_code) {
            let out = run_cmd_legacy(ctx, &shell_command, timeout)?;
            return Ok(out + SANDBOX_INIT_FALLBACK_TAIL);
        }
        let out = apply_budget("Cmd", run.text);
        return Ok(with_toolchain_blocked_hint(out, run.exit_code));
    }

    Ok(run_cmd_legacy(ctx, &shell_command, timeout)? + SANDBOX_BYPASS_TAIL)
}

/// `cmd.exe` 的 UTF-8 代码页前缀。
///
/// 用 `&` 而不是 `&&`：即使 `chcp` 本身失败也照常执行原命令，退出码仍是**原命令**
/// 的退出码（`cmd /C` 取最后一条命令的退出码）。`>nul` 避免把「Active code page」
/// 混进工具输出。非 Windows 原样返回（`run_cmd_legacy` 那边走 `sh -c`）。
pub(crate) fn cmd_with_utf8_code_page(command: &str) -> String {
    if cfg!(windows) {
        format!("chcp 65001>nul & {command}")
    } else {
        command.to_string()
    }
}

pub(crate) fn run_cmd_legacy(ctx: &Ctx, command: &str, timeout: u64) -> Result<String, String> {
    // 必须用 `raw_arg` 原样拼命令行：`Command::arg` 会按 MSVC 的引号规则把命令里的
    // `"` 转义成 `\"`（命令含空格时必然触发），而 `cmd /C` 的引号语义是 cmd **自己**
    // 解释的、不认这个转义 ⇒ 反斜杠原样进了结果（实测 `echo "a b"` 输出 `\"a b\"`，
    // 拿引号包参数的真实命令如 `git commit -m "..."` 会整条变形）。
    // 同一坑在 A9 的 hooks 上踩过一次，见 `hooks.rs` 的 `run_one`。
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.raw_arg("/C").raw_arg(command);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    run_shell(ctx, &mut cmd, timeout, command)
}

pub(crate) fn powershell(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "PowerShell") {
        return Err(why);
    }
    let command = str_arg(input, "command")?;
    r4_guard_command(ctx, "PowerShell", &command)?;
    // CMD-116 S-5：见 `is_long_sleep_poll_command`（事故：`Start-Sleep -Seconds 120; …`）。
    if let Some(why) = block_sleep_poll(&command) {
        return Err(why);
    }
    let timeout = timeout_arg(input);
    let bypass = input
        .get("bypass_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !bypass {
        let full = powershell_encoded_command(&command, &effective_cwd(ctx));
        let mut run = run_command_sandboxed(ctx, &full, timeout, None)?;
        if is_sandbox_init_failure(run.exit_code) {
            run = run_command_sandboxed(
                ctx,
                &full,
                timeout,
                Some(crate::sandbox_win::SandboxLevel::RestrictedToken),
            )?;
        }
        if is_sandbox_init_failure(run.exit_code) {
            let out = run_powershell_legacy(ctx, &command, timeout)?;
            return Ok(out + SANDBOX_INIT_FALLBACK_TAIL);
        }
        let out = apply_budget("PowerShell", run.text);
        return Ok(with_toolchain_blocked_hint(out, run.exit_code));
    }

    Ok(run_powershell_legacy(ctx, &command, timeout)? + SANDBOX_BYPASS_TAIL)
}

pub(crate) fn run_powershell_legacy(
    ctx: &Ctx,
    command: &str,
    timeout: u64,
) -> Result<String, String> {
    // `-NoProfile` 跳过用户 profile（更干净也更快）；`-NonInteractive` 防
    // 脚本卡在 Read-Host 之类的地方干等到超时。
    // 前缀的两行是编码兜底：重定向到管道时 PowerShell 5.1 按控制台的
    // ANSI 码页输出（中文 Windows = GBK），而我们把管道当 UTF-8 解码，
    // 不切 UTF-8 的话中文输出会整片变成替换字符。
    //
    // **这里刻意用 `arg` 而不是 `raw_arg`**：与 `Cmd` 的 `cmd /C` 不同，
    // `powershell.exe` 的解析器认得 MSVC 那套 `\"` 转义（`Write-Output "a b"`
    // 实测输出正确），改成 raw_arg 反而要自己拼整条命令行、徒增风险。
    // 断言见单测 `quoted_shell_arguments_survive_the_command_line`。
    let mut cmd = Command::new("powershell");
    cmd.arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(format!(
            "$ProgressPreference='SilentlyContinue';$PSDefaultParameterValues['Get-Content:Encoding']='utf8';[Console]::InputEncoding=[Text.UTF8Encoding]::new($false);[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);$OutputEncoding=[Console]::OutputEncoding;{}{command}",
            // 与沙箱那条 `-EncodedCommand` 同源：`current_dir()` 落不下去时（容器 / 受限令牌
            // 对父级目录没有 traverse 权限）工作目录会漂到 `C:\`，这里再切一次兜住。
            powershell_set_location_prefix(&effective_cwd(ctx))
        ));
    run_shell(ctx, &mut cmd, timeout, command)
}

/// `PowerShell` 的沙箱形态：用 `-EncodedCommand`（UTF-16LE + base64）避免把带
/// 引号的脚本经 `cmd.exe /C` 再转义一次。语义与 `run_shell` 那条 `-Command`
/// 完全一致（同样的 UTF-8 前缀）。
pub(crate) fn powershell_encoded_command(command: &str, cwd: &Path) -> String {
    use base64::Engine as _;
    let script = format!(
        "$ProgressPreference='SilentlyContinue';$PSDefaultParameterValues['Get-Content:Encoding']='utf8';[Console]::InputEncoding=[Text.UTF8Encoding]::new($false);[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);$OutputEncoding=[Console]::OutputEncoding;{}{command}",
        powershell_set_location_prefix(cwd)
    );
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("powershell -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

/// PowerShell 进入后的 `Set-Location` 前缀。
///
/// 为什么需要：AppContainer（以及受限令牌）下 `CreateProcessW` 的 `lpCurrentDirectory`
/// 常常落不下去 —— 容器对 `<root>` 父级目录没有 traverse 权限，进程直接以 `C:\` 起，
/// 于是 `Get-Location`、相对路径读写全漂到盘根。这里让脚本**自己**再切一次：
///   · `-LiteralPath`：cwd 里的 `[` / `]` / `` ` `` 不被当通配符；
///   · 单引号按 PowerShell 规则倍写成 `''`；
///   · `-ErrorAction SilentlyContinue`：真切不动（目录不存在 / 无权限）时**不许**中断
///     用户命令 —— 工作目录对不对是模型能从输出里看出来的事实，命令语义必须照旧。
///
/// 空路径（`Path::new("")`）返回空串：没有可信 cwd 时不要瞎写一条 `Set-Location ''`。
pub(crate) fn powershell_set_location_prefix(cwd: &Path) -> String {
    let raw = cwd.display().to_string();
    if raw.is_empty() {
        return String::new();
    }
    let escaped = raw.replace('\'', "''");
    format!("try {{ Set-Location -LiteralPath '{escaped}' -ErrorAction SilentlyContinue }} catch {{}};")
}

pub(crate) const SANDBOX_BYPASS_TAIL: &str = "\n[sandbox] bypassed: `bypass_sandbox: true` was explicitly \
    approved by the user; this command ran directly as the user, with NO kernel filesystem or \
    network isolation.";

pub(crate) const SANDBOX_INIT_FALLBACK_TAIL: &str = "\n[sandbox] fallback: the kernel-isolated process \
    could not initialize this binary, so it was re-run directly as the user. This run has NO \
    kernel filesystem or network isolation; treat it as unconfined.";

/// E8：AppContainer 对 `C:\Program Files\nodejs` / `D:\Git\cmd` 这类工具链目录授予只读 ACE
/// 失败（`SetNamedSecurityInfoW rc=5`，当前用户没有 WRITE_DAC）后，子进程里 `node` / `npm` /
/// `npx` / `git` 会报「不是内部或外部命令」。实机日志里模型会花 25 轮、600s 试图用
/// `electron.exe` 写临时脚本绕行 —— 必须一次性把**受限事实**告诉它，而不是让它继续猜。
///
/// 判据（两条任一成立，且确实有受限目录）：
///   · 退出码非 0（`None` = 超时 / 被停，同样算失败）；
///   · 输出里出现 `不是内部或外部命令` / `CommandNotFoundException` / `is not recognized`。
///
/// 只作为**本次 `tool_result` 的尾部**追加，绝不进系统提示词前缀（前缀必须逐字节冻结）。
pub(crate) fn toolchain_blocked_hint(
    text: &str,
    exit_code: Option<i32>,
    blocked: &[PathBuf],
) -> Option<String> {
    if blocked.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let command_missing = text.contains("不是内部或外部命令")
        || text.contains("CommandNotFoundException")
        || lower.contains("is not recognized");
    if matches!(exit_code, Some(0)) && !command_missing {
        return None;
    }
    let mut dirs: Vec<String> = blocked
        .iter()
        .take(3)
        .map(|p| p.display().to_string())
        .collect();
    if blocked.len() > 3 {
        dirs.push("…".to_string());
    }
    Some(format!(
        "\n[sandbox-hint] AppContainer 沙箱无权读取受限系统工具目录（如 {}），请勿尝试用 \
         electron.exe 或临时脚本绕行；如需运行 node/npm/git，请明确告知用户受限事实并继续完成\
         代码分析/编辑。",
        dirs.join("、")
    ))
}

/// 从会话 ACL 缓存取受限目录，命中时把事实提示拼到工具输出尾部。
pub(crate) fn with_toolchain_blocked_hint(text: String, exit_code: Option<i32>) -> String {
    match toolchain_blocked_hint(&text, exit_code, &crate::sandbox_win::blocked_toolchain_dirs()) {
        Some(hint) => text + &hint,
        None => text,
    }
}

/// `0xC0000142` (DLL init failed), `0xC0000135` (DLL not found),
/// `0xC0000139` (entry point not found) — the process never reached user code.
pub(crate) fn is_sandbox_init_failure(code: Option<i32>) -> bool {
    matches!(
        code,
        Some(-1073741502) | Some(-1073741515) | Some(-1073741511)
    )
}

/// 降级提示：只拼在**本次 `tool_result` 的尾部**，绝不进系统提示词前缀
/// （P-CLEAN-1 前置对齐：前缀缓存必须逐字节冻结）。
///
/// Batch 24·M1#3 之后生产路径走 [`sandbox_degradation_tail_for`]（每进程只播一次全量）；
/// 这个「永远给全量」的形态只剩单测在用，故 `#[cfg(test)]`，且文本仍只有一份来源。
#[cfg(test)]
pub(crate) fn sandbox_degradation_tail(level: crate::sandbox_win::SandboxLevel) -> Option<String> {
    crate::sandbox_win::degradation_warning(level, true, true)
}

/// Batch 24·M1#3：按「第一次 / 成功 / 失败」决定这次的降级尾巴（`None` = 不必再说）。
///
/// `first` 由调用方在**拼正文之前**用 [`crate::sandbox_win::claim_degradation_warning`]
/// 认领（同一次调用里正文与尾巴必须用同一个判断）。
pub(crate) fn sandbox_degradation_tail_for(
    level: crate::sandbox_win::SandboxLevel,
    exit_code: Option<i32>,
    first: bool,
) -> Option<String> {
    crate::sandbox_win::degradation_warning(level, !matches!(exit_code, Some(0)), first)
}

pub(crate) struct SandboxRun {
    text: String,
    exit_code: Option<i32>,
}

/// `Cmd` / `PowerShell` 的默认执行后端：OS 沙箱（`workspace-write` + 无网）。
///
/// 与 `SandboxExec` 共用 `sandbox_win` 的三级诚实降级；区别只在参数由工具
/// 固定，模型不能自己降级。输出尾部按**实际生效级别**追加降级说明。
pub(crate) fn run_command_sandboxed(
    ctx: &Ctx,
    command: &str,
    timeout_ms: u64,
    forced: Option<crate::sandbox_win::SandboxLevel>,
) -> Result<SandboxRun, String> {
    let cwd = effective_cwd(ctx);
    let mode = crate::sandbox_win::SandboxMode::WorkspaceWrite;
    let mut spec = crate::sandbox_win::SandboxSpec::new(mode, false, Some(cwd.clone()));
    // P0.1：把真实 cwd 一并交给沙箱准备 —— 与 workspace 不同时它需要一条只读 ACE。
    spec.cwd = Some(cwd.clone());
    // E8.5：默认顺滑用户态 Job 限额（完全放行 / 自动档），显式要求时才走 AppContainer。
    // 用户态档忽略 `forced`：`forced` 只服务「AppContainer 初始化失败 → 受限令牌重试」
    // 这条严格档的回退路径；命令**自己**返回 0xC0000142 时不该把档位拉回令牌级。
    let policy = crate::sandbox_win::ShellSandboxPolicy::from_env();
    crate::log::debug(format!(
        "Shell 隔离策略: {}（kernel_confined={}）",
        policy.as_str(),
        policy.is_kernel_confined()
    ));
    let level = if policy.is_kernel_confined() {
        forced
    } else {
        Some(policy.level())
    };
    let sandbox = match level {
        Some(level) => crate::sandbox_win::Sandbox::prepare_forced(spec, level),
        None => crate::sandbox_win::Sandbox::prepare(spec),
    };
    let cancel = PolledCancel {
        ctl: ctx.shell_control.clone(),
        turn: crate::turn_cancel_handle(),
    };
    let sink = ctx.tool_output.clone();
    let outcome = crate::sandbox_win::exec(
        &sandbox,
        command,
        Some(&cwd),
        Duration::from_millis(timeout_ms),
        MAX_PIPE_BYTES,
        &cancel,
    )?;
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
    let mut text = outcome.header(mode, false);
    text.push('\n');
    if first_degradation_warning {
        text.push_str(&sandbox.honesty_note());
        // forbidden.md §禁用 1：用户态档必须如实写「无内核隔离」，绝不自称沙箱。
        if let Some(banner) = policy.banner() {
            if outcome.meta.level == crate::sandbox_win::SandboxLevel::JobOnly {
                text.push('\n');
                text.push_str(banner);
            }
        }
    }
    if outcome.meta.truncated {
        text.push_str(&format!(
            "\n[output truncated at {MAX_PIPE_BYTES} bytes per stream; rerun with a narrower command]"
        ));
    }
    if !outcome.stdout.is_empty() {
        text.push('\n');
        text.push_str(&outcome.stdout);
        if !outcome.stdout.ends_with('\n') {
            text.push('\n');
        }
    }
    if !outcome.stderr.is_empty() {
        text.push_str("\n[stderr]\n");
        text.push_str(&outcome.stderr);
        if !outcome.stderr.ends_with('\n') {
            text.push('\n');
        }
    }
    if let Some(tail) =
        sandbox_degradation_tail_for(outcome.meta.level, outcome.meta.exit_code, first_degradation_warning)
    {
        text.push_str(&tail);
    }
    Ok(SandboxRun {
        text,
        exit_code: outcome.meta.exit_code,
    })
}

pub(crate) fn timeout_arg(input: &Value) -> u64 {
    input
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(CMD_TIMEOUT_MS)
        .min(CMD_MAX_TIMEOUT_MS)
}

// ── ApplyPatch（CMD-040，2026-12-29）──────────────────────────────

/// 多文件补丁：`{patch: "*** Begin Patch …"}`。
///
/// 校验顺序（任一不过 ⇒ **零写入**）：
///   ① `write_blocked`（只读档 / 计划相位，与写类同源）；
///   ② 语法解析（`apply_patch::parse`）；
///   ③ **每一个**涉及路径过 `guard` —— 含 `Move to` 的目标：只查源路径的话，
///      「改一个工作区里的文件、再 Move 到工作区外」就绕过了整道边界；
///   ④ 两阶段执行（`apply_patch::apply`）：全部算完才落盘，落盘中途失败按原字节回滚。
pub(crate) fn apply_patch(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "ApplyPatch") {
        return Err(why);
    }
    let text = str_arg(input, "patch")?;
    let patch = crate::apply_patch::parse(&text)?;
    let base = effective_cwd(ctx);
    for raw in patch.paths() {
        let path = resolve(ctx, &raw);
        r4_guard_write(ctx, "ApplyPatch", &path)?;
        // M9：补丁里每个路径都要过乐观锁；任一文件已被外部改过 ⇒ 整份补丁拒绝（零写入）。
        guard_stale_write(ctx, &path)?;
    }
    // 按**分片下标**去重取锁（CMD-100B）：如果直接按 `PathBuf` 去重，只能挡住「同一路径」，
    // 挡不住「不同路径哈希到同一分片」—— 64 个分片下，一个多文件补丁只要 >= 2 个文件撞进
    // 同一分片（`plugin_window.cpp` + `theme.dart` 就撞过），同一线程就会二次锁同一把
    // `std::sync::Mutex` → 永久 0% CPU 自死锁。
    // `BTreeSet<usize>` 既按分片去重，又给出**升序**：所有线程按同一顺序加锁，也不会有 AB-BA。
    let shard_indices: std::collections::BTreeSet<usize> = patch
        .paths()
        .iter()
        .map(|raw| write_lock_shard_index(&resolve(ctx, raw)))
        .collect();
    let shards = write_lock_shards();
    let _locks: Vec<std::sync::MutexGuard<'static, ()>> = shard_indices
        .iter()
        .map(|index| {
            shards[*index]
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
        .collect();
    let out = crate::apply_patch::apply(&patch, &base)?;
    // BE-1 P1-5：补丁可能一次改多个文件，成功后保守清空整张读缓存。
    clear_read_cache(ctx);
    for raw in patch.paths() {
        refresh_read_ledger(ctx, &resolve(ctx, &raw));
    }
    crate::log::info(format!("ApplyPatch {}", patch.paths().join(",")));
    Ok(out)
}

