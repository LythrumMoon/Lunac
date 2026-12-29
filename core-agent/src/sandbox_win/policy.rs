// core-agent/src/sandbox_win/policy.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
/// `Cmd` / `PowerShell` 的隔离策略档。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellSandboxPolicy {
    /// 默认顺滑档：普通进程 + Job Object（4 GiB 内存上限 + 进程树强杀），**不套 AppContainer**。
    #[default]
    JobOnly,
    /// 严格档：AppContainer 内核沙箱（工作区之外 kernel-denied）。
    StrictKernel,
}

/// 档位字符串的归一化：大小写不敏感，`-` / `_` 视为同一种分隔。
pub(super) fn normalize_tier(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace(['-', '_'], "")
}

impl ShellSandboxPolicy {
    /// 对外标识（日志用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            ShellSandboxPolicy::JobOnly => "job-only",
            ShellSandboxPolicy::StrictKernel => "strict-kernel",
        }
    }

    /// 这一档是否真的把文件系统关进内核边界（用户态档恒为假）。
    pub fn is_kernel_confined(&self) -> bool {
        matches!(self, ShellSandboxPolicy::StrictKernel)
    }

    /// 对应的 [`SandboxLevel`]（用户态档 = `JobOnly`，严格档 = `AppContainer`）。
    ///
    /// 严格档起不来时由 [`Sandbox::prepare_with`] 如实降级，绝不冒充。
    pub fn level(&self) -> SandboxLevel {
        match self {
            ShellSandboxPolicy::JobOnly => SandboxLevel::JobOnly,
            ShellSandboxPolicy::StrictKernel => SandboxLevel::AppContainer,
        }
    }

    /// 输出横幅：用户态档必须带诚实说明，严格档不额外加（头部行已写 `appcontainer`）。
    pub fn banner(&self) -> Option<&'static str> {
        match self {
            ShellSandboxPolicy::JobOnly => Some(JOB_ONLY_BANNER),
            ShellSandboxPolicy::StrictKernel => None,
        }
    }

    /// `LUNAC_SANDBOX_STRICT` 是否显式要求严格内核隔离。
    pub fn strict_requested(raw: Option<&str>) -> bool {
        matches!(
            raw.map(normalize_tier).as_deref(),
            Some("1")
                | Some("true")
                | Some("yes")
                | Some("on")
                | Some("strict")
                | Some("appcontainer")
                | Some("kernel")
        )
    }

    /// `LUNAC_SANDBOX_MODE` 的显式档位覆盖（认不出返回 `None`，交给默认策略）。
    pub fn explicit_tier(raw: Option<&str>) -> Option<Self> {
        match raw.map(normalize_tier).as_deref() {
            Some("appcontainer") | Some("strict") | Some("kernel") => Some(Self::StrictKernel),
            Some("jobonly") | Some("usermode") | Some("userspace") => Some(Self::JobOnly),
            _ => None,
        }
    }

    /// `--permission-mode` 是否是用户显式选定的「完全放行」档。
    pub fn is_bypass_permission_mode(mode: &str) -> bool {
        matches!(
            normalize_tier(mode).as_str(),
            "bypasspermissions" | "bypass" | "dangerouslyskippermissions"
        )
    }

    /// 纯决策函数（可单测，不读进程环境）。
    ///
    /// 优先级（从高到低）：
    ///   ① `LUNAC_SANDBOX_STRICT=1` ⇒ 严格 AppContainer；
    ///   ② `LUNAC_SANDBOX_MODE=appcontainer|strict|job-only` ⇒ 显式档位；
    ///   ③ 其余（无论审批档位 / 运行模式）⇒ 用户态 Job 限额（默认）。
    ///
    /// Batch A：「项目 = 工作基准，不再 = 钣笼」。默认策略统一为 [`Self::JobOnly`]
    /// （Job Object 进程树回收 + 4GiB 内存上限 + 超时强杀 + 防 fork-bomb），
    /// 只有显式 `LUNAC_SANDBOX_STRICT=1` 或 `LUNAC_SANDBOX_MODE=appcontainer` 才启用
    /// AppContainer。审批档位（bypass / auto / manual）不再影响沙箱层级。
    pub fn resolve(
        permission_mode: &str,
        run_mode: Option<&str>,
        strict_env: Option<&str>,
        tier_env: Option<&str>,
    ) -> Self {
        if Self::strict_requested(strict_env) {
            return Self::StrictKernel;
        }
        if let Some(tier) = Self::explicit_tier(tier_env) {
            return tier;
        }
        let _ = (permission_mode, run_mode);
        Self::JobOnly
    }

    /// 生产入口：读进程级 `--permission-mode`（见 [`set_permission_mode`]）与当前环境。
    pub fn from_env() -> Self {
        let run_mode = std::env::var("LUNAC_RUN_MODE").ok();
        let strict = std::env::var(SANDBOX_STRICT_ENV).ok();
        let tier = std::env::var(SANDBOX_TIER_ENV).ok();
        Self::resolve(
            permission_mode(),
            run_mode.as_deref(),
            strict.as_deref(),
            tier.as_deref(),
        )
    }
}

/// 进程级 `--permission-mode`（启动时由 `lib::run_cli_from` 写一次）。
pub(super) static PERMISSION_MODE: OnceLock<String> = OnceLock::new();

/// 记录用户选定的审批档位。只写一次：后续调用不会覆盖第一份真相。
pub fn set_permission_mode(mode: &str) {
    let _ = PERMISSION_MODE.set(mode.trim().to_string());
}

/// 当前进程的 `--permission-mode`（未设置 = 空串，按默认严格档处理）。
pub fn permission_mode() -> &'static str {
    PERMISSION_MODE.get().map(String::as_str).unwrap_or("")
}

/// 当前是否是用户显式选定的「完全放行」档（`--permission-mode bypassPermissions`）。
///
/// 只用于**工作区边界**的放行判定；危险命令 / 敏感硬红线照旧硬拒（见 `tools.rs`）。
pub fn bypass_permissions_active() -> bool {
    ShellSandboxPolicy::is_bypass_permission_mode(permission_mode())
}

/// 一次执行的沙箱规格。
#[derive(Debug, Clone)]
pub struct SandboxSpec {
    pub mode: SandboxMode,
    /// 是否允许出站网络。只在 AppContainer 下由内核强制（空 capabilities = 无网络）。
    pub network: bool,
    /// 可写根（`WorkspaceWrite` 用）。`None` = 只有沙箱临时目录可写。
    pub workspace: Option<PathBuf>,
    /// 这条命令**真正**的工作目录（`lpCurrentDirectory`）。与 `workspace` 不同时
    /// （会话工作区覆盖 / worktree）需要额外一条只读 ACE，否则容器里工作目录落不下去、
    /// PowerShell 会漂到 `C:\`。`None` = 不额外授权（仅按 `workspace`）。
    pub cwd: Option<PathBuf>,
    /// 沙箱私有临时目录（`<temp>/lunac-sbx-tmp`）。
    pub temp_dir: PathBuf,
}

impl SandboxSpec {
    /// 沙箱私有临时目录的固定位置（`%TEMP%\lunac-sbx-tmp`）。
    pub fn default_temp_dir() -> PathBuf {
        let base = std::env::var_os("TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("lunac-sbx-tmp")
    }

    /// 建规格：`workspace` 为空表示「不开工作区写」，只给沙箱临时目录。
    pub fn new(mode: SandboxMode, network: bool, workspace: Option<PathBuf>) -> Self {
        SandboxSpec {
            mode,
            network,
            workspace,
            cwd: None,
            temp_dir: Self::default_temp_dir(),
        }
    }
}

/// 除 `workspace` / `temp_dir` 之外**还需要一条读+遍历 ACE** 的目录（只读授权）。
///
/// 为什么需要：AppContainer 的 SID 拿不到「父级目录的 traverse」权限时，`CreateProcessW`
/// 的 `lpCurrentDirectory` 会静默落不下去 —— 进程直接以 `C:\` 起，于是 `Get-Location`、
/// 相对路径读写全漂到盘根（模型看到的是「文件明明在，全部 ENOENT」）。
/// 工作区根已经由 `workspace` 那条授权覆盖；但当 `workspace` 是某个**更深的子目录**
/// （会话工作区覆盖 / worktree）时，那条 cwd 仍然进不去，要单独授一条只读 ACE。
///
/// 纯函数：给定 `cwd` 与 `workspace`，返回 `[workspace, cwd]` 里**没被 workspace 覆盖**
/// 的那一条（等于 workspace 本身 / 已被其继承 ACE 覆盖 ⇒ 返回 `None`）。
#[cfg(windows)]
pub(super) fn extra_cwd_grant(cwd: &Path, workspace: Option<&Path>) -> Option<PathBuf> {
    if cwd.as_os_str().is_empty() {
        return None;
    }
    match workspace {
        Some(ws) if ws == cwd => None,
        // 工作区是 cwd 的祖先 ⇒ 继承 ACE 已经把 cwd 覆盖掉了。
        Some(ws) if cwd.starts_with(ws) => None,
        _ => Some(cwd.to_path_buf()),
    }
}
