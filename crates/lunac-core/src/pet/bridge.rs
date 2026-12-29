use super::*;

// ══════════════════════════════════════════════════════════════════
//  资源路径（hex 编解码 + 放行范围）—— host 页与 Rust 侧同一套规则
// ══════════════════════════════════════════════════════════════════

/// UTF-8 字节 → 小写十六进制（host 页 JS 用同一算法）。
/// 生产侧只解码（[`decode_fs_path`]）；编码只用于单测验证两边一致。
#[cfg(test)]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

/// `/fs/<hex>` → 磁盘路径。`..` 一律拒（解码出来的是 URL 输入，不是用户手选的路径）。
pub fn decode_fs_path(hex: &str) -> Option<std::path::PathBuf> {
    let bytes = hex_decode(hex)?;
    let text = String::from_utf8(bytes).ok()?;
    if text.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(text);
    // 越界路径在解码这一步就拒：后面 `path_allowed` 还会判，但没必要把
    // 「词法上形似目录内」的输入继续往下传。
    if has_parent_dir(&path) {
        return None;
    }
    Some(path)
}

pub(crate) fn lower(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 给 `.exp3.json` 的每个参数补上引擎分层表情要读的**小写**字段。
///
/// 不是 `.exp3.json`、或解析失败、或本来就没有 `Parameters` ⇒ 原样返回（一个字节都不改）。
/// 别名只在**缺**小写键时补，绝不覆盖已有的小写键（用户手写的文件优先）。
pub fn normalize_exp3_parameter_keys(file: &std::path::Path, bytes: Vec<u8>) -> Vec<u8> {
    let is_exp3 = file
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase().ends_with(".exp3.json"))
        .unwrap_or(false);
    if !is_exp3 {
        return bytes;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return bytes;
    };
    let Ok(mut doc) = serde_json::from_str::<Value>(text) else {
        return bytes;
    };
    let Some(params) = doc.get_mut("Parameters").and_then(Value::as_array_mut) else {
        return bytes;
    };
    let mut changed = false;
    for param in params.iter_mut() {
        let Some(map) = param.as_object_mut() else {
            continue;
        };
        for (upper, lower) in [("Id", "id"), ("Value", "value"), ("Blend", "blend")] {
            if map.contains_key(lower) {
                continue;
            }
            if let Some(value) = map.get(upper).cloned() {
                map.insert(lower.to_string(), value);
                changed = true;
            }
        }
    }
    if !changed {
        return bytes;
    }
    serde_json::to_vec(&doc).unwrap_or(bytes)
}

/// 路径里有没有 `..`（没有 `canonicalize()` 也能判掉的那一类越界）。
pub fn has_parent_dir(path: &std::path::Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// 真实路径；解析不了（不存在 / 无权限）返回 `None` —— 调用方只把它当双保险。
pub(crate) fn real_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    path.canonicalize().ok()
}

/// 只放行「当前形象」相关的文件：
///   · 图片模式：图片本体；
///   · Live2D 模式：模型目录下的任意文件（模型 JSON / 纹理 / 动作 / 表情）。
/// 其它路径一律拒绝（host 页在 WebView2 里，必须当成不可信输入）。
///
/// CMD-023（P0-1）两道闸：
///   1. 含 `..` 的路径直接拒 —— `C:\models\cat\..\..\..\config\ai.json`
///      在词法上还「看起来」在模型目录里，只有先拦掉 `..` 才谈得上比较；
///   2. 路径真实存在时再比一次 `canonicalize()` 后的真实路径（符号链接 / 8.3
///      短名可能把词法上的「目录内」指到目录外）。不存在的文件读也读不到，
///      所以此时以第 1 步 + 词法判据为准。
pub fn path_allowed(cfg: &PetConfig, path: &std::path::Path) -> bool {
    if has_parent_dir(path) {
        return false;
    }
    let target = lower(path);
    let in_shape_scope = if cfg.is_live2d() {
        let model = std::path::Path::new(&cfg.model);
        let Some(dir) = model.parent() else {
            return false;
        };
        // 必须落在模型目录内（父目录 + 分隔符），或正好是模型文件本身。
        target == lower(model) || target.starts_with(&(lower(dir) + "\\"))
    } else {
        !cfg.image.is_empty() && target == lower(std::path::Path::new(&cfg.image))
    };
    in_shape_scope && !escapes_real_scope(cfg, path)
}

/// 真实路径是否跑到形态目标之外（解析不了就当作「没跑出去」）。
pub(crate) fn escapes_real_scope(cfg: &PetConfig, path: &std::path::Path) -> bool {
    let Some(target) = real_path(path) else {
        return false;
    };
    if cfg.is_live2d() {
        let model = std::path::Path::new(&cfg.model);
        if real_path(model).as_deref() == Some(target.as_path()) {
            return false;
        }
        let Some(dir) = model.parent().and_then(real_path) else {
            return false;
        };
        !target.starts_with(&dir)
    } else {
        real_path(std::path::Path::new(&cfg.image)).as_deref() != Some(target.as_path())
    }
}

/// `/engine/<rest>` 解析失败的两类原因 —— **必须分开报**。
///
/// 两者用同一个 403 会把排障带偏：引擎文件没装好（最常见：用户只拷了 exe）
/// 在日志里看起来像「有人在做路径穿越」，而真正该看的是缺哪两个 js。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineAssetError {
    /// 越界：`..` / 绝对路径 / 盘符 / UNC / 编码残留。
    Traversal,
    /// 词法合法，但盘上没有这个文件（或引擎目录本身不存在）。
    Missing,
}

/// `/engine/<rest>` 的安全解析：只接受引擎目录内的普通相对路径。
///
/// URL 是不可信输入：`..`、绝对路径、盘符 / UNC 一律按越界处理；词法通过后
/// 再用 `canonicalize()` 比对真实前缀（`%2e%2e` 这类编码残留也一并拒掉 ——
/// 引擎资源名里没有合法的 `%`）。
pub fn safe_engine_asset(
    engine_dir: &std::path::Path,
    rest: &str,
) -> Result<std::path::PathBuf, EngineAssetError> {
    if rest.is_empty() || rest.starts_with('/') || rest.contains('%') {
        return Err(EngineAssetError::Traversal);
    }
    let relative = std::path::Path::new(rest);
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(EngineAssetError::Traversal);
    }
    // 引擎目录自己不存在（没装引擎）是「缺文件」，不是越界。
    let Ok(real_dir) = engine_dir.canonicalize() else {
        return Err(EngineAssetError::Missing);
    };
    // 形如 `a/../b` 的写法已被上面的 components 判定拦掉；这里 canonicalize 失败
    // 只可能是「文件不存在」，报 Missing 才让用户知道该补哪个文件。
    let Ok(real_file) = engine_dir.join(relative).canonicalize() else {
        return Err(EngineAssetError::Missing);
    };
    if real_file.starts_with(&real_dir) {
        Ok(real_file)
    } else {
        // 符号链接 / 8.3 短名把「目录内」指到了目录外：这才是真正的越界。
        Err(EngineAssetError::Traversal)
    }
}

/// Win32 命中测试码里的 8 个缩放边 / 角（`HT*` 常量，值同 `windows` crate）。
pub const HT_EDGE_LEFT: u32 = 10;
pub const HT_EDGE_RIGHT: u32 = 11;
pub const HT_EDGE_TOP: u32 = 12;
pub const HT_EDGE_TOPLEFT: u32 = 13;
pub const HT_EDGE_TOPRIGHT: u32 = 14;
pub const HT_EDGE_BOTTOM: u32 = 15;
pub const HT_EDGE_BOTTOMLEFT: u32 = 16;
pub const HT_EDGE_BOTTOMRIGHT: u32 = 17;

/// 页面报的方向 → Win32 命中测试码；未知方向返回 `None`（调用方直接忽略）。
///
/// 把这条映射做成纯函数，是为了能在没有窗口的场合验「8 个方向都对得上」——
/// 一旦这里错位，用户抓右下角会被当成左上角，窗口会朝反方向跳。
pub fn edge_hit_test(edge: &str) -> Option<u32> {
    match edge {
        "n" => Some(HT_EDGE_TOP),
        "s" => Some(HT_EDGE_BOTTOM),
        "e" => Some(HT_EDGE_RIGHT),
        "w" => Some(HT_EDGE_LEFT),
        "ne" => Some(HT_EDGE_TOPRIGHT),
        "nw" => Some(HT_EDGE_TOPLEFT),
        "se" => Some(HT_EDGE_BOTTOMRIGHT),
        "sw" => Some(HT_EDGE_BOTTOMLEFT),
        _ => None,
    }
}

/// 自定义源的 host 页地址（与 [`HOST_HTML`] 里的资源地址同源）。
pub const HOST_ORIGIN: &str = "https://lunac.pet";
pub const HOST_PAGE_URL: &str = "https://lunac.pet/host.html";

pub fn mime_of(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        _ => "application/octet-stream",
    }
}


/// 控制台窗逻辑尺寸（v1「独立控制台」的 780×720）。
pub const CONSOLE_WIN_W: f64 = 780.0;
pub const CONSOLE_WIN_H: f64 = 720.0;
/// 控制台页地址：同一个 host 页面走 `?mode=console` 分支（Item 5）。
pub const CONSOLE_PAGE_URL: &str = "https://lunac.pet/host.html?mode=console";

/// 广播给两个窗口（显示窗 + 控制台）的一条消息。
///
/// 为什么要队列而不是直接 `PostWebMessageAsJson`：`ICoreWebView2` 不是 `Send`，
/// 只有窗口线程能碰它；而状态变更来自 Flutter 线程（`say` / `apply_json` / 导入模型）。
/// 所以这里只入队 + 往各窗口 `PostMessage(WM_PET_BROADCAST)`，由窗口线程取走。
/// 两个窗口在同一线程，因此「每个 hwnd 一条读游标」就够，不存在并发竞态。
pub(crate) struct Broadcast {
    items: Vec<(bool, String)>,
    cursors: std::collections::HashMap<isize, usize>,
}

impl Broadcast {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            cursors: std::collections::HashMap::new(),
        }
    }
}

/// 队列上限：超了就把旧消息丢掉（这些消息都是「当前状态快照」，丢旧的没语义损失）。
pub(crate) const BROADCAST_CAP: usize = 512;

pub(crate) static BROADCAST: std::sync::LazyLock<Mutex<Broadcast>> =
    std::sync::LazyLock::new(|| Mutex::new(Broadcast::new()));

pub(crate) fn push_broadcast(console_only: bool, value: Value) {
    if let Ok(mut queue) = BROADCAST.lock() {
        queue.items.push((console_only, value.to_string()));
        if queue.items.len() > BROADCAST_CAP {
            let drop = queue.items.len() - BROADCAST_CAP;
            queue.items.drain(..drop);
            // 游标整体前移，免得读游标越界后一条消息都取不到。
            for cursor in queue.cursors.values_mut() {
                *cursor = cursor.saturating_sub(drop);
            }
        }
    }
    notify_broadcast();
}

/// 窗口线程取走「还没给这个窗口投递过」的消息（控制台独享的消息只给控制台）。
///
/// `key` 是窗口句柄的 `isize` 值 —— 这一层不认 `HWND`（只有窗口线程那个模块认），
/// 好让纯逻辑的单测也能覆盖游标行为。
pub(crate) fn drain_broadcast(key: isize, is_console: bool) -> Vec<String> {
    let Ok(mut queue) = BROADCAST.lock() else {
        return Vec::new();
    };
    let cursor = *queue.cursors.get(&key).unwrap_or(&0);
    let total = queue.items.len();
    let mut out = Vec::with_capacity(total.saturating_sub(cursor));
    for (console_only, payload) in queue.items.iter().skip(cursor) {
        if *console_only && !is_console {
            continue;
        }
        out.push(payload.clone());
    }
    queue.cursors.insert(key, total);
    out
}

pub(crate) fn forget_broadcast_cursor(key: isize) {
    if let Ok(mut queue) = BROADCAST.lock() {
        queue.cursors.remove(&key);
    }
}

/// 把一条消息广播给**两个**窗口（显示窗 + 控制台，控制台没开就只给显示窗）。
pub fn broadcast_value(value: Value) -> bool {
    push_broadcast(false, value);
    PET_OPEN.load(Ordering::SeqCst)
}

/// 让两个窗口都去把队列取走（消息号与窗口无关，各自处理自己的那份）。
pub(crate) fn notify_broadcast() {
    notify_window(WM_PET_BROADCAST, 0);
    notify_console(WM_PET_BROADCAST, 0);
}

pub(crate) fn notify_console(msg: u32, wparam: usize) {
    let raw = CONSOLE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(0));
    }
    #[cfg(not(windows))]
    let _ = (msg, wparam);
}

/// 可执行文件所在目录（配置 / 人格 / 记忆 / 插件桶的相对根）。
pub fn exe_root() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

pub(crate) fn push_event(value: Value) {
    if let Ok(mut list) = PET_EVENTS.lock() {
        list.push(value.to_string());
    }
}

pub(crate) fn set_error(message: impl Into<String>) {
    let message = message.into();
    // 桌宠窗是独立线程：失败原因必须能落到 stderr（`flutter run` / 排障时看得到）。
    eprintln!("[lunac-pet] {message}");
    if let Ok(mut slot) = PET_ERROR.lock() {
        *slot = Some(message.clone());
    }
    push_event(json!({ "type": "error", "message": message }));
}

/// 运行时状态（控制台 / 测试用）。
pub fn state_json() -> String {
    let error = PET_ERROR.lock().ok().and_then(|e| e.clone());
    json!({
        "open": PET_OPEN.load(Ordering::SeqCst),
        "error": error,
    })
    .to_string()
}

/// 配置 JSON（控制台读取）。
pub fn config_json() -> String {
    serde_json::to_string(&load_config(&exe_root())).unwrap_or_else(|_| "{}".to_string())
}

/// 合并保存：调用方只传关心的字段，其余沿用盘上那份。
///
/// 返回保存后的完整配置 JSON；坏 JSON 返回 `{"error": "..."}`。
pub fn apply_json(patch: &str) -> String {
    let root = exe_root();
    let current = load_config(&root);
    let mut merged = match serde_json::to_value(&current) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let incoming: Value = match serde_json::from_str(patch) {
        Ok(v) => v,
        Err(e) => return json!({ "error": format!("配置不是合法 JSON：{e}") }).to_string(),
    };
    if let Value::Object(map) = incoming {
        for (k, v) in map {
            merged.insert(k, v);
        }
    } else {
        return json!({ "error": "配置必须是 JSON 对象" }).to_string();
    }
    let text = Value::Object(merged).to_string();
    let cfg = parse_config(&text);
    if let Err(e) = save_config(&root, &cfg) {
        return json!({ "error": e }).to_string();
    }
    // 两个窗口都要跟着变（显示窗重绘、控制台的输入框回填）。
    push_broadcast(false, json!({ "type": "apply", "config": config_with_extra_motions(&cfg) }));
    // P0：光广播不够 —— `/fs/<hex>` 的白名单读的是窗口线程自己的 `UI.config`，
    // 新模型刚导入时那份还是旧的 ⇒ 换形象后所有纹理 403。落盘之后必须让窗口线程
    // 重新从盘上读一遍（`WM_PET_APPLY` → `apply_from_disk`）。
    notify_window(WM_PET_APPLY, 0);
    serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_string())
}

pub(crate) fn notify_window(msg: u32, wparam: usize) {
    let raw = PET_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(0));
    }
    #[cfg(not(windows))]
    let _ = (msg, wparam);
}

/// 通知显示窗线程重新注册系统热键（`lunac.pet.json` 落盘后调用）。
///
/// `RegisterHotKey` 绑在显示窗线程的消息队列上，跨线程直调静默失败 —— 这里只投消息。
/// daemon 的 `POST /api/pet/hotkeys` 改成只写 `lunac.pet.json` 之后，它必须自己发这条，
/// 否则新录的热键要重启桌宠才生效。
pub fn notify_hotkeys_reload() {
    notify_window(WM_PET_RELOAD_HOTKEYS, 0);
}

/// 鼠标钩子命中「Alt+右键」时由 `mouse_hook` 的消息泵线程调用（窗口线程会换来
/// 页面 CSS 坐标再投给 WebView）。
///
/// 窗口不在时直接丢弃 —— 没有窗就没有菜单可唤出，攒着只会恢复时突然弹一串。
pub fn deliver_alt_rclick(x: i32, y: i32) {
    let raw = PET_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    // CMD-076 Item 4：只认「光标就在桌宠窗矩形里」的 Alt+右键。
    // 全局钩子会看到整块屏幕上的每一次右键；不按窗口矩形过滤的话，用户在浏览器 /
    // 游戏里按 Alt+右键也会把桌宠菜单叫出来。
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(HWND(raw as *mut std::ffi::c_void), &mut rect) }.is_err() {
            return;
        }
        if x < rect.left || x > rect.right || y < rect.top || y > rect.bottom {
            return;
        }
    }
    if let Ok(mut list) = ALT_RCLICKS.lock() {
        list.push((x, y));
    } else {
        return;
    }
    notify_window(WM_PET_ALT_RCLICK, 0);
}

/// 显示桌宠（没有窗口就先起线程）。返回当前状态 JSON。
pub fn show() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.visible = true;
    let _ = save_config(&root, &cfg);
    if PET_HWND.load(Ordering::SeqCst) == 0 {
        spawn_window();
    } else {
        // 窗口可能被别的应用压在最底下：WM_PET_SHOW 里会抬 z 序（不只是 ShowWindow）。
        notify_window(WM_PET_SHOW, 0);
    }
    state_json()
}

/// 隐藏桌宠（保留窗口与引擎）。
pub fn hide() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.visible = false;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_HIDE, 0);
    state_json()
}

/// 退出桌宠：销毁窗口与 WebView2（进程内的线程随之结束）。
pub fn quit() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.visible = false;
    let _ = save_config(&root, &cfg);
    // 控制台是独立窗：退出桌宠必须一起关，否则会剩一个孤零零的控制台和它的
    // msedgewebview2 进程（Item 5 的「零泄漏」）。
    close_console();
    notify_window(WM_PET_QUIT, 0);
    state_json()
}

/// 进程退出前的**快速**收尾（CMD-076 Item 1，由 `lib.rs` 的 `lunac_log_shutdown` 调）。
///
/// 为什么必须有它：`ExitProcess` 不会等 WebView2 的窗口线程走完 `WM_DESTROY`，
/// 桌宠 / 控制台开着时直接退出，`msedgewebview2` 子进程和挂在窗口线程上的 COM
/// 控制器会把进程卡在析构里（表现就是「关 Lunac 要黑屏卡几秒」）。这里按三步走：
///
///   1. 两个窗口先 `ShowWindow(SW_HIDE)`：视觉上 0ms 消失，不等任何清理；
///   2. 停掉全局鼠标钩子、主动反应调度线程与语音服务（钩子回调是本进程静态函数，
///      留着不卸，进程退出瞬间系统回调打过来就是崩溃）；
///   3. 投 `WM_PET_CONSOLE_CLOSE` / `WM_PET_QUIT`，最多等 **400ms**（20ms 一片
///      轮询 `PET_OPEN` / `CONSOLE_OPEN`）。超时也直接返回 —— 宁可少等，绝不挂死。
pub fn shutdown() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        for raw in [
            PET_HWND.load(Ordering::SeqCst),
            CONSOLE_HWND.load(Ordering::SeqCst),
        ] {
            if raw != 0 {
                let _ = ShowWindow(HWND(raw as *mut std::ffi::c_void), SW_HIDE);
            }
        }
    }
    // 后台定时器 / 钩子先停：窗口线程接下来要收尾，别让它们再投消息进来。
    crate::mouse_hook::stop();
    stop_proactive_worker();
    let _ = crate::pet_voice::stop_service_json();
    // 两个窗口各自走自己的关闭消息（控制台是独立线程、独立 HWND）。
    close_console();
    notify_window(WM_PET_QUIT, 0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
    while std::time::Instant::now() < deadline {
        if !PET_OPEN.load(Ordering::SeqCst) && !CONSOLE_OPEN.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// 设置穿透 / 置顶（先落盘，再让窗口线程套用）。
pub fn set_click_through(on: bool) -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.click_through = on;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_APPLY, 0);
    state_json()
}

pub fn set_topmost(on: bool) -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.topmost = on;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_APPLY, 0);
    state_json()
}

/// 「恢复默认」：scale / 偏移 / 旋转一起回初值（两个窗口都套用）。
///
/// CMD-062 Item 4：右键菜单的「重置模型大小」与页面 `reset-shape` 走同一份实现 ——
/// 之前菜单项发的是 `reset-shape` 而页面等的是 `shape-reset`，两边对不上，
/// 于是「点了没反应、也没落盘」。
pub fn reset_shape_now() {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.scale = 1.0;
    cfg.offset_x = 0.0;
    cfg.offset_y = 0.0;
    cfg.rotation = 0.0;
    cfg = cfg.normalize();
    let _ = save_config(&root, &cfg);
    broadcast_value(json!({
        "type": "apply",
        "config": config_with_extra_motions(&cfg),
    }));
    // 显示窗自己也要把内存态与引擎对齐（`apply` 只改配置，不重挂模型）。
    send_page_message(json!({ "type": "shape-reset-local" }));
    // 控制台的滑条 / 数字框也要立刻回到默认位置。
    push_broadcast(true, json!({
        "type": "shape-reset",
        "scale": cfg.scale,
        "offsetX": cfg.offset_x,
        "offsetY": cfg.offset_y,
        "rotation": cfg.rotation,
    }));
    notify_window(WM_PET_APPLY, 0);
}

/// 把盘上某条热键的 `enabled` 改成 `active`（用户 2026-12-01）。
///
/// 找条目的顺序：`id` → `keys` → `name`。**只改这一条的 `enabled`**，
/// 而且是「读盘 → 改一条 → 写盘」：页面以前发的是整表覆盖（`hotkeys-save`），
/// 一次旧快照就能把别条刚打开的开关抹掉 —— 这正是「打开一个、另一个掉回去」。
pub fn set_hotkey_enabled(
    dir: &std::path::Path,
    id: &str,
    keys: &str,
    name: &str,
    active: bool,
) -> Result<Vec<Value>, String> {
    let mut list = read_hotkeys(dir);
    let Some(index) = list
        .iter()
        .position(|entry| hotkey_entry_matches(entry, id, keys, name))
    else {
        return Err("没找到这条热键".to_string());
    };
    if let Value::Object(map) = &mut list[index] {
        map.insert("enabled".to_string(), Value::Bool(active));
    }
    persist_hotkeys(dir, &list)?;
    if let Ok(mut slot) = HOTKEY_TABLE.lock() {
        *slot = list.clone();
    }
    // 开关打开 ⇔ 这条的效果也算「套上了」：下一次按快捷键就是把它撤回来。
    set_hotkey_effect(index, active);
    Ok(list)
}

/// 整表改写开关：`active=false` 就是「全部关闭」。
///
/// 修复前导入的模型会在盘上留下一排 `enabled: true`（那时候导入是照搬 VTS 的
/// `IsActive`）。用户 2026-12-01：「导入进来就得是关的」—— 给页面一个一次归零的口子，
/// 比让用户一条条去关更像话。整表一次写盘，写完全部按新值生效。
pub fn set_all_hotkeys_enabled(dir: &std::path::Path, active: bool) -> Result<Vec<Value>, String> {
    let mut list = read_hotkeys(dir);
    for entry in &mut list {
        if let Value::Object(map) = entry {
            map.insert("enabled".to_string(), Value::Bool(active));
        }
    }
    persist_hotkeys(dir, &list)?;
    if let Ok(mut slot) = HOTKEY_TABLE.lock() {
        *slot = list.clone();
    }
    if let Ok(mut slot) = HOTKEY_EFFECT.lock() {
        *slot = list
            .iter()
            .map(|entry| entry.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .collect();
    }
    Ok(list)
}

/// 整表开关的 JSON 口子（Dart 面板用）：`{"enabled":false}` → 全部关闭。
pub fn set_all_hotkeys_enabled_json(model_path: &str, spec: &str) -> String {
    let active = serde_json::from_str::<Value>(spec)
        .ok()
        .and_then(|value| value.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    let dir = match pet_model_dir(model_path) {
        Ok(dir) => dir,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    match set_all_hotkeys_enabled(&dir, active) {
        Ok(list) => json!({ "ok": true, "hotkeys": list }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// 这条热键是不是 `id` / `keys` / `name` 指的那一条（哪个能对上就算）。
pub(crate) fn hotkey_entry_matches(entry: &Value, id: &str, keys: &str, name: &str) -> bool {    let entry_id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    if !id.is_empty() && entry_id == id {
        return true;
    }
    let entry_keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
    if !keys.is_empty() && entry_keys.eq_ignore_ascii_case(keys) {
        return true;
    }
    let entry_name = entry.get("name").and_then(Value::as_str).unwrap_or("");
    !name.is_empty() && entry_name == name
}

/// 整表保存时把每条 `enabled` 换成**盘上那条**的值；盘上没有的新条目一律写**关**。
///
/// 用户 2026-12-01：整表保存（录键位 / 改动作类型 / 删条目 / 导入 / 面板整表回写）
/// **不许顺带改开关** —— 开关只能由 [`set_hotkey_enabled`] 改。以前这里对「盘上没有
/// 的新条目」保留页面传进来的值，于是页面拿着一份 `enabled: true` 的旧快照整表写盘
/// 就能把别条刚打开的开关点亮 / 抹掉；现在新条目强制 `false`：导入和新建一律默认关闭。
pub(crate) fn merge_enabled_from_disk(dir: &std::path::Path, incoming: Vec<Value>) -> Vec<Value> {
    let disk = read_hotkeys(dir);
    incoming
        .into_iter()
        .map(|entry| {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
            let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
            let enabled = disk
                .iter()
                .find(|old| hotkey_entry_matches(old, id, keys, name))
                .and_then(|old| old.get("enabled").cloned())
                .unwrap_or(Value::Bool(false));
            match entry {
                Value::Object(mut map) => {
                    map.insert("enabled".to_string(), enabled);
                    Value::Object(map)
                }
                entry => entry,
            }
        })
        .collect()
}

/// 单条热键开关的 JSON 口子（Dart 面板用；控制台走 `hotkeys-set-enabled`）。
///
/// 入参 `{"id":..,"keys":..,"name":..,"enabled":true,"action":{..}}`，
/// 回 `{"ok":true,"hotkeys":[…整表…]}` 或 `{"ok":false,"error":…}`。
/// 面板拿回执里的整表刷新界面，开关状态永远以盘为准。
pub fn set_hotkey_enabled_json(model_path: &str, spec: &str) -> String {
    let value: Value = match serde_json::from_str(spec) {
        Ok(value @ Value::Object(_)) => value,
        _ => return json!({ "ok": false, "error": "开关指令必须是 JSON 对象" }).to_string(),
    };
    let dir = match pet_model_dir(model_path) {
        Ok(dir) => dir,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("");
    let keys = value.get("keys").and_then(Value::as_str).unwrap_or("");
    let name = value.get("name").and_then(Value::as_str).unwrap_or("");
    let active = value.get("enabled") == Some(&Value::Bool(true));
    match set_hotkey_enabled(&dir, id, keys, name, active) {
        Ok(list) => {
            // 效果跟着开关走（与控制台 `hotkeys-set-enabled` 同一语义）：
            // 开 = 立刻套上，关 = 撤回它留下的状态。
            broadcast_value(json!({
                "type": "hotkey-toggle",
                "active": active,
                "action": value.get("action").cloned().unwrap_or(Value::Null),
            }));
            json!({ "ok": true, "hotkeys": list }).to_string()
        }
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// 整表写盘前的热键表（面板 / FFI 路径）：归一化 + 保留盘上的开关 + 新条目默认关。
///
/// 解析不出 `{"hotkeys":[…]}` 时原样返回 —— 那是别的旁挂文件 / 坏输入，
/// 不该被这里悄悄改写。
pub(crate) fn hotkey_payload_for_write(model_path: &str, json_text: &str) -> String {
    let Ok(Value::Object(mut root)) = serde_json::from_str::<Value>(json_text) else {
        return json_text.to_string();
    };
    let Some(Value::Array(items)) = root.get("hotkeys").cloned() else {
        return json_text.to_string();
    };
    let Ok(dir) = pet_model_dir(model_path) else {
        return json_text.to_string();
    };
    let normalized = normalize_hotkeys(Some(&Value::Array(items)));
    let merged = merge_enabled_from_disk(&dir, normalized);
    root.insert("hotkeys".to_string(), Value::Array(merged));
    Value::Object(root).to_string()
}

/// 热键表里某条的动作（`None` = 下标越界 / 没有 `action`）。
///
/// CMD-065：当前生产路径不再调用它（动作由 `hotkey_entry_at` 直接读整条），
/// 只保留给单元测试，避免 `cargo check --release` 报 `dead_code`。
#[cfg(test)]
#[allow(dead_code)]
pub fn hotkey_action_at(index: usize) -> Option<Value> {
    let entry = hotkey_entry_at(index)?;
    entry.get("action").cloned()
}

/// 重置位置：清掉记住的坐标，窗口线程会挪到默认位置（主屏右下）。
pub fn reset_position() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.pos_x = None;
    cfg.pos_y = None;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_RESET_POS, 0);
    state_json()
}

