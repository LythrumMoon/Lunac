// file_indexer.rs
// 「详细搜索」的文件索引 —— 只服务主窗口双击进入的那个大界面（见 docs/ai-spec.md §2.1.2）。
//
// 与 app_indexer 同一套纪律（见项目规范「应用列表」硬约束）：
//   · 唯一存储是 <exe 根>\temp\file-index-cache.json，**搜索路径只读内存索引、永不扫盘**；
//     扫盘只发生在后台线程（启动 600ms 后 / 手动重建），写回必须原子（临时文件 + rename）。
//   · 索引未就绪时搜索返回空 + `scanning`，绝不在搜索线程里同步扫盘 —— 那是「一搜就卡」的根源。
//
// 扫描范围（2026-09-15 实测定的口径）：
//   系统盘（%SystemDrive%）→ 只扫 %USERPROFILE%；其它固定盘 → 全盘扫（深度受限）。
//   实测本机用户目录就有 19.6 万条，所以**存储形态必须紧凑**：
//   不存整条路径，存「目录表下标 + 文件名」（同目录几十个文件共享一份前缀），
//   也不存 size / ext（ext 展示时从文件名现推，size 目前没人用）。
//   全路径只在**返回命中的那几条**时拼回来（`FileHit::path`）。
//
// 条数上限 MAX_ENTRIES、深度上限 MAX_DEPTH、跳过 SKIP_DIRS 里的系统/开发重目录，
// 以及需要看父路径才能定的黑洞目录（见 should_skip_dir：AppData\Local\Temp 之类）。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime};

const INDEX_VERSION: u32 = 2;
/// 索引条数上限 —— 到了就停止遍历（防内存/缓存文件无界）
const MAX_ENTRIES: usize = 300_000;
/// 目录深度上限（相对根）。
/// 2026（Wave 1 Track 1A）：12 → 16。构建垃圾被屏蔽后预算省下来一大截，
/// 「文档 / 代码目录深层可达」才有意义（OneDrive 下 12 层很常见）。
const MAX_DEPTH: usize = 16;
/// 缓存多久算过期。**24 小时**：扫一次本机约 10~20s，不能每次启动都重扫
/// （开机自启场景尤其不能）。想立刻纳新文件 → UI 上的「重建索引」按钮。
const STALE_AFTER: Duration = Duration::from_secs(24 * 3600);
/// 结果条数上限（前端 limit 的硬上限）
const MAX_RESULTS: usize = 200;
/// 模糊（子序列）/ 拼音兜底的查询长度上限：更长的查询靠模糊命中只会是噪声。
const FUZZY_MAX_QUERY_LEN: usize = 12;
/// 拼音兜底**每次搜索最多转换多少个含汉字的文件名**。`pinyin` crate 的转换要分配
/// 字符串，而索引上限是 30 万条 —— 不封顶的话每次击键都会在工作线程里白烧几十毫秒。
///
/// **只对「名字里真有汉字」的条目计数**（P1-19）：之前是不管有没有汉字都减一，
/// 于是 3 万条英文文件名就能把预算吃干，中文文件名一条也搜不到。
const PINYIN_SCAN_CAP: usize = 30_000;

/// Windows 的 `FILE_ATTRIBUTE_REPARSE_POINT`：junction / 符号链接 / 云占位文件都带它。
/// NTFS junction 会让目录遍历绕回父目录，把 30 万条预算凭空吃光。
#[cfg(target_os = "windows")]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// 这份元数据是不是「重解析点」（junction / symlink / 云占位）—— 一律不进、不入索引。
///
/// 传 `fs::Metadata` 而不是 `DirEntry`：`DirEntry::metadata()` **不跟随**链接，
/// 一次 stat 就能既判类型又判属性位，不必为每个目录项再探一次盘。
///
/// Windows 上必须看属性位而不能只看 `is_symlink()` —— NTFS junction（`mklink /J`，
/// 以及 `C:\Documents and Settings` 这类系统挂载点）不是符号链接，`is_symlink()` 是 false，
/// 但带 `FILE_ATTRIBUTE_REPARSE_POINT`。跟随它就会绕成环，把 30 万条预算白白吃光。
#[cfg(target_os = "windows")]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(target_os = "windows"))]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// 跳过的目录名（**全部小写**，比较时大小写无关）。这些都是「扫了没用却极贵」的重目录。
///
/// `pub(crate)`：M2 的 `code_index` 直接复用它，禁止另抄一份目录表 ——
/// 两处口径一旦漂移，`node_modules` / `target` 就会从某一条路径漏进 AST 解析。
///
/// 2026（Wave 1 Track 1A）补齐口径：Electron / Flutter / Rust / Python / Gradle 的
/// 构建产物、浏览器与系统缓存全部在名单里。本机实测 `AppData\Local` 下的
/// `Temp` + `Packages` + 各浏览器 `User Data` 单项就有 20 万条系统缓存，不屏蔽就会
/// 把 30 万条预算吃满 —— 用户看到的是「索引不完整」+ 正常文档一个都搜不到。
///
/// 需要**上下文**才能判定的（`build` 是不是构建产物、`x64\Debug`、AppData 黑洞路径）
/// 走 [`should_skip_dir`]，不要往这张纯名字表里塞。
pub(crate) const SKIP_DIRS: &[&str] = &[
    // ── 系统 / 临时 / 缓存 ──
    "$recycle.bin",
    "system volume information",
    "$windows.~bt",
    "$windows.~ws",
    "windows",
    "windows.old",
    "winsxs",
    "temp",
    "tmp",
    "crashdumps",
    "cache",
    "code cache",
    "gpucache",
    "dawncache",
    "shadercache",
    "service worker",
    "indexeddb",
    "local storage",
    "session storage",
    "webstorage",
    "inetcache",
    "appdata",
    "programdata",
    "packages",
    // ── 前端 / Electron ──
    "node_modules",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    ".vite",
    "dist",
    "out",
    "coverage",
    ".electron-gyp",
    // ── Rust / C++ ──
    "target",
    ".cargo",
    ".m2",
    "cmakefiles",
    // ── Flutter / Dart / 移动端 ──
    ".dart_tool",
    ".pub-cache",
    ".gradle",
    "pods",
    ".cxx",
    // `build` 名字本身无害（用户可能有 D:\资料\build\方案.docx），
    // 这里列着是为了 code_index 等纯名字调用方的口径统一；
    // 文件索引走 should_skip_dir，只在工程里才算构建产物。
    "build",
    // ── Python / 虚拟环境 ──
    "__pycache__",
    ".venv",
    "venv",
    "env",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".tox",
    // ── 版本控制 / IDE ──
    ".git",
    ".svn",
    ".hg",
    ".idea",
    ".vs",
    ".cache",
];

/// 工程标记文件（小写）：同级或祖先目录里出现其中之一，说明旁边的 `build`
/// 是构建输出（Flutter / Rust / Node / Gradle / iOS / CMake），不是用户的文档目录。
const BUILD_MARKERS: &[&str] = &[
    "pubspec.yaml",
    "cargo.toml",
    "package.json",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "podfile",
    "cmakelists.txt",
];

/// 标准构建产物 / 系统黑洞的**路径段**模式（全小写，从父段到子段）。
///
/// 这些目录只看名字会误杀同名用户目录（`Debug` / `Release` / `User Data`），
/// 所以必须连着父路径一起匹配：`x64\Debug` 是 MSVC 产物，`D:\资料\Debug` 不是。
const SKIP_PATH_SEGMENTS: &[&[&str]] = &[
    // Visual Studio / MSBuild 标准产物
    &["x64", "debug"],
    &["x64", "release"],
    &["win32", "debug"],
    &["win32", "release"],
    &["arm64", "debug"],
    &["arm64", "release"],
    // Windows 系统缓存黑洞（用户目录之外的盘也要挡住）
    &["appdata", "local", "temp"],
    &["appdata", "local", "crashdumps"],
    &["appdata", "local", "packages"],
    &["appdata", "local", "microsoft", "edge", "user data"],
    &["appdata", "local", "google", "chrome", "user data"],
    &["appdata", "roaming", "code", "cache"],
];

/// 文件分类。用 `u8` 枚举存 —— 20 万条量级下字符串字段太贵。
/// 落盘为小写字符串（`"document"`），保持缓存文件可读。
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Folder,
    Document,
    Image,
    Video,
    Audio,
    Archive,
    Program,
    Other,
}

impl Kind {
    fn for_ext(ext: &str) -> Kind {
        match ext {
            "doc" | "docx" | "pdf" | "txt" | "md" | "rtf" | "odt" | "xls" | "xlsx" | "csv"
            | "ppt" | "pptx" | "odp" | "ods" | "epub" | "json" | "xml" | "yaml" | "yml" | "log" => {
                Kind::Document
            }
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff"
            | "heic" | "raw" | "psd" => Kind::Image,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg" => {
                Kind::Video
            }
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "mid" => Kind::Audio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "iso" | "cab" => Kind::Archive,
            "exe" | "msi" | "bat" | "cmd" | "ps1" | "lnk" | "com" | "msix" | "appx" | "jar" => {
                Kind::Program
            }
            _ => Kind::Other,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Kind::Folder => "folder",
            Kind::Document => "document",
            Kind::Image => "image",
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Archive => "archive",
            Kind::Program => "program",
            Kind::Other => "other",
        }
    }
}

/// 索引里的存储形态（紧凑）。路径不在这里，见 `dirs` 表。
#[derive(Serialize, Deserialize, Clone, Debug)]
struct FileEntry {
    name: String,
    /// 父目录在 `dirs` 里的下标
    dir: u32,
    kind: Kind,
    /// 修改时间（毫秒时间戳；读不到为 0）
    modified: u64,
}

/// 返回给前端的命中项（路径与扩展名在这里才拼/推出来）。
#[derive(Serialize, Clone, Debug)]
pub struct FileHit {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub ext: String,
    pub modified: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct PersistedIndex {
    version: u32,
    saved_ms: u64,
    /// 是否因为 MAX_ENTRIES 提前收工（UI 如实告知"索引不完整"）
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    roots: Vec<String>,
    /// 目录表：`FileEntry::dir` 指向它
    #[serde(default)]
    dirs: Vec<String>,
    files: Vec<FileEntry>,
}

#[derive(Serialize, Clone)]
pub struct IndexStatus {
    /// 已索引条数
    pub count: usize,
    /// 是否正在扫盘
    pub scanning: bool,
    /// 索引落盘时间（毫秒；0 = 还没有索引文件）
    pub saved_ms: u64,
    /// 是否因上限截断
    pub truncated: bool,
    /// 实际扫描的根目录（透明化：用户能看到我们扫了哪儿）
    pub roots: Vec<String>,
}

struct IndexState {
    dirs: Vec<String>,
    files: Vec<FileEntry>,
    saved_ms: u64,
    truncated: bool,
    roots: Vec<String>,
    /// 索引是否已从磁盘载入过（未载入 = 搜索返回空）
    loaded: bool,
    scanning: bool,
}

static INDEX: OnceLock<RwLock<IndexState>> = OnceLock::new();
/// 扫盘互斥：启动重扫与手动重建可能撞车，同一时刻只允许一个线程遍历磁盘。
static SCAN_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn state() -> &'static RwLock<IndexState> {
    INDEX.get_or_init(|| {
        RwLock::new(IndexState {
            dirs: Vec::new(),
            files: Vec::new(),
            saved_ms: 0,
            truncated: false,
            roots: Vec::new(),
            loaded: false,
            scanning: false,
        })
    })
}

/// 缓存文件：<exe 根>\cache\index\file-index-cache.json（与 app-index-cache.json 同目录）。
pub fn cache_path() -> PathBuf {
    crate::storage::index_cache_dir().join("file-index-cache.json")
}

// ── 启动与刷新 ───────────────────────────────────────────────────

/// 启动时调用：后台线程载入缓存 → 过期（>24h）则重扫。**不阻塞启动**。
pub fn init() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(600));
        load_cache();
        if cache_is_stale() {
            scan_and_save();
        }
    });
}

fn cache_is_stale() -> bool {
    let st = state().read().ok();
    let saved = st.as_ref().map(|s| s.saved_ms).unwrap_or(0);
    let loaded = st.as_ref().map(|s| s.loaded).unwrap_or(false);
    if !loaded || saved == 0 {
        return true;
    }
    now_ms().saturating_sub(saved) > STALE_AFTER.as_millis() as u64
}

/// 强制重扫（UI 上的「重建索引」）。
pub fn refresh_in_background() {
    std::thread::spawn(scan_and_save);
}

fn load_cache() {
    let path = cache_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    match serde_json::from_str::<PersistedIndex>(&text) {
        Ok(mut idx) if idx.version == INDEX_VERSION => {
            let count = idx.files.len();
            if let Ok(mut st) = state().write() {
                st.files = std::mem::take(&mut idx.files);
                st.dirs = std::mem::take(&mut idx.dirs);
                st.saved_ms = idx.saved_ms;
                st.truncated = idx.truncated;
                st.roots = idx.roots;
                st.loaded = true;
            }
            crate::log::info(format!("文件索引已载入: {count} 条（{}）", path.display()));
        }
        Ok(other) => {
            // 版本不符：当作没有索引，等重扫覆盖（不在这里删文件）
            crate::log::info(format!(
                "文件索引版本不符（{}≠{INDEX_VERSION}），将重建",
                other.version
            ));
        }
        Err(e) => crate::log::warn(format!("文件索引解析失败: {e}")),
    }
}

fn scan_and_save() {
    // 同一时刻只允许一个扫盘线程（启动重扫与手动重建可能撞车）
    let scan_mutex = SCAN_LOCK.get_or_init(|| Mutex::new(()));
    let Ok(_guard) = scan_mutex.try_lock() else {
        return; // 已有一个在扫 —— 直接返回，不排队
    };
    // 启动扫盘降级（2026-10-09）：扫盘全程走 Windows 后台模式（CPU + I/O 优先级同时下调），
    // 给游戏 / 前台应用让路。只影响本线程，不影响搜索线程（搜索只读内存索引，永不扫盘）。
    crate::win_proc::enter_background_mode();
    if let Ok(mut st) = state().write() {
        st.scanning = true;
    }

    let roots = scan_roots();
    let started = SystemTime::now();
    let mut dir_table: Vec<String> = Vec::new();
    let mut dir_index: HashMap<String, u32> = HashMap::new();
    let mut files: Vec<FileEntry> = Vec::new();
    let mut truncated = false;
    let mut per_root: Vec<(String, usize)> = Vec::new();

    'outer: for root in &roots {
        // **广度优先**：截断是常态（实测用户目录就 19.6 万条），BFS 保证浅层文件
        // 先入索引 —— 深度优先会把预算全喂给第一个子目录，用户看到的是「随机缺文件」。
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((root.clone(), 0usize));
        while let Some((dir, depth)) = queue.pop_front() {
            if files.len() >= MAX_ENTRIES {
                truncated = true;
                break 'outer;
            }
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            let dir_key = dir.to_string_lossy().to_string();
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                // `symlink_metadata`：**不跟随**链接判类型。junction / symlink 直接丢弃 ——
                // 进去要么绕成环（同一个目录被反复遍历），要么被跟随到系统盘把预算吃光。
                let Ok(meta) = entry.metadata() else { continue };
                if is_reparse_point(&meta) {
                    continue;
                }
                let is_dir = meta.is_dir();
                if is_dir {
                    if depth < MAX_DEPTH
                        && !should_skip_dir(&dir, &name)
                        && !name.starts_with('.')
                    {
                        queue.push_back((entry.path(), depth + 1));
                    }
                } else if !meta.is_file() {
                    continue; // 设备/管道/符号链接等一律不要
                }
                let kind = if is_dir {
                    Kind::Folder
                } else {
                    Kind::for_ext(&extension_of(&name))
                };
                // 目录表按需登记（同一个父目录的几十个文件只存一份路径）
                let dir_id = match dir_index.get(&dir_key) {
                    Some(id) => *id,
                    None => {
                        let id = dir_table.len() as u32;
                        dir_table.push(dir_key.clone());
                        dir_index.insert(dir_key.clone(), id);
                        id
                    }
                };
                files.push(FileEntry {
                    name,
                    dir: dir_id,
                    kind,
                    modified: modified_ms(&meta),
                });
            }
        }
        // 每个根扫出多少条 —— 达到上限时靠这行定位「哪个盘把预算吃完了」
        per_root.push((root.to_string_lossy().to_string(), files.len()));
    }

    let elapsed = started.elapsed().map(|d| d.as_millis()).unwrap_or(0);
    let count = files.len();
    let dir_count = dir_table.len();
    let saved_ms = now_ms();
    let root_strings: Vec<String> = roots
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let payload = PersistedIndex {
        version: INDEX_VERSION,
        saved_ms,
        truncated,
        roots: root_strings.clone(),
        dirs: dir_table,
        files,
    };
    if let Err(e) = write_json_atomic(&cache_path(), &payload) {
        crate::log::warn(format!("文件索引写盘失败: {e}"));
    }
    // 落盘之后再把结果搬进内存（不 clone 整份索引 —— 几十万条 clone 一次是几十 MB）
    if let Ok(mut st) = state().write() {
        st.files = payload.files;
        st.dirs = payload.dirs;
        st.saved_ms = saved_ms;
        st.truncated = truncated;
        st.roots = root_strings;
        st.loaded = true;
        st.scanning = false;
    }
    crate::log::info(format!(
        "文件索引已重建: {count} 条 / {dir_count} 个目录 / 根 {} 个{}{elapsed}ms",
        roots.len(),
        if truncated {
            "（已达上限，索引不完整）"
        } else {
            "，耗时 "
        }
    ));
    crate::log::info(format!(
        "文件索引各根累计: {}",
        per_root
            .iter()
            .map(|(r, n)| format!("{r}={n}"))
            .collect::<Vec<_>>()
            .join(" ")
    ));
}

/// 原子写：先流式写到临时文件（`BufWriter` + `serde_json::to_writer`）再 rename，
/// 避免半个 JSON 被下次启动读进去。
///
/// 为什么不再 `to_string` 再 `fs::write`（P1-19）：30 万条索引序列化出来是几十 MB，
/// `to_string` 先在整个 String 里摊一遍、`fs::write` 再拷一遍，峰值内存翻倍且全是
/// 大块拷贝。流式写只多一个 8 KiB 的写缓冲，边序列化边落盘。
fn write_json_atomic<T: Serialize>(path: &Path, payload: &T) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        let file = fs::File::create(&tmp)?;
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
        serde_json::to_writer(&mut writer, payload).map_err(std::io::Error::other)?;
        writer.flush()?;
    }
    fs::rename(&tmp, path)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn modified_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ── 扫描根目录 ───────────────────────────────────────────────────

fn scan_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(profile);
        if p.is_dir() {
            roots.push(p);
        }
    }
    let sys_drive = std::env::var("SystemDrive")
        .map(|d| d.to_ascii_uppercase())
        .unwrap_or_else(|_| "C:".into());
    for drive in fixed_drives() {
        // 系统盘只扫用户目录（Windows / Program Files 里没有用户要找的文件，却最贵）
        if drive.to_ascii_uppercase().starts_with(&sys_drive) {
            continue;
        }
        roots.push(PathBuf::from(drive));
    }
    roots
}

/// 固定磁盘列表（GetDriveTypeW == DRIVE_FIXED）。手写 FFI，与 hotkey.rs 同约定，不引依赖。
#[cfg(target_os = "windows")]
fn fixed_drives() -> Vec<String> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const DRIVE_FIXED: u32 = 3;

    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        if unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED {
            out.push(root);
        }
    }
    out
}

#[cfg(not(target_os = "windows"))]
fn fixed_drives() -> Vec<String> {
    Vec::new()
}

fn skip_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SKIP_DIRS.contains(&lower.as_str())
}

/// 候选子目录该不该跳过 —— 带**路径上下文**的完整判定，`scan_and_save` 用这个。
///
/// 两级：① 路径段模式（`x64\Debug`、`AppData\Local\Temp`、Edge/Chrome 的 `User Data`），
/// ② 名字黑名单 [`SKIP_DIRS`]。唯一需要额外问一句的是 `build`：
/// 只有父目录（或最近 3 层祖先）里带 [`BUILD_MARKERS`] 时才当它是构建产物，
/// 否则它就是用户的 `build` 文档目录，必须能被搜到。
fn should_skip_dir(parent: &Path, name: &str) -> bool {
    if SKIP_PATH_SEGMENTS
        .iter()
        .any(|pattern| path_ends_with(parent, name, pattern))
    {
        return true;
    }
    if !skip_dir(name) {
        return false;
    }
    if eq_ci(name, "build") {
        return parent_has_build_marker(parent);
    }
    true
}

/// `parent` + `name` 的最后几段是否与 `pattern` 逐段相等（大小写无关）。
fn path_ends_with(parent: &Path, name: &str, pattern: &[&str]) -> bool {
    let Some((last, prefix)) = pattern.split_last() else {
        return false;
    };
    if !eq_ci(name, last) {
        return false;
    }
    let mut segments = parent.components().rev();
    for want in prefix.iter().rev() {
        let Some(segment) = segments.next() else {
            return false;
        };
        if !eq_ci(&segment.as_os_str().to_string_lossy(), want) {
            return false;
        }
    }
    true
}

/// `build` 的父目录或最近 3 层祖先里有没有工程标记文件。
/// 向上 3 层是为了覆盖 Gradle 多模块（`android\app\build`）这种典型布局。
fn parent_has_build_marker(parent: &Path) -> bool {
    let mut current = Some(parent);
    for _ in 0..3 {
        let Some(dir) = current else { break };
        if dir_has_build_marker(dir) {
            return true;
        }
        current = dir.parent();
    }
    false
}

fn dir_has_build_marker(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_string();
        BUILD_MARKERS.iter().any(|marker| eq_ci(&name, marker))
    })
}

// ── 匹配（全部大小写无关、**零分配**，见文件头注释）────────────────

fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn eq_ci(hay: &str, needle: &str) -> bool {
    hay.len() == needle.len() && hay.as_bytes().eq_ignore_ascii_case(needle.as_bytes())
}

fn starts_with_ci(hay: &str, needle: &str) -> bool {
    hay.as_bytes()
        .get(..needle.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(needle.as_bytes()))
}

/// 大小写无关的子串位置（字节下标）。ASCII 折叠，非 ASCII 逐字节比较
/// —— 对 CJK 查询而言等价（本来就没有大小写）。
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return Some(0);
    }
    if n.len() > h.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

/// 文件名打分（**纯函数**，零分配）。语义：精确 > 前缀 > 包含 > 多词全中。
/// 空查询返回 0 —— 此时排序退化成「按修改时间倒序」= 最近文件（Win+S 的空态）。
fn score_name(name: &str, tokens: &[&str]) -> Option<i32> {
    if tokens.is_empty() {
        return Some(0);
    }
    if tokens.len() == 1 {
        let q = tokens[0];
        if eq_ci(name, q) {
            return Some(1000);
        }
        if starts_with_ci(name, q) {
            return Some(700 - name.len().min(60) as i32);
        }
        if let Some(pos) = find_ci(name, q) {
            return Some(500 - pos.min(200) as i32);
        }
        return None;
    }
    // 多词：全部出现在文件名里即可（顺序无关）
    if tokens.iter().all(|t| find_ci(name, t).is_some()) {
        return Some(400 - name.len().min(100) as i32);
    }
    None
}

/// 子序列（模糊）匹配打分 —— 查询的字符按**顺序**出现在名字里即可命中，允许中间插字。
/// `zjl` 能命中「最近记录列表」。返回 `None` = 不构成子序列。
///
/// 分数刻意落在 200 一档（低于「包含」的 500 一档）：模糊命中永远是兜底，
/// 不能把精确命中的结果挤下去。跨度越大、名字越长扣分越多。
fn score_subsequence(name: &str, q: &str) -> Option<i32> {
    if q.is_empty() {
        return None;
    }
    let mut want = q.chars();
    let mut cur = want.next();
    let mut first = 0usize;
    let mut last = 0usize;
    let mut matched = 0usize;
    let mut total = 0usize;
    for (i, c) in name.chars().enumerate() {
        total = i + 1;
        let Some(w) = cur else { break };
        if c.eq_ignore_ascii_case(&w) {
            if matched == 0 {
                first = i;
            }
            last = i;
            matched += 1;
            cur = want.next();
        }
    }
    if cur.is_some() {
        return None; // 还有没匹配上的字符
    }
    let span = last - first + 1;
    let gaps = span - matched;
    Some(200 - (gaps as i32).min(80) - (total.min(80) as i32) / 4)
}

/// 拼音兜底打分（**调用方已确认名字里有汉字**）：用全拼 / 首字母各试一遍。
/// 分数落在 300 一档（低于「包含」的 500）：拼音是「猜用户想打什么」，不是直接匹配。
///
/// **首字母整体比全拼低一档**（340 / 300）：「weixin」命中「微信截图」比「wx」命中更确定，
/// 而 `wx` 这类两字母首字母几乎能匹配一大片中文名，不给它降档就会把全拼命中盖掉。
///
/// 只看整串命中时返回分数；整串不中但模糊命中时返回 `Some(260)`。
/// 无汉字 ⇒ `None`（判据由调用方给，避免同一条目重复判一次 `has_chinese`）。
#[allow(dead_code)] // 保留给「已知含汉字」的调用方；`rank` 走 `score_pinyin_cached`。
fn score_pinyin(name: &str, q: &str) -> Option<i32> {
    if !crate::app_indexer::has_chinese(name) {
        return None;
    }
    score_pinyin_cached(name, q)
}

/// 同 [`score_pinyin`]，但**不重复判 `has_chinese`**，且拼音 token 只算一次（P1-19）。
///
/// 旧实现在兜底循环里对每个含汉字的候选跑三遍：`has_chinese` + `tokens()`（整串比较）
/// 之后 `fuzzy_match()` 内部又调一次 `tokens()`（旧口径兜底）再自己切一遍音节。
/// 现在一次 `tokens()` 出全拼 / 首字母，模糊那层复用同一份音节。
fn score_pinyin_cached(name: &str, q: &str) -> Option<i32> {
    let tokens = crate::pinyin::tokens(name);
    let mut best: Option<i32> = None;
    for (idx, t) in tokens.iter().enumerate() {
        // tokens[0] = 全拼，tokens[1]（若存在）= 首字母
        let base = if idx == 0 { 340 } else { 300 };
        let s = if eq_ci(t, q) {
            base
        } else if starts_with_ci(t, q) {
            base - 20 - t.len().min(40) as i32
        } else if let Some(pos) = find_ci(t, q) {
            base - 60 - pos.min(60) as i32
        } else {
            continue;
        };
        best = Some(best.map_or(s, |b: i32| b.max(s)));
    }
    if best.is_some() {
        return best;
    }
    // 模糊拼音（逐音节前缀 / 跳音节）：确定度低于整串命中，再降一档。
    // 整串没命中时才走，音节切分只在这一条路径上做一次。
    if crate::pinyin::fuzzy_match_syllables(name, q) {
        return Some(260);
    }
    None
}

/// 在给定集合上排序取前 N（纯函数，单测用）。`dirs` 提供目录表以拼回完整路径。
///
/// 两轮：**第一轮**是精确 / 前缀 / 包含 / 多词全中（语义与 2026-09-15 定稿一致，
/// 零分配）；只有第一轮**没凑够 limit** 时才跑**第二轮**兜底 —— 模糊子序列 + 拼音。
/// 这条门控很重要：单字母查询在第一轮就已经填满 200 条，不该再为它多扫一遍全表。
fn rank(
    dirs: &[String],
    entries: &[FileEntry],
    query: &str,
    kind: Option<&str>,
    limit: usize,
) -> Vec<FileHit> {
    let raw = query.trim();
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let wanted = kind.filter(|k| !k.is_empty());
    // 命中项的 `entries` 下标（用于第二轮去重，避免同一条被两轮各推一次）
    let mut hits: Vec<(i32, usize)> = Vec::new();
    let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for (i, e) in entries.iter().enumerate() {
        if let Some(k) = wanted {
            if e.kind.as_str() != k {
                continue;
            }
        }
        if let Some(score) = score_name(&e.name, &tokens) {
            seen.insert(i);
            hits.push((score, i));
        }
    }

    // ── 第二轮：模糊（子序列）+ 拼音兜底 ─────────────────────────────
    if !tokens.is_empty() && hits.len() < limit {
        let tokens_l: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
        let single = tokens_l.len() == 1;
        let q_all = &tokens_l[0];
        // 拼音只在「单 token + 纯 ASCII + 长度合理」时试 —— 多词/带标点的查询
        // 走拼音没有意义，徒增开销。
        let allow_pinyin = single
            && q_all.len() >= 2
            && q_all.len() <= FUZZY_MAX_QUERY_LEN
            && q_all.chars().all(|c| c.is_ascii_alphanumeric());
        // 剩余拼音预算（只对真含汉字的条目扣，见 `PINYIN_SCAN_CAP`）。
        let mut pinyin_budget = PINYIN_SCAN_CAP;
        for (i, e) in entries.iter().enumerate() {
            if seen.contains(&i) {
                continue;
            }
            if let Some(k) = wanted {
                if e.kind.as_str() != k {
                    continue;
                }
            }
            let mut score = if single {
                score_subsequence(&e.name, q_all)
            } else {
                // 多词：每个词都必须是子序列（与第一轮的「多词全中」同语义）
                let mut total = 0i32;
                let mut ok = true;
                for t in &tokens_l {
                    match score_subsequence(&e.name, t) {
                        Some(v) => total += v,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    Some(total / tokens_l.len() as i32)
                } else {
                    None
                }
            };
            // 预算**只对含汉字的条目扣**（P1-19）：旧实现在这里无条件 `-= 1`，
            // 于是前 3 万条英文文件名就把预算花光，汉字文件名（数量本来就少）
            // 一条都没机会转换 —— 拼音搜索在 30 万条索引上等于失效。
            if score.is_none()
                && allow_pinyin
                && pinyin_budget > 0
                && crate::app_indexer::has_chinese(&e.name)
            {
                pinyin_budget -= 1;
                score = score_pinyin_cached(&e.name, q_all);
            }
            if let Some(s) = score {
                seen.insert(i);
                hits.push((s, i));
            }
        }
    }

    top_k_hits(dirs, entries, hits, limit)
}

/// 从候选里挑出前 `limit` 条（P1-19）。
///
/// 旧实现是整表 `sort_by`：命中可能上万条（单字母查询），却只返回 200 条 ——
/// `O(N log N)` 白排。这里换成大小为 `limit` 的**小顶堆**（堆顶 = 当前第 K 好的），
/// 只保留「分数更高 / 同分更新」的条目，复杂度 `O(N log K)`。
///
/// 「同分时更新的排前面」必须和旧的 `sort_by` 完全一致（`score` 降序 →
/// `modified` 降序），所以比较逻辑写在 [`Ranked`] 的 `Ord` 里，只有一份。
fn top_k_hits(
    dirs: &[String],
    entries: &[FileEntry],
    hits: Vec<(i32, usize)>,
    limit: usize,
) -> Vec<FileHit> {
    if limit == 0 {
        return Vec::new();
    }
    // 小顶堆：堆顶是「当前保留集合里最差」的那条，新条目比它好就替换。
    let mut heap: std::collections::BinaryHeap<Ranked> = std::collections::BinaryHeap::new();
    for (score, index) in hits {
        let item = Ranked {
            score,
            modified: entries[index].modified,
            index,
        };
        if heap.len() < limit {
            heap.push(item);
        } else if let Some(worst) = heap.peek() {
            // `Ord` 定义成「越差的越大」，所以堆顶是最差的那条；更小 = 更好。
            if item < *worst {
                heap.pop();
                heap.push(item);
            }
        }
    }
    // 堆里是无序的，最后只对这 `limit` 条排一次序（`Ord` 已经是「最好在前」）。
    let mut kept: Vec<Ranked> = heap.into_vec();
    kept.sort_unstable();
    kept.into_iter()
        .map(|item| build_hit(dirs, entries, item.index))
        .collect()
}

/// 排序键：分数降序 → 修改时间降序 → 原始下标升序（稳定排序的等价物）。
///
/// **`Ord` 的方向是「越好的越小」**：这样 `BinaryHeap`（最大堆）的堆顶就是
/// 「当前保留集合里最差」的那条，容量满时拿它和新条目比，逻辑与
/// 「全量排序后取前 K」完全等价，且 `sort_unstable()` 出来的顺序就是最终顺序。
#[derive(PartialEq, Eq)]
struct Ranked {
    score: i32,
    modified: u64,
    index: usize,
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // 分数低的算「大」（差）；同分时旧的算「大」；再同分时下标大的算「大」。
        other
            .score
            .cmp(&self.score)
            .then_with(|| other.modified.cmp(&self.modified))
            .then_with(|| self.index.cmp(&other.index))
    }
}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// 单条命中 → 前端结构（路径与扩展名在这里才拼 / 推）。
fn build_hit(dirs: &[String], entries: &[FileEntry], index: usize) -> FileHit {
    let e = &entries[index];
    let dir = dirs.get(e.dir as usize).map(String::as_str).unwrap_or("");
    FileHit {
        name: e.name.clone(),
        path: join_path(dir, &e.name),
        kind: e.kind.as_str().to_string(),
        ext: if e.kind == Kind::Folder {
            String::new()
        } else {
            extension_of(&e.name)
        },
        modified: e.modified,
    }
}

fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        return name.to_string();
    }
    if dir.ends_with('\\') || dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}\\{name}")
    }
}

/// 搜索（只读内存索引，永不同步扫盘）。
pub fn search(query: &str, kind: Option<&str>, limit: usize) -> Vec<FileHit> {
    let limit = clamp_limit(limit);
    let Ok(st) = state().read() else {
        return Vec::new();
    };
    if !st.loaded {
        return Vec::new();
    }
    rank(&st.dirs, &st.files, query, kind, limit)
}

/// 结果条数夹取：前端传 0 / 超大值都不能把内存拖垮。
fn clamp_limit(limit: usize) -> usize {
    limit.clamp(1, MAX_RESULTS)
}

pub fn status() -> IndexStatus {
    match state().read() {
        Ok(st) => IndexStatus {
            count: st.files.len(),
            scanning: st.scanning,
            saved_ms: st.saved_ms,
            truncated: st.truncated,
            roots: st.roots.clone(),
        },
        Err(_) => IndexStatus {
            count: 0,
            scanning: false,
            saved_ms: 0,
            truncated: false,
            roots: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, kind: Kind, modified: u64) -> (String, FileEntry) {
        (
            r"C:\a".to_string(),
            FileEntry {
                name: name.into(),
                dir: 0,
                kind,
                modified,
            },
        )
    }

    fn rank_names(entries: &[(String, FileEntry)], query: &str, kind: Option<&str>) -> Vec<String> {
        let dirs: Vec<String> = vec![r"C:\a".to_string()];
        let files: Vec<FileEntry> = entries.iter().map(|(_, e)| e.clone()).collect();
        rank(&dirs, &files, query, kind, 10)
            .into_iter()
            .map(|h| h.name)
            .collect()
    }

    #[test]
    fn extension_maps_to_the_documented_kinds() {
        assert_eq!(Kind::for_ext("docx"), Kind::Document);
        assert_eq!(Kind::for_ext("png"), Kind::Image);
        assert_eq!(Kind::for_ext("mp4"), Kind::Video);
        assert_eq!(Kind::for_ext("flac"), Kind::Audio);
        assert_eq!(Kind::for_ext("7z"), Kind::Archive);
        assert_eq!(Kind::for_ext("exe"), Kind::Program);
        assert_eq!(Kind::for_ext("xyz"), Kind::Other);
        assert_eq!(Kind::for_ext(""), Kind::Other);
        assert_eq!(extension_of("报告.PDF"), "pdf", "扩展名必须小写归一");
    }

    #[test]
    fn heavy_directories_are_skipped() {
        for d in ["node_modules", "AppData", ".git", "target", "Windows"] {
            assert!(skip_dir(d), "{d} 应跳过");
        }
        assert!(!skip_dir("Documents"));
        assert!(!skip_dir("我的文档"));
    }

    /// Wave 1 Track 1A：Electron / Flutter / Rust / Python / 系统缓存的构建垃圾必须全被挡住，
    /// 且大小写不敏感（Windows 上 `GPUCache` / `gpucache` 是同一个目录）。
    #[test]
    fn build_and_cache_directories_are_skipped() {
        let must_skip = [
            // 临时 / 缓存
            "Temp",
            "Tmp",
            "CrashDumps",
            "Cache",
            "Code Cache",
            "GPUCache",
            "DawnCache",
            "ShaderCache",
            "Service Worker",
            "IndexedDB",
            "Local Storage",
            "Session Storage",
            "WebStorage",
            "INetCache",
            "Windows.old",
            "$Recycle.Bin",
            // 前端 / Electron
            "node_modules",
            ".next",
            ".nuxt",
            ".turbo",
            ".parcel-cache",
            ".vite",
            "dist",
            "out",
            "coverage",
            ".electron-gyp",
            // Rust / C++
            "target",
            ".cargo",
            "CMakeFiles",
            // Flutter / Dart / 移动端
            ".dart_tool",
            ".pub-cache",
            ".gradle",
            "Pods",
            ".cxx",
            // Python / 虚拟环境
            "__pycache__",
            ".venv",
            "venv",
            ".mypy_cache",
            ".pytest_cache",
            ".ruff_cache",
            ".tox",
            // 版本控制 / IDE
            ".git",
            ".svn",
            ".hg",
            ".idea",
            ".vs",
        ];
        for name in must_skip {
            assert!(skip_dir(name), "{name} 应跳过");
            assert!(
                skip_dir(&name.to_ascii_uppercase()),
                "{name} 的大写形式同样应跳过（大小写不敏感）"
            );
            assert!(
                skip_dir(&name.to_ascii_lowercase()),
                "{name} 的小写形式同样应跳过"
            );
        }
        // 正常目录 / 文件名绝不能被误杀
        for name in [
            "src",
            "docs",
            "Desktop",
            "Documents",
            "Downloads",
            "report.pdf",
            "design.md",
            "我的文档",
        ] {
            assert!(!skip_dir(name), "{name} 不该被跳过");
        }
    }

    /// 系统缓存黑洞与 MSVC 产物要看**路径段**才判得准：同名目录在别处必须放行。
    #[test]
    fn path_segment_blackholes_are_skipped_without_killing_same_named_user_dirs() {
        let blackholes = [
            (r"C:\Users\me\AppData\Local", "Temp"),
            (r"C:\Users\me\AppData\Local", "CrashDumps"),
            (r"C:\Users\me\AppData\Local", "Packages"),
            (r"C:\Users\me\AppData\Local\Microsoft\Edge", "User Data"),
            (r"C:\Users\me\AppData\Local\Google\Chrome", "User Data"),
            (r"C:\Users\me\AppData\Roaming\Code", "Cache"),
            (r"D:\work\app\x64", "Debug"),
            (r"D:\work\app\x64", "Release"),
            (r"D:\work\app\Win32", "Release"),
        ];
        for (parent, name) in blackholes {
            assert!(
                should_skip_dir(Path::new(parent), name),
                r"{parent}\{name} 必须跳过"
            );
        }
        // 同名但不在标准路径下的用户目录 / 文件一律放行
        assert!(!should_skip_dir(Path::new(r"D:\资料"), "Debug"));
        assert!(!should_skip_dir(Path::new(r"D:\资料"), "Release"));
        assert!(!should_skip_dir(Path::new(r"D:\资料"), "User Data"));
        assert!(!should_skip_dir(Path::new(r"C:\Users\me\Desktop"), "report.pdf"));
        assert!(!should_skip_dir(Path::new(r"C:\Users\me"), "src"));
    }

    /// `build` 只在工程里才算构建产物：有 `pubspec.yaml` / `Cargo.toml` /
    /// `package.json` / `build.gradle` 的才跳过，用户的 `build` 文档目录必须留存。
    #[test]
    fn build_directory_is_only_skipped_inside_a_project() {
        let base = std::env::temp_dir().join(format!("lunac-build-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let flutter = base.join("flutter-app");
        let rust = base.join("rust-app");
        let node = base.join("node-app");
        let gradle = base.join("android");
        let notes = base.join("资料");
        for dir in [&flutter, &rust, &node, &gradle, &notes] {
            fs::create_dir_all(dir.join("build")).unwrap();
        }
        fs::write(flutter.join("pubspec.yaml"), b"name: demo\n").unwrap();
        fs::write(rust.join("Cargo.toml"), b"[package]\n").unwrap();
        fs::write(node.join("package.json"), b"{}\n").unwrap();
        fs::write(gradle.join("build.gradle"), b"\n").unwrap();

        assert!(should_skip_dir(&flutter, "build"), "Flutter 工程的 build 应跳过");
        assert!(should_skip_dir(&rust, "build"), "Cargo 工程的 build 应跳过");
        assert!(should_skip_dir(&node, "build"), "Node 工程的 build 应跳过");
        assert!(should_skip_dir(&gradle, "build"), "Gradle 工程的 build 应跳过");
        assert!(
            !should_skip_dir(&notes, "build"),
            "用户自己的 build 文档目录不能误杀"
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// 复刻 `scan_and_save` 的目录过滤口径（名字 + 路径上下文 + 隐藏目录），
    /// 对着临时目录树收集「会进索引的文件」——`scan_and_save` 只认真实根，测试没法指定根。
    fn collect_visible_files(root: &Path) -> Vec<String> {
        let mut visible: Vec<String> = Vec::new();
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((root.to_path_buf(), 0usize));
        while let Some((dir, depth)) = queue.pop_front() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let Ok(meta) = entry.metadata() else { continue };
                if is_reparse_point(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    if depth < MAX_DEPTH
                        && !should_skip_dir(&dir, &name)
                        && !name.starts_with('.')
                    {
                        queue.push_back((entry.path(), depth + 1));
                    }
                } else if meta.is_file() {
                    let rel = entry
                        .path()
                        .strip_prefix(root)
                        .map(|p| p.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default();
                    visible.push(rel);
                }
            }
        }
        visible
    }

    /// Wave 1 Track 1A 端到端口径：垃圾目录里的文件一个都不进索引，
    /// 正常源码 / 文档（含深层）100% 收录。
    #[test]
    fn normal_documents_and_sources_are_kept_while_build_garbage_is_dropped() {
        let base = std::env::temp_dir().join(format!("lunac-keep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let keep = [
            "src/main.rs",
            "docs/design.md",
            "Desktop/report.pdf",
            "深/层/目/录/notes/2026/plan.md",
            "资料/build/方案.docx",
        ];
        let junk = [
            "web/node_modules/dep/index.js",
            "web/dist/bundle.js",
            "electron/GPUCache/data_0",
            "electron/CrashDumps/dump.dmp",
            "electron/Cache/f_000001",
            "flutter/.dart_tool/package_config.json",
            "flutter/.pub-cache/hosted/pub/spec.yaml",
            "flutter/.gradle/caches/x.bin",
            "rust/target/debug/app.exe",
            "rust/.cargo/registry/cache/crate.crate",
            "py/__pycache__/mod.cpython-311.pyc",
            "py/.venv/Lib/site-packages/pkg.py",
            "win/AppData/Local/Temp/tmp1234.tmp",
        ];
        for rel in keep.iter().chain(junk.iter()) {
            let path = base.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"x").unwrap();
        }

        let visible = collect_visible_files(&base);
        for rel in keep {
            assert!(
                visible.iter().any(|p| p == rel),
                "{rel} 必须被收录，实际收录: {visible:?}"
            );
        }
        for rel in junk {
            assert!(
                !visible.iter().any(|p| p == rel),
                "{rel} 是构建/缓存垃圾，不该进索引"
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn case_insensitive_matching_without_allocation() {
        assert!(eq_ci("Report.DOCX", "report.docx"));
        assert!(starts_with_ci("Report.docx", "REPORT"));
        assert_eq!(find_ci("MyReport.docx", "report"), Some(2));
        assert_eq!(find_ci("abc", "abcd"), None);
        assert_eq!(find_ci("季度报告.xlsx", "报告"), Some(6), "中文按字节定位");
    }

    /// 精确 > 前缀 > 包含
    #[test]
    fn exact_name_beats_prefix_beats_contains() {
        let entries = vec![
            hit("report-final.docx", Kind::Document, 1),
            hit("report.docx", Kind::Document, 1),
            hit("report", Kind::Folder, 1),
        ];
        assert_eq!(
            rank_names(&entries, "report", None),
            vec!["report", "report.docx", "report-final.docx"]
        );
    }

    #[test]
    fn type_filter_and_multi_token() {
        let entries = vec![
            hit("季度报告.xlsx", Kind::Document, 5),
            hit("季度报告.png", Kind::Image, 9),
        ];
        assert_eq!(
            rank_names(&entries, "季度 报告", Some("document")),
            vec!["季度报告.xlsx"]
        );
        assert_eq!(
            rank_names(&entries, "报告 季度", None).len(),
            2,
            "多词顺序无关"
        );
    }

    /// 空查询 = 最近文件（按修改时间倒序）
    #[test]
    fn empty_query_lists_recent_first() {
        let entries = vec![
            hit("old.txt", Kind::Document, 100),
            hit("new.txt", Kind::Document, 900),
        ];
        assert_eq!(rank_names(&entries, "", None), vec!["new.txt", "old.txt"]);
        assert_eq!(
            rank_names(&entries, "   ", None).len(),
            2,
            "纯空白等同空查询"
        );
    }

    /// 路径由「目录表 + 文件名」拼回，且只在返回命中项时才算
    #[test]
    fn hits_carry_a_reconstructed_path() {
        let dirs = vec![r"C:\Users\me\Desktop".to_string()];
        let files = vec![FileEntry {
            name: "报告.docx".into(),
            dir: 0,
            kind: Kind::Document,
            modified: 7,
        }];
        let got = rank(&dirs, &files, "报告", None, 5);
        assert_eq!(got[0].path, r"C:\Users\me\Desktop\报告.docx");
        assert_eq!(got[0].ext, "docx");
        assert_eq!(got[0].kind, "document");
    }

    #[test]
    fn limit_is_respected_and_capped() {
        let entries: Vec<(String, FileEntry)> = (0..50)
            .map(|i| hit(&format!("f{i}.txt"), Kind::Document, i))
            .collect();
        let dirs = vec![r"C:\a".to_string()];
        let files: Vec<FileEntry> = entries.iter().map(|(_, e)| e.clone()).collect();
        assert_eq!(rank(&dirs, &files, "f", None, 8).len(), 8);
        assert!(
            rank(&dirs, &files, "f", None, 0).is_empty(),
            "rank 本身不管夹取"
        );
        // 夹取（search 用）至少给 1、最多 MAX_RESULTS
        assert_eq!(clamp_limit(0), 1);
        assert_eq!(clamp_limit(usize::MAX), MAX_RESULTS);
        assert_eq!(clamp_limit(30), 30);
    }

    /// 子序列打分：顺序命中即算，顺序不对/字符缺失不命中；且**永远低于「包含」档（500）**
    #[test]
    fn subsequence_matching_is_a_fallback_tier() {
        assert!(
            score_subsequence("最近记录列表.docx", "zjl").is_none(),
            "中文名不吃 ASCII 子序列"
        );
        assert!(
            score_subsequence("recent-journal-list.md", "zjl").is_none(),
            "没有 z 就不该命中"
        );
        let s = score_subsequence("Zebra Journal List.md", "zjl").expect("z-j-l 按顺序出现");
        assert!(
            (100..200).contains(&s),
            "子序列必须落在包含档之下，实测 {s}"
        );
        assert!(s < 500, "模糊命中不得盖过包含命中");
        assert!(
            score_subsequence("abc", "").is_none(),
            "空查询不算子序列命中"
        );
    }

    /// 拼音兜底：全拼（weixin）与首字母（wx）都能命中含汉字的文件名，全拼更确定
    #[test]
    fn pinyin_fallback_matches_full_and_initials() {
        let full = score_pinyin("微信截图.png", "weixin").expect("全拼应命中");
        let initial = score_pinyin("微信截图.png", "wx").expect("首字母应命中");
        assert!(full > initial, "全拼比首字母更确定：{full} vs {initial}");
        assert!(full < 500, "拼音是兜底档，不得盖过包含命中");
        assert!(
            score_pinyin("report.docx", "weixin").is_none(),
            "无汉字不产生拼音命中"
        );
    }

    /// 模糊拼音：逐音节前缀 + 允许跳音节（kjd → 快捷启动）
    #[test]
    fn pinyin_fuzzy_matches_skipped_syllables() {
        let fuzzy = score_pinyin("快捷启动.txt", "kjd").expect("kjd 应模糊命中快捷启动");
        assert!(fuzzy < 300, "模糊拼音必须低于整串首字母档：{fuzzy}");
        assert!(fuzzy >= 200, "模糊拼音仍应高于普通子序列兜底：{fuzzy}");
        assert!(
            score_pinyin("快捷启动.txt", "dk").is_none(),
            "顺序不对不该命中"
        );
    }

    /// 第一轮没凑够才跑兜底：精确/前缀/包含优先，模糊只补空缺
    #[test]
    fn fuzzy_only_fills_the_gap_left_by_exact_passes() {
        let entries = vec![
            hit("report.docx", Kind::Document, 1),
            hit("recent-journal-list.md", Kind::Document, 2),
        ];
        // "report" 有精确命中；另一条既不含 report、也不是 report 的子序列 → 只出一条
        assert_eq!(rank_names(&entries, "report", None), vec!["report.docx"]);
        // "rjl" 第一轮零命中 → 走子序列兜底，命中 recent-journal-list
        assert_eq!(
            rank_names(&entries, "rjl", None),
            vec!["recent-journal-list.md"]
        );
        // 兜底轮跑完后，精确命中的那条仍排在模糊命中的前面
        let both = vec![
            hit("rjl-report.docx", Kind::Document, 1),
            hit("recent-journal-list.md", Kind::Document, 2),
        ];
        assert_eq!(
            rank_names(&both, "rjl", None)[0],
            "rjl-report.docx",
            "前缀命中必须压过子序列命中"
        );
    }

    /// 拼音兜底走的是同一轮门控（`zjt` 这种查询在第一轮必然零命中）
    #[test]
    fn pinyin_entries_reach_the_ranking_through_the_fallback_pass() {
        let entries = vec![hit("微信截图.png", Kind::Image, 3)];
        assert_eq!(rank_names(&entries, "weixin", None), vec!["微信截图.png"]);
        assert_eq!(rank_names(&entries, "wx", None), vec!["微信截图.png"]);
    }

    /// P1-19 回归：**3 万条以上的纯 ASCII 条目**之后，汉字文件名仍要能被拼音搜到。
    /// 旧实现无条件 `pinyin_budget -= 1`，前 3 万条英文名就把预算吃光 → 这条会失败。
    #[test]
    fn chinese_filename_is_found_after_thirty_thousand_ascii_entries() {
        let mut entries: Vec<(String, FileEntry)> = (0..PINYIN_SCAN_CAP + 5_000)
            .map(|i| hit(&format!("ascii-report-{i}.txt"), Kind::Document, 1))
            .collect();
        // 汉字条目排在**最后**：预算若被英文条目扣光，它就永远轮不到转换。
        entries.push(hit("微信截图.png", Kind::Image, 2));
        let dirs = vec![r"C:\a".to_string()];
        let files: Vec<FileEntry> = entries.iter().map(|(_, e)| e.clone()).collect();

        let hits = rank(&dirs, &files, "weixin", None, 10);
        assert_eq!(hits.len(), 1, "拼音命中必须还在：{hits:?}");
        assert_eq!(hits[0].name, "微信截图.png");
        assert_eq!(hits[0].path, r"C:\a\微信截图.png");

        // 首字母同样要命中（同一条目，预算已只对含汉字的条目扣）
        let initials = rank(&dirs, &files, "wx", None, 10);
        assert!(
            initials.iter().any(|h| h.name == "微信截图.png"),
            "首字母拼音也必须命中"
        );
    }

    /// P1-19：Top-K 选出的顺序必须与「全量排序再截断」一致（含同分按 modified 倒序）。
    #[test]
    fn top_k_matches_a_full_sort_and_truncate() {
        let entries: Vec<(String, FileEntry)> = (0..500)
            .map(|i| hit(&format!("report-{i}.txt"), Kind::Document, (i % 7) as u64))
            .collect();
        let dirs = vec![r"C:\a".to_string()];
        let files: Vec<FileEntry> = entries.iter().map(|(_, e)| e.clone()).collect();

        for limit in [1usize, 3, 10, 200] {
            // 参照实现：与旧 `rank` 完全相同的全量排序。
            let raw = "report";
            let tokens: Vec<&str> = raw.split_whitespace().collect();
            let mut reference: Vec<(i32, usize)> = files
                .iter()
                .enumerate()
                .filter_map(|(i, e)| score_name(&e.name, &tokens).map(|s| (s, i)))
                .collect();
            reference.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| files[b.1].modified.cmp(&files[a.1].modified))
            });
            let expected: Vec<String> = reference
                .into_iter()
                .take(limit)
                .map(|(_, i)| files[i].name.clone())
                .collect();

            let got: Vec<String> = rank(&dirs, &files, raw, None, limit)
                .into_iter()
                .map(|h| h.name)
                .collect();
            assert_eq!(got, expected, "limit={limit} 的 Top-K 与全量排序不一致");
        }
    }

    /// 重解析点判定：普通目录 / 文件不算；`file_type()` 层面能认出符号链接。
    #[test]
    fn reparse_point_helper_flags_only_links() {
        let base = std::env::temp_dir().join(format!("lunac-reparse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("plain")).unwrap();
        fs::write(base.join("plain").join("a.txt"), b"x").unwrap();

        for entry in fs::read_dir(base.join("plain")).unwrap().flatten() {
            let meta = entry.metadata().unwrap();
            assert!(
                !is_reparse_point(&meta),
                "普通文件被误判成重解析点：{:?}",
                entry.file_name()
            );
        }
        // 普通的子目录同样不是重解析点。
        let plain_meta = fs::metadata(base.join("plain")).unwrap();
        assert!(!is_reparse_point(&plain_meta), "普通目录不是重解析点");

        // 建一个目录符号链接（Windows 上要开发者模式 / 管理员，建不出来就跳过）。
        let link = base.join("link");
        let created = {
            #[cfg(target_os = "windows")]
            {
                std::os::windows::fs::symlink_dir(base.join("plain"), &link).is_ok()
            }
            #[cfg(not(target_os = "windows"))]
            {
                std::os::unix::fs::symlink(base.join("plain"), &link).is_ok()
            }
        };
        if created {
            let entry = fs::read_dir(&base)
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy() == "link")
                .expect("刚建的链接必须在目录里");
            let meta = entry.metadata().expect("DirEntry::metadata 不跟随链接");
            assert!(is_reparse_point(&meta), "符号链接必须被判成重解析点");
        }
        let _ = fs::remove_dir_all(&base);
    }

    /// 真机扫盘烟测（默认 `#[ignore]`，只在手动验索引时跑）：
    ///   cargo test real_scan_smoke -- --ignored --nocapture
    /// 验证「根目录可解析 → 真扫出条目 → 原子落盘 → 读回可解析 → 搜得到」整条链路。
    /// 会自动往 <本测试 exe 目录>\temp\file-index-cache.json 落一份索引（约十几 MB）。
    #[test]
    #[ignore]
    fn real_scan_smoke() {
        let roots = scan_roots();
        println!("scan roots: {roots:?}");
        assert!(!roots.is_empty(), "至少要有 %USERPROFILE% 一个根");
        let started = SystemTime::now();
        scan_and_save();
        let st = status();
        println!(
            "indexed {} entries in {}ms (truncated={})",
            st.count,
            started.elapsed().map(|d| d.as_millis()).unwrap_or(0),
            st.truncated
        );
        assert!(
            st.count > 50,
            "扫出 {} 条，太少了，像是根目录没解析成功",
            st.count
        );
        let text = fs::read_to_string(cache_path()).expect("索引文件应已落盘");
        let back: PersistedIndex = serde_json::from_str(&text).expect("落盘 JSON 必须能读回");
        assert_eq!(back.files.len(), st.count);
        assert_eq!(back.version, INDEX_VERSION);
        println!("cache bytes = {}", text.len());
        // 搜索路径只读内存索引
        let hits = search("a", None, 5);
        assert!(
            hits.iter().all(|h| !h.path.is_empty()),
            "命中项必须带回完整路径"
        );
        // 空查询 = 最近文件，按修改时间倒序
        let recent = search("", None, 5);
        assert!(recent.windows(2).all(|w| w[0].modified >= w[1].modified));
    }
}
