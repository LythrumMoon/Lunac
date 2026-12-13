//! Windows 应用图标抽取（32×32 → PNG → base64 data URL）。
//!
//! 从 v1 `app/src-tauri/src/icon_extractor.rs` 抽出（只搬主图标这一条；
//! 详细搜索用的文件缩略图 `extract_thumbnail_base64` 留在 v1，M6 再统一）。
//!
//! 为什么放在共享 crate：v2 的搜索结果行要显示真实应用图标，而图标抽取是
//! `SHGetFileInfoW` + GDI 的裸调用，不应在 Dart 侧重写；v1 / v2 用同一份实现。
//!
//! **串行闸**：这条链并发调用会静默拿不到图标（实测见 v1 注释），所以这里用一把
//! 进程内 Mutex 串行化所有抽取请求。
//!
//! **`.lnk` 特判**：新建 / Electron 的快捷方式直接对 `.lnk` 调 `SHGetFileInfoW` 常拿到
//! 通用白纸图标。Windows 上先用 `IShellLinkW` + `IPersistFile` 解析出 `IconLocation`
//! 或目标可执行文件，再从那个 `.ico` / `.exe` 抽图标；解析失败才退回 `SHGetFileInfoW`。
#![allow(non_snake_case)]

/// `.lnk` 判断（Windows 快捷方式；扩展名大小写不敏感）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn is_lnk(path: &str) -> bool {
    path.trim().to_ascii_lowercase().ends_with(".lnk")
}

#[cfg(not(target_os = "windows"))]
pub fn extract_icon_base64(_path: &str) -> Option<String> {
    // Linux 的图标抽取（.desktop / 主题图标）留到 Linux 补验时接。
    None
}

#[cfg(target_os = "windows")]
pub use windows_impl::extract_icon_base64;

#[cfg(target_os = "windows")]
mod windows_impl {
    use base64::Engine as _;
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use super::is_lnk;

    const SHGFI_ICON: u32 = 0x100;
    const SHGFI_LARGEICON: u32 = 0x000;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const ICON_SIZE: i32 = 32;

    #[repr(C)]
    // 字段名与 win32 结构体逐字对齐（SHGetFileInfoW 按这个布局写内存），改名只会制造偏差。
    #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
    struct SHFILEINFOW {
        hIcon: isize,
        iIcon: i32,
        dwAttributes: u32,
        szDisplayName: [u16; 260],
        szTypeName: [u16; 80],
    }

    #[repr(C)]
    #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
    struct BITMAPINFOHEADER {
        biSize: u32,
        biWidth: i32,
        biHeight: i32,
        biPlanes: u16,
        biBitCount: u16,
        biCompression: u32,
        biSizeImage: u32,
        biXPelsPerMeter: i32,
        biYPelsPerMeter: i32,
        biClrUsed: u32,
        biClrImportant: u32,
    }

    #[repr(C)]
    #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
    struct ICONINFO {
        fIcon: i32,
        xHotspot: u32,
        yHotspot: u32,
        hbmMask: isize,
        hbmColor: isize,
    }

    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;
    const IMAGE_ICON: u32 = 1;
    const LR_LOADFROMFILE: u32 = 0x0010;

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetFileInfoW(
            pszPath: *const u16,
            dwFileAttributes: u32,
            psfi: *mut SHFILEINFOW,
            cbFileInfo: u32,
            uFlags: u32,
        ) -> usize;
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetIconInfo(hIcon: isize, piconinfo: *mut ICONINFO) -> i32;
        fn DestroyIcon(hIcon: isize) -> i32;
        fn GetDC(hWnd: isize) -> isize;
        fn ReleaseDC(hWnd: isize, hDC: isize) -> i32;
        fn LoadImageW(
            hInst: isize,
            name: *const u16,
            r#type: u32,
            cx: i32,
            cy: i32,
            fuLoad: u32,
        ) -> isize;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn CreateDIBSection(
            hdc: isize,
            pbmi: *const BITMAPINFOHEADER,
            usage: u32,
            ppvBits: *mut *mut u8,
            hSection: isize,
            offset: u32,
        ) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(hObject: isize) -> i32;
        fn DrawIconEx(
            hdc: isize,
            xLeft: i32,
            yTop: i32,
            hIcon: isize,
            cxWidth: i32,
            cyWidth: i32,
            istepIfAniCur: u32,
            hbrFlickerFreeDraw: isize,
            diFlags: u32,
        ) -> i32;
    }

    static ICON_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // ── .lnk 解析（IShellLinkW / IPersistFile）───────────────────────

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const STGM_READ: u32 = 0;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_SHELL_LINK: Guid = Guid {
        data1: 0x0002_1401,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_ISHELL_LINK_W: Guid = Guid {
        data1: 0x0002_14F9,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_IPERSIST_FILE: Guid = Guid {
        data1: 0x0000_010B,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pvReserved: *mut c_void, dwCoInit: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const Guid,
            pUnkOuter: *mut c_void,
            dwClsContext: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn ExpandEnvironmentStringsW(lpSrc: *const u16, lpDst: *mut u16, nSize: u32) -> u32;
    }

    type QueryInterfaceFn =
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type LoadFn = unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32;
    type GetPathFn = unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> i32;
    type GetIconLocationFn = unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut i32) -> i32;

    /// 取 COM 虚表第 `index` 项（所有项都是函数指针槽位）。
    unsafe fn vtable_entry(object: *mut c_void, index: usize) -> usize {
        let vtable = *(object as *const *const usize);
        *vtable.add(index)
    }

    unsafe fn release_object(object: *mut c_void, index: usize) {
        let release: ReleaseFn = std::mem::transmute(vtable_entry(object, index));
        release(object);
    }

    unsafe fn from_wide_buf(buf: &[u16]) -> String {
        let len = buf.iter().position(|unit| *unit == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// 展开 `IconLocation` 里的 `%SystemRoot%` 一类环境变量。
    unsafe fn expand_env(raw: &str) -> String {
        let wide = to_wide(raw);
        let mut buf = vec![0u16; 1024];
        let written = ExpandEnvironmentStringsW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
        if written == 0 || written as usize > buf.len() {
            return raw.to_string();
        }
        from_wide_buf(&buf)
    }

    /// 解析 `.lnk` 里可抽图标的来源，返回顺序即优先级。
    ///
    /// `IShellLinkW` 的虚表：GetPath = 3、GetIconLocation = 16；`IPersistFile` 的
    /// Load = 5。都从 `IUnknown` 的 0/1/2 之后顺序排下来，下标已按 WIN32 头核对。
    unsafe fn shortcut_icon_sources(path: &str) -> Vec<String> {
        let hr = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let initialized = hr >= 0;
        let mut out: Vec<String> = Vec::new();
        let mut persist: *mut c_void = std::ptr::null_mut();
        let created = CoCreateInstance(
            &CLSID_SHELL_LINK,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IPERSIST_FILE,
            &mut persist,
        );
        if created == 0 && !persist.is_null() {
            let wide = to_wide(path);
            let load: LoadFn = std::mem::transmute(vtable_entry(persist, 5));
            if load(persist, wide.as_ptr(), STGM_READ) == 0 {
                let mut link: *mut c_void = std::ptr::null_mut();
                let query: QueryInterfaceFn = std::mem::transmute(vtable_entry(persist, 0));
                if query(persist, &IID_ISHELL_LINK_W, &mut link) == 0 && !link.is_null() {
                    // 1) 快捷方式显式记录的图标（通常是 .ico 或带图标的 .exe）。
                    let mut icon_buf = vec![0u16; 1024];
                    let mut icon_index: i32 = 0;
                    let get_icon: GetIconLocationFn = std::mem::transmute(vtable_entry(link, 16));
                    if get_icon(
                        link,
                        icon_buf.as_mut_ptr(),
                        icon_buf.len() as i32,
                        &mut icon_index,
                    ) == 0
                    {
                        let raw = from_wide_buf(&icon_buf);
                        if !raw.trim().is_empty() {
                            let expanded = expand_env(raw.trim());
                            if Path::new(&expanded).is_file() {
                                out.push(expanded);
                            }
                        }
                    }
                    // 2) 目标可执行文件（IconLocation 为空或已失效时的正解）。
                    let mut target_buf = vec![0u16; 1024];
                    let get_path: GetPathFn = std::mem::transmute(vtable_entry(link, 3));
                    if get_path(
                        link,
                        target_buf.as_mut_ptr(),
                        target_buf.len() as i32,
                        std::ptr::null_mut(),
                        0,
                    ) == 0
                    {
                        let target = from_wide_buf(&target_buf);
                        if !target.trim().is_empty()
                            && Path::new(&target).is_file()
                            && !out.iter().any(|existing| existing == &target)
                        {
                            out.push(target);
                        }
                    }
                    release_object(link, 2);
                }
            }
            release_object(persist, 2);
        }
        if initialized {
            CoUninitialize();
        }
        out
    }

    /// 从文件路径抽 32×32 图标，返回 `data:image/png;base64,...`。
    pub fn extract_icon_base64(path: &str) -> Option<String> {
        // 中毒也继续用（一次 panic 不该让此后所有图标都拿不到）
        let _serial = ICON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // .lnk：先解析目标。新建 / Electron 快捷方式直接问 shell 会得到通用白纸图标。
            if is_lnk(path) {
                for source in shortcut_icon_sources(path) {
                    if let Some(png) = extract_from_file(&source) {
                        return Some(png);
                    }
                }
            }
            extract_from_file(path)
        }
    }

    unsafe fn extract_from_file(path: &str) -> Option<String> {
        let wide = to_wide(path);

        let mut sfi: SHFILEINFOW = std::mem::zeroed();
        let ret = SHGetFileInfoW(
            wide.as_ptr(),
            FILE_ATTRIBUTE_NORMAL,
            &mut sfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ret == 0 || sfi.hIcon == 0 {
            let hicon = LoadImageW(
                0,
                wide.as_ptr(),
                IMAGE_ICON,
                ICON_SIZE,
                ICON_SIZE,
                LR_LOADFROMFILE,
            );
            if hicon == 0 {
                return None;
            }
            let png = icon_to_png(hicon);
            DestroyIcon(hicon);
            return png;
        }

        let png = icon_to_png(sfi.hIcon);
        DestroyIcon(sfi.hIcon);
        png
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    unsafe fn icon_to_png(hicon: isize) -> Option<String> {
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(hicon, &mut ii) == 0 {
            return None;
        }

        let hdc = GetDC(0);
        if hdc == 0 {
            cleanup_icon_info(&ii);
            return None;
        }

        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc == 0 {
            ReleaseDC(0, hdc);
            cleanup_icon_info(&ii);
            return None;
        }

        let mut bi: BITMAPINFOHEADER = std::mem::zeroed();
        bi.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.biWidth = ICON_SIZE;
        bi.biHeight = -ICON_SIZE; // top-down
        bi.biPlanes = 1;
        bi.biBitCount = 32;
        bi.biCompression = BI_RGB;

        let mut pv_bits: *mut u8 = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut pv_bits, 0, 0);
        if dib == 0 || pv_bits.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(0, hdc);
            cleanup_icon_info(&ii);
            return None;
        }

        let old_bmp = SelectObject(mem_dc, dib);
        let _old_brush = SelectObject(mem_dc, 0);
        // DI_NORMAL | DI_COMPAT
        DrawIconEx(mem_dc, 0, 0, hicon, ICON_SIZE, ICON_SIZE, 0, 0, 0x0003);

        let byte_count = (ICON_SIZE * ICON_SIZE * 4) as usize;
        // 直接按 DIB 位拷贝出来的缓冲区，随后立刻整块覆盖，零值初化不额外开销。
        let mut pixels: Vec<u8> = vec![0u8; byte_count];
        std::ptr::copy_nonoverlapping(pv_bits, pixels.as_mut_ptr(), byte_count);

        // Windows DIB 是 BGRA；PNG 要 RGBA。
        for chunk in pixels.chunks_exact_mut(4) {
            chunk.swap(0, 2);
        }

        SelectObject(mem_dc, old_bmp);
        DeleteObject(dib);
        DeleteDC(mem_dc);
        ReleaseDC(0, hdc);
        cleanup_icon_info(&ii);

        let png = encode_png_rgba(ICON_SIZE as u32, ICON_SIZE as u32, &pixels);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        Some(format!("data:image/png;base64,{}", b64))
    }

    unsafe fn cleanup_icon_info(ii: &ICONINFO) {
        if ii.hbmColor != 0 {
            DeleteObject(ii.hbmColor);
        }
        if ii.hbmMask != 0 {
            DeleteObject(ii.hbmMask);
        }
    }

    // ── PNG 编码（stored deflate，零依赖）──────────────────────────

    fn adler32(data: &[u8]) -> u32 {
        let mut a: u32 = 1;
        let mut b: u32 = 0;
        for byte in data {
            a = (a + *byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    fn crc32(data: &[u8]) -> u32 {
        static CRC_TABLE: [u32; 256] = {
            let mut table = [0u32; 256];
            let mut n = 0u32;
            while n < 256 {
                let mut c = n;
                let mut k = 0;
                while k < 8 {
                    if c & 1 != 0 {
                        c = 0xEDB88320 ^ (c >> 1);
                    } else {
                        c >>= 1;
                    }
                    k += 1;
                }
                table[n as usize] = c;
                n += 1;
            }
            table
        };

        let mut crc: u32 = 0xFFFFFFFF;
        for byte in data {
            crc = CRC_TABLE[((crc ^ *byte as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
        crc ^ 0xFFFFFFFF
    }

    fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let len = data.len() as u32;
        let mut buf = Vec::with_capacity(12 + data.len());
        buf.extend_from_slice(&len.to_be_bytes());
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(chunk_type);
        crc_input.extend_from_slice(data);
        buf.extend_from_slice(chunk_type);
        buf.extend_from_slice(data);
        buf.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        buf
    }

    fn encode_png_rgba(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        assert_eq!(pixels.len(), (width * height * 4) as usize);

        let row_stride = (width * 4) as usize;
        let mut raw: Vec<u8> = Vec::with_capacity((height as usize) * (row_stride + 1));
        for y in 0..height as usize {
            raw.push(0); // filter: None
            let start = y * row_stride;
            raw.extend_from_slice(&pixels[start..start + row_stride]);
        }

        // Deflate: 单块 stored
        let mut deflate = Vec::new();
        deflate.push(1); // BFINAL=1, BTYPE=00
        let len = raw.len() as u16;
        deflate.extend_from_slice(&len.to_le_bytes());
        deflate.extend_from_slice(&(!len).to_le_bytes());
        deflate.extend_from_slice(&raw);

        let mut zlib = Vec::new();
        zlib.push(0x78); // deflate, window=32K
        zlib.push(0x01); // check bits
        zlib.extend_from_slice(&deflate);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];

        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // color type: RGBA
        ihdr.push(0);
        ihdr.push(0);
        ihdr.push(0);
        png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        png.extend_from_slice(&png_chunk(b"IDAT", &zlib));
        png.extend_from_slice(&png_chunk(b"IEND", &[]));
        png
    }

    #[cfg(test)]
    mod tests {
        use super::shortcut_icon_sources;

        #[test]
        fn missing_shortcut_resolves_to_no_sources() {
            // 不存在的 .lnk：Load 失败后必须优雅返回空表，而不是 panic。
            let sources = unsafe { shortcut_icon_sources(r"C:\lunac-missing\x.lnk") };
            assert!(sources.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lnk_detection_is_case_insensitive_and_needs_the_extension() {
        assert!(super::is_lnk(r"C:\Users\me\Desktop\OpenCode.lnk"));
        assert!(super::is_lnk("OpenCode.LNK"));
        assert!(super::is_lnk("  shortcut.lnk  "));
        assert!(!super::is_lnk(r"C:\Windows\notepad.exe"));
        assert!(!super::is_lnk("OpenCode.lnk.txt"));
        assert!(!super::is_lnk(""));
    }
}
