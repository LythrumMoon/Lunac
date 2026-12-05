//! 闪退日志：Dart 未捕获异常 / Rust panic / 原生崩溃（minidump）。
//!
//! 全部落在 `<exe 根>\cache\logs\`（`LUNAC_LOG_DIR` 优先）：
//!   · `crash-YYYYMMDD-HHMMSS.log` —— 每条崩溃一行抬头 + 完整 stack；
//!   · `crash-YYYYMMDD-HHMMSS.dmp` —— Windows 上「未处理的结构化异常」的 minidump，
//!     可用 `docs/parse-minidump.ps1` 或 WinDbg 打开（`!analyze -v`）。
//!
//! 为什么单独一份文件：正常日志按日期滚动、只保留 7 天，而且用户报「闪退」时最需要的是
//! **崩溃那一刻**的现场；混在几千行日志里既难找、也可能先被清掉。这里一个进程一次崩溃
//! 一个文件，永不与正常日志混写。
//!
//! 三条来源：
//!   1. Dart：`PlatformDispatcher.onError` / `FlutterError.onError` → `lunac_crash_log`；
//!   2. Rust：`panic` → panic hook（`write` 带 `Backtrace`）；
//!   3. 原生：Windows `SetUnhandledExceptionFilter` → 写 minidump + 异常码 / 地址。
//!
//! 边界（如实记）：minidump 只有 Windows，且是「进程内」写的 —— 栈破坏到无法执行
//! 代码时仍然拿不到 dump；那种情况只能靠 WER 的系统级 dump。

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

/// 一个进程只写一个崩溃文件（重入时追加到同一个）。
static CRASH_FILE: OnceLock<PathBuf> = OnceLock::new();

fn logs_dir() -> PathBuf {
    crate::log::log_dir()
}

fn crash_file() -> &'static PathBuf {
    CRASH_FILE.get_or_init(|| {
        logs_dir().join(format!("crash-{}.log", crate::log::utc_file_stamp()))
    })
}

/// 追加一条崩溃记录，返回文件路径（空串 = 写不进去）。
///
/// `kind` 建议用稳定短词：`dart-uncaught` / `dart-flutter` / `panic` / `native` / `start`。
pub fn write(kind: &str, detail: &str) -> String {
    write_to_path(crash_file(), kind, detail)
}

/// `write` 的可测内核：路径由调用方给（单测用临时目录）。
///
/// **崩溃正文先过一遍脱敏**（P1-15）：panic 消息与 backtrace 里经常夹着用户正在跑的
/// 命令（`curl -H "Authorization: Bearer <真 token>"`）、请求 URL、甚至
/// `api_key=...`。这份文件会被用户贴进 issue，所以进盘前必须和账本同一套规则抹掉。
/// 抬头里的 `kind` / `pid` / 版本号是我们自己生成的，不参与脱敏。
fn write_to_path(path: &std::path::Path, kind: &str, detail: &str) -> String {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let masked_detail = crate::security_ledger::mask_secrets(detail);
    let mut text = String::new();
    text.push_str("========================================\n");
    text.push_str(&format!(
        "[{}] kind={kind} pid={} version={}\n",
        crate::log::utc_stamp(),
        std::process::id(),
        env!("CARGO_PKG_VERSION"),
    ));
    text.push_str(masked_detail.trim_end());
    text.push('\n');
    let ok = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .is_ok();
    if ok {
        path.display().to_string()
    } else {
        String::new()
    }
}

/// 崩溃文件的保留策略（P1-15）。
///
/// `cache\logs` 里除了崩溃文件还有按天滚动的正常日志，而崩溃文件是**永不清理**的：
/// `crash-*.dmp` 一个就是几十 MB，几个月下来能把磁盘吃满。这里按「最近 14 天 +
/// 最多 20 组」两道上限收 —— 崩溃文件与 minidump 同名成组，所以按**组**删（先删最旧的
/// 整组，`.log` 和 `.dmp` 一起走），不会留下「只有 log 没有 dump」或反过来的半组。
const CRASH_KEEP_DAYS: u64 = 14;
const CRASH_KEEP_FILES: usize = 20;
/// minidump 单独的更紧上限。
///
/// CMD-131A：即使把 dump 标志收窄到 `MiniDumpNormal | MiniDumpWithThreadInfo`，
/// 也没理由留 20 份 —— 崩溃通常是同一个 bug 反复触发，最新 3 份足够复盘。
const CRASH_KEEP_DUMPS: usize = 3;

/// 清理过期崩溃文件，返回删掉的组数。失败一律忽略（清理不该影响崩溃记录本身）。
pub fn cleanup_in(dir: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let cutoff = std::time::Duration::from_secs(CRASH_KEEP_DAYS * 24 * 3600);
    // `stem`（`crash-20261122-120000`）→ 该组的文件路径。
    let mut groups: Vec<(String, Vec<PathBuf>, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_prefix("crash-") else {
            continue;
        };
        // 只认 `crash-*.log` / `crash-*.dmp`，别的（`crashpad` 之类）不碰。
        if !(stem.ends_with(".log") || stem.ends_with(".dmp")) {
            continue;
        }
        let stem = stem.trim_end_matches(".log").trim_end_matches(".dmp");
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
        // 组一旦被淘汰，`.log` 与 `.dmp` 一起删（不留「只有 log 没有 dump」的半组）；
        // 组留下但 dump 超出 `CRASH_KEEP_DUMPS` 时，只删该组的 `.dmp`，日志仍留 ——
        // 一行崩溃抬头 + 异常码/偏移是排查的大部分价值，`.dmp` 只在需要看调用栈时才用。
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
            // 整组过期 ⇒ 全删；只是 dump 超编 ⇒ 只删这一组的 `.dmp`，日志留着。
            if keep_group && path.extension().is_none_or(|e| e != "dmp") {
                continue;
            }
            if std::fs::remove_file(path).is_ok() {
                deleted = true;
            }
        }
        // 返回值只统计「整组被淘汰」的数量（dump 单删不算，日志还在）。
        if deleted && !keep_group {
            removed += 1;
        }
    }
    removed
}

/// 装 Rust panic hook（幂等；`log::init` 会调用）。
///
/// 除了正常日志那一行，额外把 panic 消息 + backtrace 写进崩溃文件。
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
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let backtrace = std::backtrace::Backtrace::force_capture();
        let path = write(
            "panic",
            &format!(
                "thread={thread_name} location={location}\nmessage: {payload}\nbacktrace:\n{backtrace}"
            ),
        );
        if !path.is_empty() {
            eprintln!("[lunac] panic 已写入闪退日志：{path}");
        }
        previous(info);
    }));
}

/// 原生崩溃（Windows）：未处理的结构化异常 → 写 minidump。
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
        let dir = logs_dir();
        let _ = std::fs::create_dir_all(&dir);
        let dmp = dir.join(format!("crash-{}.dmp", crate::log::utc_file_stamp()));
        let mut dump_note = String::from("minidump: (未写出)");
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
            } else {
                let _ = std::fs::remove_file(&dmp);
            }
        }
        let path = write(
            "native",
            &format!(
                "exception_code=0x{code:08X} exception_address=0x{address:016X}\n{dump_note}"
            ),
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

/// 非 Windows：没有结构化异常 / minidump，只保留 panic 与 Dart 两条来源。
#[cfg(not(target_os = "windows"))]
pub fn install_native_handler() {}

/// 一次性装全部钩子（幂等；`lunac_log_init` 调）。
pub fn install_hooks() {
    install_panic_hook();
    install_native_handler();
    // 启动时就清一轮过期崩溃文件：这是唯一「一定会走到」的时机
    // （进程崩了就没机会清理了）。
    let removed = cleanup_in(&logs_dir());
    if removed > 0 {
        eprintln!("[lunac] 已清理 {removed} 组过期崩溃文件");
    }
}

/// 写「本次启动」锚点；发现上次的标记还在 ⇒ 补一条崩溃记录。
pub fn write_start_marker(extra: &str) {
    write_start_marker_in(&logs_dir(), extra);
}

fn write_start_marker_in(dir: &std::path::Path, extra: &str) {
    let _ = std::fs::create_dir_all(dir);
    let marker = dir.join("session.marker");
    if let Ok(previous) = std::fs::read_to_string(&marker) {
        let previous = previous.trim();
        // 同一进程的不同 FlutterEngine（插件窗）也会走到这里：pid 相同就不是
        // 「上一次运行」，不能误报 unclean-exit。
        if !previous.is_empty() && marker_pid(previous) != Some(std::process::id()) {
            let _ = write_to_path(
                &dir.join(format!("crash-{}.log", crate::log::utc_file_stamp())),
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
    clear_start_marker_in(&logs_dir());
}

fn clear_start_marker_in(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join("session.marker"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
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

    /// 崩溃文件：一行抬头 + 正文；同一进程重入追加到同一个文件。
    #[test]
    fn crash_log_is_written_once_per_process_and_appended() {
        let dir = temp_dir("log");
        let path = dir.join("crash-20261122-120000.log");
        let first = write_to_path(&path, "dart-uncaught", "boom 1");
        let second = write_to_path(&path, "panic", "boom 2");
        assert_eq!(first, second, "同一进程的崩溃必须写进同一个文件");
        assert!(first.contains("crash-"), "文件名要带 crash- 前缀：{first}");
        assert!(first.ends_with(".log"));
        let text = std::fs::read_to_string(&first).unwrap();
        assert!(text.contains("kind=dart-uncaught"), "{text}");
        assert!(text.contains("boom 1"));
        assert!(text.contains("kind=panic"), "{text}");
        assert!(text.contains("boom 2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-15：崩溃正文进盘前必须脱敏 —— 这份文件会被贴进 issue。
    #[test]
    fn crash_text_is_masked_before_it_hits_the_disk() {
        let dir = temp_dir("mask");
        let path = dir.join("crash-20261122-120000.log");
        let written = write_to_path(
            &path,
            "panic",
            "curl -H \"Authorization: Bearer realtoken123\" https://bob:pw999@httpbin.example/v1\n\
             api_key=sk-verysecretvalue vmess://eyJhZGQiOiIxLjIuMy40In0=",
        );
        let text = std::fs::read_to_string(&written).unwrap();
        // URL 里的 user:pass 由凭据段规则处理；这里的最小形态是「带 `:` 的 userinfo」，
        // `TYPE:` / `title:` 这类不带凭据的写法必须原样保留（见 security_ledger 的单测）。
        for leaked in ["realtoken123", "sk-verysecretvalue", "eyJhZGQiOiIxLjIuMy40In0="] {
            assert!(!text.contains(leaked), "{leaked} 不该出现在崩溃日志里：{text}");
        }
        assert!(
            !text.contains("bob:pw999"),
            "URL 里的凭据段要抹掉：{text}"
        );
        assert!(text.contains("kind=panic"), "抬头不参与脱敏：{text}");
        assert!(text.contains("curl -H"), "无害部分要保留：{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-15：崩溃文件按「14 天 / 最多 20 组」清理，且 `.log` 与 `.dmp` 成组删。
    #[test]
    fn retention_keeps_recent_crashes_and_prunes_the_rest() {
        let dir = temp_dir("retention");
        // 造 25 组（超过 20 的上限），每组一个 .log + 一个 .dmp。
        for i in 0..25 {
            let stem = format!("crash-20261101-{:06}", i);
            std::fs::write(dir.join(format!("{stem}.log")), "x").unwrap();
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
            left.iter().filter(|n| n.ends_with(".log") && n.starts_with("crash-")).count(),
            20,
            "崩溃日志最多留 20 个"
        );
        assert_eq!(
            left.iter().filter(|n| n.ends_with(".dmp")).count(),
            CRASH_KEEP_DUMPS,
            "minidump 有更紧的独立上限（只留最新 {CRASH_KEEP_DUMPS} 份）"
        );
        // 被砍掉 dump 的那些组，`.log` 仍按 20 组上限保留 —— 不能连日志一起删。
        assert_eq!(
            left.iter()
                .filter(|n| n.starts_with("crash-") && n.ends_with(".log"))
                .count(),
            20,
            "dump 超编只删 .dmp，对应的 .log 要留着"
        );
        for i in 24 - CRASH_KEEP_DUMPS + 1..25 {
            assert!(
                left.contains(&format!("crash-20261101-{i:06}.dmp")),
                "最新的 {CRASH_KEEP_DUMPS} 份 dump 必须都在（缺 {i}）"
            );
        }
        assert!(left.contains(&"lunac-2026-11-01.log".to_string()), "普通日志不归它管");
        assert!(left.contains(&"session.marker".to_string()), "会话标记不归它管");
        // 最新的那组必须还在。
        assert!(left.contains(&"crash-20261101-000024.log".to_string()));
        assert!(!left.contains(&"crash-20261101-000000.log".to_string()));

        // 再清一次是幂等的（保留 20 组，没得删）。
        assert_eq!(cleanup_in(&dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上次标记还在 ⇒ 本次启动补一条 `unclean-exit`；正常清理后不再报。
    #[test]
    fn leftover_session_marker_is_reported_as_unclean_exit() {
        let dir = temp_dir("marker");
        clear_start_marker_in(&dir);
        write_start_marker_in(&dir, "first");
        // 同进程的第二个 FlutterEngine（插件窗）再 init 一次：不能误报。
        write_start_marker_in(&dir, "second-engine");
        let crash_count = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("crash-"))
                .count()
        };
        assert_eq!(crash_count(&dir), 0, "同一 pid 重复 init 不该算闪退");
        // 模拟「上次是另一个进程」：标记还在，但 pid 不是当前进程。
        std::fs::write(
            dir.join("session.marker"),
            "pid=999999 started=2026-11-22T00:00:00Z version=1.0.0 exe=old.exe",
        )
        .unwrap();
        assert_eq!(crash_count(&dir), 0, "正常启动不该产生崩溃文件");
        write_start_marker_in(&dir, "second");
        let crash = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("crash-"))
            .map(|e| e.path())
            .expect("应补一条 unclean-exit 崩溃记录");
        let text = std::fs::read_to_string(&crash).unwrap();
        assert!(text.contains("kind=unclean-exit"), "{text}");
        assert!(text.contains("pid="), "要带上上次会话的 pid：{text}");
        clear_start_marker_in(&dir);
        assert!(!dir.join("session.marker").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
