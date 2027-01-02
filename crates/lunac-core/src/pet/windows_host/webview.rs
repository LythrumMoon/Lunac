use super::*;

/// 重建 WebView2（`WM_PET_REBUILD`）。
///
/// 只重建「页面这一层」，窗口本身、位置、样式都留着 —— 用户看到的是形象闪一下
/// 再回来，而不是桌宠整个消失。重建失败就把错误抛给宿主状态（`state.error`）。
pub(super) fn rebuild_webview(hwnd: HWND, is_console: bool) {
    if UI.with(|ui| ui.borrow().rebuilding) {
        return;
    }
    UI.with(|ui| ui.borrow_mut().rebuilding = true);
    crate::log::info(if is_console {
        "[lunac-pet] 重建控制台 WebView2"
    } else {
        "[lunac-pet] 重建显示窗 WebView2"
    });
    release_webview();
    let page_url = if is_console { CONSOLE_PAGE_URL } else { HOST_PAGE_URL };
    let result = install_webview(hwnd, page_url);
    UI.with(|ui| ui.borrow_mut().rebuilding = false);
    match result {
        Ok(()) => {
            if is_console {
                request_console_state();
            } else {
                // 白名单 / 形象参数都得立刻重新套一遍（`UI.config` 已被释放清空）。
                apply_from_disk(hwnd);
                push_event(json!({ "type": "ready" }));
            }
        }
        Err(e) => {
            crate::log::error(format!("[lunac-pet] WebView2 重建失败：{e}"));
            set_error(format!("桌宠页面重建失败：{e}"));
        }
    }
}

pub(super) fn apply_config(hwnd: HWND, cfg: PetConfig) {
    let scale = dpi_scale(hwnd);
    let w = (cfg.win_w * scale).round() as i32;
    let h = (cfg.win_h * scale).round() as i32;
    let (x, y) = match (cfg.pos_x, cfg.pos_y) {
        (Some(px), Some(py)) => (px, py),
        _ => {
            let d = default_rect(&cfg, scale);
            (d.0, d.1)
        }
    };
    let top_insert = if cfg.topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(top_insert),
            x,
            y,
            w,
            h,
            SET_WINDOW_POS_FLAGS(0x0010), // SWP_NOACTIVATE（z 序由 hWndInsertAfter 决定）
        );
    }
    set_click_through_style(hwnd, cfg.click_through);
    // 穿透态下页面收不到鼠标消息 ⇒ Alt+右键只能靠全局钩子旁听（v1 同口径：
    // 两个开关同进同退；非穿透态保持关闭，幂等）。
    crate::mouse_hook::watch(cfg.click_through);
    if cfg.visible {
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    } else {
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
    resize_webview(hwnd);
    UI.with(|ui| {
        let mut state = ui.borrow_mut();
        state.config = cfg.clone();
        if let Some(webview) = &state.webview {
            let payload = config_payload(&cfg);
            let wide = HSTRING::from(payload);
            let _ = unsafe { webview.PostWebMessageAsJson(&wide) };
        }
    });
}

/// 把窗口抬到最前（控制台用）。
///
/// 三步缺一不可：`SW_RESTORE`（最小化时也要恢复）、抬 z 序、`SetForegroundWindow`
/// （真正拿到焦点）。跨进程调用前调用方还得先 `AllowSetForegroundWindow(ASFW_ANY)`。
pub(super) fn raise_foreground(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        // 置顶再取消置顶 = 「插到最上层但不改样式」的常规做法。
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SET_WINDOW_POS_FLAGS(0x0001 | 0x0002), // SWP_NOSIZE | SWP_NOMOVE
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SET_WINDOW_POS_FLAGS(0x0001 | 0x0002),
        );
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = UpdateWindow(hwnd);
    }
}

pub(super) fn set_click_through_style(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut next = WINDOW_EX_STYLE(ex as u32);
        if on {
            next |= WS_EX_TRANSPARENT | WS_EX_LAYERED;
        } else {
            next &= !(WS_EX_TRANSPARENT | WS_EX_LAYERED);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next.0 as isize);
        if on {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
    }
}

pub(super) fn resize_webview(hwnd: HWND) {
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    UI.with(|ui| {
        let state = ui.borrow();
        if let Some(env) = &state.environment {
            let _ = env; // 环境只用于创建响应；这里只调控制器。
        }
        if let Some(webview) = &state.webview {
            // 控制器随 webview 一起取（见 UiState::controller）。
            let _ = webview;
        }
    });
    if let Some(controller) = CONTROLLER.with(|c| c.borrow().clone()) {
        let _ = unsafe {
            controller.SetBounds(RECT {
                left: 0,
                top: 0,
                right: client.right,
                bottom: client.bottom,
            })
        };
    }
}

thread_local! {
    pub(super) static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
}

/// 自定义源：`https://lunac.pet/...`。
pub(super) fn serve(uri: &str, cfg: &PetConfig) -> (u16, &'static str, Vec<u8>) {
    let path = uri
        .strip_prefix(HOST_ORIGIN)
        .unwrap_or(uri)
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    if path == "/host.html" || path == "/" || path.is_empty() {
        return (200, "text/html; charset=utf-8", HOST_HTML.as_bytes().to_vec());
    }
    if let Some(rest) = path.strip_prefix("/engine/") {
        let engine_dir = crate::paths::plugin_asset(&exe_root(), "pet", "engine");
        // P0-1：路径越界（`..` / 绝对路径 / 盘符 / UNC）一律 403，不落到读文件。
        // 「文件不存在」必须是 404 且 body 点名 `<exe>\plugins\pet\engine\<rest>`：
        // 引擎没装时用户看到的应是「缺哪个文件」，不是一句会被误读成「被拦截」的 403。
        let file = match safe_engine_asset(&engine_dir, rest) {
            Ok(file) => file,
            Err(EngineAssetError::Traversal) => {
                return (403, "text/plain; charset=utf-8", b"forbidden".to_vec())
            }
            Err(EngineAssetError::Missing) => {
                let hint = engine_dir.join(rest).to_string_lossy().to_string();
                let body = format!(
                    "engine asset not found: extensions/market/pet/engine/{rest} (expected at {hint})"
                );
                return (404, "text/plain; charset=utf-8", body.into_bytes());
            }
        };
        return match std::fs::read(&file) {
            Ok(bytes) => (200, mime_of(&file), bytes),
            Err(_) => {
                let body = format!(
                    "engine asset not found: extensions/market/pet/engine/{rest} (read failed)"
                );
                (404, "text/plain; charset=utf-8", body.into_bytes())
            }
        };
    }
    if let Some(hex) = path.strip_prefix("/fs/") {
        let Some(file) = decode_fs_path(hex) else {
            return (403, "text/plain; charset=utf-8", b"forbidden".to_vec());
        };
        if !path_allowed(cfg, &file) {
            return (403, "text/plain; charset=utf-8", b"forbidden".to_vec());
        }
        return match std::fs::read(&file) {
            Ok(bytes) => {
                // `.exp3.json` 要补一层小写别名，否则**热键的分层表情永远不生效**。
                //
                // 引擎里有两条读表情参数的路径，字段大小写不一致：
                //   · 真正的表达式解析读 `Parameters[].Id / Value / Blend`（Live2D 库原文）；
                //   · 热键 / 叠加层走 `setExpressionLayer`，那条路读 `id / value / blend`。
                // 页面把 exp3 原文（大写）直接交给 `setExpressionLayer`，于是每一条都
                // 取到 `undefined` 而被 `continue` 跳过 —— 开关翻了、状态也存了，
                // 模型一动不动。这里给每个参数**追加**小写别名（大写原样保留，
                // 库那边照常读），两条路径就都能读到。
                let body = normalize_exp3_parameter_keys(&file, bytes);
                (200, mime_of(&file), body)
            }
            Err(_) => (404, "text/plain; charset=utf-8", b"not found".to_vec()),
        };
    }
    (404, "text/plain; charset=utf-8", b"not found".to_vec())
}

pub(super) fn install_webview(hwnd: HWND, page_url: &str) -> Result<(), HostError> {
    let udf = crate::paths::webview2_cache_dir(&exe_root()).join("pet");
    let _ = std::fs::create_dir_all(&udf);

    let environment = {
        let (tx, rx) = std::sync::mpsc::channel();
        let options: ICoreWebView2EnvironmentOptions =
            CoreWebView2EnvironmentOptions::default().into();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &HSTRING::from(udf.to_string_lossy().to_string()),
                    &options,
                    &handler,
                )
                .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |error, env| {
                error?;
                // COM 回调里**绝不** panic：`expect` 跨 ABI 展开就是未定义行为。
                // 对端可能已经放弃等待（`rx` 已 drop），丢弃发送失败是正常结局。
                let _ = tx.send(env.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                Ok(())
            }),
        )?;
        rx.recv().map_err(|_| HostError::Recv)??
    };

    // 资源处理器 / 状态缓存都要用 environment；控制器闭包会 move 掉它，先克隆两份。
    let env_for_state = environment.clone();
    let env_for_handler = environment.clone();
    let controller = {
        let (tx, rx) = std::sync::mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                environment
                    .CreateCoreWebView2Controller(hwnd, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |error, controller| {
                error?;
                // 同 environment 回调：COM 回调跨 ABI，任何 panic 都是 UB。
                let _ = tx.send(controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                Ok(())
            }),
        )?;
        rx.recv().map_err(|_| HostError::Recv)??
    };

    let webview = unsafe { controller.CoreWebView2()? };
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    unsafe {
        // 透明背景只在显示窗需要；控制台是不透明面板，给它 alpha=0 会看见桌面透过来。
        if !is_console_window(hwnd) {
            let controller2: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller2 =
                controller.cast()?;
            controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                R: 0,
                G: 0,
                B: 0,
                A: 0,
            })?;
        }
        controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: client.right,
            bottom: client.bottom,
        })?;
        controller.SetIsVisible(true)?;
        let settings = webview.Settings()?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
    }

    // 自定义源（host 页 + 引擎 + 用户形象）。
    {
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                if let Ok(request) = unsafe { args.Request() } {
                    let mut raw_uri = windows::core::PWSTR::null();
                    if unsafe { request.Uri(&mut raw_uri) }.is_ok() {
                        let uri = webview2_com::CoTaskMemPWSTR::from(raw_uri).to_string();
                        let cfg = UI.with(|ui| ui.borrow().config.clone());
                        let (status, mime, bytes) = serve(&uri, &cfg);
                        let headers = HSTRING::from(format!(
                            "Content-Type: {mime}\r\nCache-Control: no-store\r\n"
                        ));
                        let stream = unsafe { SHCreateMemStream(Some(&bytes)) };
                        if let Ok(response) = unsafe {
                            env_for_handler.CreateWebResourceResponse(
                                stream.as_ref(),
                                status as i32,
                                &HSTRING::from(if status == 200 { "OK" } else { "Error" }),
                                &headers,
                            )
                        } {
                            let _ = unsafe { args.SetResponse(&response) };
                        }
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe {
            webview.AddWebResourceRequestedFilter(
                &HSTRING::from(format!("{HOST_ORIGIN}/*")),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            )?;
            webview.add_WebResourceRequested(&handler, &mut token)?;
        }
    }

    // 页面消息：拖动 / 缩放 / 右键菜单 / 就绪。
    {
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut raw = windows::core::PWSTR::null();
                if unsafe { args.WebMessageAsJson(&mut raw) }.is_ok() {
                    let message = webview2_com::CoTaskMemPWSTR::from(raw).to_string();
                    if let Ok(value) = serde_json::from_str::<Value>(&message) {
                        handle_page_message(hwnd, &value);
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_WebMessageReceived(&handler, &mut token)? };
    }

    // 渲染进程崩了（GPU / 内存爆掉 / 驱动重置）：WebView2 只剩一块白窗，
    // 用户看到的是「桌宠消失」或「控制台空白」。这里**就地重建**：
    //   1. 把当前窗口重新 `PostMessageW(WM_PET_REBUILD)` 给自己 —— 重建必须在
    //      消息泵线程上做，回调里直接重建会踩 WebView2 重入；
    //   2. 标一个 `rebuilding` 防止一次崩溃触发 N 次重建。
    {
        let hwnd_raw = hwnd.0 as isize;
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(0);
            let kind = match args {
                Some(args) => unsafe {
                    let _ = args.ProcessFailedKind(&mut kind);
                    kind.0
                },
                None => -1,
            };
            crate::log::warn(format!(
                "[lunac-pet] WebView2 渲染进程失败（ProcessFailedKind={kind}），准备重建窗口内容"
            ));
            // COM 回调里不能 panic，也不能碰 UI 借用：只投一个消息出去。
            unsafe {
                use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                let _ = PostMessageW(
                    Some(HWND(hwnd_raw as *mut std::ffi::c_void)),
                    WM_PET_REBUILD,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_ProcessFailed(&handler, &mut token)? };
        // 回调必须活得和 webview 一样久：塞进 UI 状态里持有。
        UI.with(|ui| ui.borrow_mut().process_failed = Some(handler));
    }

    CONTROLLER.with(|c| *c.borrow_mut() = Some(controller.clone()));
    UI.with(|ui| {
        let mut state = ui.borrow_mut();
        state.webview = Some(webview.clone());
        state.environment = Some(env_for_state.clone());
    });

    unsafe {
        webview.Navigate(&HSTRING::from(page_url))?;
    }
    Ok(())
}

