// app_indexer.rs — System application scanner for Lunac
//
// Scans Start Menu (and the custom app registry) for launchable entries.
//
// 应用列表的存储：**落盘文件是唯一真相**
//   <exe 根>\temp\app-index-cache.json
// 搜索路径只读「文件对应的内存副本」（见 `CACHE`）—— 不做目录扫描、不写盘，
// 所以任何动作（窗口唤出/隐藏、切进插件、增删自定义启动项）都不会让搜索卡住。
// 全量扫描只发生在「后台刷新」路径上，扫完原子写回文件（并同步内存副本）。
//
// 2026-11 修订（P1-14）：每次击键都要走 `search_apps` → `apps()`，旧实现每次都
// `read_to_string` + `serde_json::from_str` 整个列表文件。现在磁盘只读一次，
// 之后命中 `CACHE`；写盘（`write_cache`）是唯一的失效点。

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 落盘文件版本号；结构不兼容时直接丢弃（等后台重扫重建）。
const SCAN_CACHE_VERSION: u32 = 1;
/// 后台重扫的最小间隔：热键唤出时若文件比这个更旧，就异步重扫一次。
/// 它只决定「何时刷新」，与「搜索读什么」无关 —— 搜索永远只读文件。
const REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(30);
/// 后台重建进行中标记，避免并发重复扫描 / 同时写同一个文件。
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// 列表文件：<exe 根>\cache\index\app-index-cache.json（纯缓存，可随时重建，随卸载一并清除）。
fn scan_cache_path() -> PathBuf {
    crate::storage::index_cache_dir().join("app-index-cache.json")
}

/// 落盘结构。`saved_ms` 只用来判断「结果有多旧、该不该后台重扫」。
#[derive(Clone, Serialize, Deserialize)]
struct PersistedScanCache {
    version: u32,
    saved_ms: u64,
    apps: Vec<AppEntry>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 读列表文件；缺失 / 损坏 / 版本不符一律 None（等同「还没有列表」）。
fn read_cache() -> Option<PersistedScanCache> {
    let text = fs::read_to_string(scan_cache_path()).ok()?;
    let payload: PersistedScanCache = serde_json::from_str(&text).ok()?;
    if payload.version != SCAN_CACHE_VERSION {
        return None;
    }
    Some(payload)
}

/// 进程内列表副本（P1-14）。
///
/// `None` = 还没有从磁盘读过；一旦读到有效文件就常驻，直到 `write_cache` 换掉它。
/// 每次击键的 `search_apps` 因此只付一次 `Vec<AppEntry>` 克隆，不再付
/// 「读文件 + 反序列化」一整轮 IO。
static CACHE: RwLock<Option<PersistedScanCache>> = RwLock::new(None);

/// 拿内存副本（没有就回落到磁盘一次，并把它填进缓冲）。
fn cached() -> Option<PersistedScanCache> {
    if let Ok(guard) = CACHE.read() {
        if let Some(payload) = guard.as_ref() {
            return Some(payload.clone());
        }
    }
    let payload = read_cache()?;
    if let Ok(mut guard) = CACHE.write() {
        *guard = Some(payload.clone());
    }
    Some(payload)
}

/// 把新内容写进内存副本（`write_cache` 成功落盘后调用）。
fn store_cache(apps: Vec<AppEntry>) {
    let payload = PersistedScanCache {
        version: SCAN_CACHE_VERSION,
        saved_ms: now_ms(),
        apps,
    };
    if let Ok(mut guard) = CACHE.write() {
        *guard = Some(payload);
    }
}

/// 当前应用列表 —— 搜索与列表命令的**唯一入口**。
/// **永不阻塞**：正常情况下只读内存副本，只有进程内第一次调用会碰一次文件。
pub fn apps() -> Vec<AppEntry> {
    let list = cached().map(|p| p.apps).unwrap_or_default();
    if list.is_empty() && !REFRESHING.load(Ordering::SeqCst) && !is_test_process() {
        // 空列表 = 索引此刻不可用（首启还没扫完 / 缓存文件丢失 / 上一轮写空了）。
        // 顺手排一次后台重建做兜底自愈；本函数仍然立刻返回 `[]`，不阻塞搜索。
        // 测试进程不排扫描：单测共用同一份缓存文件，后台线程会与用例互相覆盖。
        refresh_in_background();
    }
    list
}

/// 列表新鲜度（内存副本优先，没有再问磁盘）。
fn saved_ms() -> Option<u64> {
    cached().map(|p| p.saved_ms)
}

/// 原子写：先写同目录临时文件再 rename 覆盖。
/// 搜索路径随时可能在读这个文件，直接 `fs::write`（截断+写入）会让读方
/// 看到半截 JSON —— 表现为「结果突然空了」。失败一律静默（列表丢了只是下次重扫）。
///
/// 防空覆盖保护（2026-12 事故根治）：后台全量扫描偶尔会瞬时返回空列表
/// （启动盘忙 / 杀软拦截 `walk_lnk` / APPDATA 环境变量未就绪）。旧实现照写不误，
/// 于是「搜索栏搜不到任何应用」——而且这份空列表还会被后续搜索当唯一真相读走。
/// 现在：新列表为空、而内存副本或磁盘上已有非空列表时，**直接放弃这次写入**。
fn write_cache(apps: &[AppEntry]) {
    if apps.is_empty() {
        // `cached()` 内存副本优先，未命中时回落到磁盘 —— 两处任一处非空都算「已有索引」。
        let existing = cached().map(|p| p.apps).unwrap_or_default();
        if !existing.is_empty() {
            return;
        }
    }
    let path = scan_cache_path();
    let Some(dir) = path.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let payload = PersistedScanCache {
        version: SCAN_CACHE_VERSION,
        saved_ms: now_ms(),
        apps: apps.to_vec(),
    };
    let Ok(json) = serde_json::to_string(&payload) else {
        return;
    };
    let tmp = dir.join("app-index-cache.json.tmp");
    if fs::write(&tmp, json).is_err() {
        return;
    }
    if fs::rename(&tmp, &path).is_ok() {
        // 落盘成功 → 内存副本换成新内容（搜索立刻看到，且不必回读文件）。
        store_cache(apps.to_vec());
    }
}

/// `REFRESHING` 的复位守卫：**任何**飞出后台扫描的 panic / 提前 return
/// 都会在 Drop 里把标记清掉，不会留下「永远显示刷新中、再也不重扫」的假状态。
struct RefreshingGuard;

impl Drop for RefreshingGuard {
    fn drop(&mut self) {
        REFRESHING.store(false, Ordering::SeqCst);
    }
}

/// 扫描结果比 `REFRESH_MIN_INTERVAL` 更旧（或压根没有文件）才后台重扫。
/// 供启动与 Alt+Space 唤出路径调用，自身不阻塞。
pub fn refresh_if_stale() {
    let fresh = saved_ms()
        .map(|saved| now_ms().saturating_sub(saved) < REFRESH_MIN_INTERVAL.as_millis() as u64)
        .unwrap_or(false);
    if !fresh {
        refresh_in_background();
    }
}

/// 后台全量重扫并写回文件（去重：已有任务在跑则忽略）。非阻塞。
pub fn refresh_in_background() {
    if REFRESHING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("app-index-refresh".into())
        .spawn(|| {
            // 线上前先建守卫：扫描里 panic 也会复位 REFRESHING。
            let _guard = RefreshingGuard;
            // 启动扫盘降级（2026-10-09）：本线程切进 Windows 后台模式（CPU + I/O 优先级同时
            // 下调），扫盘给游戏 / 前台应用让路。搜索路径不受影响 —— 它只读缓存。
            crate::win_proc::enter_background_mode();
            write_cache(&scan_all_uncached());
        });
    if spawned.is_err() {
        // 线程没起来：标记必须现在就还回去，否则后续刷新永远被挡。
        REFRESHING.store(false, Ordering::SeqCst);
    }
}

/// Check if a string contains any Chinese character
///
/// `pub(crate)`：`file_indexer` 的拼音兜底要复用同一个判据（见 `score_pinyin`）——
/// 「有汉字才转拼音」这一条两边必须一致，各写一份必然漂移。
pub(crate) fn has_chinese(s: &str) -> bool {
    crate::pinyin::has_chinese(s)
}

/// Generate pinyin tokens for a Chinese name: full pinyin + first letters.
/// Returns empty vec if the name has no Chinese characters.
///
/// `pub(crate)`：`file_indexer::score_pinyin` 复用（同上，避免两套拼音口径）。
/// 实现在共享模块 `crate::pinyin`（v2 的内置命令表也用它）。
pub(crate) fn generate_pinyin_tokens(name: &str) -> Vec<String> {
    crate::pinyin::tokens(name)
}

/// A launchable application entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// "start_menu" | "custom"
    #[serde(default = "default_source")]
    pub source: String,
}

fn default_source() -> String {
    "custom".into()
}

/// Custom app registry saved as JSON.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AppRegistry {
    pub apps: Vec<AppEntry>,
}

// ── Registry path ─────────────────────────────────────────────────
//
// 自定义启动项属**业务数据**（不是缓存，丢了就是用户资产丢失），存
// <exe 根>\state\apps\launcher\app_registry.json（R2 起 runtime/ 不再创建）。
// 旧版曾放 <exe 根>\ModuleData\custom\、runtime\launcher\ 与 exe 同目录，
// 首读自动迁移。

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn registry_path() -> PathBuf {
    crate::storage::app_registry_path()
}

/// 旧路径（`ModuleData\custom\` 与 exe 同目录），按优先级排列。
/// 只用于一次性迁移读取，不再写入。
fn legacy_registry_paths() -> Vec<PathBuf> {
    let mut paths = crate::storage::legacy_registry_paths();
    paths.push(exe_dir().join("app_registry.json"));
    paths
}

// ── Registry I/O ──────────────────────────────────────────────────

pub fn load_registry() -> AppRegistry {
    let path = registry_path();
    if path.exists() {
        return fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
    }
    // 迁移：旧的 app_registry.json → state\apps\launcher\app_registry.json
    for legacy in legacy_registry_paths() {
        if !legacy.exists() {
            continue;
        }
        if let Ok(json) = fs::read_to_string(&legacy) {
            if let Ok(reg) = serde_json::from_str::<AppRegistry>(&json) {
                let _ = fs::create_dir_all(path.parent().expect("registry dir"));
                let _ = fs::write(&path, json);
                return reg;
            }
        }
    }
    AppRegistry::default()
}

fn save_registry(reg: &AppRegistry) {
    let path = registry_path();
    if let (Some(dir), Ok(json)) = (path.parent(), serde_json::to_string_pretty(reg)) {
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        // 原子写（P1-22）：直接 `fs::write` 在截断瞬间被读到就是「注册表空了」，
        // 表现成用户的启动项凭空消失。临时文件 + rename 保证读方要么看到旧内容、
        // 要么看到新内容。
        let tmp = dir.join("app_registry.json.tmp");
        if fs::write(&tmp, json).is_err() {
            return;
        }
        let _ = fs::rename(&tmp, path);
    }
}

pub fn add_custom_app(name: &str, path: &str) -> Result<(), String> {
    let target = Path::new(path);
    if !target.exists() {
        return Err(format!("File not found: {}", path));
    }
    let mut reg = load_registry();
    // Don't duplicate
    if reg.apps.iter().any(|a| a.path.eq_ignore_ascii_case(path)) {
        return Err("App already registered".into());
    }
    let display_name = if name.trim().is_empty() {
        target
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string())
    } else {
        name.to_string()
    };
    reg.apps.push(AppEntry {
        name: display_name,
        path: path.to_string(),
        icon: None,
        source: "custom".into(),
    });
    save_registry(&reg);
    sync_custom_apps();
    Ok(())
}

pub fn remove_custom_app(path: &str) -> Result<(), String> {
    let mut reg = load_registry();
    let before = reg.apps.len();
    reg.apps.retain(|a| !a.path.eq_ignore_ascii_case(path));
    if reg.apps.len() == before {
        return Err("App not found in registry".into());
    }
    save_registry(&reg);
    sync_custom_apps();
    Ok(())
}

/// 自定义启动项增删后，**就地**把列表文件改成新内容：系统项沿用文件里的现状，
/// custom 项按注册表现算 —— 不重扫 Start Menu、更不删文件。
///
/// 旧实现在这里把整个列表文件删掉，下一次搜索因为无文件可读而退化成全量同步
/// 扫描，正是「加完自定义启动项后第一次搜索卡一下」的来源。改成就地重写后，
/// 新增的启动项**立刻**可被搜到，且搜索路径依然只是读一次文件。
fn sync_custom_apps() {
    let system: Vec<AppEntry> = apps()
        .into_iter()
        .filter(|a| a.source != "custom")
        .collect();
    write_cache(&merge_apps(system, custom_apps()));
}

pub fn list_custom_apps() -> Vec<AppEntry> {
    load_registry().apps
}

// ── Scanning ──────────────────────────────────────────────────────

/// Walk a directory tree, collecting `.lnk` shortcuts and `.exe` executables
/// (depth-limited). Both are launchable, and Start Menu folders can hold either.
fn walk_lnk(dir: &Path, apps: &mut Vec<AppEntry>, source: &str, depth: u32) {
    if depth > 3 {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            // Skip system/hidden dirs
            if name.starts_with('.') {
                continue;
            }
            walk_lnk(&path, apps, source, depth + 1);
        } else {
            let lower = name.to_lowercase();
            if lower.ends_with(".lnk") || lower.ends_with(".exe") {
                let app_name = name[..name.len() - 4].to_string();
                apps.push(AppEntry {
                    name: app_name,
                    path: path.to_string_lossy().to_string(),
                    icon: None,
                    source: source.into(),
                });
            }
        }
    }
}

/// 全量扫描：Start Menu 的 .lnk + 注册表里仍然存在的自定义启动项。
/// **只在后台刷新路径上调用**（`refresh_in_background` / `sync_custom_apps`），
/// 搜索路径走 `apps()` 读文件，永远不会进到这里。
fn scan_all_uncached() -> Vec<AppEntry> {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let programdata = std::env::var("ProgramData").unwrap_or_default();

    // Start Menu .lnk（用户级 + 全局级）。锁定系统 Start Menu 路径，
    // 与用户预期一致（不扫桌面/Program Files 这类噪声很大的位置）。
    let mut system: Vec<AppEntry> = Vec::new();
    for p in [
        PathBuf::from(&appdata).join(r"Microsoft\Windows\Start Menu\Programs"),
        PathBuf::from(&programdata).join(r"Microsoft\Windows\Start Menu\Programs"),
    ] {
        walk_lnk(&p, &mut system, "start_menu", 0);
    }

    merge_apps(system, custom_apps())
}

/// 注册表里**路径仍然存在**的自定义启动项（已删除的条目直接忽略）
fn custom_apps() -> Vec<AppEntry> {
    load_registry()
        .apps
        .into_iter()
        .filter(|a| Path::new(&a.path).exists())
        .collect()
}

/// 合并系统项与自定义项：按来源优先级 + 名称排序，同名（忽略大小写）只保留
/// 优先级更高的那条 —— 即系统项优先，用户给同名应用加的自定义项被吞掉。
///
/// 注意**不能用 `dedup_by`**：排序键里含来源优先级，同名条目不一定相邻
/// （中间会插进别的低优先级条目），`dedup_by` 只处理相邻重复，会漏掉跨来源的
/// 重名 → 搜索结果里出现两个同名条目。这里用「全表 seen 集合」去重。
fn merge_apps(mut system: Vec<AppEntry>, custom: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut apps = Vec::with_capacity(system.len() + custom.len());
    apps.append(&mut system);
    apps.extend(custom);
    apps.sort_by(|a, b| {
        source_priority(&a.source)
            .cmp(&source_priority(&b.source))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let mut seen = HashSet::new();
    apps.retain(|a| seen.insert(a.name.to_lowercase()));
    apps
}

/// Lower number = higher priority
fn source_priority(source: &str) -> u8 {
    match source {
        "start_menu" => 0,
        "custom" => 2,
        _ => 5,
    }
}

/// Search apps by fuzzy-matching the query against app names.
/// Only returns executables (`.lnk`, `.exe`) — no folders.
/// Custom apps are exceptions (user explicitly added them).
///
/// 只读内存副本（`apps()`）—— 每次击键调用也不会扫描目录、不会写盘、不碰文件系统。
/// 过滤条件里**不再有 `Path::is_dir()`**（P1-14）：那是每次击键、每个候选项一次
/// 同步磁盘探测，几百个条目就是几百次 syscall；`walk_lnk` 只收 `.lnk` / `.exe`，
/// `custom_apps()` 只收注册表里仍然存在的路径，列表本身已经不含目录。
pub fn search_apps(query: &str, limit: usize) -> Vec<AppEntry> {
    if query.trim().is_empty() {
        return Vec::new();
    }

    let all = apps();
    let q = query.to_lowercase();
    let mut scored: Vec<(AppEntry, i32)> = all
        .into_iter()
        .filter(|app| {
            // Custom apps can be anything (user's choice)；系统项只可能是
            // Start Menu 里的 .lnk / .exe。
            let lower = app.path.to_lowercase();
            app.source == "custom" || lower.ends_with(".lnk") || lower.ends_with(".exe")
        })
        .map(|app| {
            let name = app.name.to_lowercase();
            let mut score = if name == q {
                1000
            } else if name.starts_with(&q) {
                500 - source_priority(&app.source) as i32
            } else if name.contains(&q) {
                300 - source_priority(&app.source) as i32
            } else {
                // Fuzzy: count matching characters in order
                let mut chars = q.chars().peekable();
                let mut pos = 0i32;
                for c in name.chars() {
                    if chars.peek() == Some(&c) {
                        chars.next();
                        pos += 1;
                    }
                }
                if chars.peek().is_none() && pos > 0 {
                    (pos * 20) - source_priority(&app.source) as i32
                } else {
                    0
                }
            };

            // Pinyin matching — convert Chinese app name to pinyin tokens
            // and score against the query (same priority logic as JS registry.ts)
            if score == 0 || score < 300 {
                let py_tokens = generate_pinyin_tokens(&app.name);
                for py in &py_tokens {
                    let py_score = if py == &q {
                        600 // exact pinyin match
                    } else if py.starts_with(&q) {
                        450
                    } else if py.contains(&q) {
                        280
                    } else {
                        let mut chars = q.chars().peekable();
                        let mut pos = 0i32;
                        for c in py.chars() {
                            if chars.peek() == Some(&c) {
                                chars.next();
                                pos += 1;
                            }
                        }
                        if chars.peek().is_none() && pos > 0 {
                            pos * 15
                        } else {
                            0
                        }
                    };
                    if py_score > score {
                        score = py_score;
                    }
                }
            }

            (app, score)
        })
        .filter(|(_, s)| *s > 0)
        .collect();

    scored.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    scored.truncate(limit);
    scored.into_iter().map(|(app, _)| app).collect()
}

/// Launch an application by its path.
///
/// Windows：优先用 `CreateProcessW` 委派 `explorer.exe` 拉起目标路径（`.exe` /
/// `.lnk` / `.url` / 文件夹都走同一条路），附带
/// `CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP |
/// CREATE_NO_WINDOW`。`explorer.exe` 把目标转交给桌面主壳后立即退出，目标应用的
/// 父进程随即变成系统 `explorer.exe` —— 任务管理器里瞬间 100% 脱离 `Lunac`
/// 进程组（不再被宿主 Job 连带杀掉 / 计入 Electron 进程树），同时 `CREATE_NO_WINDOW`
/// 避免黑框闪烁。`CreateProcessW` 失败时优雅回退到原有 `ShellExecuteW`。
#[cfg(target_os = "windows")]
pub fn launch_app(path: &str) -> Result<(), String> {
    match launch_via_explorer(path) {
        Ok(()) => Ok(()),
        Err(error) => {
            eprintln!("[indexer] explorer delegate failed ({error}); falling back to ShellExecuteW");
            shell_execute_open(path)
        }
    }
}

/// 委派 `explorer.exe` 打开目标路径：立即脱离 Lunac 进程组。
#[cfg(target_os = "windows")]
fn launch_via_explorer(path: &str) -> Result<(), String> {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;

    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const DETACH_FLAGS: u32 =
        CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    // 所在 Job 禁止 breakaway（ERROR_ACCESS_DENIED）时退回不带 breakaway 的同一组标志。
    const DETACH_FLAGS_NO_BREAKAWAY: u32 =
        DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: *mut c_void,
        h_std_output: *mut c_void,
        h_std_error: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: *mut c_void,
        h_thread: *mut c_void,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateProcessW(
            application_name: *const u16,
            command_line: *mut u16,
            process_attributes: *mut c_void,
            thread_attributes: *mut c_void,
            inherit_handles: i32,
            creation_flags: u32,
            environment: *mut c_void,
            current_directory: *const u16,
            startup_info: *mut StartupInfoW,
            process_information: *mut ProcessInformation,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    fn spawn(
        app: &[u16],
        cmdline: &mut [u16],
        flags: u32,
    ) -> Result<ProcessInformation, String> {
        unsafe {
            let mut si: StartupInfoW = std::mem::zeroed();
            si.cb = std::mem::size_of::<StartupInfoW>() as u32;
            let mut pi: ProcessInformation = std::mem::zeroed();
            let ok = CreateProcessW(
                app.as_ptr(),
                cmdline.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                flags,
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut si,
                &mut pi,
            );
            if ok == 0 {
                return Err(format!(
                    "CreateProcessW failed ({})",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(pi)
        }
    }

    let app: Vec<u16> = OsStr::new("explorer.exe")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut cmdline: Vec<u16> = OsStr::new("explorer.exe").encode_wide().collect();
    cmdline.push(32);
    cmdline.push(b'"' as u16);
    cmdline.extend(OsStr::new(path).encode_wide());
    cmdline.push(b'"' as u16);
    cmdline.push(0);

    let pi = spawn(&app, &mut cmdline, DETACH_FLAGS)
        .or_else(|_| spawn(&app, &mut cmdline, DETACH_FLAGS_NO_BREAKAWAY))?;
    unsafe {
        if !pi.h_process.is_null() {
            CloseHandle(pi.h_process);
        }
        if !pi.h_thread.is_null() {
            CloseHandle(pi.h_thread);
        }
    }
    Ok(())
}

/// 传统路径：`ShellExecuteW` 走 shell verb，作为 `CreateProcessW` 失败时的回退。
#[cfg(target_os = "windows")]
fn shell_execute_open(path: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    const SW_SHOWNORMAL: i32 = 1;

    // "open" verb lets Windows pick the default handler for .lnk/.exe/URLs
    let op: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let ret = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    // ShellExecuteW returns > 32 on success
    if ret > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed with code {}", ret))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn launch_app(path: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map_err(|e| format!("Failed to launch: {}", e))?;
    Ok(())
}

/// **以管理员身份运行**（Windows 专用）：`ShellExecuteW` 的 `runas` verb 会走
/// UAC 提权通道。两点必须清楚：
///
///   ① **这是全项目唯一一处「主动请求提权」的用户界面入口**（另一处是
///      `auto_start.rs` 里创建登录计划任务，只在自启修复时用）。`runas` 的
///      弹框就是用户的同意闸门 —— 用户点「否」时 `ShellExecuteW` 返回
///      `SE_ERR_ACCESSDENIED (5)`，我们把错误原样回给前端提示，**不静默失败**。
///   ② **不接受命令行字符串**：`file` 与 `params` 分开传入，`ShellExecuteW`
///      自己拼参数，全程不经 `cmd.exe`。纪律与 `launch_app` 一致（前端可传任意
///      路径 —— 信任边界是「这是我们自己的 WebView 前端」，不是「任意 URI 都放行」）。
///
/// 本进程是否是 `cargo test` 起的测试二进制（或显式禁用了提权）。
///
/// 三层判据，任一层命中即视为测试态：
/// 1. `cfg!(test)` —— 本 crate 自己被编译成测试目标时；
/// 2. `LUNAC_NO_ELEVATION=1` —— 人工/脚本显式关闭，也给将来留逃生阀；
/// 3. 自身路径落在 `target/<profile>/deps/<crate>-<hash>.exe` —— 上层 crate
///    （`lunac_core` / `core-agent` / 桌面壳）测试时的真实形态，这时 `cfg!(test)`
///    在**本** crate 里恒为 false，只能靠路径认。
///
/// 这是不带网络、不带 IO 副作用的纯判断，调用它没有成本。
pub fn is_test_process() -> bool {
    if cfg!(test) || std::env::var("LUNAC_NO_ELEVATION").as_deref() == Ok("1") {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    if !dir
        .file_name()
        .map(|name| name.eq_ignore_ascii_case("deps"))
        .unwrap_or(false)
    {
        return false;
    }
    let stem = exe
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    [
        "lunac_core",
        "core_agent",
        "agent",
        "lunac",
        "app_indexer",
        "indexer",
    ]
        .iter()
        .any(|prefix| stem.starts_with(prefix))
}

/// **以管理员身份运行**（Windows 专用）：`ShellExecuteW` 的 `runas` verb 会走
/// UAC 提权通道。两点必须清楚：
///
///   ① **这是全项目唯一一处「主动请求提权」的用户界面入口**（另一处是
///      `auto_start.rs` 里创建登录计划任务，只在自启修复时用）。`runas` 的
///      弹框就是用户的同意闸门 —— 用户点「否」时 `ShellExecuteW` 返回
///      `SE_ERR_ACCESSDENIED (5)`，我们把错误原样回给前端提示，**不静默失败**。
///   ② **不接受命令行字符串**：`file` 与 `params` 分开传入，`ShellExecuteW`
///      自己拼参数，全程不经 `cmd.exe`。纪律与 `launch_app` 一致（前端可传任意
///      路径 —— 信任边界是「这是我们自己的 WebView 前端」，不是「任意 URI 都放行」）。
///
/// 注意：本进程自身**不是**提升的（`asInvoker`，见 ai-spec §11 规则 29），
/// 所以 UAC 一定会弹；这也意味着提权后的目标与我们**不在同一个权限上下文**里。
#[cfg(target_os = "windows")]
pub fn launch_elevated(file: &str, params: Option<&str>) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    // 最后一道闸：测试态一律拒绝提权。
    //
    // 2026-12-06 事故：一条单测把 `current_exe()`（测试二进制自己）当应用路径，
    // `runas` 把它以管理员身份重启，后者再跑同一批测试、再提权一次 —— 每层弹一个
    // UAC 框，桌面上无限弹窗、机器被拖死。触发它的那条测试已经改成注入闭包
    // （见 `lunac_core::run_action_with`），这里再兜一层，任何调用方都过不去。
    if is_test_process() {
        return Err(format!("已禁用提权（测试进程 / LUNAC_NO_ELEVATION=1）: {file}"));
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    const SW_SHOWNORMAL: i32 = 1;
    const SE_ERR_ACCESSDENIED: isize = 5;

    let wide = |s: &str| -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let op: Vec<u16> = OsStr::new("runas")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file_w = wide(file);
    let params_w = params.map(wide);

    let ret = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file_w.as_ptr(),
            params_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    if ret > 32 {
        crate::log::info(format!("launch_elevated: {file} {}", params.unwrap_or("")));
        Ok(())
    } else if ret == SE_ERR_ACCESSDENIED {
        Err(format!("提权被拒绝（UAC 取消或策略限制）: {file}"))
    } else {
        Err(format!("ShellExecuteW(runas) failed with code {}", ret))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn launch_elevated(file: &str, _params: Option<&str>) -> Result<(), String> {
    Err(format!("以管理员身份运行仅支持 Windows: {file}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    /// 下面几个测试都读写同一份列表 / 注册表文件（`cargo test` 默认并行跑测试），
    /// 用一把锁串起来，免得互相把对方刚写进去的内容覆盖掉。
    static FILE_LOCK: Mutex<()> = Mutex::new(());

    fn lock_files() -> MutexGuard<'static, ()> {
        FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn test_search_empty() {
        assert!(search_apps("", 10).is_empty());
    }

    #[test]
    fn test_registry_roundtrip() {
        let _g = lock_files();
        let _ = add_custom_app("TestApp", "C:\\Windows\\notepad.exe");
        let apps = list_custom_apps();
        assert!(apps.iter().any(|a| a.name == "TestApp"));
        let _ = remove_custom_app("C:\\Windows\\notepad.exe");
        let apps2 = list_custom_apps();
        assert!(!apps2.iter().any(|a| a.name == "TestApp"));
    }

    fn mk(name: &str, source: &str) -> AppEntry {
        AppEntry {
            name: name.into(),
            path: format!("{name}.lnk"),
            icon: None,
            source: source.into(),
        }
    }

    fn mk_with_path(name: &str, path: &str, source: &str) -> AppEntry {
        AppEntry {
            name: name.into(),
            path: path.into(),
            icon: None,
            source: source.into(),
        }
    }

    /// v2 对齐：brief search 里 `.lnk` 和 `.exe` 都是应用，普通文件（`.txt`）不是。
    #[test]
    fn search_apps_matches_lnk_and_exe_but_not_plain_files() {
        let _g = lock_files();
        let original = apps();
        let mut list = original.clone();
        list.push(mk_with_path(
            "LunacLnkApp",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\LunacLnkApp.lnk",
            "start_menu",
        ));
        list.push(mk_with_path(
            "LunacExeApp",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\LunacExeApp.exe",
            "start_menu",
        ));
        list.push(mk_with_path(
            "LunacTxtFile",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\LunacTxtFile.txt",
            "start_menu",
        ));
        write_cache(&list);

        assert!(
            search_apps("LunacLnkApp", 10)
                .iter()
                .any(|a| a.name == "LunacLnkApp"),
            ".lnk 条目必须仍可搜到"
        );
        assert!(
            search_apps("LunacExeApp", 10)
                .iter()
                .any(|a| a.name == "LunacExeApp"),
            ".exe 条目必须和 .lnk 一样可搜到（v2 对齐）"
        );
        assert!(
            search_apps("LunacTxtFile", 10).is_empty(),
            "非可执行文件不能出现在 brief search 里"
        );

        // 收尾：把列表文件恢复成测试前的样子。
        write_cache(&original);
    }

    /// 「文件是唯一真相」：写进去就能读出来，且读的是文件而不是进程内状态。
    #[test]
    fn test_cache_file_is_the_only_source() {
        let _g = lock_files();
        let mut list = apps();
        list.push(mk("LunacSmokeApp", "custom"));
        write_cache(&list);
        assert!(apps().iter().any(|a| a.name == "LunacSmokeApp"));

        // 清掉本次写入的条目，别把测试数据留在列表文件里
        let cleaned: Vec<AppEntry> = apps()
            .into_iter()
            .filter(|a| a.name != "LunacSmokeApp")
            .collect();
        write_cache(&cleaned);
        assert!(!apps().iter().any(|a| a.name == "LunacSmokeApp"));
    }

    /// 合并规则：系统项优先、同名去重时保留系统项、自定义项不被丢掉。
    #[test]
    fn test_merge_apps_priority_and_dedup() {
        let merged = merge_apps(
            vec![mk("WeChat", "start_menu")],
            vec![mk("wechat", "custom"), mk("MyTool", "custom")],
        );
        assert_eq!(merged.len(), 2);
        assert!(merged
            .iter()
            .any(|a| a.name == "WeChat" && a.source == "start_menu"));
        assert!(merged.iter().any(|a| a.name == "MyTool"));
    }

    /// P1-14：写入后搜索直接命中**内存副本**，把文件删掉也还能读到 —— 证明击键路径
    /// 没有回读 `app-index-cache.json`。
    #[test]
    fn memory_cache_serves_search_after_the_file_is_gone() {
        let _g = lock_files();
        let mut list = apps();
        list.push(mk("LunacMemCached", "custom"));
        write_cache(&list);
        assert!(apps().iter().any(|a| a.name == "LunacMemCached"));

        // 文件删掉：若仍能读到，来源只可能是内存副本。
        let _ = fs::remove_file(scan_cache_path());
        assert!(
            apps().iter().any(|a| a.name == "LunacMemCached"),
            "内存副本没生效：搜索又回去读文件了"
        );
        assert!(
            search_apps("lunacmem", 5)
                .iter()
                .any(|a| a.name == "LunacMemCached"),
            "搜索路径必须走内存副本"
        );

        // 收尾：清掉测试条目，并把内存副本与磁盘重新对齐。
        let cleaned: Vec<AppEntry> = apps()
            .into_iter()
            .filter(|a| a.name != "LunacMemCached")
            .collect();
        write_cache(&cleaned);
        assert!(!apps().iter().any(|a| a.name == "LunacMemCached"));
    }

    /// P1-22：`RefreshingGuard` 在任何退出路径（含 panic）都要把 REFRESHING 复位。
    #[test]
    fn refreshing_guard_clears_the_flag_even_on_panic() {
        // 先把标记置成「扫描中」，模拟后台线程已占位。
        assert!(
            REFRESHING
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok(),
            "测试开始时 REFRESHING 应为 false"
        );
        let panicked = std::panic::catch_unwind(|| {
            let _guard = RefreshingGuard;
            assert!(REFRESHING.load(Ordering::SeqCst), "守卫建立时标记应仍为 true");
            panic!("模拟后台扫描里 panic");
        });
        assert!(panicked.is_err());
        assert!(
            !REFRESHING.load(Ordering::SeqCst),
            "panic 后 REFRESHING 必须被 Drop 复位，否则以后永远不重扫"
        );

        // 正常路径同样要复位。
        {
            REFRESHING.store(true, Ordering::SeqCst);
            let _guard = RefreshingGuard;
        }
        assert!(!REFRESHING.load(Ordering::SeqCst));
    }

    /// 2026-12 事故回归：已有非空缓存时，后台扫描瞬时返回 `[]` **不得覆盖**它。
    /// 旧行为：`write_cache(&[])` 照写，于是「搜索栏搜不到任何应用」。
    #[test]
    fn empty_write_never_overwrites_a_non_empty_cache() {
        let _g = lock_files();
        let original = apps();
        let mut non_empty = original.clone();
        non_empty.push(mk("LunacKeepMe", "custom"));
        write_cache(&non_empty);
        assert!(
            apps().iter().any(|a| a.name == "LunacKeepMe"),
            "前置：非空列表应已写入缓存"
        );

        write_cache(&[]);

        assert!(
            apps().iter().any(|a| a.name == "LunacKeepMe"),
            "空列表写入必须被拒绝，已有非空索引不能被清空"
        );
        assert!(
            search_apps("lunackeepme", 5)
                .iter()
                .any(|a| a.name == "LunacKeepMe"),
            "防空覆盖后搜索结果仍要命中原条目"
        );

        // 收尾：把列表文件恢复成测试前的样子。
        write_cache(&original);
    }

    /// 2026-12-06 事故回归：测试进程里 `launch_elevated` 必须**直接拒绝**。
    ///
    /// 事故链路：某条单测把 `current_exe()`（测试二进制自己）当应用路径传给
    /// `runas`，Windows 以管理员身份重启了这个测试二进制，它再跑同一批测试、
    /// 再提权一次 —— 桌面上每层弹一个 UAC 框，无限递归、机器被拖死。
    /// 这条测试断言护栏在，且**一个进程都不起、一个 UAC 框都不弹**。
    #[cfg(target_os = "windows")]
    #[test]
    fn launch_elevated_refuses_in_test_process() {
        assert!(is_test_process(), "cargo test 起的进程必须被判为测试态");
        let err = launch_elevated("C:\\Windows\\System32\\cmd.exe", None)
            .expect_err("测试态下提权必须被拒绝");
        assert!(
            err.contains("已禁用提权"),
            "错误信息要说清是被护栏拦下的，实际: {err}"
        );
    }
}
