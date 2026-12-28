//! Slice 2：Win32 原生窗口真实边界枚举（极速抓屏路由）。
//!
//! 截屏覆层需要把框选区域吸附到应用真实渲染窗口边界。Electron 侧早先用
//! PowerShell `Add-Type` 冷编译枚举窗口，耗时 600~1500ms 只能传空数组 `[]`；
//! 这里改成纯 Win32 FFI（`user32` + `dwmapi`，零新 crate），毫秒级返回
//! 顶层窗口的真实渲染边界（`DWMWA_EXTENDED_FRAME_BOUNDS`，不含 Win10/11
//! 隐形阴影边框），坐标为物理像素，按真实 Z-order 从最前到最后排序。

use std::path::Path;

use serde_json::json;

use super::{query_param, Response};

/// `GET /api/tools/screenshot[/windows][?exclude_pid=<u32>][&exclude_hwnd=<hwnd1,hwnd2,...>]`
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
    Response::error("404 Not Found", "unknown screenshot action")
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
}
