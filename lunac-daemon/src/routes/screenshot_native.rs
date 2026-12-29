//! Slice 2 / Slice 3：Win32 原生窗口边界枚举 + 原生 `BitBlt` 抓屏。
//!
//! 截屏覆层需要把框选区域吸附到应用真实渲染窗口边界。Electron 侧早先用
//! PowerShell `Add-Type` 冷编译枚举窗口，耗时 600~1500ms 只能传空数组 `[]`；
//! 这里改成纯 Win32 FFI（`user32` + `dwmapi`，零新 crate），毫秒级返回
//! 顶层窗口的真实渲染边界（`DWMWA_EXTENDED_FRAME_BOUNDS`，不含 Win10/11
//! 隐形阴影边框），坐标为物理像素，按真实 Z-order 从最前到最后排序。
//!
//! Slice 3 再加一条 `GET /api/tools/screenshot/capture`：`GetDC(0)` →
//! `CreateDIBSection` → `BitBlt(SRCCOPY | CAPTUREBLT)` 直接把单显示器画面拷进
//! 32-bit top-down DIB，拼成标准无压缩 BMP 字节流返回（零 PNG/JPEG 编码开销）。

use std::path::Path;

use serde_json::json;

use super::{query_param, Response};

/// BMP 文件头定长：14 字节 `BITMAPFILEHEADER` + 40 字节 `BITMAPINFOHEADER`。
#[cfg(any(windows, test))]
const BMP_HEADER_BYTES: usize = 54;
/// 单边像素上限：坏查询参数（或极端虚拟桌面）不会让一次抓屏分配几 GB 内存。
const MAX_CAPTURE_SIDE: i32 = 16_384;

/// `GET /api/tools/screenshot[/windows][?exclude_pid=<u32>][&exclude_hwnd=<hwnd1,hwnd2,...>]`
/// `GET /api/tools/screenshot/capture[?x=<i32>&y=<i32>&w=<i32>&h=<i32>]`
pub fn dispatch(_root: &Path, method: &str, rest: &str, target: &str, _body: &[u8]) -> Response {
    let action = rest.trim_matches('/');
    if method == "GET" && (action.is_empty() || action == "windows") {
        // 主进程传入自身 PID 可跳过 Lunac 自己的透明覆层窗；0 表示不跳过。
        let exclude_pid = query_param(target, "exclude_pid")
            .and_then(|value| value.trim().parse::<u32>().ok())
            .unwrap_or(0);
        // Slice A2：按 HWND 精准排除（十进制无符号整数列表）。主进程只传截屏覆层窗
        // 与预览浮窗的 HWND，不再用 exclude_pid 误杀同进程的效率工具箱 / 设置窗等。
        let exclude_hwnds = parse_exclude_hwnds(query_param(target, "exclude_hwnd").as_deref());
        return Response::ok(json!({
            "ok": true,
            "windows": enumerate_windows(exclude_pid, &exclude_hwnds),
        }));
    }
    if method == "GET" && action == "capture" {
        // Slice 3：显式传了 w/h（>0）就抓那块物理像素区域，否则由 Win32 侧按
        // 光标所在显示器的 `rcMonitor` 自动取整屏。
        let rect = parse_capture_rect(
            query_param(target, "x").as_deref(),
            query_param(target, "y").as_deref(),
            query_param(target, "w").as_deref(),
            query_param(target, "h").as_deref(),
        );
        return capture_route(rect);
    }
    Response::error("404 Not Found", "unknown screenshot action")
}

/// 解析单个 `i32` 查询参数：缺失 / 非法一律按 0 处理（坏参数不该让整次抓屏失败）。
fn parse_i32_param(raw: Option<&str>) -> i32 {
    raw.map(str::trim)
        .and_then(|text| text.parse::<i32>().ok())
        .unwrap_or(0)
}

/// 解析 `?x=&y=&w=&h=`：只有宽高同时 `> 0` 才算「显式指定区域」，否则返回
/// `None`（交给 Win32 侧取光标所在显示器的物理边界）。
fn parse_capture_rect(
    x: Option<&str>,
    y: Option<&str>,
    w: Option<&str>,
    h: Option<&str>,
) -> Option<(i32, i32, i32, i32)> {
    let width = parse_i32_param(w);
    let height = parse_i32_param(h);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((
        parse_i32_param(x),
        parse_i32_param(y),
        width.min(MAX_CAPTURE_SIDE),
        height.min(MAX_CAPTURE_SIDE),
    ))
}

/// `GET /api/tools/screenshot/capture` 的响应：成功直接回 `image/bmp` 字节流。
#[cfg(windows)]
fn capture_route(rect: Option<(i32, i32, i32, i32)>) -> Response {
    match capture_bmp(rect) {
        Ok(bmp) => Response::bytes("200 OK", "image/bmp", bmp),
        Err(message) => Response::error("500 Internal Server Error", message),
    }
}

#[cfg(not(windows))]
fn capture_route(_rect: Option<(i32, i32, i32, i32)>) -> Response {
    Response::error("501 Not Implemented", "native capture requires windows")
}

/// `rect = None` → 光标所在显示器的物理边界；`Some` → 指定物理像素区域。
#[cfg(windows)]
fn capture_bmp(rect: Option<(i32, i32, i32, i32)>) -> Result<Vec<u8>, String> {
    imp::capture_bmp(rect)
}

/// BMP 每行像素的字节步长（Windows BMP 要求每行 4 字节对齐）。
#[cfg(any(windows, test))]
fn bmp_row_stride(width: i32, bits_per_pixel: i32) -> usize {
    let bits = width.max(0) as usize * bits_per_pixel.max(0) as usize;
    bits.div_ceil(32) * 4
}

/// 把 **top-down** 的 32-bit BGRA 像素拼成标准无压缩 BMP 字节流（54 字节头 +
/// 像素数据，零编码开销）。`biHeight` 写负值表示 top-down，与 `CreateDIBSection`
/// 的行序一致，省掉一次整屏翻转拷贝。
#[cfg(any(windows, test))]
fn build_bmp(width: i32, height: i32, pixels: &[u8]) -> Result<Vec<u8>, String> {
    if width <= 0 || height <= 0 {
        return Err(format!("invalid bitmap size {width}x{height}"));
    }
    let stride = bmp_row_stride(width, 32);
    let pixel_bytes = stride
        .checked_mul(height as usize)
        .ok_or_else(|| "bitmap too large".to_string())?;
    if pixels.len() < pixel_bytes {
        return Err(format!(
            "pixel buffer too small: need {pixel_bytes}, got {}",
            pixels.len()
        ));
    }
    let file_len = BMP_HEADER_BYTES
        .checked_add(pixel_bytes)
        .filter(|len| *len <= u32::MAX as usize)
        .ok_or_else(|| "bitmap too large".to_string())?;
    let mut out = Vec::with_capacity(file_len);
    // BITMAPFILEHEADER（14 字节）。
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_len as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // bfReserved1 + bfReserved2
    out.extend_from_slice(&(BMP_HEADER_BYTES as u32).to_le_bytes()); // bfOffBits
    // BITMAPINFOHEADER（40 字节）。
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&(-height).to_le_bytes()); // top-down
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    out.extend_from_slice(&pixels[..pixel_bytes]);
    Ok(out)
}

/// 解析 `exclude_hwnd=123,456`：空白项与非十进制项一律忽略（客户端不该因为
/// 一个坏数字让整条枚举失败）。
fn parse_exclude_hwnds(raw: Option<&str>) -> Vec<isize> {
    let mut handles = Vec::new();
    for part in raw.unwrap_or("").split(',') {
        let text = part.trim();
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        if let Ok(value) = text.parse::<usize>() {
            if let Ok(hwnd) = isize::try_from(value) {
                handles.push(hwnd);
            }
        }
    }
    handles
}

#[cfg(windows)]
fn enumerate_windows(exclude_pid: u32, exclude_hwnds: &[isize]) -> Vec<serde_json::Value> {
    imp::enumerate(exclude_pid, exclude_hwnds)
}

#[cfg(not(windows))]
fn enumerate_windows(_exclude_pid: u32, _exclude_hwnds: &[isize]) -> Vec<serde_json::Value> {
    Vec::new()
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::Once;

    use serde_json::{json, Value};

    /// `DWMWA_CLOAKED`：被 DWM 隐形（其它虚拟桌面 / 不可见 UWP 宿主）。
    const DWMWA_CLOAKED: u32 = 14;
    /// `DWMWA_EXTENDED_FRAME_BOUNDS`：去掉 Win10/11 隐形阴影的真实渲染边界。
    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    /// 单次枚举的窗口上限，防止极端桌面下无界增长。
    const MAX_WINDOWS: usize = 256;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[allow(non_snake_case)]
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn GetWindowRect(hwnd: isize, out: *mut Rect) -> i32;
        fn GetWindowTextW(hwnd: isize, buffer: *mut u16, max: i32) -> i32;
        fn GetClassNameW(hwnd: isize, buffer: *mut u16, max: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }

    #[allow(non_snake_case)]
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmGetWindowAttribute(hwnd: isize, attribute: u32, out: *mut c_void, size: u32) -> i32;
    }

    struct EnumState {
        exclude_pid: u32,
        /// Slice A2：按 HWND 精准排除的窗口（覆层窗 / 预览浮窗）。
        exclude_hwnds: Vec<isize>,
        windows: Vec<Value>,
    }

    pub(super) fn enumerate(exclude_pid: u32, exclude_hwnds: &[isize]) -> Vec<Value> {
        let mut state = EnumState {
            exclude_pid,
            exclude_hwnds: exclude_hwnds.to_vec(),
            windows: Vec::new(),
        };
        // EnumWindows 按真实 Z-order 从最前窗口回调到最后窗口。
        unsafe {
            EnumWindows(enum_proc, &mut state as *mut EnumState as isize);
        }
        state.windows
    }

    unsafe extern "system" fn enum_proc(hwnd: isize, lparam: isize) -> i32 {
        if hwnd == 0 || lparam == 0 {
            return 1;
        }
        let state = &mut *(lparam as *mut EnumState);
        if state.windows.len() >= MAX_WINDOWS {
            return 0;
        }
        if let Some(entry) = inspect_window(hwnd, state.exclude_pid, &state.exclude_hwnds) {
            state.windows.push(entry);
        }
        // 返回 1 继续枚举下一个窗口。
        1
    }

    unsafe fn inspect_window(hwnd: isize, exclude_pid: u32, exclude_hwnds: &[isize]) -> Option<Value> {
        // 0. Slice A2：调用方点名的窗口（截屏覆层 / 预览浮窗）直接跳过。
        if exclude_hwnds.contains(&hwnd) {
            return None;
        }
        // 1. 只保留可见且非最小化的顶层窗口。
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return None;
        }
        // 2. DWM 隐形窗口（后台 UWP / 其它虚拟桌面）。
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            4,
        ) == 0
            && cloaked != 0
        {
            return None;
        }
        // 3. 无标题工具窗、穿透透明覆盖层（Lunac 自身的覆层也走这条）。
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let title = window_title(hwnd);
        if ex_style & WS_EX_TOOLWINDOW != 0 && title.is_empty() {
            return None;
        }
        if ex_style & WS_EX_LAYERED != 0 && ex_style & WS_EX_TRANSPARENT != 0 {
            return None;
        }
        // 4. 桌面宿主：Progman / WorkerW / 任务栏。
        let class = class_name(hwnd);
        if class == "Progman" || class == "WorkerW" || class == "Shell_TrayWnd" {
            return None;
        }
        // 5. 调用方自身进程（Lunac 主进程的透明覆层窗）。
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if exclude_pid > 0 && pid == exclude_pid {
            return None;
        }
        // 6. 真实渲染边界：优先 DWM 扩展边框，失败回退 GetWindowRect。
        let mut rect = Rect::default();
        let framed = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut Rect as *mut c_void,
            16,
        ) == 0;
        if !framed && GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        // 7. 跳过微小幽灵窗口。
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 40 || h < 40 {
            return None;
        }
        // 8. UWP 全屏透明空壳（CoreWindow 且无标题）不是可吸附的应用窗口。
        if class == "Windows.UI.Core.CoreWindow" && title.is_empty() {
            return None;
        }
        Some(json!({
            "x": rect.left,
            "y": rect.top,
            "w": w,
            "h": h,
            "title": title,
            "pid": pid,
        }))
    }

    unsafe fn window_title(hwnd: isize) -> String {
        let mut buffer = [0u16; 512];
        let len = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if len <= 0 {
            return String::new();
        }
        let len = (len as usize).min(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    }

    unsafe fn class_name(hwnd: isize) -> String {
        let mut buffer = [0u16; 256];
        let len = GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if len <= 0 {
            return String::new();
        }
        let len = (len as usize).min(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    }

    // --- Slice 3：原生 BitBlt 单显示器抓屏 -----------------------------------------

    /// `MONITOR_DEFAULTTONEAREST`：离给定点最近的显示器。
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    /// `SRCCOPY | CAPTUREBLT`：连同分层窗口（半透明浮层）一起拷进来。
    const BITBLT_ROP: u32 = 0x00CC_0020 | 0x4000_0000;
    /// `DIB_RGB_COLORS`。
    const DIB_RGB_COLORS: u32 = 0;
    /// `BI_RGB`：无压缩。
    const BI_RGB: u32 = 0;
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`：值为 `-4` 的伪句柄。
    const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

    /// 进程级 DPI 感知只尝试设置一次（`Once` 幂等）。
    static DPI_AWARENESS_ONCE: Once = Once::new();

    #[allow(non_snake_case)]
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(module: *const u16) -> isize;
        fn GetProcAddress(module: isize, name: *const u8) -> isize;
    }

    /// 补充点 #7 · Per-Monitor DPI Aware v2。
    ///
    /// 进程默认是 DPI Unaware：在 150% / 200% 缩放的屏幕上 `GetDC(0)` + `BitBlt`
    /// 只能拿到被系统虚拟化过的小尺寸位图，铺到全屏覆层上再放大就发糊。这里在
    /// 第一次抓屏前把进程切到 Per-Monitor v2，`BitBlt` 直接拿真实物理像素。
    ///
    /// 走 `GetProcAddress` 动态取符号而不是静态 `extern`：`SetProcessDpiAwarenessContext`
    /// 是 Win10 1703 才有的导出，静态链接会让旧系统上 daemon 整个加载失败。
    /// 取不到符号 / 调用失败（宿主已经设过 DPI 感知等）一律忽略返回值。
    fn ensure_dpi_aware() {
        DPI_AWARENESS_ONCE.call_once(|| unsafe {
            let mut module: Vec<u16> = "user32.dll".encode_utf16().collect();
            module.push(0);
            let user32 = GetModuleHandleW(module.as_ptr());
            if user32 == 0 {
                return;
            }
            let proc = GetProcAddress(user32, b"SetProcessDpiAwarenessContext\0".as_ptr());
            if proc == 0 {
                return;
            }
            let set_context: unsafe extern "system" fn(isize) -> i32 = std::mem::transmute(proc);
            let _ = set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        });
    }

    // FFI 布局体：字段只写不读（交给 Win32），显式关掉 dead_code 提示。
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    #[allow(dead_code)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    #[allow(dead_code)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    #[allow(dead_code)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels_per_meter: i32,
        y_pels_per_meter: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    #[allow(dead_code)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 3],
    }

    #[allow(non_snake_case)]
    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
        fn GetCursorPos(out: *mut Point) -> i32;
        fn MonitorFromPoint(pt: Point, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, out: *mut MonitorInfo) -> i32;
    }

    #[allow(non_snake_case)]
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn CreateDIBSection(
            hdc: isize,
            bmi: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: isize,
            offset: u32,
        ) -> isize;
        fn SelectObject(hdc: isize, object: isize) -> isize;
        fn BitBlt(
            hdc: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: isize,
            src_x: i32,
            src_y: i32,
            rop: u32,
        ) -> i32;
        fn DeleteObject(object: isize) -> i32;
        fn DeleteDC(hdc: isize) -> i32;
    }

    /// GDI 句柄的 RAII 守卫：无论成功、失败还是提前 return，都保证
    /// `SelectObject` 还原 → `DeleteObject` → `DeleteDC` → `ReleaseDC`，绝不漏句柄。
    struct GdiGuard {
        hdc_screen: isize,
        hdc_mem: isize,
        hbitmap: isize,
        hprev: isize,
    }

    impl Drop for GdiGuard {
        fn drop(&mut self) {
            unsafe {
                if self.hdc_mem != 0 && self.hprev != 0 {
                    SelectObject(self.hdc_mem, self.hprev);
                }
                if self.hbitmap != 0 {
                    DeleteObject(self.hbitmap);
                }
                if self.hdc_mem != 0 {
                    DeleteDC(self.hdc_mem);
                }
                if self.hdc_screen != 0 {
                    ReleaseDC(0, self.hdc_screen);
                }
            }
        }
    }

    /// 光标所在显示器的物理像素边界（`rcMonitor`）。
    unsafe fn cursor_monitor_bounds() -> Result<(i32, i32, i32, i32), String> {
        let mut point = Point::default();
        if GetCursorPos(&mut point as *mut Point) == 0 {
            return Err("GetCursorPos failed".to_string());
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        if monitor == 0 {
            return Err("MonitorFromPoint failed".to_string());
        }
        let mut info = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            ..MonitorInfo::default()
        };
        if GetMonitorInfoW(monitor, &mut info as *mut MonitorInfo) == 0 {
            return Err("GetMonitorInfoW failed".to_string());
        }
        let rc = info.rc_monitor;
        Ok((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
    }

    /// `GetDC(0)` → `CreateDIBSection(32-bit top-down)` → `BitBlt(SRCCOPY | CAPTUREBLT)`
    /// → 标准无压缩 BMP 字节流。整条链路零 PNG/JPEG 编码。
    pub(super) fn capture_bmp(rect: Option<(i32, i32, i32, i32)>) -> Result<Vec<u8>, String> {
        // 抓屏前先确保进程是 Per-Monitor DPI Aware v2，否则高缩放屏上抓到的是
        // 虚拟化后的低分辨率画面。
        ensure_dpi_aware();
        unsafe {
            let (x, y, w, h) = match rect {
                Some(bounds) => bounds,
                None => cursor_monitor_bounds()?,
            };
            if w <= 0 || h <= 0 {
                return Err(format!("invalid capture rect {w}x{h}"));
            }
            // 先起守卫：后面任何一步失败都会自动释放已经拿到的句柄。
            let mut guard = GdiGuard {
                hdc_screen: 0,
                hdc_mem: 0,
                hbitmap: 0,
                hprev: 0,
            };
            guard.hdc_screen = GetDC(0);
            if guard.hdc_screen == 0 {
                return Err("GetDC(0) returned null".to_string());
            }
            guard.hdc_mem = CreateCompatibleDC(guard.hdc_screen);
            if guard.hdc_mem == 0 {
                return Err("CreateCompatibleDC failed".to_string());
            }
            let bmi = BitmapInfo {
                header: BitmapInfoHeader {
                    size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    width: w,
                    // 负高度 = top-down DIB：行序与屏幕一致，BMP 里直接用，不用翻转。
                    height: -h,
                    planes: 1,
                    bit_count: 32,
                    compression: BI_RGB,
                    size_image: 0,
                    x_pels_per_meter: 0,
                    y_pels_per_meter: 0,
                    clr_used: 0,
                    clr_important: 0,
                },
                colors: [0; 3],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            guard.hbitmap =
                CreateDIBSection(guard.hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
            if guard.hbitmap == 0 || bits.is_null() {
                return Err("CreateDIBSection failed".to_string());
            }
            let prev = SelectObject(guard.hdc_mem, guard.hbitmap);
            if prev == 0 || prev == -1 {
                return Err("SelectObject failed".to_string());
            }
            guard.hprev = prev;
            if BitBlt(
                guard.hdc_mem,
                0,
                0,
                w,
                h,
                guard.hdc_screen,
                x,
                y,
                BITBLT_ROP,
            ) == 0
            {
                return Err("BitBlt failed".to_string());
            }
            let stride = super::bmp_row_stride(w, 32);
            let len = stride
                .checked_mul(h as usize)
                .ok_or_else(|| "bitmap too large".to_string())?;
            // bits 由 CreateDIBSection 分配、寿命跟 hbitmap 一致：先拷成 BMP 再让守卫释放。
            let pixels = std::slice::from_raw_parts(bits as *const u8, len);
            let bmp = super::build_bmp(w, h, pixels)?;
            drop(guard);
            Ok(bmp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_route_returns_ok_envelope() {
        let response = dispatch(Path::new("."), "GET", "windows", "/api/tools/screenshot/windows", b"");
        assert_eq!(response.status, "200 OK");
        assert_eq!(response.content_type, "application/json");
        assert!(response.body.contains("\"ok\":true"));
        assert!(response.body.contains("\"windows\":["));
    }

    #[test]
    fn bare_screenshot_route_accepts_exclude_pid() {
        let response = dispatch(
            Path::new("."),
            "GET",
            "",
            "/api/tools/screenshot?exclude_pid=0",
            b"",
        );
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("\"ok\":true"));
        assert!(response.body.contains("\"windows\":["));
    }

    #[test]
    fn windows_route_accepts_exclude_hwnd_list() {
        let response = dispatch(
            Path::new("."),
            "GET",
            "windows",
            "/api/tools/screenshot/windows?exclude_hwnd=123,456",
            b"",
        );
        assert_eq!(response.status, "200 OK");
        assert_eq!(response.content_type, "application/json");
        assert!(response.body.contains("\"ok\":true"));
        assert!(response.body.contains("\"windows\":["));
        // 解析：合法十进制项保留，空白与非法项丢弃。
        assert_eq!(parse_exclude_hwnds(Some("123,456")), vec![123, 456]);
        assert_eq!(parse_exclude_hwnds(Some(" 123 , ,abc,-9,0x10")), vec![123]);
        assert_eq!(parse_exclude_hwnds(None), Vec::<isize>::new());
    }

    /// Slice 3：从字节流里按小端读一个 u32（只给单测断言文件头用）。
    fn le_u32(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    fn le_u16(bytes: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([bytes[at], bytes[at + 1]])
    }

    #[test]
    fn bmp_row_stride_is_four_byte_aligned() {
        // 32bpp：天然 4 字节对齐。
        assert_eq!(bmp_row_stride(1, 32), 4);
        assert_eq!(bmp_row_stride(3, 32), 12);
        assert_eq!(bmp_row_stride(0, 32), 0);
        // 24bpp：每行补齐到 4 的倍数（5px → 15 → 16）。
        assert_eq!(bmp_row_stride(1, 24), 4);
        assert_eq!(bmp_row_stride(3, 24), 12);
        assert_eq!(bmp_row_stride(5, 24), 16);
        for width in 0..64 {
            assert_eq!(bmp_row_stride(width, 24) % 4, 0);
            assert_eq!(bmp_row_stride(width, 32) % 4, 0);
        }
    }

    #[test]
    fn build_bmp_writes_standard_file_and_info_headers() {
        let width = 3;
        let height = 2;
        let pixels: Vec<u8> = (0..(width as usize * height as usize * 4))
            .map(|index| (index % 251) as u8)
            .collect();
        let bmp = build_bmp(width, height, &pixels).expect("bmp");
        assert_eq!(bmp.len(), BMP_HEADER_BYTES + pixels.len());
        // BITMAPFILEHEADER。
        assert_eq!(&bmp[0..2], &b"BM"[..]);
        assert_eq!(le_u32(&bmp, 2) as usize, bmp.len());
        assert_eq!(le_u32(&bmp, 6), 0);
        assert_eq!(le_u32(&bmp, 10) as usize, BMP_HEADER_BYTES);
        // BITMAPINFOHEADER。
        assert_eq!(le_u32(&bmp, 14), 40);
        assert_eq!(le_u32(&bmp, 18) as i32, width);
        // top-down：biHeight 取负，绝对值等于高度。
        assert_eq!(le_u32(&bmp, 22) as i32, -height);
        assert_eq!(le_u16(&bmp, 26), 1);
        assert_eq!(le_u16(&bmp, 28), 32);
        assert_eq!(le_u32(&bmp, 30), 0); // BI_RGB
        assert_eq!(le_u32(&bmp, 34) as usize, pixels.len());
        // 像素数据紧跟在 54 字节头后面，且逐字节一致。
        assert_eq!(&bmp[BMP_HEADER_BYTES..], &pixels[..]);
    }

    #[test]
    fn build_bmp_rejects_bad_sizes() {
        assert!(build_bmp(0, 4, &[]).is_err());
        assert!(build_bmp(4, 0, &[]).is_err());
        assert!(build_bmp(-2, 2, &[]).is_err());
        // 像素缓冲不够一整张图。
        assert!(build_bmp(2, 2, &[0u8; 4]).is_err());
    }

    #[test]
    fn capture_rect_query_parsing() {
        assert_eq!(
            parse_capture_rect(Some("10"), Some("-20"), Some("640"), Some("480")),
            Some((10, -20, 640, 480))
        );
        // 缺 w/h 或非正数 → None（自动取光标所在显示器的物理边界）。
        assert_eq!(parse_capture_rect(None, None, None, None), None);
        assert_eq!(parse_capture_rect(Some("1"), Some("2"), Some("0"), Some("480")), None);
        assert_eq!(parse_capture_rect(Some("1"), Some("2"), Some("640"), Some("-1")), None);
        assert_eq!(parse_capture_rect(Some("1"), Some("2"), Some("abc"), None), None);
        // x/y 缺失或非法按 0 处理，不让整次抓屏失败。
        assert_eq!(parse_capture_rect(None, Some("oops"), Some("640"), Some("480")), Some((0, 0, 640, 480)));
        // 单边像素夹到上限。
        assert_eq!(
            parse_capture_rect(Some("0"), Some("0"), Some("999999"), Some("999999")),
            Some((0, 0, MAX_CAPTURE_SIDE, MAX_CAPTURE_SIDE))
        );
    }

    #[test]
    fn capture_route_is_dispatched_and_never_404() {
        // 小区域探测：任何平台都不会 404；非 Windows 一律 501。
        let response = dispatch(
            Path::new("."),
            "GET",
            "capture",
            "/api/tools/screenshot/capture?x=0&y=0&w=8&h=8",
            b"",
        );
        assert_ne!(response.status, "404 Not Found");
        #[cfg(not(windows))]
        {
            assert_eq!(response.status, "501 Not Implemented");
            assert!(response.body.contains("native capture requires windows"));
        }
        #[cfg(windows)]
        if response.status == "200 OK" {
            assert_eq!(response.content_type, "image/bmp");
            let bytes = response.binary.expect("binary body");
            assert_eq!(&bytes[0..2], &b"BM"[..]);
            assert!(bytes.len() > BMP_HEADER_BYTES);
        }
    }
}
