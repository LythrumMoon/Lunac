// core-agent/src/sandbox_win.rs
// Windows 内核级沙箱终端（CMD-040，2026-12-29）。
//
// 为什么需要它：`Cmd` / `PowerShell` 跑在**与 agent 完全相同的令牌**下 —— 模型能碰的东西
// 就等于用户能碰的东西（桌面、文档、浏览器 profile、SSH 私钥）。`bash_safety` 只读命令
// **文本**，挡不住 `python -c "…"`、编译出来的二进制、下载回来的脚本。这一层把
// 「写了什么」的判定换成内核判定：进程根本**没有权限**碰工作区之外的东西。
//
// 三级能力，**如实上报**（`SandboxLevel`，见 docs/forbidden.md 的诚实能力汇报条）：
//   ① `AppContainer`（最强）：低完整性 AppContainer SID + `SECURITY_CAPABILITIES`。
//      空 capabilities ⇒ **内核**封死出站网络（不是我们不加参数，是 AppContainer 语义）；
//      文件系统只经我们显式授予的那几个根可达，其余（含用户目录）kernel-denied。
//   ② `RestrictedToken`（降级）：`CreateRestrictedToken(DISABLE_MAX_PRIVILEGE | LUA_TOKEN)`
//      + `CreateProcessAsUserW`。管理员特权被拿掉 ⇒ 写不进 Program Files / HKLM，
//      但**读**仍是整盘可读、网络也没被内核封 —— 所以它比 ① 弱，绝不报成 ①。
//   ③ `JobOnly`（兜底）：普通进程 + job 对象（进程树回收 / 超时）。**不构成隔离**。
//      `SandboxLevel::is_kernel_confined()` 为假时，工具输出里那一行会明确说
//      `isolation: job_only`，不给用户「以为已经隔离了」的错觉。
//
// 为什么是裸 FFI：`agent` 是 release LTO + opt-level=z 的单文件 exe，每多加一个 crate
// 都直接体现在体积与编译时间上（与 `process_tree.rs` 同一条理由）。这里只用到
// userenv / advapi32 / kernel32 的十几个导出。Cargo.toml **零新增依赖**是 CMD-040 的硬约束。
//
// 生命周期（RAII）：ACL 只**追加** ace；原 DACL 的**安全描述符本身**被留到还原时才释放
// （比「转 SDDL 再解析回来」少两步、少两条失败路径）。工作区 / 工具链目录的授权按
// **会话**缓存（同一目录整个进程只递归改写一次 DACL，见 `SessionAclCache`），进程退出时
// 由 `cleanup_session_acls()` 统一还原；沙箱临时目录仍随每条命令的 `Drop` 删除。
//
// 非 Windows：本模块只为 Windows 交付。别的平台上 `prepare` 恒返回 `JobOnly` 并在
// `reason` 里写明「平台不支持内核沙箱」—— 不假装支持。

#[cfg(windows)]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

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

// ─────────────────────────────────────────────────────────────────────────────
// E8.5：Shell 隔离策略分级（默认顺滑用户态 Job 限额 vs 可选严格 AppContainer）
// ─────────────────────────────────────────────────────────────────────────────
//
// 为什么要有这一层：`AppContainer` 是**真内核沙箱**，但它对开发工具链很挑 ——
// `node` / `npm` / `vitest` / `git` / `cargo` 经常因为「工具链目录没有 WRITE_DAC」
// 起不来（`rc=5` / `0xC0000142`），于是模型会花几十轮用 `electron.exe` / 临时脚本绕行。
// 默认档位（尤其是用户主动选定的「完全放行 / 自动」档）要的是**顺滑直跑**：
// 普通进程 + Job Object（4 GiB 内存上限 + 进程树强杀），不套 AppContainer。
//
// 两条硬纪律（`docs/forbidden.md` §禁用 1）：
//   ① 用户态档**绝不**自称内核沙箱：输出里必须带 [`JOB_ONLY_BANNER`]；
//   ② 严格档只在**显式要求**时开启（`LUNAC_SANDBOX_STRICT=1` /
//      `LUNAC_SANDBOX_MODE=appcontainer|strict`），不会被「自动档」隐式降级或升级。

/// 显式要求严格内核隔离：`LUNAC_SANDBOX_STRICT=1`（也认 `true` / `strict` / `appcontainer`）。
pub const SANDBOX_STRICT_ENV: &str = "LUNAC_SANDBOX_STRICT";
/// 隔离档位覆盖：`LUNAC_SANDBOX_MODE=appcontainer|strict|job-only`。
///
/// 与 [`SandboxMode`]（文件系统档位：能写哪里）同名但语义不同 —— 这里管「有没有内核隔离」。
/// 认不出的值一律忽略（回落到默认策略），不静默降级成别的档。
pub const SANDBOX_TIER_ENV: &str = "LUNAC_SANDBOX_MODE";

/// 用户态 Job 限额档的**诚实横幅**（`docs/forbidden.md` §禁用 1：绝不把用户态说成内核沙箱）。
pub const JOB_ONLY_BANNER: &str = "[sandbox: job-only | 无内核隔离，仅 Job 4GiB 限额]";

// ── Batch 24·M1#3：降级警告「每进程只说一次」─────────────────────────
//
// 之前每一次 `Cmd` / `PowerShell` 都把整段 `job_only` 降级说明拼进 tool_result
// （header + honesty_note + banner + tail 四行），几十轮下来白烧几千 token 且每次
// 都改写前缀尾部。改成：**第一次**说全，之后成功调用只说一句短提醒，失败调用仍保留
// 可诊断的短提醒（错误场景必须看得到「这一跑并没有内核隔离」）。

/// `job_only` 全量降级警告是否已经发过（进程级，只发一次）。
pub static JOB_ONLY_WARNED: AtomicBool = AtomicBool::new(false);
/// `restricted_token` 全量降级警告是否已经发过（进程级，只发一次）。
pub static RESTRICTED_WARNED: AtomicBool = AtomicBool::new(false);

/// 一次 `job_only` 降级警告的措辞（首行 + 细说）。
pub const JOB_ONLY_SHORT: &str = "[sandbox] degraded: job_only (no kernel isolation)";

/// `restricted_token` 降级警告的措辞。
pub const RESTRICTED_SHORT: &str = "[sandbox] degraded: restricted_token";

/// M1#3 的**纯函数**核心：按「是否第一次」和「这次成功与否」决定警告文案。
///
/// 放在纯函数里是为了单测能直接驱动两条分支（不依赖进程级状态，也不污染其它用例）。
/// 返回 `None` = 这一次不必再说什么（成功 + 已经说过）。
pub fn degradation_warning(
    level: SandboxLevel,
    failed: bool,
    first: bool,
) -> Option<String> {
    let (full, short) = match level {
        SandboxLevel::AppContainer => return None,
        SandboxLevel::RestrictedToken => (
            "\n[sandbox] degraded: restricted_token — admin privileges are stripped, but the \
             whole disk stays READABLE and outbound network is NOT kernel-blocked. Do not call \
             this run kernel-isolated.",
            RESTRICTED_SHORT,
        ),
        SandboxLevel::JobOnly => (
            "\n[sandbox] degraded: job_only — NO kernel filesystem or network isolation; only \
             process-tree kill and timeout are enforced. Do not call this run sandboxed.",
            JOB_ONLY_SHORT,
        ),
    };
    if first {
        Some(full.to_string())
    } else if failed {
        Some(format!("\n{short}"))
    } else {
        None
    }
}

/// 认领一个「首播」名额（`true` = 这是第一次）。
///
/// 标志由调用方传入：生产走下面那两个进程级 static，单测自带一个局部 `AtomicBool`，
/// 这样「只发一次」的逻辑可测且不与其它用例抢全局状态。
pub fn claim_warning_once(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::Relaxed)
}

/// 该档位对应的「已经警告过」标志（`AppContainer` 是真内核隔离，没有降级警告）。
fn warning_flag(level: SandboxLevel) -> Option<&'static AtomicBool> {
    match level {
        SandboxLevel::AppContainer => None,
        SandboxLevel::RestrictedToken => Some(&RESTRICTED_WARNED),
        SandboxLevel::JobOnly => Some(&JOB_ONLY_WARNED),
    }
}

/// 认领本进程的「首播」名额：`true` = 这一次该说全量降级说明。
///
/// `AppContainer` 恒为 `false`（它没有降级说明要节流）。
pub fn claim_degradation_warning(level: SandboxLevel) -> bool {
    warning_flag(level).map(claim_warning_once).unwrap_or(false)
}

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
fn normalize_tier(raw: &str) -> String {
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
static PERMISSION_MODE: OnceLock<String> = OnceLock::new();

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
fn extra_cwd_grant(cwd: &Path, workspace: Option<&Path>) -> Option<PathBuf> {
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

/// 沙箱的**可撤销**部分：一次 `prepare` 的产物，`Drop` 时按逆序还原。
pub struct Restorer {
    actions: Vec<Undo>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Dogfood-5：工具链目录的**只读 + 执行**授权
// ─────────────────────────────────────────────────────────────────────────────

/// 一个工具链根在第几层可以授予：「根本身」还是「根的每个一级子目录」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolchainGrant {
    /// 只在根目录追加一条继承 ACE（`subdirs = false`）。
    Root,
    /// 根本身不可读也要能进去找文件：授权根的每个一级子目录（`subdirs = true`）。
    Children,
}

/// PATH 上被判定为「工具链 / 运行时」的目录及其授权方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainDir {
    pub path: PathBuf,
    pub grant: ToolchainGrant,
}

/// 判定工具链目录时看的一级文件名（小写比较，带 `.exe` 与不带都算）。
const TOOLCHAIN_SIGNATURES: &[&str] = &[
    "cargo.exe",
    "rustc.exe",
    "rustup.exe",
    "node.exe",
    "npm.cmd",
    "tsc",
    "tsc.cmd",
    "git.exe",
    "gcc.exe",
    "g++.exe",
    "clang.exe",
    "python.exe",
    "python3.exe",
    "go.exe",
    "cmake.exe",
    "ninja.exe",
];

/// 「运行时根」的判别：这些目录里的**可执行文件在两级以下**（`bin/`、`<ver>/bin/`、
/// `versions/<ver>/`），用户装完工具链后根目录常常已经不在 PATH 上。
const RUNTIME_ROOT_MARKERS: &[&str] = &[".cargo", ".rustup", "nvm", "volta", ".pyenv", "fnm"];

/// PATH 拆分。**不能同时按 `;` 与 `:` 切**：Windows 路径里的 `D:\` 会被拆成 `D`，
/// 于是每个工具链目录都消失（这个 bug 正是本函数的单测抓出来的）。按平台只取一种分隔符。
fn split_path_list(raw: &str) -> Vec<&str> {
    let separator = if cfg!(windows) { ';' } else { ':' };
    raw.split(separator)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

/// 目录里是否有工具链可执行文件。
fn has_toolchain_signature(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        TOOLCHAIN_SIGNATURES.contains(&name.as_str())
    })
}

fn is_runtime_root(path: &Path) -> bool {
    let mut matched = false;
    for component in path.components() {
        let text = component.as_os_str().to_string_lossy().to_ascii_lowercase();
        if RUNTIME_ROOT_MARKERS.contains(&text.as_str()) {
            matched = true;
        }
    }
    matched
}

/// 同一个目录在前缀层面是否已被另一个授权覆盖（避免对同一棵子树重复改 ACL）。
fn covered_by(candidate: &Path, accepted: &[ToolchainDir]) -> bool {
    accepted.iter().any(|dir| {
        dir.grant == ToolchainGrant::Root
            && candidate.starts_with(&dir.path)
            && candidate != dir.path
    })
}

fn push_unique(out: &mut Vec<ToolchainDir>, dir: ToolchainDir) {
    if !out.iter().any(|d| d.path == dir.path) {
        out.push(dir);
    }
}

/// 由 `PATH` 与用户环境推导出需要**只读 + 执行**授权的工具链目录。
///
/// 规则（顺序即优先级）：
///   ① PATH 上的目录，若**本身**带工具链可执行文件（`cargo.exe` / `node.exe` / `tsc` …）
///      ⇒ 授权该目录（`Root`，继承生效）；
///   ② 命中运行时根标记（`.cargo` / `.rustup` / `nvm` / `volta` / `.pyenv` / `fnm`）
///      ⇒ 授权**一级子目录**（`Children`）：`<root>\bin`、`<root>\toolchains\<ver>` …
///      都在里面，而根本身常常不可读也没关系；
///   ③ 已被 ① 覆盖的重复项丢掉。
///
/// 纯函数：只读文件系统做存在性 / 签名探测，不改任何 ACL。**授予的权限永远是读 + 执行**，
/// 写权限一条都不给 —— 写仍然只属于工作区根与沙箱临时目录（见 `prepare_with`）。
pub fn toolchain_read_exec_dirs(path_env: &str) -> Vec<ToolchainDir> {
    let mut out: Vec<ToolchainDir> = Vec::new();
    for raw in split_path_list(path_env) {
        let path = PathBuf::from(raw);
        if !path.is_dir() {
            continue;
        }
        if is_runtime_root(&path) {
            push_unique(
                &mut out,
                ToolchainDir {
                    path,
                    grant: ToolchainGrant::Children,
                },
            );
            continue;
        }
        if has_toolchain_signature(&path) && !covered_by(&path, &out) {
            push_unique(
                &mut out,
                ToolchainDir {
                    path,
                    grant: ToolchainGrant::Root,
                },
            );
        }
    }
    out
}

/// 当前进程的 `PATH`。
pub fn toolchain_read_exec_dirs_from_env() -> Vec<ToolchainDir> {
    toolchain_read_exec_dirs(&std::env::var("PATH").unwrap_or_default())
}

enum Undo {
    /// 把某个路径的 DACL 整份写回（`sd` 是被授权前那份安全描述符，写回后才释放）。
    #[cfg(windows)]
    RestoreDacl {
        path: PathBuf,
        sd: win::OwnedSd,
    },
    /// 删掉我们建的沙箱临时目录。
    RemoveDir(PathBuf),
}

impl Restorer {
    /// 立刻执行全部还原动作（`Drop` 也调它）。幂等：第二次调用没有动作可做。
    pub fn rollback(&mut self) {
        while let Some(action) = self.actions.pop() {
            match action {
                #[cfg(windows)]
                Undo::RestoreDacl { path, sd } => {
                    if let Err(why) = win::restore_dacl(&path, &sd) {
                        crate::log::warn(format!(
                            "沙箱 ACL 还原失败（{}）：{why}",
                            path.display()
                        ));
                    }
                }
                Undo::RemoveDir(dir) => {
                    if dir.exists() {
                        if let Err(e) = std::fs::remove_dir_all(&dir) {
                            crate::log::warn(format!(
                                "沙箱临时目录删不掉（{}）：{e}",
                                dir.display()
                            ));
                        }
                    }
                }
            }
        }
    }
}

impl Drop for Restorer {
    fn drop(&mut self) {
        self.rollback();
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 会话级 ACL 缓存（P0：大工作区不再每条命令递归改写一遍 DACL）
// ─────────────────────────────────────────────────────────────────────────────
//
// 为什么需要它：`SetNamedSecurityInfoW` 对目录是**递归**改写整棵子树的 NTFS DACL。
// 30 万文件的工作区一次就是数十秒：每条 PowerShell / Cmd 都授予一次、命令结束再还原
// 一次，等于每条命令白烧一分多钟（实测单条 `dir /b` 71.5 秒）。ACL 是**会话身份**的
// 授权，不是单条命令的授权 —— 进程活着期间同一个目录只需要成功授予一次。
//
// 语义边界（一条隔离都没有放宽）：
//   · 仍然只给工作区写权限、工具链只读执行，工作区之外一条 ACE 都不加；
//   · 还原点是最初那份安全描述符，进程退出时由 `cleanup_session_acls()` 逆序写回；
//   · 只读工具链目录第一次就失败（`rc=5`，当前用户没有 WRITE_DAC）的路径记进
//     `failed_ro`，本会话不再重试，也不再每轮刷一条 WARN。
#[cfg(windows)]
struct CachedGrant {
    path: PathBuf,
    /// 这份授权是否已含写权限（`false` = 只读 + 执行）。
    writable: bool,
    /// 第一次授予前那份安全描述符 —— 唯一还原点（升级为可写时也不替换它）。
    sd: win::OwnedSd,
}

#[cfg(windows)]
#[derive(Default)]
struct SessionAclCache {
    /// 已成功授予的目录（按路径唯一）。
    granted: Vec<CachedGrant>,
    /// 只读授予失败过的目录（如 `C:\Program Files\nodejs`，`rc=5`）。
    failed_ro: HashSet<PathBuf>,
    /// 测试用：每个路径真正调用底层 ACL 写入的次数（命中缓存不计）。
    #[cfg(test)]
    grant_calls: std::collections::HashMap<PathBuf, usize>,
}

#[cfg(windows)]
fn session_acl_cache() -> &'static std::sync::Mutex<SessionAclCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<SessionAclCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(SessionAclCache::default()))
}

/// 一次 `session_grant` 的结果。
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrantStatus {
    /// 本次真的写入了 ACL（还原点已进会话缓存）。
    Granted,
    /// 会话缓存已覆盖所需权限 / 已升级为可写：0ms 跳过底层写入。
    Cached,
    /// 此前只读授予失败过，本会话不再重试。
    KnownFailure,
    /// 本次尝试失败（只有可写根会走到这里，失败不缓存）。
    Failed,
}

#[cfg(all(test, windows))]
impl SessionAclCache {
    fn note_grant_call(&mut self, path: &Path) {
        *self.grant_calls.entry(path.to_path_buf()).or_insert(0) += 1;
    }
}

/// 按会话缓存决定这次要不要真的改 DACL。
///
/// 命中缓存的三种情形都**不**调用 `win::grant_dir`、也不进入本次命令的 `Restorer`：
///   ① 已授予可写（可写覆盖只读）；
///   ② 只读需求命中只读授予；
///   ③ 只读需求命中此前的失败记录（`failed_ro`）。
///
/// 只读 → 可写时重新授予一次，但保留**最初那份** `sd`：升级时新拿到的安全描述符已经
/// 含只读 ACE，拿它当还原点会把那条 ACE 永久留在 DACL 里。
#[cfg(windows)]
fn session_grant(path: &Path, sid: &win::OwnedSid, need_writable: bool) -> GrantStatus {
    let mut cache = session_acl_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(index) = cache.granted.iter().position(|g| g.path == path) {
        if cache.granted[index].writable || !need_writable {
            return GrantStatus::Cached;
        }
        #[cfg(test)]
        cache.note_grant_call(path);
        return match win::grant_dir(path, sid, true) {
            Ok(Undo::RestoreDacl { .. }) => {
                cache.granted[index].writable = true;
                GrantStatus::Granted
            }
            Ok(_) => {
                crate::log::warn(format!(
                    "沙箱 ACL 升级返回了非预期的还原动作（{}）",
                    path.display()
                ));
                GrantStatus::Failed
            }
            Err(why) => {
                crate::log::warn(format!("沙箱 ACL 升级失败（{}）：{why}", path.display()));
                GrantStatus::Failed
            }
        };
    }

    if !need_writable && cache.failed_ro.contains(path) {
        // 已经确认没有 WRITE_DAC：不重复调用 SetNamedSecurityInfoW，也不再刷 WARN。
        return GrantStatus::KnownFailure;
    }

    #[cfg(test)]
    cache.note_grant_call(path);
    match win::grant_dir(path, sid, need_writable) {
        Ok(Undo::RestoreDacl { path, sd }) => {
            cache.granted.push(CachedGrant {
                path,
                writable: need_writable,
                sd,
            });
            GrantStatus::Granted
        }
        Ok(_) => {
            crate::log::warn(format!(
                "沙箱 ACL 授予返回了非预期的还原动作（{}）",
                path.display()
            ));
            GrantStatus::Failed
        }
        Err(why) => {
            if need_writable {
                crate::log::warn(format!("沙箱 ACL 授予失败（{}）：{why}", path.display()));
                GrantStatus::Failed
            } else {
                cache.failed_ro.insert(path.to_path_buf());
                crate::log::warn(format!(
                    "沙箱 ACL 只读授予失败（{}）：{why}（本会话不再重试）",
                    path.display()
                ));
                GrantStatus::KnownFailure
            }
        }
    }
}

/// 逆序还原会话缓存里的全部授权，并清空缓存。返回 `(成功, 失败)` 便于单测钉住。
#[cfg(windows)]
fn cleanup_session_acls_report() -> (usize, usize) {
    let mut cache = session_acl_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut restored = 0usize;
    let mut failed = 0usize;
    // 逆序：后授予的目录先还原（与 `Restorer::rollback` 同一口径）。
    while let Some(grant) = cache.granted.pop() {
        match win::restore_dacl(&grant.path, &grant.sd) {
            Ok(()) => restored += 1,
            Err(why) => {
                failed += 1;
                crate::log::warn(format!(
                    "沙箱 ACL 还原失败（{}）：{why}",
                    grant.path.display()
                ));
            }
        }
    }
    cache.failed_ro.clear();
    #[cfg(test)]
    cache.grant_calls.clear();
    (restored, failed)
}

/// 进程退出前统一还原**会话级 ACL 缓存**里的全部授权。
///
/// 沙箱 DACL 现在按会话缓存（同一目录只改写一次），单条命令的 `Restorer` 不再还原
/// 工作区 —— 所以必须有一个进程级出口兜底：`lib::run_cli_from` 的 RAII 守卫与单发
/// `exit` 之前的显式调用都落到这里。幂等：第二次调用没有动作可做。
pub fn cleanup_session_acls() {
    #[cfg(windows)]
    {
        let (restored, failed) = cleanup_session_acls_report();
        if restored > 0 || failed > 0 {
            crate::log::info(format!(
                "会话级 ACL 已还原：{restored} 个成功、{failed} 个失败"
            ));
        }
    }
}

/// 非 Windows：没有进程内 ACL 缓存可还原。
#[cfg(not(windows))]
pub fn cleanup_session_acls() {}

/// 本会话里**只读授权失败**的系统工具链目录（如 `C:\Program Files\nodejs`、`D:\Git\cmd`）。
///
/// E8：Windows AppContainer 对 `Program Files` 下的工具链目录常常没有 WRITE_DAC，
/// `SetNamedSecurityInfoW` 返回 `rc=5`；此后子进程里的 `node` / `npm` / `npx` / `git`
/// 都会被内核拒绝读取。这里只做**只读查询**，不改缓存、不重试 ACL：
/// `tools.rs` 在命令失败时据此追加一行事实提示，阻止模型用 `electron.exe` / 临时脚本绕行。
///
/// 返回排序后的副本；非 Windows 恒为空（没有 AppContainer）。
#[cfg(windows)]
pub fn blocked_toolchain_dirs() -> Vec<PathBuf> {
    let cache = session_acl_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut dirs: Vec<PathBuf> = cache.failed_ro.iter().cloned().collect();
    dirs.sort();
    dirs
}

/// 非 Windows：没有 AppContainer，恒为空。
#[cfg(not(windows))]
pub fn blocked_toolchain_dirs() -> Vec<PathBuf> {
    Vec::new()
}

/// 沙箱相关单测的全局锁（会话 ACL 缓存是进程级的，清理用例必须与其它用例串行）。
#[cfg(test)]
fn acl_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 一次准备就绪的沙箱：授予的 ACL、临时目录，以及最终**实际可用**的级别。
pub struct Sandbox {
    spec: SandboxSpec,
    level: SandboxLevel,
    /// 降级原因（走到 `AppContainer` 时为空）。要进工具输出，别让用户猜。
    reason: Option<String>,
    /// 本次命令的还原句柄：**只装临时目录那两项**（删目录 + 还原它的 ACL）。
    /// 工作区 / 工具链的授权在会话级缓存里，由 `cleanup_session_acls()` 在进程退出时
    /// 统一还原 —— 单条命令结束**不再**递归改写整个工作区。
    restorer: Arc<std::sync::Mutex<Option<Restorer>>>,
    #[cfg(windows)]
    app_container_sid: Option<win::OwnedSid>,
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

// ── Windows 实现 ─────────────────────────────────────────────────
//
// ① SID / ACL（userenv + advapi32）；② 进程启动（kernel32，受限令牌走 advapi32）；
// ③ 管道读取与收尾（kernel32 + 线程）。结构与常量都按本地 mingw 头核过一遍：
//    SECURITY_CAPABILITIES{PAppContainerSid, Capabilities, CapabilityCount, Reserved}
//    TRUSTEE_W{pMultipleTrustee, op, form, type, ptstrName}
//    EXPLICIT_ACCESS_W{grfAccessPermissions, grfAccessMode, grfInheritance, Trustee}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;

    pub type Handle = *mut c_void;
    pub type Psid = *mut c_void;

    // ── 常量 ──
    pub const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    pub const CREATE_SUSPENDED: u32 = 0x0000_0004;
    /// `lpEnvironment` 是 UTF-16 环境块（CMD-068）：不带这个标志时内核按 ANSI 解读。
    pub const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    pub const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    /// `ProcThreadAttributeValue(ProcThreadAttributeSecurityCapabilities=9, FALSE, TRUE, FALSE)`
    pub const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;
    pub const SE_GROUP_ENABLED: u32 = 0x0000_0004;
    pub const TRUSTEE_IS_SID: i32 = 0;
    pub const TRUSTEE_IS_USER: i32 = 1;
    pub const GRANT_ACCESS: i32 = 1;
    pub const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 0x3;
    pub const SE_FILE_OBJECT: i32 = 1;
    pub const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    pub const STILL_ACTIVE: u32 = 259;
    /// `FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE`
    pub const READ: u32 = 0x0012_0089;
    pub const WRITE: u32 = 0x0012_0116;
    pub const EXEC: u32 = 0x0012_00A0;
    pub const DELETE: u32 = 0x0001_0000;

    /// 「会改变文件内容或属性」的那几位，**不含** `READ_CONTROL` / `SYNCHRONIZE`
    /// （`0x0012_0000`）这类读写两侧共用的标准位 —— `FILE_GENERIC_WRITE` 里也含它们，
    /// 所以直接拿 `READ|EXEC` 与 `WRITE` 做 AND 会误报。
    ///
    /// `FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES |
    ///  DELETE | WRITE_DAC | WRITE_OWNER`
    pub const WRITE_BITS: u32 = 0x0000_0002
        | 0x0000_0004
        | 0x0000_0010
        | 0x0000_0100
        | 0x0001_0000
        | 0x0004_0000
        | 0x0008_0000;
    pub const DISABLE_MAX_PRIVILEGE: u32 = 0x0000_0001;
    pub const LUA_TOKEN: u32 = 0x0000_0004;
    pub const TOKEN_QUERY: u32 = 0x0008;
    pub const TOKEN_DUPLICATE: u32 = 0x0002;
    pub const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
    pub const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
    pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    pub const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
    pub const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
    pub const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;

    /// 授给 AppContainer 的文件权限（只读档只要前两项）。
    pub fn file_access(writable: bool) -> u32 {
        if writable {
            READ | WRITE | EXEC | DELETE
        } else {
            READ | EXEC
        }
    }

    /// 只读路径的授权掩码，并且**强制**断言它一位写权限都不含。
    ///
    /// `file_access(false)` 是纯常量表达式，任何人不小心把 `WRITE` 加进去都不会有
    /// 编译期反应；这里在运行时（debug 断言）把住这道门，工具链目录的授权只能走这个
    /// 入口，于是「只读目录被授了写权限」永远不会静默发生。
    pub fn read_exec_access() -> u32 {
        let mask = file_access(false);
        debug_assert_eq!(
            mask & WRITE_BITS,
            0,
            "只读授权掩码里出现了写位（mask={mask:#x}）"
        );
        mask
    }

    // ── 结构体 ──
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SidAndAttributes {
        pub sid: Psid,
        pub attributes: u32,
    }

    #[repr(C)]
    pub struct SecurityCapabilities {
        pub app_container_sid: Psid,
        pub capabilities: *mut SidAndAttributes,
        pub capability_count: u32,
        pub reserved: u32,
    }

    #[repr(C)]
    pub struct StartupInfoW {
        pub cb: u32,
        pub reserved: *mut u16,
        pub desktop: *mut u16,
        pub title: *mut u16,
        pub x: u32,
        pub y: u32,
        pub x_size: u32,
        pub y_size: u32,
        pub x_count_chars: u32,
        pub y_count_chars: u32,
        pub fill_attribute: u32,
        pub flags: u32,
        pub show_window: u16,
        pub reserved2: u16,
        pub reserved2_ptr: *mut u8,
        pub std_input: Handle,
        pub std_output: Handle,
        pub std_error: Handle,
    }

    #[repr(C)]
    pub struct StartupInfoExW {
        pub startup_info: StartupInfoW,
        pub attribute_list: *mut c_void,
    }

    #[repr(C)]
    pub struct ProcessInformation {
        pub process: Handle,
        pub thread: Handle,
        pub process_id: u32,
        pub thread_id: u32,
    }

    #[repr(C)]
    pub struct SecurityAttributes {
        pub length: u32,
        pub security_descriptor: *mut c_void,
        pub inherit_handle: i32,
    }

    #[repr(C)]
    pub struct TrusteeW {
        pub multiple_trustee: *mut c_void,
        pub multiple_trustee_operation: i32,
        pub trustee_form: i32,
        pub trustee_type: i32,
        pub name: *mut u16,
    }

    #[repr(C)]
    pub struct ExplicitAccessW {
        pub access_permissions: u32,
        pub access_mode: i32,
        pub inheritance: u32,
        pub trustee: TrusteeW,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct JobBasicLimit {
        pub per_process_user_time: i64,
        pub per_job_user_time: i64,
        pub limit_flags: u32,
        pub minimum_working_set: usize,
        pub maximum_working_set: usize,
        pub active_process_limit: u32,
        pub affinity: usize,
        pub priority_class: u32,
        pub scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct IoCounters {
        pub read_operations: u64,
        pub write_operations: u64,
        pub other_operations: u64,
        pub read_bytes: u64,
        pub write_bytes: u64,
        pub other_bytes: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct JobExtendedLimit {
        pub basic: JobBasicLimit,
        pub io: IoCounters,
        pub process_memory_limit: usize,
        pub job_memory_limit: usize,
        pub peak_process_memory: usize,
        pub peak_job_memory: usize,
    }

    // ── 导入 ──
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
        fn CreatePipe(
            read: *mut Handle,
            write: *mut Handle,
            attrs: *const SecurityAttributes,
            size: u32,
        ) -> i32;
        fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
        fn ReadFile(
            file: Handle,
            buf: *mut u8,
            to_read: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
        fn TerminateProcess(process: Handle, code: u32) -> i32;
        fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
        fn GetCurrentProcess() -> Handle;
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn CreateProcessW(
            app: *const u16,
            cmdline: *mut u16,
            proc_attrs: *const c_void,
            thread_attrs: *const c_void,
            inherit: i32,
            flags: u32,
            env: *const c_void,
            cwd: *const u16,
            startup: *mut StartupInfoW,
            info: *mut ProcessInformation,
        ) -> i32;
        fn CreateProcessAsUserW(
            token: Handle,
            app: *const u16,
            cmdline: *mut u16,
            proc_attrs: *const c_void,
            thread_attrs: *const c_void,
            inherit: i32,
            flags: u32,
            env: *const c_void,
            cwd: *const u16,
            startup: *mut StartupInfoW,
            info: *mut ProcessInformation,
        ) -> i32;
        fn InitializeProcThreadAttributeList(
            list: *mut c_void,
            count: u32,
            flags: u32,
            size: *mut usize,
        ) -> i32;
        fn UpdateProcThreadAttribute(
            list: *mut c_void,
            flags: u32,
            attribute: usize,
            value: *mut c_void,
            size: usize,
            prev: *mut c_void,
            ret: *mut usize,
        ) -> i32;
        fn DeleteProcThreadAttributeList(list: *mut c_void);
        fn ResumeThread(thread: Handle) -> u32;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn CreateRestrictedToken(
            existing: Handle,
            flags: u32,
            disable_count: u32,
            disable: *const SidAndAttributes,
            delete_count: u32,
            delete: *const SidAndAttributes,
            restrict_count: u32,
            restrict: *const SidAndAttributes,
            token: *mut Handle,
        ) -> i32;
        fn ConvertStringSidToSidW(s: *const u16, sid: *mut Psid) -> i32;
        fn FreeSid(sid: Psid) -> Psid;
        fn GetNamedSecurityInfoW(
            name: *const u16,
            object_type: i32,
            info: u32,
            owner: *mut Psid,
            group: *mut Psid,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn SetNamedSecurityInfoW(
            name: *mut u16,
            object_type: i32,
            info: u32,
            owner: Psid,
            group: Psid,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
        fn SetEntriesInAclW(
            count: u32,
            entries: *const ExplicitAccessW,
            old_acl: *const c_void,
            new_acl: *mut *mut c_void,
        ) -> u32;
        fn GetSecurityDescriptorDacl(
            sd: *const c_void,
            present: *mut i32,
            dacl: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
    }

    #[link(name = "userenv")]
    extern "system" {
        fn CreateAppContainerProfile(
            name: *const u16,
            display: *const u16,
            desc: *const u16,
            caps: *const SidAndAttributes,
            cap_count: u32,
            sid: *mut Psid,
        ) -> i32;
        fn DeriveAppContainerSidFromAppContainerName(name: *const u16, sid: *mut Psid) -> i32;
    }

    /// AppContainer profile 的名字（同一台机器上只有一个 agent 沙箱身份）。
    pub const CONTAINER_NAME: &str = "Lunac.Agent.Sandbox";
    /// `WinCapabilityInternetClientSid`（出站网络能力）。
    const NETWORK_CAPABILITY_SID: &str = "S-1-15-3-1";

    /// Rust 字符串 → 以 NUL 结尾的宽字符串。
    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 这个环境变量名是不是「绝不传给 shell」的宿主私有项（ASCII 大小写不敏感）。
    ///
    /// Windows 环境变量名本身就大小写不敏感，`LUNAC_AI_CONFIG` 与 `lunac_ai_config`
    /// 指向同一个值 —— 只按原样比较会漏掉后者。
    pub fn env_key_is_stripped(key: &std::ffi::OsStr) -> bool {
        let Some(key) = key.to_str() else {
            return false;
        };
        crate::tools::SHELL_STRIPPED_ENV_VARS
            .iter()
            .any(|stripped| key.eq_ignore_ascii_case(stripped))
    }

    /// 构造传给 `CreateProcessW` / `CreateProcessAsUserW` 的 UTF-16 环境块。
    ///
    /// 形态是 `KEY=VALUE\0KEY=VALUE\0…\0`（**双 NUL 结尾**）；空环境块必须是 `\0\0`，
    /// 只有一个 NUL 会被内核当成「块里还有一项」而读到越界。
    /// 剥掉的键见 `crate::tools::SHELL_STRIPPED_ENV_VARS` —— 与 `Cmd` / `PowerShell`
    /// 的 `env_remove` 同一张表，两处不许各写一份（必然漂移）。
    pub fn build_environment_block<I>(vars: I) -> Vec<u16>
    where
        I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    {
        use std::os::windows::ffi::OsStrExt;
        let mut block: Vec<u16> = Vec::new();
        for (key, value) in vars {
            if key.is_empty() || key.to_string_lossy().contains('=') {
                continue;
            }
            if env_key_is_stripped(&key) {
                continue;
            }
            block.extend(key.encode_wide());
            block.push(b'=' as u16);
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        if block.len() == 1 {
            // 没有留下任何变量：补齐第二个 NUL。
            block.push(0);
        }
        block
    }

    /// 当前进程环境的「sans 宿主私有变量」版本（每次执行现算，不缓存 —— 宿主可以在
    /// 会话中途改这些值，缓存只会把旧值带进来）。
    pub fn child_environment_block() -> Vec<u16> {
        build_environment_block(std::env::vars_os())
    }

    /// 拥有所有权的 SID。`from_profile` 区分释放用 `FreeSid` 还是 `LocalFree`。
    pub struct OwnedSid {
        raw: Psid,
        from_profile: bool,
    }

    impl OwnedSid {
        pub fn as_ptr(&self) -> Psid {
            self.raw
        }
    }

    impl Drop for OwnedSid {
        fn drop(&mut self) {
            if self.raw.is_null() {
                return;
            }
            // SAFETY: 指针来自 CreateAppContainerProfile / Derive… / ConvertStringSidToSidW，
            // 且只在这里释放一次（结构体独占所有权）。
            unsafe {
                if self.from_profile {
                    FreeSid(self.raw);
                } else {
                    LocalFree(self.raw);
                }
            }
        }
    }

    // OwnedSid 只是一个我们独占的裸指针：跨线程移交（Restorer 在 Arc<Mutex<…>> 里）是安全的。
    unsafe impl Send for OwnedSid {}

    /// 拥有所有权的安全描述符（`GetNamedSecurityInfoW` 的产物，`LocalFree` 释放）。
    pub struct OwnedSd {
        raw: *mut c_void,
    }

    impl OwnedSd {
        pub fn is_null(&self) -> bool {
            self.raw.is_null()
        }
    }

    impl Drop for OwnedSd {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                // SAFETY: 由 GetNamedSecurityInfoW 分配、这里独占释放。
                unsafe {
                    LocalFree(self.raw);
                }
            }
        }
    }

    unsafe impl Send for OwnedSd {}

    /// 保证 AppContainer profile 存在并拿到它的 SID。
    ///
    /// 返回 `(sid, 提示)`；真正的失败（策略禁止 AppContainer）走 `Err`，由调用方降级。
    pub fn app_container() -> Result<(OwnedSid, Option<String>), String> {
        let name = wide(CONTAINER_NAME);
        let display = wide("Lunac Agent Sandbox");
        let desc = wide("Kernel-enforced sandbox for the Lunac agent shell");
        let mut sid: Psid = std::ptr::null_mut();
        // SAFETY: 实参都是本函数持有的宽字符串；sid 成功后归 OwnedSid 管。
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                display.as_ptr(),
                desc.as_ptr(),
                std::ptr::null(),
                0,
                &mut sid,
            )
        };
        if hr >= 0 && !sid.is_null() {
            return Ok((
                OwnedSid {
                    raw: sid,
                    from_profile: true,
                },
                None,
            ));
        }
        // 已存在是好消息，不是失败：直接派生 SID。
        let mut derived: Psid = std::ptr::null_mut();
        // SAFETY: name 有效；derived 成功后归 OwnedSid 管（LocalFree）。
        let hr2 = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut derived) };
        if hr2 < 0 || derived.is_null() {
            return Err(format!(
                "CreateAppContainerProfile hr=0x{hr:08X}, derive hr=0x{hr2:08X}"
            ));
        }
        Ok((
            OwnedSid {
                raw: derived,
                from_profile: false,
            },
            Some("reusing the existing AppContainer profile".into()),
        ))
    }

    /// 给目录追加一条继承 ACE（只**追加**，从不删别人的 ACE）。
    ///
    /// 返回「把原 DACL 整份写回」这个还原动作 —— 原来那份安全描述符被留着不释放，
    /// 还原时直接用，省掉 SDDL 往返（少两步、少两条失败路径）。
    pub fn grant_dir(dir: &Path, sid: &OwnedSid, writable: bool) -> Result<Undo, String> {
        let wpath = wide(&dir.display().to_string());
        let mut old_dacl: *mut c_void = std::ptr::null_mut();
        let mut sd: *mut c_void = std::ptr::null_mut();
        // SAFETY: 出参都是局部变量；sd 成功后转成 OwnedSd。
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wpath.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut old_dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if rc != 0 {
            return Err(format!("GetNamedSecurityInfoW rc={rc}"));
        }
        let owned = OwnedSd { raw: sd };
        if owned.is_null() {
            return Err("GetNamedSecurityInfoW returned an empty descriptor".into());
        }

        let entry = ExplicitAccessW {
            // 只读（工具链 / 运行时目录）走 `read_exec_access`：编译期常量之外还多一道
            // 运行时断言，写位不可能混进来。
            access_permissions: if writable {
                file_access(true)
            } else {
                read_exec_access()
            },
            access_mode: GRANT_ACCESS,
            inheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            trustee: TrusteeW {
                multiple_trustee: std::ptr::null_mut(),
                multiple_trustee_operation: 0,
                trustee_form: TRUSTEE_IS_SID,
                trustee_type: TRUSTEE_IS_USER,
                name: sid.as_ptr() as *mut u16,
            },
        };
        let mut new_acl: *mut c_void = std::ptr::null_mut();
        // SAFETY: entry 是 POD；old_dacl 来自上面的 API；new_acl 由 SetEntriesInAclW 分配。
        let rc = unsafe { SetEntriesInAclW(1, &entry, old_dacl, &mut new_acl) };
        if rc != 0 {
            return Err(format!("SetEntriesInAclW rc={rc}"));
        }
        // SAFETY: wpath 在函数内有效；new_acl 归内核在调用期间读取。
        let rc = unsafe {
            SetNamedSecurityInfoW(
                wpath.as_ptr() as *mut u16,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                new_acl,
                std::ptr::null_mut(),
            )
        };
        // SAFETY: new_acl 由 SetEntriesInAclW 分配，本函数独占。
        unsafe {
            LocalFree(new_acl);
        }
        if rc != 0 {
            return Err(format!("SetNamedSecurityInfoW rc={rc}"));
        }
        Ok(Undo::RestoreDacl {
            path: dir.to_path_buf(),
            sd: owned,
        })
    }

    /// 还原动作：把 DACL 写回成 `sd` 里那份。
    pub fn restore_dacl(path: &Path, sd: &OwnedSd) -> Result<(), String> {
        if !path.exists() {
            // 目录已经没了（临时目录被清理），没有 DACL 要还原。
            return Ok(());
        }
        if sd.is_null() {
            return Err("original security descriptor is empty".into());
        }
        let wpath = wide(&path.display().to_string());
        let mut present: i32 = 0;
        let mut dacl: *mut c_void = std::ptr::null_mut();
        let mut defaulted: i32 = 0;
        // SAFETY: sd.raw 由 GetNamedSecurityInfoW 分配，活到本次调用结束。
        let ok = unsafe { GetSecurityDescriptorDacl(sd.raw, &mut present, &mut dacl, &mut defaulted) };
        if ok == 0 {
            return Err("GetSecurityDescriptorDacl failed".into());
        }
        // SAFETY: wpath 在函数内有效；dacl 属于 sd，内核只在调用期间读它。
        let rc = unsafe {
            SetNamedSecurityInfoW(
                wpath.as_ptr() as *mut u16,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!("SetNamedSecurityInfoW rc={rc}"));
        }
        Ok(())
    }

    /// 受限令牌探针：能不能为当前进程建出一个 `DISABLE_MAX_PRIVILEGE` 的令牌。
    pub fn restricted_token_available() -> Result<bool, String> {
        let mut token: Handle = std::ptr::null_mut();
        // SAFETY: GetCurrentProcess 返回伪句柄（不需要关闭）。
        let ok =
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) };
        if ok == 0 || token.is_null() {
            return Err("OpenProcessToken failed".into());
        }
        let mut restricted: Handle = std::ptr::null_mut();
        // SAFETY: token 有效；restricted 由 API 写入。
        let ok = unsafe {
            CreateRestrictedToken(
                token,
                DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                &mut restricted,
            )
        };
        // SAFETY: 两个句柄都由本函数拥有。
        unsafe {
            CloseHandle(token);
            if !restricted.is_null() {
                CloseHandle(restricted);
            }
        }
        Ok(ok != 0 && !restricted.is_null())
    }

    /// Job 句柄（`KILL_ON_JOB_CLOSE`）：进程一挂进去，句柄关闭时内核原子地杀掉 job 内
    /// **所有**进程 —— 不依赖我们逐个枚举 PID，也不怕孙进程在被杀之前又生了曾孙。
    pub struct JobObject {
        raw: Handle,
        limits: JobLimits,
    }

    impl JobObject {
        fn create(limits: JobLimits) -> Option<Self> {
            // SAFETY: 标准 Win32；句柄由本结构体独占。
            unsafe {
                let raw = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if raw.is_null() {
                    return None;
                }
                let job = JobObject { raw, limits };
                if !job.write_limits(limits, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) {
                    return None;
                }
                Some(job)
            }
        }

        /// Apply the same three ceilings as `lunac-core::sandbox_win`:
        /// kill-on-close, process/job memory cap and active process count.
        fn write_limits(&self, limits: JobLimits, mut flags: u32) -> bool {
            let mut info = JobExtendedLimit::default();
            if limits.max_memory_bytes > 0 {
                flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY;
                info.process_memory_limit = limits.max_memory_bytes as usize;
                info.job_memory_limit = limits.max_memory_bytes as usize;
            }
            if limits.max_active_processes > 0 {
                flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                info.basic.active_process_limit = limits.max_active_processes;
            }
            info.basic.limit_flags = flags;
            // SAFETY: 结构与长度一致，全是 POD。
            unsafe {
                SetInformationJobObject(
                    self.raw,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JobExtendedLimit>() as u32,
                ) != 0
            }
        }

        fn assign(&self, process: Handle) -> bool {
            // SAFETY: 句柄来自 CreateProcess*，调用期间有效。
            unsafe { AssignProcessToJobObject(self.raw, process) != 0 }
        }

        fn terminate(&self) -> bool {
            // SAFETY: 同上。
            unsafe { TerminateJobObject(self.raw, 1) != 0 }
        }

        /// 正常跑完时清掉 `KILL_ON_JOB_CLOSE`：命令自己拉起的常驻服务是用户要的，
        /// 不该因为「命令结束 + 句柄关闭」被连带杀掉（与 `ProcessTree::disarm` 同一条口径）。
        fn disarm(&self) {
            self.write_limits(self.limits, 0);
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                // SAFETY: 句柄由本结构体独占。
                unsafe {
                    CloseHandle(self.raw);
                }
            }
        }
    }

    unsafe impl Send for JobObject {}

    /// 启动一个沙箱进程并抓完输出。
    ///
    /// 三条启动路径按 `Sandbox::level` 降序试：AppContainer → 受限令牌 → 普通进程 + job。
    /// 无论走哪条，进程都先以 `CREATE_SUSPENDED` 起、**挂进 job 再 resume** —— 否则孙进程
    /// 会有逃出 job 的窗口期。返回值里的 `meta.level` 是**真正走通**的那一级。
    pub fn exec(
        sandbox: &Sandbox,
        command: &str,
        cwd: Option<&Path>,
        timeout: Duration,
        max_out: usize,
        cancel: &dyn CancelFlag,
    ) -> Result<Outcome, String> {
        let mut meta = ExecMeta::default();

        let attrs = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            security_descriptor: std::ptr::null_mut(),
            inherit_handle: 1,
        };
        let (out_r, out_w) = pipe_pair(&attrs)?;
        let (err_r, err_w) = match pipe_pair(&attrs) {
            Ok(v) => v,
            Err(e) => {
                // SAFETY: 上一对的句柄归本函数所有。
                unsafe {
                    CloseHandle(out_r);
                    CloseHandle(out_w);
                }
                return Err(e);
            }
        };
        // 读端不许被继承：否则子进程自己也攥着写端，EOF 永不到来（`run_shell` 的读线程
        // 早就踩过这个坑的另一面）。
        // SAFETY: 两个句柄都有效。
        unsafe {
            SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);
        }

        // `cmd.exe /C <command>`：用户写的本来就是 shell 语法（与 Cmd 工具同形）。
        let mut cmdline = wide("cmd.exe /C ");
        cmdline.pop(); // 去掉 wide() 的 NUL，继续拼
        cmdline.extend(command.encode_utf16());
        cmdline.push(0);
        let cwd_w = cwd.map(|p| wide(&p.display().to_string()));

        // ── 属性表：只有 AppContainer 需要 ──
        let mut siex = startup_ex(out_w, err_w);
        let mut attr_buf: Vec<u8> = Vec::new();
        let mut caps: Vec<SidAndAttributes> = Vec::new();
        let mut cap_sid: Option<OwnedSid> = None;
        let mut sc = SecurityCapabilities {
            app_container_sid: std::ptr::null_mut(),
            capabilities: std::ptr::null_mut(),
            capability_count: 0,
            reserved: 0,
        };
        let wants_container = sandbox.level() == SandboxLevel::AppContainer
            && sandbox.app_container_sid.is_some();
        if wants_container {
            if let Some(sid) = sandbox.app_container_sid.as_ref() {
                if sandbox.spec.network {
                    let mut raw: Psid = std::ptr::null_mut();
                    let w = wide(NETWORK_CAPABILITY_SID);
                    // SAFETY: w 是本函数的宽字符串；raw 成功后归 cap_sid 管。
                    let ok = unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut raw) };
                    if ok != 0 && !raw.is_null() {
                        caps.push(SidAndAttributes {
                            sid: raw,
                            attributes: SE_GROUP_ENABLED,
                        });
                        cap_sid = Some(OwnedSid {
                            raw,
                            from_profile: false,
                        });
                    } else {
                        crate::log::warn("网络能力 SID 解析失败 —— 本次按无网络执行");
                    }
                }
                sc.app_container_sid = sid.as_ptr();
                sc.capabilities = if caps.is_empty() {
                    std::ptr::null_mut()
                } else {
                    caps.as_mut_ptr()
                };
                sc.capability_count = caps.len() as u32;
            }
            let mut size: usize = 0;
            // SAFETY: 标准两段式调用：先问大小。
            unsafe {
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            }
            if size > 0 {
                attr_buf = vec![0u8; size];
                // SAFETY: 缓冲区按 API 报的大小分配。
                let ok = unsafe {
                    InitializeProcThreadAttributeList(attr_buf.as_mut_ptr() as *mut c_void, 1, 0, &mut size)
                };
                if ok != 0 {
                    siex.attribute_list = attr_buf.as_mut_ptr() as *mut c_void;
                    // SAFETY: sc 活到 exec 结束（本函数栈上），属性表只引用它。
                    let ok = unsafe {
                        UpdateProcThreadAttribute(
                            siex.attribute_list,
                            0,
                            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                            &mut sc as *mut SecurityCapabilities as *mut c_void,
                            std::mem::size_of::<SecurityCapabilities>(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 {
                        crate::log::warn(
                            "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) 失败 —— 本次不用容器",
                        );
                        // SAFETY: 表是上一行建的。
                        unsafe {
                            DeleteProcThreadAttributeList(siex.attribute_list);
                        }
                        attr_buf.clear();
                        siex.attribute_list = std::ptr::null_mut();
                    }
                } else {
                    attr_buf.clear();
                }
            }
        }

        // CMD-068：显式传一份**剥掉宿主私有变量**的环境块，而不是 `nullptr`（= 继承全部）。
        // 三条启动路径共用同一份；块活到 `unsafe` 块结束，指针只在 CreateProcess* 调用期间
        // 被内核读取，因此不需要额外所有权管理。
        let env_block = child_environment_block();
        let env_ptr = env_block.as_ptr() as *const c_void;

        let mut pi = ProcessInformation {
            process: std::ptr::null_mut(),
            thread: std::ptr::null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        let mut level = sandbox.level();
        let mut created = false;
        // SAFETY: 实参在本函数内全部有效；pi / 句柄由下面统一关闭。
        unsafe {
            if wants_container && !attr_buf.is_empty() {
                let flags = CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_UNICODE_ENVIRONMENT;
                let ok = CreateProcessW(
                    std::ptr::null(),
                    cmdline.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    flags,
                    env_ptr,
                    cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                    &mut siex as *mut StartupInfoExW as *mut StartupInfoW,
                    &mut pi,
                );
                created = ok != 0;
                if !created {
                    let err = GetLastError();
                    crate::log::warn(format!("AppContainer 启动失败(err={err}) —— 降级重试"));
                }
            }
            if !created && sandbox.level() != SandboxLevel::JobOnly {
                let mut token: Handle = std::ptr::null_mut();
                if OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
                    &mut token,
                ) != 0
                    && !token.is_null()
                {
                    let mut restricted: Handle = std::ptr::null_mut();
                    let ok = CreateRestrictedToken(
                        token,
                        DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                        0,
                        std::ptr::null(),
                        0,
                        std::ptr::null(),
                        0,
                        std::ptr::null(),
                        &mut restricted,
                    );
                    if ok != 0 && !restricted.is_null() {
                        let mut si = startup_ex(std::ptr::null_mut(), std::ptr::null_mut());
                        si.startup_info.std_output = out_w;
                        si.startup_info.std_error = err_w;
                        let ok = CreateProcessAsUserW(
                            restricted,
                            std::ptr::null(),
                            cmdline.as_mut_ptr(),
                            std::ptr::null(),
                            std::ptr::null(),
                            1,
                            CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                            env_ptr,
                            cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                            &mut si.startup_info,
                            &mut pi,
                        );
                        created = ok != 0;
                        if created {
                            level = SandboxLevel::RestrictedToken;
                        } else {
                            let err = GetLastError();
                            crate::log::warn(format!(
                                "受限令牌启动失败(err={err}) —— 退到 JobOnly 口径"
                            ));
                        }
                        CloseHandle(restricted);
                    }
                    CloseHandle(token);
                }
            }
            if !created {
                // 最后一条路：普通进程 + job。**不构成隔离**，头部行会如实写 job_only。
                let mut si = startup_ex(std::ptr::null_mut(), std::ptr::null_mut());
                si.startup_info.std_output = out_w;
                si.startup_info.std_error = err_w;
                let ok = CreateProcessW(
                    std::ptr::null(),
                    cmdline.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                    env_ptr,
                    cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                    &mut si.startup_info,
                    &mut pi,
                );
                if ok == 0 {
                    let err = GetLastError();
                    CloseHandle(out_r);
                    CloseHandle(out_w);
                    CloseHandle(err_r);
                    CloseHandle(err_w);
                    return Err(format!(
                        "CreateProcess failed(err={err}); the sandbox could not start a shell at all"
                    ));
                }
                level = SandboxLevel::JobOnly;
            }
        }
        meta.level = level;
        if !attr_buf.is_empty() {
            // SAFETY: 表是 InitializeProcThreadAttributeList 建的，进程已起、属性已拷走。
            unsafe {
                DeleteProcThreadAttributeList(attr_buf.as_mut_ptr() as *mut c_void);
            }
        }

        // 父进程立刻放掉写端（否则读不到 EOF）。
        // SAFETY: 两个写端由本进程独占。
        unsafe {
            CloseHandle(out_w);
            CloseHandle(err_w);
        }
        // 挂 job（进程还 suspended ⇒ 没有窗口期），再把 `ProcessTree` 武装成兜底：
        // from_pid 形态没有 job，它的 kill_all 走 `taskkill /T /F`，补上「job 建不出来」那一段。
        let job = JobObject::create(JobLimits::default());
        if let Some(j) = job.as_ref() {
            if !j.assign(pi.process) {
                crate::log::warn("AssignProcessToJobObject 失败 —— 只靠 taskkill 兜底");
            }
        }
        let mut tree = crate::process_tree::ProcessTree::from_pid(pi.process_id);
        // SAFETY: pi.thread 有效（CREATE_SUSPENDED 起出来的）。
        unsafe {
            ResumeThread(pi.thread);
            CloseHandle(pi.thread);
        }

        // ── 抽干两路管道 ──
        let out_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let err_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h_out = spawn_drain(out_r, Arc::clone(&out_buf), Arc::clone(&done), max_out);
        let h_err = spawn_drain(err_r, Arc::clone(&err_buf), Arc::clone(&done), max_out);

        // ── 等：退出 / 回合取消 / 用户停止 / 超时，四件事一起看 ──
        let started = std::time::Instant::now();
        let mut exit_code: Option<i32> = None;
        loop {
            let mut code: u32 = 0;
            // SAFETY: pi.process 有效，直到下面 CloseHandle。
            let exited = unsafe { GetExitCodeProcess(pi.process, &mut code) } != 0
                && code != STILL_ACTIVE;
            if exited {
                exit_code = Some(code as i32);
                break;
            }
            if cancel.turn_cancelled() || cancel.stop() {
                meta.stopped = true;
                break;
            }
            if started.elapsed() > timeout {
                meta.timed_out = true;
                break;
            }
            // SAFETY: 只是等一个内核事件 / 超时，不消耗句柄。
            unsafe {
                WaitForSingleObject(pi.process, 25);
            }
        }
        if meta.stopped || meta.timed_out {
            // 先 job（内核一次性结账、连曾孙），再 taskkill 兜底，最后 TerminateProcess。
            if let Some(j) = job.as_ref() {
                j.terminate();
            }
            tree.kill_all();
            // SAFETY: 句柄仍有效；进程可能已退出，失败无所谓。
            unsafe {
                TerminateProcess(pi.process, 1);
            }
        }

        // 读线程收尾：**有界**等待（管道可能被孙进程攥着 —— 与 `tools::run_shell` 同一个坑）。
        let join_start = std::time::Instant::now();
        while done.load(Ordering::Relaxed) < 2 {
            if join_start.elapsed() > Duration::from_millis(2_000) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for h in [h_out, h_err].into_iter().flatten() {
            // 仍攥着管道的读线程无法 join（会永久阻塞）—— 只 join 已经结束的。
            if h.is_finished() {
                let _ = h.join();
            }
        }
        // SAFETY: 进程句柄归本函数所有。
        unsafe {
            CloseHandle(pi.process);
        }
        // 正常跑完 ⇒ 解除武装：命令自己拉起的常驻服务不该被连带杀掉。
        if exit_code.is_some() {
            if let Some(j) = job.as_ref() {
                j.disarm();
            }
            tree.disarm();
        }
        drop(tree);
        drop(job);
        drop(cap_sid);

        let out_bytes = out_buf.lock().map(|v| v.clone()).unwrap_or_default();
        let err_bytes = err_buf.lock().map(|v| v.clone()).unwrap_or_default();
        meta.stdout_bytes = out_bytes.len();
        meta.stderr_bytes = err_bytes.len();
        meta.truncated = out_bytes.len() >= max_out || err_bytes.len() >= max_out;
        meta.exit_code = exit_code;
        meta.level = level;

        Ok(Outcome {
            meta,
            stdout: decode(&out_bytes),
            stderr: decode(&err_bytes),
            note: None,
        })
    }

    /// 全零的 `STARTUPINFOEXW`（里面有裸指针，不用 `zeroed()`，显式写更清楚）。
    fn startup_ex(out: Handle, err: Handle) -> StartupInfoExW {
        StartupInfoExW {
            startup_info: StartupInfoW {
                cb: std::mem::size_of::<StartupInfoExW>() as u32,
                reserved: std::ptr::null_mut(),
                desktop: std::ptr::null_mut(),
                title: std::ptr::null_mut(),
                x: 0,
                y: 0,
                x_size: 0,
                y_size: 0,
                x_count_chars: 0,
                y_count_chars: 0,
                fill_attribute: 0,
                flags: STARTF_USESTDHANDLES,
                show_window: 0,
                reserved2: 0,
                reserved2_ptr: std::ptr::null_mut(),
                std_input: std::ptr::null_mut(),
                std_output: out,
                std_error: err,
            },
            attribute_list: std::ptr::null_mut(),
        }
    }

    fn pipe_pair(attrs: &SecurityAttributes) -> Result<(Handle, Handle), String> {
        let mut r: Handle = std::ptr::null_mut();
        let mut w: Handle = std::ptr::null_mut();
        // SAFETY: 出参是局部变量；成功后两个句柄归调用方。
        let ok = unsafe { CreatePipe(&mut r, &mut w, attrs, 0) };
        if ok == 0 || r.is_null() || w.is_null() {
            // SAFETY: 只是读错误码。
            return Err(format!("CreatePipe failed(err={})", unsafe { GetLastError() }));
        }
        Ok((r, w))
    }

    /// 起一个读线程把管道抽干。`max_out` 之后**继续读但不再存** —— 不读会把子进程憋死。
    fn spawn_drain(
        handle: Handle,
        sink: Arc<std::sync::Mutex<Vec<u8>>>,
        done: Arc<std::sync::atomic::AtomicUsize>,
        max_out: usize,
    ) -> Option<std::thread::JoinHandle<()>> {
        // 句柄本质上是个整数，跨线程移交是安全的；Rust 的裸指针默认不 Send，
        // 这里用一个只包指针的壳把所有权明确地交给读线程（生产代码里唯一的 unsafe impl）。
        struct Pipe(Handle);
        impl Pipe {
            /// 用方法取走指针（而不是 `pipe.0`）：2021 的精确捕获会闭包只捕获那个字段，
            /// 于是 `Send` 判据落在裸指针上、`Pipe` 的 impl 被绕过。
            fn take(self) -> Handle {
                self.0
            }
        }
        unsafe impl Send for Pipe {}
        let pipe = Pipe(handle);
        std::thread::Builder::new()
            .name("lunac-sbx-drain".into())
            .spawn(move || {
                let handle = pipe.take();
                let mut buf = vec![0u8; 8192];
                loop {
                    let mut read: u32 = 0;
                    // SAFETY: handle 归本线程使用（父进程启动后就不再持有它）。
                    let ok = unsafe {
                        ReadFile(
                            handle,
                            buf.as_mut_ptr(),
                            buf.len() as u32,
                            &mut read,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 || read == 0 {
                        break;
                    }
                    if let Ok(mut v) = sink.lock() {
                        let room = max_out.saturating_sub(v.len());
                        if room > 0 {
                            let take = room.min(read as usize);
                            v.extend_from_slice(&buf[..take]);
                        }
                    }
                }
                // SAFETY: 本线程是唯一持有者。
                unsafe {
                    CloseHandle(handle);
                }
                done.fetch_add(1, Ordering::Relaxed);
            })
            .ok()
    }

    /// 字节 → 文本：先严 UTF-8，不合法再按 GBK 兜底。
    ///
    /// GBK 有一万多个码位，手写映射表的代价远大于收益，而这里**只影响显示**
    /// （退出码与字节数才是判定依据）⇒ 非 UTF-8 的字节按 Latin-1 逐字节呈现，
    /// 并明确标注「编码未识别」，不假装是正常中文。
    pub fn decode(bytes: &[u8]) -> String {
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => {
                let mut s = String::with_capacity(bytes.len());
                for b in bytes {
                    s.push(*b as char);
                }
                s.push_str("\n[bytes were not valid UTF-8; shown as Latin-1]");
                s
            }
        }
    }
}

// ── 测试 ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// 档位字符串契约：schema 里的写法必须能被 `parse` 认回来（否则模型一填就报错）。
    #[test]
    fn mode_round_trips_through_its_own_string() {
        for mode in [
            SandboxMode::ReadOnly,
            SandboxMode::WorkspaceWrite,
            SandboxMode::FullAccess,
        ] {
            assert_eq!(SandboxMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(
            SandboxMode::parse("WORKSPACE-WRITE"),
            Some(SandboxMode::WorkspaceWrite)
        );
        assert_eq!(SandboxMode::parse("nonsense"), None);
        assert_eq!(SandboxMode::default(), SandboxMode::WorkspaceWrite);
    }

    /// Job Object 的三个资源上限必须与 `crates/lunac-core/src/sandbox_win.rs`
    /// 的 `SandboxLimits::default()` 逐值一致（两份模块不许漂移）。
    #[test]
    fn job_limits_match_the_host_module() {
        assert_eq!(DEFAULT_TIMEOUT_MS, 30_000);
        assert_eq!(DEFAULT_MAX_ACTIVE_PROCESSES, 8);
        let limits = JobLimits::default();
        assert_eq!(limits.max_active_processes, 8);
        assert_eq!(limits.max_memory_bytes, DEFAULT_MAX_MEMORY_BYTES);
    }

    /// Dogfood-5：Job Object 内存上限必须 >= 4 GiB，否则 Node/V8（`tsc --noEmit`）
    /// 和 rustc 会在沙箱**里面**撞上提交内存上限 —— V8 报 Zone OOM、rustc 报
    /// `memory allocation of N bytes failed`，看起来像工具链坏了，实际是沙箱太小。
    #[test]
    fn job_object_memory_limit_is_at_least_four_gib() {
        const FOUR_GIB: u64 = 4 * 1024 * 1024 * 1024;
        assert!(
            DEFAULT_MAX_MEMORY_BYTES >= FOUR_GIB,
            "DEFAULT_MAX_MEMORY_BYTES 必须 >= 4 GiB，实得 {DEFAULT_MAX_MEMORY_BYTES}"
        );
        let limits = JobLimits::default();
        assert!(
            limits.max_memory_bytes >= FOUR_GIB,
            "JobLimits::default().max_memory_bytes 必须 >= 4 GiB，实得 {}",
            limits.max_memory_bytes
        );
        // 仍然要有上限（4 GiB 是余量，不是「不限制」）。
        assert!(limits.max_memory_bytes > 0, "内存上限不许关掉");
        assert!(
            limits.max_memory_bytes >= 512 * 1024 * 1024,
            "不许比旧的 512 MiB 更小"
        );
    }

    /// 级别字符串：这三个词是**对用户的承诺**，改一个字就等于换了一种说法。
    #[test]
    fn level_strings_are_the_documented_ones() {
        assert_eq!(SandboxLevel::AppContainer.as_str(), "appcontainer");
        assert_eq!(SandboxLevel::RestrictedToken.as_str(), "restricted_token");
        assert_eq!(SandboxLevel::JobOnly.as_str(), "job_only");
        assert!(!SandboxLevel::JobOnly.is_kernel_confined());
        assert!(SandboxLevel::RestrictedToken.is_kernel_confined());
    }

    /// E8.5：完全放行档默认走用户态 Job 限额（诚实标注无内核隔离）；
    /// 显式 `LUNAC_SANDBOX_STRICT=1` 仍走严格 AppContainer。
    #[test]
    fn e85_sandbox_policy_bypass_defaults_to_job_only_and_strict_env_wins() {
        for mode in [
            "bypassPermissions",
            "bypass-permissions",
            "bypass_permissions",
            "BYPASSPERMISSIONS",
            "dangerously-skip-permissions",
        ] {
            let policy = ShellSandboxPolicy::resolve(mode, None, None, None);
            assert_eq!(policy, ShellSandboxPolicy::JobOnly, "{mode}");
            assert!(!policy.is_kernel_confined(), "{mode}");
            assert_eq!(policy.level(), SandboxLevel::JobOnly, "{mode}");
        }
        // 自动档（`LUNAC_RUN_MODE=auto`）同一条口径：顺滑直跑，不套 AppContainer。
        assert_eq!(
            ShellSandboxPolicy::resolve("acceptEdits", Some("auto"), None, None),
            ShellSandboxPolicy::JobOnly
        );

        // 显式严格 ⇒ AppContainer（bypass 也不降级）。
        for strict in ["1", "true", "yes", "on", "strict", "appcontainer"] {
            let policy = ShellSandboxPolicy::resolve("bypassPermissions", None, Some(strict), None);
            assert_eq!(policy, ShellSandboxPolicy::StrictKernel, "{strict}");
            assert!(policy.is_kernel_confined(), "{strict}");
            assert_eq!(policy.level(), SandboxLevel::AppContainer, "{strict}");
        }
        // `LUNAC_SANDBOX_MODE=appcontainer|strict` 同样开启严格档。
        for tier in ["appcontainer", "strict"] {
            assert_eq!(
                ShellSandboxPolicy::resolve("bypassPermissions", None, None, Some(tier)),
                ShellSandboxPolicy::StrictKernel,
                "{tier}"
            );
        }

        // Batch A：默认档位（含 acceptEdits / plan / 白名单）统一走 JobOnly。
        for mode in ["", "acceptEdits", "default", "plan", "allowlist"] {
            let policy = ShellSandboxPolicy::resolve(mode, None, None, None);
            assert_eq!(policy, ShellSandboxPolicy::JobOnly, "{mode}");
            assert_eq!(policy.level(), SandboxLevel::JobOnly, "{mode}");
        }
        // 显式 `job-only` 与默认一致，不再需要专门覆盖。
        for mode in ["", "acceptEdits", "plan", "allowlist"] {
            assert_eq!(
                ShellSandboxPolicy::resolve(mode, None, None, Some("job-only")),
                ShellSandboxPolicy::JobOnly,
                "{mode}"
            );
        }
        // 显式 job-only 档也能覆盖默认严格档（供排障 / 兼容回退）。
        assert_eq!(
            ShellSandboxPolicy::resolve("acceptEdits", None, None, Some("job-only")),
            ShellSandboxPolicy::JobOnly
        );
    }

    /// E8.5：用户态档的横幅必须**如实**写「无内核隔离」——绝不自称沙箱。
    #[test]
    fn e85_job_only_banner_says_no_kernel_isolation() {
        let banner = ShellSandboxPolicy::JobOnly
            .banner()
            .expect("job-only 必须带横幅");
        assert_eq!(banner, JOB_ONLY_BANNER);
        assert!(banner.contains("job-only"), "{banner}");
        assert!(banner.contains("无内核隔离"), "{banner}");
        assert!(banner.contains("Job 4GiB"), "{banner}");
        assert!(
            ShellSandboxPolicy::StrictKernel.banner().is_none(),
            "严格档不额外加用户态横幅"
        );
    }

    /// E8.5：强制 `JobOnly` 的沙箱**绝不**报成 AppContainer（哪怕机器上能建容器）。
    #[test]
    fn e85_forced_job_only_never_reports_appcontainer() {
        let sbx = Sandbox::prepare_forced(
            SandboxSpec {
                mode: SandboxMode::WorkspaceWrite,
                network: false,
                workspace: Some(std::env::temp_dir().join("lunac-sbx-e85-ws")),
                cwd: None,
                temp_dir: std::env::temp_dir().join("lunac-sbx-e85-tmp"),
            },
            SandboxLevel::JobOnly,
        );
        assert_eq!(sbx.level(), SandboxLevel::JobOnly);
        assert!(sbx.reason().is_some(), "必须给出降级原因");
        let note = sbx.honesty_note();
        assert!(note.contains("NO filesystem or network isolation"), "{note}");
        assert!(!note.contains("appcontainer"), "{note}");
    }

    /// 头部行格式（工具输出第一行）必须逐字符合契约。
    #[test]
    fn header_format_matches_the_contract() {
        let out = Outcome {
            meta: ExecMeta {
                level: SandboxLevel::AppContainer,
                exit_code: Some(0),
                ..ExecMeta::default()
            },
            ..Outcome::default()
        };
        assert_eq!(
            out.header(SandboxMode::WorkspaceWrite, false),
            "[sandbox: appcontainer | mode=workspace-write | net=off | exit=0]"
        );
    }

    /// 超时 / 取消 / 无退出码三种收尾，头部行不能都写成 `exit=none`（模型会误判方向）。
    #[test]
    fn header_distinguishes_timeout_and_cancel() {
        let base = ExecMeta {
            level: SandboxLevel::JobOnly,
            ..ExecMeta::default()
        };
        let timed = Outcome {
            meta: ExecMeta {
                timed_out: true,
                ..base.clone()
            },
            ..Outcome::default()
        };
        assert!(timed.header(SandboxMode::ReadOnly, true).contains("exit=timeout"));
        let cancelled = Outcome {
            meta: ExecMeta {
                stopped: true,
                ..base.clone()
            },
            ..Outcome::default()
        };
        assert!(cancelled.header(SandboxMode::ReadOnly, true).contains("exit=cancelled"));
        let none = Outcome {
            meta: base,
            ..Outcome::default()
        };
        assert!(none.header(SandboxMode::ReadOnly, false).contains("exit=none"));
        assert!(none.header(SandboxMode::ReadOnly, false).contains("net=off"));
    }

    /// `job_only` 的自述必须**明确说没有隔离** —— 这是「如实汇报」唯一能让用户看见的地方。
    #[test]
    fn job_only_note_says_there_is_no_isolation() {
        let sbx = Sandbox::prepare(SandboxSpec {
            mode: SandboxMode::FullAccess,
            network: true,
            workspace: None,
            cwd: None,
            temp_dir: std::env::temp_dir().join("lunac-sbx-test-honesty"),
        });
        assert_eq!(sbx.level(), SandboxLevel::JobOnly);
        let note = sbx.honesty_note();
        assert!(note.contains("NO filesystem or network isolation"), "{note}");
    }

    /// `full-access` 不进内核边界，且**不能**报成 appcontainer（降级必须如实）。
    #[test]
    fn full_access_is_never_reported_as_confined() {
        let sbx = Sandbox::prepare(SandboxSpec {
            mode: SandboxMode::FullAccess,
            network: true,
            workspace: None,
            cwd: None,
            temp_dir: std::env::temp_dir().join("lunac-sbx-test-full"),
        });
        assert_eq!(sbx.level(), SandboxLevel::JobOnly);
        assert!(sbx.reason().is_some(), "降级必须带原因");
    }

    /// 非 Windows：不假装支持 —— `exec` 必须明确拒绝而不是静默降级。
    #[cfg(not(windows))]
    #[test]
    fn exec_refuses_on_non_windows() {
        let sbx = Sandbox::prepare(SandboxSpec::new(SandboxMode::ReadOnly, false, None));
        let err = exec(&sbx, "echo hi", None, Duration::from_secs(1), 1024, &NoCancel)
            .expect_err("非 Windows 必须拒绝");
        assert!(err.contains("Windows-only"), "{err}");
    }

    /// 命令为空直接报错（不要起一个空 shell 等超时）。
    #[test]
    fn empty_command_is_rejected() {
        let _acl = acl_test_lock();
        let sbx = Sandbox::prepare(SandboxSpec {
            mode: SandboxMode::ReadOnly,
            network: false,
            workspace: None,
            cwd: None,
            temp_dir: std::env::temp_dir().join("lunac-sbx-test-empty"),
        });
        let err = exec(&sbx, "   ", None, Duration::from_secs(1), 1024, &NoCancel)
            .expect_err("空命令必须拒绝");
        assert!(err.contains("must not be empty"), "{err}");
    }
}

/// Windows 上的**真实执行**测试。单独一个模块是为了能整段 `cfg(windows)` 掉。
#[cfg(all(test, windows))]
mod win_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn spec_in(dir: &Path, mode: SandboxMode) -> SandboxSpec {
        SandboxSpec {
            mode,
            network: false,
            workspace: Some(dir.to_path_buf()),
            cwd: None,
            // 每个测试一个独立临时目录：并行跑单测时互不踩。
            temp_dir: dir.join("sbx-tmp"),
        }
    }

    fn temp_workspace(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-sbx-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp workspace");
        dir
    }

    /// P0.1：`cwd` 与 `workspace` 不同时必须额外授一条 ACE（否则容器里进不去那个目录，
    /// `lpCurrentDirectory` 落不下去 ⇒ PowerShell 工作目录漂到 `C:\`）。同一条路径或已被
    /// workspace 覆盖时不重复授权（`SetNamedSecurityInfoW` 是递归改 DACL，很贵）。
    #[test]
    fn extra_cwd_grant_covers_only_uncovered_paths() {
        let ws = Path::new(r"D:\cc\ws");
        assert_eq!(
            extra_cwd_grant(Path::new(r"D:\cc\ws"), Some(ws)),
            None,
            "cwd 就是 workspace ⇒ 不必重复授权"
        );
        assert_eq!(
            extra_cwd_grant(Path::new(r"D:\cc\ws\sub"), Some(ws)),
            None,
            "workspace 是 cwd 的祖先 ⇒ 继承 ACE 已覆盖"
        );
        assert_eq!(
            extra_cwd_grant(Path::new(r"D:\cc\other-ws"), Some(ws)),
            Some(PathBuf::from(r"D:\cc\other-ws")),
            "会话工作区覆盖 / worktree 场景必须单独授一条"
        );
        assert_eq!(
            extra_cwd_grant(Path::new(r"D:\cc\ws"), None),
            Some(PathBuf::from(r"D:\cc\ws")),
            "没给 workspace 时 cwd 自己也得进得去"
        );
        assert_eq!(extra_cwd_grant(Path::new(""), Some(ws)), None, "空路径不授权");
    }

    /// 真跑一次 `cmd /C echo`：输出必须真的抓到，且级别必须是**实际生效**的那一级。
    #[test]
    fn real_execution_captures_stdout() {
        let _acl = acl_test_lock();
        let dir = temp_workspace("echo");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
        let out = exec(
            &sbx,
            "echo lunac-sbx-ok",
            Some(&dir),
            Duration::from_secs(30),
            512 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        assert!(
            out.stdout.contains("lunac-sbx-ok"),
            "stdout should contain the marker, got {:?} (level={}, note={:?})",
            out.stdout,
            out.meta.level.as_str(),
            sbx.reason()
        );
        assert_eq!(out.meta.exit_code, Some(0));
        assert_eq!(out.meta.level, sbx.level(), "级别必须与准备时一致或如实降级");
        // 头部行必须写得出来，且级别就是实际那一级。
        let header = out.header(SandboxMode::WorkspaceWrite, false);
        assert!(header.contains(out.meta.level.as_str()), "{header}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 超时必须真的收尾（不是「报了超时、进程还在」），且 `exit=timeout`。
    ///
    /// 长命令必须是**纯 cmd 内建**的忙等循环：AppContainer 里 `ping`（回环也算网络）和
    /// `waitfor`（DLL 初始化失败，0xC0000142）都会当场退出 —— 那是沙箱的正经行为，
    /// 拿它们当「长命令」只会测到退出码，测不到超时。
    const LONG_RUNNING: &str = "for /l %i in (1,1,200000000) do @rem";

    #[test]
    fn timeout_kills_the_sandboxed_process() {
        let _acl = acl_test_lock();
        let dir = temp_workspace("timeout");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
        let started = std::time::Instant::now();
        let out = exec(
            &sbx,
            LONG_RUNNING,
            Some(&dir),
            Duration::from_millis(600),
            64 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        assert!(
            out.meta.timed_out,
            "应当报超时（实际 level={} exit={:?} stopped={} stdout={:?} stderr={:?}）",
            out.meta.level.as_str(),
            out.meta.exit_code,
            out.meta.stopped,
            out.stdout,
            out.stderr
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "超时后必须立刻收尾，实际 {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用户点「停止」（`ShellControl::stop`）必须能打断正在跑的命令。
    #[test]
    fn stop_flag_terminates_the_run() {
        let _acl = acl_test_lock();
        let dir = temp_workspace("stop");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
        let stop = Arc::new(AtomicBool::new(false));
        let flag = crate::sandbox_win::ShellCancel {
            stop: Arc::clone(&stop),
            turn: Arc::new(AtomicBool::new(false)),
        };
        // 300ms 后置位（另起一条线程，模拟前端点按钮）。
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        let out = exec(
            &sbx,
            LONG_RUNNING,
            Some(&dir),
            Duration::from_secs(60),
            64 * 1024,
            &flag,
        )
        .expect("sandbox exec");
        assert!(
            out.meta.stopped,
            "应当报「被用户停止」（实际 level={} exit={:?} timed_out={}）",
            out.meta.level.as_str(),
            out.meta.exit_code,
            out.meta.timed_out
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 只读 vs 可写：写文件的结果必须与报出的**级别**自洽。
    ///
    /// `AppContainer` 下只读档必须真的写不进去；降级到 `job_only` 时我们**不假装**能挡住，
    /// 所以这条测试在那种机器上只断言「级别如实降级」，不谎称隔离生效。
    #[test]
    fn read_only_blocks_writes_only_when_the_level_says_so() {
        let _acl = acl_test_lock();
        let dir = temp_workspace("readonly");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::ReadOnly));
        let out = exec(
            &sbx,
            "echo probe> lunac-sbx-probe.txt",
            Some(&dir),
            Duration::from_secs(30),
            64 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        let wrote = dir.join("lunac-sbx-probe.txt").exists();
        if out.meta.level == SandboxLevel::AppContainer {
            assert!(!wrote, "appcontainer + read-only 下不许写进工作区");
        } else {
            // 降级可能是 RestrictedToken（剥离管理员特权，但工作区读写仍可达）或 JobOnly
            // （只有进程树）。两者都必须如实汇报，绝不能冒充 AppContainer —— 但也**不能**
            // 要求它们「不隔离」：RestrictedToken 确实是内核级令牌降权。
            assert!(
                matches!(
                    out.meta.level,
                    SandboxLevel::RestrictedToken | SandboxLevel::JobOnly
                ),
                "降级级别必须如实汇报（实际 {}）",
                out.meta.level.as_str()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 工作区可写档：底层级别真的给到 appcontainer 时，写必须成功。
    #[test]
    fn workspace_write_allows_workspace_writes() {
        let _acl = acl_test_lock();
        let dir = temp_workspace("write");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
        let out = exec(
            &sbx,
            "echo probe> lunac-sbx-probe.txt",
            Some(&dir),
            Duration::from_secs(30),
            64 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        if out.meta.level == SandboxLevel::AppContainer {
            assert!(
                dir.join("lunac-sbx-probe.txt").exists(),
                "appcontainer + workspace-write 应当能写工作区（note={:?}）",
                sbx.reason()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-068：环境块构造器 —— 大小写不敏感地剥掉宿主私有项，保留 `PATH` / `TEMP`,
    /// 并以**双 NUL** 结尾。
    #[test]
    fn environment_block_strips_host_vars_case_insensitively() {
        use std::ffi::OsString;
        let vars = vec![
            (OsString::from("PATH"), OsString::from("C:\\Windows;C:\\Tools")),
            (OsString::from("Temp"), OsString::from("C:\\Temp")),
            (
                OsString::from("LUNAC_AI_CONFIG"),
                OsString::from("C:\\secret\\ai.json"),
            ),
            (OsString::from("lunac_agent_token"), OsString::from("sk-new")),
            (OsString::from("Lunac_Search_Key"), OsString::from("search-key")),
            (
                OsString::from("LUNAC_AGENT_BASE_URL"),
                OsString::from("http://host"),
            ),
            (OsString::from("LUNAC_AGENT_MODEL"), OsString::from("model")),
            (
                OsString::from("LUNAC_AGENT_EXTRA_HEADERS"),
                OsString::from("header"),
            ),
        ];
        let block = win::build_environment_block(vars);
        let text = String::from_utf16_lossy(&block);

        assert!(
            text.contains("PATH=C:\\Windows;C:\\Tools"),
            "普通变量必须保留: {text:?}"
        );
        assert!(text.contains("Temp=C:\\Temp"), "TEMP 大小写原样保留");
        for banned in ["LUNAC_AI_CONFIG", "lunac_agent_token", "Lunac_Search_Key"] {
            assert!(
                !text.contains(banned),
                "宿主私有变量 {banned} 必须被剥掉: {text:?}"
            );
        }
        // 大小写变体一个都不许剩（值也不许出现）。
        let lower = text.to_ascii_lowercase();
        for banned in [
            "lunac_ai_config",
            "lunac_agent_token",
            "lunac_search_key",
            "lunac_agent_base_url",
            "lunac_agent_model",
            "lunac_agent_extra_headers",
        ] {
            assert!(!lower.contains(banned), "{banned} leaked: {text:?}");
        }
        assert!(!text.contains("sk-new"), "值也不许留下");
        // 双 NUL 结尾。
        assert_eq!(block[block.len() - 1], 0, "环境块必须以 NUL 结尾");
        assert_eq!(block[block.len() - 2], 0, "环境块必须是双 NUL 结尾");
    }

    /// CMD-068：空环境也必须是 `\0\0`（单个 NUL 会让内核读出界）。
    #[test]
    fn empty_environment_block_is_double_nul_terminated() {
        let block = win::build_environment_block(std::iter::empty());
        assert_eq!(block, vec![0u16, 0u16]);
    }

    /// CMD-068：真跑一次沙箱命令 —— 子 shell 里必须看不到宿主私有变量。
    #[test]
    fn sandbox_exec_does_not_leak_host_private_env_vars() {
        let _guard = crate::tools::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _acl = acl_test_lock();
        let config_marker = "cmd068-sbx-ai-config-marker";
        let token_marker = "cmd068-sbx-token-marker";
        std::env::set_var("LUNAC_AI_CONFIG", config_marker);
        std::env::set_var("LUNAC_AGENT_TOKEN", token_marker);

        let dir = temp_workspace("env");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
        let out = exec(
            &sbx,
            "echo CONFIG=[%LUNAC_AI_CONFIG%] TOKEN=[%LUNAC_AGENT_TOKEN%]",
            Some(&dir),
            Duration::from_secs(30),
            64 * 1024,
            &NoCancel,
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        std::env::remove_var("LUNAC_AGENT_TOKEN");
        let out = out.expect("sandbox exec");
        assert!(
            !out.stdout.contains(config_marker),
            "LUNAC_AI_CONFIG leaked into the sandbox shell: {:?}",
            out.stdout
        );
        assert!(
            !out.stdout.contains(token_marker),
            "LUNAC_AGENT_TOKEN leaked into the sandbox shell: {:?}",
            out.stdout
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解码：合法 UTF-8 原样，非法字节必须带明确标注（不许静默变成替换字符）。
    #[test]
    fn decode_flags_non_utf8_instead_of_faking_it() {
        assert_eq!(win::decode("你好".as_bytes()), "你好");
        let out = win::decode(&[0xB8, 0xE9]);
        assert!(out.contains("not valid UTF-8"), "{out}");
    }

    /// ACL 授予 → 还原必须真能写回（不留半截权限）。
    #[test]
    fn grant_then_restore_round_trips() {
        let dir = temp_workspace("acl");
        let (sid, _) = win::app_container().expect("app container sid");
        let undo = win::grant_dir(&dir, &sid, true).expect("grant");
        match undo {
            Undo::RestoreDacl { path, sd } => {
                win::restore_dacl(&path, &sd).expect("restore");
            }
            other => {
                let _ = other;
                panic!("expected a dacl restore action");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Dogfood-5：工具链目录只读 + 执行授权 ─────────────────────────────────

    /// 造一个假的工具链目录（含 `cargo.exe` / `node.exe` 等签名文件）。
    fn fake_toolchain_dir(tag: &str, files: &[&str]) -> PathBuf {
        let dir = temp_workspace(tag);
        for name in files {
            std::fs::write(dir.join(name), b"stub").expect("write stub tool");
        }
        dir
    }

    /// (a) PATH 上的工具链目录被识别出来，且**只**要求读 + 执行授权。
    #[test]
    fn toolchain_dirs_are_detected_and_grants_are_read_exec_only() {
        let cargo_bin = fake_toolchain_dir("tc-cargo", &["cargo.exe", "rustc.exe"]);
        let node_bin = fake_toolchain_dir("tc-node", &["node.exe", "npm.cmd", "tsc"]);
        let not_a_toolchain = fake_toolchain_dir("tc-plain", &["readme.txt"]);
        let missing = std::env::temp_dir().join("lunac-sbx-tc-does-not-exist-xyz");

        let path_env = format!(
            "{};{};{};{}",
            cargo_bin.display(),
            not_a_toolchain.display(),
            node_bin.display(),
            missing.display()
        );
        let found = toolchain_read_exec_dirs(&path_env);
        let paths: Vec<PathBuf> = found.iter().map(|d| d.path.clone()).collect();
        assert!(
            paths.contains(&cargo_bin),
            "含 cargo.exe 的目录必须被识别：{paths:?}"
        );
        assert!(
            paths.contains(&node_bin),
            "含 node.exe 的目录必须被识别：{paths:?}"
        );
        assert!(
            !paths.contains(&not_a_toolchain),
            "普通目录不得被授权：{paths:?}"
        );
        assert!(!paths.contains(&missing), "不存在的目录必须跳过：{paths:?}");
        for dir in &found {
            assert_eq!(
                dir.grant,
                ToolchainGrant::Root,
                "PATH 直命中的工具链目录按根授权"
            );
        }

        // 关键断言：授予的访问掩码只有 READ | EXEC，**任何写位都不许出现**。
        let mask = win::file_access(false);
        assert_eq!(mask, win::EXEC | win::READ, "只读档必须是 READ|EXEC");
        assert_eq!(
            mask & win::WRITE_BITS,
            0,
            "工具链目录的授权掩码不得含任何写位（mask={mask:#x}, write={:#x}）",
            win::WRITE_BITS
        );
        // 可写根的掩码必须真的有写位 —— 否则上一条断言毫无意义。
        assert_ne!(
            win::file_access(true) & win::WRITE_BITS,
            0,
            "可写根必须真的带写位"
        );
        // 可写根才拿得到写权限 —— 两者必须是不同的掩码。
        assert_ne!(
            win::file_access(true),
            win::file_access(false),
            "可写根与工具链目录不许共用同一个掩码"
        );

        let _ = std::fs::remove_dir_all(&cargo_bin);
        let _ = std::fs::remove_dir_all(&node_bin);
        let _ = std::fs::remove_dir_all(&not_a_toolchain);
    }

    /// (a2) 运行时根（`.cargo` / `.rustup` 一类）授权其一级子目录，因为 `cargo.exe`
    /// 在 `<root>\bin\`，根目录本身常常连读都读不到。
    #[test]
    fn runtime_roots_are_granted_through_their_children() {
        let home = temp_workspace("tc-cargo-home");
        let cargo_home = home.join(".cargo");
        std::fs::create_dir_all(cargo_home.join("bin")).expect("cargo bin");
        std::fs::create_dir_all(cargo_home.join("registry")).expect("cargo registry");

        let found = toolchain_read_exec_dirs(&cargo_home.display().to_string());
        assert_eq!(found.len(), 1, "运行时根只出现一次：{found:?}");
        assert_eq!(found[0].path, cargo_home);
        assert_eq!(
            found[0].grant,
            ToolchainGrant::Children,
            ".cargo 必须按子目录授权（cargo.exe 在 .cargo\\bin 里）"
        );
        // 子目录授权同样只读：仍然没有写位。
        assert_eq!(
            win::file_access(false) & win::WRITE_BITS,
            0,
            "运行时根的子目录授权也不许带写位"
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    /// (b) 真机上：工具链目录被授予**读 + 执行**，而在其中写文件必须失败。
    ///
    /// 只在 AppContainer 真的可用时才有意义 —— 降级级别里「写不进去」不是 ACL 的功劳，
    /// 断言会变成假阳性，所以那种情况直接跳过（并如实说明）。
    #[test]
    fn toolchain_dirs_get_read_only_grant_never_write() {
        let _acl = acl_test_lock();
        if !app_container_available() {
            crate::elog!(
                "skip toolchain_dirs_get_read_only_grant_never_write: \
                 AppContainer 不可用，ACL 授权无从验证"
            );
            return;
        }
        let tool_root = fake_toolchain_dir("tc-grant", &["cargo.exe"]);
        let (sid, _) = win::app_container().expect("app container sid");
        let undo = win::grant_dir(&tool_root, &sid, false).expect("read/exec grant");

        let dir = temp_workspace("tc-grant-ws");
        let sbx = Sandbox::prepare(SandboxSpec {
            mode: SandboxMode::WorkspaceWrite,
            network: false,
            workspace: Some(dir.clone()),
            cwd: None,
            temp_dir: dir.join("sbx-tmp"),
        });
        assert_eq!(
            sbx.level(),
            SandboxLevel::AppContainer,
            "前提：AppContainer 必须真的生效"
        );

        // 工具链目录只授读 + 执行 ⇒ 往里写必须被内核拒绝。
        let probe = format!(
            "echo probe> \"{}\"",
            tool_root.join("lunac-write-probe.txt").display()
        );
        let out = exec(
            &sbx,
            &probe,
            Some(&dir),
            Duration::from_secs(30),
            64 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        assert!(
            !tool_root.join("lunac-write-probe.txt").exists(),
            "工具链目录只授读 + 执行，写必须被内核拒绝（level={}, stderr={:?}）",
            out.meta.level.as_str(),
            out.stderr
        );
        assert_ne!(out.meta.exit_code, Some(0), "写入工具链目录的命令必须失败");

        match undo {
            Undo::RestoreDacl { path, sd } => {
                win::restore_dacl(&path, &sd).expect("restore toolchain acl");
            }
            other => {
                let _ = other;
                panic!("expected a dacl restore action");
            }
        }
        let _ = std::fs::remove_dir_all(&tool_root);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// (c) workspace-write 下，工作区里的写必须成功，而**工作区之外**的写必须被拒。
    #[test]
    fn workspace_write_still_blocks_writes_outside_the_workspace() {
        let _acl = acl_test_lock();
        if !app_container_available() {
            crate::elog!(
                "skip workspace_write_still_blocks_writes_outside_the_workspace: \
                 AppContainer 不可用，工作区外写拦截无从验证"
            );
            return;
        }
        let dir = temp_workspace("outside-ws");
        let outside = temp_workspace("outside-target");
        let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
        assert_eq!(
            sbx.level(),
            SandboxLevel::AppContainer,
            "前提：AppContainer 生效"
        );

        // 工作区内：允许。
        let inside = exec(
            &sbx,
            "echo probe> lunac-sbx-inside.txt",
            Some(&dir),
            Duration::from_secs(30),
            64 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        assert_eq!(
            inside.meta.exit_code,
            Some(0),
            "工作区内写必须成功：{:?}",
            inside.stderr
        );
        assert!(
            dir.join("lunac-sbx-inside.txt").exists(),
            "工作区内文件必须落地"
        );

        // 工作区外（相邻临时目录）：必须被拒。
        let outside_probe = format!(
            "echo probe> \"{}\"",
            outside.join("lunac-sbx-outside.txt").display()
        );
        let out = exec(
            &sbx,
            &outside_probe,
            Some(&dir),
            Duration::from_secs(30),
            64 * 1024,
            &NoCancel,
        )
        .expect("sandbox exec");
        assert!(
            !outside.join("lunac-sbx-outside.txt").exists(),
            "workspace-write 下工作区之外的写必须被内核拒绝（level={}）",
            out.meta.level.as_str()
        );
        assert_ne!(out.meta.exit_code, Some(0), "工作区外写命令必须失败");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    // ── P0：会话级 ACL 缓存（大工作区不再每条命令递归改 DACL）──────────────────

    /// ① 同一工作区连续两次 prepare：第二次命中缓存、底层 ACL 写入次数不增加；
    /// 单条命令的 `Restorer` drop 不还原工作区；`cleanup_session_acls()` 后正确还原
    /// 并清空缓存（下一次 prepare 会重新授权一次）。
    #[test]
    fn session_acl_cache_grants_workspace_once_and_cleanup_restores() {
        let _acl = acl_test_lock();
        // 先把别的用例可能留下的会话缓存清干净（本用例独占全局缓存）。
        let _ = cleanup_session_acls_report();
        if !app_container_available() {
            crate::elog!(
                "skip session_acl_cache_grants_workspace_once_and_cleanup_restores: \
                 AppContainer 不可用，会话 ACL 缓存无从验证"
            );
            return;
        }

        let dir = temp_workspace("acl-cache");
        let spec = spec_in(&dir, SandboxMode::WorkspaceWrite);

        // 第一次：真的写一次 DACL，进会话缓存。
        drop(Sandbox::prepare(spec.clone()));
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let grant = cache
                .granted
                .iter()
                .find(|g| g.path == dir)
                .expect("工作区必须进会话缓存");
            assert!(grant.writable, "workspace-write 的缓存必须是可写授权");
            assert_eq!(
                cache.grant_calls.get(&dir).copied().unwrap_or(0),
                1,
                "第一次必须真的调用一次底层 ACL 授予"
            );
        }
        // `drop(Sandbox)` 已经把逐命令 `Restorer` 走完了；工作区仍在缓存里（未被还原）。

        // 第二次：命中缓存，0ms 跳过底层写入。
        drop(Sandbox::prepare(spec.clone()));
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let grant = cache
                .granted
                .iter()
                .find(|g| g.path == dir)
                .expect("第二次之后工作区仍应在缓存里");
            assert!(grant.writable);
            assert_eq!(
                cache.grant_calls.get(&dir).copied().unwrap_or(0),
                1,
                "第二次必须命中缓存，底层 ACL 写入次数不得增加"
            );
        }

        // 进程退出前的统一还原：成功写回、缓存清空。
        let (restored, failed) = cleanup_session_acls_report();
        assert!(restored >= 1, "至少要还原工作区这一条，实得 {restored}");
        assert_eq!(failed, 0, "工作区 DACL 还原不得失败");
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert!(
                !cache.granted.iter().any(|g| g.path == dir),
                "cleanup 之后工作区必须离开缓存（已还原）"
            );
            assert!(cache.failed_ro.is_empty(), "failed_ro 必须一起清空");
            assert!(cache.grant_calls.is_empty(), "调用计数必须一起清空");
        }

        // 还原之后再次 prepare：必须重新授权一次（证明缓存真的被清空、还原点已用掉）。
        drop(Sandbox::prepare(spec.clone()));
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert_eq!(
                cache.grant_calls.get(&dir).copied().unwrap_or(0),
                1,
                "cleanup 之后必须重新走一次底层授权"
            );
        }
        let _ = cleanup_session_acls_report();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ② 只读授予失败的目录（没有 WRITE_DAC，`rc=5`）记进 `failed_ro` 后，第二次直接
    /// 跳过 —— 不再调用 `SetNamedSecurityInfoW`、不再重复刷 WARN；可写失败不缓存。
    #[test]
    fn failed_readonly_grant_is_remembered_and_skipped_next_time() {
        let _acl = acl_test_lock();
        let _ = cleanup_session_acls_report();
        let (sid, _) = win::app_container().expect("app container sid");

        // 不存在的路径 ⇒ GetNamedSecurityInfoW 失败，等价于「这个目录没权限改 DACL」。
        let missing_ro = std::env::temp_dir().join(format!(
            "lunac-sbx-missing-ro-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));

        assert_eq!(
            session_grant(&missing_ro, &sid, false),
            GrantStatus::KnownFailure,
            "只读授予失败必须如实归为 KnownFailure"
        );
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert!(
                cache.failed_ro.contains(&missing_ro),
                "失败路径必须记入 failed_ro"
            );
            assert_eq!(
                cache.grant_calls.get(&missing_ro).copied().unwrap_or(0),
                1,
                "第一次失败必须真的尝试过一次"
            );
        }

        // 第二次：直接跳过，不再碰底层 ACL。
        assert_eq!(
            session_grant(&missing_ro, &sid, false),
            GrantStatus::KnownFailure
        );
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert_eq!(
                cache.grant_calls.get(&missing_ro).copied().unwrap_or(0),
                1,
                "failed_ro 命中后不得再调用底层 ACL 授予"
            );
        }

        // 可写根失败**不**进 failed_ro：下一次仍要重试（权限可能后来才给到）。
        let missing_rw = missing_ro.with_file_name("lunac-sbx-missing-rw");
        assert_eq!(session_grant(&missing_rw, &sid, true), GrantStatus::Failed);
        assert_eq!(session_grant(&missing_rw, &sid, true), GrantStatus::Failed);
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert!(
                !cache.failed_ro.contains(&missing_rw),
                "可写授予失败不得被负缓存"
            );
            assert_eq!(
                cache.grant_calls.get(&missing_rw).copied().unwrap_or(0),
                2,
                "可写失败必须每次都重试"
            );
        }

        let _ = cleanup_session_acls_report();
        {
            let cache = session_acl_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert!(cache.failed_ro.is_empty(), "cleanup 必须清空 failed_ro");
        }
    }

    /// E8：`blocked_toolchain_dirs()` 是**只读查询** —— 只回 `failed_ro`（只读授权失败的
    /// 工具链目录），可写失败不进来；cleanup 后必须回到空。工具层据此追加 sandbox-hint。
    #[cfg(windows)]
    #[test]
    fn blocked_toolchain_dirs_reports_failed_readonly_grants_only() {
        let _acl = acl_test_lock();
        let _ = cleanup_session_acls_report();
        assert!(
            blocked_toolchain_dirs().is_empty(),
            "cleanup 之后不得残留受限目录"
        );

        let (sid, _) = win::app_container().expect("app container sid");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let missing_ro = std::env::temp_dir().join(format!(
            "lunac-sbx-blocked-ro-{}-{stamp}",
            std::process::id()
        ));
        assert_eq!(
            session_grant(&missing_ro, &sid, false),
            GrantStatus::KnownFailure
        );
        assert_eq!(
            blocked_toolchain_dirs(),
            vec![missing_ro.clone()],
            "只读授予失败的工具链目录必须被查询到"
        );

        // 可写失败不是「工具链只读受限」，不得混进提示。
        let missing_rw = missing_ro.with_file_name("lunac-sbx-blocked-rw");
        assert_eq!(session_grant(&missing_rw, &sid, true), GrantStatus::Failed);
        assert!(
            !blocked_toolchain_dirs().contains(&missing_rw),
            "可写失败不得被当作只读受限目录"
        );

        let _ = cleanup_session_acls_report();
        assert!(
            blocked_toolchain_dirs().is_empty(),
            "cleanup 必须清空受限目录列表"
        );
    }
}
