//! agent 进程生命周期：启动 / 停止 / 收发事件 / 重启与槽位覆盖登记。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use super::*;

/// 启动常驻 agent（`main` 槽；幂等：已在运行直接返回 Ok）。
pub fn start(root: &Path) -> Result<(), String> {
    start_slot(root, SLOT_MAIN)
}

/// 启动某个槽位的常驻 agent（幂等）。
pub fn start_slot(root: &Path, raw_slot: &str) -> Result<(), String> {
    start_slot_with_extra(root, raw_slot, &[])
}

/// 显式工具档位（`LUNAC_TOOL_PROFILE`）的槽位级覆盖。
///
/// 同一会话内切换 CleanCore / HeavyCore 时，前端把用户选择随请求体下传；
/// daemon 先记到这里，再带着原 session id 重启 slot，让子进程真正拿到新的
/// `LUNAC_TOOL_PROFILE`。此前它只能从宿主进程环境继承，切档之后要么不生效、
/// 要么在下一次 spawn 时退回旧值。
pub(crate) static TOOL_PROFILE_OVERRIDES: OnceLock<Mutex<std::collections::HashMap<String, String>>> =
    OnceLock::new();

pub(crate) fn tool_profile_overrides() -> &'static Mutex<std::collections::HashMap<String, String>> {
    TOOL_PROFILE_OVERRIDES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 该槽位当前生效的显式工具档位（`None` = 未指定，交给路由器决定）。
pub fn slot_tool_profile(raw_slot: &str) -> Option<String> {
    let slot = normalize_slot(raw_slot);
    tool_profile_overrides()
        .lock()
        .ok()?
        .get(slot.as_str())
        .cloned()
}

/// 记住一个槽位的显式工具档位；空值只是清掉覆盖，不算切换。
pub fn remember_slot_tool_profile(raw_slot: &str, profile: &str) {
    let slot = normalize_slot(raw_slot);
    let value = profile.trim();
    let Ok(mut guard) = tool_profile_overrides().lock() else {
        return;
    };
    if value.is_empty() {
        guard.remove(slot.as_str());
    } else {
        guard.insert(slot, value.to_string());
    }
}

/// 槽位级**启动覆盖**（Batch 2C：侧对话模型 / provider / 工作目录）。
///
/// 前端 `POST /api/agent/side/start` 会带 `cwd` / `model` / `provider`；
/// 这些是「这一次 spawn 该用哪个模型、在哪个目录跑」的显式选择，只对该槽位
/// 生效，不改 `config/ai.json`（用户全局设置是另一码事）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotLaunchOverride {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub cwd: Option<String>,
}

impl SlotLaunchOverride {
    /// 三个字段全空 ⇒ 等于「没有覆盖」，记住它时就该把旧覆盖删掉。
    pub fn is_empty(&self) -> bool {
        clean_override_field(self.model.clone()).is_none()
            && clean_override_field(self.provider.clone()).is_none()
            && clean_override_field(self.cwd.clone()).is_none()
    }
}

/// 裁掉首尾空白；空串视为 `None`。
pub(crate) fn clean_override_field(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(crate) static SLOT_LAUNCH_OVERRIDES: OnceLock<Mutex<std::collections::HashMap<String, SlotLaunchOverride>>> =
    OnceLock::new();

pub(crate) fn slot_launch_overrides() -> &'static Mutex<std::collections::HashMap<String, SlotLaunchOverride>> {
    SLOT_LAUNCH_OVERRIDES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 该槽位当前的启动覆盖（`None` = 没有，按 `config/ai.json` 走）。
pub fn slot_launch_override(raw_slot: &str) -> Option<SlotLaunchOverride> {
    let slot = normalize_slot(raw_slot);
    slot_launch_overrides()
        .lock()
        .ok()?
        .get(slot.as_str())
        .cloned()
}

/// 记住一个槽位的启动覆盖；三个字段全空时删除覆盖（回到全局配置）。
pub fn remember_slot_launch_override(raw_slot: &str, override_cfg: SlotLaunchOverride) {
    let slot = normalize_slot(raw_slot);
    let cleaned = SlotLaunchOverride {
        model: clean_override_field(override_cfg.model),
        provider: clean_override_field(override_cfg.provider),
        cwd: clean_override_field(override_cfg.cwd),
    };
    let Ok(mut guard) = slot_launch_overrides().lock() else {
        return;
    };
    if cleaned.is_empty() {
        guard.remove(slot.as_str());
    } else {
        guard.insert(slot, cleaned);
    }
}

/// 覆盖里的 `model` / `id` / `name` 是否命中这条已保存模型。
pub(crate) fn profile_matches(profile: &AiModelProfile, wanted: &str) -> bool {
    profile.id == wanted || profile.model == wanted || profile.name == wanted
}

/// 在 `saved_models` 里找覆盖指名的模型；同时给了 `provider` 时优先同 provider 那条。
pub(crate) fn match_launch_override_profile<'a>(
    config: &'a AiConfig,
    wanted: &str,
    provider: Option<&str>,
) -> Option<&'a AiModelProfile> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    if let Some(provider) = provider {
        if let Some(hit) = config
            .saved_models
            .iter()
            .find(|profile| profile_matches(profile, wanted) && profile.provider.eq_ignore_ascii_case(provider))
        {
            return Some(hit);
        }
    }
    config
        .saved_models
        .iter()
        .find(|profile| profile_matches(profile, wanted))
}

/// 把「这次 spawn 用哪个模型」的覆盖写进 `env`（纯函数，方便单测钉住键值）。
///
/// 命中 `saved_models` 时，凭据 / 端点 / 模型整组换成该条 profile —— 只改
/// `LUNAC_AGENT_MODEL` 会让新模型去请求旧供应商的端点，必然 401/404。
pub(crate) fn apply_launch_override_env(
    env: &mut Vec<(&'static str, String)>,
    config: &AiConfig,
    override_cfg: &SlotLaunchOverride,
) {
    let wanted = override_cfg
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let provider = override_cfg
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(wanted) = wanted else {
        // 只换了 provider：core-agent 用它判定协议（`LUNAC_AGENT_PROVIDER`）。
        if let Some(provider) = provider {
            set_env(env, "LUNAC_AGENT_PROVIDER", provider);
        }
        return;
    };
    let Some(profile) = match_launch_override_profile(config, wanted, provider) else {
        // 没有任何 profile 命中：至少把模型名换掉，端点沿用全局配置。
        set_env(env, "LUNAC_AGENT_MODEL", wanted);
        if let Some(provider) = provider {
            set_env(env, "LUNAC_AGENT_PROVIDER", provider);
        }
        return;
    };
    // profile 自带 url ⇒ 以它为准（全局 `agent_url` 只服务于全局那条配置，
    // 不能把显式选中的另一家供应商端点拉回旧地址）。
    let endpoint = if profile.url.trim().is_empty() {
        config.endpoint()
    } else {
        agent_endpoint(profile.url.as_str(), "")
    };
    if !endpoint.trim().is_empty() {
        set_env(env, "LUNAC_AGENT_BASE_URL", endpoint);
    }
    let token = if profile.key.trim().is_empty() {
        config.key.clone()
    } else {
        profile.key.clone()
    };
    if !token.trim().is_empty() {
        set_env(env, "LUNAC_AGENT_TOKEN", token);
    }
    let model = if profile.model.trim().is_empty() {
        wanted.to_string()
    } else {
        profile.model.clone()
    };
    set_env(env, "LUNAC_AGENT_MODEL", model);
    let effective_provider = if !profile.provider.trim().is_empty() {
        profile.provider.clone()
    } else {
        provider.unwrap_or("").to_string()
    };
    if !effective_provider.trim().is_empty() {
        set_env(env, "LUNAC_AGENT_PROVIDER", effective_provider);
    }
    if let Some(window) = profile.context_window.filter(|window| *window > 0) {
        set_env(env, "LUNAC_MAX_CONTEXT_TOKENS", window.to_string());
    }
    if !profile.thinking_effort.trim().is_empty() {
        set_env(env, "LUNAC_THINKING_EFFORT", profile.thinking_effort.clone());
    }
}

/// 覆盖里的工作目录：必须是**已存在的目录**才算数（写错路径不静默换目录）。
pub(crate) fn launch_override_cwd(override_cfg: &SlotLaunchOverride) -> Option<PathBuf> {
    let raw = override_cfg.cwd.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let dir = PathBuf::from(raw);
    dir.is_dir().then_some(dir)
}

/// 把槽位级启动覆盖实际落到 `spec` 上（模型/凭据走 env，工作目录走 `workdir`）。
///
/// 读不到 `config/ai.json` 时不静默失败：仍然覆盖 `LUNAC_AGENT_MODEL`，
/// 否则用户切了模型却跑回旧模型，比报错更难查。
pub(crate) fn apply_launch_override(root: &Path, spec: &mut LaunchSpec, override_cfg: &SlotLaunchOverride) {
    match load_config(root) {
        Ok((config, _)) => apply_launch_override_env(&mut spec.env, &config, override_cfg),
        Err(_) => {
            // 配置读不到：能定的只有模型名与 provider，端点/凭据沿用全局不可知。
            if let Some(model) = override_cfg
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                set_env(&mut spec.env, "LUNAC_AGENT_MODEL", model);
            }
            if let Some(provider) = override_cfg
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                set_env(&mut spec.env, "LUNAC_AGENT_PROVIDER", provider);
            }
        }
    }
    if let Some(cwd) = launch_override_cwd(override_cfg) {
        spec.workdir = cwd;
        // CLI 的最后位置参数是 workdir（`.`）；换目录时让它指向新目录。
        if let Some(last) = spec.args.last_mut() {
            if last == "." {
                *last = spec.workdir.display().to_string();
            }
        }
    }
}

/// Start a slot with extra CLI args (M7: `--resume-run <run_id>`).
pub fn start_slot_with_extra(root: &Path, raw_slot: &str, extra: &[String]) -> Result<(), String> {
    let slot = slot(raw_slot);
    // 整段串行化（P1-17）：判活、spawn、落状态之间不能让第二个调用挤进来。
    let _start_guard = slot
        .start_lock()
        .lock()
        .map_err(|_| "agent 启动锁损坏".to_string())?;
    clean_dead_slot(slot);
    if slot_running(slot) {
        return Ok(());
    }
    let mut spec = launch_spec_for_slot(root, slot.name.as_str())?;
    // 槽位级显式档位覆盖优先于宿主环境：同会话切档后旧环境值不得把它拉回来。
    if let Some(profile) = slot_tool_profile(slot.name.as_str()) {
        set_env(&mut spec.env, TOOL_PROFILE_ENV, profile);
    }
    // Batch 2C：槽位级启动覆盖（model / provider / cwd）优先于 config/ai.json。
    if let Some(override_cfg) = slot_launch_override(slot.name.as_str()) {
        apply_launch_override(root, &mut spec, &override_cfg);
    }
    let mut args = spec.args.clone();
    // 额外参数必须落在结尾的 `.` 位置参数之前，否则会被当成 workdir。
    if args.last().is_some_and(|last| last == ".") {
        args.pop();
        args.extend(extra.iter().cloned());
        args.push(".".to_string());
    } else {
        args.extend(extra.iter().cloned());
    }

    let mut cmd = Command::new(&spec.exe);
    // R1（2026-12-09）：`lunac-daemon.exe` 自身兼作 agent 入口 —— 加 `--agent` 进入
    // agent 模式。仍然是**独立子进程**（stdin/stdout 管道 + Job Object 不变）。
    if spec.self_agent {
        cmd.arg("--agent");
    }
    cmd.args(&args)
        .current_dir(&spec.workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：不弹控制台窗口。
        cmd.creation_flags(0x0800_0000);
    }
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    // 继承环境里必须删掉的变量（见 `env_removals_for_slot`）：`spec.env` 只描述
    // 「注入什么」，描述不了「不许带进什么」。
    for key in env_removals_for_slot(slot.name.as_str()) {
        cmd.env_remove(key);
    }
    // 同会话切档重启时把原会话 id 留在环境里，子进程据此在同一会话内继续。
    for (key, value) in slot_tool_restart_env(slot.name.as_str()) {
        cmd.env(key, value);
    }

    eprintln!(
        "[lunac-agent] spawn {} (config={}, model={}, cwd={})",
        spec.exe.display(),
        spec.config_path.display(),
        spec.model,
        spec.workdir.display()
    );
    crate::log::info(format!(
        "agent spawn {} (config={}, model={}, cwd={})",
        spec.exe.display(),
        spec.config_path.display(),
        spec.model,
        spec.workdir.display()
    ));

    let mut child = cmd.spawn().map_err(|e| {
        // release 没有控制台 ⇒ 这条必须落盘，否则「点了没反应」永远查不到原因。
        crate::log::error(format!("agent.exe 启动失败（{}）：{e}", spec.slot));
        format!("启动 agent.exe 失败: {e}")
    })?;
    let process_job = crate::child_job::scoped(&child);
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "agent.exe 没有可写的 stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "agent.exe 没有可读的 stdout".to_string())?;
    let stderr = child.stderr.take();

    // stdout：逐行入队（只收 JSON 行；错误 / 调试输出走 stderr）。
    //
    // 顺序是**先落状态（拿锁 + 换代次 + 清队列）再起读线程**：反过来的话，agent.exe
    // 开局就吐的事件会赶在 `events.clear()` 之前进队、随后被清掉；而上一轮刚停掉的
    // 读线程也可能在这时把最后一行塞进新会话。
    let mut guard = slot
        .state()
        .lock()
        .map_err(|_| "agent 状态锁损坏".to_string())?;
    guard.generation = guard.generation.wrapping_add(1);
    let gen = guard.generation;
    // 上一轮残留的事件不能带进新会话。
    guard.events.clear();
    guard.event_log.clear();
    guard.child = Some(child);
    guard.job = process_job;
    drop(guard);
    // stdin 走自己的锁：状态锁已经放了，写管道时不会再挡住轮询。
    slot.set_input(Some(stdin));

    let broadcast = spec.broadcast_vscode;
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let current = match slot.state().lock() {
                Ok(mut guard) => {
                    let pushed = enqueue_if_current(&mut guard, gen, trimmed);
                    if pushed {
                        slot.event_notify.notify_all();
                    }
                    pushed
                }
                Err(_) => false,
            };
            if !current {
                // 代次变了（已经 stop 或换了新会话）：别再往队列里写。
                break;
            }
            // VSCode 扩展的 SSE 桥（v1 `cli_bridge::broadcast_output` 的等价物）：
            // 与 Dart 的 `lunac_agent_poll` 队列**并行**，两边互不抢占。
            // 只有 `main` 槽广播 —— 桌宠 / 侧对话的事件不该出现在编辑器里。
            if broadcast {
                crate::vscode_bridge::broadcast(trimmed);
            }
        }
    });
    // stderr：只进宿主日志，不进协议。
    if let Some(stderr) = stderr {
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                eprintln!("[lunac-agent] {line}");
                crate::log::warn(format!("[agent] {line}"));
            }
        });
    }

    Ok(())
}

/// 往 agent 的 stdin 写一条 JSON（`main` 槽；自动补换行并 flush）。
pub fn send(line: &str) -> Result<(), String> {
    send_slot(SLOT_MAIN, line)
}

/// 往某个槽位的 stdin 写一条 JSON（自动补换行并 flush）。
///
/// **阻塞只发生在写管道上**（P1-17）：这里拿的是该槽 stdin 自己的锁，状态锁一次都没碰。
/// 管道写满时本次调用会等，但轮询（`poll_slot`）、读线程入队、`running_slot` 全都不受影响。
pub fn send_slot(raw_slot: &str, line: &str) -> Result<(), String> {
    let slot = slot(raw_slot);
    let mut guard = slot.input.lock().unwrap_or_else(|e| e.into_inner());
    let Some(stdin) = guard.as_mut() else {
        return Err("agent 未启动".to_string());
    };
    if let Err(e) = writeln!(stdin, "{}", line.trim_end()).and_then(|_| stdin.flush()) {
        // 管道断了：所有权就地释放（`ChildStdin` 的 Drop 会关句柄）。
        *guard = None;
        return Err(format!("写入 agent 失败: {e}"));
    }
    Ok(())
}

/// 取走 `main` 槽队首一条事件（没有则 None）。Dart 侧轮询用。
pub fn poll() -> Option<String> {
    poll_slot(SLOT_MAIN)
}

/// 取走某个槽位队首一条事件（没有则 None）。
pub fn poll_slot(raw_slot: &str) -> Option<String> {
    slot(raw_slot).state().lock().ok()?.events.pop_front()
}

/// 非破坏性读取某槽位在 `after_seq` 之后的所有事件，返回 `(seq, raw_json)` 列表。
/// WebSocket 断连重连 / 窗口隐藏重显时按游标补齐缺口帧，彻底消除单队列 pop 丢帧。
pub fn read_slot_events_since(raw_slot: &str, after_seq: u64) -> Vec<(u64, String)> {
    let Ok(guard) = slot(raw_slot).state().lock() else {
        return Vec::new();
    };
    guard
        .event_log
        .iter()
        .filter(|(seq, _)| *seq > after_seq)
        .cloned()
        .collect()
}

/// 事件驱动等待某槽位在 `after_seq` 之后的新帧（无新帧时阻塞在 Condvar，直到有帧/被唤醒/超时）。
pub fn wait_slot_events_since(
    raw_slot: &str,
    after_seq: u64,
    timeout: std::time::Duration,
) -> Vec<(u64, String)> {
    let s = slot(raw_slot);
    let Ok(mut guard) = s.state().lock() else {
        return Vec::new();
    };
    let collect = |g: &AgentState| -> Vec<(u64, String)> {
        g.event_log
            .iter()
            .filter(|(seq, _)| *seq > after_seq)
            .cloned()
            .collect()
    };
    let ready = collect(&guard);
    if !ready.is_empty() || timeout.is_zero() {
        return ready;
    }
    if let Ok((next_guard, _)) = s.event_notify.wait_timeout(guard, timeout) {
        guard = next_guard;
        return collect(&guard);
    }
    Vec::new()
}

/// 主动唤醒某槽位上阻塞等待的 WebSocket 推流线程（例如客户端断开连接时）。
pub fn notify_slot_waiters(raw_slot: &str) {
    slot(raw_slot).event_notify.notify_all();
}

/// 槽位当前最新事件序列号（无事件时为 0）。
pub fn slot_latest_seq(raw_slot: &str) -> u64 {
    slot(raw_slot)
        .state()
        .lock()
        .ok()
        .and_then(|guard| guard.event_log.back().map(|(seq, _)| *seq))
        .unwrap_or(0)
}

/// 标记某条事件已被 daemon 侧状态机观测过（确保多 WS 连接不会重复计费 / 重复落盘）。
/// 返回 `true` 表示首次观测，`false` 表示此前已观测过。
pub fn claim_slot_observed(raw_slot: &str, seq: u64) -> bool {
    let Ok(mut guard) = slot(raw_slot).state().lock() else {
        return false;
    };
    if seq <= guard.last_observed_seq {
        return false;
    }
    guard.last_observed_seq = seq;
    true
}

/// 停掉 `main` 槽的 agent（退出应用 / 重启对话时调用）。
/// M7: stop the slot (if live) and start it with `--resume-run <run_id>`.
pub fn start_slot_resume(root: &Path, raw_slot: &str, run_id: &str) -> Result<(), String> {
    stop_slot(raw_slot);
    std::thread::sleep(std::time::Duration::from_millis(250));
    start_slot_with_extra(
        root,
        raw_slot,
        &["--resume-run".to_string(), run_id.to_string()],
    )
}

/// 同会话切档（CleanCore ↔ HeavyCore）：带上原 session id 重启该 slot。
///
/// 常驻子进程只在 spawn 时读一次 `LUNAC_TOOL_PROFILE`，不重启就换不掉已经加载
/// 好的工具集。会话 id 以 `LUNAC_RESUME_SESSION` 传下去；只有当它是 provider
/// 自己的会话 id（UUID 形状）时才追加 `--resume`，否则 CLI 会因为「不认识这个
/// 会话」直接退出，把整轮对话弄没。
pub fn restart_slot_with_profile(
    root: &Path,
    raw_slot: &str,
    profile: &str,
    session_id: &str,
) -> Result<(), String> {
    remember_slot_tool_profile(raw_slot, profile);
    stop_slot(raw_slot);
    // 与 `start_slot_resume` 同样的收紧间隔：给被杀的旧进程一点时间释放会话文件，
    // 否则新进程一启动就去抢同一份锁。
    std::thread::sleep(std::time::Duration::from_millis(250));
    let session = session_id.trim();
    let extra = if is_resumable_session_id(session) {
        vec!["--resume".to_string(), session.to_string()]
    } else {
        Vec::new()
    };
    remember_tool_restart_env(raw_slot, session);
    start_slot_with_extra(root, raw_slot, &extra)
}

/// 同一 slot 切到**另一个会话**时强制重启它的子进程（7.1-A）。
///
/// 为什么必须重启：`agent.exe` 的 `history` 活在进程内存里。渲染层复用同一个槽位
/// （例如 `chat0`）新开一条会话时，旧进程里还留着上一个会话的完整对话；下一条无主语
/// 指令（「再试一次 / 继续」）会直接指向上一个会话的旧任务。重启子进程是清空内存
/// history 的唯一可靠手段。
///
/// 新会话故意**不**带 `--resume` / `LUNAC_RESUME_SESSION`：那是带进旧会话上下文的
/// 入口，与「新会话干净开始」正好相反。
pub fn restart_slot_for_new_session(
    root: &Path,
    raw_slot: &str,
    session_id: &str,
) -> Result<(), String> {
    stop_slot(raw_slot);
    // 与 `restart_slot_with_profile` 同样的收紧间隔：给被杀的旧进程时间释放会话文件。
    std::thread::sleep(std::time::Duration::from_millis(250));
    // 清掉旧会话残留在环境里的恢复标记。
    remember_tool_restart_env(raw_slot, "");
    let _ = session_id;
    start_slot_with_extra(root, raw_slot, &[])
}

/// 该 id 是否是 provider 自己签发的会话 id（UUID 形状）。
pub(crate) fn is_resumable_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

/// 记住某个槽位下次 spawn 需要带下去的环境（`LUNAC_RESUME_SESSION`）。
pub(crate) fn remember_tool_restart_env(raw_slot: &str, session_id: &str) {
    let slot = normalize_slot(raw_slot);
    let Ok(mut guard) = tool_restart_env().lock() else {
        return;
    };
    if session_id.is_empty() {
        guard.remove(slot.as_str());
        return;
    }
    guard.insert(
        slot,
        vec![("LUNAC_RESUME_SESSION", session_id.to_string())],
    );
}

pub(crate) fn slot_tool_restart_env(raw_slot: &str) -> Vec<(&'static str, String)> {
    let slot = normalize_slot(raw_slot);
    tool_restart_env()
        .lock()
        .ok()
        .and_then(|guard| guard.get(slot.as_str()).cloned())
        .unwrap_or_default()
}

pub(crate) static TOOL_RESTART_ENV: OnceLock<Mutex<std::collections::HashMap<String, Vec<(&'static str, String)>>>> =
    OnceLock::new();

pub(crate) fn tool_restart_env() -> &'static Mutex<std::collections::HashMap<String, Vec<(&'static str, String)>>>
{
    TOOL_RESTART_ENV.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// `taskkill /T /F /PID <pid>`：停槽时的整树兜底（子进程 / 孙进程一并结束）。
/// 失败只记日志：目标可能已经退出，不能影响后续的 `wait()`。
fn kill_tree_by_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    let mut cmd = std::process::Command::new("taskkill");
    cmd.arg("/T").arg("/F").arg("/PID").arg(pid.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    if let Err(error) = cmd.status() {
        crate::log::warn(format!("taskkill /T /F /PID {pid} 失败：{error}"));
    }
}

pub fn stop() {
    stop_slot(SLOT_MAIN);
}

/// 停掉某个槽位的 agent。
///
/// **不在锁里 `wait()`**（P1-17）：`child.wait()` 要等子进程真的退出（它是被
/// kill 的，但回收仍要走内核），期间拿着状态锁会让整个应用的轮询一起卡住。
/// 现在锁里只做「换代次 + 把 child 与 job 取出来」，`wait()` 在锁外。
pub fn stop_slot(raw_slot: &str) {
    let slot = slot(raw_slot);
    let (mut child, had_scoped_job) = {
        let Ok(mut guard) = slot.state().lock() else {
            return;
        };
        // 先换代次：正在退出的 stdout 读线程一旦发现代次不符就自行停手，不会把尾巴
        // 事件写进下一次会话。
        guard.generation = guard.generation.wrapping_add(1);
        guard.events.clear();
        // Drop the kill-on-close job before waiting for the agent. This terminates
        // helpers too and prevents them from keeping the agent's output pipes open.
        let had_scoped_job = guard.job.take().is_some();
        slot.event_notify.notify_all();
        (guard.child.take(), had_scoped_job)
    };
    // stdin 可能正被 `send` 握着；那把锁会先等这次写结束（最多一次管道写的时长）。
    slot.set_input(None);
    if let Some(mut child) = child.take() {
        crate::log::info(format!("agent stop slot={} pid={}", slot.name, child.id()));
        // 整棵进程树强杀：即便 scoped job 建/挂失败（嵌套 job 受限的环境），
        // 也不能只 child.kill() 留下 agent 底下的 cmd / cargo / node 继续跑。
        kill_tree_by_pid(child.id());
        if !had_scoped_job {
            // Scoped job creation/assignment can fail in nested-job environments.
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

/// 停掉**所有**槽位（应用退出时调用）：`main` / `pet` / `side` 一个都不留。
///
/// 为什么要这个出口：三个槽各有一个子进程，任何一个漏掉都会在退出后留下
/// 孤儿 agent.exe（还握着 config 目录）。Dart 侧 `stopAllAgents()` 调它。
///
/// 多会话槽（`chat<N>`，2026-12-05）是**按需创建**的，不在那三个常量里 ——
/// 只遍历固定名就会把每个跑过的并行会话各留一个孤儿进程，所以这里以登记表为准。
pub fn stop_all_slots() {
    // 先把名字抄出来再停：`stop_slot` 内部会取同一把锁，持锁遍历会自锁。
    for name in slot_names() {
        stop_slot(name.as_str());
    }
    // 兜底：三个固定槽位即使还没登记也停一次（幂等，没进程就是空操作）。
    for name in [SLOT_MAIN, SLOT_PET, SLOT_SIDE] {
        stop_slot(name);
    }
}

/// 当前已登记的槽位名（`main` / `pet` / `side` / 按需创建的 `chat<N>`）。
///
/// 2.7-A：`interrupt-active` 靠它遍历「所有活着的 slot」；漏掉按需创建的
/// `chat<N>` 就会把并行会话的孤儿进程留在后台。
pub fn slot_names() -> Vec<String> {
    let guard = slots().lock().unwrap_or_else(|e| e.into_inner());
    guard.keys().cloned().collect()
}

/// agent 是否在跑（`main` 槽）。
pub fn running() -> bool {
    slot_running(slot(SLOT_MAIN))
}

/// 某个槽位是否在跑（已退出 / 未启动都算 false；顺手回收僵尸进程）。
pub fn running_slot(raw_slot: &str) -> bool {
    slot_running(slot(raw_slot))
}

pub(crate) fn slot_running(slot: &AgentSlot) -> bool {
    let Ok(mut guard) = slot.state().lock() else {
        return false;
    };
    match guard.child.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(None) => true,
            other => {
                log_agent_gone(slot, &other);
                guard.child = None;
                // The agent may have exited while a helper still holds one of
                // its inherited pipe handles; closing the scoped job kills that
                // process tree as well.
                guard.job = None;
                drop(guard);
                slot.set_input(None);
                false
            }
        },
        None => false,
    }
}

/// Record **why** the backend disappeared.
///
/// Before this, a crashed `agent.exe` was indistinguishable from a clean stop:
/// every path just cleared `child` and the only thing the user saw was the
/// busy-watchdog closing the spinner ("agent 已无动静"). 2026-12-05 the backend
/// died of an access violation (0xC0000005) in the middle of a parallel
/// tool batch and nothing in the host log said so - the reason was only
/// recoverable from the Windows application event log.
pub(crate) fn log_agent_gone(slot: &AgentSlot, poll: &std::io::Result<Option<std::process::ExitStatus>>) {
    match poll {
        Ok(Some(status)) => {
            // `Display` prints "exit code: N" / "signal: N" on Unix and
            // "exit code: N" on Windows; the raw NTSTATUS of an access
            // violation shows up as a large negative-free number (0xC0000005).
            crate::log::warn(format!(
                "agent 已退出 slot={} status={} (code={:?})",
                slot.name,
                status,
                status.code()
            ));
        }
        Ok(None) => {}
        Err(e) => {
            crate::log::warn(format!("查询 agent 退出状态失败 slot={}：{e}", slot.name));
        }
    }
}

/// 收掉「已经自己退出、但我们还留着记录」的会话（启动前清理）。
pub(crate) fn clean_dead_slot(slot: &AgentSlot) {
    let alive = {
        let Ok(mut guard) = slot.state().lock() else {
            return;
        };
        match guard.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                other => {
                    log_agent_gone(slot, &other);
                    guard.child = None;
                    guard.job = None;
                    false
                }
            },
            None => false,
        }
    };
    if !alive {
        slot.set_input(None);
    }
}
