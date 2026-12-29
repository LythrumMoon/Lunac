//! FFI 支撑层：panic 护栏、C 字符串转换、宿主根目录 / 平台打开动作。

use super::*;

/// 「入参是 JSON 对象」的薄壳：解析失败时回一句人话（不回显原始报文，
/// `docs/forbidden.md` §禁用 59）。
pub fn with_json(
    request: *const c_char,
    fallback_key: &str,
    run: impl FnOnce(&serde_json::Value) -> String,
) -> *mut c_char {
    match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
        Ok(value) => to_c_string(run(&value)),
        Err(error) => to_c_string(
            json!({
                "ok": false,
                (fallback_key): "",
                "error": format!("请求不是合法 JSON：{error}"),
            })
            .to_string(),
        ),
    }
}

pub fn read_arg(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// 数据根目录只注入一次：共享索引 crate、使用频次、设置都从这里取 `<exe 根>`。
pub static ROOT_INIT: Once = Once::new();

pub fn ensure_data_root() {
    ROOT_INIT.call_once(|| {
        let root = host_root();
        // 旧布局 → 六桶布局：必须在任何模块读路径之前跑完（幂等 + 标记文件）。
        migration::migrate_once(&root);
        lunac_indexer::set_logger(|level, msg| {
            log::debug(format!("[lunac-indexer][{level}] {msg}"));
        });
        lunac_indexer::init(root.clone());
        recency::init(root.clone());
        settings::init(root);
    });
}

/// 宿主数据根：`LUNAC_DATA_DIR` / `LUNAC_ROOT_DIR` 优先，否则 exe 所在目录。
///
/// 打包后进程在 `<root>\resources\`，**exe 目录并不等于安装根**：daemon 的
/// `routes::data_root()`、`log::install_root()`、`crash::default_root()` 都是这个口径，
/// 数据根相关的初始化必须跟它们一致，否则桥会去 `resources\config\ai.json` 找配置。
pub(crate) fn host_root() -> PathBuf {
    for key in ["LUNAC_DATA_DIR", "LUNAC_ROOT_DIR"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    exe_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// 索引初始化只做一次：预热应用 / 文件索引。
/// 两个 refresh 都只在 Rust 侧起后台线程，本函数立即返回。
pub static INDEX_INIT: Once = Once::new();

pub fn ensure_indexer() {
    ensure_data_root();
    INDEX_INIT.call_once(|| {
        lunac_indexer::app_indexer::refresh_if_stale();
        lunac_indexer::file_indexer::init();
    });
}

/// 字符串数组 → JSON；序列化不会失败，兜底仍给空数组，绝不返回空指针。
pub fn json_array(items: Vec<String>) -> String {
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// 翻译失败 → `{"error": "一句人话"}`（Dart 侧先看 `error` 再看结果字段）。
pub fn translate_error_json(reason: &str) -> String {
    serde_json::json!({ "error": reason }).to_string()
}

/// 一个字符串里有没有 `\0`（C ABI 上它会被截断，等于**悄悄丢数据**）。
///
/// CMD-023（P0-9）：旧实现遇到 `\0` 直接返回 `"[]"` —— 调用方看见的是一份合法
/// 但完全错误的 JSON。现在把 `\0` 换成可见的 `\\u{FFFD}` 占位符再交出去，
/// 至少「有内容但脏」而不是「内容消失」。
pub fn strip_nul(text: &str) -> String {
    if text.contains('\u{0}') {
        text.replace('\u{0}', "\u{FFFD}")
    } else {
        text.to_string()
    }
}

pub fn to_c_string(text: String) -> *mut c_char {
    let text = strip_nul(&text);
    match CString::new(text) {
        Ok(s) => s.into_raw(),
        // `strip_nul` 之后理论不可达；真到了这里也绝不返回空指针，也不 panic（这条路径
        // 本身就在 FFI 护栏里，再 panic 一次等于让护栏的兜底也失效）。
        // 兜底值仍是**堆上的 `"[]"`** —— 调用方照旧 `lunac_free_string`，所以不能给静态串。
        // 不走 `CString::new` 就没有会失败的分支，也就不需要 `.expect`。
        Err(_) => unsafe { CString::from_vec_with_nul_unchecked(b"[]\0".to_vec()) }.into_raw(),
    }
}

// ── FFI panic 护栏（CMD-023 P0-9）──────────────────────────────────
//
// 跨 `extern "C"` 边界 panic 是**未定义行为**（Rust 从 1.81 起在这个边界直接 abort，
// 整个 App 连同 Flutter 一起没了）。所有 `#[no_mangle] pub extern "C"` 导出体因此
// 走下面四个护栏：吞掉 panic、把 payload 记进 `crash::write("ffi-panic", …)`、
// 返回该返回类型的安全兜底值。

/// panic payload → 一句人话（字符串 payload 原样，其它退回 Debug 形式）。
pub fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "非字符串 panic payload".to_string()
    }
}

/// 记录一次 FFI panic（`what` = 导出函数名 / 内部标识）。
pub fn log_ffi_panic(what: &str, payload: &(dyn std::any::Any + Send)) {
    let detail = panic_detail(payload);
    eprintln!("[lunac-ffi] {what} panic: {detail}");
    crash::write("ffi-panic", &format!("{what}: {detail}"));
}

/// 返回 `*mut c_char` 的导出护栏：panic 时退化成 `"[]"`（调用方仍能 `lunac_free_string`）。
///
/// 闭包返回的仍然是 `*mut c_char`（函数体内部照旧 `to_c_string(...)`），这样护栏之外
/// 不需要改任何一行业务代码 —— 只多一层「panic 不跨 ABI」。
pub fn ffi_str_guard(what: &str, body: impl FnOnce() -> *mut c_char) -> *mut c_char {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(ptr) => ptr,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            // 兜底给一份合法空 JSON：Dart 侧解析不会炸，界面显示「没有数据」。
            to_c_string("[]".to_string())
        }
    }
}

/// 返回 `*const c_char` 的导出护栏：panic 时退化成空串静态指针（调用方**不得** free）。
pub fn ffi_const_str_guard(what: &str, body: impl FnOnce() -> *const c_char) -> *const c_char {
    static EMPTY: &[u8] = b"\0";
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(ptr) => ptr,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            EMPTY.as_ptr().cast()
        }
    }
}

/// 返回 `i32` 的导出护栏：panic 时退化成 `3`（失败）。
pub fn ffi_i32_guard(what: &str, body: impl FnOnce() -> i32) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(code) => code,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            3
        }
    }
}

/// 返回 `u32` 的导出护栏：panic 时退化成 `0`（没有待处理事件）。
pub fn ffi_u32_guard(what: &str, body: impl FnOnce() -> u32) -> u32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            0
        }
    }
}

/// 返回 `()` 的导出护栏：panic 只记一笔，不向上展开。
pub fn ffi_void_guard(what: &str, body: impl FnOnce()) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        log_ffi_panic(what, payload.as_ref());
    }
}

pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
}

pub fn downloads_dir() -> Option<PathBuf> {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    }?;
    Some(home.join("Downloads"))
}

/// 打开一个本地路径（Windows 用资源管理器，Linux 用 xdg-open，macOS 用 open）。
/// 返回 0 = 已发起，3 = 失败。
pub fn open_path(path: &std::path::Path) -> i32 {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };

    match cmd.spawn() {
        Ok(_) => 0,
        Err(_) => 3,
    }
}

/// URL 百分号编码：只保留 RFC 3986 的 unreserved 字符，其余按 UTF-8 字节转 `%XX`。
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 用系统默认程序打开一个 URL。返回是否已发起。
#[cfg(windows)]
pub fn open_url(url: &str) -> bool {
    shell_open(url, None)
}

#[cfg(target_os = "macos")]
pub fn open_url(url: &str) -> bool {
    Command::new("open").arg(url).spawn().is_ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn open_url(url: &str) -> bool {
    Command::new("xdg-open").arg(url).spawn().is_ok()
}

/// 路径能不能交给 `explorer.exe /select,"<path>"`。
///
/// CMD-023（P1-15）：`/select,"…"` 是靠引号定界的，路径里再出现 `"` 就能提前闭合、
/// 把后面一段变成**新的参数**；控制字符（CR / LF / NUL）同样会打坏命令解析。
/// 合法的 Windows 路径本来也容不下这些字符。
pub fn reveal_path_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('"')
        && !path.chars().any(|c| c.is_control() || c == '\u{0}')
}

/// 在文件管理器里定位路径。Windows 用 `explorer /select,`；其它平台打开父目录。
#[cfg(windows)]
pub fn reveal_in_explorer(path: &str) -> bool {
    if !reveal_path_ok(path) {
        return false;
    }
    shell_open("explorer.exe", Some(&format!("/select,\"{path}\"")))
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(path: &str) -> bool {
    if !reveal_path_ok(path) {
        return false;
    }
    let target = std::path::Path::new(path);
    let parent = target.parent().unwrap_or(target);
    Command::new("xdg-open").arg(parent).spawn().is_ok()
}

/// `ShellExecuteW("open", target, params)`：不弹控制台窗口，URL 与资源管理器都走这里。
#[cfg(windows)]
pub fn shell_open(target: &str, params: Option<&str>) -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let op = wide("open");
    let file = wide(target);
    let params = params.map(wide);
    let result = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            params.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            std::ptr::null(),
            1,
        )
    };
    // ShellExecute 的返回值 > 32 才算成功（<= 32 是错误码）。
    result > 32
}
