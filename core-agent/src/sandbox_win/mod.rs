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


// ─────────────────────────────────────────────────────────────────────────────
// 子模块（阶段 1 · 域 D · 切片 D6：由单文件 sandbox_win.rs 按职责切开）
//   types      限额 / 文件系统档位 / 隔离级别
//   degrade    降级说明文案与「每进程只说一次」节流
//   policy     Shell 隔离策略档、权限模式、执行规格
//   restore    可撤销动作（Restorer / Undo）
//   toolchain  工具链目录的只读+执行授权发现
//   acl_cache  会话级 ACL 缓存与进程退出还原
//   runner     Sandbox / 执行入口 / 结果与取消
//   win        门面；win_ffi（FFI 声明）、win_acl（SID·ACL）、win_exec（进程执行）
//   tests / win_tests   单测（断言不变）
//
// 对外的 `crate::sandbox_win::*` 路径与拆分前完全一致（见下方 pub use）。
// ─────────────────────────────────────────────────────────────────────────────

mod types;

mod degrade;

mod policy;

mod restore;

mod toolchain;

mod acl_cache;

mod runner;

#[cfg(windows)]
mod win_ffi;

#[cfg(windows)]
mod win_acl;

#[cfg(windows)]
mod win_exec;

/// `win::*` 门面：把 Windows 实现的三块按拆分前的 `win::` 路径原样导出。
#[cfg(windows)]
mod win;

#[cfg(test)]
mod tests;

#[cfg(all(test, windows))]
mod win_tests;

// ── 对外 pub 面子集（与拆分前的 `crate::sandbox_win::*` 路径一致） ──

#[cfg(test)]
pub use runner::NoCancel;
#[cfg(test)]
pub use runner::ShellCancel;
pub use types::{DEFAULT_TIMEOUT_MS, JobLimits, SandboxLevel, SandboxMode};
#[cfg(test)]
pub use types::{DEFAULT_MAX_ACTIVE_PROCESSES, DEFAULT_MAX_MEMORY_BYTES, app_container_available};
pub use degrade::{JOB_ONLY_BANNER, SANDBOX_STRICT_ENV, SANDBOX_TIER_ENV, claim_degradation_warning, degradation_warning};
#[cfg(test)]
pub use degrade::{JOB_ONLY_SHORT, JOB_ONLY_WARNED, RESTRICTED_SHORT, RESTRICTED_WARNED, claim_warning_once};
pub use policy::{SandboxSpec, ShellSandboxPolicy, bypass_permissions_active, set_permission_mode};
#[cfg(test)]
pub use policy::{permission_mode};
pub use restore::{Restorer};
pub use toolchain::{ToolchainGrant, toolchain_read_exec_dirs_from_env};
#[cfg(test)]
pub use toolchain::{ToolchainDir, toolchain_read_exec_dirs};
pub use acl_cache::{blocked_toolchain_dirs, cleanup_session_acls};
pub use runner::{CancelFlag, ExecMeta, Outcome, Sandbox, exec};
