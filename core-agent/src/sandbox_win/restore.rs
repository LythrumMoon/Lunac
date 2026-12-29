// core-agent/src/sandbox_win/restore.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
use std::path::PathBuf;
/// 沙箱的**可撤销**部分：一次 `prepare` 的产物，`Drop` 时按逆序还原。
pub struct Restorer {
    pub(super) actions: Vec<Undo>,
}
pub(super) enum Undo {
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
