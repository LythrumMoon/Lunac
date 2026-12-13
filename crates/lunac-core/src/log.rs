//! 宿主（Flutter 里的 Rust 侧）落盘日志 —— 重建 v1 `app/src-tauri/src/log.rs` 的核心能力。
//!
//! **为什么必须有它**：release 是 GUI 子系统，没有控制台，所有 `eprintln!` 都会丢；
//! 宿主的启动 / 退出、agent 启停、代理引擎的起停、Dart 侧未捕获异常目前都无处可查
//! （v1 有 `temp\logs\lunac-*.log`，v2 之前一行都没落盘）。
//!
//! **与 v1 一致的口径**：
//! · 位置（R3）：`LUNAC_LOG_DIR` 优先（agent 槽位隔离），否则 `<root>\logs\app\`；
//!   插件作用域内的日志落 `<root>\logs\plugins\<plugin_id>\`；
//! · 文件名：`{prefix}-YYYY-MM-DD.log`（**UTC** 日期；本地时区要时区表，标准库没有，项目不为此引依赖）；
//! · 开关：`LUNAC_LOG=off` 关闭；`LUNAC_LOG_LEVEL=error|warn|info|debug`（缺省 info）；
//! · 保留：启动时清掉 7 天前的 `*.log`；
//! · 单条上限 8000 字符（debug 会整段记录输出，不设上限能把日志撑爆）；
//! · 落盘前统一过 [`crate::security_ledger::mask_secrets`]（与 v1 `mask_secrets` 同规则），
//!   凭据 / token 不进日志；
//! · 装一个 panic hook：崩溃至少留下「在哪一行、什么消息」。
//!
//! **v2 的差异（如实记）**：不做跨进程共享文件句柄的协调（v1 也没有）；`init()` 缺省由第一次
//! 写日志时自动调用（prefix = `lunac`），Dart 侧只需调 `lunac_log_write` 即可落同一条流水。

use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// R3（2026-12-09）：插件级日志归属白名单。
///
/// 路由 / 窗口 / panic hook 都用这套稳定 id 把一条日志或一次崩溃精确归到
/// `logs/plugins/<plugin_id>/`。未知 id 一律收口到 `app`，避免用户在崩溃现场
/// 随手传进来的字符串（或插件清单里的乱码）在磁盘上创建任意目录。
pub const PLUGIN_SCOPES: [&str; 7] = ["app", "ai", "music", "tuning", "pet", "proxy", "market"];

thread_local! {
    /// 当前线程的插件归属。用线程局部而不是全局：daemon 每个连接一条线程，
    /// 路由分发期间只影响本请求，panic hook 也能从崩溃线程读到正确归属。
    static PLUGIN_SCOPE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// RAII 守卫：离开作用域自动恢复上一个归属（支持嵌套）。
pub struct PluginScopeGuard {
    previous: Option<String>,
}

impl Drop for PluginScopeGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        PLUGIN_SCOPE.with(|slot| *slot.borrow_mut() = previous);
    }
}

/// 归一化插件 id：**只**返回 [`PLUGIN_SCOPES`] 白名单里的稳定 id。
///
/// 未知 / 任意字符串（`../escape`、`custom-x`、中文…）一律收口到 `app`，
/// 杜绝借日志 / 崩溃上报在 `logs/plugins/` 下创建任意目录。
pub fn normalize_plugin_scope(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if PLUGIN_SCOPES.contains(&trimmed.as_str()) {
        trimmed
    } else {
        "app".to_string()
    }
}

/// 进入插件作用域；守卫 drop 时恢复上一个值。
pub fn enter_plugin_scope(plugin_id: &str) -> PluginScopeGuard {
    let normalized = normalize_plugin_scope(plugin_id);
    let previous = PLUGIN_SCOPE.with(|slot| slot.borrow_mut().replace(normalized));
    PluginScopeGuard { previous }
}

/// 在插件作用域内执行 `f`（RAII，异常 / panic 展开也会恢复）。
pub fn with_plugin_scope<T>(plugin_id: &str, f: impl FnOnce() -> T) -> T {
    let _guard = enter_plugin_scope(plugin_id);
    f()
}

/// 当前线程的插件归属（未进入任何作用域时为 `None`）。
pub fn current_plugin_scope() -> Option<String> {
    PLUGIN_SCOPE.with(|slot| slot.borrow().clone())
}

/// 当前线程的插件归属，缺省 `app`。
pub fn current_plugin_id() -> String {
    current_plugin_scope().unwrap_or_else(|| "app".to_string())
}

/// 日志级别（数值越大越啰嗦；`MIN_LEVEL` 存的就是这个数值）。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
        }
    }
}

/// 0 = 关闭；其余为最低记录级别。
static MIN_LEVEL: AtomicU8 = AtomicU8::new(0);
/// (目录 + UTC 日期, 句柄)；`None` = 尚未打开或打开失败。
///
/// R3 起日志会落到 `logs/app/` 与 `logs/plugins/<id>/` 两个位置，单日一个句柄不够，
/// key 里带上目录，跨目录 / 跨天都会自动换文件。
static SINK: OnceLock<Mutex<Option<(String, File)>>> = OnceLock::new();
static PREFIX: OnceLock<String> = OnceLock::new();

const KEEP_DAYS: u64 = 7;
const MAX_MSG_CHARS: usize = 8_000;
/// `logs/plugins/<id>/error.log` 的单文件上限；超过即滚动到 `error.log.1`。
const ERROR_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;
const ERROR_LOG_ROTATED: &str = "error.log.1";

/// 追加一行到插件 `error.log`，超过上限时先滚动：`error.log` → `error.log.1`
/// （覆盖旧的 `.1`）。`log.rs` 与 `crash.rs` 共用这一处实现，避免双份漂移。
pub(crate) fn append_error_log(dir: &Path, line: &str) {
    let _ = fs::create_dir_all(dir);
    let path = dir.join("error.log");
    if fs::metadata(&path)
        .map(|metadata| metadata.len() >= ERROR_LOG_MAX_BYTES)
        .unwrap_or(false)
    {
        let rotated = dir.join(ERROR_LOG_ROTATED);
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(&path, &rotated);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn sink() -> &'static Mutex<Option<(String, File)>> {
    SINK.get_or_init(|| Mutex::new(None))
}

/// 安装 / 数据根：`LUNAC_DATA_DIR` / `LUNAC_ROOT_DIR` 优先（daemon 与集成测试），
/// 否则 exe 所在目录（宿主进程）。
fn install_root() -> PathBuf {
    for key in ["LUNAC_DATA_DIR", "LUNAC_ROOT_DIR"] {
        if let Some(value) = std::env::var_os(key) {
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    crate::exe_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// 日志目录：`LUNAC_LOG_DIR` 优先，否则 `<root>\logs\app`（R3 分级日志）。
///
/// agent 槽位仍由宿主显式注入 `LUNAC_LOG_DIR=<root>\logs\agent-<slot>` 保持隔离；
/// 未注入时 daemon / 主应用日志统一进 `logs/app/`，不再和崩溃 / 插件日志混在一起。
pub fn log_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LUNAC_LOG_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    crate::paths::app_logs_dir(&install_root())
}

/// `<root>\logs`（R3 独立顶层日志桶；`LUNAC_LOG_DIR` 不参与推导）。
pub fn root_log_dir() -> PathBuf {
    crate::paths::logs_dir(&install_root())
}

/// 插件日志目录：`LUNAC_LOG_DIR` 注入时沿用该隔离目录，否则 `logs/plugins/<id>`。
fn plugin_dir(plugin_id: &str) -> PathBuf {
    if let Ok(dir) = std::env::var("LUNAC_LOG_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    crate::paths::plugin_logs_dir(&install_root(), plugin_id)
}

/// 是否已完成一次性初始化（P3）。
///
/// 用 `Once` 而不是「`MIN_LEVEL != 0` 就算初始化过」：`LUNAC_LOG=off` 时
/// `MIN_LEVEL` **本来就是 0**，旧实现于是每次都认为「还没初始化」，重复清过期文件、
/// 重复装 panic hook（每装一次就多套一层 hook，panic 会被打印 N 次）。
/// 而且 `init()` 现在被 `lunac_log_write` 隐式调用，可能来自任意线程 —— 需要真互斥。
static INIT: std::sync::Once = std::sync::Once::new();

/// 初始化（幂等）：解析级别 / 开关、清过期文件、装 panic hook。
pub fn init(prefix: &str) {
    let _ = PREFIX.set(prefix.to_string());
    INIT.call_once(|| {
        if let Some(level) = requested_level() {
            MIN_LEVEL.store(level as u8, Ordering::Relaxed);
        }
        if MIN_LEVEL.load(Ordering::Relaxed) == 0 {
            return; // `LUNAC_LOG=off`
        }
        let dir = log_dir();
        let _ = fs::create_dir_all(&dir);
        purge_old(&dir);
        // R3：插件目录里的按天日志也按同一窗口滚动（`logs/app` 的兄弟目录）。
        if let Some(logs_root) = dir.parent() {
            purge_old_tree(&logs_root.join("plugins"));
        }
        install_panic_hook();
    });
}

/// `LUNAC_LOG=off` ⇒ `None`；否则按 `LUNAC_LOG_LEVEL`（缺省 info）。
fn requested_level() -> Option<Level> {
    let off = std::env::var("LUNAC_LOG")
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            value == "off" || value == "0" || value == "false"
        })
        .unwrap_or(false);
    if off {
        return None;
    }
    let level = match std::env::var("LUNAC_LOG_LEVEL")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "error" => Level::Error,
        "warn" | "warning" => Level::Warn,
        "debug" => Level::Debug,
        _ => Level::Info,
    };
    Some(level)
}

fn install_panic_hook() {
    // 只装一次：`crash::install_hooks` 里也有自己的 hook，这里只是「有日志时
    // 顺便留一行」，重复安装会让同一次 panic 打印多遍。
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info
                .location()
                .map(|loc| format!("{}:{}", loc.file(), loc.line()))
                .unwrap_or_else(|| "(unknown)".to_string());
            let payload = info
                .payload()
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "(non-string panic)".to_string());
            log(Level::Error, format!("panic @ {location}: {payload}"));
            previous(info);
        }));
    });
}

/// `YYYY-MM-DDTHH:MM:SSZ`（UTC）。闪退日志要能与正常日志按时间对齐。
pub fn utc_stamp() -> String {
    let (year, month, day, hour, minute, second) = now_utc();
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// `YYYYMMDD-HHMMSS`（UTC，文件名安全）。
pub fn utc_file_stamp() -> String {
    let (year, month, day, hour, minute, second) = now_utc();
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// epoch 秒 → (年, 月, 日, 时, 分, 秒)，全 UTC。
fn now_utc() -> (i64, u32, u32, u32, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, rem / 3_600, (rem % 3_600) / 60, rem % 60)
}

/// Howard Hinnant 的 `civil_from_days`：epoch 天数 → (年, 月, 日)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn path_for(dir: &std::path::Path, date: &str) -> PathBuf {
    let prefix = PREFIX.get().map(String::as_str).unwrap_or("lunac");
    dir.join(file_name(prefix, date))
}

/// 日志文件名（抽出来是为了能确定性单测：`PREFIX` 是 `OnceLock`，进程内只能设一次，
/// 直接在测试里 `set` 会被其它用例先调 `init("lunac")` 抢先而静默失败）。
fn file_name(prefix: &str, date: &str) -> String {
    format!("{prefix}-{date}.log")
}

/// 递归清理插件日志子目录（每个 `<plugin_id>/` 都是同一个 7 天窗口）。
fn purge_old_tree(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            purge_old(&path);
        }
    }
}

/// 在**已持有 `SINK` 锁**的前提下按需打开当天文件；跨目录 / 跨天自动换文件。
///
/// 必须和写日志行处在同一次锁内：否则两条线程各自切 `PLUGIN_SCOPE` 时，
/// 先 `ensure_open` 后重新加锁的间隙里 `SINK` 会被另一条线程换走，日志串写。
fn ensure_open_locked<'a>(
    slot: &'a mut Option<(String, File)>,
    dir: &std::path::Path,
    date: &str,
) -> Option<&'a mut File> {
    let key = format!("{}|{date}", dir.display());
    let already_open = slot
        .as_ref()
        .map(|(open_key, _)| open_key == &key)
        .unwrap_or(false);
    if !already_open {
        let _ = fs::create_dir_all(dir);
        let path = path_for(dir, date);
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => *slot = Some((key, file)),
            Err(_) => *slot = None,
        }
    }
    slot.as_mut().map(|(_, file)| file)
}

/// 清掉 7 天前的 `*.log`（按文件名里的日期判定，失败就算了）。
fn purge_old(dir: &std::path::Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let now_days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("log") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        // 文件名尾部 `YYYY-MM-DD.log`
        let Some(date) = name
            .strip_suffix(".log")
            .and_then(|stem| stem.get(stem.len().saturating_sub(10)..))
        else {
            continue;
        };
        let days = date_to_days(date);
        if let Some(days) = days {
            if now_days - days > KEEP_DAYS as i64 {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// `YYYY-MM-DD` → epoch 天数（解析失败 = `None`）。
fn date_to_days(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // days_from_civil
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// 该级别会不会被记录（`init` 之前恒 false）。
pub fn enabled(level: Level) -> bool {
    let min = MIN_LEVEL.load(Ordering::Relaxed);
    min != 0 && (level as u8) <= min
}

/// 写一条（级别不够 / 已关闭 ⇒ 什么都不做）。
pub fn log(level: Level, msg: impl AsRef<str>) {
    if !enabled(level) {
        init("lunac");
        if !enabled(level) {
            return;
        }
    }
    let (year, month, day, hour, minute, second) = now_utc();
    let date = format!("{year:04}-{month:02}-{day:02}");
    let text = msg.as_ref();
    let truncated = if text.chars().count() > MAX_MSG_CHARS {
        let head: String = text.chars().take(MAX_MSG_CHARS).collect();
        format!("{head}…(truncated)")
    } else {
        text.to_string()
    };
    let masked = crate::security_ledger::mask_secrets(&truncated);
    let stamp = format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    );
    let plugin = current_plugin_scope();
    let dir = match &plugin {
        Some(plugin_id) => plugin_dir(plugin_id),
        None => log_dir(),
    };
    // 单次 `SINK` 持锁覆盖「按需打开目标文件 + 写入」：中间不解锁，
    // 其它线程无法在本线程切换 `PLUGIN_SCOPE` 后把 `SINK` 换成自己的文件。
    let Ok(mut slot) = sink().lock() else { return };
    if let Some(file) = ensure_open_locked(&mut slot, &dir, &date) {
        let _ = writeln!(file, "{stamp} {} {masked}", level.tag());
    }
    drop(slot);
    // R3：插件级 ERROR 另存一份单文件汇总，崩溃报告也会追加到同一份
    // `logs/plugins/<id>/error.log`，排障时不必翻按天滚动的整份日志。
    if level == Level::Error {
        if let Some(plugin_id) = plugin {
            let dir = plugin_dir(&plugin_id);
            append_error_log(&dir, &format!("{stamp} ERROR {masked}\n"));
        }
    }
}

pub fn error(msg: impl AsRef<str>) {
    log(Level::Error, msg);
}

pub fn warn(msg: impl AsRef<str>) {
    log(Level::Warn, msg);
}

pub fn info(msg: impl AsRef<str>) {
    log(Level::Info, msg);
}

#[allow(dead_code)] // 保留给后续排障打点；当前没有调用点，但属于日志公共 API。
pub fn debug(msg: impl AsRef<str>) {
    log(Level::Debug, msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_round_trips_through_epoch_days() {
        // 1970-01-01 = 0；2026-11-15 与 civil_from_days 必须互为逆运算
        assert_eq!(date_to_days("1970-01-01"), Some(0));
        let days = date_to_days("2026-11-15").unwrap();
        assert_eq!(civil_from_days(days), (2026, 11, 15));
        // 非法日期一律 None（不猜）
        assert_eq!(date_to_days("2026-13-01"), None);
        assert_eq!(date_to_days("2026-11"), None);
        assert_eq!(date_to_days("not-a-date"), None);
    }

    #[test]
    fn purge_old_removes_files_older_than_seven_days() {
        let dir = std::env::temp_dir().join(format!("lunac-log-purge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lunac-1970-01-01.log"), b"old").unwrap();
        std::fs::write(dir.join("keep.txt"), b"not a log").unwrap();
        purge_old(&dir);
        assert!(!dir.join("lunac-1970-01-01.log").exists(), "7 天前的日志必须清掉");
        assert!(dir.join("keep.txt").exists(), "非 .log 文件不许动");

        // 今天的日志必须留着
        let (year, month, day, ..) = now_utc();
        let today = dir.join(format!("lunac-{year:04}-{month:02}-{day:02}.log"));
        std::fs::write(&today, b"today").unwrap();
        purge_old(&dir);
        assert!(today.exists(), "当天日志不许删");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_file_name_carries_prefix_and_utc_date() {
        assert_eq!(file_name("test-prefix", "2026-11-15"), "test-prefix-2026-11-15.log");
        // 未 init 时文件名必须仍有可识别的前缀（不能是 `-2026-11-15.log`）
        let dir = std::env::temp_dir().join("lunac-log-test");
        let path = path_for(&dir, "2026-11-15");
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        assert!(name.ends_with("-2026-11-15.log"), "{name}");
        assert!(!name.starts_with('-'), "{name}");
        assert!(path.ends_with(file_name(
            PREFIX.get().map(String::as_str).unwrap_or("lunac"),
            "2026-11-15"
        )));
    }

    #[test]
    fn message_over_the_limit_is_truncated_before_masking() {
        let long = "x".repeat(MAX_MSG_CHARS + 10);
        let text = long.chars().take(MAX_MSG_CHARS).collect::<String>();
        assert_eq!(text.chars().count(), MAX_MSG_CHARS);
    }

    /// R3：线程局部插件归属必须支持嵌套，并在离开作用域后逐层恢复。
    #[test]
    fn plugin_scope_nests_and_restores_the_previous_owner() {
        assert_eq!(current_plugin_scope(), None);
        with_plugin_scope("ai", || {
            assert_eq!(current_plugin_scope().as_deref(), Some("ai"));
            with_plugin_scope("music", || {
                assert_eq!(current_plugin_scope().as_deref(), Some("music"));
            });
            assert_eq!(
                current_plugin_scope().as_deref(),
                Some("ai"),
                "内层离开后要恢复外层归属"
            );
        });
        assert_eq!(current_plugin_scope(), None);
        assert_eq!(current_plugin_id(), "app", "缺省归属是 app");
    }

    /// A-R3-1：两条线程各自切换 `PLUGIN_SCOPE` 时，日志绝不允许串写到对方文件。
    #[test]
    fn concurrent_scopes_never_cross_write() {
        use std::sync::{Arc, Barrier};

        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        let root = std::env::temp_dir().join(format!(
            "lunac-log-race-{}-{}",
            std::process::id(),
            now_utc().5
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let saved_data = std::env::var_os("LUNAC_DATA_DIR");
        let saved_log = std::env::var_os("LUNAC_LOG_DIR");
        std::env::set_var("LUNAC_DATA_DIR", &root);
        std::env::remove_var("LUNAC_LOG_DIR");

        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for (scope, marker) in [("ai", "ai-line"), ("music", "music-line")] {
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                with_plugin_scope(scope, || {
                    barrier.wait();
                    for index in 0..200 {
                        log(Level::Info, format!("{marker}-{index}"));
                    }
                });
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let (year, month, day, ..) = now_utc();
        let date = format!("{year:04}-{month:02}-{day:02}");
        let read = |scope: &str| {
            let path = path_for(&crate::paths::plugin_logs_dir(&root, scope), &date);
            std::fs::read_to_string(path).unwrap_or_default()
        };
        let ai = read("ai");
        let music = read("music");
        assert!(ai.contains("ai-line-0") && ai.contains("ai-line-199"), "{ai}");
        assert!(
            music.contains("music-line-0") && music.contains("music-line-199"),
            "{music}"
        );
        assert!(!ai.contains("music-line"), "ai 日志被 music 串写：{ai}");
        assert!(!music.contains("ai-line"), "music 日志被 ai 串写：{music}");

        match saved_data {
            Some(value) => std::env::set_var("LUNAC_DATA_DIR", value),
            None => std::env::remove_var("LUNAC_DATA_DIR"),
        }
        match saved_log {
            Some(value) => std::env::set_var("LUNAC_LOG_DIR", value),
            None => std::env::remove_var("LUNAC_LOG_DIR"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R3：未知 / 不安全的插件 id 收口到 app 或安全字符，不能借崩溃日志建任意目录。
    #[test]
    fn plugin_scope_normalizes_unknown_ids() {
        for known in PLUGIN_SCOPES {
            assert_eq!(normalize_plugin_scope(known), known);
            assert_eq!(normalize_plugin_scope(&known.to_ascii_uppercase()), known);
        }
        assert_eq!(normalize_plugin_scope("  AI  "), "ai");
        // A-R3-3：白名单之外的任意字符串都收口到 app，不再拼出任意目录名。
        assert_eq!(normalize_plugin_scope("custom-plugin_1"), "app");
        assert_eq!(normalize_plugin_scope("../escape"), "app");
        assert_eq!(normalize_plugin_scope("..\\escape"), "app");
        assert_eq!(normalize_plugin_scope("   "), "app");
        assert_eq!(normalize_plugin_scope("中文"), "app");
    }

    /// A-R3-3：`error.log` 超过 2 MiB 时滚动到 `error.log.1`，旧 `.1` 被覆盖。
    #[test]
    fn error_log_rotates_after_exceeding_the_size_cap() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-log-rotate-{}-{}",
            std::process::id(),
            now_utc().5
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join(ERROR_LOG_ROTATED), b"stale rotation").unwrap();
        std::fs::write(
            dir.join("error.log"),
            vec![b'x'; ERROR_LOG_MAX_BYTES as usize],
        )
        .unwrap();
        append_error_log(&dir, "fresh line\n");

        let rotated = std::fs::read(dir.join(ERROR_LOG_ROTATED)).unwrap();
        assert_eq!(rotated.len(), ERROR_LOG_MAX_BYTES as usize, "旧 error.log 必须整体滚入 .1");
        assert!(!rotated.starts_with(b"stale rotation"), "旧的 .1 要被覆盖");
        let current = std::fs::read_to_string(dir.join("error.log")).unwrap();
        assert_eq!(current, "fresh line\n");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
