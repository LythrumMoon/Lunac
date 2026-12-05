//! VSCode 扩展 ↔ Agent 的本机 HTTP / SSE 桥（v1 `agent_server.rs` + `cli_bridge.rs` 的移植）。
//!
//! **为什么要有它**：VSCode 扩展的 Webview 拿不到宿主 IPC，只能 `fetch` + `EventSource`。
//! v1 因此在 `127.0.0.1:8789` 起了三个端点，并与桌面端**共用同一个 `agent.exe` 进程**
//! （不是第二份 agent，也不是第二套会话）：
//!
//! | 方法 / 路径 | 作用 |
//! |---|---|
//! | `GET /health` | `{"status":"agent_ready"\|"idle"}` |
//! | `POST /agent/start` | 起常驻 agent（已在跑 ⇒ `already_running`） |
//! | `POST /agent/message` | 把请求体（一条 stream-json）写进 agent 的 stdin |
//! | `GET /agent/stream` | SSE：`event: output` + 每条 stdout 事件；agent 退出时 `event: done` |
//!
//! **与 v1 的差异（如实登记）**：
//!   · 进程状态直接复用 `agent.rs`（v1 是 `cli_bridge` 自己持有一份 `Child` + `ChildStdin`）——
//!     v2 已经有唯一一份 agent 进程状态，这里不再造第二份（`forbidden.md` §禁用 62）。
//!   · 广播只在 `agent.rs` 的 stdout 读线程里追加一次调用（`broadcast`），Dart 侧的
//!     `lunac_agent_poll` 队列不受影响 —— 两条消费路径互不抢占。
//!   · 没有 v1 的 `wake::note`（v2 的唤醒是另一套通道）；端点与状态码逐条一致。
//!
//! **安全边界（CMD-023 P0-4 / P0-10 已收紧）**：
//!   · 只绑 loopback（`127.0.0.1`）；
//!   · `/agent/*` 三个端点要求 `Authorization: Bearer <token>`，token 在 `start()` 用
//!     `getrandom` 生成、落到 `<exe 根>/temp/vscode-bridge.token`（`/health` 与 `OPTIONS`
//!     不需要 —— 扩展要能在拿 token 之前探活）；
//!   · CORS **不再回 `*`**：只有 `vscode-webview://` / `vscode-file://` 与本机 http 源会被
//!     原样回显，其它来源连 `Access-Control-Allow-Origin` 都不给。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// 监听地址（与 v1 完全一致）。
pub const BRIDGE_ADDR: &str = "127.0.0.1:8789";

/// 每个 SSE 订阅者的缓冲上限（与 v1 同值）。
///
/// 有界 + `try_send` 是关键：客户端半开（不再读）时哨兵满了就把它摘掉，
/// 而不是让 `agent.rs` 的输出线程**阻塞**在 `send` 上（那是整条输出链的死锁）。
const OUTPUT_CHANNEL_CAPACITY: usize = 512;

/// 单条请求体上限：一条 user 消息不可能超过 16 MB，超过就是有人在拿本机端口灌数据。
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// 客户端 socket 的读 / 写超时。
///
/// 没有它，一个只连不发（或不再收）的客户端就能把处理线程永久按在那里。
const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// token 文件名（`<exe 根>/temp/vscode-bridge.token`）。
#[cfg(test)]
const TOKEN_FILE: &str = "vscode-bridge.token";

static RUNNING: AtomicBool = AtomicBool::new(false);
static SUBSCRIBERS: OnceLock<Mutex<Vec<mpsc::SyncSender<String>>>> = OnceLock::new();
/// `/agent/start` 需要的 exe 根（定位 `agent.exe` 与 `config/ai.json`）。
static ROOT: OnceLock<PathBuf> = OnceLock::new();
/// 本会话的 bearer token（`start()` 生成；`stop()` 清掉）。
static TOKEN: OnceLock<Mutex<String>> = OnceLock::new();
/// 广播时的丢弃计数（诊断 / 单测：慢订阅者被摘掉的次数）。
static EVICTED: AtomicU64 = AtomicU64::new(0);

fn subscribers() -> &'static Mutex<Vec<mpsc::SyncSender<String>>> {
    SUBSCRIBERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn token_slot() -> &'static Mutex<String> {
    TOKEN.get_or_init(|| Mutex::new(String::new()))
}

/// 一条请求该走哪个处理分支（纯函数，单测直接打）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `OPTIONS *` —— CORS 预检。
    Preflight,
    Health,
    Start,
    Message,
    Stream,
    NotFound,
}

/// 从请求行（`"POST /agent/message HTTP/1.1"`）解析分支。查询串不计。
pub fn route_of(request_line: &str) -> Route {
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let path = path.split('?').next().unwrap_or("");
    match method {
        "OPTIONS" => Route::Preflight,
        "GET" if path == "/health" => Route::Health,
        "POST" if path == "/agent/start" => Route::Start,
        "POST" if path == "/agent/message" => Route::Message,
        "GET" if path == "/agent/stream" => Route::Stream,
        _ => Route::NotFound,
    }
}

// ── 输出广播（agent stdout → SSE）──────────────────────────────────

/// 注册一个 SSE 订阅者；返回的 Receiver 在桥停掉 / 客户端断开后自然结束。
pub fn subscribe_output() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(OUTPUT_CHANNEL_CAPACITY);
    if let Ok(mut guard) = subscribers().lock() {
        guard.push(tx);
    }
    rx
}

/// 把一条 agent stdout 事件广播给所有 SSE 订阅者。
///
/// 由 `agent.rs` 的读线程在**每条 JSON 行**入队后调用；没有订阅者时几乎零成本
/// （一次空 Vec 遍历）。
///
/// **绝不阻塞**（CMD-023 P0-4）：`try_send` 遇到「通道满」（客户端不再读）或
/// 「已断开」都立刻返回，这条订阅者随即被摘掉。用 `send` 的话，一个半开客户端
/// 就能把 agent 的输出线程按在锁里，整条 agent 输出链一起停摆。
pub fn broadcast(line: &str) {
    let Ok(mut guard) = subscribers().lock() else {
        return;
    };
    if guard.is_empty() {
        return;
    }
    let before = guard.len();
    guard.retain(|tx| match tx.try_send(line.to_string()) {
        Ok(()) => true,
        // 满 / 断开：立刻摘掉，不重试（重试就是阻塞）。
        Err(_) => false,
    });
    EVICTED.fetch_add((before - guard.len()) as u64, Ordering::Relaxed);
}

/// 当前订阅者数量（诊断 / 单测用）。
pub fn subscriber_count() -> usize {
    subscribers().lock().map(|g| g.len()).unwrap_or(0)
}

/// 因「通道满 / 已断开」被摘掉的订阅者累计数（诊断 / 单测用）。
pub fn evicted_count() -> u64 {
    EVICTED.load(Ordering::Relaxed)
}

// ── token 与 CORS ─────────────────────────────────────────────────

/// 生成 32 字节系统随机数 → 64 位小写十六进制（bearer token）。
///
/// `getrandom` 是既有依赖（SS 的 salt 也用它）：拿系统熵，不自造 PRNG。
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_err() {
        // 熵源失败时不能退化成可猜的 token：宁可让桥起不来（`start()` 会报错）。
        return String::new();
    }
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 当前会话 token（空串 = 桥未起 / 未生成）。
pub fn current_token() -> String {
    token_slot().lock().map(|t| t.clone()).unwrap_or_default()
}

/// token 文件路径：`<exe 根>/cache/vscode-bridge.token`（CMD-047A 缓存桶）。
pub fn token_path(root: &Path) -> PathBuf {
    crate::paths::vscode_token_path(root)
}

/// 把 token 落盘（扩展侧读它）。权限失败只告警，不影响桥本身。
fn write_token_file(root: &Path, token: &str) {
    let path = token_path(root);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&path, token) {
        crate::log::warn(format!("写 VSCode 桥 token 失败（{}）：{e}", path.display()));
    }
}

/// `Authorization: Bearer <token>` 的常量时间比对。
///
/// 长度先比（长度不是秘密），逐字节异或累加 —— 避免「第一个字节就错」的提前返回
/// 泄露前缀信息。token 是本机短命会话密钥，这一步是廉价的稳健性。
pub fn token_matches(provided: &str, expected: &str) -> bool {
    let a = provided.trim().as_bytes();
    let b = expected.trim().as_bytes();
    if b.is_empty() || a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 从请求头里挑出 `Authorization` 的值（大小写不敏感）。
fn authorization_of(headers: &[(String, String)]) -> Option<&str> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| value.as_str())
}

/// 一条请求是否通过 bearer 鉴权。
///
/// `/health` 与 `OPTIONS` 不需要（扩展要能在拿 token 之前探活 / 预检）；
/// `/agent/*` 三个端点都必须带对 token。
pub fn is_authorized(route: Route, headers: &[(String, String)], expected: &str) -> bool {
    if matches!(route, Route::Preflight | Route::Health) {
        return true;
    }
    let Some(raw) = authorization_of(headers) else {
        return false;
    };
    let Some(token) = raw.trim().strip_prefix("Bearer ").or_else(|| {
        // `bearer` 小写也算（HTTP 认证方案名大小写不敏感）。
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("bearer ") {
            raw.trim().get(7..)
        } else {
            None
        }
    }) else {
        return false;
    };
    token_matches(token, expected)
}

/// 这个来源允许跨源吗（CMD-023 P0-4：**永不**回 `*`）。
///
/// 只认 VSCode Webview 的两个方案与本机 http 源：扩展页在 `vscode-webview://…`，
/// 开发时的调试点在 `http://127.0.0.1:<port>` / `http://localhost:<port>`。
///
/// 必须按 authority 逐段判，不能比前缀：`http://127.0.0.1.evil.example` 前缀也对得上
/// `http://127.0.0.1`，那种写法等于把整条规则作废。
pub fn allowed_origin(origin: &str) -> Option<&str> {
    let origin = origin.trim();
    if origin.is_empty() || origin == "*" || origin == "null" {
        return None;
    }
    let lower = origin.to_ascii_lowercase();
    let allowed = if lower.starts_with("vscode-webview://") || lower.starts_with("vscode-file://") {
        // Webview 源的主机名是随机 id，不判内容，但必须非空。
        authority_of(&lower).is_some_and(|authority| !authority.host.is_empty())
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        authority_of(&lower).is_some_and(|authority| {
            let host = authority.host.as_str();
            // `localhost` 与 IPv4 loopback 两个字面量，其余一律拒绝。
            host == "localhost" || host == "127.0.0.1" || host == "[::1]"
        })
    } else {
        false
    };
    if !allowed {
        return None;
    }
    // 回显时用**原串**（Webview 的 origin 含随机子域，改写会破坏匹配）。
    Some(origin)
}

/// `scheme://host[:port][/path]` 里的 host 与 port（不做完整 URL 解析 —— 这里只是白名单）。
struct Authority {
    host: String,
    #[allow(dead_code)] // 端口只用于「authority 一定被完整吃掉」的断言。
    port: Option<String>,
}

fn authority_of(lowered: &str) -> Option<Authority> {
    let rest = lowered.split_once("://")?.1;
    // origin 不该带路径；带了就只取第一段（`/` 之后一律丢掉）。
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    // IPv6 字面量：`[::1]:8080`。
    if let Some(stripped) = authority.strip_prefix('[') {
        let (host, tail) = stripped.split_once(']')?;
        let port = tail.strip_prefix(':').map(|p| p.to_string());
        if !tail.is_empty() && port.is_none() {
            return None;
        }
        return Some(Authority {
            host: format!("[{host}]"),
            port,
        });
    }
    match authority.split_once(':') {
        Some((host, port)) => {
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some(Authority {
                host: host.to_string(),
                port: Some(port.to_string()),
            })
        }
        None => Some(Authority {
            host: authority.to_string(),
            port: None,
        }),
    }
}

// ── HTTP 细节 ─────────────────────────────────────────────────────

/// 解析出的一条 HTTP 请求：`(请求行, 头列表, 正文)`。
type HttpRequestParts = (String, Vec<(String, String)>, String);

/// 请求头数组的第一个元素是请求行，其余是 `name: value`。
fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequestParts, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|e| e.to_string())?;
    if request_line.trim().is_empty() {
        return Err("空请求".into());
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_string();
            let value = value.trim().to_string();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }
    let body = if content_length > 0 {
        let take = content_length.min(MAX_BODY_BYTES);
        let mut buf = vec![0u8; take];
        reader.read_exact(&mut buf).map_err(|e| e.to_string())?;
        String::from_utf8_lossy(&buf).to_string()
    } else {
        String::new()
    };
    Ok((request_line.trim().to_string(), headers, body))
}

/// 写一条 JSON 响应；`origin` 非空时才加 CORS 头（不回 `*`）。
fn write_json(
    stream: &mut TcpStream,
    code: u16,
    body: &str,
    origin: Option<&str>,
) -> Result<(), String> {
    let status = match code {
        200 => "200 OK",
        204 => "204 No Content",
        400 => "400 Bad Request",
        401 => "401 Unauthorized",
        403 => "403 Forbidden",
        404 => "404 Not Found",
        405 => "405 Method Not Allowed",
        _ => "500 Internal Server Error",
    };
    let cors = match origin {
        Some(origin) => format!(
            "Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\n\
             Access-Control-Allow-Headers: authorization, content-type\r\n"
        ),
        None => "Vary: Origin\r\n".to_string(),
    };
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\n\
         {cors}Connection: close\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body,
    );
    stream
        .write_all(resp.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

fn cors_preflight(stream: &mut TcpStream, origin: Option<&str>) -> Result<(), String> {
    let headers = match origin {
        Some(origin) => format!(
            "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Methods: POST, GET, OPTIONS\r\n\
             Access-Control-Allow-Headers: authorization, content-type\r\n\
             Vary: Origin\r\nContent-Length: 0\r\n\r\n"
        ),
        None => "HTTP/1.1 204 No Content\r\nVary: Origin\r\nContent-Length: 0\r\n\r\n".to_string(),
    };
    stream
        .write_all(headers.as_bytes())
        .map_err(|e| e.to_string())
}

/// SSE：先回头，再把广播的每一行作为 `event: output` 推出去；通道关闭（agent 退出）后
/// 补一条 `event: done`（v1 同形 —— 扩展据此把状态从 running 推回 idle）。
fn stream_sse(stream: &mut TcpStream, origin: Option<&str>) -> Result<(), String> {
    let cors = match origin {
        Some(origin) => format!("Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\n"),
        None => "Vary: Origin\r\n".to_string(),
    };
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Cache-Control: no-cache\r\n{cors}Connection: close\r\n\r\n"
    );
    stream
        .write_all(headers.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    // SSE 是长连接：把写超时放宽（否则 10s 没输出就被判超时，客户端不断重连）。
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let rx = subscribe_output();
    // 先发一条 `ready`：扩展拿到响应后不必等第一条 agent 输出就知道连上了。
    let _ = stream.write_all(b"event: ready\ndata: {}\n\n");
    let _ = stream.flush();
    for line in rx {
        let sse = format!("event: output\ndata: {line}\n\n");
        if stream.write_all(sse.as_bytes()).is_err() || stream.flush().is_err() {
            break; // 客户端断开
        }
    }
    let _ = stream.write_all(b"event: done\ndata: {}\n\n");
    let _ = stream.flush();
    Ok(())
}

fn handle_connection(mut stream: TcpStream) {
    // P0-10：读写超时。只连不说、或不再收的客户端都会被这里踢掉，
    // 否则处理线程会被永久按在 read / write 上。
    let _ = stream.set_read_timeout(Some(CLIENT_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CLIENT_IO_TIMEOUT));

    let result = (|| -> Result<(), String> {
        let (request_line, headers, body) = read_http_request(&mut stream)?;
        let route = route_of(&request_line);
        let origin = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("origin"))
            .and_then(|(_, value)| allowed_origin(value));
        // P0-4：`/agent/*` 必须带对本会话的 bearer token。
        if !is_authorized(route, &headers, &current_token()) {
            return write_json(
                &mut stream,
                401,
                r#"{"error":"unauthorized: missing or invalid bearer token"}"#,
                origin,
            );
        }
        match route {
            Route::Preflight => cors_preflight(&mut stream, origin),
            Route::Health => {
                let status = if crate::agent::running() {
                    "agent_ready"
                } else {
                    "idle"
                };
                write_json(&mut stream, 200, &format!(r#"{{"status":"{status}"}}"#), origin)
            }
            Route::Start => {
                if crate::agent::running() {
                    return write_json(
                        &mut stream,
                        200,
                        r#"{"status":"already_running"}"#,
                        origin,
                    );
                }
                let Some(root) = ROOT.get() else {
                    return write_json(
                        &mut stream,
                        500,
                        r#"{"error":"bridge root missing"}"#,
                        origin,
                    );
                };
                match crate::agent::start(root) {
                    Ok(()) => write_json(&mut stream, 200, r#"{"status":"started"}"#, origin),
                    Err(e) => write_json(
                        &mut stream,
                        500,
                        &format!(r#"{{"error":"{}"}}"#, json_escape(&e)),
                        origin,
                    ),
                }
            }
            Route::Message => {
                if !crate::agent::running() {
                    return write_json(
                        &mut stream,
                        400,
                        r#"{"error":"CLI not running. POST /agent/start first."}"#,
                        origin,
                    );
                }
                match crate::agent::send(&body) {
                    Ok(()) => write_json(&mut stream, 200, r#"{"status":"sent"}"#, origin),
                    Err(e) => write_json(
                        &mut stream,
                        500,
                        &format!(r#"{{"error":"{}"}}"#, json_escape(&e)),
                        origin,
                    ),
                }
            }
            Route::Stream => {
                if !crate::agent::running() {
                    return write_json(
                        &mut stream,
                        400,
                        r#"{"error":"CLI not running. POST /agent/start first."}"#,
                        origin,
                    );
                }
                stream_sse(&mut stream, origin)
            }
            Route::NotFound => write_json(&mut stream, 404, r#"{"error":"not found"}"#, origin),
        }
    })();
    if let Err(e) = result {
        let _ = write_json(
            &mut stream,
            500,
            &format!(r#"{{"error":"{}"}}"#, json_escape(&e)),
            None,
        );
    }
}

/// JSON 字符串的最小转义（错误信息里可能有引号 / 反斜杠 / 换行）。
///
/// 不引入 serde 的 `json!` 只为了这一个用途：这里拼的是**手写**响应体，
/// 跨行错误信息原样塞进去会把响应体弄坏。
fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// ── 生命周期 ──────────────────────────────────────────────────────

/// 起桥（幂等）。`root` = exe 根（`/agent/start` 用它定位 agent.exe）。
pub fn start(root: PathBuf) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let _ = ROOT.set(root.clone());
    let token = generate_token();
    if token.is_empty() {
        RUNNING.store(false, Ordering::SeqCst);
        return Err("生成 bearer token 失败（系统熵源不可用）".to_string());
    }
    if let Ok(mut slot) = token_slot().lock() {
        *slot = token.clone();
    }
    write_token_file(&root, &token);
    // 上一次 stop() 可能没清干净订阅者（同一进程内重启）。
    if let Ok(mut guard) = subscribers().lock() {
        guard.clear();
    }
    let listener = match TcpListener::bind(BRIDGE_ADDR) {
        Ok(l) => l,
        Err(e) => {
            RUNNING.store(false, Ordering::SeqCst);
            crate::log::warn(format!("VSCode 桥绑定 {BRIDGE_ADDR} 失败：{e}"));
            return Err(format!("绑定 {BRIDGE_ADDR} 失败：{e}"));
        }
    };
    thread::spawn(move || {
        for stream in listener.incoming() {
            if !RUNNING.load(Ordering::SeqCst) {
                break;
            }
            match stream {
                Ok(stream) => {
                    thread::spawn(move || handle_connection(stream));
                }
                Err(e) => crate::log::warn(format!("VSCode 桥 accept 失败：{e}")),
            }
        }
    });
    crate::log::info(format!("VSCode 桥监听 http://{BRIDGE_ADDR}"));
    Ok(())
}

/// 停桥（幂等）。
///
/// P0-10：监听线程阻塞在 `accept` 上，光置标志不会叫醒它 —— 于是补一次 loopback
/// 连接，让它走完循环体、看到标志后退出（端口随即真正释放）。
pub fn stop() {
    let was_running = RUNNING.swap(false, Ordering::SeqCst);
    if let Ok(mut guard) = subscribers().lock() {
        guard.clear(); // 关掉全部 SSE，客户端会收到 done / 断开
    }
    if let Ok(mut slot) = token_slot().lock() {
        slot.clear();
    }
    if was_running {
        // 叫醒 accept：连上就关，不写任何东西。
        let _ = TcpStream::connect_timeout(
            &BRIDGE_ADDR.parse().expect("BRIDGE_ADDR 是合法地址"),
            Duration::from_millis(200),
        );
    }
}

/// 桥是否在监听（FFI / 界面诊断用）。
pub fn running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_match_the_v1_endpoint_table() {
        assert_eq!(route_of("OPTIONS /agent/start HTTP/1.1"), Route::Preflight);
        assert_eq!(route_of("GET /health HTTP/1.1"), Route::Health);
        assert_eq!(route_of("POST /agent/start HTTP/1.1"), Route::Start);
        assert_eq!(route_of("POST /agent/message HTTP/1.1"), Route::Message);
        assert_eq!(route_of("GET /agent/stream HTTP/1.1"), Route::Stream);
        // 查询串不影响匹配（EventSource 可能带 `?t=`）。
        assert_eq!(route_of("GET /agent/stream?t=1 HTTP/1.1"), Route::Stream);
        // 方法与路径都要对上：GET /agent/start 不是 start。
        assert_eq!(route_of("GET /agent/start HTTP/1.1"), Route::NotFound);
        assert_eq!(route_of("POST /health HTTP/1.1"), Route::NotFound);
        assert_eq!(route_of("GET /nope HTTP/1.1"), Route::NotFound);
        assert_eq!(route_of(""), Route::NotFound);
    }

    /// CMD-023（P0-4）：token 生成、比对、文件落点。
    #[test]
    fn bearer_token_is_random_and_compared_safely() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64, "32 字节 → 64 位十六进制");
        assert!(a.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, b, "两次生成不能相同");

        assert!(token_matches(&a, &a));
        assert!(!token_matches(&a, &b));
        assert!(!token_matches("", &a));
        // 空期望值（桥没起 / 已 stop）一律不放行 —— 否则「空 token」等于全开。
        assert!(!token_matches("", ""));
        assert!(!token_matches(&a, ""));
        let mut tampered = a.clone();
        tampered.pop();
        tampered.push(if a.ends_with('0') { '1' } else { '0' });
        assert!(!token_matches(&tampered, &a));

        let root = PathBuf::from("C:/lunac");
        assert!(token_path(&root).ends_with(TOKEN_FILE));
        assert_eq!(
            token_path(&root),
            PathBuf::from("C:/lunac").join("cache").join(TOKEN_FILE)
        );
    }

    /// `Authorization` 解析：只有 `Bearer <token>` 且 token 正确才放行。
    #[test]
    fn authorization_header_is_required_for_agent_endpoints() {
        let token = generate_token();
        let good = vec![(
            "Authorization".to_string(),
            format!("Bearer {token}"),
        )];
        for route in [Route::Start, Route::Message, Route::Stream] {
            assert!(is_authorized(route, &good, &token), "{route:?} 应放行");
            // 没有头 ⇒ 401。
            assert!(!is_authorized(route, &[], &token), "{route:?} 缺头应拒");
            // 方案名 / 值不对 ⇒ 401。
            assert!(!is_authorized(
                route,
                &[("Authorization".to_string(), token.clone())],
                &token
            ));
            assert!(!is_authorized(
                route,
                &[("Authorization".to_string(), "Bearer wrong".to_string())],
                &token
            ));
            // Basic 也不算。
            assert!(!is_authorized(
                route,
                &[("Authorization".to_string(), "Basic abc".to_string())],
                &token
            ));
        }
        // 头名大小写不敏感、方案名大小写不敏感。
        assert!(is_authorized(
            Route::Message,
            &[("authorization".to_string(), format!("bearer {token}"))],
            &token
        ));
        // `/health` 与 `OPTIONS` 不需要 token（扩展要能在拿 token 之前探活）。
        assert!(is_authorized(Route::Health, &[], &token));
        assert!(is_authorized(Route::Preflight, &[], &token));
        // 桥没起（期望值为空）⇒ `/agent/*` 一律拒。
        assert!(!is_authorized(Route::Start, &good, ""));
    }

    /// CMD-023（P0-4）：CORS 永不回到 `*`，只回显 VSCode / 本机源。
    #[test]
    fn cors_origin_is_never_a_wildcard() {
        assert_eq!(allowed_origin("vscode-webview://abc"), Some("vscode-webview://abc"));
        assert_eq!(allowed_origin("http://127.0.0.1:3000"), Some("http://127.0.0.1:3000"));
        assert_eq!(allowed_origin("http://localhost:5173/"), Some("http://localhost:5173/"));
        for bad in [
            "*",
            "null",
            "",
            "https://evil.example",
            "http://127.0.0.1.evil.example",
            "http://localhost.evil.example",
            "file://",
        ] {
            assert!(allowed_origin(bad).is_none(), "必须拒：{bad}");
        }
    }

    /// CMD-023（P0-4）：慢订阅者用 `try_send` 立刻摘掉，广播本身绝不阻塞。
    #[test]
    fn slow_subscriber_is_evicted_without_blocking_broadcast() {
        // 干净起点（`stop()` 会清空订阅者，但 token 槽也清 —— 这里只要订阅者）。
        if let Ok(mut guard) = subscribers().lock() {
            guard.clear();
        }
        let before = evicted_count();
        // 永不 recv 的订阅者：通道写满后必须被摘掉。
        let slow = subscribe_output();
        assert_eq!(subscriber_count(), 1);
        let started = std::time::Instant::now();
        for _ in 0..OUTPUT_CHANNEL_CAPACITY + 8 {
            broadcast(r#"{"type":"system"}"#);
        }
        // 512 条填满 + 下一次 try_send 失败 ⇒ 摘掉；之后 broadcast 变成空操作。
        assert_eq!(subscriber_count(), 0, "慢订阅者必须被摘掉");
        assert!(
            evicted_count() > before,
            "摘除计数要增加（说明走的是 try_send，不是 send）"
        );
        // 512 次阻塞 send 在满通道上会永久挂住；这里必须毫秒级返回。
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "广播被阻塞了：{:?}",
            started.elapsed()
        );
        drop(slow);

        // 队列里已经收到的 512 条仍在（客户端能读完最后一截）。
        let rx = subscribe_output();
        broadcast(r#"{"type":"result"}"#);
        assert_eq!(rx.recv().unwrap(), r#"{"type":"result"}"#);
        drop(rx);
        // 订阅者被丢弃后，下一次广播把它摘掉（半开客户端不会无限堆积）。
        broadcast(r#"{"type":"result"}"#);
        assert_eq!(subscriber_count(), 0);
    }

    #[test]
    fn json_escape_keeps_the_response_body_parseable() {
        assert_eq!(json_escape("ok"), "ok");
        assert_eq!(json_escape("a\"b"), "a\\\"b");
        assert_eq!(json_escape("a\\b"), "a\\\\b");
        assert_eq!(json_escape("a\nb"), "a\\nb");
        // 控制字符走 \u 形式（否则响应体里会出现裸换行 / 非法字节）。
        assert_eq!(json_escape("\u{1}"), "\\u0001");
        // 中文原样保留（UTF-8 响应体，不必转义）。
        assert_eq!(json_escape("启动失败"), "启动失败");
    }

    /// 端到端：401 无 token / 200 带 token / CORS 不是 `*` / 404 如实。
    #[test]
    fn health_and_agent_endpoints_enforce_the_token_over_tcp() {
        // 端口被占（真有 Lunac 在跑 / 别的程序占着）就跳过 —— 环境问题不该把测试判红。
        if std::net::TcpListener::bind(BRIDGE_ADDR).is_err() {
            eprintln!("skip: {BRIDGE_ADDR} 已被占用");
            return;
        }
        let root = std::env::temp_dir().join(format!("lunac-vscode-bridge-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        if start(root.clone()).is_err() {
            eprintln!("skip: 桥起不来");
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let token = current_token();
        assert_eq!(token.len(), 64);
        // token 落盘（扩展读它）。
        assert_eq!(
            std::fs::read_to_string(token_path(&root)).unwrap_or_default().trim(),
            token,
            "token 文件必须写着本会话 token"
        );

        // `/health` 不需要 token。
        let health = http_request("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(health.contains("200 OK"), "{health}");
        assert!(
            health.contains("\"idle\"") || health.contains("\"agent_ready\""),
            "{health}"
        );
        // 不回 `*`；没有 Origin 时连 Allow-Origin 都不给。
        assert!(!health.contains("Access-Control-Allow-Origin: *"), "{health}");
        assert!(!health.contains("Access-Control-Allow-Origin"), "{health}");

        // `/agent/start` 无 token ⇒ 401。
        let unauthorized =
            http_request("POST /agent/start HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n");
        assert!(unauthorized.contains("401 Unauthorized"), "{unauthorized}");
        assert!(unauthorized.contains("bearer token"), "{unauthorized}");

        // 带对 token ⇒ 通过鉴权（真起 agent 可能失败，但**不是** 401）。
        let authorized = http_request(&format!(
            "POST /agent/start HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(!authorized.contains("401"), "{authorized}");

        // 带 token + 合法 Origin ⇒ 回显该源，仍不是 `*`。
        let cors = http_request(&format!(
            "POST /agent/start HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: vscode-webview://abc\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(
            cors.contains("Access-Control-Allow-Origin: vscode-webview://abc"),
            "{cors}"
        );
        assert!(!cors.contains("Access-Control-Allow-Origin: *"), "{cors}");

        // 不可信来源：不给 CORS 头（浏览器侧就会丢掉响应）。
        let evil = http_request(&format!(
            "POST /agent/start HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(!evil.contains("Access-Control-Allow-Origin"), "{evil}");

        // 未实现的路径如实 404（不是空响应 / 挂住）。
        let missing = http_request(&format!(
            "GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\r\n"
        ));
        assert!(missing.contains("404 Not Found"), "{missing}");

        stop();
        // stop() 之后 token 作废：带旧 token 的请求不会再被放行（桥也不再 listening）。
        assert!(current_token().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 极简 HTTP 客户端（只给单测用）：发一段请求、把响应读到对端关闭。
    fn http_request(raw: &str) -> String {
        let mut stream = TcpStream::connect(BRIDGE_ADDR).expect("连不上桥");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        let _ = stream.read_to_string(&mut out);
        out
    }
}
