//! 全局统一下载中心：后端多线程高速下载 + 插件市场 / 外部任务聚合。
//!
//!   · 单一进程内注册表；下载线程只更新自己的条目，列表查询只做拷贝。
//!   · 高速下载先 `HEAD` 探测 `Accept-Ranges: bytes`，支持就以 8 条并发
//!     `Range` 分片写同一份 `.part`；不支持自动降级单流（实现见
//!     `download_hub_engine.rs`）。
//!   · 网络客户端不调用 `no_proxy()`，自动继承系统 / 环境代理；仅本机回环
//!     地址绕开代理（与仓库内其它回环探测同一纪律）。
//!   · `plugin_market` 的安装进度在列表查询时实时映射为 `source = "market"`。

#[path = "download_hub_engine.rs"]
mod engine;
#[cfg(test)]
#[path = "download_hub_tests.rs"]
mod tests;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::json;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEntry {
    pub id: String,
    pub filename: String,
    pub url: String,
    pub save_path: String,
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub speed_bytes_per_sec: u64,
    pub state: String,
    pub source: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct Stored {
    entry: DownloadEntry,
    cancel: Option<Arc<AtomicBool>>,
    pause: Option<Arc<AtomicBool>>,
}

#[derive(Default)]
struct Hub {
    entries: HashMap<String, Stored>,
}

fn hub() -> &'static Mutex<Hub> {
    static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(Hub::default()))
}

fn lock_hub() -> std::sync::MutexGuard<'static, Hub> {
    hub().lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn next_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn normalize_source(source: &str) -> &'static str {
    match source.trim().to_ascii_lowercase().as_str() {
        "browser" => "browser",
        "pet" => "pet",
        "market" => "market",
        _ => "agent",
    }
}

fn normalize_state(state: &str) -> &'static str {
    match state.trim().to_ascii_lowercase().as_str() {
        "paused" => "paused",
        "completed" => "completed",
        "failed" => "failed",
        "cancelled" | "canceled" => "cancelled",
        _ => "downloading",
    }
}

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        "download.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

fn filename_from_url(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            parsed
                .path_segments()
                .and_then(|mut segments| segments.next_back().map(str::to_string))
        })
        .filter(|name| !name.trim().is_empty())
        .map(|name| sanitize_filename(&name))
        .unwrap_or_else(|| "download.bin".to_string())
}

fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(filename);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(filename);
    let ext = path.extension().and_then(|s| s.to_str());
    for index in 1..10_000 {
        let name = match ext {
            Some(ext) => format!("{stem} ({index}).{ext}"),
            None => format!("{stem} ({index})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}-{}.bin", now_ms()))
}

pub(super) fn update_entry(id: &str, mutate: impl FnOnce(&mut DownloadEntry)) {
    let mut guard = lock_hub();
    if let Some(stored) = guard.entries.get_mut(id) {
        mutate(&mut stored.entry);
        stored.entry.updated_at = now_ms();
    }
}

pub(super) fn set_progress(id: &str, received: u64, total: u64, speed: u64) {
    update_entry(id, |entry| {
        entry.received_bytes = received;
        if total > 0 {
            entry.total_bytes = total;
        }
        entry.speed_bytes_per_sec = speed;
    });
}

pub(super) fn current_speed(id: &str) -> u64 {
    lock_hub()
        .entries
        .get(id)
        .map(|s| s.entry.speed_bytes_per_sec)
        .unwrap_or(0)
}

fn current_progress(id: &str) -> (u64, u64) {
    let guard = lock_hub();
    guard
        .entries
        .get(id)
        .map(|s| (s.entry.received_bytes, s.entry.total_bytes))
        .unwrap_or((0, 0))
}

fn finish_entry(id: &str, state: &str, received: u64, total: u64, error: Option<String>) {
    update_entry(id, |entry| {
        entry.state = state.to_string();
        entry.received_bytes = received;
        if total > 0 {
            entry.total_bytes = total;
        }
        entry.speed_bytes_per_sec = 0;
        entry.error = error;
    });
    if let Some(stored) = lock_hub().entries.get_mut(id) {
        stored.cancel = None;
    }
}

/// 聚合全部下载：后端高速下载 + 外部上报任务 + 正在进行的插件市场安装。
pub fn list_entries(_root: &Path) -> Vec<DownloadEntry> {
    let mut entries: Vec<DownloadEntry> = {
        let guard = lock_hub();
        guard.entries.values().map(|s| s.entry.clone()).collect()
    };
    let market = crate::plugin_market::install_state();
    if market.active {
        let base = filename_from_url(&market.url);
        let filename = if market.id.trim().is_empty() {
            base
        } else if base == "download.bin" {
            format!("{}.zip", market.id.trim())
        } else {
            base
        };
        let now = now_ms();
        entries.push(DownloadEntry {
            id: "market-install".to_string(),
            filename,
            url: market.url.clone(),
            save_path: String::new(),
            received_bytes: market.downloaded,
            total_bytes: market.total,
            speed_bytes_per_sec: 0,
            state: if market.paused { "paused" } else { "downloading" }.to_string(),
            source: "market".to_string(),
            created_at: now,
            updated_at: now,
            error: None,
        });
    }
    let rank = |state: &str| match state {
        "downloading" => 0u8,
        "paused" => 1,
        _ => 2,
    };
    entries.sort_by(|a, b| {
        rank(&a.state)
            .cmp(&rank(&b.state))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    entries
}

pub fn list_json(root: &Path) -> String {
    let entries = list_entries(root);
    json!({ "ok": true, "downloads": entries }).to_string()
}

/// 外部模块（Agent / 桌宠 / 插件）上报一条下载进度；同 id 覆盖更新。
#[allow(clippy::too_many_arguments)]
pub fn report_external(
    source: &str,
    id: &str,
    filename: &str,
    url: &str,
    received_bytes: u64,
    total_bytes: u64,
    state: &str,
    error: Option<&str>,
) -> DownloadEntry {
    let source = normalize_source(source);
    let state = normalize_state(state);
    let id = if id.trim().is_empty() {
        format!("{source}-{}-{}", now_ms(), next_seq())
    } else {
        id.trim().to_string()
    };
    let name = if filename.trim().is_empty() {
        filename_from_url(url)
    } else {
        sanitize_filename(filename)
    };
    let now = now_ms();
    let mut guard = lock_hub();
    let stored = guard.entries.entry(id.clone()).or_insert_with(|| Stored {
        entry: DownloadEntry {
            id: id.clone(),
            filename: name.clone(),
            url: url.to_string(),
            save_path: String::new(),
            received_bytes: 0,
            total_bytes: 0,
            speed_bytes_per_sec: 0,
            state: "downloading".to_string(),
            source: source.to_string(),
            created_at: now,
            updated_at: now,
            error: None,
        },
        cancel: None,
        pause: None,
    });
    stored.entry.filename = name;
    stored.entry.url = url.to_string();
    stored.entry.received_bytes = received_bytes;
    stored.entry.total_bytes = total_bytes;
    stored.entry.speed_bytes_per_sec = 0;
    stored.entry.state = state.to_string();
    stored.entry.source = source.to_string();
    stored.entry.error = error.map(str::to_string);
    stored.entry.updated_at = now;
    stored.entry.clone()
}

/// 启动一个 8 线程 Range 并发下载（不支持 Range 时自动单流）。
pub fn start_download(
    root: &Path,
    url: &str,
    filename: Option<&str>,
    save_dir: Option<&str>,
    source: &str,
) -> Result<String, String> {
    let url = url.trim();
    let parsed = url::Url::parse(url).map_err(|_| "下载地址格式不正确".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("只支持 http / https 下载地址".to_string());
    }
    let dir = match save_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => root.join("downloads"),
    };
    fs::create_dir_all(&dir).map_err(|e| format!("创建下载目录失败：{e}"))?;
    let name = filename
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(sanitize_filename)
        .unwrap_or_else(|| filename_from_url(url));
    let save_path = unique_path(&dir, &name);
    let part_path = PathBuf::from(format!("{}.part", save_path.display()));
    let id = format!("dl-{}-{}", now_ms(), next_seq());
    let cancel = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(AtomicBool::new(false));
    let now = now_ms();
    {
        let mut guard = lock_hub();
        guard.entries.insert(
            id.clone(),
            Stored {
                entry: DownloadEntry {
                    id: id.clone(),
                    filename: name,
                    url: url.to_string(),
                    save_path: save_path.to_string_lossy().to_string(),
                    received_bytes: 0,
                    total_bytes: 0,
                    speed_bytes_per_sec: 0,
                    state: "downloading".to_string(),
                    source: normalize_source(source).to_string(),
                    created_at: now,
                    updated_at: now,
                    error: None,
                },
                cancel: Some(Arc::clone(&cancel)),
                pause: Some(Arc::clone(&pause)),
            },
        );
    }
    let worker_id = id.clone();
    let worker_url = url.to_string();
    let worker_source = normalize_source(source).to_string();
    thread::spawn(move || {
        let result = engine::run_download(
            &worker_id,
            &worker_url,
            &part_path,
            &save_path,
            &cancel,
            &pause,
        );
        let (received, total) = current_progress(&worker_id);
        let cancelled = matches!(&result, Err(message) if message == engine::CANCEL_MARK);
        if cancel.load(Ordering::SeqCst) || cancelled {
            let _ = fs::remove_file(&part_path);
            finish_entry(&worker_id, "cancelled", received, total, None);
        } else if let Err(message) = result {
            let _ = fs::remove_file(&part_path);
            finish_entry(&worker_id, "failed", received, total, Some(message));
        } else {
            finish_entry(&worker_id, "completed", received, total, None);
            // 桌宠语音引擎的模型包 / 运行库包：下载完立刻自动解压，
            // 不需要用户再去目录里手动解压一遍。
            auto_extract_pet_archive(&worker_source, &save_path);
        }
    });
    Ok(id)
}

/// 下载完成后自动解压：`source == "pet"` 的 `.zip` / `.tar.bz2` / `.tbz2` / `.tbz`
/// 直接落回它所在的目录（ZipVoice 的运行库和模型包都是 `.tar.bz2`）。
///
/// 已有解压任务在跑时 [`crate::pet_voice::start_extract`] 会报错，这里静默忽略，
/// 不阻塞下载中心。
fn auto_extract_pet_archive(source: &str, save_path: &Path) {
    if source != "pet" {
        return;
    }
    let lower = save_path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let is_archive = lower.ends_with(".zip")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".tbz2")
        || lower.ends_with(".tbz");
    if !is_archive {
        return;
    }
    let Some(dir) = save_path.parent() else {
        return;
    };
    let _ = crate::pet_voice::start_extract(save_path, dir);
}

/// 暂停某个来源（如 `pet` 桌宠语音引擎）的全部进行中下载。
fn set_source_paused(source: &str, paused: bool) -> usize {
    let source = normalize_source(source);
    let mut guard = lock_hub();
    let mut changed = 0usize;
    for stored in guard.entries.values_mut() {
        if stored.entry.source != source {
            continue;
        }
        if !matches!(stored.entry.state.as_str(), "downloading" | "paused") {
            continue;
        }
        let Some(pause) = &stored.pause else {
            continue;
        };
        pause.store(paused, Ordering::SeqCst);
        stored.entry.state = if paused { "paused" } else { "downloading" }.to_string();
        stored.entry.speed_bytes_per_sec = 0;
        stored.entry.updated_at = now_ms();
        changed += 1;
    }
    changed
}

/// 暂停桌宠语音引擎（`source = "pet"`）下载任务；返回命中的任务数。
pub fn pause_download() -> usize {
    set_source_paused("pet", true)
}

/// 继续桌宠语音引擎（`source = "pet"`）下载任务；返回命中的任务数。
pub fn resume_download() -> usize {
    set_source_paused("pet", false)
}

/// 对一条下载执行动作：`pause` / `resume` / `cancel` / `remove` / `clear_completed`。
pub fn action(id: &str, action: &str) -> Result<(), String> {
    match action.trim() {
        "pause" | "resume" => {
            let paused = action.trim() == "pause";
            if id == "market-install" {
                crate::plugin_market::set_install_paused(paused);
                return Ok(());
            }
            let mut guard = lock_hub();
            let Some(stored) = guard.entries.get_mut(id) else {
                return Err("下载任务不存在".to_string());
            };
            if !matches!(stored.entry.state.as_str(), "downloading" | "paused") {
                return Ok(());
            }
            if let Some(pause) = &stored.pause {
                pause.store(paused, Ordering::SeqCst);
            }
            stored.entry.state = if paused { "paused" } else { "downloading" }.to_string();
            stored.entry.speed_bytes_per_sec = 0;
            stored.entry.updated_at = now_ms();
            Ok(())
        }
        "cancel" => {
            if id == "market-install" {
                crate::plugin_market::cancel_dependency_install();
                return Ok(());
            }
            let mut guard = lock_hub();
            let Some(stored) = guard.entries.get_mut(id) else {
                return Err("下载任务不存在".to_string());
            };
            if let Some(cancel) = &stored.cancel {
                cancel.store(true, Ordering::SeqCst);
            }
            stored.entry.state = "cancelled".to_string();
            stored.entry.speed_bytes_per_sec = 0;
            stored.entry.updated_at = now_ms();
            Ok(())
        }
        "remove" => {
            if id == "market-install" {
                return Ok(());
            }
            let mut guard = lock_hub();
            if let Some(stored) = guard.entries.remove(id) {
                if let Some(cancel) = stored.cancel {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            Ok(())
        }
        "clear_completed" => {
            let mut guard = lock_hub();
            guard
                .entries
                .retain(|_, s| matches!(s.entry.state.as_str(), "downloading" | "paused"));
            Ok(())
        }
        other => Err(format!("不支持的下载动作：{other}")),
    }
}
