//! Lunac Native Windows System Effects APO — Rust DSP Core (`lunac_apo_dsp.dll`).
//!
//! 运行在 Windows `audiodg.exe` 音频图内（由薄 C++ COM 外壳 `lunac-apo.dll` 托管）：
//!   · 零虚拟声卡、零时钟漂移、零 ASRC 重采样、零额外缓冲延迟；
//!   · 参数通过无锁 Windows 命名共享内存（`Global\LunacTuningApoShmV1` /
//!     `Local\LunacTuningApoShmV1`）实时热更新（每 ~85ms 一次原子版本号检查）；
//!   · `enabled == 0` 或无共享内存时 **0-bit 绝对透明直通**（一个 bit 都不改）；
//!   · 换链时执行 18ms 半余弦交叉淡化（抗爆音）。

use std::ffi::c_void;
use std::slice;
use std::sync::atomic::{AtomicU32, Ordering};

use tuning_engine::chain::{Chain, ChainRuntime};
use tuning_engine::config::ChainConfig;

/// 共享内存魔数 `'LUNA'`（小端 0x414E554C）。
pub const SHM_MAGIC: u32 = 0x414E_554C;
/// 共享内存有效 JSON 载荷上限（64 KB - 16 B 头 = 65520 字节）。
pub const SHM_MAX_JSON_BYTES: usize = 65_520;
/// 共享内存总大小（精确 64 KiB）。
pub const SHM_TOTAL_BYTES: usize = 16 + SHM_MAX_JSON_BYTES;
/// 抗爆音交叉淡化时长（毫秒）。
const DECLICK_MS: usize = 18;
/// 轮询共享内存版本号的间隔（帧数；48kHz 下约 85ms，热路径几乎零开销）。
const SHM_POLL_FRAMES: u32 = 4_096;

#[repr(C)]
pub struct ApoShmLayout {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub enabled: AtomicU32,
    pub json_len: AtomicU32,
    pub json: [u8; SHM_MAX_JSON_BYTES],
}

#[cfg(windows)]
mod win_shm {
    use super::*;

    const FILE_MAP_READ: u32 = 0x0004;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenFileMappingW(dw_desired_access: u32, b_inherit_handle: i32, lp_name: *const u16)
            -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    pub struct ShmReader {
        handle: *mut c_void,
        view: *const ApoShmLayout,
    }

    unsafe impl Send for ShmReader {}

    impl ShmReader {
        pub fn try_open() -> Option<Self> {
            for name in ["Global\\LunacTuningApoShmV1\0", "Local\\LunacTuningApoShmV1\0"] {
                let wide: Vec<u16> = name.encode_utf16().collect();
                let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
                if handle.is_null() {
                    continue;
                }
                let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, SHM_TOTAL_BYTES) };
                if view.is_null() {
                    unsafe { CloseHandle(handle) };
                    continue;
                }
                return Some(Self {
                    handle,
                    view: view as *const ApoShmLayout,
                });
            }
            None
        }

        pub fn header_version(&self) -> Option<(u32, bool)> {
            let layout = unsafe { &*self.view };
            if layout.magic.load(Ordering::Acquire) != SHM_MAGIC {
                return None;
            }
            let ver = layout.version.load(Ordering::Acquire);
            let enabled = layout.enabled.load(Ordering::Acquire) != 0;
            Some((ver, enabled))
        }

        pub fn read_json(&self) -> Option<(u32, bool, Vec<u8>)> {
            let layout = unsafe { &*self.view };
            if layout.magic.load(Ordering::Acquire) != SHM_MAGIC {
                return None;
            }
            let v1 = layout.version.load(Ordering::Acquire);
            let enabled = layout.enabled.load(Ordering::Acquire) != 0;
            let len = (layout.json_len.load(Ordering::Acquire) as usize).min(SHM_MAX_JSON_BYTES);
            let mut buf = vec![0u8; len];
            unsafe {
                std::ptr::copy_nonoverlapping(layout.json.as_ptr(), buf.as_mut_ptr(), len);
            }
            let v2 = layout.version.load(Ordering::Acquire);
            if v1 != v2 {
                // 写入端正好在更新：跳过本次，下一拍再读，保证零撕裂。
                return None;
            }
            Some((v1, enabled, buf))
        }
    }

    impl Drop for ShmReader {
        fn drop(&mut self) {
            unsafe {
                if !self.view.is_null() {
                    UnmapViewOfFile(self.view as *const c_void);
                }
                if !self.handle.is_null() {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod win_shm {
    pub struct ShmReader;
    impl ShmReader {
        pub fn try_open() -> Option<Self> {
            None
        }
        pub fn header_version(&self) -> Option<(u32, bool)> {
            None
        }
        pub fn read_json(&self) -> Option<(u32, bool, Vec<u8>)> {
            None
        }
    }
}

pub struct LunacApoHandle {
    sample_rate: u32,
    channels: usize,
    enabled: bool,
    seen_version: u32,
    frames_since_poll: u32,
    shm: Option<win_shm::ShmReader>,
    runtime: Option<ChainRuntime>,
    frame_buf: Vec<f64>,
    last_out: Vec<f32>,
    declick_remaining: usize,
    declick_total: usize,
}

impl LunacApoHandle {
    pub fn new(sample_rate: u32, channels: u32) -> Self {
        let ch = (channels as usize).clamp(1, 16);
        let sr = sample_rate.clamp(8_000, 384_000);
        let mut handle = Self {
            sample_rate: sr,
            channels: ch,
            enabled: false,
            seen_version: 0,
            frames_since_poll: SHM_POLL_FRAMES,
            shm: win_shm::ShmReader::try_open(),
            runtime: None,
            frame_buf: vec![0.0; ch],
            last_out: vec![0.0; ch],
            declick_remaining: 0,
            declick_total: 0,
        };
        handle.poll_shm();
        handle
    }

    fn trigger_declick(&mut self) {
        let frames = (self.sample_rate as usize * DECLICK_MS / 1000).clamp(64, 4_096);
        self.declick_total = frames;
        self.declick_remaining = frames;
    }

    pub fn apply_json(&mut self, enabled: bool, json_bytes: &[u8]) -> Result<(), String> {
        self.enabled = enabled;
        if !enabled || json_bytes.is_empty() {
            let had = self.runtime.is_some();
            self.runtime = None;
            if had {
                self.trigger_declick();
            }
            return Ok(());
        }
        let text = std::str::from_utf8(json_bytes).map_err(|e| e.to_string())?;
        let cfg = ChainConfig::from_json(text, self.sample_rate as f64)?;
        let chain = Chain::build(&cfg, self.sample_rate as f64)?;
        let rt = ChainRuntime::new(&chain, self.channels)?;
        self.runtime = Some(rt);
        self.trigger_declick();
        Ok(())
    }

    fn poll_shm(&mut self) {
        if self.shm.is_none() {
            self.shm = win_shm::ShmReader::try_open();
        }
        let Some(shm) = self.shm.as_ref() else {
            return;
        };
        let Some((ver, enabled)) = shm.header_version() else {
            return;
        };
        if ver == self.seen_version && enabled == self.enabled {
            return;
        }
        if let Some((v, en, bytes)) = shm.read_json() {
            self.seen_version = v;
            let _ = self.apply_json(en, &bytes);
        }
    }

    pub fn process_interleaved(&mut self, data: &mut [f32], frames: usize, channels: usize) {
        if frames == 0 || channels == 0 || channels != self.channels {
            return;
        }
        self.frames_since_poll = self.frames_since_poll.saturating_add(frames as u32);
        if self.frames_since_poll >= SHM_POLL_FRAMES {
            self.frames_since_poll = 0;
            self.poll_shm();
        }
        // 未启用且抗爆音淡化已完成 ⇒ 0-bit 绝对透明直通，连样本数组都不碰。
        if (!self.enabled || self.runtime.is_none()) && self.declick_remaining == 0 {
            return;
        }
        let total_samples = frames.saturating_mul(channels).min(data.len());
        let valid_frames = total_samples / channels;
        for f in 0..valid_frames {
            let base = f * channels;
            for c in 0..channels {
                self.frame_buf[c] = data[base + c] as f64;
            }
            if self.enabled {
                if let Some(rt) = self.runtime.as_mut() {
                    let _ = rt.process_frame(&mut self.frame_buf);
                }
            }
            if self.declick_remaining > 0 {
                let total = self.declick_total.max(1);
                let progress = (total - self.declick_remaining) as f32 / total as f32;
                let w = 0.5 - 0.5 * (std::f32::consts::PI * progress).cos();
                for c in 0..channels {
                    let target = soft_limit(self.frame_buf[c] as f32);
                    let prev = self.last_out[c];
                    let out = prev * (1.0 - w) + target * w;
                    data[base + c] = out;
                    self.last_out[c] = prev * 0.995;
                }
                self.declick_remaining -= 1;
            } else {
                for c in 0..channels {
                    let out = soft_limit(self.frame_buf[c] as f32);
                    data[base + c] = out;
                    self.last_out[c] = out;
                }
            }
        }
    }
}

#[inline]
fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.92;
    const CEIL: f32 = 0.999;
    let m = sample.abs();
    if m <= KNEE {
        return sample;
    }
    let headroom = CEIL - KNEE;
    sample.signum() * (KNEE + headroom * ((m - KNEE) / headroom).tanh())
}

// ── C-FFI 导出（供薄 C++ COM 外壳 `lunac-apo.dll` 调用）────────────────

#[no_mangle]
pub extern "C" fn lunac_apo_create(sample_rate: u32, channels: u32) -> *mut LunacApoHandle {
    let handle = Box::new(LunacApoHandle::new(sample_rate, channels));
    Box::into_raw(handle)
}

#[no_mangle]
pub unsafe extern "C" fn lunac_apo_destroy(handle: *mut LunacApoHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

#[no_mangle]
pub unsafe extern "C" fn lunac_apo_process_f32(
    handle: *mut LunacApoHandle,
    data: *mut f32,
    frames: u32,
    channels: u32,
) {
    if handle.is_null() || data.is_null() || frames == 0 || channels == 0 {
        return;
    }
    let apo = &mut *handle;
    let total = (frames as usize).saturating_mul(channels as usize);
    let buf = slice::from_raw_parts_mut(data, total);
    apo.process_interleaved(buf, frames as usize, channels as usize);
}

#[no_mangle]
pub unsafe extern "C" fn lunac_apo_set_config_json(
    handle: *mut LunacApoHandle,
    enabled: u32,
    json_ptr: *const u8,
    json_len: usize,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let apo = &mut *handle;
    let bytes = if json_ptr.is_null() || json_len == 0 {
        &[]
    } else {
        slice::from_raw_parts(json_ptr, json_len.min(SHM_MAX_JSON_BYTES))
    };
    match apo.apply_json(enabled != 0, bytes) {
        Ok(()) => 0,
        Err(_) => -2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_apo_is_bit_exact_passthrough() {
        let mut apo = LunacApoHandle::new(48_000, 2);
        let original = [0.123456_f32, -0.654321, 0.42, -0.17, 0.0, 0.89];
        let mut buf = original;
        apo.process_interleaved(&mut buf, 3, 2);
        assert_eq!(buf, original, "禁用态必须是 0-bit 精确直通");
    }

    #[test]
    fn enabled_apo_applies_preamp_and_declicks_smoothly() {
        let mut apo = LunacApoHandle::new(48_000, 2);
        let json = br#"{"preamp_db": -6.0, "filters": []}"#;
        apo.apply_json(true, json).unwrap();
        let mut buf = vec![0.5_f32; 4_096 * 2];
        apo.process_interleaved(&mut buf, 4_096, 2);
        // 淡化完成后应衰减约 -6 dB（0.5 * 0.5012 ≈ 0.2506）。
        let tail = buf[buf.len() - 1];
        assert!(
            (tail - 0.2506).abs() < 0.01,
            "期望 -6dB 衰减后约 0.2506，实际 {tail}"
        );
    }
}
