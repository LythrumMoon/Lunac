// core-agent/src/sandbox_win/degrade.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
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
pub(super) fn warning_flag(level: SandboxLevel) -> Option<&'static AtomicBool> {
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
