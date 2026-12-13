//! Option A: standalone Rust + WebView2 installer window (640x460, frameless).
//!
//! The window only renders the embedded HTML wizard and forwards messages. All
//! filesystem work is delegated to `lunac_installer` (see `lib.rs`).

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("installer-v3 is a Windows-only installer");
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread;

    use lunac_installer::{
        acceptance_mode, detect_mode, discovery_candidates, ensure_layout, has_embedded_zip,
        install_payload, migrate_legacy, pick_install, preserved_data, uninstall_script,
        write_pending_install, write_preferences, ExtensionChoice, InstallMode, Preferences,
        PRODUCT_NAME, PRODUCT_VERSION, UPSTREAM_EXTENSIONS,
    };
    use serde_json::{json, Value};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2Controller,
        ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler, ICoreWebView2Environment,
    };
    use webview2_com::{
        CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, WebMessageReceivedEventHandler,
    };
    use windows::core::{Interface, HSTRING, PCSTR, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        COLORREF, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE,
        REG_SZ,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Programs, FileOpenDialog, IFileOpenDialog, IShellItem,
        IShellLinkW, SHCreateItemFromParsingName, SHGetKnownFolderPath, ShellLink,
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, KF_FLAG_DEFAULT,
        SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetMessageW, GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
        SendMessageW, SetTimer, ShowWindow, TranslateMessage, HTCAPTION, IDC_ARROW, MSG,
        SM_CXSCREEN, SM_CYSCREEN, SW_MINIMIZE, SW_SHOW, WM_APP, WM_CLOSE, WM_DESTROY,
        WM_NCLBUTTONDOWN, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_POPUP,
    };

    const HTML: &str = include_str!("ui/index.html");
    /// WebView2Loader.dll baked into the installer by build.rs. It is written to
    /// %TEMP% at runtime and loaded with LoadLibraryW, so the executable has no
    /// PE import for it and works when moved away from any companion DLL.
    const WEBVIEW2_LOADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/WebView2Loader.dll"));
    const WEBVIEW2_LOADER_DIR: &str = "lunac-installer-v3";
    const WINDOW_WIDTH: i32 = 640;
    const WINDOW_HEIGHT: i32 = 460;
    const WINDOW_CLASS: &str = "LunacInstallerV3";
    /// `CREATE_NO_WINDOW`: keeps every helper process from flashing a console.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// Uninstall key written by this installer (per-user install).
    const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac";

    thread_local! {
        static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    }

    /// Guards `drain_events` against re-entrancy: WebView2/COM can pump the
    /// Win32 message queue while a post is in flight, which would otherwise
    /// nest `drain_events` and panic on the `HOST` `RefCell`.
    static DRAINING: AtomicBool = AtomicBool::new(false);

    enum HostEvent {
        Message(Value),
        Progress {
            step: usize,
            status: &'static str,
            message: String,
        },
        Done {
            ok: bool,
            error: String,
            launch: String,
        },
    }

    struct Host {
        hwnd: HWND,
        webview: ICoreWebView2,
        controller: ICoreWebView2Controller,
        tx: Sender<HostEvent>,
        rx: Receiver<HostEvent>,
        root: PathBuf,
        /// `Some(path)` when `root` is locked onto a discovered installation.
        locked_root: Option<PathBuf>,
        payload: Option<PathBuf>,
        installing: bool,
        launch: String,
    }

    impl Host {
        fn state_message(&self) -> Value {
            let mode = detect_mode(&self.root);
            let preserved = preserved_data(&self.root);
            json!({
                "type": "state",
                "product": PRODUCT_NAME,
                "version": PRODUCT_VERSION,
                "root": self.root.display().to_string(),
                "locked": self.locked_root.is_some(),
                "lockedRoot": self
                    .locked_root
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                "mode": match mode { InstallMode::Fresh => "fresh", InstallMode::Upgrade => "upgrade" },
                "modeLabel": mode.label(),
                "preserved": preserved.labels(),
                "freeBytes": free_space_bytes(&self.root),
                "extensions": UPSTREAM_EXTENSIONS.iter().map(extension_json).collect::<Vec<_>>(),
                "defaults": {
                    "hotkey": "Alt+Space",
                    "mascot": "cat",
                    "search": "google",
                    "desktopShortcut": true,
                    "startMenuShortcut": true,
                    "autoStart": false,
                    "keepUserData": true,
                },
            })
        }
    }

    /// Post a message to the WebView without touching `HOST`. The caller must
    /// have already dropped every `RefCell` borrow: COM may re-enter
    /// `window_proc` synchronously.
    fn post_to(webview: &ICoreWebView2, value: &Value) {
        let text = HSTRING::from(value.to_string());
        let _ = unsafe { webview.PostWebMessageAsJson(&text) };
    }

    fn extension_json(choice: &ExtensionChoice) -> Value {
        json!({
            "id": choice.id,
            "name": choice.name,
            "description": choice.description,
        })
    }

    pub fn run() -> Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let hinstance = unsafe {
            GetModuleHandleW(None).map_err(|error| format!("GetModuleHandleW: {error}"))?
        };
        let cursor = unsafe {
            LoadCursorW(None, IDC_ARROW).map_err(|error| format!("LoadCursorW: {error}"))?
        };
        let brush = unsafe { Gdi::CreateSolidBrush(COLORREF(0x001b1816)) };
        let class_name = HSTRING::from(WINDOW_CLASS);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hCursor: cursor,
            hbrBackground: brush,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&class);
        }
        let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let x = ((width - WINDOW_WIDTH) / 2).max(0);
        let y = ((height - WINDOW_HEIGHT) / 2).max(0);
        let title = HSTRING::from("Lunac Installer");
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP | WS_CLIPCHILDREN | WS_MINIMIZEBOX,
                x,
                y,
                WINDOW_WIDTH,
                WINDOW_HEIGHT,
                None,
                None,
                Some(HINSTANCE(hinstance.0)),
                None,
            )
            .map_err(|error| format!("CreateWindowExW: {error}"))?
        };

        let controller = create_controller(hwnd)?;
        let webview = unsafe { controller.CoreWebView2() }
            .map_err(|error| format!("CoreWebView2: {error}"))?;
        resize_webview(hwnd, &controller);
        unsafe {
            controller.SetIsVisible(true).ok();
            if let Ok(settings) = webview.Settings() {
                let _ = settings.SetAreDefaultContextMenusEnabled(false);
                let _ = settings.SetAreDevToolsEnabled(false);
                let _ = settings.SetIsStatusBarEnabled(false);
            }
            let _ = webview.NavigateToString(&HSTRING::from(HTML));
        }

        let (tx, rx) = mpsc::channel();
        // An existing Lunac installation wins over the hardcoded default: the
        // wizard then opens on "覆盖更新" with the location locked.
        let existing = discover_existing_install();
        let root = existing.clone().unwrap_or_else(default_root);
        HOST.with(|cell| {
            *cell.borrow_mut() = Some(Host {
                hwnd,
                webview: webview.clone(),
                controller,
                tx: tx.clone(),
                rx,
                root,
                locked_root: existing,
                payload: resolve_payload(),
                installing: false,
                launch: String::new(),
            });
        });

        {
            let tx = tx.clone();
            let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    let mut raw = PWSTR::null();
                    if unsafe { args.WebMessageAsJson(&mut raw) }.is_ok() {
                        let text = CoTaskMemPWSTR::from(raw).to_string();
                        if let Ok(value) = serde_json::from_str::<Value>(&text) {
                            let _ = tx.send(HostEvent::Message(value));
                            let _ =
                                unsafe { PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)) };
                        }
                    }
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe {
                webview
                    .add_WebMessageReceived(&handler, &mut token)
                    .map_err(|error| format!("add_WebMessageReceived: {error}"))?;
            }
            // Keep the handler alive for the whole message loop.
            std::mem::forget(handler);
        }

        unsafe {
            SetTimer(Some(hwnd), 1, 50, None);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = Gdi::UpdateWindow(hwnd);
        }

        let mut message = MSG::default();
        loop {
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 == 0 {
                break;
            }
            if result.0 == -1 {
                return Err("GetMessageW failed".to_string());
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        Ok(())
    }

    fn create_controller(hwnd: HWND) -> Result<ICoreWebView2Controller, String> {
        let environment: ICoreWebView2Environment = {
            let (tx, rx) = mpsc::channel();
            CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                Box::new(create_environment),
                Box::new(move |error, environment| {
                    error?;
                    let _ =
                        tx.send(environment.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                    Ok(())
                }),
            )
            .map_err(|error| format!("WebView2 environment: {error}"))?;
            rx.recv()
                .map_err(|_| "WebView2 environment channel closed".to_string())?
                .map_err(|error| format!("WebView2 environment: {error}"))?
        };
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                environment
                    .CreateCoreWebView2Controller(hwnd, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |error, controller| {
                error?;
                let _ = tx.send(controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                Ok(())
            }),
        )
        .map_err(|error| format!("WebView2 controller: {error}"))?;
        rx.recv()
            .map_err(|_| "WebView2 controller channel closed".to_string())?
            .map_err(|error| format!("WebView2 controller: {error}"))
    }

    type CreateEnvironmentFn =
        unsafe extern "system" fn(*mut std::ffi::c_void) -> windows::core::HRESULT;
    type CreateEnvironmentWithOptionsFn = unsafe extern "system" fn(
        PCWSTR,
        PCWSTR,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
    ) -> windows::core::HRESULT;

    /// Call WebView2Loader.dll through GetProcAddress instead of a static
    /// import, so lunac-installer.exe has no PE dependency on the DLL.
    fn create_environment(
        handler: ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler,
    ) -> webview2_com::Result<()> {
        let dll = ensure_webview2_loader().map_err(webview2_com::Error::CallbackError)?;
        let wide = wide_string(&dll.display().to_string());
        let module = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) }
            .map_err(webview2_com::Error::WindowsError)?;
        let raw = Interface::as_raw(&handler);
        unsafe {
            if let Some(proc) = GetProcAddress(
                module,
                PCSTR(c"CreateCoreWebView2EnvironmentWithOptions".as_ptr() as *const u8),
            ) {
                let create: CreateEnvironmentWithOptionsFn = std::mem::transmute(proc);
                return create(PCWSTR::null(), PCWSTR::null(), std::ptr::null_mut(), raw)
                    .ok()
                    .map_err(webview2_com::Error::WindowsError);
            }
            if let Some(proc) = GetProcAddress(
                module,
                PCSTR(c"CreateCoreWebView2Environment".as_ptr() as *const u8),
            ) {
                let create: CreateEnvironmentFn = std::mem::transmute(proc);
                return create(raw).ok().map_err(webview2_com::Error::WindowsError);
            }
        }
        Err(webview2_com::Error::CallbackError(
            "WebView2Loader.dll does not export CreateCoreWebView2Environment".to_string(),
        ))
    }

    /// Extract the embedded WebView2Loader.dll to %TEMP%, reusing an identical
    /// copy so repeated runs do not rewrite the file.
    fn ensure_webview2_loader() -> Result<PathBuf, String> {
        let dir = std::env::temp_dir().join(WEBVIEW2_LOADER_DIR);
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("create {}: {error}", dir.display()))?;
        let path = dir.join("WebView2Loader.dll");
        let up_to_date = std::fs::read(&path)
            .ok()
            .as_deref()
            .map(|bytes| bytes == WEBVIEW2_LOADER)
            .unwrap_or(false);
        if !up_to_date {
            std::fs::write(&path, WEBVIEW2_LOADER)
                .map_err(|error| format!("write {}: {error}", path.display()))?;
        }
        Ok(path)
    }

    fn resize_webview(hwnd: HWND, controller: &ICoreWebView2Controller) {
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        let _ = unsafe { controller.SetBounds(rect) };
    }

    extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_SIZE => {
                let controller = HOST.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|host| host.as_ref().map(|host| host.controller.clone()))
                });
                if let Some(controller) = controller {
                    resize_webview(hwnd, &controller);
                }
                LRESULT(0)
            }
            WM_APP | WM_TIMER => {
                drain_events();
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }

    fn drain_events() {
        if DRAINING.swap(true, Ordering::SeqCst) {
            return;
        }
        struct DrainGuard;
        impl Drop for DrainGuard {
            fn drop(&mut self) {
                DRAINING.store(false, Ordering::SeqCst);
            }
        }
        let _guard = DrainGuard;

        let events: Vec<HostEvent> = HOST.with(|cell| {
            let Ok(host) = cell.try_borrow() else {
                return Vec::new();
            };
            let Some(host) = host.as_ref() else {
                return Vec::new();
            };
            let mut events = Vec::new();
            while let Ok(event) = host.rx.try_recv() {
                events.push(event);
            }
            events
        });
        for event in events {
            match event {
                HostEvent::Message(value) => handle_message(value),
                HostEvent::Progress {
                    step,
                    status,
                    message,
                } => {
                    let webview = HOST.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|host| host.as_ref().map(|host| host.webview.clone()))
                    });
                    if let Some(webview) = webview {
                        post_to(
                            &webview,
                            &json!({
                                "type": "progress",
                                "step": step,
                                "status": status,
                                "message": message,
                            }),
                        );
                    }
                }
                HostEvent::Done { ok, error, launch } => {
                    // Update the state under a short borrow, then release it
                    // before the COM call.
                    let webview = HOST.with(|cell| {
                        let Ok(mut host) = cell.try_borrow_mut() else {
                            return None;
                        };
                        let host = host.as_mut()?;
                        host.installing = false;
                        host.launch = launch.clone();
                        Some(host.webview.clone())
                    });
                    if let Some(webview) = webview {
                        post_to(
                            &webview,
                            &json!({
                                "type": "done",
                                "ok": ok,
                                "error": error,
                                "launch": launch,
                            }),
                        );
                    }
                }
            }
        }
    }

    fn handle_message(value: Value) {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "ready" | "refresh" => {
                let snapshot = HOST.with(|cell| {
                    let host = cell.try_borrow().ok()?;
                    let host = host.as_ref()?;
                    Some((host.webview.clone(), host.state_message()))
                });
                if let Some((webview, state)) = snapshot {
                    post_to(&webview, &state);
                }
            }
            "pick-dir" => {
                let current = HOST.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|host| host.as_ref().map(|host| host.root.display().to_string()))
                        .unwrap_or_default()
                });
                let Some(picked) = pick_folder(&current) else {
                    return;
                };
                let root = normalize_root(&picked);
                if root.is_empty() {
                    return;
                }
                let snapshot = HOST.with(|cell| {
                    let mut host = cell.try_borrow_mut().ok()?;
                    let host = host.as_mut()?;
                    host.root = PathBuf::from(&root);
                    Some((host.webview.clone(), host.state_message()))
                });
                if let Some((webview, state)) = snapshot {
                    post_to(&webview, &state);
                }
            }
            "set-root" => {
                let root = value
                    .get("root")
                    .and_then(Value::as_str)
                    .map(normalize_root)
                    .unwrap_or_default();
                if root.is_empty() {
                    return;
                }
                let snapshot = HOST.with(|cell| {
                    let mut host = cell.try_borrow_mut().ok()?;
                    let host = host.as_mut()?;
                    host.root = PathBuf::from(&root);
                    Some((host.webview.clone(), host.state_message()))
                });
                if let Some((webview, state)) = snapshot {
                    post_to(&webview, &state);
                }
            }
            "install" => {
                let options = value.get("options").cloned().unwrap_or(Value::Null);
                // Mark installing and take everything the worker needs under a
                // short borrow; spawning must not happen while HOST is locked.
                let start = HOST.with(|cell| {
                    let mut host = cell.try_borrow_mut().ok()?;
                    let host = host.as_mut()?;
                    if host.installing {
                        return None;
                    }
                    host.installing = true;
                    Some((host.root.clone(), host.payload.clone(), host.tx.clone()))
                });
                if let Some((root, payload, tx)) = start {
                    start_install(root, payload, tx, &options);
                }
            }
            "launch" => {
                let target = HOST.with(|cell| {
                    let host = cell.try_borrow().ok()?;
                    let host = host.as_ref()?;
                    Some((host.launch.clone(), host.hwnd))
                });
                let Some((target, hwnd)) = target else {
                    return;
                };
                if !target.is_empty() {
                    let _ = std::process::Command::new(&target)
                        .current_dir(Path::new(&target).parent().unwrap_or(Path::new(".")))
                        .creation_flags(CREATE_NO_WINDOW)
                        .spawn();
                }
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            "close" => {
                let hwnd = HOST.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|host| host.as_ref().map(|host| host.hwnd))
                });
                if let Some(hwnd) = hwnd {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
            }
            "minimize" => {
                let hwnd = HOST.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|host| host.as_ref().map(|host| host.hwnd))
                });
                if let Some(hwnd) = hwnd {
                    let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
                }
            }
            "drag" => {
                let hwnd = HOST.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|host| host.as_ref().map(|host| host.hwnd))
                });
                if let Some(hwnd) = hwnd {
                    let _ = unsafe { ReleaseCapture() };
                    unsafe {
                        SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            Some(WPARAM(HTCAPTION as usize)),
                            Some(LPARAM(0)),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn start_install(
        default_root: PathBuf,
        payload: Option<PathBuf>,
        tx: Sender<HostEvent>,
        raw: &Value,
    ) {
        let root = PathBuf::from(
            raw.get("root")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(normalize_root)
                .unwrap_or_else(|| default_root.display().to_string()),
        );
        let options = InstallOptions::from_json(raw);
        thread::spawn(move || {
            // A panic here used to kill the whole GUI. Turn it into a normal
            // `Done { ok: false }` event instead.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<String, String> {
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    }
                    let progress = |step: usize, status: &'static str, message: &str| {
                        let _ = tx.send(HostEvent::Progress {
                            step,
                            status,
                            message: message.to_string(),
                        });
                    };
                    let result = (|| -> Result<String, String> {
                        progress(0, "running", "正在停止目标目录中的 Lunac 进程");
                        let stopped = terminate_processes(&root);
                        progress(
                            0,
                            "done",
                            if stopped.is_empty() {
                                "没有正在运行的进程"
                            } else {
                                "已停止旧进程"
                            },
                        );

                        progress(1, "running", "正在创建 CMD-091 五桶目录");
                        ensure_layout(&root).map_err(|error| format!("create layout: {error}"))?;
                        progress(1, "done", "五桶目录已就绪");

                        progress(
                            2,
                            "running",
                            "正在迁移 resources/{cache,state} 并清理旧 agent.exe",
                        );
                        let migration = migrate_legacy(&root)
                            .map_err(|error| format!("migrate layout: {error}"))?;
                        progress(
                            2,
                            "done",
                            &format!(
                                "迁移 {} 个文件，保留 {} 个，旧 agent.exe: {}",
                                migration.moved.len(),
                                migration.skipped.len(),
                                if migration.removed_agent_exe {
                                    "已删除"
                                } else {
                                    "无"
                                }
                            ),
                        );

                        progress(3, "running", "正在解压程序文件");
                        let payload_report = install_payload(&root, payload.as_deref())?;
                        progress(
                            3,
                            "done",
                            &format!(
                                "已写入 {} 个文件，保护 {} 个文件",
                                payload_report.files,
                                payload_report.protected.len()
                            ),
                        );

                        progress(4, "running", "正在写入初始偏好与 pending-install.json");
                        let prefs = Preferences {
                            hotkey: options.hotkey.clone(),
                            mascot_mode: options.mascot.clone(),
                            search_engine: options.search.clone(),
                        };
                        write_preferences(&root, &prefs)
                            .map_err(|error| format!("write preferences: {error}"))?;
                        write_pending_install(&root, &options.extensions)
                            .map_err(|error| format!("write pending-install.json: {error}"))?;
                        progress(4, "done", "偏好与待安装扩展清单已写入");

                        progress(5, "running", "正在创建快捷方式与卸载项");
                        let uninstall = root.join("uninstall.ps1");
                        std::fs::write(&uninstall, uninstall_script())
                            .map_err(|error| format!("write uninstall.ps1: {error}"))?;
                        create_shortcuts(
                            &root,
                            options.desktop_shortcut,
                            options.start_menu_shortcut,
                        )?;
                        write_uninstall_entry(&root, !options.keep_user_data)?;
                        if options.auto_start {
                            set_auto_start(&root, true)?;
                        }
                        progress(5, "done", "快捷方式与卸载项已创建");

                        let launch = root.join("Lunac.exe");
                        Ok(if launch.is_file() {
                            launch.display().to_string()
                        } else {
                            String::new()
                        })
                    })();

                    unsafe {
                        windows::Win32::System::Com::CoUninitialize();
                    }
                    result
                },
            ));

            let (ok, error, launch) = match outcome {
                Ok(Ok(launch)) => (true, String::new(), launch),
                Ok(Err(error)) => (false, error, String::new()),
                Err(payload) => (
                    false,
                    format!("安装失败（线程异常）：{}", panic_text(payload.as_ref())),
                    String::new(),
                ),
            };
            let _ = tx.send(HostEvent::Done { ok, error, launch });
        });
    }

    fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
        if let Some(text) = payload.downcast_ref::<&str>() {
            (*text).to_string()
        } else if let Some(text) = payload.downcast_ref::<String>() {
            text.clone()
        } else {
            "未知错误".to_string()
        }
    }

    #[derive(Debug, Clone)]
    struct InstallOptions {
        hotkey: String,
        mascot: String,
        search: String,
        desktop_shortcut: bool,
        start_menu_shortcut: bool,
        auto_start: bool,
        keep_user_data: bool,
        extensions: Vec<String>,
    }

    impl InstallOptions {
        fn from_json(value: &Value) -> Self {
            let bool_of = |key: &str, fallback: bool| {
                value.get(key).and_then(Value::as_bool).unwrap_or(fallback)
            };
            let string_of = |key: &str, fallback: &str| {
                value
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or(fallback)
                    .to_string()
            };
            let extensions = value
                .get("extensions")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Self {
                hotkey: string_of("hotkey", "Alt+Space"),
                mascot: string_of("mascot", "cat"),
                search: string_of("search", "google"),
                desktop_shortcut: bool_of("desktopShortcut", true),
                start_menu_shortcut: bool_of("startMenuShortcut", true),
                auto_start: bool_of("autoStart", false),
                keep_user_data: bool_of("keepUserData", true),
                extensions,
            }
        }
    }

    fn default_root() -> PathBuf {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("Programs").join("Lunac");
        }
        PathBuf::from("C:\\Lunac")
    }

    fn resolve_payload() -> Option<PathBuf> {
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--payload" {
                if let Some(path) = args.next() {
                    return Some(PathBuf::from(path));
                }
            } else if let Some(path) = arg.strip_prefix("--payload=") {
                return Some(PathBuf::from(path));
            }
        }
        if let Ok(path) = std::env::var("LUNAC_PAYLOAD") {
            if !path.trim().is_empty() {
                return Some(PathBuf::from(path));
            }
        }
        let exe = std::env::current_exe().ok();
        let exe_dir = exe
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        for candidate in [exe_dir.join("payload"), exe_dir.join("payload.zip")] {
            if candidate.exists() {
                return Some(candidate);
            }
        }
        // Self-extracting installer: the payload zip is appended to this exe.
        if let Some(exe) = exe {
            if has_embedded_zip(&exe) {
                return Some(exe);
            }
        }
        None
    }

    fn free_space_bytes(path: &Path) -> u64 {
        let mut free = 0u64;
        let probe = if path.exists() {
            path.to_path_buf()
        } else {
            path.ancestors()
                .find(|ancestor| ancestor.exists())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        };
        let wide = wide_string(&probe.display().to_string());
        unsafe {
            let _ = GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut free as *mut u64),
                None,
                None,
            );
        }
        free
    }

    /// Drop the `\\?\` verbatim prefix Explorer / Win32 can hand out, so paths
    /// stay human readable and comparable with the typed-in values.
    fn strip_verbatim(path: &str) -> String {
        let mut trimmed = path.trim().to_string();
        // Keep a drive root intact ("D:\" stays "D:\"); only long paths lose
        // their trailing separator.
        while trimmed.len() > 3 && (trimmed.ends_with('\\') || trimmed.ends_with('/')) {
            trimmed.pop();
        }
        let unc = trimmed
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"));
        let plain = trimmed.strip_prefix(r"\\?\").map(str::to_string);
        match (unc, plain) {
            (Some(value), _) => value,
            (None, Some(value)) => value,
            (None, None) => trimmed,
        }
    }

    /// Normalise a user-typed or picked install root. A bare drive (`D:`,
    /// `D:\`) becomes `D:\Lunac`; anything else is kept exactly as typed.
    fn normalize_root(path: &str) -> String {
        let text = strip_verbatim(path);
        if text.is_empty() {
            return text;
        }
        let bare_drive = {
            let bytes = text.as_bytes();
            bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        };
        let drive_root = {
            let bytes = text.as_bytes();
            bytes.len() == 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
        };
        if bare_drive || drive_root {
            let letter = text.chars().next().unwrap_or('C');
            return format!("{letter}:\\Lunac");
        }
        text
    }

    /// Bitmask of drives that are present, straight from GetLogicalDrives.
    fn logical_drives() -> Vec<String> {
        use windows::Win32::Storage::FileSystem::GetLogicalDrives;
        let mask = unsafe { GetLogicalDrives() };
        let mut drives = Vec::new();
        for index in 0..26u32 {
            if mask & (1 << index) != 0 {
                let letter = (b'A' + index as u8) as char;
                drives.push(format!("{letter}:\\"));
            }
        }
        drives
    }

    /// Native folder dialog (`IFileOpenDialog` + `FOS_PICKFOLDERS`), opened at
    /// `current` or its nearest existing parent. `None` means the user cancelled.
    fn pick_folder(current: &str) -> Option<String> {
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|error| format!("IFileOpenDialog: {error}"))
                    .ok()?;
            let options = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
                .ok()?;
            let start = start_directory(current);
            if let Some(start) = start {
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                    &HSTRING::from(start.display().to_string()),
                    None,
                ) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            if dialog.Show(None).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let raw_ptr = raw.0;
            let text = raw.to_string().ok()?;
            CoTaskMemFree(Some(raw_ptr as *const core::ffi::c_void));
            let text = strip_verbatim(&text);
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
    }

    /// The current root when it exists, otherwise its nearest existing parent.
    fn start_directory(current: &str) -> Option<PathBuf> {
        let text = strip_verbatim(current);
        if text.is_empty() {
            return None;
        }
        let path = PathBuf::from(text);
        path.ancestors()
            .find(|ancestor| ancestor.is_dir())
            .map(Path::to_path_buf)
    }

    /// `HKCU\...\Uninstall\Lunac` -> install directory. `InstallLocation` wins,
    /// otherwise the parent of `DisplayIcon` / `UninstallString`.
    fn registry_install_location() -> Option<PathBuf> {
        if let Some(value) = registry_string(UNINSTALL_KEY, "InstallLocation") {
            let candidate = PathBuf::from(strip_verbatim(&value));
            if acceptance_mode(&candidate) == InstallMode::Upgrade {
                return Some(candidate);
            }
        }
        for name in ["DisplayIcon", "UninstallString"] {
            let Some(value) = registry_string(UNINSTALL_KEY, name) else {
                continue;
            };
            let Some(parent) = exe_parent(&value) else {
                continue;
            };
            if acceptance_mode(&parent) == InstallMode::Upgrade {
                return Some(parent);
            }
        }
        None
    }

    /// Directory part of a quoted command line that points at an executable.
    fn exe_parent(value: &str) -> Option<PathBuf> {
        let text = value.trim();
        let text = if let Some(rest) = text.strip_prefix('"') {
            rest.split('"').next().unwrap_or_default().to_string()
        } else {
            text.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string()
        };
        let text = strip_verbatim(&text);
        if text.is_empty() {
            return None;
        }
        PathBuf::from(text)
            .parent()
            .map(Path::to_path_buf)
            .filter(|parent| !parent.as_os_str().is_empty())
    }

    fn registry_string(subkey: &str, name: &str) -> Option<String> {
        unsafe {
            let mut key = HKEY::default();
            let subkey_wide = HSTRING::from(subkey);
            if RegOpenKeyExW(HKEY_CURRENT_USER, &subkey_wide, None, KEY_READ, &mut key).is_err() {
                return None;
            }
            let name_wide = HSTRING::from(name);
            let mut size = 0u32;
            let size_ptr = Some(&mut size as *mut u32);
            let probe = RegQueryValueExW(key, &name_wide, None, None, None, size_ptr);
            if probe.is_err() || size == 0 {
                let _ = RegCloseKey(key);
                return None;
            }
            let mut buffer = vec![0u8; size as usize];
            let mut written = size;
            let written_ptr = Some(&mut written as *mut u32);
            let status = RegQueryValueExW(
                key,
                &name_wide,
                None,
                None,
                Some(buffer.as_mut_ptr()),
                written_ptr,
            );
            let _ = RegCloseKey(key);
            if status.is_err() {
                return None;
            }
            buffer.truncate(written as usize);
            let mut units: Vec<u16> = buffer
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            while units.last() == Some(&0) {
                units.pop();
            }
            let text = String::from_utf16_lossy(&units);
            let text = text.trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
    }

    /// Find an already installed Lunac: registry first, then the standard
    /// locations on every logical drive. Only genuine installations (an
    /// `InstallMode::Upgrade` directory) are accepted.
    fn discover_existing_install() -> Option<PathBuf> {
        if let Some(path) = registry_install_location() {
            return Some(path);
        }
        let local_app_data = std::env::var("LOCALAPPDATA").ok().map(PathBuf::from);
        let candidates = discovery_candidates(&logical_drives(), local_app_data.as_deref());
        pick_install(&candidates)
    }

    fn terminate_processes(root: &Path) -> Vec<String> {
        let root = root.display().to_string().replace('\'', "''");
        let script = format!(
            "$root = '{root}'; \
             $names = @('Lunac.exe','lunac-daemon.exe','agent.exe'); \
             $isTarget = {{ \
                 $names -contains $_.Name -and $_.ExecutablePath -and \
                 $_.ExecutablePath.StartsWith($root, [StringComparison]::OrdinalIgnoreCase) \
             }}; \
             $stopped = @(); \
             Get-CimInstance Win32_Process | Where-Object $isTarget | ForEach-Object {{ \
                 $stopped += $_.Name; \
                 Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue \
             }}; \
             $deadline = [DateTime]::UtcNow.AddMilliseconds(1500); \
             while ([DateTime]::UtcNow -lt $deadline) {{ \
                 $alive = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | \
                     Where-Object $isTarget); \
                 if ($alive.Count -eq 0) {{ break }}; \
                 Start-Sleep -Milliseconds 150 \
             }}; \
             $stopped"
        );
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(output) => String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    fn known_folder(folder: &windows::core::GUID) -> Result<PathBuf, String> {
        unsafe {
            let raw = SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None)
                .map_err(|error| format!("known folder: {error}"))?;
            let text = CoTaskMemPWSTR::from(raw).to_string();
            Ok(PathBuf::from(text))
        }
    }

    fn create_shortcuts(root: &Path, desktop: bool, start_menu: bool) -> Result<(), String> {
        let target = root.join("Lunac.exe");
        if !target.is_file() {
            return Ok(());
        }
        if desktop {
            let dir = known_folder(&FOLDERID_Desktop)?;
            create_shortcut(&dir.join("Lunac.lnk"), root, &target)?;
        }
        if start_menu {
            let dir = known_folder(&FOLDERID_Programs)?;
            create_shortcut(&dir.join("Lunac.lnk"), root, &target)?;
        }
        Ok(())
    }

    fn create_shortcut(link_path: &Path, workdir: &Path, target: &Path) -> Result<(), String> {
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|error| format!("IShellLinkW: {error}"))?;
            let target_wide = HSTRING::from(target.display().to_string());
            let workdir_wide = HSTRING::from(workdir.display().to_string());
            let description = HSTRING::from("Lunac");
            link.SetPath(&target_wide)
                .map_err(|error| format!("SetPath: {error}"))?;
            link.SetWorkingDirectory(&workdir_wide)
                .map_err(|error| format!("SetWorkingDirectory: {error}"))?;
            link.SetDescription(&description)
                .map_err(|error| format!("SetDescription: {error}"))?;
            link.SetIconLocation(&target_wide, 0)
                .map_err(|error| format!("SetIconLocation: {error}"))?;
            let persist: IPersistFile = link
                .cast()
                .map_err(|error| format!("IPersistFile: {error}"))?;
            if let Some(parent) = link_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            persist
                .Save(&HSTRING::from(link_path.display().to_string()), true)
                .map_err(|error| format!("save shortcut: {error}"))?;
        }
        Ok(())
    }

    fn write_uninstall_entry(root: &Path, remove_user_data: bool) -> Result<(), String> {
        let key = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac";
        let icon = root.join("Lunac.exe");
        let uninstall = root.join("uninstall.ps1");
        let mut command = format!(
            "powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\"",
            uninstall.display()
        );
        if remove_user_data {
            command.push_str(" -RemoveUserData");
        }
        set_registry(key, "DisplayName", "Lunac")?;
        set_registry(key, "DisplayVersion", PRODUCT_VERSION)?;
        set_registry(key, "Publisher", "Lunac")?;
        set_registry(key, "InstallLocation", &root.display().to_string())?;
        set_registry(key, "DisplayIcon", &icon.display().to_string())?;
        set_registry(key, "UninstallString", &command)?;
        set_registry(key, "NoModify", "1")?;
        set_registry(key, "NoRepair", "1")?;
        Ok(())
    }

    fn set_auto_start(root: &Path, enabled: bool) -> Result<(), String> {
        let key = r"Software\Microsoft\Windows\CurrentVersion\Run";
        // v2 的双路径：HKCU Run 保底（无管理员权限也能成功），计划任务（登录即触发，
        // 比 Run 早约 60 秒）。后者需要管理员权限；安装器不是提权进程时失败也不影响
        // 「已开启」—— 这正是 v-2 `auto_start.rs::enable()` 的同口径行为。
        let cmd = format!("\"{}\" --background", root.join("Lunac.exe").display());
        if enabled {
            set_registry(key, "Lunac", &cmd)?;
            run_schtasks(&["/create", "/tn", "Lunac", "/tr", &cmd, "/sc", "onlogon", "/f"]);
            Ok(())
        } else {
            let result = delete_registry_value(key, "Lunac");
            run_schtasks(&["/delete", "/tn", "Lunac", "/f"]);
            result
        }
    }

    /// Best-effort `schtasks` helper. Never flashes a console and never turns a
    /// denied request into an installer failure (the HKCU Run key is the
    /// fallback when the installer is not elevated).
    fn run_schtasks(args: &[&str]) {
        let _ = std::process::Command::new("schtasks")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    fn delete_registry_value(subkey: &str, name: &str) -> Result<(), String> {
        unsafe {
            let mut key = HKEY::default();
            let subkey_wide = HSTRING::from(subkey);
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &subkey_wide,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            );
            if status.0 != 0 {
                return Err(format!("RegCreateKeyExW({subkey}) failed: {}", status.0));
            }
            let name_wide = HSTRING::from(name);
            let _ = RegDeleteValueW(key, &name_wide);
            let _ = RegCloseKey(key);
        }
        Ok(())
    }

    fn set_registry(subkey: &str, name: &str, value: &str) -> Result<(), String> {
        unsafe {
            let mut key = HKEY::default();
            let subkey_wide = HSTRING::from(subkey);
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &subkey_wide,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            );
            if status.0 != 0 {
                return Err(format!("RegCreateKeyExW({subkey}) failed: {}", status.0));
            }
            let name_wide = HSTRING::from(name);
            let value_wide = wide_string(value);
            let bytes =
                std::slice::from_raw_parts(value_wide.as_ptr() as *const u8, value_wide.len() * 2);
            let status = RegSetValueExW(key, &name_wide, None, REG_SZ, Some(bytes));
            let _ = RegCloseKey(key);
            if status.0 != 0 {
                return Err(format!("RegSetValueExW({name}) failed: {}", status.0));
            }
        }
        Ok(())
    }

    fn wide_string(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(windows)]
fn main() {
    if let Err(error) = win::run() {
        eprintln!("lunac-installer: {error}");
    }
}
