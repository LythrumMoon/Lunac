// core-agent/src/sandbox_win/runner.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
#[cfg(windows)] use super::policy::{extra_cwd_grant};
use super::restore::{Undo};
#[cfg(windows)] use super::acl_cache::{GrantStatus, session_grant};
/// 一次准备就绪的沙箱：授予的 ACL、临时目录，以及最终**实际可用**的级别。
pub struct Sandbox {
    pub(super) spec: SandboxSpec,
    pub(super) level: SandboxLevel,
    /// 降级原因（走到 `AppContainer` 时为空）。要进工具输出，别让用户猜。
    pub(super) reason: Option<String>,
    /// 本次命令的还原句柄：**只装临时目录那两项**（删目录 + 还原它的 ACL）。
    /// 工作区 / 工具链的授权在会话级缓存里，由 `cleanup_session_acls()` 在进程退出时
    /// 统一还原 —— 单条命令结束**不再**递归改写整个工作区。
    pub(super) restorer: Arc<std::sync::Mutex<Option<Restorer>>>,
    #[cfg(windows)]
    pub(super) app_container_sid: Option<win::OwnedSid>,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // 显式 drop 一次：临时目录在**这次执行结束时**就收回，而不是等某个 `Arc` 的最后
        // 一个引用消失（`restorer()` 若被别处持有，最迟也在那里收）。
        if let Ok(mut slot) = self.restorer.lock() {
            if let Some(mut r) = slot.take() {
                r.rollback();
            }
        }
    }
}

impl Sandbox {
    /// 按规格准备沙箱：尽力拿到 `AppContainer`，拿不到就**如实**降级。
    ///
    /// 这一步只建 SID / 改 ACL，**不启动进程**。任何失败都不让调用失败 —— 沙箱的价值是
    /// 「尽量关」，不是「关不上就不许跑命令」（那只会让模型改用别的路径硬来）。
    pub fn prepare(spec: SandboxSpec) -> Self {
        Self::prepare_with(spec, None)
    }

    /// 指定**最高可用级别**（不向上越级）：用于 AppContainer 起不来的兼容回退
    /// （例如 `powershell.exe` 在容器里 `0xC0000142` DLL 初始化失败）。
    /// 只会降级、不会绕过诚实汇报 —— 结果里的 level / reason 仍是实际生效的那一级。
    pub fn prepare_forced(spec: SandboxSpec, forced: SandboxLevel) -> Self {
        Self::prepare_with(spec, Some(forced))
    }

    fn prepare_with(spec: SandboxSpec, forced: Option<SandboxLevel>) -> Self {
        let mut restore_actions: Vec<Undo> = Vec::new();
        if let Err(e) = std::fs::create_dir_all(&spec.temp_dir) {
            crate::log::warn(format!(
                "沙箱临时目录建不出来（{}）：{e}",
                spec.temp_dir.display()
            ));
        } else {
            restore_actions.push(Undo::RemoveDir(spec.temp_dir.clone()));
        }

        let mut level = SandboxLevel::JobOnly;
        let mut reason: Option<String> = None;
        #[cfg(windows)]
        let mut app_container_sid: Option<win::OwnedSid> = None;

        if !spec.mode.confined() {
            reason = Some("full-access: filesystem is not restricted by design".into());
        } else if matches!(forced, Some(SandboxLevel::RestrictedToken)) {
            #[cfg(windows)]
            match win::restricted_token_available() {
                Ok(true) => {
                    level = SandboxLevel::RestrictedToken;
                    reason = Some(
                        "AppContainer could not host this binary; forced restricted_token".into(),
                    );
                }
                Ok(false) | Err(_) => {
                    reason = Some(
                        "AppContainer could not host this binary and restricted_token is \
                         unavailable; only job/timeout remain"
                            .into(),
                    );
                }
            }
            #[cfg(not(windows))]
            {
                reason = Some("no Windows kernel sandbox on this platform".into());
            }
        } else if matches!(forced, Some(SandboxLevel::JobOnly)) {
            reason = Some("forced job_only by the caller; no kernel isolation".into());
        } else {
            #[cfg(windows)]
            {
                match win::app_container() {
                    Ok((sid, note)) => {
                        if let Some(n) = note {
                            crate::log::info(format!("沙箱 AppContainer: {n}"));
                        }
                        // 授权：可写根给读+写+执行+删除；只读档只给读+执行。
                        //
                        // 工作区走**会话级缓存**（`session_grant`）：同一个目录整个进程只
                        // 改写一次 DACL —— `SetNamedSecurityInfoW` 对 30 万文件的工作区是
                        // 数十秒的递归操作。命中缓存时既不调用底层，也不进本次 `Restorer`，
                        // 因此命令结束不会把整个工作区的 ACL 改回去。
                        let writable = spec.mode == SandboxMode::WorkspaceWrite;
                        let mut granted = 0usize;
                        let mut cached = 0usize;
                        if let Some(ws) = spec.workspace.clone() {
                            match session_grant(&ws, &sid, writable) {
                                GrantStatus::Granted => granted += 1,
                                GrantStatus::Cached | GrantStatus::KnownFailure => cached += 1,
                                GrantStatus::Failed => {}
                            }
                        }
                        // P0.1：`cwd` 与 `workspace` 不是同一个目录时（会话工作区覆盖 / worktree），
                        // 也要给 `cwd` 本身一条**只读**（读+执行+遍历）ACE —— 否则容器进不去这个
                        // 目录，`lpCurrentDirectory` 落不下去，PowerShell 的工作目录漂到 `C:\`。
                        // 写权限仍然只属于 `workspace`，这里刻意 `writable = false`。
                        if let Some(extra) =
                            spec.cwd.as_deref().and_then(|c| extra_cwd_grant(c, spec.workspace.as_deref()))
                        {
                            match session_grant(&extra, &sid, false) {
                                GrantStatus::Granted | GrantStatus::Cached => {}
                                GrantStatus::KnownFailure | GrantStatus::Failed => {
                                    crate::log::warn(format!(
                                        "沙箱 cwd 只读授权失败（{}）—— 容器内工作目录可能落不下去",
                                        extra.display()
                                    ));
                                }
                            }
                        }
                        // 沙箱临时目录**不进会话缓存**：它随每条命令建、随命令删，新建出来
                        // 的空目录没有那条继承 ACE，缓存会让下一次拿到「已授权但实际没有」
                        // 的假象。它极小，单独授予 + 随本次命令还原 <1ms。
                        match win::grant_dir(&spec.temp_dir, &sid, writable) {
                            Ok(undo) => {
                                granted += 1;
                                restore_actions.push(undo);
                            }
                            Err(why) => crate::log::warn(format!(
                                "沙箱 ACL 授予失败（{}）：{why}",
                                spec.temp_dir.display()
                            )),
                        }
                        if granted == 0 && cached == 0 {
                            reason =
                                Some("AppContainer SID 建好了，但一个根都没授权成功".into());
                        }
                        // Dogfood-5：PATH 上的工具链 / 运行时目录只给**读 + 执行**。
                        // 少了这一段，`cargo` / `node` 在 AppContainer 里根本起不来
                        // （可执行文件读不到 = 0xC0000135 / 拒绝访问），于是「沙箱里跑
                        // tsc --noEmit」看起来像工具链坏了。写权限一条都不给：写仍然
                        // 只属于工作区根与沙箱临时目录。
                        let mut toolchain_granted = 0usize;
                        let toolchain_dirs = toolchain_read_exec_dirs_from_env();
                        for dir in &toolchain_dirs {
                            let targets: Vec<PathBuf> = match dir.grant {
                                ToolchainGrant::Root => vec![dir.path.clone()],
                                ToolchainGrant::Children => {
                                    match std::fs::read_dir(&dir.path) {
                                        Ok(entries) => {
                                            let mut children: Vec<PathBuf> = entries
                                                .flatten()
                                                .map(|e| e.path())
                                                .filter(|p| p.is_dir())
                                                .collect();
                                            // 稳定顺序：同一台机器每次跑出同一串日志。
                                            children.sort();
                                            children
                                        }
                                        Err(why) => {
                                            crate::log::warn(format!(
                                                "沙箱工具链目录读不出子目录（{}）：{why}",
                                                dir.path.display()
                                            ));
                                            Vec::new()
                                        }
                                    }
                                }
                            };
                            for target in targets {
                                match session_grant(&target, &sid, false) {
                                    GrantStatus::Granted | GrantStatus::Cached => {
                                        toolchain_granted += 1;
                                    }
                                    GrantStatus::KnownFailure | GrantStatus::Failed => {}
                                }
                            }
                        }
                        if !toolchain_dirs.is_empty() {
                            crate::log::info(format!(
                                "沙箱工具链只读授权：{} 个目录候选，{} 个授予成功",
                                toolchain_dirs.len(),
                                toolchain_granted
                            ));
                        }
                        app_container_sid = Some(sid);
                        // ACL 授权与属性表都可能在启动那一刻失败 ⇒ 级别先按 AppContainer 报，
                        // 真启动失败时 `exec` 会把那一级**改写**成实际走通的那条路。
                        level = SandboxLevel::AppContainer;
                    }
                    Err(why) => {
                        crate::log::warn(format!("AppContainer 不可用，转受限令牌：{why}"));
                        match win::restricted_token_available() {
                            Ok(true) => {
                                level = SandboxLevel::RestrictedToken;
                                reason = Some(format!("AppContainer 不可用（{why}）"));
                            }
                            Ok(false) => {
                                reason = Some(format!(
                                    "AppContainer 与受限令牌都不可用（{why}）；仅进程树与超时生效"
                                ));
                            }
                            Err(e) => {
                                reason = Some(format!(
                                    "AppContainer 不可用（{why}）；受限令牌探测失败（{e}）"
                                ));
                            }
                        }
                    }
                }
            }
            #[cfg(not(windows))]
            {
                reason = Some("this platform has no Windows kernel sandbox; only job/timeout".into());
            }
        }

        crate::log::info(format!(
            "沙箱就绪 level={} mode={} net={} workspace={}",
            level.as_str(),
            spec.mode.as_str(),
            if spec.network { "on" } else { "off" },
            spec.workspace
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(none)".into()),
        ));

        Sandbox {
            spec,
            level,
            reason,
            restorer: Arc::new(std::sync::Mutex::new(Some(Restorer {
                actions: restore_actions,
            }))),
            #[cfg(windows)]
            app_container_sid,
        }
    }

    pub fn level(&self) -> SandboxLevel {
        self.level
    }

    /// 降级 / 说明原因（没有就是 `None`）。
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// 供工具输出用的**如实**说明：哪一级、管住了什么、没管住什么。
    pub fn honesty_note(&self) -> String {
        let base = match self.level {
            SandboxLevel::AppContainer => {
                "isolation: appcontainer — filesystem outside the granted roots, and outbound \
                 network when net=off, are blocked by the kernel."
            }
            SandboxLevel::RestrictedToken => {
                "isolation: restricted_token — admin privileges removed (writes outside the \
                 workspace fail), but the whole disk stays READABLE and the network is NOT \
                 kernel-blocked."
            }
            SandboxLevel::JobOnly => {
                "isolation: job_only — NO filesystem or network isolation; only process-tree \
                 kill and timeout are enforced. Do not treat this run as sandboxed."
            }
        };
        match &self.reason {
            Some(why) => format!("{base} reason: {why}"),
            None => base.to_string(),
        }
    }

    /// 本次命令的还原句柄（只含临时目录）。单测用它**显式**驱动一次逐命令还原；
    /// 工作区 ACL 在会话缓存里，要还原请用 `cleanup_session_acls()`。
    #[allow(dead_code)]
    pub fn restorer(&self) -> Arc<std::sync::Mutex<Option<Restorer>>> {
        Arc::clone(&self.restorer)
    }
}

/// 一次沙箱执行的收尾信息。
#[derive(Debug, Clone)]
pub struct ExecMeta {
    /// 实际用的级别（由执行路径回报，不信任何全局状态）。
    pub level: SandboxLevel,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stopped: bool,
    pub stdout_bytes: usize,
    pub stderr_bytes: usize,
    /// 输出是否被上限截过。
    pub truncated: bool,
}

impl Default for ExecMeta {
    fn default() -> Self {
        ExecMeta {
            level: SandboxLevel::JobOnly,
            exit_code: None,
            timed_out: false,
            stopped: false,
            stdout_bytes: 0,
            stderr_bytes: 0,
            truncated: false,
        }
    }
}

/// 一次执行的完整结果。
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub meta: ExecMeta,
    pub stdout: String,
    pub stderr: String,
    /// 降级 / 平台说明（拼在头部行后面的那一句）。
    pub note: Option<String>,
}

impl Outcome {
    /// 工具结果的头部行：`[sandbox: <level> | mode=<mode> | net=<on/off> | exit=<code>]`。
    ///
    /// 级别取**实际**生效的那一级（降级了就写降级后的名字，绝不写期望值）。
    pub fn header(&self, mode: SandboxMode, network: bool) -> String {
        let code = if self.meta.timed_out {
            "timeout".to_string()
        } else if self.meta.stopped {
            "cancelled".to_string()
        } else {
            match self.meta.exit_code {
                Some(c) => c.to_string(),
                None => "none".to_string(),
            }
        };
        format!(
            "[sandbox: {} | mode={} | net={} | exit={}]",
            self.meta.level.as_str(),
            mode.as_str(),
            if network { "on" } else { "off" },
            code
        )
    }
}

/// 取消信号：把 `tools::ShellControl::stop` 与 `main` 的回合取消并成一个询问面。
///
/// 抽象成 trait 是为了单测（那里没有 shell 控制块，也要能驱动「超时 / 取消」两条路径）。
pub trait CancelFlag: Send + Sync {
    /// 用户点了「停止」（这一条命令）。
    fn stop(&self) -> bool;
    /// 用户中断了整个回合（前端 Stop / Ctrl+C）。
    fn turn_cancelled(&self) -> bool;
}

/// 什么都没有的取消源（测试与「无控制块」路径用）。
#[cfg(test)]
pub struct NoCancel;

#[cfg(test)]
impl CancelFlag for NoCancel {
    fn stop(&self) -> bool {
        false
    }
    fn turn_cancelled(&self) -> bool {
        false
    }
}

/// 由「这一条命令的停止位」+「本回合是否已取消」构成的取消源（单测与无控制块路径用）。
///
/// 生产路径走 `tools::PolledCancel` —— 它直接读 `ShellControl` 里那两个原子量。
/// 这一份是给「没有控制块」的情形准备的（子代理 / 单发 / 单测）：沙箱同样要能被
/// 回合取消打断，而那时没有任何 `ShellControl` 可读。
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
pub struct ShellCancel {
    pub stop: Arc<AtomicBool>,
    pub turn: Arc<AtomicBool>,
}

#[cfg(test)]
impl CancelFlag for ShellCancel {
    fn stop(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    fn turn_cancelled(&self) -> bool {
        self.turn.load(Ordering::Relaxed)
    }
}

/// 执行一次沙箱命令。
///
/// `max_out` 是**每路**输出的字节上限（与 `tools.rs` 的 `MAX_PIPE_BYTES` 同一口径，
/// 由调用方传入 —— 模块内不另立常量，两处硬编码必然漂移）。
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn exec(
    sandbox: &Sandbox,
    command: &str,
    cwd: Option<&Path>,
    timeout: Duration,
    max_out: usize,
    cancel: &dyn CancelFlag,
) -> Result<Outcome, String> {
    if command.trim().is_empty() {
        return Err("command must not be empty".into());
    }
    // A zero timeout means "use the shared default" (30 s, aligned with the
    // host Job Object module) instead of "no timeout at all".
    let timeout = if timeout.is_zero() {
        Duration::from_millis(DEFAULT_TIMEOUT_MS)
    } else {
        timeout
    };
    #[cfg(windows)]
    {
        let mut out = win::exec(sandbox, command, cwd, timeout, max_out, cancel)?;
        out.note = sandbox.reason().map(str::to_string);
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let _ = (sandbox, cwd, timeout, max_out, cancel);
        Err(
            "SandboxExec is Windows-only: this build has no kernel sandbox on this platform. \
             Use Cmd / PowerShell instead."
                .into(),
        )
    }
}
