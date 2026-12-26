//! Audio-thread protection hook.
//!
//! Audio threads (WASAPI DSP bridge and rodio playback) must stay at normal /
//! above-normal priority and explicitly opt out of Windows EcoQoS. The daemon
//! registers its full `power_profile::protect_audio_thread` implementation at
//! startup; standalone library consumers still get a minimal Win32 fallback.

use std::sync::OnceLock;

static PROTECTOR: OnceLock<fn()> = OnceLock::new();

/// Install the host-provided protector (idempotent; first registration wins).
pub fn install_audio_thread_protector(protector: fn()) -> Result<(), ()> {
    PROTECTOR.set(protector).map_err(|_| ())
}

/// Protect the calling audio thread right now.
pub fn protect_current_audio_thread() {
    if let Some(protector) = PROTECTOR.get() {
        protector();
        return;
    }
    #[cfg(windows)]
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), 1);
        let state = ThreadPowerThrottlingState {
            version: 1,
            control_mask: 1,
            state_mask: 0,
        };
        let _ = SetThreadInformation(
            GetCurrentThread(),
            3,
            &state as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<ThreadPowerThrottlingState>() as u32,
        );
    }
}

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
    fn GetCurrentThread() -> *mut std::ffi::c_void;
    fn SetThreadPriority(h_thread: *mut std::ffi::c_void, priority: i32) -> i32;
    fn SetThreadInformation(
        h_thread: *mut std::ffi::c_void,
        thread_information_class: i32,
        thread_information: *const std::ffi::c_void,
        thread_information_size: u32,
    ) -> i32;
}
