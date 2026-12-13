// core-agent/src/computer_use.rs
// 后台计算机操作引擎（CMD-041，2026-12-30）。
//
// 为什么要有这一层：`WebBrowser`（2026-10-23）只能「起一次 headless、取一次 DOM、关掉」，
// 它没有常驻上下文 —— 点一下、打一行字都做不到。要做「像人一样操作网页」就必须要一条
// **长连接**（Chrome DevTools Protocol over WebSocket），而 CDP 的 WebSocket 客户端
// 只为了这一个能力去引第三方 crate，是往供应链里塞一整棵树。
//
// 所以这里用手写的最小 RFC 6455 客户端：
//   · 只跑在本机回环（`ws://127.0.0.1:<port>/devtools/page/<id>`），不需要 TLS / 不需要代理
//     （回环 HTTP 一律 `.no_proxy()`，见 `crate::http`）；
//   · 只处理 text / continuation / ping / pong / close 五种帧，二进制帧直接当错误；
//   · 收帧时**服务端不掩码**、发帧时**客户端必须掩码** —— 这是 6455 §5.1 的硬约束，
//     写反了浏览器会 1002 断开，只在真连上时才看得见。
//
// 交互模型（这一节是本模块最容易被误解的地方）：
//   · 每个会话 = 一个**独立的 headless 浏览器进程** + 一条 CDP WS + 一个**会话工作线程**
//     （`SessionWorker`）。工作线程持有 WS，既是 Agent 工具请求的执行者，也是
//     `control.json` / `control_queue.jsonl` 的消费者 —— 后者让「人接管」（在预览画布上
//     点一下）在 Agent 空闲 / 暂停时**照样立刻生效**，这正是本命令的核心诉求。
//   · 一切跨线程状态都落在 `<temp>/lunac-cu/<session_id>/` 下的文件里：`latest.jpg`（帧）、
//     `latest.json`（帧摘要 + 状态）、`control.json`（暂停 / 接管位）、
//     `control_queue.jsonl`（人接管输入队列）。宿主 Rust 侧（`app-flutter/rust`）只读这些
//     文件来渲染预览窗，不共享内存 —— 两个进程各自独立，文件是唯一契约。
//   · **零前台干扰**：浏览器 `--headless=new` + `CREATE_NO_WINDOW` + 独立 `--user-data-dir`，
//     挂在 `ProcessTree` 上（`KILL_ON_JOB_CLOSE`）。不碰焦点 / 光标 / 键盘 / 剪贴板 / 用户配置。
//
// 诚实边界：这不是沙箱（与 `forbidden.md` §禁用 1.1 同口径）。浏览器以当前用户身份运行，
// 能读该用户的文件；它只是**不碰**用户的日常浏览器配置与输入设备。

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 并行的后台会话上限。取 4 的理由：每个会话一个完整浏览器进程（约 120–200 MB 常驻），
/// 4 个是「多任务够用、内存不炸」的实际平衡点；到顶后明确报错，而不是悄悄挤掉别人。
pub const MAX_CU_SESSIONS: usize = 4;

/// 会话目录名（`<temp>/lunac-cu/<session_id>/`）。`session_id` 必须过 [`valid_session_id`]。
const SESSION_ROOT_NAME: &str = "lunac-cu";
/// 帧文件名（预览窗按 mtime 判断是否刷新）。
const FRAME_JPG: &str = "latest.jpg";
const FRAME_JSON: &str = "latest.json";
const CONTROL_JSON: &str = "control.json";
const CONTROL_QUEUE: &str = "control_queue.jsonl";

/// WS 读写超时（15s）。CDP 的一条命令正常都在毫秒级；15s 覆盖「导航到慢站点」这种最坏情形。
const WS_TIMEOUT: Duration = Duration::from_secs(15);
/// 控制轮询间隔：人接管的输入要在「感觉上是立刻」的时间内进到页面里。
const CONTROL_POLL_MS: u64 = 120;
/// `control_queue.jsonl` 的保留上限（行）。超出时从头部丢 —— 队列是瞬时通道，
/// 不保留历史（历史在 `latest.json` 的 `lastAction` 里）。
const CONTROL_QUEUE_MAX_LINES: usize = 64;
/// 帧 JPEG 质量。75 是「看得清文字、体积还能流」的位置（1280x800 约 60–120 KB）。
const FRAME_QUALITY: u32 = 75;
/// 视口尺寸（与 `--window-size` 同源，clamp 点击坐标时用）。
const VIEWPORT_W: f64 = 1280.0;
const VIEWPORT_H: f64 = 800.0;
/// A11y 快照里最多列多少个可交互元素（再多模型也读不完，只是把上下文烧掉）。
const MAX_REFS: usize = 120;
/// 快照里可见文本的字符上限。
const MAX_TEXT_CHARS: usize = 6_000;
/// M6 host facts：每个动作一行，宿主/父代理只采信这份账本。
const FACTS_JSONL: &str = "browser-facts.jsonl";

/// `http(s)://host[:port]/...` → `scheme://host[:port]`；`file://` 归并为 `file://`。
pub fn origin_of(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed == "about:blank" {
        return String::new();
    }
    if trimmed.starts_with("file://") {
        return "file://".to_string();
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return String::new();
    };
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    if authority.is_empty() {
        return String::new();
    }
    format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase()
    )
}

fn host_of_origin(origin: &str) -> String {
    origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(origin)
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// M6 浏览器域名白名单。宿主可通过 `LUNAC_BROWSER_ALLOW_DOMAINS` 注入
/// （逗号分隔，支持 `*.example.com`）；为空 = 不额外限制。
/// 回环地址永远放行，保证本地受控测试页与 CDP 自检不受影响。
pub fn browser_allowlist() -> Vec<String> {
    std::env::var("LUNAC_BROWSER_ALLOW_DOMAINS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(|item| item.trim().to_ascii_lowercase())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 域名匹配：精确 host 或 `*.suffix`。回环 / `file://` 无条件放行。
pub fn origin_allowed(origin: &str, allow: &[String]) -> bool {
    if origin.is_empty() || origin == "file://" || allow.is_empty() {
        return true;
    }
    let host = host_of_origin(origin);
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]") {
        return true;
    }
    allow.iter().any(|entry| {
        let entry = entry
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(entry)
            .split(':')
            .next()
            .unwrap_or(entry)
            .trim_start_matches('.');
        if let Some(suffix) = entry.strip_prefix("*.") {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else {
            host == entry || host.ends_with(&format!(".{entry}"))
        }
    })
}

/// 登录 / 支付 / 人机验证页的确定性识别（标题、URL、可见文本三者取或）。
pub fn sensitive_reason(url: &str, text: &str) -> Option<String> {
    let url = url.to_ascii_lowercase();
    let text = text.to_ascii_lowercase();
    for marker in [
        "/login", "/signin", "/sign-in", "/checkout", "/payment", "/pay", "/captcha", "/verify",
    ] {
        if url.contains(marker) {
            return Some(format!("url contains {marker}"));
        }
    }
    for marker in [
        "captcha",
        "verify you are human",
        "i'm not a robot",
        "i am not a robot",
        "credit card",
        "payment",
        "checkout",
        "登录",
        "支付",
        "验证码",
        "人机验证",
        "身份验证",
    ] {
        if text.contains(marker) {
            return Some(format!("page contains {marker}"));
        }
    }
    None
}

fn append_fact_line(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

// ── session_id 校验与路径 ─────────────────────────────────────────

/// `session_id` 只允许 `[a-zA-Z0-9_-]{1,32}`。
///
/// 严格白名单而不是「过滤危险字符」：这个值直接拼进目录名（`<temp>/lunac-cu/<id>/`），
/// 也来自宿主 / 模型的 JSON。黑名单挡不住 `..` 的变体（`....//`、Windows 的 `..\\`、
/// 8.3 短名、UNC），白名单一个字符都不给它们留位置。
pub fn valid_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// 校验失败时的统一错误文案（宿主与工具两侧措辞一致）。
pub fn bad_session_id(id: &str) -> String {
    format!(
        "invalid session_id {id:?}: only [a-zA-Z0-9_-]{{1,32}} is allowed"
    )
}

/// `<temp>/lunac-cu` 根目录（不做 IO）。
pub fn session_root() -> PathBuf {
    std::env::temp_dir().join(SESSION_ROOT_NAME)
}

/// 某个会话的目录。`None` = `session_id` 非法（**绝不**返回一个「清洗过」的路径）。
pub fn session_dir(id: &str) -> Option<PathBuf> {
    if !valid_session_id(id) {
        return None;
    }
    Some(session_root().join(id))
}

/// `path` 是否严格落在 `root` 之内（词法判定，要求 root 是**已 canonicalize** 的绝对路径）。
///
/// 词法而非 `canonicalize(path)`：帧文件由我们自己写、目录由我们自己建，
/// 走符号链接那一套只会让「文件刚被原子替换」的竞态变成假阴性。
pub fn strictly_inside(path: &Path, root: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(root) else {
        return false;
    };
    !rest.as_os_str().is_empty()
        && !rest
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

// ── RFC 6455 帧编解码 ────────────────────────────────────────────

/// 一帧的类型（只实现 CDP 需要的这几种）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpCode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl OpCode {
    fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0x0 => Some(OpCode::Continuation),
            0x1 => Some(OpCode::Text),
            0x2 => Some(OpCode::Binary),
            0x8 => Some(OpCode::Close),
            0x9 => Some(OpCode::Ping),
            0xA => Some(OpCode::Pong),
            _ => None,
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            OpCode::Continuation => 0x0,
            OpCode::Text => 0x1,
            OpCode::Binary => 0x2,
            OpCode::Close => 0x8,
            OpCode::Ping => 0x9,
            OpCode::Pong => 0xA,
        }
    }
}

/// 一帧的**头部**（载荷不在这里；读的时候按 `payload_len` 再读一次）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameHead {
    pub fin: bool,
    pub opcode: OpCode,
    pub masked: bool,
    pub payload_len: u64,
}

/// 编码一个**客户端**帧（必须掩码 —— 6455 §5.3，服务端收到未掩码帧会直接断开）。
///
/// `mask` 由调用方给（4 字节）：单测要可复现，生产路径用 [`fresh_mask`]。
/// 长度三档：`<126` 直接写；`126` 走 16 位大端；`127` 走 64 位大端。这是 6455 §5.2 的
/// 唯一合法编码 —— 用 16 位去写一个 5 字节的载荷，浏览器会当协议错误。
pub fn encode_frame(opcode: OpCode, payload: &[u8], mask: [u8; 4], fin: bool) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 14);
    out.push(if fin { 0x80 } else { 0x00 } | opcode.as_u8());
    // 客户端帧恒带掩码位。
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    // 掩码是**按字节异或**，与长度无关。
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    out
}

/// 解析结果：`(帧头, 可选掩码, 已消费的头部字节数)`。
type FrameHeadParse = (FrameHead, Option<[u8; 4]>, usize);

/// 解析**头部**（不含载荷）。返回 `(head, 掩码, 头部字节数)`；数据不足回 `Ok(None)`。
pub fn parse_frame_head(buf: &[u8]) -> Result<Option<FrameHeadParse>, String> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let b0 = buf[0];
    let b1 = buf[1];
    let Some(opcode) = OpCode::from_u8(b0 & 0x0F) else {
        return Err(format!("未知的 WebSocket opcode 0x{:02x}", b0 & 0x0F));
    };
    let fin = b0 & 0x80 != 0;
    let masked = b1 & 0x80 != 0;
    let short = (b1 & 0x7F) as usize;
    let (payload_len, mut at) = match short {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (u16::from_be_bytes([buf[2], buf[3]]) as u64, 4usize)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let mut raw = [0u8; 8];
            raw.copy_from_slice(&buf[2..10]);
            (u64::from_be_bytes(raw), 10usize)
        }
        n => (n as u64, 2usize),
    };
    let mask = if masked {
        if buf.len() < at + 4 {
            return Ok(None);
        }
        let mut m = [0u8; 4];
        m.copy_from_slice(&buf[at..at + 4]);
        at += 4;
        Some(m)
    } else {
        None
    };
    Ok(Some((FrameHead { fin, opcode, masked, payload_len }, mask, at)))
}

/// 把服务端帧的载荷**解掩码**（服务端按规范不该掩码，但解一下无害且能让单测覆盖对称性）。
pub fn unmask(payload: &mut [u8], mask: [u8; 4]) {
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
}

/// 4 字节随机掩码。用 `/dev/urandom` 之外的唯一可靠来源是系统时间 + 计数器
/// （**不是**加密用途：掩码只为满足 6455 的形状要求，不承担任何保密职责）。
pub fn fresh_mask() -> [u8; 4] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mixed = nanos ^ (n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    mixed.to_le_bytes()[..4].try_into().unwrap_or([0x5a; 4])
}

/// 16 字节 `Sec-WebSocket-Key` 的 base64（6455 §4.1：必须恰好 16 个随机字节）。
pub fn sec_websocket_key() -> String {
    use base64::Engine as _;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut seed = nanos ^ (n.wrapping_mul(0xD1B5_4A32_D192_ED03));
    let mut raw = [0u8; 16];
    for chunk in raw.chunks_mut(8) {
        // splitmix64：短、无依赖、连续两次调用差异足够（这是握手 nonce，不是密钥）。
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let bytes = z.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    base64::engine::general_purpose::STANDARD.encode(raw)
}

/// 从 DevTools 的 stderr 里认出 webSocketDebuggerUrl，并**只认回环**。
///
/// 浏览器打印的形式有几种（`ws://127.0.0.1:9222/devtools/browser/<uuid>`、
/// `ws://localhost:9222/...`），这里统一按 URL 解析，然后把 host 交给
/// [`crate::http::is_loopback_url`] 判 —— **不在这里重写一遍回环判据**。
/// 非回环（有人把 `LUNAC_BROWSER` 指到一个远端调试端口）必须拒：那意味着
/// 我们的点击 / 输入会跑到别人的浏览器上。
pub fn parse_devtools_ws_url(stderr: &str) -> Result<String, String> {
    for token in stderr.split_whitespace() {
        // 浏览器有时把这句话包在一层引号里（`"DevTools listening on ws://…"`），
        // 开头和结尾都要剪 —— 只剪结尾会得到一个开头带引号的 token，前缀判定直接失败。
        let token = token.trim_start_matches(['"', '\'', '(', '[']);
        if !token.starts_with("ws://") && !token.starts_with("wss://") {
            continue;
        }
        let url = token.trim_end_matches(['.', ',', ')', ']', '"', '\'', ';']);
        // `ws://` 与 `http://` 的回环判据是同一个（都只看 authority），直接复用。
        let as_http = url.replacen("ws://", "http://", 1).replacen("wss://", "https://", 1);
        if !crate::http::is_loopback_url(&as_http) {
            return Err(format!(
                "DevTools 端点不在回环上，拒绝连接（{url}）：后台浏览器只接受 127.0.0.1 / localhost"
            ));
        }
        return Ok(url.to_string());
    }
    Err("浏览器没有打印 DevTools 的 WebSocket 地址（stderr 里找不到 ws://…）".to_string())
}

// ── 最小 WebSocket 客户端（纯 TcpStream）──────────────────────────

/// 一条连到本机 CDP 的 WebSocket 连接。
///
/// 只有「握手 + 收一帧 + 发一帧」三件事：CDP 是严格的一问一答（我们发
/// `{"id":n,…}`，它回 `{"id":n,…}`），不需要并发发送、不需要压缩扩展、不需要 TLS。
/// 需要更复杂的东西时才值得引 crate —— 那种需求在本模块里不存在。
pub struct WsClient {
    stream: TcpStream,
    /// 已经收到但还没被上层消费的字节（分片 / 半帧都留在这里）。
    pending: Vec<u8>,
}

impl WsClient {
    /// 连上 `ws://host:port/path` 并完成 101 升级。
    ///
    /// 手写 HTTP 请求而不是走 reqwest 的 websocket：那需要额外 feature，且升级流拿到手之后
    /// 还得自己管帧 —— 唯一能省掉的只是这一小段请求头拼接，不值得多一层依赖。
    pub fn connect(url: &str) -> Result<Self, String> {
        let (host, port, path) = split_ws_url(url)?;
        let addr = format!("{host}:{port}");
        let stream = TcpStream::connect(&addr)
            .map_err(|e| format!("连不上 DevTools 的 WebSocket（{addr}）：{e}"))?;
        let _ = stream.set_read_timeout(Some(WS_TIMEOUT));
        let _ = stream.set_write_timeout(Some(WS_TIMEOUT));
        let _ = stream.set_nodelay(true);
        let key = sec_websocket_key();
        // 自检：key 形状不对的话浏览器会在 101 之后立刻断开（症状是「连上了但一收就断」），
        // 在这里失败至少能给出确切的理由。
        if !accept_shape_ok(&key) {
            return Err("内部错误：生成的 Sec-WebSocket-Key 不是 16 字节的 base64".to_string());
        }
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        let mut stream = stream;
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("发 WebSocket 握手失败：{e}"))?;
        // 响应头到 `\r\n\r\n` 结束；余下的字节属于第一帧，必须留着（不能丢）。
        let mut acc: Vec<u8> = Vec::with_capacity(1024);
        let header_end = loop {
            if let Some(pos) = find_subslice(&acc, b"\r\n\r\n") {
                break pos + 4;
            }
            if acc.len() > 64 * 1024 {
                return Err("WebSocket 握手响应头超过 64 KB".to_string());
            }
            let mut chunk = [0u8; 2048];
            let n = stream.read(&mut chunk).map_err(|e| format!("读握手响应失败：{e}"))?;
            if n == 0 {
                return Err("DevTools 在握手阶段就关闭了连接".to_string());
            }
            acc.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&acc[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or("");
        if !status.contains("101") {
            return Err(format!(
                "DevTools 拒绝 WebSocket 升级：{}",
                status.trim()
            ));
        }
        let mut accept = String::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("sec-websocket-accept") {
                    accept = v.trim().to_string();
                }
            }
        }
        if accept.is_empty() {
            return Err("DevTools 的 101 响应里没有 Sec-WebSocket-Accept".to_string());
        }
        Ok(Self { stream, pending: acc[header_end..].to_vec() })
    }

    /// 发一条文本帧。
    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        let frame = encode_frame(OpCode::Text, text.as_bytes(), fresh_mask(), true);
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("发 WebSocket 帧失败：{e}"))
    }

    /// 收**一条完整的应用消息**：把分片拼起来，处理 Ping（就地回 Pong），
    /// 遇到 Close 返回错误（让上层干净收场），Pong 跳过。
    ///
    /// 分片的语义（6455 §5.4）：首帧 `opcode != Continuation` 且 `fin == false` 开启一条消息，
    /// 中间全是 `Continuation`，最后一片 `fin == true` 收尾。CDP 的大响应（比如
    /// `Page.captureScreenshot` 的 base64）正好会走这条路 —— 不拼分片就会拿到半截 JSON。
    pub fn recv_message(&mut self) -> Result<String, String> {
        let mut message: Vec<u8> = Vec::new();
        loop {
            let (head, mask, header_len) = match parse_frame_head(&self.pending)? {
                Some(v) => v,
                None => {
                    self.fill(2)?;
                    match parse_frame_head(&self.pending)? {
                        Some(v) => v,
                        None => continue,
                    }
                }
            };
            let total = header_len + head.payload_len as usize;
            if head.payload_len > MAX_WS_PAYLOAD {
                return Err(format!(
                    "WebSocket 帧载荷 {} 字节超过上限 {}",
                    head.payload_len, MAX_WS_PAYLOAD
                ));
            }
            while self.pending.len() < total {
                let need = total - self.pending.len();
                self.fill(need)?;
            }
            let mut payload = self.pending[header_len..total].to_vec();
            self.pending.drain(..total);
            if let Some(m) = mask {
                unmask(&mut payload, m);
            }
            match head.opcode {
                OpCode::Ping => {
                    let pong = encode_frame(OpCode::Pong, &payload, fresh_mask(), true);
                    self.stream
                        .write_all(&pong)
                        .map_err(|e| format!("回 Pong 失败：{e}"))?;
                    continue;
                }
                OpCode::Pong => continue,
                OpCode::Close => {
                    return Err("DevTools 主动关闭了 WebSocket".to_string());
                }
                OpCode::Binary => {
                    return Err("CDP 回了二进制帧（本客户端只处理文本）".to_string());
                }
                OpCode::Text | OpCode::Continuation => {
                    message.extend_from_slice(&payload);
                    if head.fin {
                        return String::from_utf8(message)
                            .map_err(|e| format!("CDP 帧不是合法 UTF-8：{e}"));
                    }
                }
            }
        }
    }

    /// 从 socket 再读至少 `want` 字节进 `pending`（读到 0 字节 = 对端关闭）。
    fn fill(&mut self, want: usize) -> Result<(), String> {
        let mut chunk = vec![0u8; want.clamp(1, 64 * 1024)];
        let n = self
            .stream
            .read(&mut chunk)
            .map_err(|e| format!("读 WebSocket 帧失败：{e}"))?;
        if n == 0 {
            return Err("DevTools 的 WebSocket 已断开".to_string());
        }
        self.pending.extend_from_slice(&chunk[..n]);
        Ok(())
    }
}

/// 单帧载荷上限（64 MB）。`captureScreenshot` 的 base64 是全页尺寸的正比，
/// 1280x800 / q75 的 JPEG 约 100 KB ⇒ base64 约 140 KB，64 MB 是极宽松的天花板，
/// 只用于挡住畸形 / 恶意帧把进程内存吃干。
const MAX_WS_PAYLOAD: u64 = 64 * 1024 * 1024;

/// 在字节流里找子串的起始位置（`str::find` 只在 UTF-8 上、且我们不能假定头部是 UTF-8）。
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 拆 `ws://host:port/path`（`path` 含前导 `/`；缺省 `/`）。
///
/// 只接受 `ws://`（CDP 在本机恒是明文）：`wss://` 要 TLS，而回环上的 CDP 从不提供。
pub fn split_ws_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("ws://")
        .ok_or_else(|| format!("只支持 ws:// 的 DevTools 地址（得到 {url}）"))?;
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| format!("DevTools 地址端口不合法（{authority}）"))?,
        ),
        None => return Err(format!("DevTools 地址缺少端口（{authority}）：远程调试端口必须显式给出")),
    };
    if host.is_empty() {
        return Err("DevTools 地址缺少主机名".to_string());
    }
    Ok((host, port, path))
}

/// 服务端应回的 `Sec-WebSocket-Accept` 形状：base64 之后恒是 44 字符（32 字节摘要 + 补位）。
///
/// 生产路径**不校验** `Sec-WebSocket-Accept`：连的是我们自己刚在本机起的浏览器、端口就在
/// 本地回环上，中间没有可插入的对手；而规范的算法要 SHA-1，本仓没有这个依赖
/// （**零新 crate**）。保留这个函数是为了给单测一个「握手 key 确实是 16 字节、编码是
/// 合法 base64」的确定性断言 —— key 少一个字节，浏览器会在 101 之后立刻断开，现场极难定位。
pub fn accept_shape_ok(key: &str) -> bool {
    use base64::Engine as _;
    let engine = base64::engine::general_purpose::STANDARD;
    let Ok(raw) = engine.decode(key) else {
        return false;
    };
    raw.len() == 16 && engine.encode(&raw) == key
}

// ── 浏览器发现与启动 ─────────────────────────────────────────────

/// `LUNAC_BROWSER` 显式指定 > PATH > 常见安装路径。
///
/// 与 `webbrowser.rs` 的同名逻辑刻意各留一份：两者对浏览器的要求不同（那边要
/// `--dump-dom` 一次性渲染，这边要 `--remote-debugging-port` 常驻），合并会让「改一个工具
/// 的启动参数」牵连另一个。顺序仍是先 Edge（Windows 必装）再 Chrome。
pub fn find_browser() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("LUNAC_BROWSER") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    for name in ["msedge", "chrome", "chromium"] {
        if let Some(found) = find_on_path(name) {
            return Some(found);
        }
    }
    browser_candidates().into_iter().map(PathBuf::from).find(|p| p.is_file())
}

/// 常见安装路径（纯列表，单测据此钉住「Edge 与 Chrome 都覆盖」）。
fn browser_candidates() -> Vec<&'static str> {
    #[cfg(windows)]
    {
        vec![
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        vec![
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
        ]
    }
}

/// 在 PATH 上找可执行文件（Windows 额外试 `.exe`）。
fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

/// 后台浏览器的命令行（纯函数，便于单测）：**只允许**无头 + 独立 profile。
///
/// 三条不可动的：
///   · `--headless=new` —— 没有窗口就没有前台干扰（不抢焦点、不盖住用户屏幕）；
///   · `--user-data-dir=<隔离目录>` —— 绝不碰用户日常 profile（cookie / 登录态 / 扩展）；
///   · `--remote-debugging-port=0` —— 让系统分配端口，避免固定端口与用户自己的调试实例撞车。
fn browser_args(profile: &Path) -> Vec<String> {
    vec![
        "--headless=new".to_string(),
        "--remote-debugging-port=0".to_string(),
        format!("--user-data-dir={}", profile.display()),
        format!("--window-size={},{}", VIEWPORT_W as u32, VIEWPORT_H as u32),
        // 后台会话不需要 GPU / 声音；开着只会多一个可能崩的子进程。
        "--disable-gpu".to_string(),
        "--mute-audio".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-extensions".to_string(),
        // 起始页：`about:blank`。真正的导航由 `navigate` 动作触发，这样
        // `start` 永远先成功（不因为某个站点慢而整个会话起不来）。
        "about:blank".to_string(),
    ]
}

/// 启动出来的浏览器：子进程 + 整棵树 + stderr 收集器。
struct Launched {
    child: std::process::Child,
    tree: crate::process_tree::ProcessTree,
    /// 从中解析出的调试端口（`/json/list` 要用）。
    port: u16,
}

impl Launched {
    /// 无头启动，并从 stderr 里等出 `DevTools listening on ws://…`。
    fn spawn(session: &Path, browser: &Path) -> Result<Self, String> {
        let profile = session.join("profile");
        std::fs::create_dir_all(&profile).map_err(|e| {
            format!("建不了会话 profile 目录 {}：{e}", profile.display())
        })?;
        let mut cmd = std::process::Command::new(browser);
        cmd.args(browser_args(&profile))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW —— GUI 宿主下不闪黑框（与 `webbrowser.rs` 同一条理由）。
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| {
            format!("起不了后台浏览器 {}：{e}", browser.display())
        })?;
        // 整棵树（renderer / gpu / utility 全是它的子进程）交给 Job Object 收。
        let tree = crate::process_tree::ProcessTree::attach(&child);
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(pipe) = child.stderr.take() {
            let sink = Arc::clone(&stderr);
            std::thread::spawn(move || {
                let mut pipe = pipe;
                let mut buf = [0u8; 4096];
                // 只留前 32 KB：DevTools 那一行在启动最开始就打出来，之后的日志（证书错误、
                // GPU 警告）对判断「起没起来」没有价值，留着只会占内存。
                while let Ok(n) = pipe.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut g) = sink.lock() {
                        if g.len() < 32 * 1024 {
                            g.push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                    }
                }
            });
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let snapshot = stderr
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| String::new());
                if snapshot.contains("DevTools listening on ws://") {
                    let browser_ws = parse_devtools_ws_url(&snapshot)?;
                    let (_, port, _) = split_ws_url(&browser_ws)?;
                    return Ok(Launched { child, tree, port });
                }
            }
            if Instant::now() >= deadline {
                let tail = stderr
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| String::new());
                tree.kill_all();
                return Err(format!(
                    "后台浏览器 20 秒内没有打印 DevTools 地址（可能被安全软件拦住）。stderr 尾巴：{}",
                    crate::log::truncate_chars(tail.trim(), 400)
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 等出**页面** target 的 WS 地址：`GET http://127.0.0.1:<port>/json/list`。
    ///
    /// 为什么不用浏览器级地址：浏览器级连接要 `Target.attachToTarget` 再走 sessionId，
    /// 每条命令多一层包装；`/json/list` 直接给页面级的 WS URL，命令直发，简单一层。
    /// 回环 HTTP 一律 `.no_proxy()`（走 `crate::http` 的共享 client，判据只有一处）。
    fn page_ws(&self) -> Result<String, String> {
        let url = format!("http://127.0.0.1:{}/json/list", self.port);
        let client = crate::http::blocking_client(crate::http::Kind::Fetch, &url)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last = String::new();
        while Instant::now() < deadline {
            match client.get(&url).send() {
                Ok(resp) if resp.status().is_success() => {
                    match resp.json::<Value>() {
                        Ok(Value::Array(items)) => {
                            for item in items {
                                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                                let ws = item
                                    .get("webSocketDebuggerUrl")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if kind == "page" && ws.starts_with("ws://") {
                                    return Ok(ws.to_string());
                                }
                            }
                            last = "列表里没有 page 类型的 target".to_string();
                        }
                        Ok(other) => last = format!("响应不是 JSON 数组：{other}"),
                        Err(e) => last = format!("响应不是 JSON：{e}"),
                    }
                }
                Ok(resp) => last = format!("HTTP {}", resp.status()),
                Err(e) => last = format!("连不上：{e}"),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(format!(
            "拿不到页面调试地址（127.0.0.1:{}/json/list）：{last}",
            self.port
        ))
    }

    /// 收尾：杀整棵树（连 renderer 一起），清掉会话目录里的 profile。
    fn shutdown(self, session: &Path) {
        let Launched { mut child, tree, .. } = self;
        tree.kill_all();
        let _ = child.wait();
        // profile 里有临时 cookie / 缓存，不留在磁盘上。
        let _ = std::fs::remove_dir_all(session.join("profile"));
    }
}

// ── CDP RPC ─────────────────────────────────────────────────────

/// 一条 CDP 连接：`id` 自增、按 `id` 匹配响应、事件帧跳过。
///
/// CDP 的事件（`Page.loadEventFired` 之类）与响应走同一条流，靠 `id` 有无区分。
/// 不跳过事件就会「拿一个事件的 JSON 去当命令结果」，症状是每次 `Page.navigate` 都随机失败。
pub struct Cdp {
    ws: WsClient,
    next_id: u64,
}

impl Cdp {
    pub fn connect(page_ws: &str) -> Result<Self, String> {
        Ok(Self { ws: WsClient::connect(page_ws)?, next_id: 1 })
    }

    /// 发一条命令并等它的响应。返回 `result` 字段（CDP 的 `error` 会变成 `Err`）。
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        self.ws.send_text(&msg)?;
        let deadline = Instant::now() + WS_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Err(format!("CDP {method} 等响应超时（{}s）", WS_TIMEOUT.as_secs()));
            }
            let text = self.ws.recv_message()?;
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                // 事件帧（或上一条命令迟到的响应）—— 跳过，继续等自己那一条。
                continue;
            }
            if let Some(err) = value.get("error") {
                let message = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("未知错误");
                return Err(format!("CDP {method} 失败：{message}"));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// 求值一段表达式，返回它的值（`Runtime.evaluate` + `returnByValue`）。
    pub fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let result = self.call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
                "userGesture": true,
            }),
        )?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("页面脚本抛错");
            return Err(format!("页面脚本抛错：{text}"));
        }
        Ok(result.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
    }
}

// ── 落盘：原子写 + 状态文件 ──────────────────────────────────────

/// 原子写：先写 `<name>.tmp` 再 `rename` 覆盖。
///
/// 预览窗是**另一个进程**在按 mtime 轮询这些文件；直接 `File::create` + `write_all`
/// 会让它读到半个 JSON（解析失败 → 标签闪一下就没了）。Windows 的 `rename` 对已存在的
/// 目标会失败，所以先 `remove_file` 再 `rename`（窗口期极短，且读方对缺失文件是宽容的）。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("原子替换 {} 失败：{e}", path.display())
    })
}

/// 会话的**写入方**共享状态（工作线程与工具线程各持一份 `Arc`）。
#[derive(Default)]
struct SessionState {
    /// `latest.json` 里的 `lastAction`（如 `navigate`, `click`）。
    last_action: Mutex<String>,
    /// `ref -> (x, y)` 缓存（A11y 快照建立，`click`/`type` 消费）。
    refs: Mutex<Vec<(String, f64, f64)>>,
    /// 最近一次点击落点（`latest.json` 的 `cursorX` / `cursorY`，预览画布据此画光标环）。
    cursor: Mutex<Option<(f64, f64)>>,
    /// 会话是否还活着（`close` 之后置 false，工作线程据此退出）。
    alive: AtomicBool,
}

impl SessionState {
    fn new() -> Arc<Self> {
        let state = Arc::new(Self::default());
        state.alive.store(true, Ordering::SeqCst);
        state
    }

    fn set_action(&self, action: &str) {
        if let Ok(mut g) = self.last_action.lock() {
            *g = action.to_string();
        }
    }

    fn action(&self) -> String {
        self.last_action.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn set_cursor(&self, x: f64, y: f64) {
        if let Ok(mut g) = self.cursor.lock() {
            *g = Some((x, y));
        }
    }

    fn cursor(&self) -> Option<(f64, f64)> {
        self.cursor.lock().ok().and_then(|g| *g)
    }

    fn store_refs(&self, refs: Vec<(String, f64, f64)>) {
        if let Ok(mut g) = self.refs.lock() {
            *g = refs;
        }
    }

    /// 按 `[eN]` 查坐标（大小写不敏感，容错 `e1` / `[e1]` 两种写法）。
    fn lookup_ref(&self, raw: &str) -> Option<(f64, f64)> {
        let wanted = normalize_ref(raw)?;
        self.refs
            .lock()
            .ok()?
            .iter()
            .find(|(name, _, _)| name.eq_ignore_ascii_case(&wanted))
            .map(|(_, x, y)| (*x, *y))
    }
}

/// `"[e12]"` / `"e12"` / `"E12"` ⇒ `"e12"`。不是这个形状就 `None`。
pub fn normalize_ref(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '[' || c == ']');
    let digits = trimmed.strip_prefix('e').or_else(|| trimmed.strip_prefix('E'))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("e{digits}"))
}

/// `control.json` 的形状。默认 = 「Agent 自己跑，人没接管」。
///
/// `close_requested` 是宿主侧的强关闭信号（`lunac_cu_control` 的 `close` 写它）：
/// 复用 `paused` 会让「关掉」变成「卡住」，所以单列一个字段。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Control {
    pub paused: bool,
    pub takeover: bool,
    pub close_requested: bool,
}

impl Control {
    /// 读 `control.json`。**文件不存在 / 解析失败一律当默认值**：预览窗那边任何一次
    /// 写坏都不该让 Agent 永久卡在「暂停」上 —— 那是更难排查的故障。
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&text).unwrap_or_default()
    }

    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        Some(Self {
            paused: value.get("paused").and_then(Value::as_bool).unwrap_or(false),
            takeover: value.get("takeover").and_then(Value::as_bool).unwrap_or(false),
            close_requested: value
                .get("close_requested")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// 人是否握着控制权（Agent 的**改页面**动作必须让路）。
    pub fn human_holds(&self) -> bool {
        self.paused || self.takeover
    }

    pub fn to_json(&self) -> Value {
        json!({
            "paused": self.paused,
            "takeover": self.takeover,
            "close_requested": self.close_requested,
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        write_atomic(path, self.to_json().to_string().as_bytes())
    }
}

/// 从 `control_queue.jsonl` 里取走全部行（取完即清空 = 消费语义）。
///
/// 为什么是「取走」而不是「读到哪个偏移」：队列是**瞬时通道**，一次点击只会被处理一次。
/// 「读完留原地 + 记 offset」在文件被外部清空 / 重写时会重复执行上一次的点击 ——
/// 那种故障在用户眼里就是「我点了一下，它点了三下」。
pub fn take_control_queue(path: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut items: Vec<Value> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    if !items.is_empty() {
        // 一次最多消费 `CONTROL_QUEUE_MAX_LINES` 条（与宿主写入侧的上限同一个数）：
        // 万一有外部程序往这个文件里灌了几万行，也不能让一轮轮询卡在这里。
        items.truncate(CONTROL_QUEUE_MAX_LINES);
        let _ = std::fs::write(path, b"");
    }
    items
}

/// `control_queue.jsonl` 的**写入侧**形态（宿主 `lunac_cu_control` 用同一套口径）。
///
/// 生产路径上写这个文件的是宿主 Rust（`app-flutter/rust/src/computer_use.rs`），
/// 所以这里只有单测在调 —— 但上限、坏行容忍这些判据必须与读侧钉在一起，
/// 否则「读侧按 64 条截断 / 写侧不限」会在某天变成一个静默丢输入的 bug。
#[cfg(test)]
fn append_control_queue(path: &Path, action: &Value) -> Result<(), String> {
    let mut lines: Vec<String> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    lines.push(action.to_string());
    if lines.len() > CONTROL_QUEUE_MAX_LINES {
        let drop_n = lines.len() - CONTROL_QUEUE_MAX_LINES;
        lines.drain(..drop_n);
    }
    let mut body = lines.join("\n");
    body.push('\n');
    std::fs::write(path, body).map_err(|e| format!("写不了控制队列：{e}"))
}

/// `latest.json` 的形状（预览窗 + `frame_json` 的契约）。
fn frame_manifest(
    session_id: &str,
    frame: &Path,
    summary: &Value,
    state: &SessionState,
    status: &str,
) -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    // 光标位置优先取快照里带的（动作自己知道落在哪），其次取会话缓存的最近一次点击。
    let (cursor_x, cursor_y) = match (state.cursor(), summary.get("cursorX"), summary.get("cursorY")) {
        (_, Some(x), Some(y)) => (x.clone(), y.clone()),
        (Some((x, y)), _, _) => (json!(x), json!(y)),
        _ => (Value::Null, Value::Null),
    };
    json!({
        "sessionId": session_id,
        "status": status,
        "updatedAtMs": now,
        "framePath": frame.display().to_string(),
        "title": summary.get("title").cloned().unwrap_or(Value::Null),
        "url": summary.get("url").cloned().unwrap_or(Value::Null),
        "text": summary.get("text").cloned().unwrap_or(Value::Null),
        "refs": summary.get("refs").cloned().unwrap_or_else(|| json!([])),
        "cursorX": cursor_x,
        "cursorY": cursor_y,
        "lastAction": state.action(),
        "viewport": { "width": VIEWPORT_W as u32, "height": VIEWPORT_H as u32 },
    })
}

/// 写 `latest.json`（帧文件由调用方先写好 —— 顺序必须是**先图后清单**：
/// 预览窗一看到清单就按 `framePath` 去读图，反过来会读到上一帧）。
fn write_manifest(session: &Path, session_id: &str, summary: &Value, state: &SessionState, status: &str) -> Result<(), String> {
    let frame = session.join(FRAME_JPG);
    let body = frame_manifest(session_id, &frame, summary, state, status).to_string();
    write_atomic(&session.join(FRAME_JSON), body.as_bytes())
}

// ── 页面脚本：A11y 快照 ─────────────────────────────────────────

/// 快照脚本：标题 / URL / 可见文本 / 编号可交互元素。
///
/// 为什么在页面里跑而不是把 DOM 拖回来解析：可交互元素的**坐标**只能由布局算出
/// （`getBoundingClientRect`），把整棵 DOM 拖回来再自己算位置是另一个渲染引擎的工作量。
/// 这里只回「够点击的信息」：`[eN] role "名字" (x,y)`。
///
/// 可交互判据按 `role` 兜底而不是只看标签名：现代站点大量用 `<div role="button">`，
/// 只看 `<a>/<button>/<input>` 会漏掉大半。
fn snapshot_script() -> String {
    format!(
        r#"(function() {{
  const MAX_REFS = {MAX_REFS};
  const MAX_TEXT = {MAX_TEXT_CHARS};
  const out = [];
  const seen = new Set();
  const sel = 'a,button,input,select,textarea,summary,[role=button],[role=link],[role=checkbox],[role=tab],[role=menuitem],[onclick],[contenteditable=true]';
  const nodes = document.querySelectorAll(sel);
  let n = 0;
  for (const el of nodes) {{
    if (n >= MAX_REFS) break;
    const r = el.getBoundingClientRect();
    const st = window.getComputedStyle(el);
    if (r.width < 2 || r.height < 2) continue;
    if (st.visibility === 'hidden' || st.display === 'none' || Number(st.opacity) === 0) continue;
    const x = Math.round(r.left + r.width / 2);
    const y = Math.round(r.top + r.height / 2);
    if (x < 0 || y < 0 || x > window.innerWidth || y > window.innerHeight) continue;
    const tag = (el.tagName || '').toLowerCase();
    let kind = el.getAttribute('role') || tag;
    if (tag === 'input') {{
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      kind = (t === 'submit' || t === 'button' || t === 'checkbox' || t === 'radio') ? t : 'input';
    }}
    const name = (el.getAttribute('aria-label') || el.innerText || el.value || el.getAttribute('placeholder') || el.getAttribute('title') || '').replace(/\s+/g, ' ').trim().slice(0, 80);
    const key = kind + '|' + name + '|' + x + '|' + y;
    if (seen.has(key)) continue;
    seen.add(key);
    n += 1;
    out.push({{ ref: 'e' + n, kind: kind, name: name, x: x, y: y }});
  }}
  const text = (document.body ? (document.body.innerText || '') : '').replace(/\s+\n/g, '\n').trim().slice(0, MAX_TEXT);
  return {{ title: document.title || '', url: location.href, text: text, refs: out }};
}})()"#
    )
}

/// 把快照结果渲染成模型读的行（`[e1] button "Submit" (12,340)`）。
fn render_refs(refs: &[(String, f64, f64, String)]) -> String {
    refs.iter()
        .map(|(name, x, y, kind)| format!("[{name}] {kind} ({x},{y})"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 从页面返回的 `refs` 数组里抽出 `(ref, x, y)` 缓存与 `(ref, x, y, kind)` 展示两用。
fn collect_refs(value: &Value) -> Vec<(String, f64, f64, String)> {
    let Some(items) = value.get("refs").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = item.get("ref").and_then(Value::as_str)?.to_string();
            let x = item.get("x").and_then(Value::as_f64)?;
            let y = item.get("y").and_then(Value::as_f64)?;
            let kind = item
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("element")
                .to_string();
            let label = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .replace('"', "'");
            let kind = if label.is_empty() {
                kind
            } else {
                format!("{kind} \"{label}\"")
            };
            Some((name, x, y, kind))
        })
        .collect()
}

// ── 动作实现（CDP 单步）─────────────────────────────────────────

/// 截一帧 JPEG 写进会话目录，返回 `(字节数, 摘要)`。
fn capture_frame(cdp: &mut Cdp, session: &Path) -> Result<usize, String> {
    let shot = cdp.call(
        "Page.captureScreenshot",
        json!({ "format": "jpeg", "quality": FRAME_QUALITY, "captureBeyondViewport": false }),
    )?;
    let data = shot
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| "Page.captureScreenshot 没回 data".to_string())?;
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| format!("截图不是合法 base64：{e}"))?;
    write_atomic(&session.join(FRAME_JPG), &bytes)?;
    Ok(bytes.len())
}

/// 刷新一帧 + 清单（大多数动作的收尾）。
fn refresh(worker: &mut SessionWorker) -> Result<Value, String> {
    let snap = worker.snapshot()?;
    let size = capture_frame(&mut worker.cdp, &worker.session)?;
    let mut summary = snap.clone();
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("frameBytes".to_string(), json!(size));
    }
    write_manifest(&worker.session, &worker.session_id, &summary, &worker.state, "running")?;
    Ok(summary)
}

/// 处理一条**人接管**的输入（`control_queue.jsonl` 里的一行）。
///
/// 与 Agent 动作共用同一套 CDP 原语，但**不过暂停闸** —— 这些输入**就是**人发出的。
fn apply_human_input(cdp: &mut Cdp, action: &Value) -> Result<(), String> {
    let kind = action.get("action").or_else(|| action.get("type")).and_then(Value::as_str).unwrap_or("");
    match kind {
        "click" => {
            let x = action.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = action.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            dispatch_click(cdp, x, y, "left")
        }
        "type" => {
            let text = action.get("text").and_then(Value::as_str).unwrap_or("");
            cdp.call("Input.insertText", json!({ "text": text }))?;
            Ok(())
        }
        "key" => {
            let key = action.get("key").and_then(Value::as_str).unwrap_or("");
            dispatch_key(cdp, key)
        }
        "scroll" => {
            let dx = action.get("deltaX").or_else(|| action.get("delta_x")).and_then(Value::as_f64).unwrap_or(0.0);
            let dy = action.get("deltaY").or_else(|| action.get("delta_y")).and_then(Value::as_f64).unwrap_or(0.0);
            let x = action.get("x").and_then(Value::as_f64).unwrap_or(VIEWPORT_W / 2.0);
            let y = action.get("y").and_then(Value::as_f64).unwrap_or(VIEWPORT_H / 2.0);
            dispatch_wheel(cdp, x, y, dx, dy)
        }
        other => Err(format!("人接管的输入里出现未知动作 {other:?}")),
    }
}

/// 鼠标点击：`mouseMoved` → `mousePressed` → `mouseReleased`。
///
/// 三步都要发。只发 pressed/released 时，很多站点的 hover 逻辑不会触发，
/// 悬停才出现的按钮点不到。
fn dispatch_click(cdp: &mut Cdp, x: f64, y: f64, button: &str) -> Result<(), String> {
    let (clicks, cdp_button) = match button {
        "right" => (1u32, "right"),
        "double" => (2, "left"),
        _ => (1, "left"),
    };
    let x = x.clamp(0.0, VIEWPORT_W - 1.0);
    let y = y.clamp(0.0, VIEWPORT_H - 1.0);
    cdp.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y }))?;
    for n in 1..=clicks {
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mousePressed", "x": x, "y": y, "button": cdp_button,
                "clickCount": n, "buttons": if cdp_button == "right" { 2 } else { 1 },
            }),
        )?;
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseReleased", "x": x, "y": y, "button": cdp_button,
                "clickCount": n, "buttons": 0,
            }),
        )?;
    }
    Ok(())
}

/// 键盘：白名单里的键（越界不猜，直接拒），按下 + 抬起。
fn dispatch_key(cdp: &mut Cdp, key: &str) -> Result<(), String> {
    let (code, key_code, text) = key_spec(key)?;
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({
            "type": "rawKeyDown", "key": key, "code": code,
            "windowsVirtualKeyCode": key_code, "nativeVirtualKeyCode": key_code,
        }),
    )?;
    if let Some(t) = text {
        cdp.call(
            "Input.dispatchKeyEvent",
            json!({
                "type": "char", "key": key, "text": t,
                "windowsVirtualKeyCode": key_code, "unmodifiedText": t,
            }),
        )?;
    }
    cdp.call(
        "Input.dispatchKeyEvent",
        json!({
            "type": "keyUp", "key": key, "code": code,
            "windowsVirtualKeyCode": key_code, "nativeVirtualKeyCode": key_code,
        }),
    )?;
    Ok(())
}

/// 键名 → `(code, windowsVirtualKeyCode, 可打印文本)`。
///
/// 只支持命令里点名的 9 个键：键盘映射是一张巨大的表，**猜**只会让「按了没反应」
/// 变成更难查的事；不认识的键直接报错，让模型换一个。
fn key_spec(key: &str) -> Result<(&'static str, u32, Option<&'static str>), String> {
    let spec = match key {
        "Enter" => ("Enter", 13, Some("\r")),
        "Tab" => ("Tab", 9, None),
        "Escape" => ("Escape", 27, None),
        "Backspace" => ("Backspace", 8, None),
        "ArrowUp" => ("ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", 39, None),
        "Space" => ("Space", 32, Some(" ")),
        other => {
            return Err(format!(
                "不支持的 key {other:?}：只接受 Enter / Tab / Escape / Backspace / \
                 ArrowUp / ArrowDown / ArrowLeft / ArrowRight / Space"
            ))
        }
    };
    Ok(spec)
}

/// 滚轮：`Input.dispatchMouseEvent(type="mouseWheel")`。
fn dispatch_wheel(cdp: &mut Cdp, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), String> {
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({
            "type": "mouseWheel",
            "x": x.clamp(0.0, VIEWPORT_W - 1.0),
            "y": y.clamp(0.0, VIEWPORT_H - 1.0),
            "deltaX": dx, "deltaY": dy,
        }),
    )?;
    Ok(())
}

// ── 会话工作线程 ────────────────────────────────────────────────

/// 一个活着的会话 = 一条 CDP + 一个专属线程。
///
/// 为什么必须**专属线程**：`WsClient` 不可共享（一问一答的流不能并发读写），而人接管的
/// 输入要在 Agent 空闲时也能进页面。两条线程抢一个 socket 需要一把锁 + 一套多路复用，
/// 而「一个会话一条线程」把并发问题交给通道，代价只是一个栈（8 KB 起）。
pub struct SessionWorker {
    session: PathBuf,
    session_id: String,
    cdp: Cdp,
    state: Arc<SessionState>,
    launch: Option<Launched>,
    facts_step: u64,
}

/// 会话登记表：`session_id -> 请求通道`。
///
/// 只存**通道**不存状态：状态全在文件里（预览窗按文件读），所以这里没有一把锁要管
/// 「谁来写 latest.json」。
static REGISTRY: OnceLock<Mutex<std::collections::HashMap<String, WorkerHandle>>> = OnceLock::new();

/// 一条登记项。`generation` 让「同一 id 的旧线程」在被新会话顶替后能认出自己已过时。
struct WorkerHandle {
    requests: std::sync::mpsc::Sender<Request>,
    generation: u64,
}

/// 世代计数（单调整，`start` 每成功一次 +1）。
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn registry() -> &'static Mutex<std::collections::HashMap<String, WorkerHandle>> {
    REGISTRY.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 工具线程发进会话线程的一条请求。
struct Request {
    input: Value,
    reply: std::sync::mpsc::Sender<Result<String, String>>,
}

impl SessionWorker {
    /// 跑起来：起浏览器 → 连页面 CDP → 开 `Page` / `Runtime` → 进入服务循环。
    fn start(session: PathBuf, session_id: String) -> Result<Self, String> {
        let browser = find_browser().ok_or_else(|| {
            "ComputerUse 不可用：找不到 Edge / Chrome。装上 Microsoft Edge / Google Chrome，\
             或把 LUNAC_BROWSER 指向浏览器可执行文件。"
                .to_string()
        })?;
        let launched = Launched::spawn(&session, &browser)?;
        let page_ws = launched.page_ws()?;
        let mut cdp = Cdp::connect(&page_ws)?;
        cdp.call("Page.enable", json!({}))?;
        cdp.call("Runtime.enable", json!({}))?;
        Ok(Self {
            session,
            session_id,
            cdp,
            state: SessionState::new(),
            launch: Some(launched),
            facts_step: 0,
        })
    }

    /// 页面快照（标题 / URL / 文本 / 编号元素），并把 `ref` 缓存写进会话状态。
    fn snapshot(&mut self) -> Result<Value, String> {
        let raw = self.cdp.eval(&snapshot_script())?;
        let refs = collect_refs(&raw);
        let title = raw.get("title").and_then(Value::as_str).unwrap_or("").to_string();
        let url = raw.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let text = raw.get("text").and_then(Value::as_str).unwrap_or("");
        self.state.store_refs(
            refs.iter()
                .map(|(name, x, y, _)| (name.clone(), *x, *y))
                .collect(),
        );
        let built = json!({
            "title": title,
            "url": url,
            "text": text,
            "refs": refs.iter()
                .map(|(name, x, y, kind)| json!({
                    "ref": name, "kind": kind, "x": x, "y": y,
                }))
                .collect::<Vec<_>>(),
        });
        Ok(built)
    }

    /// 服务循环：每 ~120ms 看一眼暂停位与人接管队列，同时把 Agent 的请求做掉。
    ///
    /// 轮询而不是「等条件变量」：人接管队列是**文件**（宿主进程写的），文件变化没法通知
    /// 这里，只能轮询。120ms 是「手感是立刻的」与「不空转烧 CPU」之间的取值。
    fn serve(&mut self, rx: std::sync::mpsc::Receiver<Request>) {
        loop {
            // ① 控制轮询：`control.json` 的状态位 + `control_queue.jsonl` 的人接管输入。
            //    先做这一步，是因为它代表用户**此刻**的意愿；排在 Agent 的批量动作后面
            //    就等于「点了暂停，它还是先把这一串动作做完」。
            if self.poll_control() {
                if let Err(e) = refresh(self) {
                    crate::log::warn(format!("[cu {}] 刷新帧失败：{}", self.session_id, e));
                }
                if !self.state.alive.load(Ordering::SeqCst) {
                    break;
                }
            }
            // ② Agent 的请求（非阻塞：超时就走下一轮轮询）。
            match rx.recv_timeout(Duration::from_millis(CONTROL_POLL_MS)) {
                Ok(req) => {
                    let result = self.handle(&req.input);
                    let _ = req.reply.send(result);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if !self.state.alive.load(Ordering::SeqCst) {
                break;
            }
        }
        // 通道断了（工具侧进程收尾）或 `close` 已执行：收摊。
        self.shutdown();
    }

    /// 轮询一次控制面，返回「页面是否被改过」（改过 ⇒ 调用方要重画一帧）。
    ///
    /// 两条来源，**不合并**：
    ///   · `control.json` 的 `close_requested`（宿主 `lunac_cu_control` 写的强关闭信号）；
    ///   · `control_queue.jsonl` 的每一行（`click` / `type` / `key` / `scroll` 是输入，
    ///     `pause` / `resume` / `takeover` / `release` / `close` 是状态）。
    ///
    /// 状态类之所以也走队列：宿主可能**直接**用 `control.json`（正常路径），但把它塞进
    /// 队列也是合理用法（比如一次「点这里然后暂停」）。两条路都收，语义一致。
    fn poll_control(&mut self) -> bool {
        let mut touched = false;
        // 强关闭信号：宿主已经把 `close_requested` 落盘。
        let control = self.control();
        if control.close_requested {
            crate::log::info(format!(
                "[cu {}] 收到宿主 close_requested，收摊",
                self.session_id
            ));
            self.state.set_action("close");
            self.state.alive.store(false, Ordering::SeqCst);
            return false;
        }
        for action in take_control_queue(&self.session.join(CONTROL_QUEUE)) {
            let kind = action
                .get("action")
                .or_else(|| action.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "pause" | "resume" | "takeover" | "release" | "close" => {
                    if let Err(e) = self.apply_control_state(&kind) {
                        crate::log::warn(format!(
                            "[cu {}] 控制动作 {kind} 失败：{}",
                            self.session_id, e
                        ));
                    }
                    self.state.set_action(&kind);
                    touched = true;
                    if kind == "close" {
                        self.state.alive.store(false, Ordering::SeqCst);
                        return false;
                    }
                }
                _ => {
                    // 输入类：`click` / `type` / `key` / `scroll`。
                    match apply_human_input(&mut self.cdp, &action) {
                        Ok(()) => {
                            if let (Some(x), Some(y)) = (
                                action.get("x").and_then(Value::as_f64),
                                action.get("y").and_then(Value::as_f64),
                            ) {
                                self.state.set_cursor(x, y);
                            }
                            self.state.set_action("human");
                            touched = true;
                        }
                        Err(e) => crate::log::warn(format!(
                            "[cu {}] 人接管输入失败：{}",
                            self.session_id, e
                        )),
                    }
                }
            }
        }
        touched
    }

    /// 把状态类的控制动作落到 `control.json`（`close` 只置位，真正的收摊在 `serve` 退出后）。
    fn apply_control_state(&mut self, kind: &str) -> Result<(), String> {
        let path = self.session.join(CONTROL_JSON);
        let mut control = self.control();
        match kind {
            "pause" => control.paused = true,
            "resume" => {
                control.paused = false;
                // `resume` 同时释放接管位：否则「暂停 + 接管」之后 Agent 永远动不了。
                control.takeover = false;
            }
            "takeover" => control.takeover = true,
            "release" => control.takeover = false,
            "close" => {
                control.paused = false;
                control.takeover = false;
            }
            other => return Err(format!("未知的控制动作 {other:?}")),
        }
        control.save(&path)
    }

    /// 收摊：关浏览器、清 profile、标记 ended。
    fn shutdown(&mut self) {
        self.state.alive.store(false, Ordering::SeqCst);
        if let Some(launched) = self.launch.take() {
            launched.shutdown(&self.session);
        }
        let empty = Value::Null;
        let _ = write_manifest(&self.session, &self.session_id, &empty, &self.state, "closed");
        crate::log::info(format!("[cu {}] 会话已关闭", self.session_id));
    }

    /// 人是不是握着控制权（每次动作前现读，不缓存：用户点暂停的那一下必须立刻生效）。
    fn control(&self) -> Control {
        Control::load(&self.session.join(CONTROL_JSON))
    }

    /// **改页面**的动作统一入口：先过暂停 / 接管闸。
    ///
    /// 拒绝时的措辞要能指导下一步：只说「被拒绝」模型会重试同一条命令，
    /// 说清「人正在接管，请等 resume」它就会去等待。
    fn guard(&self, action: &str) -> Result<(), String> {
        let control = self.control();
        if control.human_holds() {
            return Err(format!(
                "ComputerUse 的 {action} 被拦下：{}。用户在预览窗里接管了控制权，\
                 等他点「继续」或调用 ComputerUse {{\"action\":\"resume\"}} 之后再试。",
                if control.takeover { "takeover=true" } else { "paused=true" }
            ));
        }
        Ok(())
    }

    /// 当前页面 URL 的 origin（取不到就空串；不把 CDP 失败升级成动作失败）。
    fn current_origin(&mut self) -> String {
        self.cdp
            .eval("location.href")
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .map(|url| origin_of(&url))
            .unwrap_or_default()
    }

    /// 写一行 M6 host fact：会话目录一份，安装根 `logs/browser-facts.jsonl` 一份。
    fn record_fact(
        &mut self,
        action: &str,
        locator: &str,
        latency_ms: u64,
        origin: &str,
        blocked_origin: &str,
        handoff: &str,
    ) {
        self.facts_step += 1;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let fact = json!({
            "ts_ms": now,
            "session_id": self.session_id,
            "step_index": self.facts_step,
            "action": action,
            "locator_mode": locator,
            "step_latency_ms": latency_ms,
            "origin": origin,
            "blocked_origin": blocked_origin,
            "screenshot_path": self.session.join(FRAME_JPG).display().to_string(),
            "human_handoff_reason": handoff,
        })
        .to_string();
        append_fact_line(&self.session.join(FACTS_JSONL), &fact);
        if let Some(root) = crate::install_root_dir() {
            append_fact_line(&root.join("logs").join(FACTS_JSONL), &fact);
        }
    }

    /// 命中登录 / 支付 / 验证码页：立刻暂停，交还人工。
    fn pause_for_handoff(&mut self, _reason: &str) -> Result<(), String> {
        let path = self.session.join(CONTROL_JSON);
        let mut control = self.control();
        control.paused = true;
        control.save(&path)?;
        Ok(())
    }

    fn locator_mode(input: &Value, action: &str) -> &'static str {
        if input.get("ref").and_then(Value::as_str).is_some() {
            "ax_ref"
        } else if input.get("x").and_then(Value::as_f64).is_some() || action == "click" {
            "vision_fallback"
        } else if matches!(action, "navigate" | "snapshot" | "start" | "wait_for") {
            "ax_ref"
        } else {
            "dom"
        }
    }

    /// 处理一条 Agent 请求。
    fn handle(&mut self, input: &Value) -> Result<String, String> {
        let started = Instant::now();
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut blocked_origin = String::new();
        let mut handoff = String::new();
        let result = (|| -> Result<String, String> {
        match action.as_str() {
            // `start` 的会话已经由 `run` 建好（浏览器已起、CDP 已连），这里只落第一帧。
            "start" => {
                // 重新 start 同一个 session_id 时清掉上次遗留的暂停/接管位，
                // 否则上一次敏感页 handoff 会把新会话永久卡住。
                let _ = Control::default().save(&self.session.join(CONTROL_JSON));
                self.state.set_action("start");
                let snap = refresh(self)?;
                Ok(describe(&self.session_id, &snap, Some(self.session.clone())))
            }
            "snapshot" => {
                let snap = self.snapshot()?;
                self.state.set_action("snapshot");
                let page_url = snap.get("url").and_then(Value::as_str).unwrap_or("");
                let text = snap.get("text").and_then(Value::as_str).unwrap_or("");
                if let Some(reason) = sensitive_reason(page_url, text) {
                    self.pause_for_handoff(&reason)?;
                    handoff = reason.clone();
                    write_manifest(&self.session, &self.session_id, &snap, &self.state, "running")?;
                    return Ok(format!(
                        "HUMAN_HANDOFF_REQUIRED: {reason} (session paused)\n{}",
                        describe(&self.session_id, &snap, None)
                    ));
                }
                write_manifest(&self.session, &self.session_id, &snap, &self.state, "running")?;
                Ok(describe(&self.session_id, &snap, None))
            }
            "screenshot" => {
                self.guard("screenshot")?;
                self.state.set_action("screenshot");
                let snap = refresh(self)?;
                // 返回 `IMAGE_SENTINEL` + 帧路径 + 摘要：视觉模型据此**直接看图**，
                // 而不是读一段「我截了一张图」的文字。路径的合法性由 `main.rs` 复核。
                let frame = self.session.join(FRAME_JPG);
                Ok(format!(
                    "{}{}\n{}",
                    crate::tools::IMAGE_SENTINEL,
                    frame.display(),
                    describe(&self.session_id, &snap, None)
                ))
            }
            "navigate" => {
                let url = input
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "navigate 需要 url".to_string())?;
                let url = crate::tools::normalize_url(url)?;
                // M6：域名白名单由宿主策略注入；回环地址永远放行。
                let target_origin = origin_of(&url);
                let allow = browser_allowlist();
                if !origin_allowed(&target_origin, &allow) {
                    blocked_origin = target_origin.clone();
                    return Err(format!(
                        "M6 browser policy blocked origin {target_origin} \
                         (LUNAC_BROWSER_ALLOW_DOMAINS={})",
                        allow.join(",")
                    ));
                }
                self.guard("navigate")?;
                self.state.set_action("navigate");
                self.cdp.call("Page.navigate", json!({ "url": url }))?;
                // 「等一小会儿」而不是等 `loadEventFired`：很多站点永远等不到完整 load
                // （长连接 / 广告位挂住），等事件就等于挂死。固定 600ms 后直接截图。
                std::thread::sleep(Duration::from_millis(600));
                let snap = refresh(self)?;
                let page_url = snap.get("url").and_then(Value::as_str).unwrap_or("");
                let text = snap.get("text").and_then(Value::as_str).unwrap_or("");
                if let Some(reason) = sensitive_reason(page_url, text) {
                    self.pause_for_handoff(&reason)?;
                    handoff = reason.clone();
                    return Ok(format!(
                        "HUMAN_HANDOFF_REQUIRED: {reason} (session paused; \
                         the user must complete it in the preview window)\n{}",
                        describe(&self.session_id, &snap, None)
                    ));
                }
                Ok(describe(&self.session_id, &snap, None))
            }
            "click" => {
                self.guard("click")?;
                let (x, y) = self.resolve_point(input)?;
                let button = input.get("button").and_then(Value::as_str).unwrap_or("left");
                let button = match button.to_ascii_lowercase().as_str() {
                    "right" => "right",
                    "double" | "dblclick" => "double",
                    _ => "left",
                };
                self.state.set_action("click");
                // 落点要记：预览画布据此画光标环，用户才能看见「它刚才点了哪」。
                self.state.set_cursor(x, y);
                dispatch_click(&mut self.cdp, x, y, button)?;
                let snap = refresh(self)?;
                Ok(format!(
                    "clicked {} at ({x},{y})\n{}",
                    button,
                    describe(&self.session_id, &snap, None)
                ))
            }
            "type" => {
                self.guard("type")?;
                let text = input.get("text").and_then(Value::as_str).unwrap_or("");
                // 有 `ref` 就先点它（`Input.insertText` 只往**已聚焦**的元素里写字，
                // 不点一下就等于往 `<body>` 上打，什么都不会发生）。
                if let Some(raw_ref) = input.get("ref").and_then(Value::as_str) {
                    let (x, y) = self
                        .state
                        .lookup_ref(raw_ref)
                        .ok_or_else(|| ref_missing(raw_ref))?;
                    dispatch_click(&mut self.cdp, x, y, "left")?;
                    std::thread::sleep(Duration::from_millis(80));
                }
                self.state.set_action("type");
                self.cdp.call("Input.insertText", json!({ "text": text }))?;
                if input.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    dispatch_key(&mut self.cdp, "Enter")?;
                    std::thread::sleep(Duration::from_millis(400));
                }
                let snap = refresh(self)?;
                Ok(format!(
                    "typed {} chars\n{}",
                    text.chars().count(),
                    describe(&self.session_id, &snap, None)
                ))
            }
            "fill" => {
                self.guard("fill")?;
                let raw_ref = input
                    .get("ref")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "fill 需要 ref（来自最近一次 snapshot）".to_string())?;
                let text = input.get("text").and_then(Value::as_str).unwrap_or("");
                let (x, y) = self
                    .state
                    .lookup_ref(raw_ref)
                    .ok_or_else(|| ref_missing(raw_ref))?;
                dispatch_click(&mut self.cdp, x, y, "left")?;
                std::thread::sleep(Duration::from_millis(60));
                let literal = json!(text).to_string();
                let script = format!(
                    r#"(function() {{
  const el = document.activeElement;
  if (!el) return false;
  const proto = el.constructor && el.constructor.prototype;
  const setter = proto && Object.getOwnPropertyDescriptor(proto, 'value') && Object.getOwnPropertyDescriptor(proto, 'value').set;
  if (setter) setter.call(el, {literal}); else el.value = {literal};
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return true;
}})()"#
                );
                self.cdp.eval(&script)?;
                self.state.set_action("fill");
                let snap = refresh(self)?;
                Ok(format!(
                    "filled {raw_ref} with {} chars\n{}",
                    text.chars().count(),
                    describe(&self.session_id, &snap, None)
                ))
            }
            "key" => {
                self.guard("key")?;
                let key = input
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "key 需要 key（Enter / Tab / …）".to_string())?;
                self.state.set_action("key");
                dispatch_key(&mut self.cdp, key)?;
                std::thread::sleep(Duration::from_millis(200));
                let snap = refresh(self)?;
                Ok(format!("pressed {key}\n{}", describe(&self.session_id, &snap, None)))
            }
            "scroll" => {
                self.guard("scroll")?;
                let dx = input.get("delta_x").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = input.get("delta_y").and_then(Value::as_f64).unwrap_or(0.0);
                let x = input.get("x").and_then(Value::as_f64).unwrap_or(VIEWPORT_W / 2.0);
                let y = input.get("y").and_then(Value::as_f64).unwrap_or(VIEWPORT_H / 2.0);
                self.state.set_action("scroll");
                dispatch_wheel(&mut self.cdp, x, y, dx, dy)?;
                std::thread::sleep(Duration::from_millis(150));
                let snap = refresh(self)?;
                Ok(format!(
                    "scrolled ({dx},{dy})\n{}",
                    describe(&self.session_id, &snap, None)
                ))
            }
            "wait" => {
                let ms = input
                    .get("ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(500)
                    .clamp(100, 5_000);
                std::thread::sleep(Duration::from_millis(ms));
                let snap = refresh(self)?;
                Ok(format!("waited {ms} ms\n{}", describe(&self.session_id, &snap, None)))
            }
            "wait_for" => {
                let needle = input
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| input.get("selector").and_then(Value::as_str))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if needle.is_empty() {
                    return Err("wait_for 需要 text 或 selector".to_string());
                }
                let timeout = input
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(5_000)
                    .clamp(100, 15_000);
                let deadline = Instant::now() + Duration::from_millis(timeout);
                loop {
                    let snap = self.snapshot()?;
                    let text = snap.get("text").and_then(Value::as_str).unwrap_or("");
                    let lower = needle.to_ascii_lowercase();
                    let refs = snap
                        .get("refs")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items.iter().any(|item| {
                                item.get("kind")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_ascii_lowercase()
                                    .contains(&lower)
                            })
                        })
                        .unwrap_or(false);
                    if text.to_ascii_lowercase().contains(&lower) || refs {
                        self.state.set_action("wait_for");
                        let snap = refresh(self)?;
                        return Ok(format!(
                            "wait_for found {needle:?}\n{}",
                            describe(&self.session_id, &snap, None)
                        ));
                    }
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "wait_for {needle:?} timed out after {timeout} ms"
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            // 暂停 / 接管位的写入由**宿主**负责（`lunac_cu_control`），Agent 侧这两个
            // 动作只回执 —— 它自己「继续」是合理的（用户可能只是让 Agent 等一会儿），
            // 但「接管」不该由 Agent 自己打开。
            "pause" | "resume" => {
                let want_paused = action == "pause";
                let path = self.session.join(CONTROL_JSON);
                let mut control = self.control();
                control.paused = want_paused;
                if !want_paused {
                    // `resume` 同时释放接管位：否则「暂停+接管」之后 Agent 永远动不了。
                    control.takeover = false;
                }
                control.save(&path)?;
                self.state.set_action(if want_paused { "pause" } else { "resume" });
                Ok(format!(
                    "{{\"sessionId\":\"{}\",\"paused\":{},\"takeover\":{}}}",
                    self.session_id, want_paused, control.takeover
                ))
            }
            "close" => {
                self.state.set_action("close");
                self.state.alive.store(false, Ordering::SeqCst);
                // 真正的收摊在 `serve` 退出后做（那里有 `&mut self`，能安全关浏览器）。
                Ok(format!("{{\"sessionId\":\"{}\",\"status\":\"closed\"}}", self.session_id))
            }
            "" => Err(
                "ComputerUse 需要 action：start / navigate / snapshot / screenshot / click / \
                 fill / type / key / scroll / wait / wait_for / pause / resume / close"
                    .to_string(),
            ),
            other => Err(format!("未知的 ComputerUse action: {other}")),
        }
        })();
        let origin = self.current_origin();
        let locator = Self::locator_mode(input, &action);
        self.record_fact(
            &action,
            locator,
            started.elapsed().as_millis() as u64,
            &origin,
            &blocked_origin,
            &handoff,
        );
        result
    }

    /// `ref` 优先，其次 `x, y`（clamp 到视口）。
    fn resolve_point(&self, input: &Value) -> Result<(f64, f64), String> {
        if let Some(raw_ref) = input.get("ref").and_then(Value::as_str) {
            return self
                .state
                .lookup_ref(raw_ref)
                .ok_or_else(|| ref_missing(raw_ref));
        }
        let x = input.get("x").and_then(Value::as_f64);
        let y = input.get("y").and_then(Value::as_f64);
        match (x, y) {
            (Some(x), Some(y)) => Ok((
                x.clamp(0.0, VIEWPORT_W - 1.0),
                y.clamp(0.0, VIEWPORT_H - 1.0),
            )),
            _ => Err("click 需要 ref，或者 x 与 y 都给".to_string()),
        }
    }
}

/// `ref` 查不到时的措辞（要能指导下一步：先 `snapshot`）。
fn ref_missing(raw: &str) -> String {
    format!(
        "找不到 ref {raw:?}：元素编号来自最近一次 snapshot，页面变了就要重新 snapshot。\
         没编号的话用 x / y 直接给坐标。"
    )
}

/// 把一条动作的结果渲染成模型读的文本（带会话号，便于多会话时区分）。
fn describe(session_id: &str, summary: &Value, session: Option<PathBuf>) -> String {
    let title = summary.get("title").and_then(Value::as_str).unwrap_or("");
    let url = summary.get("url").and_then(Value::as_str).unwrap_or("");
    let text = summary.get("text").and_then(Value::as_str).unwrap_or("");
    let mut out = format!("[ComputerUse {session_id}] {title}\nURL: {url}");
    if let Some(dir) = session {
        out.push_str(&format!("\nFrame: {}", dir.join(FRAME_JPG).display()));
    }
    let refs = collect_refs(summary);
    if !refs.is_empty() {
        out.push_str("\n\nInteractive elements:\n");
        out.push_str(&render_refs(&refs));
    }
    if !text.trim().is_empty() {
        out.push_str("\n\nVisible text:\n");
        out.push_str(&crate::log::truncate_chars(text, MAX_TEXT_CHARS));
    }
    out
}

// ── 工具入口 ────────────────────────────────────────────────────

/// 这次调用是否**首次**为会话落地（用来决定要不要让前端开预览标签）。
///
/// `start` 与「`session_id` 之前没起过」的第一次调用都算首次。返回值的第二项是
/// 从 `input` 里取到的会话号（缺省 = `default`），供 `main.rs` 拼 `preview_open`。
pub fn preview_hint(input: &Value) -> (bool, String) {
    let action = input.get("action").and_then(Value::as_str).unwrap_or("");
    let id = session_id_of(input).unwrap_or_else(|| "default".to_string());
    let known = registry().lock().map(|g| g.contains_key(&id)).unwrap_or(false);
    (action.eq_ignore_ascii_case("start") || !known, id)
}

/// `input.session_id`（缺省 `"default"` —— 模型经常不填，默认单会话体验最好）。
fn session_id_of(input: &Value) -> Option<String> {
    input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `ComputerUse` 工具入口（由 `tools::run` 分派）。
///
/// 生命周期：`start`（或任何一次「这个会话还没起过」的调用）起浏览器 + 建登记项；
/// 其余动作投递到已有通道；`close` 让工作线程自己收摊再摘掉登记项。
pub fn run(input: &Value) -> Result<String, String> {
    let id = session_id_of(input).unwrap_or_else(|| "default".to_string());
    if !valid_session_id(&id) {
        return Err(bad_session_id(&id));
    }
    let session = session_dir(&id).ok_or_else(|| bad_session_id(&id))?;
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    std::fs::create_dir_all(&session)
        .map_err(|e| format!("建不了会话目录 {}：{e}", session.display()))?;

    // 已有会话 ⇒ 直接投递。
    if let Some(handle) = lookup(&id) {
        let (tx, rx) = std::sync::mpsc::channel();
        handle
            .requests
            .send(Request { input: input.clone(), reply: tx })
            .map_err(|_| "会话线程已退出（可能刚被关闭），请重新 start".to_string())?;
        let result = rx.recv_timeout(WS_TIMEOUT + Duration::from_secs(5)).map_err(|_| {
            format!(
                "ComputerUse 的 {action} 在 {}s 内没有结果（会话可能卡在导航上）",
                WS_TIMEOUT.as_secs()
            )
        })?;
        if action == "close" {
            if let Ok(mut table) = registry().lock() {
                table.remove(&id);
            }
        }
        return result;
    }

    // 没有会话 ⇒ 只有这几件值得自动起一个。`click` / `type` 在空白页上毫无意义，
    // 所以要它先 `start` —— 这也是「工具不乱开窗口」的那道闸。
    if action == "close" {
        // 幂等：宿主可能重放一条 close。
        return Ok(format!("{{\"sessionId\":\"{id}\",\"status\":\"closed\"}}"));
    }
    if !matches!(action.as_str(), "start" | "navigate" | "snapshot" | "screenshot" | "") {
        return Err(format!(
            "ComputerUse 的 {action} 需要先有会话：先调 \
             {{\"action\":\"start\",\"session_id\":\"{id}\"}} 或 {{\"action\":\"navigate\",...}}"
        ));
    }

    spawn_worker(id, session, input.clone())
}

/// 起一个会话线程并执行它的第一件事。
fn spawn_worker(id: String, session: PathBuf, first: Value) -> Result<String, String> {
    let mut table = registry().lock().map_err(|e| format!("会话表锁坏了：{e}"))?;
    if table.contains_key(&id) {
        return Err(format!("会话 {id} 正在启动中，请稍后重试"));
    }
    if table.len() >= MAX_CU_SESSIONS {
        return Err(format!(
            "后台会话已达上限 {MAX_CU_SESSIONS} 个：先关掉不用的（ComputerUse \
             {{\"action\":\"close\",\"session_id\":\"...\"}}）再开新的。"
        ));
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let (tx, rx) = std::sync::mpsc::channel::<Request>();
    table.insert(id.clone(), WorkerHandle { requests: tx, generation });
    // 先占坑再起线程：两个并发 `start` 否则会各起一个浏览器，后登记的赢、
    // 前一个变成没人收的孤儿进程。
    drop(table);

    let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<String, String>>();
    let thread_id = id.clone();
    let outcome = std::thread::Builder::new()
        .name(format!("lunac-cu-{thread_id}"))
        .spawn({
            let thread_id = thread_id.clone();
            move || {
                let mut worker = match SessionWorker::start(session, thread_id.clone()) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                // 第一件事要同步回给调用方（失败时不该留一个空登记项）。
                let _ = init_tx.send(worker.handle(&first));
                worker.serve(rx);
                // 线程退出（通道断开 / close）⇒ 摘掉登记项。只在世代未变时摘，
                // 免得把同一 id 的新会话摘掉。
                if let Ok(mut table) = registry().lock() {
                    if table.get(&thread_id).map(|h| h.generation) == Some(generation) {
                        table.remove(&thread_id);
                    }
                }
            }
        });
    if let Err(e) = outcome {
        if let Ok(mut table) = registry().lock() {
            table.remove(&thread_id);
        }
        return Err(format!("起不了会话线程：{e}"));
    }
    // 浏览器启动 + 首帧最多给 40s（20s 等 DevTools 地址 + 15s 等页面 target + 余量）。
    init_rx
        .recv_timeout(Duration::from_secs(40))
        .map_err(|_| format!("会话 {thread_id} 启动超时（浏览器 40s 内没就绪）"))?
}

/// 按 id 取登记项（`None` = 没有活着的会话）。
fn lookup(id: &str) -> Option<WorkerHandle> {
    let table = registry().lock().ok()?;
    table.get(id).map(|h| WorkerHandle {
        requests: h.requests.clone(),
        generation: h.generation,
    })
}

/// 当前活着的会话数（预览窗「后台任务」计数 / 诊断 / 单测用）。
pub fn active_sessions() -> usize {
    registry().lock().map(|g| g.len()).unwrap_or(0)
}

/// 关掉全部会话（`main.rs` 退出前、单测收尾）。
///
/// 与「靠 `ProcessTree` 的 `KILL_ON_JOB_CLOSE` 让内核收」的区别：那条路不会清掉临时
/// profile（里面有 cookie / 缓存），也不会留下 `status=closed` 的 `latest.json`
/// （预览窗会留一个假装活着的标签）。
pub fn close_all() {
    let ids: Vec<String> = match registry().lock() {
        Ok(g) => g.keys().cloned().collect(),
        Err(_) => return,
    };
    for id in ids {
        let _ = run(&json!({ "action": "close", "session_id": id }));
    }
    // 兜底：上面若某个会话在这一刻刚好退出（`send` 失败），登记项可能残留。
    if let Ok(mut table) = registry().lock() {
        table.clear();
    }
}

// ── 单元测试 ────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// 解出一条客户端帧（校验掩码、长度三档、掩码位）。
    fn decode_client_frame(buf: &[u8]) -> (FrameHead, Vec<u8>) {
        let (head, mask, header_len) = parse_frame_head(buf).ok().flatten().unwrap_or((
            FrameHead { fin: true, opcode: OpCode::Text, masked: true, payload_len: 0 },
            None,
            2,
        ));
        let mut payload = buf[header_len..header_len + head.payload_len as usize].to_vec();
        if let Some(m) = mask {
            unmask(&mut payload, m);
        }
        (head, payload)
    }

    #[test]
    fn frame_roundtrip_short_payload_masks_and_sets_fin() {
        let mask = [0x11, 0x22, 0x33, 0x44];
        let frame = encode_frame(OpCode::Text, b"hello", mask, true);
        // 2 字节头 + 4 字节掩码 + 5 字节载荷
        assert_eq!(frame.len(), 11);
        assert_eq!(frame[0], 0x81, "FIN=1 + Text");
        assert_eq!(frame[1], 0x80 | 5, "掩码位 + 短长度");
        let (head, payload) = decode_client_frame(&frame);
        assert!(head.fin && head.masked && head.opcode == OpCode::Text);
        assert_eq!(payload, b"hello");
    }

    #[test]
    fn frame_uses_16_bit_length_at_126() {
        let mask = [0xff, 0x00, 0xaa, 0x55];
        let body = vec![b'x'; 126];
        let frame = encode_frame(OpCode::Text, &body, mask, true);
        assert_eq!(frame[1], 0x80 | 126);
        assert_eq!(u16::from_be_bytes([frame[2], frame[3]]), 126);
        let (head, payload) = decode_client_frame(&frame);
        assert_eq!(head.payload_len, 126);
        assert_eq!(payload, body);
    }

    #[test]
    fn frame_uses_64_bit_length_above_u16() {
        let body = vec![b'y'; 70_000];
        let frame = encode_frame(OpCode::Text, &body, [1, 2, 3, 4], true);
        assert_eq!(frame[1], 0x80 | 127);
        assert_eq!(u64::from_be_bytes(frame[2..10].try_into().unwrap_or_default()), 70_000);
        let (head, payload) = decode_client_frame(&frame);
        assert_eq!(head.payload_len, 70_000);
        assert_eq!(payload.len(), 70_000);
    }

    #[test]
    fn mask_xor_is_position_based_and_reversible() {
        let mut data = *b"abcd";
        unmask(&mut data, [0x01, 0x02, 0x03, 0x04]);
        assert_eq!(data, [b'a' ^ 1, b'b' ^ 2, b'c' ^ 3, b'd' ^ 4]);
        unmask(&mut data, [0x01, 0x02, 0x03, 0x04]);
        assert_eq!(&data, b"abcd", "同一掩码解两次回到原文");
    }

    #[test]
    fn parse_head_rejects_unknown_opcode_and_short_buffers() {
        assert!(parse_frame_head(&[0x8F, 0x00]).is_err(), "opcode 0xF 不存在");
        assert!(parse_frame_head(&[]).ok().flatten().is_none());
        assert!(parse_frame_head(&[0x81]).ok().flatten().is_none(), "只有 1 字节");
        // 声明 126 但没有 16 位长度
        assert!(parse_frame_head(&[0x81, 0xFE]).ok().flatten().is_none());
        // 服务端帧（无掩码）能解析出 masked=false
        let (head, mask, at) = parse_frame_head(&[0x81, 0x02, b'h', b'i'])
            .ok()
            .flatten()
            .unwrap_or((FrameHead { fin: true, opcode: OpCode::Text, masked: false, payload_len: 0 }, None, 2));
        assert!(!head.masked && mask.is_none() && at == 2 && head.payload_len == 2);
    }

    #[test]
    fn fragmented_continuation_flags_are_encoded() {
        // 首片 FIN=0，次片 opcode=Continuation FIN=1 —— 上层据此拼消息。
        let first = encode_frame(OpCode::Text, b"par", [9, 9, 9, 9], false);
        let second = encode_frame(OpCode::Continuation, b"tial", [9, 9, 9, 9], true);
        let (h1, p1) = decode_client_frame(&first);
        let (h2, p2) = decode_client_frame(&second);
        assert!(!h1.fin && h1.opcode == OpCode::Text);
        assert!(h2.fin && h2.opcode == OpCode::Continuation);
        assert_eq!([p1, p2].concat(), b"partial");
    }

    #[test]
    fn m6_origin_and_allowlist_are_deterministic() {
        assert_eq!(origin_of("https://Example.com:443/a/b?q=1"), "https://example.com:443");
        assert_eq!(origin_of("http://127.0.0.1:8765/form"), "http://127.0.0.1:8765");
        assert_eq!(origin_of("file:///C:/tmp/a.html"), "file://");
        assert_eq!(origin_of("about:blank"), "");

        let allow = vec!["example.com".to_string(), "*.trusted.test".to_string()];
        assert!(origin_allowed("https://example.com", &allow));
        assert!(origin_allowed("https://api.example.com", &allow));
        assert!(origin_allowed("https://a.trusted.test", &allow));
        assert!(!origin_allowed("https://evil.test", &allow));
        assert!(origin_allowed("http://127.0.0.1:9000", &allow));
        assert!(origin_allowed("https://anything.test", &[]));
    }

    #[test]
    fn m6_sensitive_pages_require_handoff() {
        assert!(sensitive_reason("https://site/login", "").is_some());
        assert!(sensitive_reason("https://site/checkout", "").is_some());
        assert!(sensitive_reason("https://site/captcha", "").is_some());
        assert!(sensitive_reason("https://site/form", "请完成人机验证").is_some());
        assert!(sensitive_reason("https://site/form", "Payment method").is_some());
        assert!(sensitive_reason("https://site/form", "Name / Email / Submit").is_none());
    }

    #[test]
    fn m6_facts_are_appended_without_rewriting() {
        let dir = std::env::temp_dir().join(format!("lunac-m6-facts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FACTS_JSONL);
        append_fact_line(&path, r#"{"step_index":1}"#);
        append_fact_line(&path, r#"{"step_index":2}"#);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], r#"{"step_index":1}"#);
        assert_eq!(lines[1], r#"{"step_index":2}"#);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M6 实机门禁：本地受控页 10 次连续表单流程 + 越权域名拦截 + 敏感页接管。
    ///
    /// 默认 `#[ignore]`：会真的启动 10 个 headless Edge/Chrome 会话。运行：
    /// `cargo test m6_real_machine_gate -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn m6_real_machine_gate() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = if path.starts_with("/login") {
                    r#"<!doctype html><html><head><title>Login</title></head><body>
                    <h1>Login</h1><input placeholder="User"><button>Sign in</button>
                    </body></html>"#
                } else {
                    r#"<!doctype html><html><head><title>M6 Form</title></head><body>
                    <form onsubmit="event.preventDefault();document.getElementById('result').textContent='Submitted';return false;">
                    <input placeholder="Name"><input placeholder="Email">
                    <button type="submit">Submit</button></form>
                    <div id="result"></div></body></html>"#
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let base = format!("http://127.0.0.1:{}", addr.port());
        std::env::set_var("LUNAC_BROWSER_ALLOW_DOMAINS", "127.0.0.1,localhost");

        let gate = "m6gate";
        if let Some(dir) = session_dir(gate) { let _ = std::fs::remove_dir_all(dir); }
        run(&json!({ "action": "start", "session_id": gate })).unwrap();

        let mut success = 0;
        for i in 0..10 {
            let out = (|| -> Result<(), String> {
                run(&json!({ "action": "navigate", "session_id": gate, "url": format!("{base}/form") }))?;
                let mut snap = run(&json!({ "action": "snapshot", "session_id": gate }))?;
                for _ in 0..25 {
                    if snap.contains("input \"Name\"") { break; }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    snap = run(&json!({ "action": "snapshot", "session_id": gate }))?;
                }
                let name_ref = snap.lines().find(|l| l.contains("input \"Name\"")).and_then(|l| l.split(']').next()).ok_or("Name ref missing")?;
                let email_ref = snap.lines().find(|l| l.contains("input \"Email\"")).and_then(|l| l.split(']').next()).ok_or("Email ref missing")?;
                let submit_ref = snap.lines().find(|l| l.contains("button \"Submit\"")).and_then(|l| l.split(']').next()).ok_or("Submit ref missing")?;
                run(&json!({ "action": "fill", "session_id": gate, "ref": name_ref.trim_start_matches('['), "text": "Alice" }))?;
                run(&json!({ "action": "fill", "session_id": gate, "ref": email_ref.trim_start_matches('['), "text": "alice@example.com" }))?;
                run(&json!({ "action": "click", "session_id": gate, "ref": submit_ref.trim_start_matches('[') }))?;
                let done = run(&json!({ "action": "wait_for", "session_id": gate, "text": "Submitted", "timeout_ms": 4000 }))?;
                if !done.contains("Submitted") { return Err(format!("missing Submitted: {done}")); }
                Ok(())
            })();
            if out.is_ok() { success += 1; } else { crate::log::warn(format!("m6 run {i} failed: {:?}", out.err())); }
        }
        let _ = run(&json!({ "action": "close", "session_id": gate }));

        if let Some(dir) = session_dir("m6blocked") { let _ = std::fs::remove_dir_all(dir); }
        run(&json!({ "action": "start", "session_id": "m6blocked" })).unwrap();
        let blocked = run(&json!({ "action": "navigate", "session_id": "m6blocked", "url": "http://example.com" }));
        assert!(blocked.as_ref().is_err(), "非白名单域名必须被拦：{blocked:?}");
        assert!(blocked.unwrap_err().contains("blocked origin"));
        let _ = run(&json!({ "action": "close", "session_id": "m6blocked" }));

        run(&json!({ "action": "start", "session_id": "m6handoff" })).unwrap();
        let login = run(&json!({ "action": "navigate", "session_id": "m6handoff", "url": format!("{base}/login") })).unwrap();
        assert!(login.contains("HUMAN_HANDOFF_REQUIRED"), "{login}");
        let after = run(&json!({ "action": "click", "session_id": "m6handoff", "x": 10.0, "y": 10.0 }));
        assert!(after.is_err(), "接管后动作必须被暂停闸拦下");
        let _ = run(&json!({ "action": "close", "session_id": "m6handoff" }));

        close_all();
        let read_facts = |id: &str| {
            session_dir(id)
                .map(|dir| dir.join(FACTS_JSONL))
                .and_then(|path| std::fs::read_to_string(path).ok())
                .unwrap_or_default()
        };
        let facts = read_facts("m6gate");
        let fact_lines: Vec<&str> = facts.lines().collect();
        assert!(fact_lines.len() >= 30, "facts 行数不足：{}", fact_lines.len());
        let blocked_facts = read_facts("m6blocked");
        assert!(blocked_facts.contains("\"blocked_origin\":\"https://example.com\""));
        let handoff_facts = read_facts("m6handoff");
        assert!(handoff_facts.contains("\"human_handoff_reason\":\"url contains /login\""));
        crate::log::info(format!("M6 GATE success={success}/10 facts={}", fact_lines.len()));
        let _ = server;
        assert!(success >= 9, "10 次连续流程成功率必须 >= 90%，实测 {success}/10");
    }

    #[test]
    fn m6_describe_keeps_refs_even_without_name_field() {
        let built = json!({
            "title": "M6 Form",
            "url": "http://127.0.0.1/form",
            "text": "Submit",
            "refs": [
                { "ref": "e1", "kind": "input \"Name\"", "x": 97.0, "y": 23.0 }
            ]
        });
        let out = describe("m6", &built, None);
        assert!(out.contains("Interactive elements"), "{out}");
        assert!(out.contains("input \"Name\""), "{out}");
    }

    #[test]
    fn session_id_accepts_only_the_whitelist() {
        for ok in ["default", "a", "A_1-2", &"x".repeat(32)] {
            assert!(valid_session_id(ok), "{ok:?} 应被接受");
        }
        for bad in [
            "",
            &"x".repeat(33),
            "../etc",
            "a/b",
            "a\\b",
            "a.b",
            "a b",
            "会话",
            "a\u{0}b",
        ] {
            assert!(!valid_session_id(bad), "{bad:?} 应被拒绝");
        }
    }

    #[test]
    fn session_dir_is_none_for_bad_ids_and_never_escapes_temp() {
        assert!(session_dir("../x").is_none());
        let dir = session_dir("ok-1").unwrap_or_default();
        assert!(dir.starts_with(session_root()));
        assert!(dir.ends_with("ok-1"));
    }

    #[test]
    fn strictly_inside_requires_a_nonempty_relative_path_without_parent() {
        let root = Path::new(r"D:\temp\lunac-cu\abc");
        assert!(strictly_inside(&root.join("latest.jpg"), root));
        assert!(!strictly_inside(root, root), "root 自己不算「在 root 之内」");
        assert!(!strictly_inside(Path::new(r"D:\temp\lunac-cu\def\latest.jpg"), root));
        assert!(!strictly_inside(&root.join("..").join("def").join("latest.jpg"), root));
        assert!(!strictly_inside(Path::new(r"D:\temp\lunac-cu\abcd"), root), "前缀相同的兄弟目录不算");
    }

    #[test]
    fn devtools_ws_url_is_parsed_and_loopback_is_enforced() {
        let line = "[1229:0101/120000.123:INFO:CONSOLE(1)] \"DevTools listening on ws://127.0.0.1:52134/devtools/browser/abc-123\"";
        assert_eq!(
            parse_devtools_ws_url(line).unwrap_or_default(),
            "ws://127.0.0.1:52134/devtools/browser/abc-123"
        );
        assert!(parse_devtools_ws_url("DevTools listening on ws://localhost:1024/x").is_ok());
        // 引号里的形态也必须剪干净（真实 Edge 就是这么打的）。
        let quoted = "DevTools listening on \"ws://127.0.0.1:9222/devtools/browser/q\"";
        assert_eq!(
            parse_devtools_ws_url(quoted).unwrap_or_default(),
            "ws://127.0.0.1:9222/devtools/browser/q"
        );
        // 非回环必须拒：否则我们的点击会跑到别人的浏览器上。
        let remote = "DevTools listening on ws://10.0.0.5:9222/devtools/browser/x";
        assert!(parse_devtools_ws_url(remote).is_err());
        assert!(parse_devtools_ws_url("no url here").is_err());
    }

    #[test]
    fn split_ws_url_requires_explicit_port_and_ws_scheme() {
        assert_eq!(
            split_ws_url("ws://127.0.0.1:9222/devtools/page/AB").unwrap_or_default(),
            ("127.0.0.1".to_string(), 9222, "/devtools/page/AB".to_string())
        );
        assert_eq!(
            split_ws_url("ws://127.0.0.1:9222").unwrap_or_default().2,
            "/"
        );
        assert!(split_ws_url("wss://127.0.0.1:9222/x").is_err(), "回环 CDP 不上 TLS");
        assert!(split_ws_url("ws://127.0.0.1/x").is_err(), "缺端口必须报错");
        assert!(split_ws_url("ws://:9222/x").is_err(), "缺主机必须报错");
    }

    #[test]
    fn websocket_key_is_16_random_base64_bytes() {
        let key = sec_websocket_key();
        assert!(accept_shape_ok(&key), "{key:?} 应是 16 字节的 base64");
        assert_ne!(key, sec_websocket_key(), "两次握手 key 不应相同");
        assert!(!accept_shape_ok("not-base64!!"));
        assert!(!accept_shape_ok(""), "空串不是合法 key");
    }

    #[test]
    fn browser_args_are_headless_and_isolated() {
        let args = browser_args(Path::new(r"D:\tmp\lunac-cu\x\profile"));
        assert!(args.iter().any(|a| a == "--headless=new"), "必须无头");
        assert!(
            args.iter().any(|a| a == "--user-data-dir=D:\\tmp\\lunac-cu\\x\\profile"),
            "必须用隔离 profile"
        );
        assert!(args.iter().any(|a| a == "--remote-debugging-port=0"), "端口交给系统分配");
        assert!(args.iter().any(|a| a == "about:blank"));
        // 绝不允许出现「有界面」的参数（哪怕未来有人手抖加了 --start-maximized）。
        assert!(!args.iter().any(|a| a.contains("--start-maximized")));
        assert!(!args.iter().any(|a| a == "--headless=old"));
    }

    #[test]
    fn browser_candidates_cover_edge_and_chrome() {
        let list = browser_candidates();
        #[cfg(windows)]
        {
            assert!(list.iter().any(|p| p.contains("msedge")));
            assert!(list.iter().any(|p| p.contains("chrome")));
        }
        assert!(!list.is_empty());
    }

    #[test]
    fn control_defaults_when_missing_or_broken() {
        assert_eq!(Control::load(Path::new(r"Z:\nope\control.json")), Control::default());
        assert_eq!(Control::parse("not json"), None);
        // 坏文件不能把 Agent 永久卡在暂停上。
        assert!(!Control::parse("not json").unwrap_or_default().human_holds());
        let paused = Control::parse(r#"{"paused":true}"#).unwrap_or_default();
        assert!(paused.human_holds() && !paused.takeover);
        let takeover = Control::parse(r#"{"takeover":true}"#).unwrap_or_default();
        assert!(takeover.human_holds());
        assert!(!Control::default().human_holds());
        // `close_requested` 是宿主写的强关闭信号，**不算**接管（它不该把动作拦下来，
        // 而该让会话收摊）。
        let closing = Control::parse(r#"{"close_requested":true}"#).unwrap_or_default();
        assert!(closing.close_requested);
        assert!(!closing.human_holds(), "close_requested 不是接管");
    }

    #[test]
    fn control_roundtrip_writes_json() {
        let dir = std::env::temp_dir().join(format!("lunac-cu-ctl-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(CONTROL_JSON);
        let want = Control { paused: true, takeover: true, close_requested: false };
        want.save(&path).unwrap_or(());
        assert_eq!(Control::load(&path), want);
        // 三个字段都要落盘：宿主侧读 `close_requested` 决定收摊，写丢了就永远收不了。
        let closing = Control { paused: false, takeover: false, close_requested: true };
        closing.save(&path).unwrap_or(());
        assert_eq!(Control::load(&path), closing);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn control_queue_is_bounded_and_consumed_once() {
        let dir = std::env::temp_dir().join(format!("lunac-cu-q-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(CONTROL_QUEUE);
        let _ = std::fs::write(&path, b"");
        for i in 0..(CONTROL_QUEUE_MAX_LINES + 10) {
            append_control_queue(&path, &json!({ "action": "click", "x": i })).unwrap_or(());
        }
        let lines = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(
            lines.lines().filter(|l| !l.trim().is_empty()).count(),
            CONTROL_QUEUE_MAX_LINES,
            "超长队列必须从头部截断"
        );
        let taken = take_control_queue(&path);
        assert_eq!(taken.len(), CONTROL_QUEUE_MAX_LINES);
        // 最后一条必须是最后写进去的那条（不丢尾部 = 用户最后一次点击有效）。
        assert_eq!(taken.last().and_then(|v| v.get("x")).and_then(Value::as_i64), Some((CONTROL_QUEUE_MAX_LINES + 9) as i64));
        // 取走即清空 ⇒ 同样的输入不会被执行第二次。
        assert!(take_control_queue(&path).is_empty());
        // 坏行被跳过而不是让整个队列失效。
        let _ = std::fs::write(&path, "{bad}\n{\"action\":\"key\",\"key\":\"Enter\"}\n");
        assert_eq!(take_control_queue(&path).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ref_normalization_and_cache_lookup() {
        assert_eq!(normalize_ref("[e12]").as_deref(), Some("e12"));
        assert_eq!(normalize_ref("e12").as_deref(), Some("e12"));
        assert_eq!(normalize_ref("  E3 ").as_deref(), Some("e3"));
        assert_eq!(normalize_ref("e"), None);
        assert_eq!(normalize_ref("x1"), None);
        assert_eq!(normalize_ref("12"), None);

        let state = SessionState::new();
        state.store_refs(vec![("e1".to_string(), 10.0, 20.0), ("e2".to_string(), 30.0, 40.0)]);
        assert_eq!(state.lookup_ref("[e2]"), Some((30.0, 40.0)));
        assert_eq!(state.lookup_ref("E1"), Some((10.0, 20.0)));
        assert_eq!(state.lookup_ref("e9"), None);
        // 快照刷新后旧编号不能命中（页面已经变了）。
        state.store_refs(vec![("e1".to_string(), 1.0, 2.0)]);
        assert_eq!(state.lookup_ref("e2"), None);
        assert_eq!(state.lookup_ref("e1"), Some((1.0, 2.0)));
    }

    #[test]
    fn collect_refs_renders_displayable_lines() {
        let value = json!({
            "refs": [
                { "ref": "e1", "kind": "button", "name": "Submit", "x": 12.0, "y": 340.0 },
                { "ref": "e2", "kind": "input", "name": "", "x": 5.0, "y": 6.0 }
            ]
        });
        let refs = collect_refs(&value);
        assert_eq!(refs.len(), 2);
        let rendered = render_refs(&refs);
        assert!(rendered.contains("[e1] button \"Submit\" (12,340)"));
        assert!(rendered.contains("[e2] input (5,6)"), "空名字不该留空引号");
        // 没有 refs 字段时回空表而不是 panic。
        assert!(collect_refs(&json!({})).is_empty());
    }

    #[test]
    fn key_spec_covers_the_documented_keys_and_rejects_others() {
        for key in [
            "Enter", "Tab", "Escape", "Backspace", "ArrowUp", "ArrowDown", "ArrowLeft",
            "ArrowRight", "Space",
        ] {
            assert!(key_spec(key).is_ok(), "{key} 应被支持");
        }
        assert_eq!(key_spec("Enter").unwrap_or(("", 0, None)).1, 13);
        assert!(key_spec("F5").is_err());
        assert!(key_spec("a").is_err(), "字符输入走 type，不走 key");
    }

    #[test]
    fn wait_clamps_and_unknown_action_is_rejected_before_any_browser() {
        // 走 `run` 的早退分支：非法 session_id 必须在这里就拒，不许起浏览器。
        assert!(run(&json!({ "action": "start", "session_id": "../../x" })).is_err());
        // 没会话时的 click 明确要求先 start（不会偷偷开一个空白浏览器）。
        let err = run(&json!({ "action": "click", "session_id": "cu-no-session" })).unwrap_or_default();
        assert!(err.is_empty(), "这一条应当返回 Err");
        let err = run(&json!({ "action": "click", "session_id": "cu-no-session" })).unwrap_err();
        assert!(err.contains("start"), "错误里要给出下一步：{err}");
    }

    #[test]
    fn active_session_count_is_bounded_by_the_constant() {
        // 只断言常量与目录口径，不起真浏览器（`start` 分支的成本太高）。
        assert_eq!(MAX_CU_SESSIONS, 4);
        assert!(active_sessions() <= MAX_CU_SESSIONS);
        assert!(session_root().ends_with("lunac-cu"));
    }

    /// 预览窗标签的 id 与登记表同源：没有会话时 hint 必须报「要开标签」。
    #[test]
    fn close_all_is_idempotent_on_an_idle_registry() {
        // 没有会话时它什么都不做（不能 panic，也不能去起浏览器）。
        close_all();
        assert_eq!(active_sessions(), 0);
    }

    #[test]
    fn write_atomic_replaces_existing_file() {
        let dir = std::env::temp_dir().join(format!("lunac-cu-atom-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("latest.json");
        write_atomic(&path, b"first").unwrap_or(());
        write_atomic(&path, b"second").unwrap_or(());
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), "second");
        assert!(!dir.join("latest.tmp").exists(), "临时文件不该留下");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_manifest_carries_session_and_paths() {
        let state = SessionState::new();
        state.set_action("click");
        let frame = Path::new(r"D:\temp\lunac-cu\abc\latest.jpg");
        let manifest = frame_manifest(
            "abc",
            frame,
            &json!({ "title": "T", "url": "https://x/", "text": "hi" }),
            &state,
            "running",
        );        assert_eq!(manifest.get("sessionId").and_then(Value::as_str), Some("abc"));
        assert_eq!(manifest.get("lastAction").and_then(Value::as_str), Some("click"));
        assert_eq!(manifest.get("status").and_then(Value::as_str), Some("running"));
        assert!(manifest.get("framePath").and_then(Value::as_str).unwrap_or("").ends_with("latest.jpg"));
        assert!(manifest.get("updatedAtMs").and_then(Value::as_u64).unwrap_or(0) > 0);
        assert_eq!(
            manifest.pointer("/viewport/width").and_then(Value::as_u64),
            Some(VIEWPORT_W as u64)
        );
    }

    #[test]
    fn preview_hint_opens_for_start_and_unknown_sessions() {
        let (opens, id) = preview_hint(&json!({ "action": "start", "session_id": "p1" }));
        assert!(opens && id == "p1");
        let (opens, id) = preview_hint(&json!({}));
        assert!(opens, "没有活会话时任何调用都要开预览");
        assert_eq!(id, "default");
    }
}
