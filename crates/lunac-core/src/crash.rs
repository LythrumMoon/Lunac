//! R3（2026-12-09）：插件级崩溃溯源。
//!
//! 每条崩溃 / 未捕获异常写成一份**结构化 JSON**：
//!
//! ```text
//! <root>/logs/crashes/crash-<ts>-<plugin_id>.json
//! ```
//!
//! 字段固定为 `{ ts, plugin_id, thread, message, location, backtrace, pid, version }`
//! （另带 `kind` 与可选的 `dump`），确保任意错误都能回答「哪个插件、哪个线程、
//! 哪一行、什么调用栈」。同一份崩溃摘要还会追加到
//! `<root>/logs/plugins/<plugin_id>/error.log`，排障时不用翻按天滚动的整份日志。
//!
//! 三条来源：
//!   1. Rust `panic` → 全局 panic hook；插件归属取自线程局部 `PLUGIN_SCOPE`
//!      （daemon 在路由分发前用 `with_plugin_scope` 设置）；
//!   2. Windows 原生崩溃 → `SetUnhandledExceptionFilter` 写 minidump
//!      （`crash-<ts>-<plugin_id>.dmp`，JSON 的 `dump` 字段指向它）；
//!   3. Dart / Electron → FFI `lunac_crash_log` 或 daemon 的
//!      `POST /api/core/crash/report`，同样进统一账本。
//!
//! 边界（如实记）：minidump 只有 Windows，且是「进程内」写的 —— 栈破坏到无法执行
//! 代码时仍然拿不到 dump；那种情况只能靠 WER / Crashpad 的系统级 dump。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// 插件归属的实现在 `log.rs`（日志要先用它）；崩溃侧再导出同一组 API，
// 让调用方既可以从 `crash::` 也可以从 `log::` 取用，避免两套作用域。
pub use crate::log::{
    current_plugin_id, current_plugin_scope, enter_plugin_scope, normalize_plugin_scope,
    with_plugin_scope, PluginScopeGuard, PLUGIN_SCOPES,
};

/// 显式数据根（daemon / 集成测试用）。未设置时回退 exe 所在目录。
static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// 设定崩溃账本的数据根（幂等）。daemon 在 `routes::prepare` 里调用。
pub fn set_root(root: &Path) {
    let _ = ROOT.set(root.to_path_buf());
}

fn default_root() -> PathBuf {
    if let Some(root) = ROOT.get() {
        return root.clone();
    }
    for key in ["LUNAC_DATA_DIR", "LUNAC_ROOT_DIR"] {
        if let Some(value) = std::env::var_os(key) {
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    crate::exe_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// 统一崩溃账本目录：`<root>/logs/crashes`。
pub fn crash_logs_dir(root: &Path) -> PathBuf {
    crate::paths::crash_logs_dir(root)
}

/// 写一条结构化崩溃报告（数据根由调用方显式给出）。
#[allow(clippy::too_many_arguments)]
pub fn report_at(
    root: &Path,
    plugin_id: &str,
    kind: &str,
    message: &str,
    location: &str,
    thread: &str,
    backtrace: &str,
    dump: Option<&Path>,
) -> String {
    let plugin = crate::log::normalize_plugin_scope(plugin_id);
    let crash_dir = crash_logs_dir(root);
    let _ = std::fs::create_dir_all(&crash_dir);
    let stamp = crate::log::utc_stamp();
    let file_stamp = crate::log::utc_file_stamp();
    let masked_message = crate::security_ledger::mask_secrets(message);
    let masked_backtrace = crate::security_ledger::mask_secrets(backtrace);
    let value = serde_json::json!({
        "ts": stamp,
        "plugin_id": plugin,
        "thread": thread,
        "message": masked_message.trim_end(),
        "location": location,
        "backtrace": masked_backtrace.trim_end(),
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "kind": kind,
        "dump": dump.map(|path| path.display().to_string()),
    });
    let json = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    let path = unique_report_path(&crash_dir, &file_stamp, &plugin);
    let ok = std::fs::write(&path, json).is_ok();
    if !ok {
        return String::new();
    }
    append_error_log(root, &plugin, &stamp, kind, &masked_message, location, thread, &path);
    path.display().to_string()
}

/// 一条崩溃摘要追加到 `logs/plugins/<plugin_id>/error.log`（单行、已脱敏）。
#[allow(clippy::too_many_arguments)]
fn append_error_log(
    root: &Path,
    plugin: &str,
    stamp: &str,
    kind: &str,
    message: &str,
    location: &str,
    thread: &str,
    report: &Path,
) {
    let dir = crate::paths::plugin_logs_dir(root, plugin);
    let one_line: String = message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect();
    let line = format!(
        "{stamp} ERROR crash kind={kind} thread={thread} location={location} message={one_line} report={}\n",
        report.display()
    );
    // 与按天日志共用同一处 `error.log` 追加 / 2 MiB 滚动实现。
    crate::log::append_error_log(&dir, &line);
}

/// `crash-<ts>-<plugin>.json`，同秒重复时加 `-1` / `-2` 后缀，绝不覆盖旧现场。
fn unique_report_path(dir: &Path, stamp: &str, plugin: &str) -> PathBuf {
    let base = format!("crash-{stamp}-{plugin}");
    let first = dir.join(format!("{base}.json"));
    if !first.exists() {
        return first;
    }
    for index in 1..1000 {
        let candidate = dir.join(format!("{base}-{index}.json"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

/// 用当前线程的插件归属写一条崩溃（Dart / FFI / 兜底入口）。
///
/// `kind` 建议用稳定短词：`dart-uncaught` / `dart-flutter` / `panic` / `native` /
/// `unclean-exit` / `report`。
pub fn write(kind: &str, detail: &str) -> String {
    let plugin = crate::log::current_plugin_id();
    report_at(
        &default_root(),
        &plugin,
        kind,
        detail,
        "",
        "unknown",
        "",
        None,
    )
}

/// 列出最近崩溃报告（默认数据根）。
pub fn list_recent(plugin: Option<&str>, limit: usize) -> Vec<serde_json::Value> {
    list_recent_at(&default_root(), plugin, limit)
}

/// 列出最近崩溃报告（显式数据根；`plugin` 为空 = 全部插件）。
pub fn list_recent_at(root: &Path, plugin: Option<&str>, limit: usize) -> Vec<serde_json::Value> {
    let dir = crash_logs_dir(root);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let filter = plugin
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(crate::log::normalize_plugin_scope);
    let mut items: Vec<(String, serde_json::Value)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("crash-") || !name.ends_with(".json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if let Some(filter) = filter.as_deref() {
            if value.get("plugin_id").and_then(|v| v.as_str()) != Some(filter) {
                continue;
            }
        }
        value["path"] = serde_json::json!(path.display().to_string());
        items.push((name.to_string(), value));
    }
    // 文件名里的时间戳定长，字典序 = 时间序（新 → 旧）。
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items
        .into_iter()
        .take(limit.clamp(1, 200))
        .map(|(_, value)| value)
        .collect()
}

/// 崩溃文件的保留策略（P1-15，R3 起覆盖 `.json` / `.log` / `.dmp`）。
///
/// `logs\` 里除了崩溃文件还有按天滚动的正常日志，而崩溃文件是**永不自动清理**的：
/// `crash-*.dmp` 一个就是几十 MB，几个月下来能把磁盘吃满。这里按「最近 14 天 +
/// 最多 20 组」两道上限收 —— 同一时间戳的 `.json` 与 `.dmp` 成组，所以按**组**删
/// （先删最旧的整组），不会留下「只有 json 没有 dump」或反过来的半组。
const CRASH_KEEP_DAYS: u64 = 14;
const CRASH_KEEP_FILES: usize = 20;
/// minidump 单独的更紧上限。
///
/// CMD-131A：即使把 dump 标志收窄到 `MiniDumpNormal | MiniDumpWithThreadInfo`，
/// 也没理由留 20 份 —— 崩溃通常是同一个 bug 反复触发，最新 3 份足够复盘。
const CRASH_KEEP_DUMPS: usize = 3;

/// 清理过期崩溃文件，返回删掉的组数。失败一律忽略（清理不该影响崩溃记录本身）。
pub fn cleanup_in(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let cutoff = std::time::Duration::from_secs(CRASH_KEEP_DAYS * 24 * 3600);
    // `stem`（`crash-20261122-120000-ai`）→ 该组的文件路径。
    let mut groups: Vec<(String, Vec<PathBuf>, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_prefix("crash-") else {
            continue;
        };
        // 只认 `crash-*.json` / `crash-*.log` / `crash-*.dmp`，别的（`crashpad` 之类）不碰。
        if !(stem.ends_with(".json") || stem.ends_with(".log") || stem.ends_with(".dmp")) {
            continue;
        }
        let stem = stem
            .trim_end_matches(".json")
            .trim_end_matches(".log")
            .trim_end_matches(".dmp");
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        match groups.iter_mut().find(|(key, _, _)| key == stem) {
            Some((_, files, time)) => {
                files.push(path);
                if mtime < *time {
                    *time = mtime;
                }
            }
            None => groups.push((stem.to_string(), vec![path], mtime)),
        }
    }
    // 新的在前：文件名里的时间戳是定长、可直接字典序比较。
    groups.sort_by(|a, b| b.0.cmp(&a.0));
    let mut removed = 0;
    // `.dmp` 单独再过一道「只留最新 3 份」的闸：日志按组保留 20 份没问题，
    // 但 dump 是二进制大文件，留那么多只是白占磁盘。
    let mut dumps_kept = 0usize;
    for (index, (_, files, mtime)) in groups.iter().enumerate() {
        let too_old = now
            .duration_since(*mtime)
            .map(|age| age > cutoff)
            .unwrap_or(false);
        // 保留规则：**最近 14 天内**且**没超出最多 20 组**的组留下。
        // 组一旦被淘汰，`.json` / `.log` / `.dmp` 一起删；组留下但 dump 超出
        // `CRASH_KEEP_DUMPS` 时，只删该组的 `.dmp`，报告仍留 —— 一行崩溃抬头 +
        // 调用栈是排查的大部分价值，`.dmp` 只在需要看原生栈时才用。
        let keep_group = index < CRASH_KEEP_FILES && !too_old;
        // 组内的 `.dmp` 是否超编（只算组没被整组删掉的那些）。
        let mut over_dump_quota = false;
        if keep_group {
            if files.iter().any(|p| p.extension().is_some_and(|e| e == "dmp")) {
                dumps_kept += 1;
                over_dump_quota = dumps_kept > CRASH_KEEP_DUMPS;
            }
        }
        if keep_group && !over_dump_quota {
            continue;
        }
        let mut deleted = false;
        for path in files {
            // 整组过期 ⇒ 全删；只是 dump 超编 ⇒ 只删这一组的 `.dmp`，报告留着。
            if keep_group && path.extension().is_none_or(|e| e != "dmp") {
                continue;
            }
            if std::fs::remove_file(path).is_ok() {
                deleted = true;
            }
        }
        // 返回值只统计「整组被淘汰」的数量（dump 单删不算，报告还在）。
        if deleted && !keep_group {
            removed += 1;
        }
    }
    removed
}

/// 装 Rust panic hook（幂等；`log::init` / `crash::install_hooks` 会调用）。
///
/// 除了正常日志那一行，额外把 panic 消息 + backtrace 写进结构化崩溃账本，
/// 插件归属取自崩溃线程的 `PLUGIN_SCOPE`。
pub fn install_panic_hook() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    if INSTALLED.set(()).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "(unknown)".to_string());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|text| (*text).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(non-string panic)".to_string());
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>").to_string();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let plugin = crate::log::current_plugin_id();
        let path = report_at(
            &default_root(),
            &plugin,
            "panic",
            &payload,
            &location,
            &thread_name,
            &backtrace,
            None,
        );
        if !path.is_empty() {
            eprintln!("[lunac] panic 已写入崩溃账本：{path}");
        }
        previous(info);
    }));
}

/// 原生崩溃（Windows）：未处理的结构化异常 → 写 minidump + 结构化 JSON。
#[cfg(target_os = "windows")]
pub fn install_native_handler() {
    use std::os::windows::io::AsRawHandle;

    /// `EXCEPTION_RECORD` 的前 4 个字段（code / flags / 内嵌记录 / 出错地址）。
    #[repr(C)]
    struct ExceptionRecordHead {
        code: u32,
        flags: u32,
        record: *mut std::ffi::c_void,
        address: *mut std::ffi::c_void,
    }

    /// `LPEXCEPTION_POINTERS`：`SetUnhandledExceptionFilter` 的回调拿到的**就是**这个
    /// 指针，不是裸的 `EXCEPTION_RECORD`。以前直接把它当记录头读，于是
    /// `exception_code` / `exception_address` 记下来的是指针自身的值（堆地址），
    /// 现场全废。
    #[repr(C)]
    struct ExceptionPointers {
        exception_record: *const ExceptionRecordHead,
        context_record: *const std::ffi::c_void,
    }

    /// `MINIDUMP_EXCEPTION_INFORMATION`：`MiniDumpWriteDump` 的第 5 个参数。
    /// `packed(4)` 与 Windows 头一致（x64 下 `i32` 后面紧跟的不是 8 字节对齐）。
    #[repr(C, packed(4))]
    struct MinidumpExceptionInformation {
        thread_id: u32,
        exception_pointers: *mut std::ffi::c_void,
        client_pointers: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetCurrentThreadId() -> u32;
        fn SetUnhandledExceptionFilter(
            filter: Option<unsafe extern "system" fn(*mut std::ffi::c_void) -> i32>,
        ) -> *mut std::ffi::c_void;
    }
    #[link(name = "dbghelp")]
    extern "system" {
        fn MiniDumpWriteDump(
            process: isize,
            process_id: u32,
            file: *mut std::ffi::c_void,
            dump_type: u32,
            exception_param: *const std::ffi::c_void,
            user_stream: *const std::ffi::c_void,
            callback: *const std::ffi::c_void,
        ) -> i32;
    }

    /// `MiniDumpNormal | MiniDumpWithThreadInfo`：只留线程栈与线程信息（每个文件
    /// **约 200 KB**），够定位崩在哪个模块的哪个偏移，又不会写出 1 GB。
    ///
    /// CMD-131A 修的是这里的常量本身：原值 `0x0000_0002` 被注释当成
    /// `MiniDumpWithDataSegs`，但 Win32 的定义是
    /// `MiniDumpNormal = 0x0`、`MiniDumpWithDataSegs = 0x1`、
    /// **`MiniDumpWithFullMemory = 0x2`** —— 于是「以为写了 DataSegs、实际写了
    /// 整进程内存」，一天 4 次崩溃就是 4 GB 的 `.dmp`。现在按真正的常量取
    /// `MiniDumpNormal(0x0) | MiniDumpWithThreadInfo(0x1000)`。
    const DUMP_FLAGS: u32 = 0x0000_0000 | 0x0000_1000;
    /// 让系统继续原来的处理（终止进程）。
    const EXCEPTION_EXECUTE_HANDLER: i32 = 1;

    unsafe extern "system" fn filter(param: *mut std::ffi::c_void) -> i32 {
        // `param` 是 `LPEXCEPTION_POINTERS`；两级指针都要判空 —— 记录指针为空时
        // 只写日志，不拿它去喂 dump。
        let record: *const ExceptionRecordHead = if param.is_null() {
            std::ptr::null()
        } else {
            let pointers = &*(param as *const ExceptionPointers);
            pointers.exception_record
        };
        let (code, address) = if record.is_null() {
            (0u32, 0usize)
        } else {
            let head = &*record;
            (head.code, head.address as usize)
        };
        let root = default_root();
        let plugin = crate::log::current_plugin_id();
        let dir = crash_logs_dir(&root);
        let _ = std::fs::create_dir_all(&dir);
        let dmp = dir.join(format!(
            "crash-{}-{plugin}.dmp",
            crate::log::utc_file_stamp()
        ));
        let mut dump_note = String::from("minidump: (未写出)");
        let mut dump_path: Option<&Path> = None;
        if let Ok(file) = std::fs::File::create(&dmp) {
            // 第 5 个参数必须是 `MINIDUMP_EXCEPTION_INFORMATION`，不是异常记录本身；
            // 以前直接传 `param` ⇒ 类型不对，`MiniDumpWriteDump` 返回 0，dump 永远写不出来。
            let mut mei = MinidumpExceptionInformation {
                thread_id: GetCurrentThreadId(),
                exception_pointers: param,
                client_pointers: 0,
            };
            let mei_ptr = if param.is_null() {
                std::ptr::null()
            } else {
                &mut mei as *mut MinidumpExceptionInformation as *const std::ffi::c_void
            };
            let written = MiniDumpWriteDump(
                GetCurrentProcess(),
                std::process::id(),
                file.as_raw_handle(),
                DUMP_FLAGS,
                mei_ptr,
                std::ptr::null(),
                std::ptr::null(),
            );
            if written != 0 {
                dump_note = format!("minidump: {}", dmp.display());
                dump_path = Some(dmp.as_path());
            } else {
                let _ = std::fs::remove_file(&dmp);
            }
        }
        let path = report_at(
            &root,
            &plugin,
            "native",
            &format!(
                "exception_code=0x{code:08X} exception_address=0x{address:016X}\n{dump_note}"
            ),
            "",
            "main",
            "",
            dump_path,
        );
        if !path.is_empty() {
            eprintln!("[lunac] 原生崩溃已写入：{path}（{dump_note}）");
        }
        EXCEPTION_EXECUTE_HANDLER
    }

    unsafe {
        SetUnhandledExceptionFilter(Some(filter));
    }
}

/// 非 Windows：没有结构化异常 / minidump，只保留 panic 与显式上报两条来源。
#[cfg(not(target_os = "windows"))]
pub fn install_native_handler() {}

/// 一次性装全部钩子（幂等；`lunac_log_init` / daemon `prepare` 调）。
pub fn install_hooks() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        install_panic_hook();
        install_native_handler();
        // 启动时就清一轮过期崩溃文件：这是唯一「一定会走到」的时机
        // （进程崩了就没机会清理了）。
        let removed = cleanup_in(&crash_logs_dir(&default_root()));
        if removed > 0 {
            eprintln!("[lunac] 已清理 {removed} 组过期崩溃文件");
        }
    });
}

/// 写「本次启动」锚点；发现上次的标记还在 ⇒ 补一条 `unclean-exit` 崩溃报告。
pub fn write_start_marker(extra: &str) {
    let marker_dir = crate::log::log_dir();
    write_start_marker_in(&default_root(), &marker_dir, extra);
}

fn write_start_marker_in(root: &Path, marker_dir: &Path, extra: &str) {
    let _ = std::fs::create_dir_all(marker_dir);
    let marker = marker_dir.join("session.marker");
    if let Ok(previous) = std::fs::read_to_string(&marker) {
        let previous = previous.trim();
        // 同一进程的不同 FlutterEngine（插件窗）也会走到这里：pid 相同就不是
        // 「上一次运行」，不能误报 unclean-exit。
        if !previous.is_empty() && marker_pid(previous) != Some(std::process::id()) {
            let _ = report_at(
                root,
                "app",
                "unclean-exit",
                &format!(
                    "上一次运行没有正常退出（未捕获崩溃 / 被强杀 / 断电）。\n\
                     上次会话: {previous}\n\
                     本次 exe={}\n本次 args={:?}\n{extra}",
                    std::env::current_exe()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    std::env::args().skip(1).collect::<Vec<_>>(),
                ),
                "",
                "main",
                "",
                None,
            );
        }
    }
    let marker_text = format!(
        "pid={} started={} version={} exe={}",
        std::process::id(),
        crate::log::utc_stamp(),
        env!("CARGO_PKG_VERSION"),
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    );
    let _ = std::fs::write(&marker, marker_text);
}

/// 从会话标记里取 pid（`pid=1234 ...`）。坏数据 = None（按「上次异常退出」处理）。
fn marker_pid(text: &str) -> Option<u32> {
    text.split_whitespace()
        .find_map(|part| part.strip_prefix("pid="))
        .and_then(|value| value.parse::<u32>().ok())
}

/// 正常退出：删掉「还在跑」标记。下一次启动就不会误报 `unclean-exit`。
pub fn clear_start_marker() {
    clear_start_marker_in(&crate::log::log_dir());
}

fn clear_start_marker_in(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("session.marker"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-crash-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// R3：结构化崩溃报告落在 `logs/crashes/`，字段齐全且带上插件归属。
    #[test]
    fn crash_report_is_structured_and_attributed_to_the_plugin() {
        let root = temp_root("report");
        let path = report_at(
            &root,
            "ai",
            "panic",
            "boom 1\nsecond line",
            "src/agent.rs:1:2",
            "worker-1",
            "stack frame 1\nframe 2",
            None,
        );
        assert!(path.contains("logs"), "{path}");
        assert!(path.ends_with(".json"), "{path}");
        let file = PathBuf::from(&path);
        let name = file.file_name().and_then(|n| n.to_str()).unwrap().to_string();
        assert!(name.starts_with("crash-"), "{name}");
        assert!(name.contains("-ai"), "文件名要带插件归属：{name}");
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        for key in [
            "ts",
            "plugin_id",
            "thread",
            "message",
            "location",
            "backtrace",
            "pid",
            "version",
        ] {
            assert!(value.get(key).is_some(), "缺字段 {key}: {value}");
        }
        assert_eq!(value["plugin_id"], "ai");
        assert_eq!(value["thread"], "worker-1");
        assert_eq!(value["location"], "src/agent.rs:1:2");
        assert!(value["message"].as_str().unwrap().contains("boom 1"));
        assert_eq!(value["pid"].as_u64(), Some(std::process::id() as u64));
        assert_eq!(value["kind"], "panic");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R3：崩溃摘要追加到 `logs/plugins/<plugin_id>/error.log`。
    #[test]
    fn crash_summary_is_appended_to_the_plugin_error_log() {
        let root = temp_root("summary");
        report_at(&root, "music", "panic", "audio device lost", "music.rs:9:1", "main", "", None);
        report_at(&root, "music", "native", "second crash", "music.rs:10:1", "main", "", None);
        let log = crate::paths::plugin_logs_dir(&root, "music").join("error.log");
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("kind=panic"), "{text}");
        assert!(text.contains("kind=native"), "{text}");
        assert!(text.contains("audio device lost"), "{text}");
        assert!(text.contains("report="), "摘要要指向 JSON 现场：{text}");
        // ai 插件目录不能被 music 的崩溃污染。
        assert!(!crate::paths::plugin_logs_dir(&root, "ai").join("error.log").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R3：同一秒同一插件连续崩溃必须各自成文件，不能覆盖旧现场。
    #[test]
    fn duplicate_reports_in_the_same_second_never_overwrite() {
        let root = temp_root("unique");
        let first = report_at(&root, "pet", "panic", "one", "", "main", "", None);
        let second = report_at(&root, "pet", "panic", "two", "", "main", "", None);
        assert_ne!(first, second);
        assert!(second.ends_with("-1.json"), "{second}");
        assert!(std::fs::read_to_string(&first).unwrap().contains("one"));
        assert!(std::fs::read_to_string(&second).unwrap().contains("two"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// P1-15：崩溃正文进盘前必须脱敏 —— 这份文件会被贴进 issue。
    #[test]
    fn crash_text_is_masked_before_it_hits_the_disk() {
        let root = temp_root("mask");
        let path = report_at(
            &root,
            "proxy",
            "panic",
            "curl -H \"Authorization: Bearer realtoken123\" https://bob:pw999@httpbin.example/v1\napi_key=sk-verysecretvalue vmess://eyJhZGQiOiIxLjIuMy40In0=",
            "",
            "main",
            "Authorization: Bearer realtoken123",
            None,
        );
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let text = value.to_string();
        for leaked in ["realtoken123", "sk-verysecretvalue", "eyJhZQiOiIxLjIuMy40In0="] {
            assert!(!text.contains(leaked), "{leaked} 不该出现在崩溃报告里：{text}");
        }
        assert!(
            !text.contains("bob:pw999"),
            "URL 里的凭据段要抹掉：{text}"
        );
        assert!(text.contains("curl -H"), "无害部分要保留：{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R3：崩溃报告按「14 天 / 最多 20 组」清理，且 `.json` 与 `.dmp` 成组删。
    #[test]
    fn retention_keeps_recent_crashes_and_prunes_the_rest() {
        let dir = temp_root("retention");
        // 造 25 组（超过 20 的上限），每组一个 .json + 一个 .dmp。
        for i in 0..25 {
            let stem = format!("crash-20261101-{:06}-ai", i);
            std::fs::write(dir.join(format!("{stem}.json")), "{}").unwrap();
            std::fs::write(dir.join(format!("{stem}.dmp")), "x").unwrap();
        }
        // 与崩溃无关的文件不能被碰。
        std::fs::write(dir.join("lunac-2026-11-01.log"), "keep").unwrap();
        std::fs::write(dir.join("session.marker"), "keep").unwrap();

        let removed = cleanup_in(&dir);
        assert_eq!(removed, 5, "25 组里应删掉最旧的 5 组");
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            left.iter()
                .filter(|n| n.starts_with("crash-") && n.ends_with(".json"))
                .count(),
            20,
            "崩溃报告最多留 20 个"
        );
        assert_eq!(
            left.iter().filter(|n| n.ends_with(".dmp")).count(),
            CRASH_KEEP_DUMPS,
            "minidump 有更紧的独立上限（只留最新 {CRASH_KEEP_DUMPS} 份）"
        );
        for i in 24 - CRASH_KEEP_DUMPS + 1..25 {
            assert!(
                left.contains(&format!("crash-20261101-{i:06}-ai.dmp")),
                "最新的 {CRASH_KEEP_DUMPS} 份 dump 必须都在（缺 {i}）"
            );
        }
        assert!(left.contains(&"lunac-2026-11-01.log".to_string()), "普通日志不归它管");
        assert!(left.contains(&"session.marker".to_string()), "会话标记不归它管");
        // 最新的那组必须还在。
        assert!(left.contains(&"crash-20261101-000024-ai.json".to_string()));
        assert!(!left.contains(&"crash-20261101-000000-ai.json".to_string()));

        // 再清一次是幂等的（保留 20 组，没得删）。
        assert_eq!(cleanup_in(&dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R3：`/api/core/logs/crashes` 的读侧 —— 可按插件筛选、按时间倒序。
    #[test]
    fn listing_recent_crashes_filters_by_plugin_and_sorts_desc() {
        let root = temp_root("list");
        report_at(&root, "ai", "panic", "old ai", "", "main", "", None);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        report_at(&root, "music", "panic", "music crash", "", "main", "", None);
        report_at(&root, "ai", "native", "new ai", "", "main", "", None);

        let all = list_recent_at(&root, None, 10);
        assert_eq!(all.len(), 3);
        assert!(all[0]["path"].as_str().unwrap().ends_with(".json"));
        let ai = list_recent_at(&root, Some("ai"), 10);
        assert_eq!(ai.len(), 2, "只返回 ai 插件的报告");
        assert!(ai.iter().all(|v| v["plugin_id"] == "ai"));
        assert_eq!(list_recent_at(&root, Some("proxy"), 10).len(), 0);
        assert_eq!(list_recent_at(&root, None, 1).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 上次标记还在 ⇒ 本次启动补一条 `unclean-exit`；正常清理后不再报。
    #[test]
    fn leftover_session_marker_is_reported_as_unclean_exit() {
        let root = temp_root("marker");
        let marker_dir = root.join("logs").join("app");
        clear_start_marker_in(&marker_dir);
        write_start_marker_in(&root, &marker_dir, "first");
        // 同进程的第二个 FlutterEngine（插件窗）再 init 一次：不能误报。
        write_start_marker_in(&root, &marker_dir, "second-engine");
        let report_count = |root: &Path| list_recent_at(root, None, 100).len();
        assert_eq!(report_count(&root), 0, "同一 pid 重复 init 不该算闪退");
        // 模拟「上次是另一个进程」：标记还在，但 pid 不是当前进程。
        std::fs::write(
            marker_dir.join("session.marker"),
            "pid=999999 started=2026-11-22T00:00:00Z version=1.0.0 exe=old.exe",
        )
        .unwrap();
        assert_eq!(report_count(&root), 0, "正常启动不该产生崩溃文件");
        write_start_marker_in(&root, &marker_dir, "second");
        let crashes = list_recent_at(&root, None, 10);
        assert_eq!(crashes.len(), 1, "应补一条 unclean-exit 崩溃记录");
        assert_eq!(crashes[0]["kind"], "unclean-exit");
        assert_eq!(crashes[0]["plugin_id"], "app");
        assert!(crashes[0]["message"]
            .as_str()
            .unwrap()
            .contains("pid=999999"));
        clear_start_marker_in(&marker_dir);
        assert!(!marker_dir.join("session.marker").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
