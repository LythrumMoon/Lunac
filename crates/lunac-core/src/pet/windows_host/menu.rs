use super::*;

pub(super) fn apply_from_disk(hwnd: HWND) {
    let root = exe_root();
    let cfg = load_config(&root);
    apply_config(hwnd, cfg);
}

/// 一条 owner-draw 菜单项的绘制数据（CMD-076 Item 4）。
///
/// `TrackPopupMenuEx` 是同步阻塞调用，菜单显示期间这份数据必须一直活着：调用方
/// 用 `Vec<Box<MenuDrawItem>>` 持有，把 `&MenuDrawItem` 的地址塞进 `dwItemData`。
pub(super) struct MenuDrawItem {
    label: String,
    checked: bool,
    separator: bool,
    submenu: bool,
}

/// 原生菜单行高（物理像素）：随窗口 DPI 缩放，`WM_MEASUREITEM` 里读它。
pub(super) static MENU_ITEM_HEIGHT: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(28);

/// `dwItemData` → 绘制数据。指针只在 `TrackPopupMenuEx` 返回前有效。
pub(super) unsafe fn menu_draw_item(ptr: usize) -> Option<&'static MenuDrawItem> {
    if ptr == 0 {
        None
    } else {
        Some(&*(ptr as *const MenuDrawItem))
    }
}

pub(super) fn push_menu_item(
    items: &mut Vec<Box<MenuDrawItem>>,
    label: &str,
    checked: bool,
    separator: bool,
    submenu: bool,
) -> usize {
    let item = Box::new(MenuDrawItem {
        label: label.to_string(),
        checked,
        separator,
        submenu,
    });
    let data = &*item as *const MenuDrawItem as usize;
    items.push(item);
    data
}

/// 插入一条 owner-draw 菜单项（位置追加）。
pub(super) fn insert_owner_item(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: usize,
    data: usize,
    popup: Option<windows::Win32::UI::WindowsAndMessaging::HMENU>,
    disabled: bool,
) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, InsertMenuItemW, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
        MIIM_SUBMENU, MFS_DISABLED, MFT_OWNERDRAW, MENUITEMINFOW,
    };
    let mut info = MENUITEMINFOW::default();
    info.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
    info.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA;
    info.fType = MFT_OWNERDRAW;
    info.wID = id as u32;
    info.dwItemData = data;
    if let Some(sub) = popup {
        info.fMask |= MIIM_SUBMENU;
        info.hSubMenu = sub;
    }
    if disabled {
        info.fMask |= MIIM_STATE;
        info.fState = MFS_DISABLED;
    }
    let position = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
    let _ = unsafe { InsertMenuItemW(menu, position, true, &info) };
}

/// `WM_MEASUREITEM`：按文字宽度定菜单宽度，行高来自 [`MENU_ITEM_HEIGHT`]。
pub(super) fn measure_owner_menu(lparam: isize) -> LRESULT {
    if lparam == 0 {
        return LRESULT(0);
    }
    let mis = unsafe { &mut *(lparam as *mut MEASUREITEMSTRUCT) };
    if mis.CtlType != ODT_MENU {
        return LRESULT(0);
    }
    let Some(item) = (unsafe { menu_draw_item(mis.itemData) }) else {
        return LRESULT(0);
    };
    let line = MENU_ITEM_HEIGHT.load(Ordering::SeqCst).max(18);
    if item.separator {
        mis.itemHeight = (line / 3).max(6);
        mis.itemWidth = (line * 7).max(160);
        return LRESULT(1);
    }
    mis.itemHeight = line;
    let mut text: Vec<u16> = item.label.encode_utf16().collect();
    let mut size = SIZE::default();
    unsafe {
        let hdc = GetDC(None);
        if !hdc.is_invalid() {
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let old = SelectObject(hdc, font);
            let _ = GetTextExtentPoint32W(hdc, &mut text, &mut size);
            SelectObject(hdc, old);
            let _ = ReleaseDC(None, hdc);
        }
    }
    // 左侧勾选位 28 + 右侧子菜单箭头 22 + 左右内边距。
    mis.itemWidth = (size.cx.max(0) as u32 + 62).max(line * 7);
    LRESULT(1)
}

/// `WM_DRAWITEM`：Lunac 深石墨配色（背景 / 悬停 / 文字 / 勾选 / 分隔线）。
pub(super) fn draw_owner_menu(lparam: isize) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, HMENU};
    if lparam == 0 {
        return LRESULT(0);
    }
    let dis = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
    if dis.CtlType != ODT_MENU {
        return LRESULT(0);
    }
    let Some(item) = (unsafe { menu_draw_item(dis.itemData) }) else {
        return LRESULT(1);
    };
    let selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    // #1A1B1E / #2A2D36 / #2C2E33 / #ECEEF2（COLORREF 是 0x00BBGGRR）。
    let bg: u32 = if selected { 0x0036_2D2A } else { 0x001E_1B1A };
    let border: u32 = 0x0033_2E2C;
    let text: u32 = 0x00F2_EEEC;
    let hdc = dis.hDC;
    unsafe {
        let brush = CreateSolidBrush(COLORREF(bg));
        let _ = FillRect(hdc, &dis.rcItem, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        // 外框（#2C2E33）：菜单每一项都铺满整个菜单宽度，所以首项画上边、
        // 末项画下边、每项画左右 1px，合起来就是一圈细边框（比系统浅色描边贴合）。
        let edge = CreateSolidBrush(COLORREF(border));
        let is_first = dis.itemID == 0;
        let count = GetMenuItemCount(Some(HMENU(dis.hwndItem.0)));
        let is_last = count > 0 && dis.itemID as i32 + 1 == count;
        let left_line = RECT {
            left: dis.rcItem.left,
            top: dis.rcItem.top,
            right: dis.rcItem.left + 1,
            bottom: dis.rcItem.bottom,
        };
        let right_line = RECT {
            left: dis.rcItem.right - 1,
            top: dis.rcItem.top,
            right: dis.rcItem.right,
            bottom: dis.rcItem.bottom,
        };
        let _ = FillRect(hdc, &left_line, edge);
        let _ = FillRect(hdc, &right_line, edge);
        if is_first {
            let top_line = RECT {
                left: dis.rcItem.left,
                top: dis.rcItem.top,
                right: dis.rcItem.right,
                bottom: dis.rcItem.top + 1,
            };
            let _ = FillRect(hdc, &top_line, edge);
        }
        if is_last {
            let bottom_line = RECT {
                left: dis.rcItem.left,
                top: dis.rcItem.bottom - 1,
                right: dis.rcItem.right,
                bottom: dis.rcItem.bottom,
            };
            let _ = FillRect(hdc, &bottom_line, edge);
        }
        let _ = DeleteObject(HGDIOBJ(edge.0));
        if item.separator {
            let y = (dis.rcItem.top + dis.rcItem.bottom) / 2;
            let line = RECT {
                left: dis.rcItem.left + 10,
                top: y,
                right: dis.rcItem.right - 10,
                bottom: y + 1,
            };
            let brush = CreateSolidBrush(COLORREF(border));
            let _ = FillRect(hdc, &line, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            return LRESULT(1);
        }
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(text));
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let old = SelectObject(hdc, font);
        let mid = (dis.rcItem.top + dis.rcItem.bottom) / 2;
        if item.checked {
            // 勾选：两段折线（不用 emoji / 字体符号，GDI 自己画）。
            let pen = CreatePen(PS_SOLID, 2, COLORREF(text));
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let left = dis.rcItem.left + 10;
            let _ = MoveToEx(hdc, left, mid, None);
            let _ = LineTo(hdc, left + 3, mid + 3);
            let _ = LineTo(hdc, left + 8, mid - 4);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        let mut text_rect = RECT {
            left: dis.rcItem.left + 28,
            top: dis.rcItem.top,
            right: dis.rcItem.right - 20,
            bottom: dis.rcItem.bottom,
        };
        let mut label: Vec<u16> = item.label.encode_utf16().collect();
        let _ = DrawTextW(
            hdc,
            &mut label,
            &mut text_rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if item.submenu {
            let pen = CreatePen(PS_SOLID, 1, COLORREF(text));
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let x = dis.rcItem.right - 12;
            let _ = MoveToEx(hdc, x - 4, mid - 4, None);
            let _ = LineTo(hdc, x, mid);
            let _ = LineTo(hdc, x - 4, mid + 4);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        SelectObject(hdc, old);
    }
    LRESULT(1)
}

/// 原生右键菜单（CMD-062 Item 4；CMD-076 Item 4 升级为 Lunac 深色 owner-draw）。
///
/// 之前在 WebView 里画 HTML 菜单：桌宠窗只有 300×500 出头，菜单贴边时整块落到
/// 窗外被裁掉，用户既点不到也看不出它去哪了。原生菜单由系统负责贴边翻转，
/// 而且天然画在窗口之外；`MFT_OWNERDRAW` 让我们完全接管配色（系统浅色菜单在
/// 深石墨桌宠旁边很突兀）。
///
/// 直接 `PostMessageW(hwnd, WM_NULL)` 收尾：`TrackPopupMenuEx` 会留下一条未
/// 处理的消息，不补这一下 WebView2 之后的输入会像「卡了一下」。
pub(super) fn show_context_menu(hwnd: HWND, at: Option<POINT>) {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetMenuInfo,
        TrackPopupMenuEx, MENUINFO, MIM_APPLYTOSUBMENUS, MIM_BACKGROUND, TPM_LEFTALIGN,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_NULL,
    };
    // 菜单项 id：与 v1 无关，只是本函数内部的编号。
    const ID_CONSOLE: usize = 1;
    const ID_TOPMOST: usize = 2;
    const ID_THROUGH: usize = 3;
    const ID_RESET_SHAPE: usize = 4;
    const ID_RESET_POS: usize = 5;
    const ID_PROACTIVE: usize = 6;
    const ID_RELOAD: usize = 7;
    const ID_CHANGE: usize = 8;
    const ID_QUIT: usize = 9;

    let cfg = UI.with(|ui| ui.borrow().config.clone());
    let mut keep: Vec<Box<MenuDrawItem>> = Vec::new();
    MENU_ITEM_HEIGHT.store(
        (28.0 * dpi_scale(hwnd)).round().clamp(24.0, 64.0) as u32,
        Ordering::SeqCst,
    );
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let Ok(sub) = CreatePopupMenu() else {
            let _ = DestroyMenu(menu);
            return;
        };
        // 子菜单：置顶 / 穿透 / 两个重置。
        let data = push_menu_item(&mut keep, "置顶", cfg.topmost, false, false);
        insert_owner_item(sub, ID_TOPMOST, data, None, false);
        let data = push_menu_item(&mut keep, "穿透", cfg.click_through, false, false);
        insert_owner_item(sub, ID_THROUGH, data, None, false);
        let data = push_menu_item(&mut keep, "重置模型大小", false, false, false);
        insert_owner_item(sub, ID_RESET_SHAPE, data, None, false);
        let data = push_menu_item(&mut keep, "重置视窗位置", false, false, false);
        insert_owner_item(sub, ID_RESET_POS, data, None, false);

        // 顶层：打开控制台 / 调整模型 / 主动反应 / 刷新模型 / 更换形象 / 关闭桌宠。
        let data = push_menu_item(&mut keep, "打开控制台", false, false, false);
        insert_owner_item(menu, ID_CONSOLE, data, None, false);
        let data = push_menu_item(&mut keep, "调整模型", false, false, true);
        insert_owner_item(menu, 0, data, Some(sub), false);
        let data = push_menu_item(&mut keep, "主动反应", false, false, false);
        insert_owner_item(menu, ID_PROACTIVE, data, None, false);
        let data = push_menu_item(&mut keep, "", false, true, false);
        insert_owner_item(menu, 0, data, None, true);
        let data = push_menu_item(&mut keep, "刷新模型", false, false, false);
        insert_owner_item(menu, ID_RELOAD, data, None, false);
        let data = push_menu_item(&mut keep, "更换形象", false, false, false);
        insert_owner_item(menu, ID_CHANGE, data, None, false);
        let data = push_menu_item(&mut keep, "", false, true, false);
        insert_owner_item(menu, 0, data, None, true);
        let data = push_menu_item(&mut keep, "关闭桌宠", false, false, false);
        insert_owner_item(menu, ID_QUIT, data, None, false);

        // 菜单边距 / 子菜单底色也吃掉（否则 owner-draw 之外会露出一圈系统白边）。
        let bg_brush = CreateSolidBrush(COLORREF(0x001E_1B1A));
        let mut info = MENUINFO::default();
        info.cbSize = std::mem::size_of::<MENUINFO>() as u32;
        info.fMask = MIM_BACKGROUND | MIM_APPLYTOSUBMENUS;
        info.hbrBack = bg_brush;
        let _ = SetMenuInfo(menu, &info);
        let _ = SetMenuInfo(sub, &info);

        let mut point = at.unwrap_or_default();
        if at.is_none() {
            let _ = GetCursorPos(&mut point);
        }
        let command = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN).0,
            point.x,
            point.y,
            hwnd,
            None,
        )
        .0 as usize;
        let _ = DestroyMenu(menu);
        let _ = DeleteObject(HGDIOBJ(bg_brush.0));
        // 见函数头：排掉 `TrackPopupMenuEx` 留下的那条空消息。
        let _ = PostMessageW(
            Some(hwnd),
            WM_NULL,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );

        match command {
            0 => {}
            ID_CONSOLE => {
                let _ = open_console();
            }
            ID_TOPMOST => {
                let _ = set_topmost(!cfg.topmost);
            }
            ID_THROUGH => {
                // CMD-076 Item 4：开启前必须确认（关闭不需要）。
                if !cfg.click_through && !confirm_click_through() {
                    return;
                }
                let _ = set_click_through(!cfg.click_through);
            }
            ID_RESET_SHAPE => {
                // CMD-062 Item 4：与页面 `reset-shape` 完全同一条落盘路径
                // （scale / offset / rotation 回默认，两个窗口都套用）。
                reset_shape_now();
            }
            ID_RESET_POS => {
                let _ = reset_position();
            }
            ID_PROACTIVE => {
                // 手动「主动反应」：与调度线程走同一条链路（抓屏 + 事件）。
                mark_proactive_interaction();
                fire_proactive("manual");
                // 立即反馈：AI 还在路上时先让气泡动一下，别让用户以为点了没反应。
                push_event(json!({ "type": "pet-proactive-now" }));
            }
            ID_RELOAD => {
                // 让显示窗强制重挂当前模型（页面用 `force=true` 绕过短路）。
                post_to_page(json!({ "type": "reload-model" }));
            }
            ID_CHANGE => {
                CONSOLE_FOCUS_MODEL.store(true, Ordering::SeqCst);
                let _ = open_console();
                post_console(json!({ "type": "focus-model" }));
            }
            ID_QUIT => {
                let _ = quit();
            }
            _ => {}
        }
    }
}

