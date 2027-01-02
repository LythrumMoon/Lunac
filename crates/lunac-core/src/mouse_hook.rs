//! 全局低级鼠标钩子（WH_MOUSE_LL）—— 桌宠「鼠标穿透」态下，Alt+右键 仍能唤出菜单。
//!
//! 移植自 v1 `app/src-tauri/src/mouse_hook.rs`（2026-11-15 重建，v2 的投递口换成
//! `pet::deliver_alt_rclick`）。原模块头把四个设计理由写得很清楚，照抄并保留：
//!
//! ## 为什么需要它
//! 桌宠窗开鼠标穿透后会被加上 `WS_EX_TRANSPARENT | WS_EX_LAYERED`（见
//! `pet::set_click_through_style`），于是**它收不到任何鼠标消息** —— 页面自己的
//! `contextmenu` 监听在穿透态形同不存在。要在该限制下仍识别「Alt+右键」，只能装一个
//! **全局**低级鼠标钩子，从系统输入链路上旁听。
//!
//! ## 吞键纪律：只在桌宠矩形内、成对吞掉 Alt+右键（切片 2 收紧）
//! 低级鼠标钩子处于**全系统**输入链路上，返回值会被系统解释成「是否吞掉这次点击」。
//! 一旦吞键，副作用是**全系统**级别的（最典型：别的软件右键失灵）。所以吞键范围被
//! 压到最小：只有「命中桌宠窗物理矩形（`point_in_pet_bounds`）的 Alt+右键」才吞
//! `WM_RBUTTONDOWN`，并记住吞过一次，随后**成对吞掉**对应的 `WM_RBUTTONUP`
//! （防止底层应用卡在右键按下态或补弹 `WM_CONTEXTMENU`）。矩形之外的 Alt+右键与
//! 一切非 Alt 右键一律 `CallNextHookEx` 原样放行 —— 桌面与其他应用的按键 100% 不受影响。
//!
//! ## 为什么懒启停（不常驻装钩子）
//! LL 钩子意味着全系统每一次鼠标事件都要经过我们的回调：既有 AV 把「全局钩子」认作
//! 可疑特征的代价（与 `hotkey.rs` 头注释同一口径），也有回调超时
//! （`LowLevelHooksTimeout`，默认 ~300ms）导致系统静默摘钩的风险。它只在**桌宠处于
//! 鼠标穿透态**这段窗口期才有意义，因此**按需开关**：窗口线程套用配置时按
//! `cfg.click_through` 调 `watch(on)`；菜单临时关穿透时也会 `watch(false)`。
//! 装 / 卸都幂等（重复调用是安全的空操作）。
//!
//! ## 为什么钩子回调里只判断 + 投递，不直接发消息
//! 回调必须微秒级返回（同 `hotkey.rs` 的 LL 钩子纪律）。命中时只做一次
//! `GetAsyncKeyState` 判断 + 一次 `PostThreadMessageW`（把坐标打包投递给消息泵），
//! 真正的「投递给桌宠窗」放在**消息泵线程**里做 —— 那要加锁 + `PostMessageW`，
//! 属于「重活」，不该在钩子回调里做。
//!
//! ## 清理：进程内不得留悬挂钩子
//! 钩子回调是**本进程内的静态函数**，卸载模块时若仍挂着钩子，系统回调会打到已失效的
//! 代码页 → 进程崩。所以桌宠窗 `WM_DESTROY` 与应用退出时都会调 `stop()`（幂等；且会
//! join 等钩子线程真正退出后才返回）。

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ── Windows 常量 ─────────────────────────────────────────────────
/// `WH_MOUSE_LL`（全局低级鼠标钩子）。
const WH_MOUSE_LL: i32 = 14;
const WM_RBUTTONDOWN: usize = 0x0204;
const WM_RBUTTONUP: usize = 0x0205;
const HC_ACTION: i32 = 0;
/// 通用 Alt（与 `hotkey.rs` 的修饰键检测同一口径）。
const VK_MENU: i32 = 0x12;
const PM_NOREMOVE: u32 = 0x0000;
const WM_QUIT: u32 = 0x0012;
/// 自定义线程消息：钩子回调 → 消息泵（posted 消息会唤醒阻塞中的 GetMessageW）。
const WM_APP_ALT_RCLICK: u32 = 0x8001;

// ── 桌宠物理矩形（无锁原子量，只给钩子回调读）──────────────────
/// 桌宠窗左上角与尺寸（物理像素）。宽或高 <= 0 表示「没有边界」，此时一律不吞键。
static PET_X: AtomicI32 = AtomicI32::new(0);
static PET_Y: AtomicI32 = AtomicI32::new(0);
static PET_W: AtomicI32 = AtomicI32::new(0);
static PET_H: AtomicI32 = AtomicI32::new(0);

/// 上一次 `Alt + 右键` 按下是否已被本钩子吞掉（决定抬起要不要成对吞）。
static SWALLOWED_RBTN: AtomicBool = AtomicBool::new(false);

/// 待消费的 `Alt + 右键` 命中（物理坐标）。由消息泵写入、daemon 长轮询/轮询取走。
static PENDING_ALT_RCLICK: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static PENDING_ALT_RCLICK_CV: OnceLock<Condvar> = OnceLock::new();
/// 钩子是否处于激活态（卸载时置 false 并唤醒所有长轮询等待者，避免退出/关穿透后悬挂）。
static WATCHING_ACTIVE: AtomicBool = AtomicBool::new(false);

fn alt_rclick_cv() -> &'static Condvar {
    PENDING_ALT_RCLICK_CV.get_or_init(Condvar::new)
}

/// 同步桌宠窗的物理像素边界（Electron 主进程按需推送；`dipToScreenRect` 换算）。
///
/// 回调里只读这 4 个原子量，绝不加锁（见模块头「回调里只判断 + 投递」）。
pub fn set_pet_bounds(x: i32, y: i32, w: i32, h: i32) {
    PET_X.store(x, Ordering::SeqCst);
    PET_Y.store(y, Ordering::SeqCst);
    PET_W.store(w.max(0), Ordering::SeqCst);
    PET_H.store(h.max(0), Ordering::SeqCst);
}

/// 清空桌宠边界（钩子卸载时调用）：宽高置 0，之后任何 Alt+右键都不再命中。
pub fn clear_pet_bounds() {
    PET_W.store(0, Ordering::SeqCst);
    PET_H.store(0, Ordering::SeqCst);
}

/// 纯函数：点 `(px, py)` 是否落在矩形 `[x, x + w) x [y, y + h)` 内。
///
/// 用 i64 做加法，避免负坐标副屏（x 为负）下 `x + w` 在极端值上溢出。
fn point_in_pet_bounds(px: i32, py: i32, x: i32, y: i32, w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    let (px, py, x, y, w, h) = (px as i64, py as i64, x as i64, y as i64, w as i64, h as i64);
    px >= x && px < x + w && py >= y && py < y + h
}

/// 取走一次待消费的 `Alt + 右键` 命中（物理坐标）；没有则返回 `None`。
///
/// 单次消费语义：取走后槽位立即清空，daemon 轮询不会重复弹出同一个菜单。
pub fn take_pending_alt_rclick() -> Option<(i32, i32)> {
    match PENDING_ALT_RCLICK.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    }
}

/// 长轮询等待一次 `Alt + 右键` 命中（最多等待 `timeout`）。
///
/// 命中瞬间立即唤醒返回 `Some((x, y))`；超时或钩子关闭返回 `None`。
/// 将穿透态空闲时的本地 HTTP 轮询从 8.3 req/s 降至 ~0.04 req/s。
pub fn wait_pending_alt_rclick(timeout: Duration) -> Option<(i32, i32)> {
    if timeout.is_zero() {
        return take_pending_alt_rclick();
    }
    let deadline = Instant::now() + timeout;
    let Ok(mut guard) = PENDING_ALT_RCLICK.lock() else {
        return None;
    };
    loop {
        if let Some(pt) = guard.take() {
            return Some(pt);
        }
        if !WATCHING_ACTIVE.load(Ordering::SeqCst) {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remain = deadline.saturating_duration_since(now);
        match alt_rclick_cv().wait_timeout(guard, remain) {
            Ok((next_guard, res)) => {
                guard = next_guard;
                if let Some(pt) = guard.take() {
                    return Some(pt);
                }
                if res.timed_out() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

/// 命中判定：`n_code` 是动作码、`w_param` 是消息号、`alt_down` 是物理层的 Alt 状态。
///
/// 抽成纯函数是为了单测（钩子本身在 CI 里装不了）。
fn is_target_event(n_code: i32, w_param: usize, alt_down: bool) -> bool {
    n_code == HC_ACTION && w_param == WM_RBUTTONDOWN && alt_down
}

/// 把屏幕坐标打包进 `l_param`（x 低 32 位 / y 高 32 位），避免回调里加锁。
fn pack_point(x: i32, y: i32) -> i64 {
    ((y as u32 as i64) << 32) | (x as u32 as i64)
}

/// [pack_point] 的逆运算（按**无符号**还原，负坐标也能原样回来）。
fn unpack_point(packed: i64) -> (i32, i32) {
    let bits = packed as u64;
    let x = (bits & 0xFFFF_FFFF) as u32 as i32;
    let y = ((bits >> 32) & 0xFFFF_FFFF) as u32 as i32;
    (x, y)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc;
    use std::thread;

    use crate::hotkey::win::{Msg, GetCurrentThreadId, GetMessageW, PeekMessageW, PostThreadMessageW};

    // ── Windows 结构体 ───────────────────────────────────────────

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct MousePoint {
        x: i32,
        y: i32,
    }

    /// `MSLLHOOKSTRUCT`（WH_MOUSE_LL 的 l_param 指向它）。
    #[repr(C)]
    struct Msllhookstruct {
        pt: MousePoint,
        mouse_data: u32,
        flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    /// `KEYBDINPUT`（`SendInput` 的键盘输入项）。
    #[repr(C)]
    #[derive(Copy, Clone)]
    #[allow(dead_code)]
    struct KeybdInput {
        w_vk: u16,
        w_scan: u16,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    /// `MOUSEINPUT`：只为把 `INPUT` 的联合体撑到与 Win32 完全一致的尺寸。
    #[repr(C)]
    #[derive(Copy, Clone)]
    #[allow(dead_code)]
    struct MouseInput {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    #[allow(dead_code)]
    union InputUnion {
        mi: MouseInput,
        ki: KeybdInput,
    }

    /// `INPUT`（`SendInput` 的数组元素；`size_of` 必须与 Win32 一致，否则调用失败）。
    #[repr(C)]
    #[derive(Copy, Clone)]
    #[allow(dead_code)]
    struct Input {
        r#type: u32,
        u: InputUnion,
    }

    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    /// `VK_NONAME`：系统保留的无名虚拟键，按下 / 抬起不产生任何可见效果。
    const VK_NONAME: u16 = 0x00FC;

    type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowsHookExW(id_hook: i32, lpfn: HookProc, hmod: isize, thread_id: u32) -> isize;
        fn UnhookWindowsHookEx(hhk: isize) -> i32;
        fn CallNextHookEx(hhk: isize, n_code: i32, w_param: usize, l_param: isize) -> isize;
        fn GetAsyncKeyState(vk: i32) -> i16;
        fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }

    // ── 全局状态 ─────────────────────────────────────────────────

    /// 当前消息泵线程 id（0 = 没有）。**只给钩子回调读**：回调里绝不能去 lock 下面那把
    /// 生命周期锁（`stop()` 会持锁 join 等回调返回，回调再取同一把锁就构成死锁），
    /// 所以这里用无锁原子量单独给回调访问。
    static PUMP_TID: AtomicU32 = AtomicU32::new(0);

    /// 钩子线程的生命周期记账：Some = 正在监听。
    ///
    /// 用「线程句柄 + 线程 id」在**一把锁**下串行化启停（而不是像 `hotkey.rs` 那样只靠
    /// 原子量 + `PostThreadMessage`）：这里要装 / 卸可反复发生，必须保证「旧泵彻底停了，
    /// 新泵才起」—— 否则快速 on→off→on 会留下两个泵、每次右键发**两条**事件。
    static WATCH: Mutex<Option<WatchThread>> = Mutex::new(None);

    struct WatchThread {
        tid: u32,
        handle: thread::JoinHandle<()>,
    }

    // ── 钩子回调（必须极快：禁止任何阻塞 / 窗口操作 / emit）──────
    unsafe extern "system" fn mouse_hook(n_code: i32, w_param: usize, l_param: isize) -> isize {
        if n_code == HC_ACTION && w_param == WM_RBUTTONDOWN {
            let ms = &*(l_param as *const Msllhookstruct);
            // Alt 是否按下：无状态查询（物理层权威，与 hotkey.rs 的修饰键检测同一口径）。
            let alt_down = (GetAsyncKeyState(VK_MENU) as u16 & 0x8000) != 0;
            if is_target_event(n_code, w_param, alt_down) {
                // 切片 2：只在桌宠物理矩形内吞键。矩形外（桌面 / 其它应用）原样放行。
                let inside = point_in_pet_bounds(
                    ms.pt.x,
                    ms.pt.y,
                    PET_X.load(Ordering::SeqCst),
                    PET_Y.load(Ordering::SeqCst),
                    PET_W.load(Ordering::SeqCst),
                    PET_H.load(Ordering::SeqCst),
                );
                if inside {
                    // 记住「这次按下被吞了」，对应抬起要成对吞掉。
                    SWALLOWED_RBTN.store(true, Ordering::SeqCst);
                    let tid = PUMP_TID.load(Ordering::SeqCst);
                    if tid != 0 {
                        let packed = pack_point(ms.pt.x, ms.pt.y);
                        PostThreadMessageW(tid, WM_APP_ALT_RCLICK, 0, packed as isize);
                    }
                    // 直接吞掉本次 WM_RBUTTONDOWN（仅桌宠矩形内）。
                    return 1;
                }
            }
        } else if n_code == HC_ACTION && w_param == WM_RBUTTONUP {
            // 成对吞：按下被吞过，抬起也必须吞掉，否则底层应用会卡在右键按下态
            // 或补弹 WM_CONTEXTMENU。
            if SWALLOWED_RBTN.swap(false, Ordering::SeqCst) {
                return 1;
            }
        }
        // 矩形外 / 非 Alt 右键 / 其它消息：一律原样放行（见模块头「吞键纪律」）。
        CallNextHookEx(0, n_code, w_param, l_param)
    }

    /// 高危坑加固：`SendInput` 注入一次 `VK_NONAME`（0xFC）的按下 + 抬起。
    ///
    /// Windows 把「只按了 Alt 然后松开」当作激活菜单栏的快捷键；中间夹一次无关按键后
    /// 不再满足「单按 Alt」，用户松开 Alt 时底层浏览器 / IDE / 资源管理器就不会高亮
    /// 顶部菜单栏抢焦点。必须在消息泵线程（有消息队列的线程）里调用。
    fn inject_alt_guard_key() {
        unsafe {
            let mut inputs: [Input; 2] = std::mem::zeroed();
            inputs[0].r#type = INPUT_KEYBOARD;
            inputs[0].u.ki = KeybdInput {
                w_vk: VK_NONAME,
                w_scan: 0,
                dw_flags: 0,
                time: 0,
                dw_extra_info: 0,
            };
            inputs[1].r#type = INPUT_KEYBOARD;
            inputs[1].u.ki = KeybdInput {
                w_vk: VK_NONAME,
                w_scan: 0,
                dw_flags: KEYEVENTF_KEYUP,
                time: 0,
                dw_extra_info: 0,
            };
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            );
        }
    }

    // ── 消息泵线程 ───────────────────────────────────────────────

    /// 装钩子 + 跑消息泵。就绪后经 `tx` 回传本线程 id（给 `watch` 记账 / 后续 stop 用）。
    ///
    /// 只在 `SetWindowsHookExW` 失败时回传 `Err`；成功则回传 `Ok(tid)` 后进入泵循环。
    /// 因此调用方的 `rx.recv()` **不会永久阻塞**：线程若在回传前 panic，`tx` 被 drop，
    /// recv 会以断开错误返回。
    fn pump(tx: mpsc::Sender<Result<u32, String>>) {
        unsafe {
            // 先创建本线程的消息队列（PostThreadMessageW 要求目标线程已有队列）。
            let mut msg: Msg = Msg::default();
            PeekMessageW(&mut msg, 0, 0, 0, PM_NOREMOVE);

            let hook = SetWindowsHookExW(WH_MOUSE_LL, mouse_hook, 0, 0);
            if hook == 0 {
                let e = GetLastError();
                let _ = tx.send(Err(format!("SetWindowsHookEx(WH_MOUSE_LL) err={e}")));
                return;
            }

            let tid = GetCurrentThreadId();
            PUMP_TID.store(tid, Ordering::SeqCst);
            let _ = tx.send(Ok(tid));

            loop {
                let ret = GetMessageW(&mut msg, 0, 0, 0);
                if ret == 0 || ret == -1 {
                    break; // WM_QUIT（stop）或错误 → 结束泵
                }
                if msg.message == WM_APP_ALT_RCLICK {
                    let (x, y) = unpack_point(msg.l_param as i64);
                    // 切片 2：写入待消费槽位，daemon 的 `/api/pet/mouse-hook/poll` 取走。
                    if let Ok(mut slot) = PENDING_ALT_RCLICK.lock() {
                        *slot = Some((x, y));
                        alt_rclick_cv().notify_all();
                    }
                    // 高危坑加固：打断 Windows 对「单按 Alt」的判定，松开 Alt 不激活底层菜单栏。
                    inject_alt_guard_key();
                    // 只在桌宠窗真的存在时投递（`deliver_alt_rclick` 内部判空）。
                    crate::pet::deliver_alt_rclick(x, y);
                }
            }

            UnhookWindowsHookEx(hook);
            // 结束泵时清掉回调可见的 tid。此处无需 tid 守卫：stop() 是持锁 join 本线程的，
            // 只有本线程真的退出后 watch() 才可能启动下一个泵。
            PUMP_TID.store(0, Ordering::SeqCst);
        }
    }

    // ── 启停（幂等）───────────────────────────────────────────────

    /// 开始监听（已在监听则空操作）。在锁内完成「spawn → 收握手」，保证调用返回时
    /// 钩子已就绪、`WATCH` 已记账。
    pub(super) fn start() {
        let mut guard = match WATCH.lock() {
            Ok(g) => g,
            Err(_) => return, // 锁中毒：不冒险装钩子
        };
        if guard.is_some() {
            return; // 已在监听 → 幂等
        }
        // 新装钩子前复位吞键记忆：旧钩子若在被吞的按下与抬起之间卸载，残留的 true
        // 会把新钩子的第一次普通右键抬起误吞掉。
        SWALLOWED_RBTN.store(false, Ordering::SeqCst);

        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let handle = thread::spawn(move || pump(tx));

        match rx.recv() {
            Ok(Ok(tid)) => {
                *guard = Some(WatchThread { tid, handle });
                WATCHING_ACTIVE.store(true, Ordering::SeqCst);
                crate::log::info("mouse_hook: WH_MOUSE_LL 已安装（桌宠 Alt+右键 监听开）");
            }
            Ok(Err(e)) => {
                crate::log::warn(format!("mouse_hook: 安装失败 {e}"));
                let _ = handle.join();
            }
            Err(_) => {
                // 线程在回传前退出（panic / tx drop）—— join 只会立刻返回。
                crate::log::warn("mouse_hook: 钩子线程提前退出，未安装");
                let _ = handle.join();
            }
        }
    }

    /// 停止监听（没在监听则空操作）。幂等；**join 等钩子线程真正退出后才返回**，
    /// 确保销毁窗口 / 退出进程时不会留下悬挂钩子。
    pub(super) fn stop() {
        WATCHING_ACTIVE.store(false, Ordering::SeqCst);
        alt_rclick_cv().notify_all();
        let taken = match WATCH.lock() {
            Ok(mut g) => g.take(),
            Err(_) => return,
        };
        if let Some(wt) = taken {
            unsafe {
                PostThreadMessageW(wt.tid, WM_QUIT, 0, 0);
            }
            let _ = wt.handle.join();
            crate::log::info("mouse_hook: WH_MOUSE_LL 已卸载");
        }
    }
}

/// 按需开关「桌宠穿透态 Alt+右键 唤出」的全局鼠标钩子（幂等）。
///
/// 调用点：桌宠窗口线程套用配置时（`pet::apply_config`）、菜单临时关穿透时
/// （`pet::handle_page_message` 的 `through` 分支）。
pub fn watch(on: bool) {
    #[cfg(windows)]
    {
        if on {
            imp::start();
        } else {
            imp::stop();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = on;
    }
}

/// 停止监听（窗口销毁 / 退出进程时调用；幂等）。
pub fn stop() {
    #[cfg(windows)]
    imp::stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_alt_right_click_counts() {
        assert!(is_target_event(HC_ACTION, WM_RBUTTONDOWN, true));
        // 不按 Alt 的右键：正常菜单行为，不投递。
        assert!(!is_target_event(HC_ACTION, WM_RBUTTONDOWN, false));
        // 右键抬起 / 其它消息：不关心。
        assert!(!is_target_event(HC_ACTION, 0x0205, true));
        // 负数 n_code（系统要求直接 CallNextHookEx 的情形）。
        assert!(!is_target_event(-1, WM_RBUTTONDOWN, true));
    }

    #[test]
    fn point_packing_round_trips_negative_coordinates() {
        // 负坐标（多显示器在主屏左侧 / 上方）必须原样还原。
        for (x, y) in [(0, 0), (1920, 1080), (-100, -50), (i32::MIN, i32::MAX)] {
            assert_eq!(unpack_point(pack_point(x, y)), (x, y));
        }
    }

    #[test]
    fn point_in_bounds_is_half_open_and_requires_size() {
        let (x, y, w, h) = (100, 200, 320, 510);
        // 左上闭、右下开：[x, x + w) x [y, y + h)。
        assert!(point_in_pet_bounds(100, 200, x, y, w, h));
        assert!(point_in_pet_bounds(419, 709, x, y, w, h));
        assert!(!point_in_pet_bounds(420, 200, x, y, w, h));
        assert!(!point_in_pet_bounds(100, 710, x, y, w, h));
        assert!(!point_in_pet_bounds(99, 200, x, y, w, h));
        assert!(!point_in_pet_bounds(100, 199, x, y, w, h));
        // 宽高为 0 / 负数：永不命中（未同步边界时的安全默认）。
        assert!(!point_in_pet_bounds(100, 200, 100, 200, 0, 510));
        assert!(!point_in_pet_bounds(100, 200, 100, 200, 320, 0));
        assert!(!point_in_pet_bounds(100, 200, 100, 200, -1, -1));
    }

    #[test]
    fn point_in_bounds_handles_negative_secondary_screens() {
        // 副屏在主屏左侧 / 上方：坐标全为负，仍按同一半开区间命中。
        assert!(point_in_pet_bounds(-100, -50, -200, -100, 400, 300));
        assert!(point_in_pet_bounds(-200, -100, -200, -100, 400, 300));
        assert!(!point_in_pet_bounds(-201, -50, -200, -100, 400, 300));
        assert!(!point_in_pet_bounds(200, -50, -200, -100, 400, 300));
        assert!(!point_in_pet_bounds(-100, -101, -200, -100, 400, 300));
    }

    #[test]
    fn pet_bounds_round_trip_and_clear() {
        set_pet_bounds(-30, 40, 320, 510);
        assert_eq!(PET_X.load(Ordering::SeqCst), -30);
        assert_eq!(PET_Y.load(Ordering::SeqCst), 40);
        assert_eq!(PET_W.load(Ordering::SeqCst), 320);
        assert_eq!(PET_H.load(Ordering::SeqCst), 510);
        // 负数宽高按 0 存：等同于「没有边界」。
        set_pet_bounds(-30, 40, -5, -5);
        assert_eq!(PET_W.load(Ordering::SeqCst), 0);
        assert_eq!(PET_H.load(Ordering::SeqCst), 0);
        set_pet_bounds(-30, 40, 320, 510);
        clear_pet_bounds();
        assert_eq!(PET_W.load(Ordering::SeqCst), 0);
        assert_eq!(PET_H.load(Ordering::SeqCst), 0);
        assert!(!point_in_pet_bounds(-30, 40, -30, 40, 0, 0));
    }

    #[test]
    fn pending_alt_rclick_slot_drains_once() {
        if let Ok(mut slot) = PENDING_ALT_RCLICK.lock() {
            *slot = Some((-10, 20));
        }
        assert_eq!(take_pending_alt_rclick(), Some((-10, 20)));
        assert_eq!(take_pending_alt_rclick(), None);
    }
}
