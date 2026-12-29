use super::*;

use std::cell::RefCell;

use windows::core::{w, HSTRING, PCWSTR, Interface};
use windows::Win32::Foundation::{
    COLORREF, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, CreateSolidBrush, CreatePen, DeleteObject, DrawTextW, FillRect, GetDC,
    GetMonitorInfoW, GetStockObject, GetTextExtentPoint32W, LineTo, MonitorFromPoint,
    MoveToEx, ReleaseDC, SelectObject, SetBkMode, SetTextColor, UpdateWindow, DEFAULT_GUI_FONT,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowLongPtrW, GetWindowRect, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    GWL_EXSTYLE, HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, LWA_ALPHA,
    MA_NOACTIVATE, MINMAXINFO, MSG, SET_WINDOW_POS_FLAGS, SW_HIDE, SW_RESTORE,
    SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_ERASEBKGND, WM_EXITSIZEMOVE,
    WM_GETMINMAXINFO, WM_HOTKEY, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_DESTROY, WM_DRAWITEM, WM_MEASUREITEM, WM_SIZE, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2EnvironmentOptions, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
};
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
};

mod display;
mod menu;
mod messages;
mod webview;
mod window;

use display::*;
use menu::*;
use messages::*;
use webview::*;
use window::*;

/// 窗口线程内部错误：windows / webview2-com 两种错误源都收进来。
#[derive(Debug)]
enum HostError {
    Windows(windows::core::Error),
    WebView2(webview2_com::Error),
    Recv,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Windows(e) => write!(f, "{e}"),
            HostError::WebView2(e) => write!(f, "{e:?}"),
            HostError::Recv => write!(f, "WebView2 回调通道已关闭"),
        }
    }
}

impl From<windows::core::Error> for HostError {
    fn from(e: windows::core::Error) -> Self {
        HostError::Windows(e)
    }
}

impl From<webview2_com::Error> for HostError {
    fn from(e: webview2_com::Error) -> Self {
        HostError::WebView2(e)
    }
}

/// 窗口线程角色：显示窗（透明 Live2D）或独立控制台（`?mode=console`）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HostMode {
    Display,
    Console,
}

/// 线程代际守卫：线程退出时收尾，但**只收自己那一代**。
///
/// WebView2 崩过一次会重建窗口线程。旧线程（可能卡在消息泵里很久）退出时若照旧
/// `PET_HWND.store(0)`，就会把新窗口的句柄抹掉 —— 之后 `notify_window` 全打空、
/// 「打开控制台」也抬不起桌宠窗。这里靠 `PET_GEN` / `CONSOLE_GEN` 比对解决。
struct GenGuard {
    mode: HostMode,
    gen: usize,
}

impl GenGuard {
    fn new(mode: HostMode, gen: usize) -> Self {
        Self { mode, gen }
    }
}

impl Drop for GenGuard {
    fn drop(&mut self) {
        release_webview();
        // 广播游标跟着句柄走：这一代窗口没了，游标留着只会白白挡住新窗口的消息。
        CONTROLLER.with(|c| *c.borrow_mut() = None);
        UI.with(|ui| *ui.borrow_mut() = UiState::default());
        clear_state(self.mode, self.gen);
    }
}

/// 把「句柄 / 打开标志」清掉（仅当代际仍是自己时）。
pub(super) fn clear_state(mode: HostMode, gen: usize) {
    match mode {
        HostMode::Console => {
            if CONSOLE_GEN.load(Ordering::SeqCst) == gen {
                CONSOLE_OPEN.store(false, Ordering::SeqCst);
                CONSOLE_HWND.store(0, Ordering::SeqCst);
            }
        }
        HostMode::Display => {
            if PET_GEN.load(Ordering::SeqCst) == gen {
                PET_OPEN.store(false, Ordering::SeqCst);
                PET_HWND.store(0, Ordering::SeqCst);
            }
        }
    }
}

thread_local! {
    /// 窗口线程自己的 WebView2 状态（COM 接口都不是 Send，只能留在本线程）。
    static UI: RefCell<UiState> = RefCell::new(UiState::default());
}

#[derive(Default)]
struct UiState {
    webview: Option<ICoreWebView2>,
    environment: Option<ICoreWebView2Environment>,
    config: PetConfig,
    page_ready: bool,
    /// `ProcessFailed` 回调：WebView2 要求回调活得比订阅长，这里持有到窗口结束。
    process_failed: Option<
        webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2ProcessFailedEventHandler,
    >,
    /// 正在重建中（一次崩溃只重建一次，别堆队列）。
    rebuilding: bool,
}

fn dpi_scale(hwnd: HWND) -> f64 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f64 / 96.0
    }
}

/// 主屏工作区里挑一个默认位置：右下角（留 48px 边距），与常见桌宠位置一致。
fn default_rect(cfg: &PetConfig, scale: f64) -> (i32, i32, i32, i32) {
    let w = (cfg.win_w * scale).round() as i32;
    let h = (cfg.win_h * scale).round() as i32;
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let monitor = unsafe { MonitorFromPoint(windows::Win32::Foundation::POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let mut right = 1280;
    let mut bottom = 800;
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        right = info.rcWork.right;
        bottom = info.rcWork.bottom;
    }
    let x = (right - w - 48).max(0);
    let y = (bottom - h - 48).max(0);
    (x, y, w, h)
}

pub(super) fn run(mode: HostMode, gen: usize) -> Result<(), String> {
    // RAII：无论正常退出、`?` 提前返回还是 panic 展开，都把「这一代」的状态收干净
    // —— 且只在自己还是当前代时清（旧线程不能抹掉新窗口的句柄）。
    let _guard = GenGuard::new(mode, gen);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let root = exe_root();
    let cfg = load_config(&root);
    let scale = {
        // 建窗之前先按系统 DPI 估算尺寸（建完再用 GetDpiForWindow 精修）。
        #[cfg(windows)]
        {
            use windows::Win32::UI::HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
            unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
            let dpi = unsafe { GetDpiForSystem() };
            if dpi == 0 { 1.0 } else { dpi as f64 / 96.0 }
        }
    };
    let is_console = mode == HostMode::Console;
    // 控制台是独立窗：尺寸 / 位置都不跟桌宠配置走，也不落盘。
    let (x, y, w, h) = if is_console {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = unsafe {
            MonitorFromPoint(
                windows::Win32::Foundation::POINT { x: 0, y: 0 },
                MONITOR_DEFAULTTOPRIMARY,
            )
        };
        let mut right = 1280;
        let mut bottom = 800;
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            right = info.rcWork.right;
            bottom = info.rcWork.bottom;
        }
        let cw = (CONSOLE_WIN_W * scale).round() as i32;
        let ch = (CONSOLE_WIN_H * scale).round() as i32;
        (
            ((right - cw) / 2).max(0),
            ((bottom - ch) / 2).max(0),
            cw,
            ch,
        )
    } else {
        default_rect(&cfg, scale)
    };

    let instance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map(|m| HINSTANCE(m.0))
            .map_err(|e| format!("GetModuleHandleW 失败：{e}"))?
    };
    let class = w!("LunacPetWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: instance,
        lpszClassName: class,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            // 控制台：APPWINDOW（进任务栏 / Alt+Tab，被别的应用盖住后还能找回）
            //        + WINDOWEDGE 之外的可激活样式，输入框要能打字。
            // 显示窗：TOOLWINDOW（不进 Alt+Tab）+ TOPMOST + NOACTIVATE（点它不抢焦点）。
            if is_console {
                WS_EX_APPWINDOW
            } else {
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
            },
            class,
            if is_console { w!("Lunac 桌宠控制台") } else { w!("Lunac 桌宠") },
            WS_POPUP, // 先不显示，等页面加载完再 Show（避免白色闪一下）
            x,
            y,
            w,
            h,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW 失败：{e}"))?;

    if is_console {
        CONSOLE_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        CONSOLE_OPEN.store(true, Ordering::SeqCst);
    } else {
        PET_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        PET_OPEN.store(true, Ordering::SeqCst);
        // 启动即注册全局热键（CMD-055 Item 4）：窗口句柄一有就注册，
        // `WM_HOTKEY` 才会打进来。失败只是「热键按了没反应」，不影响窗口。
        let count = reload_hotkeys();
        crate::log::info(format!("[lunac-pet] 全局热键已注册 {count} 条"));
        // CMD-062 Item 1：事件驱动的主动反应调度（只在显示窗起，控制台不做）。
        start_proactive_worker();
    }
    UI.with(|ui| ui.borrow_mut().config = cfg.clone());

    // 透明：DWM 空 region（tao/wry 同款配方）。窗口本身不擦背景。
    // 控制台是不透明面板，不能套这个 —— 套了整个窗会变成镂空。
    if !is_console {
        unsafe {
            let region = CreateRectRgn(0, 0, -1, -1);
            let bb = DWM_BLURBEHIND {
                dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
                fEnable: true.into(),
                hRgnBlur: region,
                fTransitionOnMaximized: false.into(),
            };
            let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
            // P0-1：`CreateRectRgn` 是调用方拥有的 GDI 句柄，DWM 只用不改，
            // 不删就是每开一次桌宠泄漏一个 region。
            let _ = DeleteObject(region.into());
        }
    }

    // P0-1：WebView2 起不来时把已经建好的窗口与「已打开」标志一起回滚 ——
    // 否则宿主状态说「桌宠开着」，实际是一块空窗（再点「显示」也不会重建）。
    if let Err(e) = install_webview(
        hwnd,
        if is_console { CONSOLE_PAGE_URL } else { HOST_PAGE_URL },
    ) {
        let _ = unsafe { DestroyWindow(hwnd) };
        clear_state(mode, gen);
        return Err(format!("WebView2 初始化失败：{e}"));
    }

    if is_console {
        // **控制台的 `/fs/<hex>` 白名单也读本线程的 `UI.config`**：这里必须先把盘上
        // 那份灌进去，否则控制台里的模型预览图 / 头像全 403（页面换了模型也一样）。
        UI.with(|ui| ui.borrow_mut().config = load_config(&exe_root()));
        // 控制台只要位置与尺寸，不套显示窗那套（穿透 / 置顶 / 显隐会互相打架）。
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                w,
                h,
                SET_WINDOW_POS_FLAGS(0x0004 | 0x0010), // SWP_NOZORDER | SWP_NOACTIVATE
            )
        };
        resize_webview(hwnd);
        // 建完就抬到最前：静默创建会被 Windows 塞到最底下，用户会以为「没打开」。
        crate::log::info("[lunac-pet] 控制台窗口创建完成，抬到前台");
        raise_foreground(hwnd);
        // 让控制台立刻拿到当前状态（模型 / 动作 / 热键 / 语音 / 人格 / 记忆）。
        request_console_state();
    } else {
        // 初次套用（位置 / 尺寸 / 置顶 / 穿透 / 显隐）。
        apply_config(hwnd, cfg.clone());

        if cfg.visible {
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            let _ = unsafe { UpdateWindow(hwnd) };
        }
        push_event(json!({ "type": "ready" }));
    }

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        match ret {
            -1 | 0 => break,
            _ => {
                let _ = unsafe { TranslateMessage(&msg) };
                unsafe { DispatchMessageW(&msg) };
            }
        }
    }
    // 收尾在 `GenGuard::drop` 里（面板退出 / `?` 提前返回 / panic 三种情况都覆盖）。
    Ok(())
}

/// 控制台刚起来时先把「当前状态」推一遍（页面 `console-ready` 之外的双保险：
/// 页面脚本若因某种原因没发出握手，控制台也不会空着）。
fn request_console_state() {
    post_console(builtin_console_state());
    // 模型元数据是显示窗给的：缓存里有就一起回填（调试页滑条 / 表情按钮）。
    post_console(json!({ "type": "model-meta", "meta": cached_model_meta() }));
    // 「更换形象」在控制台还没开时就点下了：这里补投那一次焦点请求。
    if CONSOLE_FOCUS_MODEL.swap(false, Ordering::SeqCst) {
        post_console(json!({ "type": "focus-model" }));
    }
}

/// 把一条消息直接投给控制台窗的 WebView（window 线程内调用）。
fn post_console(value: Value) {
    push_broadcast(true, value);
}
