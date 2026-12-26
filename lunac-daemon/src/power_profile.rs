//! Batch P1 power/memory profile helpers.
//!
//! Kept in one small module so the daemon's `main.rs` stays focused on the
//! HTTP/WS lifecycle:
//!   * mimalloc purge tuning (return idle pages aggressively);
//!   * Win32 EcoQoS for background/housekeeping threads;
//!   * explicit high-priority + EcoQoS-off protection for audio threads;
//!   * idle working-set trim + SQLite `shrink_memory` after 60s idle.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const MIMALLOC_PURGE_DELAY: &str = "100";
const MIMALLOC_PURGE_DECOMMITS: &str = "1";
const IDLE_TRIM_SECS: u64 = 60;
const IDLE_TICK: Duration = Duration::from_secs(30);

static EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_ACTIVITY_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    let epoch = EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_millis() as u64
}

/// Process startup: configure allocator env before heavy work, seed the idle
/// clock, and register the daemon's audio-thread protector with `lunac_core`.
pub fn init_runtime() {
    configure_mimalloc_env();
    mark_activity();
    let _ = lunac_core::audio_thread::install_audio_thread_protector(protect_audio_thread);
}

fn configure_mimalloc_env() {
    for (key, value) in [
        ("MIMALLOC_PURGE_DELAY", MIMALLOC_PURGE_DELAY),
        ("MIMALLOC_PURGE_DECOMMITS", MIMALLOC_PURGE_DECOMMITS),
    ] {
        if std::env::var_os(key).is_none() {
            std::env::set_var(key, value);
        }
    }
}

/// Record daemon activity so the idle maintenance thread only trims memory
/// after a genuine quiet period.
pub fn mark_activity() {
    LAST_ACTIVITY_MS.store(now_ms().max(1), Ordering::Relaxed);
}

fn idle_millis() -> u64 {
    let now = now_ms();
    let last = LAST_ACTIVITY_MS.load(Ordering::Relaxed);
    now.saturating_sub(last)
}

/// Background idle watcher. Its own thread opts into EcoQoS; every 30s it
/// checks whether the daemon has been idle for at least 60s, then trims the
/// process working set and asks SQLite to drop its page cache.
pub fn spawn_idle_maintenance(shutdown: Arc<AtomicBool>) {
    let _ = thread::Builder::new()
        .name("lunac-idle-memory".to_string())
        .spawn(move || {
            enable_thread_eco_qos();
            loop {
                thread::sleep(IDLE_TICK);
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                if idle_millis() >= IDLE_TRIM_SECS * 1000 {
                    trim_idle_working_set();
                    let _ = lunac_core::chat_history::shrink_memory();
                }
            }
        });
}

/// Return idle pages to the OS immediately for the current process.
pub fn trim_idle_working_set() {
    #[cfg(windows)]
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
    }
}

/// Mark the current (housekeeping/background) thread as EcoQoS / execution
/// speed throttled while keeping it fully responsive when work arrives.
pub fn enable_thread_eco_qos() {
    #[cfg(windows)]
    unsafe {
        let state = ThreadPowerThrottlingState {
            version: 1,
            control_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            state_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        };
        let _ = SetThreadInformation(
            GetCurrentThread(),
            THREAD_POWER_THROTTLING_CLASS,
            &state as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<ThreadPowerThrottlingState>() as u32,
        );
    }
}

/// Keep audio threads above normal priority and explicitly opt them out of
/// EcoQoS so WASAPI DSP and rodio playback never get throttled.
pub fn protect_audio_thread() {
    #[cfg(windows)]
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        let state = ThreadPowerThrottlingState {
            version: 1,
            control_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            state_mask: 0,
        };
        let _ = SetThreadInformation(
            GetCurrentThread(),
            THREAD_POWER_THROTTLING_CLASS,
            &state as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<ThreadPowerThrottlingState>() as u32,
        );
    }
}

#[cfg(windows)]
const THREAD_POWER_THROTTLING_CLASS: i32 = 3;
#[cfg(windows)]
const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;
#[cfg(windows)]
const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;

#[cfg(windows)]
#[repr(C)]
struct ThreadPowerThrottlingState {
    version: u32,
    control_mask: u32,
    state_mask: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn GetCurrentThread() -> *mut std::ffi::c_void;
    fn SetProcessWorkingSetSizeEx(
        h_process: *mut std::ffi::c_void,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        flags: u32,
    ) -> i32;
    fn SetThreadInformation(
        h_thread: *mut std::ffi::c_void,
        thread_information_class: i32,
        thread_information: *const std::ffi::c_void,
        thread_information_size: u32,
    ) -> i32;
    fn SetThreadPriority(h_thread: *mut std::ffi::c_void, priority: i32) -> i32;
}
