// core-agent/src/sandbox_win/acl_cache.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
#[cfg(windows)] use std::collections::HashSet;
use std::path::{Path, PathBuf};
#[cfg(windows)] use super::restore::Undo;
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
pub(super) struct CachedGrant {
    pub(super) path: PathBuf,
    /// 这份授权是否已含写权限（`false` = 只读 + 执行）。
    pub(super) writable: bool,
    /// 第一次授予前那份安全描述符 —— 唯一还原点（升级为可写时也不替换它）。
    pub(super) sd: win::OwnedSd,
}

#[cfg(windows)]
#[derive(Default)]
pub(super) struct SessionAclCache {
    /// 已成功授予的目录（按路径唯一）。
    pub(super) granted: Vec<CachedGrant>,
    /// 只读授予失败过的目录（如 `C:\Program Files\nodejs`，`rc=5`）。
    pub(super) failed_ro: HashSet<PathBuf>,
    /// 测试用：每个路径真正调用底层 ACL 写入的次数（命中缓存不计）。
    #[cfg(test)]
    pub(super) grant_calls: std::collections::HashMap<PathBuf, usize>,
}

#[cfg(windows)]
pub(super) fn session_acl_cache() -> &'static std::sync::Mutex<SessionAclCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<SessionAclCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(SessionAclCache::default()))
}

/// 一次 `session_grant` 的结果。
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GrantStatus {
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
pub(super) fn session_grant(path: &Path, sid: &win::OwnedSid, need_writable: bool) -> GrantStatus {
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
pub(super) fn cleanup_session_acls_report() -> (usize, usize) {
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
pub(super) fn acl_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
