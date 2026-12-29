//! 安装状态机：单飞闸、暂停 / 取消标志与进度快照。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 依赖下载的中止标志。同一时刻只该有一次依赖安装（界面按插件串行发起），一个开关够用。
pub(super) static CANCEL_DEP_INSTALL: AtomicBool = AtomicBool::new(false);
/// 暂停标志（暂停中的那次**仍然占着闸**）。
pub(super) static INSTALL_PAUSED: AtomicBool = AtomicBool::new(false);
/// 单飞闸：一次安装（插件包本体 + 它自己的依赖算同一次）。
pub(super) static INSTALL_BUSY: AtomicBool = AtomicBool::new(false);
/// 当前那次安装的进度快照（离屏 / 切页签 / 重开面板后用它挂回界面）。
pub(super) static INSTALL_STATE: Mutex<Option<InstallState>> = Mutex::new(None);

/// 界面上的「本次安装」进度快照（字段与 v1 同名同义）。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallState {
    pub active: bool,
    /// `package`（插件包本体）/ `deps`（补依赖）
    pub kind: String,
    /// 插件 id（包本体那段还没解析出清单，给空串）
    pub id: String,
    /// 当前正在下的那个文件 —— 界面按它把进度挂回**对应的那一行**
    pub url: String,
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub paused: bool,
    /// 磁盘上有可续传的半截文件（下次点「安装 / 继续」会接着下）
    pub resumable: bool,
    /// 依赖序号 / 总数（1 起；`package` 阶段都是 0）
    pub index: usize,
    pub count: usize,
}

/// 磁盘上还剩的断点（强制退出后重开应用时，界面仍能显示「继续下载」）。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDownload {
    pub url: String,
    /// 归属的插件 id（包本体阶段为空）
    pub id: String,
    pub downloaded: u64,
    pub total: u64,
}

/// 一个下载断点的元数据（与 `.part` 同目录、同名 + `.json`）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct PartMeta {
    pub(super) url: String,
    /// 归属的插件 id（包本体阶段为空）；重启后界面靠它把「继续下载」挂回对应的行。
    #[serde(default)]
    pub(super) id: String,
    /// 服务端 ETag（可能为空）。有它就带 `If-Range`，避免「远端换了文件还往后拼」。
    #[serde(default)]
    pub(super) etag: String,
    /// 服务端声明的总字节；0 = 不知道。
    #[serde(default)]
    pub(super) total: u64,
    /// 已写入 `.part` 的字节数。
    #[serde(default)]
    pub(super) offset: u64,
    /// 清单里的 sha256（空 = 清单没写）。换版本 / 换文件时旧断点据此作废。
    #[serde(default)]
    pub(super) sha256: String,
}

/// 安装闸的持有凭证；`drop` 时释放。
#[derive(Debug)]
pub struct InstallBusyGuard(());

impl Drop for InstallBusyGuard {
    fn drop(&mut self) {
        INSTALL_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 占用安装闸；已有一次在进行时返回 Err（**原样报给界面**，由调用方决定文案）。
pub fn try_begin_install(what: &str) -> Result<InstallBusyGuard, String> {
    if INSTALL_BUSY.swap(true, Ordering::SeqCst) {
        let st = install_state();
        let hint = if st.active && st.paused {
            "那一次已暂停：点「继续」接着下"
        } else {
            "等它结束，或先取消"
        };
        return Err(format!("已有一次安装在进行（{what}）—— {hint}"));
    }
    Ok(InstallBusyGuard(()))
}

/// 当前是否有安装占着闸（诊断用）。
pub fn install_busy() -> bool {
    INSTALL_BUSY.load(Ordering::SeqCst)
}

/// 暂停 / 继续当前这次下载。没有活动下载时也安全（只置标志）。
pub fn set_install_paused(paused: bool) {
    INSTALL_PAUSED.store(paused, Ordering::Relaxed);
    mutate_state(|s| s.paused = paused);
}

/// 当前安装状态（没有活动下载时 `active = false`）。
pub fn install_state() -> InstallState {
    INSTALL_STATE
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default()
}

/// 请求中止当前这次依赖安装。下载循环每读一块检查一次；幂等。
///
/// 取消只删 `.part`（与 v1 同语义）；插件目录里已落的文件由整次安装回滚负责。
pub fn cancel_dependency_install() {
    CANCEL_DEP_INSTALL.store(true, Ordering::Relaxed);
    INSTALL_PAUSED.store(false, Ordering::Relaxed);
    mutate_state(|s| s.paused = false);
}

pub(super) fn dep_install_cancelled() -> bool {
    CANCEL_DEP_INSTALL.load(Ordering::Relaxed)
}

pub(super) fn mutate_state(f: impl FnOnce(&mut InstallState)) {
    if let Ok(mut g) = INSTALL_STATE.lock() {
        f(g.get_or_insert_with(InstallState::default));
    }
}

/// **一次新安装的起点**：清掉上一次留下的取消 / 暂停标志（Bug 1）。
///
/// 单飞闸挡住「同时两次安装」，所以这里只可能来自上一次已结束的安装。
pub(super) fn reset_cancel_flags() {
    CANCEL_DEP_INSTALL.store(false, Ordering::Relaxed);
    INSTALL_PAUSED.store(false, Ordering::Relaxed);
}

pub(super) fn begin_install_state(kind: &str, id: &str, url: &str, index: usize, count: usize) {
    // Bug 1：每次开新的一次安装都清掉取消标志 —— 否则「取消一次」会永久砖掉后续所有安装。
    reset_cancel_flags();
    if let Ok(mut g) = INSTALL_STATE.lock() {
        *g = Some(InstallState {
            active: true,
            kind: kind.to_string(),
            id: id.to_string(),
            url: url.to_string(),
            phase: "download".into(),
            index,
            count,
            ..Default::default()
        });
    }
}

pub(super) fn finish_install_state() {
    INSTALL_PAUSED.store(false, Ordering::Relaxed);
    mutate_state(|s| {
        s.active = false;
        s.paused = false;
        s.resumable = false;
    });
}

/// 暂停时**关掉连接、原地等**。返回 Err = 等的时候被取消。
pub(super) fn wait_while_paused() -> Result<(), String> {
    while INSTALL_PAUSED.load(Ordering::Relaxed) {
        if dep_install_cancelled() {
            INSTALL_PAUSED.store(false, Ordering::Relaxed);
            return Err("已取消下载".into());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}

