//! 桥所有权仲裁：owner 标记文件与跨进程具名互斥锁。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 记录「当前是哪个进程在托管全局音频」的文件（不参与配置读写，只做接管判定）。
pub(super) fn bridge_owner_path(root: &Path) -> PathBuf {
    root.join("config/tuning/.bridge-owner-pid")
}

/// 桥（连同默认播放设备托管）已由本进程接管：写入自己的 PID。
pub(super) fn claim_bridge_owner(root: &Path) {
    let path = bridge_owner_path(root);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = std::fs::write(&path, std::process::id().to_string()) {
        eprintln!("[global-audio] claim bridge owner failed: {error}");
    }
}

/// 桥不再由本进程托管（用户主动关全局模式 / 已回退默认设备）。
pub(super) fn clear_bridge_owner(root: &Path) {
    let _ = std::fs::remove_file(bridge_owner_path(root));
}

/// 判定「接管标记里的 PID 是否仍然存活」，以及它是否**不是**当前进程。
///
/// 纯逻辑：文件内容解析（去空白 / 非法数字当作没有）+ 存活判定交给调用方给的闭包，
/// 这样单测可以覆盖「同 PID / 他进程存活 / 他进程已死 / 文件为空」四种情况。
pub(super) fn bridge_owner_taken_over_with(root: &Path, alive: impl Fn(u32) -> bool) -> bool {
    let Ok(text) = std::fs::read_to_string(bridge_owner_path(root)) else {
        return false;
    };
    let Some(pid) = parse_bridge_owner_pid(&text) else {
        return false;
    };
    pid != std::process::id() && alive(pid)
}

/// 纯函数：解析接管标记文件里的 PID。
pub(super) fn parse_bridge_owner_pid(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<u32>().ok().filter(|pid| *pid != 0)
}

pub(super) fn bridge_owner_taken_over(root: &Path) -> bool {
    bridge_owner_taken_over_with(root, pid_is_alive)
}

/// PID 存活判定（Windows 用 `OpenProcess` + `PROCESS_QUERY_LIMITED_INFORMATION`；
/// 其他平台恒为 `false`，热替换跳过恢复只在 Windows 生效）。
#[cfg(windows)]
pub(super) fn pid_is_alive(pid: u32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn CloseHandle(handle: isize) -> i32;
    }
    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle == 0 {
        return false;
    }
    unsafe {
        CloseHandle(handle);
    }
    true
}

#[cfg(not(windows))]
pub(super) fn pid_is_alive(_pid: u32) -> bool {
    false
}

// ── 跨进程具名互斥锁：防止第二个实例误切扬声器（T1）─────────────────────
//
// 正式实例开着全局调音时，Windows 默认输出停在 `CABLE Input`。这时再起一个
// `lunac-daemon`（冒烟测试 / 隔离端口 / 临时子进程），它自己没开全局模式，
// 启动时的 `recover_default_output_on_startup` 会把 `CABLE Input` 当成崩溃残留
// 切回物理扬声器；正式实例的守护随即又把它抢回 `CABLE Input` —— 用户体感就是
// 「瞬间来回切换一卡」。
//
// 仲裁用一块跨进程具名的内核互斥锁：谁托管全局音频桥谁就持有它（进程退出 / 被强杀
// 由内核自动回收，不留陈旧锁），别的进程 `OpenMutexW` 探到「有人在托管」就直接放弃
// 恢复默认播放设备。非 Windows 平台整块是空实现（恒为「没人托管」）。
#[cfg(windows)]
pub(super) const BRIDGE_ACTIVE_MUTEX_NAME: &str = "Local\\LunacGlobalAudioBridgeActive";
/// `OpenMutexW` 的最小权限：只探测对象是否存在，不需要 `MUTEX_MODIFY_STATE`。
#[cfg(windows)]
pub(super) const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;

/// 本进程持有的具名互斥锁句柄（0 = 未持有）。
#[cfg(windows)]
pub(super) static BRIDGE_ACTIVE_MUTEX: Mutex<usize> = Mutex::new(0);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: isize, initial_owner: i32, name: *const u16) -> isize;
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

/// 互斥锁名的 UTF-16 零结尾形式（Win32 只吃 UTF-16）。
#[cfg(windows)]
pub(super) fn bridge_mutex_name_wide() -> Vec<u16> {
    BRIDGE_ACTIVE_MUTEX_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

/// 登记「本进程正在托管全局音频桥」：首次调用创建 / 打开具名互斥锁并一直持有到停桥。
/// 幂等；非 Windows 平台是空实现。
#[cfg(windows)]
pub(super) fn acquire_bridge_mutex() {
    let Ok(mut slot) = BRIDGE_ACTIVE_MUTEX.lock() else {
        return;
    };
    if *slot != 0 {
        return;
    }
    let name = bridge_mutex_name_wide();
    let handle = unsafe { CreateMutexW(0, 0, name.as_ptr()) };
    if handle != 0 {
        *slot = handle as usize;
    }
}

#[cfg(not(windows))]
pub(super) fn acquire_bridge_mutex() {}

/// 停桥收尾：关闭本进程持有的互斥锁句柄，允许别的进程重新托管。幂等。
#[cfg(windows)]
pub(super) fn release_bridge_mutex() {
    let Ok(mut slot) = BRIDGE_ACTIVE_MUTEX.lock() else {
        return;
    };
    let handle = *slot;
    if handle == 0 {
        return;
    }
    unsafe {
        CloseHandle(handle as isize);
    }
    *slot = 0;
}

#[cfg(not(windows))]
pub(super) fn release_bridge_mutex() {}

/// 是否有**另一个**活跃 Lunac 进程正托管着全局音频桥。
///
/// 本进程自己已经持锁时恒为 `false`（那是自己，不算「别人」）；否则拿 `OpenMutexW`
/// 探一下同名互斥锁是否存在：存在说明有活跃进程在托管桥，探到后立刻关闭探测句柄，
/// 绝不抢占所有权。非 Windows 平台恒为 `false`。
#[cfg(windows)]
pub fn another_process_holds_bridge() -> bool {
    let owned = BRIDGE_ACTIVE_MUTEX
        .lock()
        .map(|slot| *slot != 0)
        .unwrap_or(false);
    if owned {
        return false;
    }
    let name = bridge_mutex_name_wide();
    let probe = unsafe { OpenMutexW(SYNCHRONIZE_ACCESS, 0, name.as_ptr()) };
    if probe == 0 {
        return false;
    }
    unsafe {
        CloseHandle(probe);
    }
    true
}

#[cfg(not(windows))]
pub fn another_process_holds_bridge() -> bool {
    false
}

/// daemon 启动时的自愈：上一次进程崩掉（或被强杀）可能把系统默认播放设备留在
/// 虚拟声卡上。只要持久化里有「接管前」的记录，而当前持久化的音频模式不是
/// 主动开启的 `global`，就自动恢复回原始物理设备，避免用户开机没声音。
///
/// 返回 `true` = 确实做了一次恢复。
pub fn recover_default_output_on_startup(root: &Path) -> bool {
    // T1：另一个活跃 Lunac 进程正托管全局音频桥时，`CABLE Input` 是它在用的正确
    // 状态而不是崩溃残留 —— 这里碰一下默认设备就会和它的守护来回抢，直接放弃。
    if another_process_holds_bridge() {
        eprintln!("[global-audio] another Lunac process owns the global bridge; skip restoring default output");
        return false;
    }
    let cfg = load_config(root);
    if cfg.audio_mode == "global" {
        // 上次就是主动开着全局模式：那不是残留，不碰。
        return false;
    }
    match restore_default_output(root) {
        Ok(restored) => restored,
        Err(error) => {
            eprintln!("[global-audio] startup restore failed: {error}");
            false
        }
    }
}
