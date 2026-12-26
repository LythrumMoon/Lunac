// core-agent/src/http.rs
// 共享 HTTP 客户端 / 本地模型调用（CMD-028 Wave 4，2026-12-27，P1-28）。
//
// 为什么要有这一层：全仓原来有 **9 个**地方各自 `Client::builder()` + 硬写 `.no_proxy()`，
// 超时、重定向、连接复用全靠每处自己记着。两个真实后果：
//   ① **回环判定写死**：本地模型通道（判定 / 路由 / 抽取 / 改写 / 预筛 / 预审 / 策展）一律
//      `.no_proxy()`，即使 `LUNAC_LOCAL_MODEL_URL` 指向的是远端 —— 用户配的代理被静默绕过。
//      反过来，`WebFetch` / `image` / `mcp_oauth` 这三处**没写** `.no_proxy()`，撞上「本机
//      回环 + 用户开了系统代理」就连不上（reqwest 在 Windows 上读 `ProxyEnable` 却不认
//      `ProxyOverride` 绕过表）。
//   ② **每次调用新建一个 client**：每次都要重握手 / 重跑 TLS，本地模型通道上这些开销直接
//      吃掉 1.5s 判定预算的一大截。
//
// 所以这里只做两件事：
//   · `is_loopback_url` + `blocking_client` / `blocking_client_with`：按 URL **决定**要不要
//     `.no_proxy()`。
//   · 缓存：`OnceLock` 按「(kind, 是否回环)」缓存 8 个 client。为什么不是
//     `HashMap<url, …>`：关键只有「用途 × 回环」两个维度，`OnceLock` 数组足够，还省掉锁与
//     key 分配。（`reqwest::blocking::Client` 是 `Clone` 的，clone 只是 Arc 计数 —— 见
//     registry 里 `blocking/client.rs:60`。）
//
// 一个刻意的**不**共享：`Cfg` 的流式主 client 仍由 `main.rs::build_http_client` 建 —— 它背后
// 挂的是「思考形态降级」与每请求可变的总超时，与这里的固定用途不同类。但它同样调
// `is_loopback_url` 判定代理（唯一真相源）。

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 端点是否指向**本机回环**（`no_proxy` 的唯一判据）。
///
/// `reqwest` 在 Windows 上会读系统代理（`ProxyEnable` / `ProxyServer`）却**不认**
/// `ProxyOverride` 绕过表 ⇒ 到 `http://127.0.0.1:11434` 的请求也会被塞进代理。本机服务
/// 一律不经代理（代理转发不了 loopback），远端端点则**保持**系统代理（那正是用户配代理的目的）。
///
/// 解析只做到「够用」：容忍 `http(s)://`、userinfo、端口、IPv6 字面量、路径 / 查询串 / 片段；
/// host 命中 `localhost`（大小写不敏感）、`127.0.0.0/8`、`::1` 才算回环。
/// `localhost.example.com` 这类名字**不算** —— 它是真远端（见单测）。
pub fn is_loopback_url(url: &str) -> bool {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    // 只看 authority：去掉路径 / 查询串 / 片段
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // 去掉 userinfo（`user:pass@host`）
    let host_port = authority.rsplit_once('@').map(|(_, hp)| hp).unwrap_or(authority);
    let host = match host_port.strip_prefix('[') {
        // IPv6 字面量：`[::1]:8000` ⇒ `::1`
        Some(inner) => inner.split_once(']').map(|(h, _)| h).unwrap_or(inner),
        // 域名 / IPv4：冒号后面一定是端口（域名里不会有冒号）
        None => host_port.split(':').next().unwrap_or(""),
    };
    // 容忍 `localhost.` 这种绝对域名写法
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost" || host == "::1" || is_ipv4_loopback(&host)
}

/// `127.0.0.0/8`（点分四段、首段 127）。
fn is_ipv4_loopback(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4 && parts[0] == "127" && parts[1..].iter().all(|p| p.parse::<u8>().is_ok())
}

/// 用途标签：决定缓存槽位（**不是** HTTP 语义，纯粹为了「一个用途一个 client」）。
///
/// `Fetch` / `Image` / `OAuth` 三个变体由 `tools.rs`、`image.rs`、`mcp_oauth.rs` 用；
/// 这里保留它们的文档与超时口径，是「全仓只有一处代理判定」的一部分。
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// 本地模型通道（判定 / 路由 / 抽取 / 改写 / 预筛 / 预审 / 策展）：1 个 token 级的短请求。
    LocalModel,
    /// `WebFetch` 类网页抓取（带重定向上限）。
    Fetch,
    /// 图片下载（只取小图，不吃几十 MB 的响应体）。
    Image,
    /// OAuth 元数据 / token 交换。
    OAuth,
}

/// 每个用途的默认超时。调用方要别的时长就用 [`blocking_client_with`]。
#[allow(dead_code)]
pub fn default_timeout(kind: Kind) -> Duration {
    match kind {
        // 与 `LOCAL_DECIDE_TIMEOUT` 同量级：这类请求都是「回一个词」，超了就该放弃。
        Kind::LocalModel => Duration::from_millis(3_000),
        Kind::Fetch => Duration::from_secs(30),
        Kind::Image => Duration::from_secs(20),
        Kind::OAuth => Duration::from_secs(30),
    }
}

/// 槽位下标：`kind` × 「是否回环」。
fn slot(kind: Kind, loopback: bool) -> usize {
    let k = match kind {
        Kind::LocalModel => 0,
        Kind::Fetch => 1,
        Kind::Image => 2,
        Kind::OAuth => 3,
    };
    k * 2 + usize::from(loopback)
}

/// 8 个槽位。存 `Result` 而不是 `Client`：**失败也要记住**，否则每次调用都要重试一次
/// TLS / 解析器初始化（那是几百毫秒级的，正好吃掉判定预算）。
///
/// 每个槽位带一个 epoch：`refresh_clients()` 只递增全局 epoch，下一次取用时发现
/// 版本不一致就重建 —— DNS / 代理配置变化（或 AI 窗口关闭）不需要重启整个进程。
static SLOTS: [Mutex<Option<(u64, Result<reqwest::blocking::Client, String>)>>; 8] = [
    Mutex::new(None),
    Mutex::new(None),
    Mutex::new(None),
    Mutex::new(None),
    Mutex::new(None),
    Mutex::new(None),
    Mutex::new(None),
    Mutex::new(None),
];

/// 当前 client 缓存代次。`refresh_clients()` 递增它。
static CLIENT_EPOCH: AtomicU64 = AtomicU64::new(0);

/// 丢弃所有缓存的 HTTP client（连同它们内部的 DNS / 连接池）。
///
/// 在 AI 窗口关闭、代理设置变化、或 agent 收到 `network_refresh` 时调用：下一次
/// 请求会重新建 client、重新解析 DNS，用户不必重启整个 Lunac。
pub fn refresh_clients() {
    CLIENT_EPOCH.fetch_add(1, Ordering::AcqRel);
}

/// 结构性配置（重定向策略等），每个槽位只建一次，故用一个闭包参数表达。
type Configure = fn(reqwest::blocking::ClientBuilder) -> reqwest::blocking::ClientBuilder;

fn build(
    kind: Kind,
    loopback: bool,
    timeout: Duration,
    cfg: Option<Configure>,
) -> Result<reqwest::blocking::Client, String> {
    let mut b = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10));
    if loopback {
        // 见 `is_loopback_url` 的注释：只有回环才禁代理。
        b = b.no_proxy();
    }
    if let Some(cfg) = cfg {
        b = cfg(b);
    }
    b.build()
        .map_err(|e| format!("建 HTTP client 失败（{kind:?}, loopback={loopback}）：{e}"))
}

/// 取该用途的共享 client（首次调用时建，之后整进程复用）。
///
/// `url` 只用来判定「要不要禁代理」——**不是**缓存 key，别指望按 host 分池。
#[allow(dead_code)]
pub fn blocking_client(kind: Kind, url: &str) -> Result<reqwest::blocking::Client, String> {
    blocking_client_with(kind, url, default_timeout(kind), None)
}

/// 同上，但自定义超时与 builder 调整（重定向策略等）。
///
/// ⚠️ 自定义形态**不进缓存**（配置是函数指针，没法当 key）：这类调用点本来就少（`WebFetch`
/// 的重定向上限、定向抽帧），每次新建可以接受；**代理判定照旧走同一个真相源**。
pub fn blocking_client_with(
    kind: Kind,
    url: &str,
    timeout: Duration,
    cfg: Option<Configure>,
) -> Result<reqwest::blocking::Client, String> {
    let loopback = is_loopback_url(url);
    if cfg.is_none() && timeout == default_timeout(kind) {
        let epoch = CLIENT_EPOCH.load(Ordering::Acquire);
        let mut guard = SLOTS[slot(kind, loopback)]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((cached_epoch, cached)) = guard.as_ref() {
            if *cached_epoch == epoch {
                return cached.clone();
            }
        }
        let built = build(kind, loopback, timeout, None);
        *guard = Some((epoch, built.clone()));
        return built;
    }
    build(kind, loopback, timeout, cfg)
}

// ── 本地模型（OpenAI 兼容 `/v1/chat/completions`）──────────────────
//
// 余下的本地通道模块（`memory_candidates` / `second_review`；CMD-085 已删掉决策 / 路由 /
// 改写 / 预筛 / 策展五类负收益切片）此前各自拼一遍 URL、建一遍 client、
// 解一遍 `choices[0].message.content`。收敛到这里之后，「回环禁代理」只剩一个实现。

/// 从响应里取**第一个 choice 的 content 文本**。
///
/// 不复用 `serde_json::Value` 让调用方自己钻：7 个模块要的都是同一段字符串。
pub fn local_chat_content(v: &serde_json::Value) -> Result<String, String> {
    v.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "响应里没有 choices[0].message.content".to_string())
}

/// 向本地模型端点发一次 `/v1/chat/completions`，返回 `choices[0].message.content`。
///
/// `body` 由调用方给全（`model` / `messages` / `grammar` / `max_tokens` 都不同），这里只负责
/// 「URL 拼接 + 代理判定 + 超时 + 状态码 + JSON 解析」这几件重复到不能再重复的事。
pub fn local_chat_completion(
    base_url: &str,
    body: &serde_json::Value,
    timeout: Duration,
) -> Result<String, String> {
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let client = blocking_client_with(Kind::LocalModel, &url, timeout, None)?;
    let resp = client
        .post(&url)
        .json(body)
        .send()
        .map_err(|e| format!("连不上本地模型（{url}）：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("本地模型 HTTP {}", resp.status()));
    }
    let v: serde_json::Value = resp.json().map_err(|e| format!("本地模型响应不是 JSON：{e}"))?;
    local_chat_content(&v)
}

// ── 本地模型共享通道 / 配置（CMD-085）──────────────────────────────
//
// 原先这些原语住在 `decide.rs`（本地「只读预筛」决策层）。CMD-085 删掉了那个**负收益**
// 的决策模块，但 `second_review.rs`（第二模型预审）与 `memory_candidates.rs`（记忆候选抽取）
// 仍按原样复用同一套「回环端点配置 + 进程级非阻塞通道 + 超时闸」。为保持这两个模块**逐字节
// 不变**，原语搬到这里，`main.rs` 里只留一个最小的 `decide` 兼容别名把路径接回去。
// 决策本身（RUN/SKIP、预热、能力路由、查询改写、安全预筛）已全部随 CMD-085 移除。

/// 本地端点单次调用的默认时限（判定的历史口径；预审 / 抽取各自另有更宽的硬上限）。
pub const LOCAL_DECIDE_TIMEOUT: Duration = Duration::from_millis(3_000);

/// 「本地模型通道忙」的哨兵错误：拿不到槽时返回它，调用方折成 busy-skip（立即跳过、不排队）。
pub const BUSY_SKIP: &str = "busy-skip";

/// 认得的最大槽数：再大只会把每槽上下文摊得更薄，不是这套调用形态需要的。
pub const MAX_LOCAL_SLOTS: usize = 4;

/// 本地端点的并发槽数；`0` = 尚未初始化（见 [`channel_slots`]）。
static LOCAL_CHANNEL_SLOTS: AtomicUsize = AtomicUsize::new(0);

/// 已在飞的本地请求数（预审 / 抽取 / 预热共用这一道闸）。
static LOCAL_CHANNEL_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// 测试专用：串行化**所有**会碰本地通道锁的单测（锁是进程级静态量，而 `cargo test` 默认并行）。
/// **生产代码不使用**。
#[cfg(test)]
pub(crate) static TEST_CHANNEL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 通道槽的持有凭证；`drop` 即归还一个槽。
pub struct LocalChannelGuard;

impl Drop for LocalChannelGuard {
    fn drop(&mut self) {
        LOCAL_CHANNEL_IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 本地端点的并发槽数（`LUNAC_LOCAL_MODEL_SLOTS`；缺省 / 非法 / 超上限 ⇒ 1）。
pub fn channel_slots() -> usize {
    let cur = LOCAL_CHANNEL_SLOTS.load(Ordering::Acquire);
    if cur != 0 {
        return cur;
    }
    let n = std::env::var("LUNAC_LOCAL_MODEL_SLOTS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| (1..=MAX_LOCAL_SLOTS).contains(n))
        .unwrap_or(1);
    // 并发初始化无害：两个线程算出的都是同一个值。
    let _ = LOCAL_CHANNEL_SLOTS.compare_exchange(0, n, Ordering::AcqRel, Ordering::Acquire);
    LOCAL_CHANNEL_SLOTS.load(Ordering::Acquire)
}

/// **非阻塞**获取一个本地槽：`Some` = 拿到了；`None` = 槽已占满 ⇒ 调用方立即跳过，不排队。
pub fn try_acquire_local_channel() -> Option<LocalChannelGuard> {
    let limit = channel_slots();
    loop {
        let cur = LOCAL_CHANNEL_IN_FLIGHT.load(Ordering::Acquire);
        if cur >= limit {
            return None;
        }
        if LOCAL_CHANNEL_IN_FLIGHT
            .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Some(LocalChannelGuard);
        }
    }
}

/// 运行 `f` 并给它一个截止时间。超时 / 耗时超限 ⇒ `Err`。
///
/// 这不是真抢占：它只能在 `f` 返回之后判「有没有超时」。阻塞式 HTTP 调用仍应由那次调用
/// 自带超时；本函数是第二道闸，兜住「调用没设超时」或「本地进程卡死但连接还在」。
pub fn within_deadline<T>(limit: Duration, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let t0 = Instant::now();
    let out = f()?;
    let used = t0.elapsed();
    if used > limit {
        return Err(format!("决策超时：用了 {}ms（上限 {}ms）", used.as_millis(), limit.as_millis()));
    }
    Ok(out)
}

/// `LUNAC_LOCAL_DECIDE` 是否开启（默认**关**）。进程内读一次并缓存（env 生命周期内不变）。
///
/// CMD-085 之后仍由 `memory_candidates.rs` 复用这一开关（见其模块头注释）。
pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        crate::log::is_truthy(&std::env::var("LUNAC_LOCAL_DECIDE").unwrap_or_default())
    })
}

/// 摊销周期 K（`LUNAC_LOCAL_DECIDE_K`，默认 5；非法 / 0 ⇒ 默认）。进程内读一次并缓存。
pub fn amortize_k() -> u64 {
    static K: OnceLock<u64> = OnceLock::new();
    *K.get_or_init(|| parse_k(std::env::var("LUNAC_LOCAL_DECIDE_K").ok().as_deref()))
}

/// 解析 K：非空且 `> 0` 的十进制才算数，其余（缺省 / 非法 / 0）回默认。
fn parse_k(v: Option<&str>) -> u64 {
    const DEFAULT_K: u64 = 5;
    v.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|k| *k > 0)
        .unwrap_or(DEFAULT_K)
}

/// 本地模型后端配置（OpenAI 兼容端点、回环、显式禁代理）。
#[derive(Debug, Clone)]
pub struct LocalHttpConfig {
    /// 端点根，如 `http://127.0.0.1:8080`（**不带** `/v1/...`）。
    pub base_url: String,
    /// 模型名（llama-server 只认它自己加载的那一个，随便填一个非空串即可）。
    pub model: String,
    /// 单次调用的 HTTP 超时。
    pub timeout: Duration,
}

impl LocalHttpConfig {
    /// 从环境变量读：`LUNAC_LOCAL_MODEL_URL`（必填）与 `LUNAC_LOCAL_MODEL_NAME`（缺省 `local`）。
    /// **没配 URL ⇒ `None`** —— 调用方据此整层透明关闭。
    pub fn from_env() -> Option<Self> {
        let url = std::env::var("LUNAC_LOCAL_MODEL_URL").ok()?;
        let url = url.trim().to_string();
        if url.is_empty() {
            return None;
        }
        let model = std::env::var("LUNAC_LOCAL_MODEL_NAME").unwrap_or_else(|_| "local".into());
        Some(LocalHttpConfig { base_url: url, model, timeout: LOCAL_DECIDE_TIMEOUT })
    }
}

// ── 错误分类 / 指数退避（A6）────────────────────────────────────

/// 用户能理解的错误大类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// 网络 / DNS / 代理 / TLS。
    NetworkDns,
    /// 模型鉴权、配额、限流。
    ModelAuthQuota,
    /// 工具执行、权限、路径。
    ToolExecution,
    /// 归不进上面三类。
    Unknown,
}

impl ErrorCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCategory::NetworkDns => "network_dns",
            ErrorCategory::ModelAuthQuota => "model_auth_quota",
            ErrorCategory::ToolExecution => "tool_execution",
            ErrorCategory::Unknown => "unknown",
        }
    }
}

/// 分类后的错误：先说人话，原始 stderr / 命令留在 `technical`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorReport {
    pub category: ErrorCategory,
    pub summary: &'static str,
    pub suggestion: &'static str,
    pub technical: String,
}

/// 按关键词分类（大小写不敏感，先命中先算）。顺序与前端 `errorClassification`
/// 保持一致：网络类必须先于「工具」类，否则 “connection timed out” 会被路径规则吃掉。
pub fn classify_error(raw: &str) -> ErrorReport {
    let technical = raw.trim().to_string();
    let haystack = technical.to_lowercase();
    let hit = |needles: &[&str]| needles.iter().any(|needle| haystack.contains(needle));

    let category = if hit(&[
        "dns",
        "name resolution",
        "getaddrinfo",
        "enotfound",
        "eai_again",
        "connection refused",
        "connection reset",
        "econnrefused",
        "econnreset",
        "etimedout",
        "timed out",
        "timeout",
        "超时",
        "network",
        "网络",
        "proxy",
        "代理",
        "certificate",
        "tls",
        "连不上",
        "无法连接",
    ]) {
        ErrorCategory::NetworkDns
    } else if hit(&[
        "401",
        "403",
        "429",
        "unauthorized",
        "invalid api key",
        "invalid_api_key",
        "authentication",
        "鉴权",
        "api key",
        "quota",
        "rate limit",
        "限流",
        "额度",
        "余额",
        "overloaded",
        "529",
        "model not found",
    ]) {
        ErrorCategory::ModelAuthQuota
    } else if hit(&[
        "tool",
        "工具",
        "permission denied",
        "eacces",
        "access denied",
        "权限",
        "enoent",
        "no such file",
        "路径",
        "文件不存在",
        "command failed",
        "exit code",
        "stderr",
    ]) {
        ErrorCategory::ToolExecution
    } else {
        ErrorCategory::Unknown
    };

    let (summary, suggestion) = match category {
        ErrorCategory::NetworkDns => (
            "网络/DNS 连接异常",
            "检查网络与代理设置后重试；改过代理配置可关闭并重开 AI 窗口刷新连接。",
        ),
        ErrorCategory::ModelAuthQuota => (
            "模型鉴权/配额/限流",
            "确认密钥与模型配置，稍后重试或切换到其它模型。",
        ),
        ErrorCategory::ToolExecution => (
            "工具执行/权限/路径异常",
            "展开技术详情查看命令与输出，确认路径和权限后重试。",
        ),
        ErrorCategory::Unknown => (
            "请求未完成",
            "稍后重试；持续失败请展开技术详情并反馈给维护者。",
        ),
    };
    ErrorReport {
        category,
        summary,
        suggestion,
        technical,
    }
}

/// 指数退避（A6）：500ms → 1s → 2s → 4s，随后封顶 4s，叠加 ±12.5% 抖动。
///
/// 抖动由 attempt 决定（同一进程内可复现），避免多个并发重试在同一毫秒撞车，
/// 也让单测不必依赖随机数。
/// Batch 2B：主循环改用 2s → 5s → 10s 的固定瞬时退避表；本函数保留作通用退避原语与单测覆盖。
#[allow(dead_code)]
pub fn backoff_delay_ms(attempt: usize) -> u64 {
    const BASE_MS: u64 = 500;
    const MAX_MS: u64 = 4_000;
    let shift = attempt.saturating_sub(1).min(3) as u32;
    let exponential = BASE_MS.saturating_mul(1u64 << shift).min(MAX_MS);
    let span = (exponential / 8).max(1);
    let seed = (attempt as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .rotate_left(17);
    let offset = seed % span;
    exponential
        .saturating_sub(span / 2)
        .saturating_add(offset)
        .min(MAX_MS + MAX_MS / 8)
}

// ── 测试 ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// 回环判定：这批必须为真 —— 用户把端点指到本机是最常见的部署形态。
    #[test]
    fn loopback_hosts_are_recognised() {
        for u in [
            "http://127.0.0.1:11434/v1/chat/completions",
            "http://127.0.0.1",
            "http://127.1.2.3:8080/v1",
            "https://localhost:8443/v1/messages",
            "http://LOCALHOST/v1",
            "http://localhost./v1",
            "http://[::1]:1234/v1",
            "http://user:pass@127.0.0.1:9999/x",
            "127.0.0.1:11434/v1", // 没有 scheme 也要认得
        ] {
            assert!(is_loopback_url(u), "{u} 应判为回环");
        }
    }

    /// 真远端（含**名字里带 localhost** 的域名）必须保持系统代理 —— 误判会让用户配的代理失效。
    #[test]
    fn remote_hosts_are_not_loopback() {
        for u in [
            "https://api.anthropic.com/v1/messages",
            "http://localhost.example.com/v1",
            "http://notlocalhost/v1",
            "http://10.0.0.5:8080/v1",
            "http://192.168.1.1/v1",
            "http://127.0.0.256/v1", // 不是合法点分四段
            "http://example.com/127.0.0.1",
            "https://[2001:db8::1]:443/v1",
        ] {
            assert!(!is_loopback_url(u), "{u} 不该判为回环");
        }
    }

    /// 共享 client 能建出来并且可复用（`OnceLock` 路径不 panic、失败也能记住）。
    #[test]
    fn shared_client_builds_per_kind_and_loopback_flag() {
        for kind in [Kind::LocalModel, Kind::Fetch, Kind::Image, Kind::OAuth] {
            for url in ["http://127.0.0.1:1/v1", "https://example.com/v1"] {
                let a = blocking_client(kind, url);
                let b = blocking_client(kind, url);
                match (a, b) {
                    (Ok(x), Ok(y)) => drop((x, y)),
                    (Err(e1), Err(e2)) => assert_eq!(e1, e2, "失败也要被缓存住（同一条错误）"),
                    _ => panic!("同一个槽位两次调用结论必须一致"),
                }
            }
        }
        // 自定义形态不进缓存，但同样能建。
        let c = blocking_client_with(
            Kind::Fetch,
            "https://example.com/",
            Duration::from_secs(5),
            Some(|b| b.redirect(reqwest::redirect::Policy::limited(3))),
        );
        assert!(c.is_ok());
    }

    /// A6：三类错误各自归类，原始文本原样保留给「技术详情」。
    #[test]
    fn errors_are_classified_into_friendly_categories() {
        let network = classify_error("connect error: failed to lookup address (getaddrinfo ENOTFOUND api.test)");
        assert_eq!(network.category, ErrorCategory::NetworkDns);
        assert_eq!(network.summary, "网络/DNS 连接异常");
        assert!(network.technical.contains("ENOTFOUND"));

        let model = classify_error("HTTP 429 Too Many Requests: rate limit exceeded");
        assert_eq!(model.category, ErrorCategory::ModelAuthQuota);

        let auth = classify_error("401 Unauthorized: invalid api key");
        assert_eq!(auth.category, ErrorCategory::ModelAuthQuota);

        let tool = classify_error("Bash failed with exit code 1: permission denied (EACCES)");
        assert_eq!(tool.category, ErrorCategory::ToolExecution);

        let unknown = classify_error("something odd happened");
        assert_eq!(unknown.category, ErrorCategory::Unknown);
        assert_eq!(unknown.summary, "请求未完成");
    }

    /// A6：500ms 起步、指数增长、4s 封顶，抖动不改变量级。
    #[test]
    fn backoff_is_exponential_jittered_and_capped() {
        let first = backoff_delay_ms(1);
        assert!((430..=570).contains(&first), "第一次约 500ms，实际 {first}");
        for attempt in 2..=4 {
            let value = backoff_delay_ms(attempt);
            let base = 500u64 << (attempt - 1);
            assert!(
                value >= base - base / 8 && value <= base + base / 8 + 1,
                "attempt={attempt} 应在 {base}ms 附近，实际 {value}"
            );
        }
        assert_eq!(backoff_delay_ms(99), backoff_delay_ms(99), "抖动必须可复现");
        assert!(backoff_delay_ms(99) <= 4_500, "4s 封顶");
        assert!(backoff_delay_ms(1) < backoff_delay_ms(2));
        assert!(backoff_delay_ms(2) < backoff_delay_ms(3));
    }

    /// 刷新只换代次：后续请求仍能正常建 client（旧 client 由使用者自然释放）。
    #[test]
    fn refresh_clients_rebuilds_the_cache_without_panicking() {
        let before = blocking_client(Kind::Fetch, "https://example.com/");
        assert!(before.is_ok());
        refresh_clients();
        let after = blocking_client(Kind::Fetch, "https://example.com/");
        assert!(after.is_ok());
        refresh_clients();
    }

    /// 响应解包：缺 `choices` / `content` 时给可读错误，不 panic。
    #[test]
    fn local_chat_content_unwraps_and_reports_missing() {
        let ok = serde_json::json!({
            "choices": [{ "message": { "content": "RUN" } }]
        });
        assert_eq!(local_chat_content(&ok).unwrap(), "RUN");
        assert!(local_chat_content(&serde_json::json!({})).is_err());
        assert!(local_chat_content(&serde_json::json!({"choices": []})).is_err());
        assert!(local_chat_content(&serde_json::json!({
            "choices": [{ "message": { "content": null } }]
        }))
        .is_err());
    }
}
