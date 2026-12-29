// core-agent/src/sandbox_win/types.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
/// Default wall-clock timeout, kept byte-for-byte in sync with
/// `crates/lunac-core/src/sandbox_win.rs::SandboxLimits::default()`.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Default per-process / per-job committed-memory cap (4 GiB), same source.
///
/// Dogfood-5: this used to be 512 MiB, which Node/V8 (`tsc --noEmit`) and rustc
/// blew through instantly — V8 aborts with "Zone OOM" and rustc dies with
/// `memory allocation of N bytes failed`, both *inside* the sandbox, so a plain
/// type-check looked like a broken toolchain. 4 GiB is enough headroom for a real
/// frontend/rustc job while still bounding a runaway leak (a fork bomb is caught
/// by `DEFAULT_MAX_ACTIVE_PROCESSES` anyway).
pub const DEFAULT_MAX_MEMORY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Default max active processes in the job (fork-bomb ceiling), same source.
pub const DEFAULT_MAX_ACTIVE_PROCESSES: u32 = 8;

/// The Job Object resource ceilings actually applied to every sandbox child.
///
/// Kept as a small struct so the two sandbox modules can be compared value by
/// value in tests instead of drifting silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobLimits {
    pub max_memory_bytes: u64,
    pub max_active_processes: u32,
}

impl Default for JobLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            max_active_processes: DEFAULT_MAX_ACTIVE_PROCESSES,
        }
    }
}

/// Is a real AppContainer profile usable on this machine?
///
/// This is the tier gate for `auto` approval: only `AppContainer` may auto-allow
/// workspace commands. A degraded backend (`RestrictedToken` / `JobOnly`) must
/// fall back to `Ask` for interpreters and unknown commands — the result is
/// cached because probing creates a profile SID.
#[allow(dead_code)]
pub fn app_container_available() -> bool {
    #[cfg(windows)]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| win::app_container().is_ok())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 沙箱写权限档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SandboxMode {
    /// 只读：文件系统只给读 + 执行，任何写都被内核拒。
    ReadOnly,
    /// 工作区可写（默认）：工作区根 + 沙箱临时目录可写，其余照旧只读。
    #[default]
    WorkspaceWrite,
    /// 全权：不做文件系统裁剪（进程树 / 超时仍然生效）。
    FullAccess,
}

impl SandboxMode {
    /// 工具入参 → 档位。认不出的值返回 `None`（调用方报参数错误，不静默降级）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" | "read_only" => Some(SandboxMode::ReadOnly),
            "workspace-write" | "workspace_write" | "workspacewrite" => {
                Some(SandboxMode::WorkspaceWrite)
            }
            "full-access" | "full_access" | "fullaccess" => Some(SandboxMode::FullAccess),
            _ => None,
        }
    }

    /// 对外契约里的写法（工具 schema / 头部行都用它）。
    pub fn as_str(&self) -> &'static str {
        match self {
            SandboxMode::ReadOnly => "read-only",
            SandboxMode::WorkspaceWrite => "workspace-write",
            SandboxMode::FullAccess => "full-access",
        }
    }

    /// 这一档是否需要文件系统裁剪（`FullAccess` 不需要）。
    pub fn confined(&self) -> bool {
        !matches!(self, SandboxMode::FullAccess)
    }
}

/// 实际生效的隔离级别。**名字即承诺**：报哪一级，就必须真的是那一级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum SandboxLevel {
    /// 只有 job 对象：进程树回收 + 超时，**没有**任何文件系统 / 网络隔离。
    #[default]
    JobOnly,
    /// 受限令牌：管理员特权被剥离，读仍全盘可达、网络不受内核限制。
    RestrictedToken,
    /// AppContainer：SID 白名单 + 低完整性，工作区之外 kernel-denied。
    AppContainer,
}

impl SandboxLevel {
    /// 头部行里那个小写标识（`[sandbox: appcontainer | …]`）。
    pub fn as_str(&self) -> &'static str {
        match self {
            SandboxLevel::AppContainer => "appcontainer",
            SandboxLevel::RestrictedToken => "restricted_token",
            SandboxLevel::JobOnly => "job_only",
        }
    }

    /// 是否真的把文件系统关进了内核边界。`JobOnly` 为假 —— 这一点必须能被输出层问到，
    /// 否则「如实汇报」只能靠人记。
    pub fn is_kernel_confined(&self) -> bool {
        !matches!(self, SandboxLevel::JobOnly)
    }
}
