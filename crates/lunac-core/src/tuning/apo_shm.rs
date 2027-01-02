//! Lunac Native sAPO 命名共享内存发布器（`Local\LunacTuningApoShmV1` / `Global\LunacTuningApoShmV1`）。
//!
//! 每次调音配置保存 / 开关切换时，把当前生效的 `ChainConfig` JSON + `enabled` 状态 +
//! 递增 `version` 写入 64 KiB 命名共享内存；挂在 `audiodg.exe` 内的 `lunac-apo.dll`
//! 在下一次轮询（< 85ms）自动无锁热重载，零音频中断。

use super::*;

#[cfg(windows)]
mod win_pub {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    const SHM_MAGIC: u32 = 0x414E_554C;
    const SHM_MAX_JSON_BYTES: usize = 65_520;
    const SHM_TOTAL_BYTES: usize = 16 + SHM_MAX_JSON_BYTES;
    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

    #[repr(C)]
    struct ApoShmLayout {
        magic: AtomicU32,
        version: AtomicU32,
        enabled: AtomicU32,
        json_len: AtomicU32,
        json: [u8; SHM_MAX_JSON_BYTES],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileMappingW(
            h_file: *mut c_void,
            lp_attributes: *mut c_void,
            fl_protect: u32,
            dw_maximum_size_high: u32,
            dw_maximum_size_low: u32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *mut c_void;
        fn CloseHandle(handle: isize) -> i32;
    }

    struct ShmWriter {
        _handle: *mut c_void,
        view: *mut ApoShmLayout,
        next_version: u32,
    }

    unsafe impl Send for ShmWriter {}

    impl ShmWriter {
        fn create() -> Option<Self> {
            for name in ["Global\\LunacTuningApoShmV1\0", "Local\\LunacTuningApoShmV1\0"] {
                let wide: Vec<u16> = name.encode_utf16().collect();
                let handle = unsafe {
                    CreateFileMappingW(
                        INVALID_HANDLE_VALUE,
                        std::ptr::null_mut(),
                        PAGE_READWRITE,
                        0,
                        SHM_TOTAL_BYTES as u32,
                        wide.as_ptr(),
                    )
                };
                if handle.is_null() {
                    continue;
                }
                let view = unsafe {
                    MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SHM_TOTAL_BYTES)
                };
                if view.is_null() {
                    unsafe { CloseHandle(handle as isize) };
                    continue;
                }
                let layout = unsafe { &mut *(view as *mut ApoShmLayout) };
                layout.magic.store(SHM_MAGIC, Ordering::Release);
                return Some(Self {
                    _handle: handle,
                    view: view as *mut ApoShmLayout,
                    next_version: 1,
                });
            }
            None
        }

        fn write(&mut self, enabled: bool, json: &[u8]) {
            let layout = unsafe { &mut *self.view };
            let len = json.len().min(SHM_MAX_JSON_BYTES);
            // 先写数据，最后用 Release 递增 version，保证读取端无锁一致性。
            unsafe {
                std::ptr::copy_nonoverlapping(json.as_ptr(), layout.json.as_mut_ptr(), len);
            }
            layout.json_len.store(len as u32, Ordering::Release);
            layout.enabled.store(if enabled { 1 } else { 0 }, Ordering::Release);
            layout.magic.store(SHM_MAGIC, Ordering::Release);
            let ver = self.next_version;
            self.next_version = self.next_version.wrapping_add(1).max(1);
            layout.version.store(ver, Ordering::Release);
        }
    }

    static WRITER: OnceLock<Mutex<Option<ShmWriter>>> = OnceLock::new();

    pub fn publish(enabled: bool, json: &str) {
        let lock = WRITER.get_or_init(|| Mutex::new(ShmWriter::create()));
        if let Ok(mut guard) = lock.lock() {
            if guard.is_none() {
                *guard = ShmWriter::create();
            }
            if let Some(writer) = guard.as_mut() {
                writer.write(enabled, json.as_bytes());
            }
        }
    }
}

#[cfg(not(windows))]
mod win_pub {
    pub fn publish(_enabled: bool, _json: &str) {}
}

/// 将当前生效的调音配置发布到原生 sAPO 共享内存（失败静默降级，绝不阻断常规保存）。
pub(super) fn publish_to_apo_shm(root: &Path, cfg: &TuningConfig) {
    let json = effective_json(root, cfg);
    win_pub::publish(cfg.enabled, &json);
}
