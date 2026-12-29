use super::*;

/// 开启穿透前的确认文案（CMD-076 Item 4）。
///
/// 三处入口（控制台面板 / 原生右键菜单 / 热键）必须逐字一致：穿透开着时桌宠窗
/// 收不到鼠标，用户只能靠「Alt + 右键」把菜单叫回来 —— 不先说清楚就是把人锁在门外。
pub(crate) const CLICK_THROUGH_CONFIRM: &str =
    "开启鼠标穿透后，按住 Alt + 鼠标右键可呼出桌宠菜单，确定开启吗？";

/// 弹一个 Win32 原生确认框；只有点「是」才返回 true。
#[cfg(windows)]
pub(crate) fn confirm_click_through() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONQUESTION, MB_TOPMOST, MB_YESNO,
    };
    let text: Vec<u16> = CLICK_THROUGH_CONFIRM
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let caption: Vec<u16> = "Lunac 桌宠"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST,
        ) == IDYES
    }
}

/// 执行一条热键的**宿主侧**动作（CMD-055 Item 4 / CMD-062 Item 3）。
///
/// `motion` / `expression` / `param` / `chain` 四类要动引擎，只有页面能做：那四种
/// 由调用方投 `hotkey-toggle` 交给显示窗。剩下的窗口类动作在这里落地 ——
/// 页面没有权限自己开控制台 / 关窗口。
///
/// 返回 `true` = 这条动作已经处理完（不需要页面再执行一遍）。
pub(crate) fn run_hotkey_host_action(action: &Value) -> bool {
    let kind = action
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match kind.as_str() {
        "chat" => {
            // 热键唤起输入条（页面负责聚焦输入框）。
            send_page_message(json!({ "type": "chat-open" }));
            true
        }
        "console" => {
            let _ = open_console();
            true
        }
        "through" | "toggleThrough" => {
            let root = exe_root();
            let mut cfg = load_config(&root);
            let on = !cfg.click_through;
            // CMD-076 Item 4：开启前必须确认；取消则原地不动。
            if on && !confirm_click_through() {
                return true;
            }
            cfg.click_through = on;
            let _ = save_config(&root, &cfg);
            notify_window(WM_PET_APPLY, 0);
            true
        }
        "quit" => {
            let _ = quit();
            true
        }
        _ => false,
    }
}

// ── 窗口线程的消息号 ─────────────────────────────────────────────
pub(crate) const WM_PET_APPLY: u32 = 0x8000 + 10; // WM_APP + 10
pub(crate) const WM_PET_SHOW: u32 = 0x8000 + 11;
pub(crate) const WM_PET_HIDE: u32 = 0x8000 + 12;
pub(crate) const WM_PET_QUIT: u32 = 0x8000 + 13;
pub(crate) const WM_PET_RESET_POS: u32 = 0x8000 + 16;
pub(crate) const WM_PET_DRAG: u32 = 0x8000 + 17;
pub(crate) const WM_PET_DEBUG: u32 = 0x8000 + 18;
pub(crate) const WM_PET_ALT_RCLICK: u32 = 0x8000 + 19;
/// 「队列里有新消息，各窗口取自己那份」（两个窗口共用同一个号）。
pub(crate) const WM_PET_BROADCAST: u32 = 0x8000 + 20;
pub(crate) const WM_PET_CONSOLE_SHOW: u32 = 0x8000 + 21;
pub(crate) const WM_PET_CONSOLE_CLOSE: u32 = 0x8000 + 22;
pub(crate) const WM_PET_CONSOLE_DRAG: u32 = 0x8000 + 23;
/// WebView2 渲染进程失败 → 就地重建窗口内容（`ProcessFailed` 回调只负责投这个号）。
pub(crate) const WM_PET_REBUILD: u32 = 0x8000 + 24;
/// 拖右下角改尺寸（CMD-035 Item 1）：页面报相对位移，宿主改窗口。
pub(crate) const WM_PET_RESIZE: u32 = 0x8000 + 25;
/// 松手：把当前窗口尺寸落盘。
pub(crate) const WM_PET_RESIZE_END: u32 = 0x8000 + 26;
/// 显示 / 隐藏变化：让页面停 / 续 WebGL 循环。
pub(crate) const WM_PET_VISIBILITY: u32 = 0x8000 + 27;
/// 8 方向原生缩放：`WPARAM` 带 Win32 命中测试码（`HTTOP` 等）。
///
/// 页面只能报「用户按了哪条边」，真正在窗口外继续跟踪鼠标的是系统：
/// 收到就把这条消息改成 `WM_NCLBUTTONDOWN` 交还默认过程。
pub(crate) const WM_PET_RESIZE_EDGE: u32 = 0x8000 + 28;
/// 重读并重注册全局热键（CMD-060 Item 1 / 3）。
///
/// `RegisterHotKey` 绑的是**调用线程**的消息队列：从 Flutter 线程 / 导入线程直接调
/// `reload_hotkeys()` 注册出来的热键，显示窗永远收不到 `WM_HOTKEY`。所以导入、
/// 保存这些动作一律只投这条消息，真正注册发生在显示窗线程里。
pub(crate) const WM_PET_RELOAD_HOTKEYS: u32 = 0x8000 + 29;
/// 右键菜单（CMD-062 Item 4）：页面只报「用户按了右键」，菜单本体在窗口线程里
/// 用 Win32 原生弹出菜单画。必须走消息而不能在 WebView2 的 COM 回调里直接
/// `TrackPopupMenuEx` —— 那个调用带自己的消息泵，会把回调堵死。
pub(crate) const WM_PET_CONTEXT_MENU: u32 = 0x8000 + 30;
/// 事件驱动的主动反应（CMD-062 Item 1）：调度线程投一次「可以试试开口了」，
/// 真正的抓屏 + 推事件在窗口线程里做（抓屏要 GDI，不能压在消息回调里太久）。
pub(crate) const WM_PET_PROACTIVE_TICK: u32 = 0x8000 + 31;
// ── 全局热键（CMD-055 Item 4）──────────────────────────────────────
//
// Win32 的 `RegisterHotKey` 一次只认一个 `(id, mods, vk)`，而热键表是整表替换的：
// 所以每次「装载新表」都先把旧 id 全部 `UnregisterHotKey` 掉再逐个注册。
// 注册的 id 用 `HOTKEY_ID_BASE + 序号`，序号即热键在表里的位置 —— `WM_HOTKEY`
// 的 `wparam` 减掉基数就是那条热键的下标。
pub(crate) const HOTKEY_ID_BASE: i32 = 0x4C55; // "LU"

/// 当前已注册的热键 id → 它在热键表里的下标。
pub(crate) static HOTKEY_IDS: Mutex<Vec<(i32, usize)>> = Mutex::new(Vec::new());
/// 当前生效的热键表（`WM_HOTKEY` 收到后按 id 反查动作）。
pub(crate) static HOTKEY_TABLE: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// 「这条热键的效果是不是正套在模型上」——**只活在内存里**，不落盘（用户 2026-12-01）。
///
/// 以前把「效果」和开关的 `enabled` 当成同一个字段：按一下快捷键就翻一次 `enabled`
/// 并写盘，于是**执行动作等于改开关**，回到热键页看到开关自己变了。现在两件事分开：
/// `enabled` 只由用户在热键页改；按下快捷键只翻这份内存态，决定「套上 / 撤下」。
pub(crate) static HOTKEY_EFFECT: Mutex<Vec<bool>> = Mutex::new(Vec::new());

/// 改某条热键的内存效果态（越界静默忽略）。
pub(crate) fn set_hotkey_effect(index: usize, active: bool) {
    if let Ok(mut slot) = HOTKEY_EFFECT.lock() {
        if slot.len() <= index {
            slot.resize(index + 1, false);
        }
        slot[index] = active;
    }
}

/// 取某条热键的内存效果态（没有记录就用它的 `enabled` 兜底）。
/// （CMD-076 起按下热键走「翻转 + 落盘」，生产路径不再需要读；保留给单测口径。）
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn hotkey_effect_at(index: usize) -> bool {
    HOTKEY_EFFECT
        .lock()
        .ok()
        .and_then(|slot| slot.get(index).copied())
        .unwrap_or_else(|| {
            hotkey_entry_at(index)
                .and_then(|entry| entry.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false)
        })
}

/// 按热键表注册全局热键（旧的全部先注销）。返回成功注册的条数。
///
/// 空 `keys` / 解析不出的组合 / 被系统占用的组合一律跳过 —— 热键本身仍留在
/// 表里（页面可见、可编辑），只是按下去不会触发。
pub(crate) fn register_hotkeys(hwnd: usize, hotkeys: &[Value]) -> usize {
    #[cfg(windows)]
    use windows::Win32::Foundation::HWND;
    #[cfg(windows)]
    use windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey;
    unregister_hotkeys(hwnd);
    if let Ok(mut slot) = HOTKEY_TABLE.lock() {
        *slot = hotkeys.to_vec();
    }
    // 效果态基线 = 盘上的开关：开着的按「已套上」起步（下一次按快捷键就是撤回来）。
    if let Ok(mut slot) = HOTKEY_EFFECT.lock() {
        *slot = hotkeys
            .iter()
            .map(|entry| entry.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .collect();
    }
    if hwnd == 0 {
        return 0;
    }
    let mut ids: Vec<(i32, usize)> = Vec::new();
    for (index, entry) in hotkeys.iter().enumerate() {
        // CMD-062 Item 3：**`enabled: false` 的条目也要注册**。
        //
        // 页面的开关语义是「宿主总能收到 `WM_HOTKEY`，开 / 关由页面决定套上还是撤销」
        // （见 host.html 里那段 `hotkey-toggle` 的注释）。之前这里跳过停用条目，
        // 于是按下一条停用的热键连 `WM_HOTKEY` 都不会来 —— 开关永远打不开，
        // 表现为「按了没反应」。VTS 导进来的热键默认全是 `enabled: false`，
        // 所以整个导入结果都是死键。
        let keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
        let Some((mods, vk)) = parse_hotkey_combo(keys) else {
            continue;
        };
        let id = HOTKEY_ID_BASE + index as i32;
        #[cfg(windows)]
        {
            use windows::Win32::UI::Input::KeyboardAndMouse::HOT_KEY_MODIFIERS;
            let ok = unsafe {
                RegisterHotKey(
                    Some(HWND(hwnd as *mut std::ffi::c_void)),
                    id,
                    HOT_KEY_MODIFIERS(mods),
                    vk,
                )
            }
            .is_ok();
            if ok {
                ids.push((id, index));
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (mods, vk);
            ids.push((id, index));
        }
    }
    let count = ids.len();
    if let Ok(mut slot) = HOTKEY_IDS.lock() {
        *slot = ids;
    }
    count
}

/// 注销当前所有已注册的全局热键（窗口销毁 / 重新注册前调）。
pub(crate) fn unregister_hotkeys(hwnd: usize) {
    #[cfg(windows)]
    use windows::Win32::Foundation::HWND;
    #[cfg(windows)]
    use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
    let ids = HOTKEY_IDS.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
    if hwnd == 0 {
        return;
    }
    for (id, _) in ids {
        #[cfg(windows)]
        {
            let _ = unsafe { UnregisterHotKey(Some(HWND(hwnd as *mut std::ffi::c_void)), id) };
        }
        #[cfg(not(windows))]
        {
            let _ = id;
        }
    }
}

/// `WM_HOTKEY` 的 `wparam` → 那条热键在表里的下标。
pub(crate) fn hotkey_index_of(id: i32) -> Option<usize> {
    HOTKEY_IDS
        .lock()
        .ok()?
        .iter()
        .find(|(registered, _)| *registered == id)
        .map(|(_, index)| *index)
}

/// 这条热键是不是「按一下就完事」的一次性动作（CMD-063）。
///
/// `chat` / `console` / `quit` 只执行、不翻 `enabled`；`expression` / `param` /
/// `motion` / `chain` 与穿透都是有状态的开关，照旧按一下切一次。
/// 认不出 `type` 的一律按开关处理——老配置里没有 `type` 的条目不会因此变成死键。
pub(crate) fn is_one_shot_hotkey(action: &Value) -> bool {
    matches!(
        action.get("type").and_then(Value::as_str).unwrap_or(""),
        "chat" | "console" | "quit"
    )
}

/// 按下某条热键时要执行的动作（`WM_HOTKEY` 分支调它）。
pub(crate) fn hotkey_entry_at(index: usize) -> Option<Value> {
    HOTKEY_TABLE.lock().ok()?.get(index).cloned()
}

/// 把某条热键的 `enabled` 翻转结果落盘（CMD-076 Item 3）。
///
/// 控制台没开时热键也必须能「开 / 关」：以前只翻内存里的效果态，控制台一开又从
/// 盘上读回旧开关，模型正套着表情、页面开关却显示关 —— 用户以为热键坏了。
/// 这里复用单条 `set_hotkey_enabled`（读盘 → 改这一条 → 写盘），成功返回新整表
/// （窗口线程顺手推给控制台，若开着就立刻同步）。写盘失败只记日志，效果仍照常套用。
pub(crate) fn persist_hotkey_enabled(index: usize, entry: &Value, active: bool) -> Option<Vec<Value>> {
    let root = exe_root();
    let cfg = load_config(&root);
    let dir = pet_model_dir(&cfg.model).ok()?;
    let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    let keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
    let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
    match set_hotkey_enabled(&dir, id, keys, name, active) {
        Ok(list) => {
            crate::log::info(format!(
                "[lunac-pet] 热键 #{index} 开关 → {}（已落盘）",
                if active { "开" } else { "关" }
            ));
            Some(list)
        }
        Err(e) => {
            crate::log::warn(format!("[lunac-pet] 热键 #{index} 开关落盘失败：{e}"));
            None
        }
    }
}

/// 从 `exe_root()` 读当前热键表并注册（启动、导入、保存后调用）。
pub fn reload_hotkeys() -> usize {
    let hwnd = PET_HWND.load(Ordering::SeqCst);
    let root = exe_root();
    let cfg = load_config(&root);
    let hotkeys = match pet_model_dir(&cfg.model) {
        Ok(dir) => read_hotkeys(&dir),
        Err(_) => Vec::new(),
    };
    register_hotkeys(hwnd.max(0) as usize, &hotkeys)
}

