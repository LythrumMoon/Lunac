//! 剪贴板读取（v2）：唤出时把文本 / 文件带进搜索栏的底层能力。
//!
//! v1 在 `notify_window_shown()` 里用 `arboard` 读文本、再用 CF_HDROP 取图片路径，
//! 通过事件发给前端。v2 的窗口与事件都在 Dart，所以这里只提供**同步读取**的 C ABI：
//!   · `text()`：CF_UNICODETEXT（唤出时填进搜索框）；
//!   · `file_paths()`：CF_HDROP 的全部路径（v1 的 `read_clipboard_file_paths`，粘贴用）；
//!   · `image_files()`：CF_HDROP 里扩展名是图片的路径（v1 的 `read_clipboard_files`，
//!     唤出时判断「剪贴板里有图片」并插入 OCR 项用）。
//!
//! 仍留在 Rust 的原因：Dart 的 `Clipboard.getData` 拿不到 CF_HDROP / CF_DIB。
//! 口径与 v1 一致：超过 2000 字符的文本不采用（避免把整篇文档灌进搜索框）。

#[cfg(target_os = "windows")]
mod win {
    pub const CF_UNICODETEXT: u32 = 13;
    pub const CF_HDROP: u32 = 15;
    pub const CF_DIB: u32 = 8;
    pub const CF_BITMAP: u32 = 2;
    /// DragQueryFileW 的「取文件数」特殊下标。
    pub const DRAG_FILE_COUNT: u32 = 0xFFFF_FFFF;

    #[link(name = "user32")]
    extern "system" {
        pub fn OpenClipboard(hwnd: isize) -> i32;
        pub fn CloseClipboard() -> i32;
        pub fn GetClipboardData(format: u32) -> isize;
        pub fn IsClipboardFormatAvailable(format: u32) -> i32;
        pub fn GetDC(hwnd: isize) -> isize;
        pub fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GlobalLock(handle: isize) -> *const u16;
        pub fn GlobalUnlock(handle: isize) -> i32;
        pub fn GlobalSize(handle: isize) -> usize;
    }

    #[link(name = "shell32")]
    extern "system" {
        pub fn DragQueryFileW(hdrop: isize, index: u32, buf: *mut u16, size: u32) -> u32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        pub fn GetObjectW(handle: isize, size: i32, out: *mut std::ffi::c_void) -> i32;
        pub fn GetDIBits(
            hdc: isize,
            hbitmap: isize,
            start: u32,
            lines: u32,
            bits: *mut std::ffi::c_void,
            info: *mut std::ffi::c_void,
            usage: u32,
        ) -> i32;
    }
}

#[cfg(target_os = "windows")]
pub fn text() -> String {
    use win::*;

    let mut out = String::new();
    unsafe {
        if OpenClipboard(0) == 0 {
            return out;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle != 0 {
            let ptr = GlobalLock(handle);
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                out = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
    }

    let trimmed = out.trim();
    if trimmed.chars().count() > 2000 {
        return String::new();
    }
    trimmed.to_string()
}

#[cfg(not(target_os = "windows"))]
pub fn text() -> String {
    // Linux 的剪贴板读取（xclip / wl-paste）留到 Linux 补验时接。
    String::new()
}

/// CF_HDROP 里的全部路径（复制文件后粘贴 / 拖拽的同口径来源）。
#[cfg(target_os = "windows")]
pub fn file_paths() -> Vec<String> {
    use win::*;

    let mut out = Vec::new();
    unsafe {
        if OpenClipboard(0) == 0 {
            return out;
        }
        if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let handle = GetClipboardData(CF_HDROP);
            if handle != 0 {
                let count = DragQueryFileW(handle, DRAG_FILE_COUNT, std::ptr::null_mut(), 0);
                for index in 0..count {
                    // 先问长度（不含 NUL），再按长度 +1 取内容。
                    let len = DragQueryFileW(handle, index, std::ptr::null_mut(), 0) as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buffer: Vec<u16> = vec![0; len + 1];
                    let written =
                        DragQueryFileW(handle, index, buffer.as_mut_ptr(), (len + 1) as u32);
                    if written > 0 {
                        buffer.truncate(written as usize);
                        out.push(String::from_utf16_lossy(&buffer));
                    }
                }
            }
        }
        CloseClipboard();
    }
    out
}

#[cfg(not(target_os = "windows"))]
pub fn file_paths() -> Vec<String> {
    Vec::new()
}

/// CF_HDROP 里扩展名是图片的路径（v1：唤出时判断剪贴板是否有图片，用于 OCR 入口）。
pub fn image_files() -> Vec<String> {
    file_paths()
        .into_iter()
        .filter(|path| is_image_path(path))
        .collect()
}

/// 图片扩展名白名单（与 v1 `read_clipboard_files` 一致）。
const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "bmp", "tiff", "webp", "gif", "ico"];

fn is_image_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            IMAGE_EXTS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

/// Clipboard images as **real on-disk paths**.
///
/// CF_HDROP image files already have a path. In-memory screenshots (ShareX and
/// friends put CF_DIB / CF_BITMAP on the clipboard) are written to
/// `<root>/cache/media/clipboard/<hash>.bmp` so the attachment drawer and the
/// bubble preview always open a readable file instead of a bare `image.png`.
pub fn staged_image_files(root: &std::path::Path) -> Vec<String> {
    let mut images = image_files();
    if images.is_empty() {
        if let Some(path) = save_clipboard_image(root) {
            images.push(path);
        }
    }
    images
}

#[cfg(target_os = "windows")]
fn save_clipboard_image(root: &std::path::Path) -> Option<String> {
    use win::*;

    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let mut dib: Option<Vec<u8>> = None;
        if IsClipboardFormatAvailable(CF_DIB) != 0 {
            let handle = GetClipboardData(CF_DIB);
            if handle != 0 {
                let size = GlobalSize(handle);
                let ptr = GlobalLock(handle) as *const u8;
                if !ptr.is_null() && size > 40 {
                    dib = Some(std::slice::from_raw_parts(ptr, size).to_vec());
                    GlobalUnlock(handle);
                }
            }
        } else if IsClipboardFormatAvailable(CF_BITMAP) != 0 {
            let handle = GetClipboardData(CF_BITMAP);
            if handle != 0 {
                dib = bitmap_to_dib(handle);
            }
        }
        CloseClipboard();
        dib.and_then(|bytes| write_bmp(root, &bytes))
    }
}

#[cfg(not(target_os = "windows"))]
fn save_clipboard_image(_root: &std::path::Path) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct Bitmap {
    bm_type: i32,
    bm_width: i32,
    bm_height: i32,
    bm_width_bytes: i32,
    bm_planes: u16,
    bm_bits_pixel: u16,
    bm_bits: isize,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels: i32,
    bi_y_pels: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[cfg(target_os = "windows")]
unsafe fn bitmap_to_dib(hbitmap: isize) -> Option<Vec<u8>> {
    use win::*;

    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;

    let mut bitmap: Bitmap = std::mem::zeroed();
    if GetObjectW(
        hbitmap,
        std::mem::size_of::<Bitmap>() as i32,
        &mut bitmap as *mut Bitmap as *mut std::ffi::c_void,
    ) == 0
    {
        return None;
    }
    let width = bitmap.bm_width;
    let height = bitmap.bm_height.abs();
    if width <= 0 || height <= 0 {
        return None;
    }

    let mut header: BitmapInfoHeader = std::mem::zeroed();
    header.bi_size = std::mem::size_of::<BitmapInfoHeader>() as u32;
    header.bi_width = width;
    header.bi_height = height;
    header.bi_planes = 1;
    header.bi_bit_count = 32;
    header.bi_compression = BI_RGB;

    let stride = width as usize * 4;
    let mut bits = vec![0u8; stride * height as usize];
    let hdc = GetDC(0);
    if hdc == 0 {
        return None;
    }
    let copied = GetDIBits(
        hdc,
        hbitmap,
        0,
        height as u32,
        bits.as_mut_ptr() as *mut std::ffi::c_void,
        &mut header as *mut BitmapInfoHeader as *mut std::ffi::c_void,
        DIB_RGB_COLORS,
    );
    ReleaseDC(0, hdc);
    if copied == 0 {
        return None;
    }

    let header_size = std::mem::size_of::<BitmapInfoHeader>();
    let mut dib = Vec::with_capacity(header_size + bits.len());
    dib.extend_from_slice(std::slice::from_raw_parts(
        &header as *const BitmapInfoHeader as *const u8,
        header_size,
    ));
    dib.extend_from_slice(&bits);
    Some(dib)
}

/// Wrap a packed DIB (`BITMAPINFOHEADER` + palette + pixels) in a BMP file and
/// write it under the clipboard media cache. Returns the real file path.
fn write_bmp(root: &std::path::Path, dib: &[u8]) -> Option<String> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;
    let palette_bytes = if colors_used > 0 {
        colors_used * 4
    } else if bit_count <= 8 {
        (1usize << bit_count) * 4
    } else {
        0
    };
    // BI_RGB 32bpp screenshots often carry an all-zero alpha channel. BMP
    // consumers may honor it and render nothing, so force the alpha byte opaque.
    let normalized;
    let dib = if bit_count == 32 && compression == 0 {
        let mut copy = dib.to_vec();
        let start = (header_size + palette_bytes).min(copy.len());
        for chunk in copy[start..].chunks_exact_mut(4) {
            chunk[3] = 255;
        }
        normalized = copy;
        normalized.as_slice()
    } else {
        dib
    };
    let pixel_offset = 14 + header_size + palette_bytes;
    let file_size = 14 + dib.len();

    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&[0, 0, 0, 0]);
    bmp.extend_from_slice(&(pixel_offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);

    let hash = fnv1a64(&bmp);
    let dir = crate::paths::media_cache_dir(root).join("clipboard");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let path = dir.join(format!("{hash:016x}.bmp"));
    if !path.exists() {
        let tmp = path.with_extension("bmp.tmp");
        if std::fs::write(&tmp, &bmp).is_err() {
            return None;
        }
        let _ = std::fs::rename(&tmp, &path);
    }
    Some(path.to_string_lossy().into_owned())
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_image_extensions_are_detected_case_insensitively() {
        assert!(is_image_path(r"D:\pics\a.PNG"));
        assert!(is_image_path("C:/x/y.jpeg"));
        assert!(!is_image_path(r"D:\docs\a.pdf"));
        assert!(!is_image_path("no_extension"));
        assert!(!is_image_path(""));
    }

    #[test]
    fn packed_dib_is_staged_as_a_real_bmp_file() {
        let root = std::env::temp_dir().join(format!(
            "lunac-clipboard-dib-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        // 2x2, 24bpp, BI_RGB: 40-byte header + 16 bytes of pixels.
        let mut dib = vec![0u8; 40 + 16];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[20..24].copy_from_slice(&16u32.to_le_bytes());

        let path = write_bmp(&root, &dib).expect("bmp should be written");
        let bytes = std::fs::read(&path).expect("bmp should be readable");
        assert_eq!(&bytes[0..2], b"BM");
        assert_eq!(bytes.len(), 14 + dib.len());
        assert!(path.ends_with(".bmp"));
        assert!(path.contains("clipboard"));

        // Same DIB -> same content hash -> same file.
        assert_eq!(write_bmp(&root, &dib), Some(path.clone()));
        let _ = std::fs::remove_dir_all(&root);
    }
}
