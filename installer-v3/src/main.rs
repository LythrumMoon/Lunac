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
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread;

    use lunac_installer::{
        detect_mode, ensure_layout, has_embedded_zip, install_payload, migrate_legacy,
        preserved_data, uninstall_script, write_pending_install, write_preferences, ExtensionChoice,
        InstallMode, Preferences, LAYOUT_PREVIEW, PRODUCT_NAME, PRODUCT_VERSION, UPSTREAM_EXTENSIONS,
    };
    use serde_json::{json, Value};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2Controller, ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler,
        ICoreWebView2Environment,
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
        CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellLinkW, SHGetKnownFolderPath, ShellLink,
        FOLDERID_Desktop, FOLDERID_Programs, FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetMessageW, GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
        SendMessageW, SetTimer, ShowWindow, TranslateMessage, HTCAPTION, IDC_ARROW,
        MSG, SM_CXSCREEN, SM_CYSCREEN, SW_MINIMIZE, SW_SHOW, WM_APP, WM_CLOSE, WM_DESTROY,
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

    thread_local! {
        static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    }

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
        payload: Option<PathBuf>,
        installing: bool,
        launch: String,
    }

    impl Host {
        fn post(&self, value: &Value) {
            let text = HSTRING::from(value.to_string());
            let _ = unsafe { self.webview.PostWebMessageAsJson(&text) };
        }

        fn state_message(&self) -> Value {
            let mode = detect_mode(&self.root);
            let preserved = preserved_data(&self.root);
            json!({
                "type": "state",
                "product": PRODUCT_NAME,
                "version": PRODUCT_VERSION,
                "root": self.root.display().to_string(),
                "mode": match mode { InstallMode::Fresh => "fresh", InstallMode::Upgrade => "upgrade" },
                "modeLabel": mode.label(),
                "preserved": preserved.labels(),
                "freeBytes": free_space_bytes(&self.root),
                "layout": LAYOUT_PREVIEW,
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

        fn send_state(&self) {
            self.post(&self.state_message());
        }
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
            GetModuleHandleW(None)
                .map_err(|error| format!("GetModuleHandleW: {error}"))?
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
        HOST.with(|cell| {
            *cell.borrow_mut() = Some(Host {
                hwnd,
                webview: webview.clone(),
                controller,
                tx: tx.clone(),
                rx,
                root: default_root(),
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
                            let _ = unsafe {
                                PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0))
                            };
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
                    let _ = tx.send(
                        environment.ok_or_else(|| windows::core::Error::from(E_POINTER)),
                    );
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
                PCSTR(b"CreateCoreWebView2EnvironmentWithOptions\0".as_ptr()),
            ) {
                let create: CreateEnvironmentWithOptionsFn = std::mem::transmute(proc);
                return create(PCWSTR::null(), PCWSTR::null(), std::ptr::null_mut(), raw)
                    .ok()
                    .map_err(webview2_com::Error::WindowsError);
            }
            if let Some(proc) =
                GetProcAddress(module, PCSTR(b"CreateCoreWebView2Environment\0".as_ptr()))
            {
                let create: CreateEnvironmentFn = std::mem::transmute(proc);
                return create(raw)
                    .ok()
                    .map_err(webview2_com::Error::WindowsError);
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
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow().as_ref() {
                        resize_webview(hwnd, &host.controller);
                    }
                });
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
        let events: Vec<HostEvent> = HOST.with(|cell| {
            let host = cell.borrow();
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
                    HOST.with(|cell| {
                        if let Some(host) = cell.borrow().as_ref() {
                            host.post(&json!({
                                "type": "progress",
                                "step": step,
                                "status": status,
                                "message": message,
                            }));
                        }
                    });
                }
                HostEvent::Done { ok, error, launch } => {
                    HOST.with(|cell| {
                        if let Some(host) = cell.borrow_mut().as_mut() {
                            host.installing = false;
                            host.launch = launch.clone();
                            host.post(&json!({
                                "type": "done",
                                "ok": ok,
                                "error": error,
                                "launch": launch,
                            }));
                        }
                    });
                }
            }
        }
    }

    fn handle_message(value: Value) {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "ready" | "refresh" => {
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow().as_ref() {
                        host.send_state();
                    }
                });
            }
            "pick-dir" => {
                let picked = HOST.with(|cell| {
                    cell.borrow().as_ref().and_then(|host| {
                        pick_folder(host.hwnd).map(|path| (host.root.clone(), path))
                    })
                });
                if let Some((_, path)) = picked {
                    HOST.with(|cell| {
                        if let Some(host) = cell.borrow_mut().as_mut() {
                            host.root = path;
                            host.send_state();
                        }
                    });
                }
            }
            "install" => {
                let options = value.get("options").cloned().unwrap_or(Value::Null);
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow_mut().as_mut() {
                        if !host.installing {
                            host.installing = true;
                            start_install(host, &options);
                        }
                    }
                });
            }
            "launch" => {
                let target = HOST.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|host| host.launch.clone())
                        .unwrap_or_default()
                });
                if !target.is_empty() {
                    let _ = std::process::Command::new(&target)
                        .current_dir(Path::new(&target).parent().unwrap_or(Path::new(".")))
                        .spawn();
                }
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow().as_ref() {
                        let _ = unsafe { DestroyWindow(host.hwnd) };
                    }
                });
            }
            "close" => {
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow().as_ref() {
                        let _ = unsafe { DestroyWindow(host.hwnd) };
                    }
                });
            }
            "minimize" => {
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow().as_ref() {
                        let _ = unsafe { ShowWindow(host.hwnd, SW_MINIMIZE) };
                    }
                });
            }
            "drag" => {
                HOST.with(|cell| {
                    if let Some(host) = cell.borrow().as_ref() {
                        let _ = unsafe { ReleaseCapture() };
                        unsafe {
                            SendMessageW(
                                host.hwnd,
                                WM_NCLBUTTONDOWN,
                                Some(WPARAM(HTCAPTION as usize)),
                                Some(LPARAM(0)),
                            );
                        }
                    }
                });
            }
            _ => {}
        }
    }

    fn start_install(host: &Host, raw: &Value) {
        let root = PathBuf::from(
            raw.get("root")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| host.root.display().to_string()),
        );
        let payload = host.payload.clone();
        let tx = host.tx.clone();
        let options = InstallOptions::from_json(raw);
        thread::spawn(move || {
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

            let result = (|| -> Result<String, String> {
                progress(1, "running", "正在创建 CMD-091 五桶目录");
                ensure_layout(&root).map_err(|error| format!("create layout: {error}"))?;
                progress(1, "done", "五桶目录已就绪");

                progress(2, "running", "正在迁移 resources/{cache,state} 并清理旧 agent.exe");
                let migration =
                    migrate_legacy(&root).map_err(|error| format!("migrate layout: {error}"))?;
                progress(
                    2,
                    "done",
                    &format!(
                        "迁移 {} 个文件，保留 {} 个，旧 agent.exe: {}",
                        migration.moved.len(),
                        migration.skipped.len(),
                        if migration.removed_agent_exe { "已删除" } else { "无" }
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
                create_shortcuts(&root, options.desktop_shortcut, options.start_menu_shortcut)?;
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
            match result {
                Ok(launch) => {
                    let _ = tx.send(HostEvent::Done {
                        ok: true,
                        error: String::new(),
                        launch,
                    });
                }
                Err(error) => {
                    let _ = tx.send(HostEvent::Done {
                        ok: false,
                        error,
                        launch: String::new(),
                    });
                }
            }
        });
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

    fn pick_folder(owner: HWND) -> Option<PathBuf> {
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let options = dialog.GetOptions().ok()?;
            dialog.SetOptions(options | FOS_PICKFOLDERS).ok()?;
            dialog.Show(Some(owner)).ok()?;
            let item = dialog.GetResult().ok()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let text = CoTaskMemPWSTR::from(name).to_string();
            let path = PathBuf::from(text);
            if path.is_dir() {
                Some(path)
            } else {
                None
            }
        }
    }

    fn terminate_processes(root: &Path) -> Vec<String> {
        let root = root.display().to_string().replace('\'', "''");
        let script = format!(
            "$root = '{root}'; \
             $names = @('Lunac.exe','lunac-daemon.exe','agent.exe'); \
             $stopped = @(); \
             Get-CimInstance Win32_Process | Where-Object {{ \
                 $names -contains $_.Name -and $_.ExecutablePath -and \
                 $_.ExecutablePath.StartsWith($root, [StringComparison]::OrdinalIgnoreCase) \
             }} | ForEach-Object {{ \
                 $stopped += $_.Name; \
                 Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue \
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

    fn create_shortcuts(
        root: &Path,
        desktop: bool,
        start_menu: bool,
    ) -> Result<(), String> {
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
        if enabled {
            set_registry(
                key,
                "Lunac",
                &format!("\"{}\"", root.join("Lunac.exe").display()),
            )
        } else {
            delete_registry_value(key, "Lunac")
        }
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
            let bytes = std::slice::from_raw_parts(
                value_wide.as_ptr() as *const u8,
                value_wide.len() * 2,
            );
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
