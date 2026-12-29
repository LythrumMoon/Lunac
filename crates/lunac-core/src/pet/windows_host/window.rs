use super::*;

pub(super) unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // 一份 wnd_proc 服务两种窗口：显示窗（透明 Live2D）与控制台（不透明面板）。
    // 两者共用同一个类名，靠 `is_console_window(hwnd)` 分流 —— 消息号也共用，
    // 但「谁该响应」由角色决定（例如 WM_PET_DRAG 只拖显示窗）。
    let is_console = is_console_window(hwnd);
    match msg {
        // 透明窗：不要擦背景（否则会闪一块白）。控制台不透明，正常擦。
        WM_ERASEBKGND => {
            if is_console {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            LRESULT(1)
        }
        // 点桌宠不抢主窗焦点（与附件抽屉同口径）。
        // **只对显示窗**：控制台里有输入框，返回 MA_NOACTIVATE 会让用户点了
        // 文本框也打不进字（窗口永远拿不到键盘焦点）。
        WM_MOUSEACTIVATE => {
            if is_console {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            LRESULT(MA_NOACTIVATE as isize)
        }
        // 窗口尺寸变了（原生拖边 / 我们自己的 SetWindowPos）：WebView 要跟着重排，
        // 否则内容停在旧尺寸，右边和下边留黑边。
        WM_SIZE => {
            resize_webview(hwnd);
            LRESULT(0)
        }
        // 显示窗的最小 / 最大尺寸按 DPI 缩放后交给系统：没有这道，
        // 用户能把桌宠拖成一条 1px 的缝，之后再也没法用鼠标抓回来。
        WM_GETMINMAXINFO => {
            if !is_console {
                let scale = dpi_scale(hwnd);
                let info = lparam.0 as *mut MINMAXINFO;
                if !info.is_null() {
                    let min_w = (PET_WIN_W_MIN * scale).round() as i32;
                    let max_w = (PET_WIN_W_MAX * scale).round() as i32;
                    let min_h = (PET_WIN_H_MIN * scale).round() as i32;
                    let max_h = (PET_WIN_H_MAX * scale).round() as i32;
                    unsafe {
                        (*info).ptMinTrackSize = POINT { x: min_w, y: min_h };
                        (*info).ptMaxTrackSize = POINT { x: max_w, y: max_h };
                    }
                    return LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCHITTEST => {
            if is_console {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let through = UI.with(|ui| ui.borrow().config.click_through);
            if through {
                return LRESULT(HTTRANSPARENT as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_PET_BROADCAST => {
            post_queued(hwnd, is_console);
            LRESULT(0)
        }
        WM_PET_CONSOLE_SHOW => {
            if is_console {
                raise_foreground(hwnd);
            }
            LRESULT(0)
        }
        WM_PET_CONSOLE_CLOSE => {
            if is_console {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_PET_CONSOLE_DRAG => {
            if is_console {
                drag_window(hwnd);
            }
            LRESULT(0)
        }
        WM_PET_APPLY => {
            if is_console {
                // 控制台不挂 Live2D，但它的 `/fs/<hex>` 白名单同样吃 `UI.config`：
                // 换模型 / 导入新模型后必须重读，否则预览图 403。
                let cfg = load_config(&exe_root());
                UI.with(|ui| ui.borrow_mut().config = cfg.clone());
                post_console(json!({
                    "type": "apply",
                    "config": config_with_extra_motions(&cfg),
                }));
            } else {
                // CMD-062 Item 2：`wparam == 1` = 刚导入过模型，要**先**把新配置
                // 写进 `UI.config`（`/fs` 白名单据此放行），再发唯一一条带
                // `reloadModel: true` 的 `apply`。反过来做就是新纹理全 403。
                let root = exe_root();
                let cfg = load_config(&root);
                UI.with(|ui| ui.borrow_mut().config = cfg.clone());
                if wparam.0 == 1 {
                    post_to_page(config_reload_payload(&cfg));
                } else {
                    apply_config(hwnd, cfg);
                }
            }
            LRESULT(0)
        }
        WM_PET_REBUILD => {
            // WebView2 崩了：清掉旧控制器，按当前模式重新挂一次 WebView2。
            rebuild_webview(hwnd, is_console);
            LRESULT(0)
        }
        WM_PET_RELOAD_HOTKEYS => {
            // 只让显示窗那张表重注册（控制台窗没有热键表）。
            if !is_console {
                let count = reload_hotkeys();
                post_console(json!({ "type": "hotkeys-reloaded", "count": count }));
            }
            LRESULT(0)
        }
        WM_PET_PROACTIVE_TICK => {
            // 调度线程只投这个号：抓屏在这里做（GDI + 当前会话）。
            if !is_console {
                fire_proactive(if wparam.0 == 1 { "idle-return" } else { "switch" });
            }
            LRESULT(0)
        }
        WM_PET_CONTEXT_MENU => {
            // 原生弹出菜单必须在窗口线程里跑，而且**不能**在 WebView2 的 COM
            // 回调里直接调：`TrackPopupMenuEx` 自带消息泵，会把回调堵死。
            if !is_console {
                let at = CONTEXT_MENU_AT
                    .lock()
                    .ok()
                    .and_then(|mut slot| slot.take())
                    .map(|(x, y)| POINT { x, y });
                show_context_menu(hwnd, at);
            }
            LRESULT(0)
        }
        WM_MEASUREITEM => measure_owner_menu(lparam.0),
        WM_DRAWITEM => draw_owner_menu(lparam.0),
        WM_PET_SHOW => {
            if !is_console {
                // 被别的应用压住时 Form 级 ShowWindow 不会把它带到前面：
                // SHOWNOACTIVATE（不抢焦点）+ 抬 z 序（topmost ? TOPMOST : TOP）。
                let cfg = UI.with(|ui| ui.borrow().config.clone());
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                let insert = if cfg.topmost { HWND_TOPMOST } else { HWND_TOP };
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(insert),
                        0,
                        0,
                        0,
                        0,
                        SET_WINDOW_POS_FLAGS(0x0001 | 0x0002 | 0x0010), // NOSIZE|NOMOVE|NOACTIVATE
                    )
                };
            }
            UI.with(|ui| ui.borrow_mut().config.visible = true);
            unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_VISIBILITY, WPARAM(1), LPARAM(0)); }
            LRESULT(0)
        }
        WM_PET_HIDE => {
            // 藏桌宠只藏显示窗：控制台是用户自己开的工具窗，不该被一起藏掉
            // （否则「隐藏桌宠」会把正在改配置的控制台也关没了）。
            if !is_console {
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            UI.with(|ui| ui.borrow_mut().config.visible = false);
            unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_VISIBILITY, WPARAM(0), LPARAM(0)); }
            LRESULT(0)
        }
        WM_PET_RESET_POS => {
            let cfg = UI.with(|ui| ui.borrow().config.clone());
            let scale = dpi_scale(hwnd);
            let (x, y, w, h) = default_rect(&cfg, scale);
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
            save_position(hwnd);
            // 位置重置会同时改尺寸（回默认 320×510）：WebView 不跟着重排
            // 就会在新窗口右下角留一块没内容的白区。
            resize_webview(hwnd);
            LRESULT(0)
        }
        WM_PET_DRAG => {
            drag_window(hwnd);
            LRESULT(0)
        }
        // 拖右下角改尺寸（CMD-035 Item 1）：页面只报相对位移，宿主改窗口，
        // 落盘由紧随其后的 WM_PET_RESIZE_END 一次做完（拖动中不写盘）。
        WM_PET_RESIZE => {
            if !is_console {
                let (dx, dy) = RESIZE_DELTA.with(|d| {
                    let mut slot = d.borrow_mut();
                    let value = *slot;
                    *slot = (0, 0);
                    value
                });
                if dx != 0 || dy != 0 {
                    resize_by(hwnd, dx, dy);
                }
            }
            LRESULT(0)
        }
        WM_PET_RESIZE_END => {
            if !is_console {
                save_window_size(hwnd);
                resize_webview(hwnd);
            }
            LRESULT(0)
        }
        // 8 方向原生缩放：页面报方向，这里让系统自己接管拖拽循环。
        // `WM_NCLBUTTONDOWN` + 边角码之后由 Windows 处理鼠标捕获，
        // 光标移到窗口外也不会断（这是网页自己算位移做不到的）。
        WM_PET_RESIZE_EDGE => {
            if !is_console {
                let ht = wparam.0 as u32;
                let known = [
                    HT_EDGE_LEFT,
                    HT_EDGE_RIGHT,
                    HT_EDGE_TOP,
                    HT_EDGE_TOPLEFT,
                    HT_EDGE_TOPRIGHT,
                    HT_EDGE_BOTTOM,
                    HT_EDGE_BOTTOMLEFT,
                    HT_EDGE_BOTTOMRIGHT,
                ];
                if known.contains(&ht) {
                    unsafe {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                        let _ = SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            Some(WPARAM(ht as usize)),
                            Some(LPARAM(0)),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_PET_VISIBILITY => {
            // 隐藏 / 显示时让页面停 / 续 WebGL 循环（看不见的桌宠不该继续吃 GPU）。
            if !is_console {
                let visible = UI.with(|ui| ui.borrow().config.visible);
                post_to_page(json!({ "type": "visibility", "visible": visible }));
            }
            LRESULT(0)
        }
        WM_PET_DEBUG => {
            let messages = PET_DEBUG_OUT
                .lock()
                .map(|mut queue| std::mem::take(&mut *queue))
                .unwrap_or_default();
            UI.with(|ui| {
                if let Some(webview) = &ui.borrow().webview {
                    for payload in &messages {
                        let wide = HSTRING::from(payload.as_str());
                        let _ = unsafe { webview.PostWebMessageAsJson(&wide) };
                    }
                }
            });
            LRESULT(0)
        }
        WM_PET_ALT_RCLICK => {
            // CMD-076 Item 4：穿透态下页面收不到任何鼠标消息，Alt+右键由全局钩子
            // 旁听后在**窗口线程**里直接弹原生菜单（坐标就是钩子报的屏幕坐标）。
            // 一队列多点时只取第一条落在窗口矩形里的：连按右键不该连弹好几个菜单。
            let points = ALT_RCLICKS
                .lock()
                .map(|mut queue| std::mem::take(&mut *queue))
                .unwrap_or_default();
            let mut rect = RECT::default();
            let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
            for (sx, sy) in points {
                if sx < rect.left || sx > rect.right || sy < rect.top || sy > rect.bottom {
                    continue;
                }
                // 记下这一击的屏幕坐标，再走统一的 `WM_PET_CONTEXT_MENU` 消息：
                // 菜单本体永远在窗口线程里弹（不能在钩子线程 / COM 回调里）。
                if let Ok(mut slot) = CONTEXT_MENU_AT.lock() {
                    *slot = Some((sx, sy));
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(hwnd),
                        WM_PET_CONTEXT_MENU,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                break;
            }
            LRESULT(0)
        }
        WM_PET_QUIT => {
            PET_OPEN.store(false, Ordering::SeqCst);
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            // 控制台的位置**不落盘**：它是一块临时工具窗，桌面宠的位置口径。
            // 显示窗拖完（位置或原生边框）就把两项都记住：只记位置的话，
            // 用户拖边改完尺寸下次开窗会跳回旧尺寸。
            if !is_console {
                save_position(hwnd);
                save_window_size(hwnd);
                resize_webview(hwnd);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            // 全局热键（CMD-055 Item 4）：只处理显示窗那张表，控制台窗不重复执行。
            if !is_console {
                let id = wparam.0 as i32;
                if let Some(index) = hotkey_index_of(id) {
                    let entry = hotkey_entry_at(index).unwrap_or(Value::Null);
                    let action = entry.get("action").cloned().unwrap_or(Value::Null);
                    // 开关就是闸门：一次性动作（唤起输入条 / 开控制台 / 退出）关着时
                    // 按下去什么都不做；有状态动作见下面 CMD-076 的翻转语义。
                    let armed = entry
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if is_one_shot_hotkey(&action) {
                        if !armed {
                            return LRESULT(0);
                        }
                        let _ = run_hotkey_host_action(&action);
                        return LRESULT(0);
                    }
                    // CMD-076 Item 3：**控制台没开也要能翻开关**。
                    //
                    // 以前 `!armed` 直接 return，于是停用状态的热键永远按不亮；
                    // 而且按下只翻内存效果态、不写盘，控制台再开时开关显示的还是旧值。
                    // 现在按一下就把这条的 `enabled` 落盘翻转，立即套上 / 撤下：
                    //   · 表情 / 参数 / 动作 / 链 → 投 `hotkey-toggle` 给显示窗；
                    //   · 穿透等窗口类动作 → `run_hotkey_host_action` 自己落地。
                    let next = !armed;
                    set_hotkey_effect(index, next);
                    let persisted = persist_hotkey_enabled(index, &entry, next);
                    if !run_hotkey_host_action(&action) {
                        post_to_page(json!({
                            "type": "hotkey-toggle",
                            "active": next,
                            "action": action,
                        }));
                    }
                    // 控制台开着就同步整表（页面只认盘上的 `enabled`，不能只发单条）。
                    if let Some(list) = persisted {
                        post_console(json!({
                            "type": "hotkeys",
                            "hotkeys": list,
                            "saved": true,
                        }));
                    }
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // COM 控制器必须在窗口线程里显式释放，否则 msedgewebview2 进程会留下
            // （Item 5 的「零泄漏」要求两个窗口都这么做）。
            release_webview();
            forget_broadcast_cursor(hwnd.0 as isize);
            if is_console {
                CONSOLE_OPEN.store(false, Ordering::SeqCst);
                CONSOLE_HWND.store(0, Ordering::SeqCst);
                // 控制台窗自带消息泵（自己的线程）：关掉它就结束那个线程。
                PostQuitMessage(0);
                return LRESULT(0);
            }
            PET_OPEN.store(false, Ordering::SeqCst);
            PET_HWND.store(0, Ordering::SeqCst);
            // 窗口没了必须注销全局热键：留着 id 会让下一次 `RegisterHotKey` 失败。
            unregister_hotkeys(hwnd.0 as usize);
            // CMD-062 Item 1：主动反应调度线程跟着窗口一起收（下一个 3 秒周期自己退出）。
            stop_proactive_worker();
            // 桌宠显示窗退出 = 整套桌宠退出：一起关控制台，别剩孤窗。
            close_console();
            // 进程内不得留悬挂钩子：回调是本进程的静态函数，卸载后系统打过来就崩。
            crate::mouse_hook::stop();
            push_event(json!({ "type": "closed" }));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// 这个 hwnd 是不是控制台窗（控制台只有一个，比对静态句柄即可）。
pub(super) fn is_console_window(hwnd: HWND) -> bool {
    let console = CONSOLE_HWND.load(Ordering::SeqCst);
    console != 0 && hwnd.0 as isize == console
}

/// 把广播队列里「还没给本窗口投递过」的消息灌进本窗口的 WebView。
pub(super) fn post_queued(hwnd: HWND, is_console: bool) {
    let payloads = drain_broadcast(hwnd.0 as isize, is_console);
    if payloads.is_empty() {
        return;
    }
    UI.with(|ui| {
        let state = ui.borrow();
        let Some(webview) = &state.webview else {
            return;
        };
        for payload in payloads {
            let _ = unsafe { webview.PostWebMessageAsJson(&HSTRING::from(payload)) };
        }
    });
}

/// 直接往**当前窗口**的页面投一条消息（不走广播队列）。
///
/// 只用于「这个窗口自己的状态」（可见性、尺寸回执），跨窗的东西仍走
/// [`broadcast_value`]：那份有代次与队列，两个窗口各取自己那份。
pub(super) fn post_to_page(value: Value) {
    let payload = value.to_string();
    UI.with(|ui| {
        let state = ui.borrow();
        if let Some(webview) = &state.webview {
            let _ = unsafe { webview.PostWebMessageAsJson(&HSTRING::from(payload)) };
        }
    });
}

/// 显式释放 WebView2 控制器（`WM_DESTROY` 里调，两个窗口都调）。
pub(super) fn release_webview() {        // 先 Close 控制器再放引用：只放引用的话 WebView2 可能留一个空窗进程。
    if let Some(controller) = CONTROLLER.with(|c| c.borrow_mut().take()) {
        let _ = unsafe { controller.Close() };
    }
    UI.with(|ui| {
        let mut state = ui.borrow_mut();
        state.webview = None;
        state.environment = None;
        state.process_failed = None;
        state.page_ready = false;
    });
}

pub(super) fn save_position(hwnd: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.pos_x = Some(rect.left);
    cfg.pos_y = Some(rect.top);
    let _ = save_config(&root, &cfg);
    UI.with(|ui| ui.borrow_mut().config = cfg.clone());
    push_event(json!({ "type": "config", "config": cfg }));
}

pub(super) fn drag_window(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
        let _ = SendMessageW(
            hwnd,
            WM_NCLBUTTONDOWN,
            Some(WPARAM(2)), // HTCAPTION
            Some(LPARAM(0)),
        );
    }
}

/// 把窗口按「逻辑像素」位移量改大 / 改小（拖右下角）。
///
/// 页面给的是 CSS 像素：乘 DPI 缩放换成物理像素。宽高都要夹到
/// [`PET_WIN_W_MIN`]..[`PET_WIN_W_MAX`] / [`PET_WIN_H_MIN`]..[`PET_WIN_H_MAX`]，
/// 避免拖成一条缝就再也抓不住把手。
pub(super) fn resize_by(hwnd: HWND, dx: i32, dy: i32) {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let scale = dpi_scale(hwnd);
    let min_w = (PET_WIN_W_MIN * scale).round() as i32;
    let max_w = (PET_WIN_W_MAX * scale).round() as i32;
    let min_h = (PET_WIN_H_MIN * scale).round() as i32;
    let max_h = (PET_WIN_H_MAX * scale).round() as i32;
    let want_w = (rect.right - rect.left) + ((dx as f64) * scale).round() as i32;
    let want_h = (rect.bottom - rect.top) + ((dy as f64) * scale).round() as i32;
    let width = want_w.clamp(min_w, max_w);
    let height = want_h.clamp(min_h, max_h);
    if width == rect.right - rect.left && height == rect.bottom - rect.top {
        return;
    }
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            width,
            height,
            // **不能带 SWP_NOSIZE（0x0001）**：带上它 `cx/cy` 会被整个忽略，
            // 窗口尺寸永远不变（这就是「拖右下角没反应」的根因）。
            SET_WINDOW_POS_FLAGS(0x0002 | 0x0004 | 0x0010), // NOMOVE|NOZORDER|NOACTIVATE
        )
    };
    resize_webview(hwnd);
}

/// 松手后把当前窗口尺寸按「逻辑像素」落进配置。
pub(super) fn save_window_size(hwnd: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let scale = dpi_scale(hwnd);
    let w = ((rect.right - rect.left) as f64 / scale).round();
    let h = ((rect.bottom - rect.top) as f64 / scale).round();
    if !(w.is_finite() && h.is_finite()) {
        return;
    }
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.win_w = w.clamp(PET_WIN_W_MIN, PET_WIN_W_MAX);
    // 上下限都要夹：只 `max(min)` 会存进一个超大的高度，
    // 下次开窗 `apply_config` 直接按它摆，屏幕装不下。
    cfg.win_h = h.clamp(PET_WIN_H_MIN, PET_WIN_H_MAX);
    let _ = save_config(&root, &cfg);
    UI.with(|ui| ui.borrow_mut().config = cfg.clone());
    push_event(json!({ "type": "config", "config": cfg }));
}

