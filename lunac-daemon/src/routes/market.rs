//! Plugin market and resource hub endpoints (EM-21).
//!
//! Wraps the existing `lunac_core` market implementation: remote index, mirror
//! racing, atomic install / rollback, install progress over `/ws/market`, local
//! uninstall / enable state, registry (index + mirror prefixes) and the
//! Resource Hub source directory.
//!
//! Progress: installs run on the HTTP connection thread and a small monitor
//! thread copies `plugin_market::install_state()` into a daemon snapshot that is
//! pushed to `/ws/market` subscribers. The same snapshot is available over
//! `GET /api/market/installing` for reconnects.

use std::io::Write;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{body_json, Response};
use crate::ws;

fn plugins_root(root: &Path) -> PathBuf {
    lunac_core::plugin_market::plugins_dir(root)
}

/// Some upstream failures are long English stacks (`error sending request for
/// url (…)`, `dns error: …`, `connection refused`). The UI keeps a short,
/// actionable Chinese line instead (forbidden.md §禁用 6 #59 — raw text goes to
/// the log, the panel only says what went wrong and what the user can do).
pub fn friendly_market_error(error: &str) -> String {
    let raw = error.trim();
    if raw.is_empty() {
        return "下载失败，请稍后重试".to_string();
    }
    let lowered = raw.to_ascii_lowercase();
    let network = [
        "error sending request",
        "dns error",
        "failed to lookup address",
        "connection refused",
        "connection reset",
        "connection closed",
        "timed out",
        "timeout",
        "tcp connect",
        "tls handshake",
        "invalid peer certificate",
        "broken pipe",
        "unexpected eof",
        "network is unreachable",
    ];
    if network.iter().any(|needle| lowered.contains(needle)) {
        eprintln!("[lunac-market] 下载失败（网络）：{raw}");
        return "网络请求失败，请检查代理或镜像源后重试".to_string();
    }
    if let Some(code) = http_status_of(raw) {
        eprintln!("[lunac-market] 下载失败（HTTP {code}）：{raw}");
        return match code {
            403 | 404 | 410 => "下载地址已失效（文件不存在或没有访问权限）".to_string(),
            429 => "请求过于频繁（镜像源限流），请稍后重试".to_string(),
            _ if code >= 500 => "下载服务暂时不可用，请稍后重试".to_string(),
            _ => format!("下载失败（服务返回 {code}），请稍后重试"),
        };
    }
    if lowered.contains("sha256") || raw.contains("校验") {
        return "安装包校验失败（文件可能被截断或篡改），请重试".to_string();
    }
    if lowered.contains("utf-8") {
        return "下载内容不是有效的插件索引，请检查索引地址".to_string();
    }
    // 已经是我们自己写好的中文短句就直接用；其余英文长栈收敛成一句兜底。
    if raw.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)) {
        return raw.to_string();
    }
    eprintln!("[lunac-market] 下载失败：{raw}");
    "下载失败，请检查网络、代理或镜像源后重试".to_string()
}

/// Pulls `HTTP 404` out of a lib error string (only for the friendly mapping).
fn http_status_of(raw: &str) -> Option<u16> {
    let rest = raw.split("HTTP ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u16>().ok().filter(|code| *code >= 100)
}

// ── progress snapshot + subscriber bus ──────────────────────────────

/// Current install progress shown by the market window / WS stream.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProgress {
    pub active: bool,
    pub kind: String,
    pub id: String,
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub paused: bool,
    pub resumable: bool,
    pub index: usize,
    pub count: usize,
    pub message: String,
    pub error: String,
}

static PROGRESS: Mutex<Option<MarketProgress>> = Mutex::new(None);
static SUBSCRIBERS: Mutex<Vec<Sender<String>>> = Mutex::new(Vec::new());

/// Snapshot of the last progress update (defaults to inactive).
pub fn progress_snapshot() -> MarketProgress {
    PROGRESS
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or_default()
}

fn update_progress(f: impl FnOnce(&mut MarketProgress)) {
    let mut next = progress_snapshot();
    f(&mut next);
    if let Ok(mut guard) = PROGRESS.lock() {
        *guard = Some(next.clone());
    }
    publish(json!({ "type": "progress", "progress": next }).to_string());
}

/// Register a WS subscriber; the receiver is dropped when the socket closes.
pub fn subscribe() -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut guard) = SUBSCRIBERS.lock() {
        guard.push(tx);
    }
    rx
}

/// Fan out one text frame to every live subscriber (dead senders are pruned).
pub fn publish(text: String) {
    if let Ok(mut guard) = SUBSCRIBERS.lock() {
        guard.retain(|tx| tx.send(text.clone()).is_ok());
    }
}

// ── registry (index + mirrors) ──────────────────────────────────────

fn registry_response(root: &Path) -> Response {
    let config = lunac_core::plugin_market::get_registry_config(root);
    match serde_json::to_value(config) {
        Ok(config) => Response::ok(json!({ "ok": true, "config": config })),
        Err(error) => Response::error("500 Internal Server Error", error.to_string()),
    }
}

fn save_registry(root: &Path, body: &[u8]) -> Response {
    match lunac_core::plugin_market::set_registry_config(
        root,
        &String::from_utf8_lossy(body),
    ) {
        Ok(config) => match serde_json::to_value(config) {
            Ok(config) => Response::ok(json!({ "ok": true, "config": config })),
            Err(error) => Response::error("500 Internal Server Error", error.to_string()),
        },
        Err(error) => Response::error("400 Bad Request", error),
    }
}

// ── resource hub sources ────────────────────────────────────────────

fn resource_sources(root: &Path) -> Response {
    match lunac_core::resource_hub::list_sources(root) {
        Ok(sources) => Response::ok(json!({ "ok": true, "sources": sources })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn install_source(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let force = value.get("force").and_then(Value::as_bool).unwrap_or(false);
    let source = value.get("source").cloned().unwrap_or(value);
    match lunac_core::resource_hub::install_source(root, &source, force) {
        Ok(path) => Response::ok(json!({ "ok": true, "path": path })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

fn delete_source(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("");
    let safe = !id.is_empty()
        && id.len() <= 48
        && !id.starts_with('.')
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-'));
    if !safe {
        return Response::error("400 Bad Request", "来源 id 不合法");
    }
    let path = lunac_core::resource_hub::sources_dir(root).join(format!("{id}.json"));
    if !path.is_file() {
        return Response::error("404 Not Found", format!("来源不存在：{id}"));
    }
    match std::fs::remove_file(&path) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("500 Internal Server Error", error.to_string()),
    }
}

// ── install / uninstall ─────────────────────────────────────────────

fn start_install(root: &Path, body: &[u8]) -> Response {
    #[derive(Deserialize)]
    struct InstallRequest {
        url: String,
        #[serde(default)]
        sha256: String,
        #[serde(default)]
        id: String,
    }
    let request: InstallRequest = match body_json(body).and_then(|value| {
        serde_json::from_value(value).map_err(|error| format!("请求格式不对：{error}"))
    }) {
        Ok(request) => request,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    if request.url.trim().is_empty() {
        return Response::error("400 Bad Request", "url is required");
    }
    if let Err(error) =
        lunac_core::plugin_market::validate_public_https_url(request.url.trim())
    {
        return Response::error("400 Bad Request", error);
    }

    let root = root.to_path_buf();
    let plugins = plugins_root(&root);
    update_progress(|progress| {
        progress.active = true;
        progress.kind = "package".to_string();
        progress.id = request.id.clone();
        progress.phase = "download".to_string();
        progress.message = "正在下载插件包".to_string();
        progress.error.clear();
    });

    let done = Arc::new(AtomicBool::new(false));
    let monitor_done = Arc::clone(&done);
    let monitor_id = request.id.clone();
    let monitor = std::thread::spawn(move || {
        while !monitor_done.load(Ordering::SeqCst) {
            let state = lunac_core::plugin_market::install_state();
            let id = if state.id.is_empty() {
                monitor_id.clone()
            } else {
                state.id.clone()
            };
            update_progress(|progress| {
                progress.kind = if state.kind.is_empty() {
                    "package".to_string()
                } else {
                    state.kind.clone()
                };
                progress.id = id;
                progress.phase = state.phase.clone();
                progress.downloaded = state.downloaded;
                progress.total = state.total;
                progress.paused = state.paused;
                progress.resumable = state.resumable;
                progress.index = state.index;
                progress.count = state.count;
            });
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    let result = lunac_core::plugin_market::install_from_url(
        request.url.trim(),
        request.sha256.trim(),
        &plugins,
    );
    done.store(true, Ordering::SeqCst);
    // 同上：监视线程退出后再写终态，避免它手里那次快照把 `active` 又写回 true。
    let _ = monitor.join();
    match result {
        Ok(id) => {
            update_progress(|progress| {
                progress.active = false;
                progress.phase = "done".to_string();
                progress.id = id.clone();
                progress.message = format!("已安装「{id}」");
                progress.error.clear();
            });
            Response::ok(json!({ "ok": true, "id": id }))
        }
        Err(error) => {
            let friendly = friendly_market_error(&error);
            update_progress(|progress| {
                progress.active = false;
                progress.phase = "error".to_string();
                progress.message.clear();
                progress.error = friendly.clone();
            });
            Response::ok(json!({ "ok": false, "error": friendly }))
        }
    }
}

/// `POST /api/market/install-deps` `{ id }`：给已装插件补装清单里的依赖
/// （桌宠控制台下载 GPT-SoVITS 运行包走这里）。
///
/// 进度全程写进 `MarketProgress`（`GET /api/market/installing` 与 `/ws/market`
/// 读同一份快照），暂停 / 取消走已有的 `POST /api/market/pause` / `cancel`。
fn install_deps(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is required");
    }
    if lunac_core::plugin_market::install_busy() {
        return Response::ok(json!({ "ok": false, "error": "已有安装任务在进行" }));
    }
    let plugins = plugins_root(root);
    // 注意：`install_dependencies_for` 在后台线程里跑到结束；HTTP 立刻回。
    let worker_id = id.clone();
    let worker_plugins = plugins.clone();
    update_progress(|progress| {
        progress.active = true;
        progress.kind = "deps".to_string();
        progress.id = worker_id.clone();
        progress.phase = "deps".to_string();
        progress.downloaded = 0;
        progress.total = 0;
        progress.paused = false;
        progress.error.clear();
        progress.message = "正在准备下载".to_string();
    });
    std::thread::spawn(move || {
        // 这里**不再**先同步拉一次远端索引：网络慢时那一步会把进度卡在
        // 「处理中」好几十秒，第一个字节迟迟不来。依赖地址直接来自插件清单，
        // 镜像前缀从本地 `config/plugins/registry.json` 读（`active_prefixes`），
        // 完全不需要索引在手里。
        //
        // 后台线程自己也盯一份 `install_state()`：`MarketProgress` 的字节数 /
        // 暂停状态 / `index / count` 全靠这条监视线程搬过来，否则圆环只有 0%。
        let deps_done = Arc::new(AtomicBool::new(false));
        let deps_monitor_done = Arc::clone(&deps_done);
        let deps_monitor_id = worker_id.clone();
        let deps_monitor = thread::spawn(move || {
            while !deps_monitor_done.load(Ordering::SeqCst) {
                let state = lunac_core::plugin_market::install_state();
                update_progress(|progress| {
                    progress.kind = "deps".to_string();
                    progress.id = if state.id.is_empty() {
                        deps_monitor_id.clone()
                    } else {
                        state.id.clone()
                    };
                    progress.phase = if state.phase.is_empty() {
                        "deps".to_string()
                    } else {
                        state.phase.clone()
                    };
                    progress.downloaded = state.downloaded;
                    progress.total = state.total;
                    progress.paused = state.paused;
                    progress.resumable = state.resumable;
                    progress.index = state.index;
                    progress.count = state.count;
                });
                thread::sleep(Duration::from_millis(150));
            }
        });
        let result = lunac_core::plugin_market::install_dependencies_for(&worker_id, &worker_plugins);
        deps_done.store(true, Ordering::SeqCst);
        // 等监视线程退出再写终态：否则它手里那次「还在下」的快照会盖掉刚写好的
        // `active = false`，界面上的圆环就永远转下去。
        let _ = deps_monitor.join();
        let state = lunac_core::plugin_market::install_state();
        match result {
            Ok(_) => update_progress(|progress| {
                progress.active = false;
                progress.phase = "done".to_string();
                progress.downloaded = state.downloaded;
                progress.total = state.total;
                progress.message = "下载完成".to_string();
                progress.error.clear();
            }),
            Err(error) => {
                let friendly = friendly_market_error(&error);
                update_progress(|progress| {
                    progress.active = false;
                    progress.phase = "error".to_string();
                    progress.message.clear();
                    progress.error = friendly;
                });
            }
        }
    });
    Response::ok(json!({ "ok": true, "queued": true }))
}

fn uninstall(root: &Path, body: &[u8]) -> Response {    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("");
    match lunac_core::plugin_market::uninstall(id, &plugins_root(root)) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::ok(json!({ "ok": false, "error": error })),
    }
}

fn set_enabled(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("");
    let enabled = value.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    match lunac_core::plugin_market::set_enabled(id, enabled, &plugins_root(root)) {
        Ok(enabled) => Response::ok(json!({ "ok": true, "enabled": enabled })),
        Err(error) => Response::ok(json!({ "ok": false, "error": error })),
    }
}

fn installed(root: &Path) -> Response {
    let items = lunac_core::plugin_market::list_installed(&plugins_root(root));
    match serde_json::to_value(items) {
        Ok(items) => Response::ok(json!({
            "ok": true,
            "dir": plugins_root(root).display().to_string(),
            "entries": items
        })),
        Err(error) => Response::error("500 Internal Server Error", error.to_string()),
    }
}

fn index(root: &Path) -> Response {
    match lunac_core::plugin_market::fetch_index_with_config(root) {
        Ok(entries) => match serde_json::to_value(entries) {
            Ok(entries) => Response::ok(json!({ "ok": true, "entries": entries })),
            Err(error) => Response::error("500 Internal Server Error", error.to_string()),
        },
        Err(error) => Response::ok(json!({ "ok": false, "error": friendly_market_error(&error) })),
    }
}

fn pause(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let paused = value.get("paused").and_then(Value::as_bool).unwrap_or(false);
    lunac_core::plugin_market::set_install_paused(paused);
    update_progress(|progress| progress.paused = paused);
    Response::ok(json!({ "ok": true, "paused": paused }))
}

fn cancel() -> Response {
    lunac_core::plugin_market::cancel_dependency_install();
    update_progress(|progress| {
        progress.paused = false;
        progress.message = "已请求取消".to_string();
    });
    Response::ok(json!({ "ok": true }))
}

// ── Strategy 1 pending upstream extensions ─────────────────────────

/// Snapshot of `config/plugins/pending-install.json` for the Electron shell.
fn pending_installs(root: &Path) -> Response {
    let file = lunac_core::pending_install::load_file(root);
    Response::ok(json!({
        "ok": true,
        "version": file.version,
        "updatedAt": file.updated_at,
        "items": file.items,
    }))
}

/// First-launch background drain. Never blocks startup and never touches the
/// network when nothing queued a URL. Items without a URL stay pending so the
/// UI can surface them.
pub fn kick_pending_installs(root: &Path) {
    let queued: Vec<_> = lunac_core::pending_install::pending(root)
        .into_iter()
        .filter(|item| !item.url.trim().is_empty())
        .collect();
    if queued.is_empty() {
        return;
    }
    let root = root.to_path_buf();
    thread::spawn(move || {
        for item in queued {
            if lunac_core::plugin_market::install_busy() {
                break;
            }
            let plugins = plugins_root(&root);
            let result =
                lunac_core::plugin_market::install_from_url(&item.url, &item.sha256, &plugins);
            match result {
                Ok(id) => {
                    let _ = lunac_core::pending_install::mark(&root, &item.id, "installed", "");
                    publish(json!({ "type": "pending", "id": item.id, "installed": id }).to_string());
                }
                Err(error) => {
                    let _ = lunac_core::pending_install::mark(&root, &item.id, "failed", &error);
                    publish(json!({ "type": "pending", "id": item.id, "error": error }).to_string());
                }
            }
        }
    });
}

// ── dispatch ────────────────────────────────────────────────────────

pub fn dispatch(root: &Path, method: &str, rest: &str, _target: &str, body: &[u8]) -> Response {
    match (method, rest) {
        ("GET", "index") => index(root),
        ("GET", "installed") => installed(root),
        ("POST", "install") => start_install(root, body),
        ("POST", "install-deps") => install_deps(root, body),
        ("POST", "uninstall") => uninstall(root, body),
        ("POST", "enable") => set_enabled(root, body),
        ("GET", "registry") => registry_response(root),
        ("POST", "registry") => save_registry(root, body),
        ("GET", "pending") => pending_installs(root),
        ("GET", "installing") => match serde_json::to_value(progress_snapshot()) {
            Ok(progress) => Response::ok(json!({ "ok": true, "progress": progress })),
            Err(error) => Response::error("500 Internal Server Error", error.to_string()),
        },
        ("POST", "pause") => pause(body),
        ("POST", "cancel") => cancel(),
        ("GET", "resource-hub") => resource_sources(root),
        ("POST", "resource-hub/install") => install_source(root, body),
        ("POST", "resource-hub/delete") => delete_source(root, body),
        _ => Response::error("404 Not Found", "unknown market action"),
    }
}

/// `/ws/market` stream: `hello` snapshot followed by every progress update.
pub fn serve_ws(mut stream: TcpStream, headers: &str) -> std::io::Result<()> {
    let key = ws::header_value(headers, "sec-websocket-key").unwrap_or("");
    stream.write_all(ws::handshake_response(&ws::accept_for(key)).as_bytes())?;
    stream.write_all(&ws::text_frame(
        &json!({ "type": "hello", "progress": progress_snapshot() }).to_string(),
    ))?;
    let receiver = subscribe();
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    loop {
        match ws::read_client_frame(&mut stream) {
            Ok(Some((0x8, _))) => {
                stream.write_all(&ws::close_frame()).ok();
                break;
            }
            Ok(Some((0x9, payload))) => {
                stream.write_all(&ws::pong_frame(&payload))?;
            }
            Ok(Some((0x1, payload))) if payload.as_slice() == b"ping" => {
                stream.write_all(&ws::text_frame(r#"{"type":"pong"}"#))?;
            }
            Ok(None) => break,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
            _ => {}
        }
        while let Ok(text) = receiver.try_recv() {
            stream.write_all(&ws::text_frame(&text))?;
        }
    }
    stream.shutdown(std::net::Shutdown::Both).ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plugin install gate is process-global; serialize tests that install.
    static INSTALL_LOCK: Mutex<()> = Mutex::new(());

    fn install_guard() -> std::sync::MutexGuard<'static, ()> {
        INSTALL_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-market-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn manifest(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"Demo","version":"1.0.0","entry":"index.html","abi":2,"kind":"webview","ui":{{"mode":"webview-local","entry":"index.html"}}}}"#
        )
    }

    fn write_plugin_dir(root: &Path, id: &str) -> PathBuf {
        let dir = root.join(format!("src-{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lunac-plugin.json"), manifest(id)).unwrap();
        std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        dir
    }

    #[test]
    fn progress_bus_delivers_and_defaults_to_inactive() {
        let receiver = subscribe();
        update_progress(|progress| {
            progress.active = true;
            progress.phase = "download".to_string();
        });
        let text = receiver.try_recv().expect("progress event");
        assert!(text.contains("\"type\":\"progress\""));
        assert!(text.contains("\"active\":true"));
        update_progress(|progress| {
            progress.active = false;
            progress.phase = "done".to_string();
        });
        assert!(progress_snapshot().phase == "done");
        assert!(!progress_snapshot().active);
    }

    #[test]
    fn friendly_market_error_hides_english_stacks() {
        let raw = "所有下载地址都失败了（2）：https://example.com/a.zip：下载失败：error sending request for url (https://example.com/a.zip)";
        let friendly = friendly_market_error(raw);
        assert_eq!(friendly, "网络请求失败，请检查代理或镜像源后重试");
        assert!(!friendly.contains("error sending request"));
        assert_eq!(
            friendly_market_error("HTTP 404：下载失败"),
            "下载地址已失效（文件不存在或没有访问权限）"
        );
        assert_eq!(friendly_market_error(""), "下载失败，请稍后重试");
        // 已经是中文短句的原样保留，不再叠一层兜底。
        assert_eq!(friendly_market_error("这个插件的清单里没有声明依赖"), "这个插件的清单里没有声明依赖");
    }

    #[test]
    fn registry_roundtrip_and_rejects_http_mirror() {
        let root = temp_root("registry");
        let body = br#"{"indexUrl":"https://example.com/index.json","mirrorPrefixes":["https://mirror.example.com/"],"builtinPrefixes":false,"jsdelivrFallback":true}"#;
        let response = dispatch(&root, "POST", "registry", "", body);
        assert_eq!(response.status, "200 OK");
        let response = dispatch(&root, "GET", "registry", "", b"");
        assert!(response.body.contains("https://mirror.example.com/"));
        assert!(response.body.contains("\"builtinPrefixes\":false"));

        let bad = br#"{"indexUrl":"https://example.com/index.json","mirrorPrefixes":["http://mirror.example.com/"]}"#;
        let response = dispatch(&root, "POST", "registry", "", bad);
        assert_eq!(response.status, "400 Bad Request");
        assert!(response.body.contains("https"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn candidate_urls_prefers_primary_then_explicit_mirrors() {
        let urls = lunac_core::plugin_market::candidate_urls(
            "https://example.com/a.zip",
            &["https://m.example.com/a.zip".to_string()],
            &[],
        );
        assert_eq!(urls[0], "https://example.com/a.zip");
        assert_eq!(urls[1], "https://m.example.com/a.zip");
        assert!(lunac_core::plugin_market::require_sha_for_mirror(
            "https://example.com/a.zip",
            "https://m.example.com/a.zip",
            ""
        )
        .is_err());
    }

    #[test]
    fn install_accepts_directory_entries_and_rolls_back_on_failure() {
        let _guard = install_guard();
        let root = temp_root("install");
        let plugins = plugins_root(&root);

        // Zip dir entries carry one trailing slash; safe_join must accept them.
        let joined = lunac_core::plugin_market::safe_join(Path::new("D:/dest"), "assets/").unwrap();
        assert!(joined.ends_with("assets"));

        let source = write_plugin_dir(&root, "demo");
        let id = lunac_core::plugin_market::install_local(
            source.to_str().unwrap(),
            &plugins,
        )
        .unwrap();
        assert_eq!(id, "demo");
        assert!(plugins.join("demo").join("index.html").is_file());
        assert!(plugins.join("demo").join("assets").is_dir());

        // A broken package (no manifest) must fail and leave the healthy copy
        // untouched (atomic install / rollback parity).
        let bad = root.join("src-bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("README.md"), "broken").unwrap();
        assert!(
            lunac_core::plugin_market::install_local(bad.to_str().unwrap(), &plugins).is_err()
        );
        assert!(plugins.join("demo").join("index.html").is_file());
        let leftover: Vec<String> = std::fs::read_dir(&plugins)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".staging") || name.starts_with(".old"))
            .collect();
        assert!(leftover.is_empty(), "leftover staging: {leftover:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn installed_and_uninstall_roundtrip() {
        let _guard = install_guard();
        let root = temp_root("uninstall");
        let plugins = plugins_root(&root);
        let source = write_plugin_dir(&root, "demo");
        lunac_core::plugin_market::install_local(source.to_str().unwrap(), &plugins).unwrap();

        let response = dispatch(&root, "GET", "installed", "", b"");
        assert!(response.body.contains("\"id\":\"demo\""));
        let response = dispatch(&root, "POST", "uninstall", "", br#"{"id":"demo"}"#);
        assert!(response.body.contains("\"ok\":true"));
        assert!(!plugins.join("demo").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn resource_hub_install_list_delete_via_routes() {
        let root = temp_root("resource");
        let source = json!({
            "manifest": {
                "id": "demo.source",
                "name": "Demo Source",
                "version": "1.0.0",
                "engine": "builtin"
            }
        });
        let body = json!({ "source": source }).to_string();
        let response = dispatch(&root, "POST", "resource-hub/install", "", body.as_bytes());
        assert_eq!(response.status, "200 OK");
        let response = dispatch(&root, "GET", "resource-hub", "", b"");
        assert!(response.body.contains("Demo Source"));
        let response = dispatch(&root, "POST", "resource-hub/delete", "", br#"{"id":"demo.source"}"#);
        assert!(response.body.contains("\"ok\":true"));
        let response = dispatch(&root, "GET", "resource-hub", "", b"");
        assert!(!response.body.contains("Demo Source"));
        let _ = std::fs::remove_dir_all(root);
    }
}
