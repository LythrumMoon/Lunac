// core-agent/src/mcp/transport.rs
// 传输层：Streamable HTTP 通道（`HttpChannel`）、标准撤销通道（`ReverseChannel`）、客户端 GET SSE 流与断线重连、OAuth 令牌接入。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::io::{BufRead, BufReader};
use std::path::{PathBuf};
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value};

use crate::log;
use crate::mcp_oauth;

use super::*;


/// 为 `auth: oauth` 的服务器拿一份可用令牌：文件里有就按需刷新，没有就走一次浏览器授权。
///
/// 令牌文件的位置从 `LUNAC_MCP_FILE` 推（同目录的 `mcp-tokens.json`）⇒ 不新增环境变量。
/// `LUNAC_MCP_FILE` 没给（独立烟测）时 OAuth 不可用 —— 如实报错，不悄悄降级成匿名请求。
pub(super) fn acquire_oauth(cfg: &ServerConfig) -> Result<OAuthState, String> {
    let mcp_file = std::env::var(MCP_FILE_ENV).ok();
    let path = mcp_oauth::store_path(mcp_file.as_deref())
        .ok_or("配了 auth: oauth，但没有配置文件路径，令牌无处可存")?;
    let key = cfg.name.clone();
    let tokens = match mcp_oauth::load(&path, &key) {
        Some(t) => mcp_oauth::ensure_fresh(&path, &key, t),
        None => {
            let t = mcp_oauth::authorize(&cfg.url, mcp_oauth::INTERACTIVE_TIMEOUT)?;
            if let Err(e) = mcp_oauth::store(&path, &key, &t) {
                // 存不下只是「下次启动要重新授权」，不因为这个把服务器整台丢掉
                elog!("[agent] MCP OAuth：{} 的令牌写不进 {path:?}（{e}）—— 本次会话可用", cfg.name);
            }
            t
        }
    };
    Ok(OAuthState { path, key, tokens })
}

// ── 单条连接 ───────────────────────────────────────────────────────

pub(super) enum Kind {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        rx: Receiver<Value>,
        /// 进程树句柄（CMD-028 P2）：`npx …` 底下是 `node` 孙进程，`Drop` 时一并收掉。
        #[allow(dead_code)]
        tree: crate::process_tree::ProcessTree,
    },
    Http(HttpTransport),
}

pub(super) struct HttpTransport {
    /// 跨线程共享的传输句柄：主线程（POST 请求-响应）+ 反向线程（GET 流 / 服务端请求处理）。
    pub(super) channel: Arc<HttpChannel>,
    /// 反向通道句柄（GET 独立 SSE 流 + 服务端请求处理）。`None` = 没装 sampling 钩子、或
    /// 握手后开流那一组线程没起来（那时服务端不会发 sampling —— 我们没声明该能力）。
    pub(super) reverse: Option<ReverseChannel>,
}

/// 远端 HTTP 服务器的**可跨线程共享**传输句柄。
///
/// 为什么要把 `client` / `url` / `headers` / `session` / `oauth` 从 `Bridge` 里抽出来：
/// 客户端 GET 独立 SSE 流要有一条**常驻线程**（长连接），它拿不到主线程那条 `&mut Bridge`
/// （同 `run_review_fork` 的「桥归主线程所有」约束）⇒ 只能共享一个 `Arc` 句柄。
/// `session` 与 `oauth` 会被两条线程写（请求回包可能带会话头、反向线程回包可能触发 401
/// 刷新），故各自包 `Mutex`；`client` / `url` / `headers` 只读，无需锁。
pub(super) struct HttpChannel {
    /// 请求-响应主路径用的 client（默认 `CALL_TIMEOUT`）。
    pub(super) post: reqwest::blocking::Client,
    /// **不设总超时**的 client，专供长连接 GET SSE 流 —— 用带 180s 超时的 client 会让流每
    /// 180s 被 reqwest 掐断（那是给单次请求的预算，不是给长连接的）。
    pub(super) stream: reqwest::blocking::Client,
    pub(super) url: String,
    pub(super) headers: Vec<(String, String)>,
    /// `initialize` 回包给的 `Mcp-Session-Id`，后续每个请求都要带回去。
    pub(super) session: Mutex<Option<String>>,
    /// `auth: oauth` 时的令牌管理（`static` 时为 `None`，只用 `headers`）。
    pub(super) oauth: Mutex<Option<OAuthState>>,
}

/// 一台远端服务器的 OAuth 令牌状态。
pub(super) struct OAuthState {
    /// 令牌文件（`config\mcp-tokens.json`，与 `mcp.json` 同级）。
    pub(super) path: PathBuf,
    /// 在令牌文件里的键 —— 用**服务器名**，与 `mcp.json` 里那条一一对应。
    pub(super) key: String,
    pub(super) tokens: mcp_oauth::Tokens,
}

impl OAuthState {
    /// 401 之后刷新令牌并落盘。**绝不开浏览器** —— 走到这里是在一次工具调用途中。
    pub(super) fn refresh(&mut self) -> Result<(), String> {
        let fresh = mcp_oauth::refresh(&self.tokens)?;
        if let Err(e) = mcp_oauth::store(&self.path, &self.key, &fresh) {
            // 写盘失败不该让这一次调用黄掉，但这台服务器下次启动会再走一遍浏览器授权
            elog!("[agent] MCP OAuth：刷新后的令牌写不进去（{e}）—— 本次会话仍然可用");
        }
        self.tokens = fresh;
        Ok(())
    }
}

impl HttpChannel {
    /// 在一条已建好的请求上补齐三样东西：静态 `headers`、会话头、OAuth 的 `Authorization`。
    ///
    /// OAuth 模式下**忽略配置里静态的 `Authorization` 头**（同一个头出现两份会被服务器拒，
    /// 而以令牌为准才是用户配 `auth: oauth` 的本意）；其余自定义头照常带。
    pub(super) fn build(
        &self,
        mut req: reqwest::blocking::RequestBuilder,
    ) -> reqwest::blocking::RequestBuilder {
        let oauth_on = self.oauth.lock().map(|o| o.is_some()).unwrap_or(false);
        for (k, v) in &self.headers {
            if oauth_on && k.eq_ignore_ascii_case("authorization") {
                continue;
            }
            req = req.header(k.as_str(), v.as_str());
        }
        if let Ok(s) = self.session.lock() {
            if let Some(s) = s.as_ref() {
                req = req.header("mcp-session-id", s.as_str());
            }
        }
        if let Ok(o) = self.oauth.lock() {
            if let Some(oa) = o.as_ref() {
                if !oa.tokens.access_token.is_empty() {
                    req = req.header("authorization", format!("Bearer {}", oa.tokens.access_token));
                }
            }
        }
        req
    }

    /// 记住回包里的 `Mcp-Session-Id`（可能正是这一条回包新给的）。
    pub(super) fn remember_session(&self, resp: &reqwest::blocking::Response) {
        if let Some(s) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            if let Ok(mut g) = self.session.lock() {
                *g = Some(s.to_string());
            }
        }
    }

    /// 组装并发出一次 POST（静态头 + 会话头 + OAuth 授权头）。
    pub(super) fn post_json(
        &self,
        body: &Value,
        timeout: Option<Duration>,
    ) -> Result<reqwest::blocking::Response, String> {
        let payload = serde_json::to_string(body).map_err(|e| e.to_string())?;
        let mut req = self
            .post
            .post(&self.url)
            .header("content-type", "application/json")
            // 规范要求同时接受两种回包（服务器二选一）
            .header("accept", "application/json, text/event-stream")
            .body(payload);
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        self.build(req).send().map_err(|e| format!("请求失败: {e}"))
    }

    /// POST 并在 401 时（**仅 OAuth 模式**）刷新令牌后原样重发一次，返回**尚未读 body** 的响应。
    ///
    /// 401 只在 OAuth 模式下重试：先刷新令牌（**不开浏览器**）再原样重发；刷新不出来就如实
    /// 报错 —— 用户重启 agent 时会重新走一遍浏览器授权。
    pub(super) fn post_start(
        &self,
        body: &Value,
        timeout: Option<Duration>,
    ) -> Result<reqwest::blocking::Response, String> {
        let mut resp = self.post_json(body, timeout)?;
        if resp.status().as_u16() == 401 && self.refresh_oauth()? {
            resp = self.post_json(body, timeout)?;
        }
        Ok(resp)
    }

    /// 刷新 OAuth 令牌；非 OAuth 模式返回 `false`（此时不该重发）。
    pub(super) fn refresh_oauth(&self) -> Result<bool, String> {
        let mut g = self
            .oauth
            .lock()
            .map_err(|_| "OAuth 状态已损坏".to_string())?;
        match g.as_mut() {
            Some(oa) => {
                oa.refresh()?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// 打开客户端 **GET 独立 SSE 流**（服务端主动推送通道）。401 时刷新令牌重试一次。
    ///
    /// **不设总超时**（长连接），也不解析 body —— 由 `read_stream` 逐行读。服务器不支持时
    /// 按规范回 405 / 404，交由调用方判停（不重连）。
    pub(super) fn open_stream(&self) -> Result<reqwest::blocking::Response, String> {
        let mut resp = self
            .build(self.stream.get(&self.url).header("accept", "text/event-stream"))
            .send()
            .map_err(|e| format!("GET 流失败: {e}"))?;
        if resp.status().as_u16() == 401 && self.refresh_oauth()? {
            resp = self
                .build(self.stream.get(&self.url).header("accept", "text/event-stream"))
                .send()
                .map_err(|e| format!("GET 流重试失败: {e}"))?;
        }
        Ok(resp)
    }
}

/// 一条**服务端→客户端**反向请求（带 `method` + `id`，如 `sampling/createMessage`）。
pub(super) struct ReverseJob {
    pub(super) method: String,
    pub(super) id: Value,
    pub(super) params: Option<Value>,
}

/// 一条 HTTP 桥的反向通道句柄：GET SSE 流线程 + 服务端请求处理线程。
pub(super) struct ReverseChannel {
    /// 把服务端请求投给处理线程（主线程 POST 路径与 GET 流线程都用它）。
    pub(super) tx: mpsc::Sender<ReverseJob>,
    /// 收尾标志：Drop 时置真 ⇒ 流线程不再重连、退避 sleep 尽快醒。
    pub(super) stop: Arc<AtomicBool>,
}

/// 起反向通道的两条常驻线程，返回其句柄。
///
/// 处理线程（串行）：接服务端请求 → `answer_server_request`（内含采样钩子：高底线审批卡 +
/// 成本护栏）→ 另发一次 POST 回 JSON-RPC response。**审批卡等用户的时间在这里**，与任何
/// 一次 `tools/call` 无关（这是「180s 边界」的解法）。
///
/// 流线程（常驻）：读客户端 GET 独立 SSE 流（`stream_loop`），把服务端请求转给处理线程。
pub(super) fn start_reverse_channel(
    channel: Arc<HttpChannel>,
    handler: SamplingHandler,
    name: String,
) -> ReverseChannel {
    let (tx, rx) = mpsc::channel::<ReverseJob>();
    let stop = Arc::new(AtomicBool::new(false));

    // ① 处理线程（一个服务器的多个反向请求**串行**：不会同时弹两张卡）
    let worker_name = name.clone();
    let worker_ch = channel.clone();
    thread::spawn(move || {
        let mut none_elicit: Option<ElicitHandler> = None;
        let mut sampling = Some(handler);
        while let Ok(job) = rx.recv() {
            let reply = answer_server_request(
                &job.method,
                job.id,
                job.params.as_ref(),
                &[],
                &mut none_elicit,
                &mut sampling,
            );
            if let Err(e) = worker_ch.post_start(&reply, None) {
                elog!("[agent] MCP {worker_name}：回服务端请求失败（{e}）");
            }
        }
    });

    // ② 流线程
    let stream_stop = stop.clone();
    let stream_tx = tx.clone();
    thread::spawn(move || stream_loop(channel, stream_tx, stream_stop, name));

    ReverseChannel { tx, stop }
}

/// GET 独立 SSE 流的常驻读取：断线退避重连、心跳容忍、401 重建（见 `HttpChannel::open_stream`）。
pub(super) fn stream_loop(
    channel: Arc<HttpChannel>,
    tx: mpsc::Sender<ReverseJob>,
    stop: Arc<AtomicBool>,
    name: String,
) {
    let mut attempt: u32 = 0;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match channel.open_stream() {
            Ok(resp) => {
                let status = resp.status();
                if status.as_u16() == 404 || status.as_u16() == 405 {
                    // 规范允许服务器对客户端 GET 回 405（不支持该通道）—— 就此停手、**不重连**，
                    // 否则会对不支持的服务器无限重连。
                    log::info(format!(
                        "MCP {name}: 服务器不支持客户端 GET SSE 流（HTTP {}），反向推送不可用",
                        status.as_u16()
                    ));
                    return;
                }
                if !status.is_success() {
                    log::warn(format!(
                        "MCP {name}: GET SSE 流被拒（HTTP {}），{}s 后重连",
                        status.as_u16(),
                        stream_retry_delay(attempt).as_secs()
                    ));
                } else {
                    attempt = 0;
                    read_stream(resp, &tx, &stop, &name);
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    log::warn(format!(
                        "MCP {name}: GET SSE 流结束，{}s 后重连",
                        stream_retry_delay(attempt).as_secs()
                    ));
                }
            }
            Err(e) => log::warn(format!("MCP {name}: 打开 GET SSE 流失败（{e}），稍后重连")),
        }
        let delay = stream_retry_delay(attempt);
        attempt = attempt.saturating_add(1);
        sleep_interruptible(delay, &stop);
    }
}

/// 读一条 GET SSE 流直到结束（服务器关闭 / 网络断 / stop）。**心跳容忍**：SSE 注释行
/// （`:` 开头）/ 空行 / `keep-alive` 只被解码器忽略，既不算事件、也不会让本循环退出。
pub(super) fn read_stream(
    resp: reqwest::blocking::Response,
    tx: &mpsc::Sender<ReverseJob>,
    stop: &AtomicBool,
    name: &str,
) {
    let mut reader = BufReader::new(resp);
    let mut dec = SseDecoder::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return, // 服务器关闭了流
            Ok(_) => {}
            Err(e) => {
                log::warn(format!("MCP {name}: 读 GET SSE 流出错（{e}）"));
                return;
            }
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(msg) = dec.feed_line(&line) {
            if let Some(m) = msg.get("method").and_then(Value::as_str) {
                if let Some(id) = msg.get("id").cloned() {
                    let job = ReverseJob {
                        method: m.to_string(),
                        id,
                        params: msg.get("params").cloned(),
                    };
                    if tx.send(job).is_err() {
                        return; // 处理线程没了（桥在收尾）
                    }
                }
                // 无 id 的是通知：GET 流上的协议通知，按规范忽略
            }
            // GET 流上不该出现「对我们的响应」（我们不在它上面发请求）—— 忽略
        }
    }
}

/// 退避时长：`基数 × 2^attempt`，封顶 `STREAM_RETRY_MAX`。
pub(super) fn stream_retry_delay(attempt: u32) -> Duration {
    let shift = attempt.min(8);
    let base = STREAM_RETRY_BASE.as_millis() as u64;
    let ms = (base << shift).min(STREAM_RETRY_MAX.as_millis() as u64);
    Duration::from_millis(ms)
}

/// 可被打断的 sleep：每 `STREAM_RETRY_TICK` 醒一次看 `stop`，让收尾不必干等整段退避。
pub(super) fn sleep_interruptible(total: Duration, stop: &AtomicBool) {
    let deadline = std::time::Instant::now() + total;
    while std::time::Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let remain = deadline.saturating_duration_since(std::time::Instant::now());
        thread::sleep(remain.min(STREAM_RETRY_TICK));
    }
}

/// 处理一次服务端 `elicitation/create`（入参 = `{message, requestedSchema}`）。
/// 返回回包的 `result`：`{action:"accept", content:{…}}` / `{action:"decline"}` / `{action:"cancel"}`。
///
/// 由**宿主**（`main.rs`）提供 —— 弹卡与等用户输入要走审批通道，那是宿主层的职责，
/// 传输层只负责把结果塞回 JSON-RPC 回包（见 `handle_server_request`）。
pub type ElicitHandler = Box<dyn FnMut(&Value) -> Value>;

/// 处理一次服务端 `sampling/createMessage`（入参 = MCP `CreateMessageRequest` 的 `params`）。
///
/// 返回 `Ok(result)` = MCP `CreateMessageResult`（`{role, content, model, stopReason?}`）；
/// `Err(说明)` = 拒绝（关闭 / 超单次 token 预算 / 超会话次数上限 / 模型调用失败）——
/// 会被包成带这段说明的 JSON-RPC error 回给服务端，服务端因此拿得到清晰原因。
///
/// 由**宿主**（`main.rs`）提供，理由同 [`ElicitHandler`]：反向调用模型要走既有模型调用入口
/// 与成本闸（预算 / 次数 / 归因），那是宿主层职责；传输层只负责把结果塞回 JSON-RPC 回包。
///
/// **必须 `Send`**：HTTP 路径的钩子会被移交给**反向处理线程**（见 `start_reverse_channel`），
/// 于是审批卡等用户的时间与任何一次 `tools/call` 解耦。
pub type SamplingHandler = Box<dyn FnMut(&Value) -> Result<Value, String> + Send>;

/// 为**某台**服务器构造一个 [`SamplingHandler`]。
///
/// · `server` = 服务器名，供审批卡显示「是谁在借你的模型」；
/// · `via_http` = 这条请求是不是经 **HTTP 反向通道**（POST 响应 SSE 流 / GET 独立 SSE 流）到达的
///   —— 前端据此渲染**警告样式**的卡，与 stdio 路径的常规卡区分开（见 `main.rs` 的
///   `open_sampling_approval`）。
///
/// **每台一份**：钩子是 `Box<dyn FnMut>`，捕获各自的服务器名与传输，不能跨桥共享同一份。
pub type SamplingFactoryFn = fn(&str, bool) -> Option<SamplingHandler>;
