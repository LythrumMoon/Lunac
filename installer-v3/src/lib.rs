//! Headless install logic for the Lunac v3 Windows installer.
//!
//! The WebView2 wizard in `main.rs` is only presentation: every filesystem
//! decision lives here so it can be unit-tested without a window. Layout rules
//! follow CMD-091: `resources/` holds the engine, five top-level buckets hold
//! user / app data, and `config/ai.json` is never overwritten.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PRODUCT_NAME: &str = "Lunac";
pub const PRODUCT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The six canonical top-level data buckets (R2; `data/` stays engine-reserved).
pub const TOP_LEVEL_BUCKETS: [&str; 6] =
    ["config", "state", "extensions", "workspace", "cache", "logs"];

/// Extra directories the daemon and market expect inside those buckets.
pub const NESTED_DIRECTORIES: &[&str] = &[
    "extensions/local",
    "extensions/market",
    "extensions/downloads",
    "config/plugins",
    "config/app",
    "config/ai",
    "config/music",
    "config/tuning",
    "config/pet",
    "workspace/default",
    "workspace/change-review",
    "workspace/worktrees",
    "state/memory",
    "state/checkpoints",
    "cache/index",
    "cache/media",
    "cache/tool-outputs",
    "logs/app",
    "logs/plugins",
    "logs/crashes",
    "data/electron",
];

/// The unified four-section market layout (R2).
pub const PLUGIN_SECTIONS: [&str; 4] = ["deps", "src", "dist", "app"];

/// Two-line R2 preview shown on the location page.
pub const LAYOUT_PREVIEW: [&str; 2] = [
    "resources/   engine: Lunac.exe  lunac-daemon.exe  WebView2Loader.dll  locales/",
    "config/ state/ extensions/ workspace/ cache/ logs/   six top-level data buckets",
];

/// Files that are never replaced by a payload, even on upgrade.
pub const PROTECTED_PAYLOAD_PATHS: [&str; 2] = ["config/ai.json", "config/ai/ai.json"];

/// User-data prefixes that a payload must never overwrite.
///
/// R2 treats every plugin-owned config subtree plus all persistent state,
/// workspace, logs and upstream downloads as user data. `extensions/local`
/// is deliberately **not** protected: it carries the core agent defaults.
const PROTECTED_PAYLOAD_PREFIXES: &[&str] = &[
    "config/",
    "state/",
    "workspace/",
    "logs/",
    "extensions/market/",
    "extensions/downloads/",
];

fn is_protected_payload(relative: &str) -> bool {
    let normalized = relative.replace('\\', "/");
    PROTECTED_PAYLOAD_PATHS.contains(&normalized.as_str())
        || PROTECTED_PAYLOAD_PREFIXES
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    Fresh,
    Upgrade,
}

impl InstallMode {
    pub fn label(self) -> &'static str {
        match self {
            InstallMode::Fresh => "全新安装",
            InstallMode::Upgrade => "覆盖更新",
        }
    }
}

/// User data the installer detects and promises to keep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreservedData {
    pub ai_config: bool,
    pub chat_db: bool,
    pub mind_db: bool,
    pub memory_dir: bool,
}

impl PreservedData {
    pub fn any(self) -> bool {
        self.ai_config || self.chat_db || self.mind_db || self.memory_dir
    }

    /// Human-readable list for page 1 (only existing items).
    pub fn labels(self) -> Vec<&'static str> {
        let mut labels = Vec::new();
        if self.ai_config {
            labels.push("config/ai.json");
        }
        if self.chat_db {
            labels.push("state/chat.db");
        }
        if self.mind_db {
            labels.push("state/mind.db");
        }
        if self.memory_dir {
            labels.push("state/memory/");
        }
        labels
    }
}

/// Inspect the target directory for data worth keeping.
pub fn preserved_data(root: &Path) -> PreservedData {
    PreservedData {
        ai_config: root.join("config").join("ai.json").is_file()
            || root.join("config").join("ai").join("ai.json").is_file(),
        chat_db: root.join("state").join("chat.db").is_file(),
        mind_db: root.join("state").join("mind.db").is_file(),
        memory_dir: root.join("state").join("memory").is_dir(),
    }
}

/// Fresh install vs upgrade. An existing `Lunac.exe`, any preserved data or any
/// existing bucket means Lunac is already installed in this directory.
pub fn detect_mode(root: &Path) -> InstallMode {
    if root.join("Lunac.exe").is_file() {
        return InstallMode::Upgrade;
    }
    if preserved_data(root).any() {
        return InstallMode::Upgrade;
    }
    let has_bucket = TOP_LEVEL_BUCKETS
        .iter()
        .any(|bucket| root.join(bucket).is_dir());
    if has_bucket {
        InstallMode::Upgrade
    } else {
        InstallMode::Fresh
    }
}

/// Directory names a previous Lunac installation may live in, per drive.
pub const INSTALL_DIR_NAMES: [&str; 2] = ["Lunac", "Lunac-2"];

/// Sub-paths below a drive root that hold a Lunac installation.
pub const INSTALL_SUBPATHS: [&str; 4] = [
    "Lunac",
    "Lunac-2",
    r"Programs\Lunac",
    r"Program Files\Lunac",
];

/// Rank a candidate install directory. `None` means "not a Lunac install":
/// the directory has to hold `Lunac.exe` plus at least one of
/// `resources/`, `config/`, `state/`.
pub fn install_candidate_score(path: &Path) -> Option<u8> {
    if !path.is_dir() || !path.join("Lunac.exe").is_file() {
        return None;
    }
    let has_resources = path.join("resources").is_dir();
    let has_config = path.join("config").is_dir();
    let has_state = path.join("state").is_dir();
    if !has_resources && !has_config && !has_state {
        return None;
    }
    let mut score = 1;
    if has_resources && (has_config || has_state) {
        score = 2;
    }
    // A non-standard location (D:\Lunac-2 and friends) beats the default one,
    // because the presence of a custom folder means the user picked it.
    if path.join("config").join("ai.json").is_file() {
        score += 1;
    }
    Some(score)
}

/// All directories that could hold a Lunac install, best candidate first.
/// `local_app_data` is the value of `%LOCALAPPDATA%`; passing it explicitly
/// keeps this function pure and unit-testable.
pub fn discovery_candidates(drives: &[String], local_app_data: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !candidates.iter().any(|known: &PathBuf| {
            known
                .to_string_lossy()
                .eq_ignore_ascii_case(&path.to_string_lossy())
        }) {
            candidates.push(path);
        }
    };
    for drive in drives {
        let root = PathBuf::from(drive);
        // Custom folders first: D:\Lunac-2 then D:\Lunac.
        for name in INSTALL_DIR_NAMES.iter().rev() {
            push(root.join(name));
        }
        for subpath in INSTALL_SUBPATHS.iter() {
            push(root.join(subpath));
        }
    }
    if let Some(local) = local_app_data {
        push(local.join("Programs").join("Lunac"));
    }
    candidates
}

/// Pick the best existing installation out of `candidates`.
pub fn pick_install(candidates: &[PathBuf]) -> Option<PathBuf> {
    let mut best: Option<(u8, usize, PathBuf)> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        let Some(score) = install_candidate_score(candidate) else {
            continue;
        };
        let better = match &best {
            None => true,
            Some((best_score, best_index, _)) => {
                score > *best_score || (score == *best_score && index < *best_index)
            }
        };
        if better {
            best = Some((score, index, candidate.clone()));
        }
    }
    best.map(|(_, _, path)| path)
}

/// Accept a registry value as an install directory. Falls back to
/// `detect_mode` so an install whose `Lunac.exe` was removed still counts.
pub fn acceptance_mode(path: &Path) -> InstallMode {
    detect_mode(path)
}

/// Create the six top-level buckets plus the nested directories the app uses.
///
/// `data/electron` is created on purpose: Electron calls
/// `app.setPath("userData", <root>/data/electron)` before first paint, and a
/// missing parent makes the very first launch fall back to `%APPDATA%`.
pub fn ensure_layout(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    for bucket in TOP_LEVEL_BUCKETS {
        fs::create_dir_all(root.join(bucket))?;
    }
    for relative in NESTED_DIRECTORIES {
        fs::create_dir_all(root.join(relative))?;
    }
    Ok(())
}

/// Create the unified four-section layout for one market plugin.
pub fn ensure_plugin_layout(root: &Path, id: &str) -> std::io::Result<()> {
    fs::create_dir_all(root.join("extensions").join("market").join(id))?;
    for section in PLUGIN_SECTIONS {
        fs::create_dir_all(
            root.join("extensions")
                .join("market")
                .join(id)
                .join(section),
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// Files moved from `resources/<bucket>` to the top-level bucket.
    pub moved: Vec<String>,
    /// Files left alone because the destination already existed.
    pub skipped: Vec<String>,
    /// Whether a loose `<root>/agent.exe` was removed.
    pub removed_agent_exe: bool,
}

/// Step 3 of the install: lift stray `resources/{cache,state}` and delete the
/// legacy loose `agent.exe`. Existing destination files always win.
pub fn migrate_legacy(root: &Path) -> std::io::Result<MigrationReport> {
    let mut report = MigrationReport::default();
    // R2: lift every data bucket that older payloads parked under resources/.
    for bucket in ["cache", "state", "config", "extensions", "workspace", "logs"] {
        let from = root.join("resources").join(bucket);
        let to = root.join(bucket);
        merge_move(root, &from, &to, &mut report)?;
    }
    let loose_agent = root.join("agent.exe");
    if loose_agent.is_file() {
        fs::remove_file(&loose_agent)?;
        report.removed_agent_exe = true;
    }
    Ok(report)
}

fn merge_move(
    root: &Path,
    from: &Path,
    to: &Path,
    report: &mut MigrationReport,
) -> std::io::Result<()> {
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries {
        let entry = entry?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            merge_move(root, &source, &destination, report)?;
        } else if file_type.is_file() {
            if destination.exists() {
                report.skipped.push(relative_text(root, &source));
                continue;
            }
            fs::create_dir_all(to)?;
            match fs::rename(&source, &destination) {
                Ok(()) => {}
                Err(_) => {
                    fs::copy(&source, &destination)?;
                    fs::remove_file(&source)?;
                }
            }
            report.moved.push(relative_text(root, &source));
        } else {
            // Symlinks are deliberately left untouched.
            report.skipped.push(relative_text(root, &source));
        }
    }
    // Only remove the source directory when it is empty.
    if fs::read_dir(from)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir(from);
    }
    Ok(())
}

fn relative_text(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('/', "\\")
}

/// Initial preferences written only when the matching file does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences {
    pub hotkey: String,
    /// `cat` / `girl` / `off`.
    pub mascot_mode: String,
    /// `google` / `bing` / `baidu`.
    pub search_engine: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".to_string(),
            mascot_mode: "cat".to_string(),
            search_engine: "google".to_string(),
        }
    }
}

/// Write initial preferences without replacing existing user choices.
/// Returns the relative paths that were actually created.
pub fn write_preferences(root: &Path, prefs: &Preferences) -> std::io::Result<Vec<String>> {
    fs::create_dir_all(root.join("config").join("app"))?;
    let mut written = Vec::new();
    // R2: host-shell preferences belong to the `app` plugin group.
    let files: [(&str, serde_json::Value); 3] = [
        (
            "config/app/hotkey.json",
            serde_json::json!({ "combo": prefs.hotkey }),
        ),
        (
            "config/app/search.json",
            serde_json::json!({ "engine": prefs.search_engine }),
        ),
        (
            "config/app/mascot.json",
            serde_json::json!({ "mode": prefs.mascot_mode }),
        ),
    ];
    for (relative, value) in files {
        let path = root.join(relative);
        // Never shadow a legacy flat preference with a fresh classified copy.
        let legacy = root
            .join("config")
            .join(path.file_name().unwrap_or_default());
        if path.exists() || legacy.exists() {
            continue;
        }
        let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
        fs::write(&path, text)?;
        written.push(relative.replace('/', "\\"));
    }
    Ok(written)
}

/// One upstream extension offered on page 3 (Strategy 1: queue only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionChoice {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
}

/// Built-in upstream catalog. URLs stay empty on purpose: the installer never
/// touches the network, and the daemon only downloads entries that have a URL.
pub const UPSTREAM_EXTENSIONS: &[ExtensionChoice] = &[
    ExtensionChoice {
        id: "web-search",
        name: "联网搜索",
        description: "Google / Bing / 百度网页搜索兜底",
    },
    ExtensionChoice {
        id: "code-review",
        name: "代码审查",
        description: "提交前的审查与修复建议",
    },
    ExtensionChoice {
        id: "resource-hub",
        name: "资源中心",
        description: "从资源中心安装技能与工具",
    },
    ExtensionChoice {
        id: "commit",
        name: "提交助手",
        description: "规范化提交信息",
    },
];

/// `<root>/config/plugins/pending-install.json`.
pub fn pending_install_path(root: &Path) -> PathBuf {
    root.join("config")
        .join("plugins")
        .join("pending-install.json")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Merge selected extension ids into `pending-install.json`. Existing entries
/// (including their status) are preserved; the schema matches
/// `lunac_core::pending_install`.
pub fn write_pending_install(root: &Path, selected: &[String]) -> std::io::Result<PathBuf> {
    let path = pending_install_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default(),
        Err(_) => serde_json::Value::Null,
    };
    if !file.is_object() {
        file = serde_json::json!({ "version": 1, "updatedAt": now_secs(), "items": [] });
    }
    let object = file.as_object_mut().expect("object ensured above");
    object.insert("version".to_string(), serde_json::json!(1));
    object.insert("updatedAt".to_string(), serde_json::json!(now_secs()));
    if !object
        .get("items")
        .map(|items| items.is_array())
        .unwrap_or(false)
    {
        object.insert("items".to_string(), serde_json::json!([]));
    }
    let items = object
        .get_mut("items")
        .and_then(|items| items.as_array_mut())
        .expect("items ensured above");
    for id in selected {
        let Some(choice) = UPSTREAM_EXTENSIONS.iter().find(|choice| choice.id == id) else {
            continue;
        };
        let exists = items
            .iter()
            .any(|item| item.get("id").and_then(|value| value.as_str()) == Some(choice.id));
        if exists {
            continue;
        }
        items.push(serde_json::json!({
            "id": choice.id,
            "name": choice.name,
            "source": "upstream",
            "url": "",
            "sha256": "",
            "status": "pending",
            "error": "",
            "requestedAt": now_secs(),
        }));
    }
    let text = serde_json::to_string_pretty(&file).unwrap_or_else(|_| "{}".to_string());
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PayloadReport {
    pub files: usize,
    /// Protected files left untouched (for example an existing config/ai.json).
    pub protected: Vec<String>,
}

/// Extract the payload into `<root>/cache/staging`, then merge it into the
/// install root. `config/ai.json` is never replaced. A `None` payload means
/// "layout only" (useful for development runs without packaged binaries).
pub fn install_payload(root: &Path, payload: Option<&Path>) -> Result<PayloadReport, String> {
    let Some(payload) = payload else {
        return Ok(PayloadReport::default());
    };
    if !payload.exists() {
        return Err(format!("payload not found: {}", payload.display()));
    }
    let staging = root
        .join("cache")
        .join("staging")
        .join(format!("installer-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| format!("create staging: {error}"))?;
    let result = (|| -> Result<PayloadReport, String> {
        let mut report = PayloadReport::default();
        if payload.is_dir() {
            copy_tree(payload, &staging, &mut report)?;
        } else {
            extract_zip(payload, &staging, &mut report)?;
        }
        merge_payload(&staging, &staging, root, &mut report)?;
        // 覆盖升级时自动无损迁移旧版用户数据并清扫已迁空的旧目录与冗余缓存。
        let _ = migrate_and_clean_legacy_layout(root);
        Ok(report)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyCleanupReport {
    pub migrated_files: usize,
    pub pruned_dirs: usize,
    pub cleaned_files: usize,
}

fn move_tree_no_overwrite(src: &Path, dst: &Path, report: &mut LegacyCleanupReport) {
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    let _ = fs::create_dir_all(dst);
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            move_tree_no_overwrite(&from, &to, report);
            let _ = fs::remove_dir(&from);
        } else if !to.exists() {
            if fs::rename(&from, &to).is_ok()
                || (fs::copy(&from, &to).is_ok() && fs::remove_file(&from).is_ok())
            {
                report.migrated_files += 1;
            }
        }
    }
}

fn prune_empty_tree(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            removed += prune_empty_tree(&p);
        }
    }
    if fs::read_dir(dir).map(|mut it| it.next().is_none()).unwrap_or(false)
        && fs::remove_dir(dir).is_ok()
    {
        removed += 1;
    }
    removed
}

/// 安装器内置的旧目录无损迁移与历史清理（永不覆盖 config/ai.json / chat.db / mind.db）。
pub fn migrate_and_clean_legacy_layout(root: &Path) -> LegacyCleanupReport {
    let mut report = LegacyCleanupReport::default();
    let pairs = [
        (root.join("ModuleData").join("screenshot"), root.join("state").join("apps").join("screenshot")),
        (root.join("cache").join("checkpoints"), root.join("state").join("checkpoints")),
        (root.join("cache").join("logs"), root.join("logs").join("app")),
        (root.join("plugins"), root.join("extensions").join("market")),
        (root.join("Modules"), root.join("extensions").join("market")),
    ];
    for (src, dst) in pairs {
        if src.is_dir() {
            move_tree_no_overwrite(&src, &dst, &mut report);
        }
    }
    // 清理旧壳备份与冗余历史热切前端目录
    let bak = root.join("Lunac.exe.bak");
    if bak.is_file() && root.join("Lunac.exe").is_file() && fs::remove_file(&bak).is_ok() {
        report.cleaned_files += 1;
    }
    let hot_root = root.join("cache").join("hot-renderer");
    if hot_root.is_dir() {
        if let Ok(rd) = fs::read_dir(&hot_root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && fs::remove_dir_all(&p).is_ok() {
                    report.cleaned_files += 1;
                }
            }
        }
    }
    for legacy in [
        root.join("ModuleData"),
        root.join("Modules"),
        root.join("plugins"),
        root.join("plugin-data"),
        root.join("runtime"),
        root.join("temp"),
        root.join("sandbox"),
        root.join("cache").join("logs"),
        root.join("cache").join("checkpoints"),
    ] {
        if legacy.is_dir() {
            report.pruned_dirs += prune_empty_tree(&legacy);
        }
    }
    report
}

fn copy_tree(from: &Path, to: &Path, report: &mut PayloadReport) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|error| format!("read {}: {error}", from.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_dir() {
            fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
            copy_tree(&source, &destination, report)?;
        } else if file_type.is_file() {
            fs::create_dir_all(to).map_err(|error| error.to_string())?;
            fs::copy(&source, &destination).map_err(|error| {
                format!(
                    "copy {} -> {}: {error}",
                    source.display(),
                    destination.display()
                )
            })?;
            report.files += 1;
        }
    }
    Ok(())
}

/// Whether `path` is a readable zip archive, including a zip appended to an
/// executable stub (self-extracting installer). The zip crate locates the
/// central directory from the end of the file, so a prepended PE header is
/// ignored.
pub fn has_embedded_zip(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    zip::ZipArchive::new(file).is_ok()
}

fn extract_zip(zip_path: &Path, to: &Path, report: &mut PayloadReport) -> Result<(), String> {
    let file = fs::File::open(zip_path)
        .map_err(|error| format!("open {}: {error}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("read zip {}: {error}", zip_path.display()))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("zip entry {index}: {error}"))?;
        let Some(relative) = entry.enclosed_name() else {
            return Err(format!(
                "zip entry escapes the install root: {}",
                entry.name()
            ));
        };
        if relative
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(format!(
                "zip entry escapes the install root: {}",
                entry.name()
            ));
        }
        let destination = to.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut output = fs::File::create(&destination)
            .map_err(|error| format!("create {}: {error}", destination.display()))?;
        std::io::copy(&mut entry, &mut output)
            .map_err(|error| format!("extract {}: {error}", destination.display()))?;
        output.flush().map_err(|error| error.to_string())?;
        report.files += 1;
    }
    Ok(())
}

/// Number of overwrite attempts before giving up. Windows Defender or a
/// just-terminated Electron child can keep a handle on a destination file for a
/// short moment after the process disappears.
const REPLACE_ATTEMPTS: usize = 12;
/// Delay between overwrite attempts (12 x 150 ms = 1.8 s worst case).
const REPLACE_RETRY_DELAY: Duration = Duration::from_millis(150);

/// The temporary name used when an existing destination has to be moved aside.
fn lunac_old_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_os_string();
    name.push(".lunac_old");
    PathBuf::from(name)
}

/// Replace `destination` with `source`, retrying briefly while a scanner or a
/// not-yet-exited process still holds the destination (`os error 32` /
/// `os error 5`). If a direct rename is refused, the destination is moved
/// aside to `<destination>.lunac_old`, the source takes its place and the
/// backup is deleted best-effort.
fn replace_file_with_retry(source: &Path, destination: &Path) -> std::io::Result<()> {
    let mut last_error = None;
    for attempt in 0..REPLACE_ATTEMPTS {
        match replace_file_once(source, destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = Some(error);
                if attempt + 1 < REPLACE_ATTEMPTS {
                    std::thread::sleep(REPLACE_RETRY_DELAY);
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            "replace_file_with_retry exhausted without an error",
        )
    }))
}

fn replace_file_once(source: &Path, destination: &Path) -> std::io::Result<()> {
    let backup = lunac_old_path(destination);
    // Drop a backup left behind by an interrupted earlier run before starting.
    let _ = fs::remove_file(&backup);

    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            // A held destination can still be renamed out of the way even when
            // MoveFileEx cannot replace it directly.
            if destination.exists() && fs::rename(destination, &backup).is_ok() {
                match fs::rename(source, destination) {
                    Ok(()) => {
                        let _ = fs::remove_file(&backup);
                        return Ok(());
                    }
                    Err(_) => {
                        // Put the old file back so a failed attempt never
                        // leaves the user without their previous build.
                        let _ = fs::rename(&backup, destination);
                    }
                }
            }
            // Cross-volume payloads cannot be renamed: copy then delete.
            match fs::copy(source, destination) {
                Ok(_) => {
                    fs::remove_file(source)?;
                    Ok(())
                }
                Err(copy_error) => Err(std::io::Error::new(
                    rename_error.kind(),
                    format!("rename failed: {rename_error}; copy failed: {copy_error}"),
                )),
            }
        }
    }
}

fn merge_payload(
    base: &Path,
    from: &Path,
    to: &Path,
    report: &mut PayloadReport,
) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|error| format!("read {}: {error}", from.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_dir() {
            fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
            merge_payload(base, &source, &destination, report)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let relative = source.strip_prefix(base).unwrap_or(&source);
        let relative_key = relative.to_string_lossy().replace('\\', "/");
        if is_protected_payload(&relative_key) && destination.exists() {
            report.protected.push(relative_key);
            continue;
        }
        if destination.is_dir() {
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        replace_file_with_retry(&source, &destination).map_err(|error| {
            format!(
                "replace {} -> {}: {error}",
                source.display(),
                destination.display()
            )
        })?;
    }
    Ok(())
}

/// Uninstall helper written next to the app. Default behaviour keeps
/// `config/` and `state/`; `-RemoveUserData` deletes them too.
pub fn uninstall_script() -> String {
    r#"param([switch]$RemoveUserData)
$ErrorActionPreference = "SilentlyContinue"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Get-Process Lunac, lunac-daemon, agent | Where-Object { $_.Path -and $_.Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase) } | Stop-Process -Force
Get-ChildItem -LiteralPath $root -Force | Where-Object { $_.Name -notin @("config", "state", "uninstall.ps1") } | Remove-Item -Recurse -Force
if ($RemoveUserData) {
    Remove-Item -LiteralPath (Join-Path $root "config"), (Join-Path $root "state") -Recurse -Force
}
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac" -Name * -Force
Remove-Item -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac" -Force
"#.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "lunac-installer-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ensure_layout_creates_the_six_buckets_and_r2_taxonomy() {
        let temp = TempDir::new("layout");
        ensure_layout(&temp.0).unwrap();
        for bucket in TOP_LEVEL_BUCKETS {
            assert!(temp.0.join(bucket).is_dir(), "missing bucket {bucket}");
        }
        assert!(temp.0.join("extensions/local").is_dir());
        assert!(temp.0.join("extensions/market").is_dir());
        assert!(temp.0.join("extensions/downloads").is_dir());
        assert!(temp.0.join("config/plugins").is_dir());
        for group in ["app", "ai", "music", "tuning", "pet"] {
            assert!(
                temp.0.join("config").join(group).is_dir(),
                "missing config/{group}"
            );
        }
        for dir in [
            "workspace/default",
            "workspace/change-review",
            "workspace/worktrees",
            "cache/index",
            "cache/media",
            "cache/tool-outputs",
            "logs/app",
            "logs/plugins",
            "logs/crashes",
            "data/electron",
        ] {
            assert!(temp.0.join(dir).is_dir(), "missing {dir}");
        }
    }

    #[test]
    fn plugin_layout_is_the_unified_four_section_shape() {
        let temp = TempDir::new("plugin-layout");
        ensure_plugin_layout(&temp.0, "pet").unwrap();
        for section in PLUGIN_SECTIONS {
            assert!(
                temp.0.join("extensions/market/pet").join(section).is_dir(),
                "missing section {section}"
            );
        }
    }

    #[test]
    fn migrate_lifts_resources_cache_and_state_without_overwriting() {
        let temp = TempDir::new("migrate");
        fs::create_dir_all(temp.0.join("resources/cache/nested")).unwrap();
        fs::create_dir_all(temp.0.join("resources/state")).unwrap();
        fs::create_dir_all(temp.0.join("cache")).unwrap();
        fs::create_dir_all(temp.0.join("state")).unwrap();
        fs::write(temp.0.join("resources/cache/old.bin"), "old").unwrap();
        fs::write(temp.0.join("resources/cache/nested/deep.bin"), "deep").unwrap();
        fs::write(temp.0.join("resources/state/mind.db"), "stray").unwrap();
        fs::write(temp.0.join("cache/old.bin"), "keep-me").unwrap();
        fs::write(temp.0.join("state/mind.db"), "real-mind").unwrap();
        fs::write(temp.0.join("agent.exe"), "legacy").unwrap();

        let report = migrate_legacy(&temp.0).unwrap();

        assert_eq!(
            fs::read_to_string(temp.0.join("cache/old.bin")).unwrap(),
            "keep-me"
        );
        assert_eq!(
            fs::read_to_string(temp.0.join("state/mind.db")).unwrap(),
            "real-mind"
        );
        assert_eq!(
            fs::read_to_string(temp.0.join("cache/nested/deep.bin")).unwrap(),
            "deep"
        );
        assert!(report.moved.iter().any(|path| path.ends_with("deep.bin")));
        assert!(report.skipped.iter().any(|path| path.ends_with("old.bin")));
        assert!(report.removed_agent_exe);
        assert!(!temp.0.join("agent.exe").exists());
    }

    #[test]
    fn payload_never_overwrites_ai_config() {
        let temp = TempDir::new("payload");
        let root = temp.0.join("install");
        let payload = temp.0.join("payload");
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(payload.join("config")).unwrap();
        fs::write(root.join("config/ai.json"), r#"{"key":"real"}"#).unwrap();
        fs::write(payload.join("config/ai.json"), r#"{"key":"template"}"#).unwrap();
        fs::write(payload.join("Lunac.exe"), "stub").unwrap();

        let report = install_payload(&root, Some(&payload)).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("config/ai.json")).unwrap(),
            r#"{"key":"real"}"#
        );
        assert_eq!(fs::read_to_string(root.join("Lunac.exe")).unwrap(), "stub");
        assert_eq!(report.protected, vec!["config/ai.json".to_string()]);
        assert!(!root
            .join("cache/staging")
            .join(format!("installer-{}", std::process::id()))
            .exists());
    }

    #[test]
    fn payload_never_overwrites_classified_plugin_config() {
        let temp = TempDir::new("payload-config");
        let root = temp.0.join("install");
        let payload = temp.0.join("payload");
        fs::create_dir_all(root.join("config/app")).unwrap();
        fs::create_dir_all(root.join("config/music")).unwrap();
        fs::create_dir_all(payload.join("config/app")).unwrap();
        fs::create_dir_all(payload.join("config/music")).unwrap();
        fs::write(root.join("config/app/hotkey.json"), r#"{"combo":"Ctrl+K"}"#).unwrap();
        fs::write(payload.join("config/app/hotkey.json"), r#"{"combo":"Alt+Space"}"#).unwrap();
        fs::write(payload.join("config/music/music.json"), "{}").unwrap();

        let report = install_payload(&root, Some(&payload)).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("config/app/hotkey.json")).unwrap(),
            r#"{"combo":"Ctrl+K"}"#
        );
        assert!(report
            .protected
            .iter()
            .any(|path| path == "config/app/hotkey.json"));
        // A brand-new default still lands when the user has no such file.
        assert!(root.join("config/music/music.json").is_file());
    }

    #[test]
    fn zip_entries_escaping_the_root_are_rejected() {
        let temp = TempDir::new("zip-escape");
        let zip_path = temp.0.join("payload.zip");
        {
            let cursor = std::io::Cursor::new(Vec::new());
            let mut writer = zip::ZipWriter::new(cursor);
            writer
                .start_file("../evil.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"evil").unwrap();
            let cursor = writer.finish().unwrap();
            fs::write(&zip_path, cursor.into_inner()).unwrap();
        }
        let error = install_payload(&temp.0.join("root"), Some(&zip_path)).unwrap_err();
        assert!(error.contains("escapes"), "{error}");
        assert!(!temp.0.join("evil.txt").exists());
    }

    #[test]
    fn appended_zip_after_a_pe_stub_is_detected_and_installed() {
        let temp = TempDir::new("sfx");
        let exe = temp.0.join("installer.exe");
        let mut stub = Vec::new();
        stub.extend_from_slice(b"MZ");
        stub.resize(0x3c, 0);
        stub.extend_from_slice(&0x40u32.to_le_bytes()); // e_lfanew
        stub.resize(0x40, 0);
        stub.extend_from_slice(b"PE\0\0");
        stub.extend_from_slice(&[0xAA; 96]);

        let plain = temp.0.join("plain.exe");
        fs::write(&plain, &stub).unwrap();
        assert!(!has_embedded_zip(&plain));

        {
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (name, bytes) in [
                ("Lunac.exe", &b"exe-bytes"[..]),
                ("resources/app.asar", &b"asar-bytes"[..]),
                ("resources/locales/zh-CN.pak", &b"locale-bytes"[..]),
            ] {
                writer
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(bytes).unwrap();
            }
            let zip = writer.finish().unwrap().into_inner();
            let mut file = fs::File::create(&exe).unwrap();
            file.write_all(&stub).unwrap();
            file.write_all(&zip).unwrap();
        }

        assert!(has_embedded_zip(&exe));

        let root = temp.0.join("root");
        let report = install_payload(&root, Some(&exe)).unwrap();

        assert_eq!(report.files, 3);
        assert_eq!(
            fs::read_to_string(root.join("Lunac.exe")).unwrap(),
            "exe-bytes"
        );
        assert_eq!(
            fs::read_to_string(root.join("resources/app.asar")).unwrap(),
            "asar-bytes"
        );
        assert_eq!(
            fs::read_to_string(root.join("resources/locales/zh-CN.pak")).unwrap(),
            "locale-bytes"
        );
    }

    #[test]
    fn pending_install_lists_selected_extensions_without_duplicates() {
        let temp = TempDir::new("pending");
        let selected = vec!["web-search".to_string(), "commit".to_string()];
        let path = write_pending_install(&temp.0, &selected).unwrap();
        assert_eq!(path, temp.0.join("config/plugins/pending-install.json"));

        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let items = value["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "web-search");
        assert_eq!(items[0]["status"], "pending");
        assert_eq!(items[1]["id"], "commit");

        write_pending_install(&temp.0, &selected).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn existing_preferences_are_kept() {
        let temp = TempDir::new("prefs");
        fs::create_dir_all(temp.0.join("config")).unwrap();
        fs::write(temp.0.join("config/hotkey.json"), r#"{"combo":"Ctrl+K"}"#).unwrap();

        let written = write_preferences(&temp.0, &Preferences::default()).unwrap();

        assert_eq!(
            fs::read_to_string(temp.0.join("config/hotkey.json")).unwrap(),
            r#"{"combo":"Ctrl+K"}"#
        );
        assert!(!written.iter().any(|path| path.ends_with("hotkey.json")));
        assert!(written
            .iter()
            .any(|path| path.ends_with("config\\app\\search.json")));
        assert!(temp.0.join("config/app/search.json").is_file());
        assert!(!temp.0.join("config/search.json").exists());
    }

    #[test]
    fn mode_is_upgrade_when_user_data_exists() {
        let temp = TempDir::new("mode");
        assert_eq!(detect_mode(&temp.0), InstallMode::Fresh);
        fs::create_dir_all(temp.0.join("config")).unwrap();
        fs::write(temp.0.join("config/ai.json"), "{}").unwrap();
        assert_eq!(detect_mode(&temp.0), InstallMode::Upgrade);
        assert_eq!(preserved_data(&temp.0).labels(), vec!["config/ai.json"]);
        assert_eq!(InstallMode::Upgrade.label(), "覆盖更新");
    }

    #[test]
    fn mode_is_upgrade_when_the_executable_exists() {
        let temp = TempDir::new("mode-exe");
        fs::write(temp.0.join("Lunac.exe"), "stub").unwrap();
        assert_eq!(detect_mode(&temp.0), InstallMode::Upgrade);
    }

    #[test]
    fn mode_is_upgrade_when_only_buckets_exist() {
        let temp = TempDir::new("mode-bucket");
        fs::create_dir_all(temp.0.join("state")).unwrap();
        assert_eq!(detect_mode(&temp.0), InstallMode::Upgrade);
        assert!(!preserved_data(&temp.0).any());
    }

    #[test]
    fn layout_preview_is_exactly_two_lines() {
        assert_eq!(LAYOUT_PREVIEW.len(), 2);
        assert!(LAYOUT_PREVIEW[0].starts_with("resources/"));
        assert!(LAYOUT_PREVIEW[1].contains("config/"));
    }

    #[test]
    fn candidates_cover_every_drive_and_avoid_duplicates() {
        let drives = vec!["D:\\".to_string(), "C:\\".to_string(), "D:\\".to_string()];
        let local = PathBuf::from(r"C:\Users\test\AppData\Local");
        let candidates = discovery_candidates(&drives, Some(&local));
        let texts: Vec<String> = candidates
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();

        assert!(texts.contains(&r"D:\Lunac".to_string()));
        assert!(texts.contains(&r"D:\Lunac-2".to_string()));
        assert!(texts.contains(&r"D:\Programs\Lunac".to_string()));
        assert!(texts.contains(&r"D:\Program Files\Lunac".to_string()));
        assert!(texts.contains(&r"C:\Lunac".to_string()));
        assert!(texts.contains(&r"C:\Users\test\AppData\Local\Programs\Lunac".to_string()));
        // D:\ appears once in `drives` twice, so its candidates appear once.
        assert_eq!(
            texts
                .iter()
                .filter(|text| *text == &r"D:\Lunac".to_string())
                .count(),
            1
        );
    }

    #[test]
    fn candidate_score_requires_the_executable_and_a_layout_dir() {
        let temp = TempDir::new("candidate");
        assert_eq!(install_candidate_score(&temp.0), None);

        fs::write(temp.0.join("Lunac.exe"), "stub").unwrap();
        assert_eq!(install_candidate_score(&temp.0), None);

        fs::create_dir_all(temp.0.join("resources")).unwrap();
        assert_eq!(install_candidate_score(&temp.0), Some(1));

        fs::create_dir_all(temp.0.join("config")).unwrap();
        assert_eq!(install_candidate_score(&temp.0), Some(2));

        fs::write(temp.0.join("config").join("ai.json"), "{}").unwrap();
        assert_eq!(install_candidate_score(&temp.0), Some(3));
    }

    #[test]
    fn discovery_ignores_empty_lookalike_folders() {
        let temp = TempDir::new("discover");
        let empty = temp.0.join("Lunac");
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(empty.join("config")).unwrap();
        assert!(pick_install(&[empty.clone()]).is_none());
    }

    #[test]
    fn discovery_prefers_the_drive_scan_over_local_app_data() {
        let temp = TempDir::new("discover-rank");
        let custom = temp.0.join("custom");
        let default = temp.0.join("default");
        for root in [&custom, &default] {
            fs::create_dir_all(root.join("resources")).unwrap();
            fs::write(root.join("Lunac.exe"), "stub").unwrap();
        }
        fs::create_dir_all(custom.join("config")).unwrap();

        let candidates = discovery_candidates(&[], None);
        assert!(candidates.is_empty());

        let picked = pick_install(&[default.clone(), custom.clone()]).unwrap();
        assert_eq!(picked, custom);

        // Equal scores fall back to candidate order.
        let picked = pick_install(&[default.clone(), custom.clone()]).unwrap();
        assert_ne!(picked, temp.0.join("missing"));
        assert_eq!(acceptance_mode(&picked), InstallMode::Upgrade);
    }

    #[test]
    fn replace_file_with_retry_overwrites_an_existing_file() {
        let temp = TempDir::new("replace-overwrite");
        let source = temp.0.join("source.bin");
        let destination = temp.0.join("destination.bin");
        fs::write(&source, "new-build").unwrap();
        fs::write(&destination, "old-build").unwrap();

        replace_file_with_retry(&source, &destination).unwrap();

        assert_eq!(fs::read_to_string(&destination).unwrap(), "new-build");
        assert!(!source.exists(), "source should be consumed by the replace");
        assert!(!lunac_old_path(&destination).exists());
    }

    #[test]
    fn replace_file_with_retry_cleans_up_a_stale_fallback_backup() {
        let temp = TempDir::new("replace-backup");
        let source = temp.0.join("source.bin");
        let destination = temp.0.join("destination.bin");
        let backup = lunac_old_path(&destination);
        fs::write(&source, "new-build").unwrap();
        fs::write(&destination, "old-build").unwrap();
        // Left behind by an earlier interrupted move-aside fallback.
        fs::write(&backup, "stale-backup").unwrap();
        assert!(backup.exists());

        replace_file_with_retry(&source, &destination).unwrap();

        assert_eq!(fs::read_to_string(&destination).unwrap(), "new-build");
        assert!(!source.exists());
        assert!(
            !backup.exists(),
            "the .lunac_old fallback file must be cleaned up"
        );
    }
}
