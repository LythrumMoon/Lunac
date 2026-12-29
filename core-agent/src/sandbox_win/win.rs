// core-agent/src/sandbox_win/win.rs
// 自 `core-agent/src/sandbox_win.rs` 的 `mod win` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 门面：三块实现各自成文件，对外仍是一个 `win::` 模块（`win::exec` / `win::OwnedSid` …）。
// ── Windows 实现 ─────────────────────────────────────────────────
//
// ① SID / ACL（userenv + advapi32）；② 进程启动（kernel32，受限令牌走 advapi32）；
// ③ 管道读取与收尾（kernel32 + 线程）。结构与常量都按本地 mingw 头核过一遍：
//    SECURITY_CAPABILITIES{PAppContainerSid, Capabilities, CapabilityCount, Reserved}
//    TRUSTEE_W{pMultipleTrustee, op, form, type, ptstrName}
//    EXPLICIT_ACCESS_W{grfAccessPermissions, grfAccessMode, grfInheritance, Trustee}

pub(super) use super::win_ffi::*;
pub(super) use super::win_acl::*;
pub(super) use super::win_exec::*;
