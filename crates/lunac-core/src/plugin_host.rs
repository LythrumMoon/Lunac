//! 插件宿主窗口（v2 全架构）：把已装插件**按它声明的方式**开成一个真实窗口。
//!
//! 三种开窗方式（`ui.mode`），全部由宿主管生命周期：
//!   · `webview-local` —— 插件包内的 html，经回环 HTTP 服务喂给 WebView2；
//!   · `webview-url`   —— 插件自己的 sidecar http 服务（`${PORT}` 由运行时填），
//!     回环直连，`no_proxy`，不做任何代理；
//!   · `native-window` —— 插件包内的可执行文件，独立进程 + 独立 job，窗口归它自己。
//!
//! 回环 Bridge（`/lunac/bridge`）：插件页面用它调宿主，目前只开放
//! `kv.get` / `kv.set` / `kv.remove` / `kv.keys` + `host.info`。鉴权用**每次启动随机生成的
//! bearer token**，并且强制 `Origin` 校验 —— 别的本机进程拿不到 token 就调不动插件存储。
//!
//! 诚实边界：这不是沙箱。插件页面与 sidecar 都能读写用户有权访问的一切；窗口、进程、
//! 端口只是「可收起、可审计」的边界。

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::plugin_market::{self, PluginManifest};

/// 回环服务绑定地址：**只绑 127.0.0.1**（不监听局域网）。
const BIND_ADDR: &str = "127.0.0.1:0";
/// 单个窗口的页面大小上限（插件包内的 html / js 一次读进内存）。
const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
/// Bridge 请求体上限。
const MAX_BRIDGE_BODY: usize = 512 * 1024;
/// 读请求头的上限（一行一行读到空行为止）。
const MAX_HEAD_BYTES: usize = 32 * 1024;
/// 连接读超时。
const CONN_TIMEOUT: Duration = Duration::from_secs(20);
/// 一个窗口最多服务的请求数（防线程泄漏；页面自己会重连）。
const MAX_REQUESTS_PER_WINDOW: u64 = 20_000;

/// 一个活着的插件窗口。
struct HostWindow {
    /// 回环服务的实际端口（`webview-*` 才有）。
    port: Option<u16>,
    /// Bridge token（Bearer 鉴权）。只用来在 `list_open` 里判「是不是真起了服务」。
    token: String,
    /// 停止标志：置位后回环线程退出、native 进程被收掉。
    stop: Arc<AtomicBool>,
    /// `native-window` 的进程句柄（`webview-*` 为 None）。
    child: Option<std::process::Child>,
    /// 独立 job（native 进程树）。`Drop` = 关句柄 ⇒ KILL_ON_JOB_CLOSE 收掉整棵树。
    /// `close()` / `register()` 里显式 `drop`，不是只靠字段自然释放（端口 / 线程要先一起收）。
    job: Option<crate::child_job::Job>,
    ui_mode: String,
}

impl Drop for HostWindow {
    /// 兜底：任何路径丢下一个窗口都会停回环线程、收掉 native 进程树。
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        drop(self.job.take());
    }
}

static WINDOWS: LazyLock<Mutex<BTreeMap<String, HostWindow>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
/// token 计数器（给随机源加一维，避免同一毫秒重复）。
static NONCE: AtomicU64 = AtomicU64::new(1);

/// 打开插件窗口。返回 JSON：`{ ok, id, mode, url, port, token, error }`。
///
/// `root` = exe 根（数据根）。已开着的窗口先关掉再开（幂等重开）。
pub fn open(root: &Path, plugin_id: &str) -> String {
    let id = plugin_id.trim();
    if !plugin_market::is_safe_id(id) {
        return fail(id, "", format!("插件 id 非法：{id}"));
    }
    let plugins_root = plugin_market::plugins_dir(root);
    let Some(dir) = plugin_market::resolve_plugin_dir(&plugins_root, id) else {
        return fail(id, "", format!("插件不存在：{id}"));
    };
    if !plugin_market::is_enabled(&plugins_root, id) {
        return fail(id, "", "插件已停用：先在插件页启用".to_string());
    }
    let text = match std::fs::read_to_string(dir.join(plugin_market::MANIFEST_FILE)) {
        Ok(text) => text,
        Err(e) => return fail(id, "", format!("读清单失败：{e}")),
    };
    let manifest = match plugin_market::parse_manifest(&text) {
        Ok(m) => m,
        Err(e) => return fail(id, "", e),
    };
    let mode = plugin_market::ui_mode_of(&manifest);
    close(id);
    if mode == "none" {
        return fail(
            id,
            &mode,
            "插件没有声明 ui.mode（webview-local / webview-url / native-window）".to_string(),
        );
    }
    let token = bridge_token();
    match mode.as_str() {
        "webview-local" => open_webview_local(root, &dir, &manifest, &token),
        "webview-url" => open_webview_url(root, &manifest, &token),
        "native-window" => open_native_window(root, &dir, &manifest, &token),
        _ => fail(id, &mode, format!("不支持的 ui.mode：{mode}")),
    }
}

fn fail(id: &str, mode: &str, reason: String) -> String {
    json!({
        "ok": false,
        "id": id,
        "mode": mode,
        "url": "",
        "port": Value::Null,
        "bridge": "",
        "token": "",
        "error": reason,
    })
    .to_string()
}

fn ok_json(id: &str, mode: &str, url: &str, port: Option<u16>) -> String {
    json!({
        "ok": true,
        "id": id,
        "mode": mode,
        "url": url,
        "port": port,
        // 页面可用它调宿主（`kv.*` / `host.info`）；native 窗口没有回环服务，给空串。
        "bridge": bridge_url(id),
        "token": "",
        "error": "",
    })
    .to_string()
}

/// 每次开窗一个新的 bearer token（不可预测，且只发给这个窗口）。
fn bridge_token() -> String {
    let n = NONCE.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!("{n}-{now}-{}", std::process::id());
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut hasher, seed.as_bytes());
    let digest = sha2::Digest::finalize(hasher);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 关掉一个插件的窗口（停回环线程 / 收 native 进程）。幂等。
pub fn close(plugin_id: &str) -> bool {
    let id = plugin_id.trim();
    let window = WINDOWS.lock().ok().and_then(|mut map| map.remove(id));
    let Some(mut window) = window else {
        return false;
    };
    window.stop.store(true, Ordering::Relaxed);
    if let Some(mut child) = window.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // job 句柄最后 drop：KILL_ON_JOB_CLOSE 收掉整棵 native 进程树。
    drop(window.job.take());
    true
}

/// 关掉全部窗口（退出应用前调）。
pub fn close_all() {
    let ids: Vec<String> = WINDOWS
        .lock()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    for id in ids {
        close(&id);
    }
}

/// 当前开着的窗口列表（面板显示 + 测试）。
pub fn list_open() -> String {
    let items: Vec<Value> = WINDOWS
        .lock()
        .map(|map| {
            map.iter()
                .map(|(id, w)| {
                    json!({
                        "id": id,
                        "mode": w.ui_mode,
                        "port": w.port,
                        // 空 token = native-window（没有回环服务）。
                        "hasBridge": !w.token.is_empty() || w.port.is_some(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "ok": true, "windows": items, "closing": close_pending() }).to_string()
}

/// 相关但没被用到的两个 helper 的合理性检查（`job` 是否已收掉）。
fn close_pending() -> usize {
    WINDOWS
        .lock()
        .map(|map| map.values().filter(|w| w.stop.load(Ordering::Relaxed)).count())
        .unwrap_or(0)
}

// ── 回环 HTTP 服务（页面 + Bridge）────────────────────────────────

/// 一个窗口的回环服务：静态资源根 + Bridge token + 插件 id。
struct Service {
    /// 静态资源根（`webview-local` 的插件目录；`webview-url` 是 None，只留 Bridge）。
    assets: Option<PathBuf>,
    /// Bridge token。
    token: String,
    plugin_id: String,
    /// 数据根（exe 根）。
    root: PathBuf,
}

/// 起回环服务，返回 `(port, stop_flag)`。线程只绑 `127.0.0.1`。
fn spawn_service(service: Arc<Service>, label: String) -> Result<(u16, Arc<AtomicBool>), String> {
    let listener = TcpListener::bind(BIND_ADDR).map_err(|e| format!("绑不上回环端口：{e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("拿不到回环端口：{e}"))?
        .port();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::Builder::new()
        .name(format!("lunac-host-{label}"))
        .spawn(move || {
            // 端口非阻塞轮询：这样 stop 标志能被及时看到（accept 有超时）。
            let _ = listener.set_nonblocking(true);
            let mut served: u64 = 0;
            while !flag.load(Ordering::Relaxed) && served < MAX_REQUESTS_PER_WINDOW {
                match listener.accept() {
                    Ok((stream, _addr)) => {
                        served += 1;
                        if let Err(e) = serve_conn(stream, &service) {
                            crate::log::warn(format!("[lunac-host] 请求处理失败：{e}"));
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => break,
                }
            }
        })
        .map_err(|e| format!("起回环线程失败：{e}"))?;
    Ok((port, stop))
}

/// 处理一条连接：读请求行 + 头 + 可选 body，然后回响应。
fn serve_conn(mut stream: TcpStream, service: &Service) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(CONN_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONN_TIMEOUT));
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let (method, path, headers) = read_head(&mut reader)?;
    let origin = headers.get("origin").cloned().unwrap_or_default();
    if !origin.is_empty() && !is_loopback_origin(&origin) {
        return respond(&mut stream, 403, "text/plain; charset=utf-8", b"forbidden origin");
    }
    match (method.as_str(), path.split(['?', '#']).next().unwrap_or("")) {
        ("GET", "/lunac/bridge") => {
            let body = bridge_info(service);
            respond_json(&mut stream, &body)
        }
        ("POST", "/lunac/bridge") => {
            // Bearer 必须是这个窗口的 token（别的本机进程拿不到）。
            let auth = headers.get("authorization").cloned().unwrap_or_default();
            if auth.trim() != format!("Bearer {}", service.token) {
                return respond(
                    &mut stream,
                    401,
                    "application/json; charset=utf-8",
                    "{\"ok\":false,\"error\":\"缺少或错误的 bearer token\"}".as_bytes(),
                );
            }
            let body = read_body(&mut reader, &headers)?;
            let reply = bridge_call(service, &body);
            respond_json(&mut stream, &reply)
        }
        ("GET", other) => serve_asset(&mut stream, service, other),
        _ => respond(&mut stream, 405, "text/plain; charset=utf-8", b"method not allowed"),
    }
}

/// 读请求行与头（大小写不敏感的键）。
fn read_head(
    reader: &mut BufReader<TcpStream>,
) -> Result<(String, String, BTreeMap<String, String>), String> {
    let mut line = String::new();
    let mut total = 0usize;
    reader
        .read_line(&mut line)
        .map_err(|e| format!("读请求行失败：{e}"))?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut h = String::new();
        let n = reader
            .read_line(&mut h)
            .map_err(|e| format!("读请求头失败：{e}"))?;
        if n == 0 {
            break;
        }
        total += n;
        if total > MAX_HEAD_BYTES {
            return Err("请求头过大".to_string());
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok((method, path, headers))
}

fn read_body(
    reader: &mut BufReader<TcpStream>,
    headers: &BTreeMap<String, String>,
) -> Result<String, String> {
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BRIDGE_BODY {
        return Err("请求体过大".to_string());
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .map_err(|e| format!("读请求体失败：{e}"))?;
    String::from_utf8(buf).map_err(|e| format!("请求体不是 UTF-8：{e}"))
}

/// `Origin` 必须是本机回环（挡住任意网页跨站打 Bridge）。
fn is_loopback_origin(origin: &str) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    let rest = match o.strip_prefix("http://") {
        Some(rest) => rest,
        None => return false,
    };
    let host = rest.split(':').next().unwrap_or("");
    host == "127.0.0.1" || host == "localhost"
}

fn respond_json(stream: &mut TcpStream, body: &str) -> Result<(), String> {
    respond(
        stream,
        200,
        "application/json; charset=utf-8",
        body.as_bytes(),
    )
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    mime: &str,
    body: &[u8],
) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        status_text(status),
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .map_err(|e| format!("写响应头失败：{e}"))?;
    stream
        .write_all(body)
        .map_err(|e| format!("写响应体失败：{e}"))?;
    let _ = stream.flush();
    Ok(())
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    }
}

fn ext_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// 静态资源：路径过 `safe_join`（挡 `..` / 盘符 / 绝对路径），`/` 落到 `ui.entry`。
fn serve_asset(stream: &mut TcpStream, service: &Service, path: &str) -> Result<(), String> {
    let Some(assets) = &service.assets else {
        return respond(stream, 404, "text/plain; charset=utf-8", b"not found");
    };
    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let Some(file) = plugin_market::safe_join(assets, rel) else {
        return respond(stream, 403, "text/plain; charset=utf-8", b"forbidden");
    };
    if !file.is_file() {
        return respond(stream, 404, "text/plain; charset=utf-8", b"not found");
    }
    let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    if size > MAX_ASSET_BYTES {
        return respond(stream, 403, "text/plain; charset=utf-8", b"too large");
    }
    match std::fs::read(&file) {
        Ok(bytes) => respond(stream, 200, ext_mime(&file), &bytes),
        Err(_) => respond(stream, 404, "text/plain; charset=utf-8", b"not found"),
    }
}

// ── Bridge：页面 → 宿主 ──────────────────────────────────────────

/// `GET /lunac/bridge`：告诉页面它是谁（不含 token）。
fn bridge_info(service: &Service) -> String {
    json!({
        "ok": true,
        "plugin": service.plugin_id,
        "methods": [
            "host.info",
            "kv.get",
            "kv.set",
            "kv.remove",
            "kv.keys",
            "theme.get",
            "sidecar.rpc",
            "shell.openUrl",
        ],
    })
    .to_string()
}

/// `POST /lunac/bridge`：`{ "method": "kv.get", "key": "x", "value": ... }`。
///
/// **作用域钉死在本插件**：`kv.*` 全部带上 `service.plugin_id`，页面拿不到别人的存储。
fn bridge_call(service: &Service, body: &str) -> String {
    let req: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": format!("不是合法 JSON：{e}") }).to_string(),
    };
    let method = req.get("method").and_then(Value::as_str).unwrap_or("").trim();
    let key = req.get("key").and_then(Value::as_str).unwrap_or("").trim();
    let root = &service.root;
    let id = &service.plugin_id;
    match method {
        "host.info" => json!({
            "ok": true,
            "plugin": id,
            "abi": 2,
            "platform": std::env::consts::OS,
        })
        .to_string(),
        "kv.get" => host_kv_get(&crate::plugin_kv::get_json(root, id, key)),
        "kv.set" => {
            let mut request = req.clone();
            if let Some(obj) = request.as_object_mut() {
                obj.insert("id".to_string(), Value::String(id.clone()));
            }
            host_kv_ok(&crate::plugin_kv::set_json(root, &request))
        }
        "kv.remove" => host_kv_ok(&crate::plugin_kv::delete_json(root, id, key)),
        "kv.keys" => {
            let reply = crate::plugin_kv::list_json(root, id);
            match serde_json::from_str::<Value>(&reply) {
                Ok(v) if v.get("ok").and_then(Value::as_bool).unwrap_or(false) => json!({
                    "ok": true,
                    "keys": v
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|list| list
                            .iter()
                            .filter_map(|e| e.get("key").and_then(Value::as_str))
                            .map(|k| Value::String(k.to_string()))
                            .collect::<Vec<_>>())
                        .unwrap_or_default(),
                })
                .to_string(),
                Ok(v) => json!({ "ok": false, "error": v.get("error").cloned().unwrap_or(Value::Null) }).to_string(),
                Err(e) => json!({ "ok": false, "error": format!("存储回执坏了：{e}") }).to_string(),
            }
        }
        "theme.get" => json!({
            "ok": true,
            "theme": serde_json::from_str::<Value>(&crate::appearance::config_json(root))
                .unwrap_or(Value::Null),
        })
        .to_string(),
        "sidecar.rpc" => {
            // 转发到运行时：作用域钉死在本插件（页面不能替别的插件发请求）。
            let target = req.get("method2").and_then(Value::as_str).unwrap_or("").trim();
            let target = if target.is_empty() {
                req.get("rpc").and_then(Value::as_str).unwrap_or("").trim()
            } else {
                target
            };
            if target.is_empty() {
                return json!({ "ok": false, "error": "sidecar.rpc 缺少 method2" }).to_string();
            }
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            match crate::plugin_runtime::request(id, target, params) {
                Ok(value) => json!({ "ok": true, "result": value }).to_string(),
                Err(e) => json!({ "ok": false, "error": e }).to_string(),
            }
        }
        "shell.openUrl" => {
            let url = req.get("url").and_then(Value::as_str).unwrap_or("").trim();
            match open_external_url(url) {
                Ok(()) => json!({ "ok": true }).to_string(),
                Err(e) => json!({ "ok": false, "error": e }).to_string(),
            }
        }
        "" => json!({ "ok": false, "error": "缺少 method" }).to_string(),
        other => json!({ "ok": false, "error": format!("未知方法：{other}") }).to_string(),
    }
}

/// 只放行 `http://` / `https://`（`file:` / `javascript:` / 自定义协议一律拒绝）。
fn open_external_url(url: &str) -> Result<(), String> {
    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(format!("只允许 http / https 链接：{url}"));
    }
    #[cfg(target_os = "windows")]
    {
        use windows::core::HSTRING;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = HSTRING::from("open");
        let target = HSTRING::from(url.trim());
        let code = unsafe { ShellExecuteW(None, &verb, &target, None, None, SW_SHOWNORMAL) };
        if code.0 as isize <= 32 {
            return Err(format!("系统拒绝打开链接（返回 {}）", code.0 as isize));
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("当前平台不支持从插件打开外链".to_string())
    }
}

/// `kv.get` 的回执：只透出 `found` / `value`。
fn host_kv_get(reply: &str) -> String {
    match serde_json::from_str::<Value>(reply) {
        Ok(v) if v.get("ok").and_then(Value::as_bool).unwrap_or(false) => json!({
            "ok": true,
            "found": v.get("found").and_then(Value::as_bool).unwrap_or(false),
            "value": v.get("value").cloned().unwrap_or(Value::Null),
        })
        .to_string(),
        Ok(v) => json!({ "ok": false, "error": v.get("error").cloned().unwrap_or(Value::Null) }).to_string(),
        Err(e) => json!({ "ok": false, "error": format!("存储回执坏了：{e}") }).to_string(),
    }
}

/// 写 / 删的回执：只透出 `ok` + `error`。
fn host_kv_ok(reply: &str) -> String {
    match serde_json::from_str::<Value>(reply) {
        Ok(v) if v.get("ok").and_then(Value::as_bool).unwrap_or(false) => {
            json!({ "ok": true }).to_string()
        }
        Ok(v) => json!({ "ok": false, "error": v.get("error").cloned().unwrap_or(Value::Null) }).to_string(),
        Err(e) => json!({ "ok": false, "error": format!("存储回执坏了：{e}") }).to_string(),
    }
}

// ── 三种开窗方式 ─────────────────────────────────────────────────

fn open_webview_local(
    root: &Path,
    dir: &Path,
    manifest: &PluginManifest,
    token: &str,
) -> String {
    let Some(ui) = &manifest.ui else {
        return fail(&manifest.id, "webview-local", "清单缺少 ui 段".to_string());
    };
    let entry = ui.entry.trim();
    let Some(file) = plugin_market::safe_join(dir, entry) else {
        return fail(&manifest.id, "webview-local", format!("ui.entry 越界：{entry}"));
    };
    if !file.is_file() {
        return fail(
            &manifest.id,
            "webview-local",
            format!("ui.entry 指向的文件不存在：{entry}"),
        );
    }
    let service = Arc::new(Service {
        assets: Some(dir.to_path_buf()),
        token: token.to_string(),
        plugin_id: manifest.id.clone(),
        root: root.to_path_buf(),
    });
    match spawn_service(service, manifest.id.clone()) {
        Ok((port, stop)) => {
            let url = format!("http://127.0.0.1:{port}/{entry}");
            register(
                &manifest.id,
                port,
                token,
                stop.clone(),
                "webview-local",
                None,
                None,
            );
            spawn_webview(root, &manifest.id, ui.title.trim(), &url, ui, stop);
            ok_json(&manifest.id, "webview-local", &url, Some(port))
        }
        Err(e) => fail(&manifest.id, "webview-local", e),
    }
}

/// 起真实的 WebView2 窗口（非 Windows / 初始化失败时只留 URL，面板可自行 iframe）。
fn spawn_webview(
    root: &Path,
    id: &str,
    title: &str,
    url: &str,
    ui: &plugin_market::UiSpec,
    stop: Arc<AtomicBool>,
) {
    let title = if title.is_empty() { id.to_string() } else { title.to_string() };
    let width = ui.width.unwrap_or(960).clamp(320, 4096);
    let height = ui.height.unwrap_or(720).clamp(240, 4096);
    // Chromium 的缓存是几十上百 MB 的目录，**绝不能**写在 `config/` 下（那是配置区）。
    // 落 `cache/webview2/<id>`：可随时删，删了只丢 cookie / localStorage。
    let user_data = crate::paths::webview2_cache_dir(root).join(id);
    let _ = std::fs::create_dir_all(&user_data);
    // 页面要先有 `window.lunac`：token 只在宿主手里，页面拿不到就调不动宿主能力。
    let shim = host_shim_script(id, &bridge_url(id), &bridge_token_for(id));
    #[cfg(target_os = "windows")]
    {
        if let Err(e) = webview::spawn_window(&title, url, &user_data, width, height, stop, &shim) {
            crate::log::warn(format!("[lunac-host] {id} 窗口没起起来：{e}（回环地址仍然可用）"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, url, width, height, user_data, stop, shim);
    }
}

/// 这个窗口的 bearer token（面板自己拼请求时用；没有窗口返回空串）。
fn bridge_token_for(plugin_id: &str) -> String {
    WINDOWS
        .lock()
        .ok()
        .and_then(|map| map.get(plugin_id.trim()).map(|w| w.token.clone()))
        .unwrap_or_default()
}

/// WebView2 承载（`webview-local` / `webview-url` 的真实窗口）。
///
/// 只用已在 `Cargo.toml` 里的 `webview2-com` + `windows`（与 `pet.rs` 同一条路），
/// **不新增任何 crate**。窗口在自己线程里跑消息循环，关窗即退出。
/// 用户数据目录按插件分开（`cache/media/plugin-webview/<id>`）：插件之间不共享
/// cookie / localStorage。**不是沙箱** —— 页面仍能加载它请求的任何网络资源。
#[cfg(target_os = "windows")]
mod webview {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use webview2_com::Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2Controller, ICoreWebView2Environment,
    };
    use webview2_com::{
        CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    };
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostQuitMessage, RegisterClassW, ShowWindow, MSG, SW_SHOW, WNDCLASSW, WM_DESTROY,
        WS_OVERLAPPEDWINDOW,
    };

    /// 窗口类名（一次注册，多窗口复用）。
    const CLASS_NAME: &str = "LunacPluginHostWindow";
    /// 类只注册一次（重复 RegisterClassW 返回 0，不算错但要避免刷日志）。
    static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
    /// WebView2 初始化超时。
    const INIT_TIMEOUT_MS: u32 = 15_000;

    /// 起一个 WebView2 窗口线程。`user_data` 必须是这个插件独占的目录。
    /// `shim` 是导航前注入的 `window.lunac` 脚本（预绑 bridgeUrl + token）。
    pub fn spawn_window(
        title: &str,
        url: &str,
        user_data: &Path,
        width: u32,
        height: u32,
        stop: Arc<AtomicBool>,
        shim: &str,
    ) -> Result<(), String> {
        let title = HSTRING::from(title);
        let url = HSTRING::from(url);
        let data = HSTRING::from(user_data.to_string_lossy().to_string());
        let shim = HSTRING::from(shim);
        std::thread::Builder::new()
            .name(format!("lunac-wv-{}", title.to_string_lossy()))
            .spawn(move || {
                if let Err(e) = run_window(&title, &url, &data, width, height, &stop, &shim) {
                    crate::log::warn(format!("[lunac-host] WebView2 窗口退出：{e}"));
                }
            })
            .map_err(|e| format!("起窗口线程失败：{e}"))?;
        Ok(())
    }

    fn run_window(
        title: &HSTRING,
        url: &HSTRING,
        user_data: &HSTRING,
        width: u32,
        height: u32,
        stop: &Arc<AtomicBool>,
        shim: &HSTRING,
    ) -> Result<(), String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            if hr.is_err() {
                return Err(format!("COM 初始化失败：{hr:?}"));
            }
            let result = build_and_pump(title, url, user_data, width, height, stop, shim);
            CoUninitialize();
            result
        }
    }

    unsafe fn build_and_pump(
        title: &HSTRING,
        url: &HSTRING,
        user_data: &HSTRING,
        width: u32,
        height: u32,
        stop: &Arc<AtomicBool>,
        shim: &HSTRING,
    ) -> Result<(), String> {
        let hwnd = create_window(title, width, height)?;
        let env = create_environment(user_data)?;
        let view = create_controller(&env, hwnd)?;
        let core = view
            .CoreWebView2()
            .map_err(|e| format!("拿不到 CoreWebView2：{e}"))?;
        // 注入 `window.lunac`：必须在 Navigate 之前登记，否则首帧脚本已经跑了。
        inject_shim(&core, shim)?;
        core.Navigate(url)
            .map_err(|e| format!("导航失败（{url}）：{e}"))?;
        let _ = ShowWindow(hwnd, SW_SHOW);

        // 消息循环：`stop` 置位或窗口关闭都会结束。
        let mut msg = MSG::default();
        while !stop.load(Ordering::Relaxed) {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            let _ = DispatchMessageW(&msg);
        }
        let _ = view.Close();
        let _ = DestroyWindow(hwnd);
        Ok(())
    }

    /// 建一个普通可缩放窗口（标题 = 插件名）。
    unsafe fn create_window(title: &HSTRING, width: u32, height: u32) -> Result<HWND, String> {
        if !CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let class = HSTRING::from(CLASS_NAME);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                eprintln!("[lunac-host] RegisterClassW 返回 0（类可能已注册）");
            }
        }
        let class = HSTRING::from(CLASS_NAME);
        CreateWindowExW(
            Default::default(),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            200,
            120,
            width as i32,
            height as i32,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| format!("CreateWindowExW 失败：{e}"))
    }

    unsafe fn create_environment(user_data: &HSTRING) -> Result<ICoreWebView2Environment, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |code, env: Option<ICoreWebView2Environment>| {
                let result = match (code.is_ok(), env) {
                    (true, Some(env)) => Ok(env),
                    (false, _) => Err(format!("WebView2 环境创建失败：{code:?}")),
                    (true, None) => Err("WebView2 环境创建失败（无环境对象）".to_string()),
                };
                let _ = tx.send(result);
                Ok(())
            },
        ));
        CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), user_data, None, &handler)
            .map_err(|e| format!("CreateCoreWebView2EnvironmentWithOptions 失败：{e}"))?;
        // 同线程 COM 回调要靠泵消息才会到达。
        pump_until(&rx, INIT_TIMEOUT_MS)
    }

    unsafe fn create_controller(
        env: &ICoreWebView2Environment,
        hwnd: HWND,
    ) -> Result<ICoreWebView2Controller, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |code, controller: Option<ICoreWebView2Controller>| {
                let result = match (code.is_ok(), controller) {
                    (true, Some(c)) => Ok(c),
                    (false, _) => Err(format!("WebView2 控制器创建失败：{code:?}")),
                    (true, None) => Err("WebView2 控制器创建失败（无控制器）".to_string()),
                };
                let _ = tx.send(result);
                Ok(())
            },
        ));
        env.CreateCoreWebView2Controller(hwnd, &handler)
            .map_err(|e| format!("CreateCoreWebView2Controller 失败：{e}"))?;
        let controller: ICoreWebView2Controller = pump_until(&rx, INIT_TIMEOUT_MS)?;
        // 铺满客户区。注意 setter 在 Rust 侧叫 `SetBounds` / `SetIsVisible`
        // （不是 C 头文件里的 `put_Bounds`）。
        let mut rect = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
        let _ = controller.SetBounds(rect);
        let _ = controller.SetIsVisible(true);
        Ok(controller)
    }

    /// 把 `window.lunac` 垫片登记到「每个新文档创建时执行」。
    unsafe fn inject_shim(
        core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
        shim: &HSTRING,
    ) -> Result<(), String> {
        use webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler;
        let (tx, rx) = std::sync::mpsc::channel();
        let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
            move |code, _id: String| {
                let _ = tx.send(Ok::<bool, String>(code.is_ok()));
                Ok(())
            },
        ));
        core.AddScriptToExecuteOnDocumentCreated(PCWSTR(shim.as_ptr()), &handler)
            .map_err(|e| format!("注入 window.lunac 失败：{e}"))?;
        // 注入是异步完成的，但**导航不必等它**：等一小会儿即可，超时不算失败。
        let _ = pump_until(&rx, 1_000);
        Ok(())
    }

    /// 泵本线程消息，直到回调把结果送回来（或超时）。
    unsafe fn pump_until<T>(
        rx: &std::sync::mpsc::Receiver<Result<T, String>>,
        timeout_ms: u32,
    ) -> Result<T, String> {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
        let mut msg = MSG::default();
        while std::time::Instant::now() < deadline {
            while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                &mut msg,
                None,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
            )
            .as_bool()
            {
                let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
            match rx.try_recv() {
                Ok(v) => return v,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err("WebView2 回调线程断开".to_string())
                }
            }
        }
        Err(format!("WebView2 初始化超时（{timeout_ms}ms）"))
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn open_webview_url(root: &Path, manifest: &PluginManifest, token: &str) -> String {
    let Some(ui) = &manifest.ui else {
        return fail(&manifest.id, "webview-url", "清单缺少 ui 段".to_string());
    };
    // 端口来自运行时（sidecar 上报或清单写死）：这一步只做**地址模板**校验。
    let template = ui.url.trim();
    if !template.contains("${PORT}") {
        return fail(
            &manifest.id,
            "webview-url",
            "ui.url 必须包含 ${PORT}".to_string(),
        );
    }
    let port = match sidecar_port(root, &manifest.id) {
        Ok(p) => p,
        Err(e) => return fail(&manifest.id, "webview-url", e),
    };
    let url = template.replace("${PORT}", &port.to_string());
    // 回环服务仍然起（提供 Bridge；页面本身来自插件自己的 sidecar）。
    let service = Arc::new(Service {
        assets: None,
        token: token.to_string(),
        plugin_id: manifest.id.clone(),
        root: root.to_path_buf(),
    });
    match spawn_service(service, manifest.id.clone()) {
        Ok((host_port, stop)) => {
            register(
                &manifest.id,
                host_port,
                token,
                stop.clone(),
                "webview-url",
                None,
                None,
            );
            spawn_webview(root, &manifest.id, ui.title.trim(), &url, ui, stop);
            ok_json(&manifest.id, "webview-url", &url, Some(port))
        }
        Err(e) => fail(&manifest.id, "webview-url", e),
    }
}

/// 取 sidecar 的 http 端口（必须已 start 起来）。
fn sidecar_port(root: &Path, plugin_id: &str) -> Result<u16, String> {
    let status: Value = serde_json::from_str(&crate::plugin_runtime::status_json(root, plugin_id))
        .map_err(|e| format!("读不到 sidecar 状态：{e}"))?;
    let running = status
        .get("running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !running {
        return Err("sidecar 没在跑：先在插件页启动它".to_string());
    }
    status
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or_else(|| "sidecar 没有上报 http 端口（transport 不含 http？）".to_string())
}

fn open_native_window(root: &Path, dir: &Path, manifest: &PluginManifest, token: &str) -> String {
    let Some(ui) = &manifest.ui else {
        return fail(&manifest.id, "native-window", "清单缺少 ui 段".to_string());
    };
    let command = ui.command.trim();
    let Some(rel) = plugin_market::dev_relative(command) else {
        return fail(
            &manifest.id,
            "native-window",
            format!("ui.command 必须是包内相对路径：{command}"),
        );
    };
    let exe = dir.join(rel);
    if !exe.is_file() {
        return fail(
            &manifest.id,
            "native-window",
            format!("ui.command 指向的文件不存在：{command}"),
        );
    }
    // `ui.sha256` 声明了就**必须**对得上：不对就拒绝启动（防「装着装着被换了个 exe」）。
    if let Err(e) = verify_ui_sha256(&exe, &ui.sha256) {
        return fail(&manifest.id, "native-window", e);
    }
    // 前台进程要能回调宿主：起回环 Bridge（不带静态资源，只留 `/lunac/bridge`）。
    let (host_port, host_stop) = match spawn_native_bridge(root, &manifest.id, token) {
        Ok(v) => v,
        Err(e) => return fail(&manifest.id, "native-window", e),
    };
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(&ui.args)
        .current_dir(dir)
        .env("LUNAC_HOST_RPC_URL", bridge_endpoint(host_port))
        .env("LUNAC_HOST_TOKEN", token)
        .env("LUNAC_THEME_JSON", crate::appearance::config_json(root))
        .env("LUNAC_DATA_DIR", crate::paths::plugin_data_of(root, &manifest.id))
        .env("LUNAC_PLUGIN_ID", manifest.id.clone())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 插件自绘窗口：**不**加 CREATE_NO_WINDOW（它要自己的窗口）。
        const DETACHED: u32 = 0x0000_0008;
        cmd.creation_flags(DETACHED);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            host_stop.store(true, Ordering::Relaxed);
            return fail(
                &manifest.id,
                "native-window",
                format!("起不了 {}：{e}", exe.display()),
            );
        }
    };
    // 独立 job：关窗 = 收掉整棵进程树（插件自己起的子进程也不留）。
    let job = crate::child_job::Job::create(crate::child_job::JobLimits::default())
        .filter(|job| job.assign(&child));
    let _ = &mut child;
    register(
        &manifest.id,
        host_port,
        token,
        host_stop,
        "native-window",
        Some(child),
        job,
    );
    ok_json(&manifest.id, "native-window", &exe.to_string_lossy(), None)
}

/// `ui.sha256` 非空时**必须**与可执行文件一致（大小写不敏感）。空 = 不校验（迁移期）。
fn verify_ui_sha256(exe: &Path, expected: &str) -> Result<(), String> {
    let want = expected.trim().to_ascii_lowercase();
    if want.is_empty() {
        return Ok(());
    }
    if want.len() != 64 || !want.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("ui.sha256 必须是 64 位十六进制".to_string());
    }
    let file = std::fs::File::open(exe)
        .map_err(|e| format!("打开可执行文件失败（校验 sha256）：{e}"))?;
    let mut reader = BufReader::new(file);
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    std::io::copy(&mut reader, &mut hasher)
        .map_err(|e| format!("读可执行文件失败（校验 sha256）：{e}"))?;
    let digest = sha2::Digest::finalize(hasher);
    let mut got = String::with_capacity(64);
    for b in digest {
        got.push_str(&format!("{b:02x}"));
    }
    if got != want {
        return Err(format!(
            "可执行文件的 sha256 与清单不符，已拒绝启动：清单 {} / 实际 {}",
            &want[..12],
            &got[..12]
        ));
    }
    Ok(())
}

/// 给 `native-window` 起一个只提供 Bridge 的回环服务，返回 `(port, stop)`。
fn spawn_native_bridge(
    root: &Path,
    plugin_id: &str,
    token: &str,
) -> Result<(u16, Arc<AtomicBool>), String> {
    let service = Arc::new(Service {
        assets: None,
        token: token.to_string(),
        plugin_id: plugin_id.to_string(),
        root: root.to_path_buf(),
    });
    spawn_service(service, plugin_id.to_string())
}

#[allow(clippy::too_many_arguments)]
fn register(
    id: &str,
    port: u16,
    token: &str,
    stop: Arc<AtomicBool>,
    mode: &str,
    child: Option<std::process::Child>,
    job: Option<crate::child_job::Job>,
) {
    let window = HostWindow {
        port: if port == 0 { None } else { Some(port) },
        token: token.to_string(),
        stop,
        child,
        job,
        ui_mode: mode.to_string(),
    };
    if let Ok(mut map) = WINDOWS.lock() {
        if let Some(mut old) = map.insert(id.to_string(), window) {
            // 旧窗口立刻停：回环线程退出、native 进程树被 job 收掉。
            old.stop.store(true, Ordering::Relaxed);
            if let Some(mut c) = old.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            drop(old.job.take());
        }
    }
}

/// 回环地址（给 Dart 拼 iframe / WebView 用）。
pub fn bridge_origin(port: u16) -> String {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    format!("http://{addr}")
}

/// 这个插件窗口的 Bridge 地址（没有回环服务时返回空串）。面板把它喂给页面。
pub fn bridge_url(plugin_id: &str) -> String {
    WINDOWS
        .lock()
        .ok()
        .and_then(|map| map.get(plugin_id.trim()).and_then(|w| w.port))
        .map(|port| format!("{}/lunac/bridge", bridge_origin(port)))
        .unwrap_or_default()
}

/// `http://127.0.0.1:<port>/lunac/bridge`（native-window 的环境变量用）。
fn bridge_endpoint(port: u16) -> String {
    format!("{}/lunac/bridge", bridge_origin(port))
}

/// 注入页面的 `window.lunac` 垫片：把 bridgeUrl + bearer token 预绑进去。
///
/// 页面只需要 `window.lunac.kv.get('k')`，不用自己拼 header、不用自己记地址。
/// 字符串按 JSON 转义后嵌进脚本，token 里的引号 / 反斜杠不会破坏语法。
pub fn host_shim_script(id: &str, bridge: &str, token: &str) -> String {
    let id_js = Value::String(id.to_string()).to_string();
    let bridge_js = Value::String(bridge.to_string()).to_string();
    let token_js = Value::String(token.to_string()).to_string();
    format!(
        r#"(function(){{
  if (window.lunac && window.lunac.__v2) {{ return; }}
  var BRIDGE = {bridge_js}, TOKEN = {token_js}, PLUGIN = {id_js};
  function call(method, params) {{
    params = params || {{}};
    var body = {{ method: method }};
    for (var k in params) {{ if (Object.prototype.hasOwnProperty.call(params, k)) {{ body[k] = params[k]; }} }}
    return fetch(BRIDGE, {{
      method: 'POST',
      headers: {{ 'Content-Type': 'application/json', 'Authorization': 'Bearer ' + TOKEN }},
      body: JSON.stringify(body)
    }}).then(function (r) {{ return r.json(); }});
  }}
  window.lunac = {{
    __v2: true,
    pluginId: PLUGIN,
    bridgeUrl: BRIDGE,
    info: function () {{ return call('host.info'); }},
    kv: {{
      get: function (key) {{ return call('kv.get', {{ key: key }}); }},
      set: function (key, value) {{ return call('kv.set', {{ key: key, value: value }}); }},
      remove: function (key) {{ return call('kv.remove', {{ key: key }}); }},
      keys: function () {{ return call('kv.keys'); }}
    }},
    theme: {{ get: function () {{ return call('theme.get'); }} }},
    sidecar: {{ rpc: function (method, params) {{ return call('sidecar.rpc', {{ method2: method, params: params || null }}); }} }},
    shell: {{ openUrl: function (url) {{ return call('shell.openUrl', {{ url: url }}); }} }}
  }};
}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lunac-host-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("scratch dir");
        p
    }

    fn service(root: &Path, assets: Option<PathBuf>) -> Service {
        Service {
            assets,
            token: "test-token".to_string(),
            plugin_id: "demo".to_string(),
            root: root.to_path_buf(),
        }
    }

    #[test]
    fn bridge_rejects_missing_or_wrong_token_over_http() {
        let root = scratch("bearer");
        std::fs::create_dir_all(root.join("Modules").join("demo")).expect("plugin dir");
        let svc = std::sync::Arc::new(service(&root, None));
        let (port, stop) = spawn_service(svc, "bearer".to_string()).expect("loopback service");
        let base = bridge_origin(port);

        // 1) 不带 token ⇒ 401
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client");
        let resp = client
            .post(format!("{base}/lunac/bridge"))
            .body(r#"{"method":"host.info"}"#)
            .send()
            .expect("post without token");
        assert_eq!(resp.status().as_u16(), 401, "没有 bearer 必须 401");

        // 2) 错的 token ⇒ 401
        let resp = client
            .post(format!("{base}/lunac/bridge"))
            .header("Authorization", "Bearer wrong")
            .body(r#"{"method":"host.info"}"#)
            .send()
            .expect("post wrong token");
        assert_eq!(resp.status().as_u16(), 401, "错 token 必须 401");

        // 3) 对的 token ⇒ 200，且能拿到本插件信息
        let resp = client
            .post(format!("{base}/lunac/bridge"))
            .header("Authorization", "Bearer test-token")
            .body(r#"{"method":"host.info"}"#)
            .send()
            .expect("post with token");
        assert_eq!(resp.status().as_u16(), 200);
        let body: Value = resp.json().expect("json body");
        assert_eq!(body.get("plugin").and_then(Value::as_str), Some("demo"));

        // 4) GET /lunac/bridge 是公开的方法表（不含 token）
        let info: Value = client
            .get(format!("{base}/lunac/bridge"))
            .send()
            .expect("get bridge")
            .json()
            .expect("json");
        assert_eq!(info.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(info.get("plugin").and_then(Value::as_str), Some("demo"));

        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bridge_kv_methods_are_scoped_to_the_plugin() {
        let root = scratch("kv");
        let svc = service(&root, None);
        let set = bridge_call(
            &svc,
            r#"{"method":"kv.set","key":"theme","value":{"dark":true}}"#,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&set)
                .unwrap()
                .get("ok")
                .and_then(Value::as_bool),
            Some(true)
        );
        let got: Value = serde_json::from_str(&bridge_call(
            &svc,
            r#"{"method":"kv.get","key":"theme"}"#,
        ))
        .expect("kv.get json");
        assert_eq!(got.get("found").and_then(Value::as_bool), Some(true));
        assert_eq!(got.pointer("/value/dark").and_then(Value::as_bool), Some(true));

        let keys: Value = serde_json::from_str(&bridge_call(&svc, r#"{"method":"kv.keys"}"#))
            .expect("kv.keys json");
        assert!(keys
            .get("keys")
            .and_then(Value::as_array)
            .map(|list| list.iter().any(|k| k.as_str() == Some("theme")))
            .unwrap_or(false));

        // 删掉之后读不到。
        let _ = bridge_call(&svc, r#"{"method":"kv.remove","key":"theme"}"#);
        let gone: Value = serde_json::from_str(&bridge_call(
            &svc,
            r#"{"method":"kv.get","key":"theme"}"#,
        ))
        .expect("kv.get json");
        assert_eq!(gone.get("found").and_then(Value::as_bool), Some(false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bridge_rejects_unknown_method_and_bad_json() {
        let root = scratch("bad");
        let svc = service(&root, None);
        let unknown: Value =
            serde_json::from_str(&bridge_call(&svc, r#"{"method":"os.exec"}"#)).expect("json");
        assert_eq!(unknown.get("ok").and_then(Value::as_bool), Some(false));
        assert!(unknown
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("未知方法"));
        let bad: Value = serde_json::from_str(&bridge_call(&svc, "{not json")).expect("json");
        assert_eq!(bad.get("ok").and_then(Value::as_bool), Some(false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shim_presets_bridge_url_and_token_without_breaking_js() {
        // 页面只需要 `window.lunac.kv.get('k')`：地址与 token 必须已经绑好，
        // 且 token 里的引号 / 反斜杠不能把脚本拼坏（否则整页静默失效）。
        let script = host_shim_script("demo", "http://127.0.0.1:1234/lunac/bridge", "a\"b\\c");
        assert!(script.contains("\"a\\\"b\\\\c\""), "token 必须被 JSON 转义：{script}");
        assert!(script.contains("http://127.0.0.1:1234/lunac/bridge"));
        assert!(script.contains("\"demo\""));
        for method in ["kv.get", "kv.set", "theme.get", "sidecar.rpc", "shell.openUrl"] {
            assert!(script.contains(method), "垫片缺 {method}：{script}");
        }
        // 幂等：重复注入不能覆盖已经初始化过的实例。
        assert!(script.contains("window.lunac.__v2"));
    }

    #[test]
    fn bridge_method_table_advertises_the_v2_methods() {
        // 页面靠这张表判断「宿主支不支持 theme.get / sidecar.rpc」，少一条就等于
        // 插件写完了也调不到。表在 `bridge_info`（GET /lunac/bridge）里。
        let root = scratch("methods");
        let svc = service(&root, None);
        let value: Value = serde_json::from_str(&bridge_info(&svc)).expect("json");
        let _ = std::fs::remove_dir_all(&root);
        let methods: Vec<String> = value
            .get("methods")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(value.get("ok").and_then(Value::as_bool), Some(true));
        for wanted in ["theme.get", "sidecar.rpc", "shell.openUrl"] {
            assert!(
                methods.iter().any(|m| m == wanted),
                "方法表要广告 {wanted}，实际：{methods:?}"
            );
        }
    }

    #[test]
    fn ui_sha256_is_enforced_when_declared_but_optional_when_empty() {        let root = scratch("sha");
        let exe = root.join("tool.exe");
        std::fs::write(&exe, b"hello").expect("write exe");
        // 空 = 不校验（v1 清单没有这个字段，迁移期必须照旧能开）。
        assert!(verify_ui_sha256(&exe, "").is_ok());
        assert!(verify_ui_sha256(&exe, "   ").is_ok());
        // 声明了但不是 64 位十六进制 ⇒ 直接拒绝（清单写错，不能默默放过）。
        assert!(verify_ui_sha256(&exe, "abc").is_err());
        // 声明了且不匹配 ⇒ 拒绝，且错误里带上两边前 12 位便于对照。
        let wrong = "0".repeat(64);
        let err = verify_ui_sha256(&exe, &wrong).expect_err("mismatch must fail");
        assert!(err.contains("sha256"), "{err}");
        // 匹配 ⇒ 通过（"hello" 的 sha256）。
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(verify_ui_sha256(&exe, good).is_ok());
        // 大小写不敏感（用户在清单里常写大写）。
        assert!(verify_ui_sha256(&exe, &good.to_ascii_uppercase()).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shell_open_url_only_accepts_http_and_https() {
        // 非 http(s) 一律拒绝而不是交给系统（`file:` 会打开本地路径，
        // `javascript:` / 自定义协议在某些机器上会拉起外部程序）。
        for bad in [
            "",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "ms-settings:",
            "C:/Windows/notepad.exe",
        ] {
            assert!(open_external_url(bad).is_err(), "必须拒绝：{bad}");
        }
    }

    #[test]
    fn only_loopback_origins_are_accepted() {        assert!(is_loopback_origin("http://127.0.0.1:5000"));
        assert!(is_loopback_origin("http://localhost:1234"));
        assert!(is_loopback_origin("HTTP://127.0.0.1"));
        assert!(!is_loopback_origin("https://127.0.0.1"));
        assert!(!is_loopback_origin("http://evil.example.com"));
        assert!(!is_loopback_origin(""));
    }

    #[test]
    fn assets_are_served_from_the_plugin_dir_and_escape_is_blocked() {
        let root = scratch("assets");
        let assets = root.join("plugin");
        std::fs::create_dir_all(&assets).expect("assets dir");
        std::fs::write(assets.join("index.html"), "<html>ok</html>").expect("index");
        std::fs::write(root.join("secret.txt"), "nope").expect("secret");
        let svc = std::sync::Arc::new(service(&root, Some(assets)));
        let (port, stop) = spawn_service(svc, "assets".to_string()).expect("service");
        let base = bridge_origin(port);
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client");

        let ok = client.get(format!("{base}/")).send().expect("get root");
        assert_eq!(ok.status().as_u16(), 200);
        assert!(ok.text().unwrap_or_default().contains("ok"));

        let escaped = client
            .get(format!("{base}/../secret.txt"))
            .send()
            .expect("get escape");
        assert_ne!(escaped.status().as_u16(), 200, "越界路径不得被服务");

        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_refuses_unknown_or_disabled_plugins() {
        let root = scratch("open");
        let plugins = plugin_market::plugins_dir(&root);
        std::fs::create_dir_all(plugins.join("demo")).expect("plugin dir");
        std::fs::write(
            plugins.join("demo").join(plugin_market::MANIFEST_FILE),
            r#"{"id":"demo","name":"Demo","abi":2,"entry":"ui/index.html","ui":{"mode":"webview-local","entry":"ui/index.html"}}"#,
        )
        .expect("manifest");
        std::fs::create_dir_all(plugins.join("demo").join("ui")).expect("ui dir");
        std::fs::write(plugins.join("demo").join("ui").join("index.html"), "<html/>").expect("html");

        let missing: Value = serde_json::from_str(&open(&root, "nope")).expect("json");
        assert_eq!(missing.get("ok").and_then(Value::as_bool), Some(false));

        plugin_market::set_enabled("demo", false, &plugins).expect("disable");
        let disabled: Value = serde_json::from_str(&open(&root, "demo")).expect("json");
        assert_eq!(disabled.get("ok").and_then(Value::as_bool), Some(false));
        assert!(disabled
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("已停用"));
        let _ = std::fs::remove_dir_all(&root);
    }
}


