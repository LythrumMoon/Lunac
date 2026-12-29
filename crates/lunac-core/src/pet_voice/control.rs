//! 桌宠语音的**播放控制**（块 ⑤）：播放代际号 + 抢占式停止。
//!
//! 桌宠说话的节奏是「后一句永远顶掉前一句」：新一轮发言时，上一句可能还在合成、
//! 也可能已经在喇叭里出声了 —— 必须立刻掐掉，既不叠音，也绝不把过时的那一句放出来。
//!
//! 机制只有两个原语：
//!   · [`SPEAK_GENERATION`] —— 全局单调递增的代际号。`speak_impl` 开头领取一轮 token，
//!     合成完成后、真正出声前再比对一次：代际变了（被新语音或 [`stop_speaking`] 抢占）
//!     就直接放弃播放；
//!   · [`stop_speaking`] —— 递增代际 + 立刻停掉当前出声（rodio 播放句柄 `stop()` /
//!     外部语音子进程 `kill()`）。**非阻塞、幂等、绝不 panic**。

use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 一轮朗读被抢占时用的统一错误文案（调用方据此静默放弃，不当成故障去报错）。
pub(super) const PREEMPTED: &str = "本轮朗读已被新的语音抢占";

/// 全局单调递增的播放代际号：`speak` 开头与 [`stop_speaking`] 都会 +1。
pub(super) static SPEAK_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 当前正在出声的 rodio 播放句柄（`play_wav` 期间登记，播完注销）。
static ACTIVE_PLAYER: Mutex<Option<Arc<rodio::Player>>> = Mutex::new(None);

/// 外部语音子进程的登记槽（edge-tts 的 powershell / ZipVoice 无头 CLI）。
type ChildSlot = Arc<Mutex<Option<Child>>>;

/// 当前正在跑的外部语音子进程（被抢占时由 [`stop_active_playback`] 掐掉）。
static ACTIVE_CHILD: Mutex<Option<ChildSlot>> = Mutex::new(None);

/// 开始一轮朗读：**先掐掉旧播放**再领取本轮代际 token。
///
/// 语义就是「新语音顶掉旧播放」：递增代际本身会让上一轮在播放前的比对里自愿放弃，
/// 再顺手把已经开始出声的那一句停掉。
pub(super) fn begin_speak() -> u64 {
    let token = SPEAK_GENERATION
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1);
    stop_active_playback();
    token
}

/// 这一轮 token 是否已经被新语音 / [`stop_speaking`] 抢占。
pub(super) fn superseded(token: u64) -> bool {
    SPEAK_GENERATION.load(Ordering::SeqCst) != token
}

/// 停止当前桌宠朗读（`POST /api/pet/voice/stop` 的唯一入口）。
///
/// 幂等、非阻塞：没在播时就是一次空操作。
pub fn stop_speaking() {
    SPEAK_GENERATION.fetch_add(1, Ordering::SeqCst);
    stop_active_playback();
}

/// 掐掉当前正在出声的一切：rodio 播放句柄 `stop()`、外部语音子进程 `kill()`。
///
/// 锁中毒（别处 panic 过）也照常继续 —— 这里只做「尽量停掉」，任何一步失败都
/// 当作对方已经自己结束了，绝不再抛出。
fn stop_active_playback() {
    let player = ACTIVE_PLAYER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(player) = player {
        player.stop();
    }
    let child = ACTIVE_CHILD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(slot) = child {
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = taken {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    // 嘴别再张着：口型包络线程按墙钟推进，被掐掉时不会自己收尾。
    let _ = crate::pet::set_mouth_open(-1.0);
}

/// 登记「当前正在播放的句柄」，供[`stop_active_playback`] 掐掉。
pub(super) fn register_player(player: &Arc<rodio::Player>) {
    *ACTIVE_PLAYER.lock().unwrap_or_else(|e| e.into_inner()) = Some(player.clone());
}

/// 播放结束，注销句柄 —— 只注销**自己那一个**，别把后来者的句柄抹掉。
pub(super) fn unregister_player(player: &Arc<rodio::Player>) {
    let mut guard = ACTIVE_PLAYER.lock().unwrap_or_else(|e| e.into_inner());
    let mine = guard
        .as_ref()
        .map(|active| Arc::ptr_eq(active, player))
        .unwrap_or(false);
    if mine {
        *guard = None;
    }
}

/// 启动一个外部语音子进程并登记（被抢占时 [`stop_speaking`] 会把它 kill 掉）。
pub(super) fn spawn_child(command: &mut Command) -> std::io::Result<ChildSlot> {
    let child = command.spawn()?;
    let slot: ChildSlot = Arc::new(Mutex::new(Some(child)));
    *ACTIVE_CHILD.lock().unwrap_or_else(|e| e.into_inner()) = Some(slot.clone());
    Ok(slot)
}

/// 等一个已登记的子进程跑完。
///
/// 用 `try_wait` 轮询而不是 `wait()`：被抢占时子进程会被别人 kill 走，轮询才能
/// 发现「登记槽空了」并立刻返回 [`PREEMPTED`]，不会傻等到一个已经不在的进程。
pub(super) fn wait_child(slot: &ChildSlot) -> Result<ExitStatus, String> {
    loop {
        let waited = {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            let Some(child) = guard.as_mut() else {
                return Err(PREEMPTED.to_string());
            };
            child.try_wait()
        };
        match waited {
            Ok(Some(status)) => {
                // 已经退出：把登记的 Child 收走（回收句柄），再注销全局登记。
                let _ = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                unregister_child(slot);
                return Ok(status);
            }
            Ok(None) => {}
            Err(e) => {
                unregister_child(slot);
                return Err(format!("等待语音子进程失败：{e}"));
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// 子进程跑完 / 失败后注销登记（只注销自己那一个）。
fn unregister_child(slot: &ChildSlot) {
    let mut guard = ACTIVE_CHILD.lock().unwrap_or_else(|e| e.into_inner());
    let mine = guard
        .as_ref()
        .map(|active| Arc::ptr_eq(active, slot))
        .unwrap_or(false);
    if mine {
        *guard = None;
    }
}
