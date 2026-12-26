//! 落盘后的轻量 LSP 诊断：只查询当前 workspace 已经在运行的常驻 LSP 客户端。
//!
//! - 没有活跃客户端 ⇒ 直接 `None`（绝不冷启动、零开销、零附加文本）；
//! - 有活跃客户端 ⇒ 最多等 300ms，只取 Error 级诊断，最多 5 条
//!   `[LSP Error] line X: ...`，附在工具返回值末尾。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub(crate) const LIVE_DIAG_MAX_ERRORS: usize = 5;
const INIT_TIMEOUT_SECS: u64 = 20;

struct LiveRequest {
    path: PathBuf,
    text: String,
    budget_ms: u64,
    reply: SyncSender<Option<Vec<Value>>>,
}

struct LiveClient {
    tx: mpsc::Sender<LiveRequest>,
}

static CLIENTS: OnceLock<Mutex<HashMap<String, LiveClient>>> = OnceLock::new();

fn clients() -> &'static Mutex<HashMap<String, LiveClient>> {
    CLIENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ext_key(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn client_key(root: &Path, ext: &str) -> String {
    format!("{}|{ext}", root.to_string_lossy().to_lowercase())
}

/// 显式调用过 `LSP` 工具后，为同一 workspace/语言保留一个常驻客户端，
/// 供后续编辑落盘后非阻塞查询诊断。
pub(crate) fn warm_client(root: &Path, path: &Path) {
    let ext = ext_key(path);
    if ext.is_empty() {
        return;
    }
    let key = client_key(root, &ext);
    let Ok(mut map) = clients().lock() else {
        return;
    };
    if map.contains_key(&key) {
        return;
    }
    let Some((program, args, language_id)) = crate::lsp::launch_for_path(path) else {
        return;
    };
    let (tx, rx) = mpsc::channel::<LiveRequest>();
    let root_owned = root.to_path_buf();
    std::thread::spawn(move || worker_loop(program, args, root_owned, language_id, rx));
    map.insert(key, LiveClient { tx });
}

/// 落盘后的增量诊断（≤300ms、非阻塞、无活跃客户端时零开销）。
pub(crate) fn live_diagnostics_block(
    ctx: &crate::tools::Ctx,
    raw_path: &str,
    budget_ms: u64,
) -> Option<String> {
    let budget_ms = budget_ms.clamp(1, crate::lsp::LIVE_DIAG_BUDGET_MS);
    let path = crate::tools::resolve_read_path(ctx, raw_path).ok()?;
    let root = crate::tools::lsp_root(ctx);
    let ext = ext_key(&path);
    if ext.is_empty() {
        return None;
    }
    let key = client_key(&root, &ext);
    let tx = {
        let map = clients().lock().ok()?;
        map.get(&key)?.tx.clone()
    };
    let text = std::fs::read_to_string(&path).ok()?;
    let (reply_tx, reply_rx) = mpsc::sync_channel::<Option<Vec<Value>>>(1);
    let request = LiveRequest {
        path,
        text,
        // 给主线程的 300ms 预算留出回传余量。
        budget_ms: budget_ms.saturating_sub(20).max(1),
        reply: reply_tx,
    };
    if tx.send(request).is_err() {
        if let Ok(mut map) = clients().lock() {
            map.remove(&key);
        }
        return None;
    }
    match reply_rx.recv_timeout(Duration::from_millis(budget_ms)) {
        Ok(Some(diags)) => format_live_errors(&diags),
        _ => None,
    }
}

/// 把 LSP 诊断里的 Error 级条目格式化成最多 5 行；无错误返回 `None`。
pub(crate) fn format_live_errors(diags: &[Value]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for diag in diags {
        let severity = diag.get("severity").and_then(Value::as_u64).unwrap_or(1);
        if severity != 1 {
            continue;
        }
        let line = diag
            .pointer("/range/start/line")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let message = diag
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .trim();
        if message.is_empty() {
            continue;
        }
        let clipped: String = message.chars().take(300).collect();
        lines.push(format!("[LSP Error] line {line}: {clipped}"));
        if lines.len() >= LIVE_DIAG_MAX_ERRORS {
            break;
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn worker_loop(
    program: String,
    args: Vec<String>,
    root: PathBuf,
    language_id: &'static str,
    rx: mpsc::Receiver<LiveRequest>,
) {
    let Ok(mut client) = crate::lsp::ProcClient::spawn_client(&program, &args, &root) else {
        return;
    };
    let root_uri = crate::lsp::path_to_uri(&root);
    if !initialize(&mut client, &root_uri) {
        return;
    }
    let mut versions: HashMap<String, u32> = HashMap::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(request) => {
                let uri = crate::lsp::path_to_uri(&request.path);
                let version = {
                    let entry = versions.entry(uri.clone()).or_insert(0);
                    *entry += 1;
                    *entry
                };
                let sent = if version == 1 {
                    client.send_json(&json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/didOpen",
                        "params": {
                            "textDocument": {
                                "uri": uri,
                                "languageId": language_id,
                                "version": version,
                                "text": request.text,
                            }
                        }
                    }))
                } else {
                    client.send_json(&json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/didChange",
                        "params": {
                            "textDocument": { "uri": uri, "version": version },
                            "contentChanges": [{ "text": request.text }]
                        }
                    }))
                };
                if sent.is_err() {
                    let _ = request.reply.send(None);
                    return;
                }
                let result = collect_diagnostics(
                    &mut client,
                    &uri,
                    Duration::from_millis(request.budget_ms.max(1)),
                );
                let _ = request.reply.send(result);
            }
            Err(RecvTimeoutError::Timeout) => {
                // 空闲时也要应答服务端请求，避免它堵在回执上不再推送诊断。
                loop {
                    match client.recv_json(Duration::from_millis(0)) {
                        Ok(Some(msg)) => handle_incoming(&mut client, &msg),
                        Ok(None) => break,
                        Err(()) => return,
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn initialize(client: &mut crate::lsp::ProcClient, root_uri: &str) -> bool {
    if client
        .send_json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": Value::Null,
                "clientInfo": { "name": "lunac-agent", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root_uri,
                "capabilities": {
                    "textDocument": { "publishDiagnostics": { "relatedInformation": false } }
                },
                "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }]
            }
        }))
        .is_err()
    {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(INIT_TIMEOUT_SECS);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        match client.recv_json(left) {
            Ok(Some(msg)) => {
                if msg.get("id").and_then(Value::as_u64) == Some(1) && msg.get("method").is_none() {
                    return msg.get("error").is_none();
                }
                handle_incoming(client, &msg);
            }
            Ok(None) | Err(()) => return false,
        }
    }
}

fn handle_incoming(client: &mut crate::lsp::ProcClient, msg: &Value) {
    if msg.get("id").is_some() && msg.get("method").is_some() {
        crate::lsp::answer_server_request(client, msg);
    }
}

fn collect_diagnostics(
    client: &mut crate::lsp::ProcClient,
    uri: &str,
    budget: Duration,
) -> Option<Vec<Value>> {
    let deadline = Instant::now() + budget;
    let mut latest: Option<Vec<Value>> = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return latest;
        }
        match client.recv_json(left) {
            Ok(Some(msg)) => {
                if msg.get("method").and_then(Value::as_str)
                    == Some("textDocument/publishDiagnostics")
                {
                    let published_uri = msg
                        .pointer("/params/uri")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if published_uri != uri {
                        continue;
                    }
                    let diags = msg
                        .pointer("/params/diagnostics")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let has_error = diags.iter().any(|d| {
                        d.get("severity").and_then(Value::as_u64).unwrap_or(1) == 1
                    });
                    latest = Some(diags);
                    if has_error {
                        return latest;
                    }
                } else {
                    handle_incoming(client, &msg);
                }
            }
            Ok(None) => return latest,
            Err(()) => return latest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsp_live_formats_only_errors_and_caps_at_five_lines() {
        let mut diags = vec![json!({
            "range": { "start": { "line": 2 } },
            "severity": 2,
            "message": "warning noise"
        })];
        for i in 0..8 {
            diags.push(json!({
                "range": { "start": { "line": i } },
                "severity": 1,
                "message": format!("error {i}\nsecond line")
            }));
        }
        let out = format_live_errors(&diags).expect("errors");
        assert_eq!(out.lines().count(), LIVE_DIAG_MAX_ERRORS);
        assert!(out.starts_with("[LSP Error] line 1: error 0"));
        assert!(!out.contains("warning noise"));
        assert!(!out.contains("second line"));
    }

    #[test]
    fn lsp_live_returns_none_without_errors_or_active_client() {
        assert!(format_live_errors(&[]).is_none());
        assert!(format_live_errors(&[json!({
            "range": { "start": { "line": 0 } },
            "severity": 2,
            "message": "only warning"
        })])
        .is_none());
        // 没装 / 没有活跃客户端：不冷启动、立即返回 None。
        let root = std::env::temp_dir().join(format!("lunac-lsp-live-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let file = root.join("a.unknown");
        let _ = std::fs::write(&file, "x");
        let ctx = crate::lsp::tests::test_ctx(&root);
        assert!(live_diagnostics_block(&ctx, file.to_str().unwrap(), 300).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
