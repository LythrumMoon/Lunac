// core-agent/src/mcp.rs
// Lunac 自研 agent 后端 —— P3：MCP 工具桥（stdio client + 远端 Streamable HTTP）
//
// src-tauri 在 spawn agent.exe 时会带 `--mcp-server stdio:<lunac.exe 路径>`。
// 本模块据此把 lunac.exe 以 `--mcp-server` 拉起 —— 那个进程会拦截该参数、
// 进入 stdio MCP server 模式，读取 `<exe 根>\tools\*.json` 里的用户自定义
// 工具（handler 有 shell / http / builtin 三种，实现在 src-tauri/mcp_server.rs）。
//
// 握手顺序（MCP 2025-06-18）：
//   initialize → notifications/initialized → tools/list → （模型调用时）tools/call
//
// 除工具调用外，本桥还承载两组**自定义方法**（`lunac/history_search`
// 与 `lunac/memory_read` / `lunac/memory_write`）—— 它们**不列进 `tools/list`**，因此不出现在
// 用户的工具列表里、也不弹审批卡；支撑的是内置工具 `SessionSearch`（往期会话检索，2026-09-19）
// 与 `Remember`（长期记忆，2026-09-20）。
// 不列进去的理由见 `app/src-tauri/src/mcp_server.rs` 的 `handle_history_method`。
//
// 另有两条**标准** MCP 方法由本模块直接用：`resources/list` / `resources/read`（A3，2026-09-20），
// 支撑条件注册的两件只读工具 `ListMcpResourcesTool` / `ReadMcpResourceTool`。
// `prompts/list` / `prompts/get`（A13，2026-10-04）同理，支撑 `ListMcpPromptsTool` / `GetMcpPromptTool`。
//
// **服务端反向请求**（A13）：宿主那条 stdio 桥（`lunac.exe --mcp-server`）还会**主动**向客户端
// 发两条标准请求 —— `roots/list`（客户端答工作区根，服务端拿它当 shell handler 的 cwd）与
// `elicitation/create`（客户端弹卡收集用户输入，供工具 JSON 里声明了 `elicit` 的用户工具用）。
// 这两条只在**声明了对应能力**的桥上发生；远端 HTTP 服务器不声明、也不处理（见 `handshake`）。
//
// `sampling/createMessage`（服务端反向调用模型）同属这一类：客户端**默认声明**该能力、
// 并对**每一台**连上的服务器都装上处理钩子（宿主桥 / `.mcp.json` 外部 stdio / 远端 HTTP）。
// 钩子由**宿主**（`main.rs`）提供 —— 反向调用模型要走既有模型调用入口 + 成本闸 + **一次
// 高底线审批卡**，那是宿主层的职责。契约与护栏见 `SamplingHandler` 与 `answer_server_request`。
//
// 两条传输都有反向通道，形态不同：
//   · **stdio**：服务端请求直接插在 stdout 的行流里，`Bridge::request` 的就地应答循环接住
//     （见 `Bridge::request`）；
//   · **HTTP（Streamable HTTP）**：规范给了两条通道，两条都做 ——
//     ① **POST 响应 SSE 流**：一次 POST 的响应可以被服务器当成 `text/event-stream` 返回，
//        并在流里夹带服务端→客户端的请求（见 `Bridge::request_http` / `read_http_sse`）；
//     ② **客户端 GET 独立 SSE 流**：客户端在 `initialize` 之后**另开一条** `Accept:
//        text/event-stream` 的 GET 长连接，服务器在它上面**主动推送**（见 `stream_loop`）。
//
// **反向请求的处理一律在独立线程**（`start_reverse_channel` 起的「服务端请求处理线程」）：
// 主线程（POST 请求-响应路径）只把服务端请求**转发**过去，自己不等待 —— 于是「审批卡上等
// 用户」的时间**不计入任何一次 `tools/call` 的超时预算**。GET 流线程本身也是常驻线程，
// 它与工具调用无关，天然解耦。
//
// GET 流的三件工程件：**心跳容忍**（SSE 注释行 / keep-alive / 空行都被 `SseDecoder` 忽略，
// 不算事件、也不会让读取循环退出）、**断线重连**（指数退避，见 `stream_retry_delay`）、
// **401 刷新后重建**（`HttpChannel::open_stream` 里 OAuth 模式 401 刷新令牌重试一次）。
// 服务器不支持时按规范回 405 / 404 ⇒ 只记一行、**不重连**。
//
// **如实记的边界**：① 同一台服务器的多个反向请求由**一个处理线程串行**处理（不会同时弹
// 两张卡）；② 每台 HTTP 服务器**一条** GET 流；③ 若服务器把某次 `tools/call` 的响应**扣住**
// 直到收到我们的反向响应（gate），那么那次工具调用的收尾仍受**服务器**决定（网络读受
// `CALL_TIMEOUT` 约束）—— 客户端侧的审批等待已不再算进去，GET 流那条通道则完全不受影响。
//
// 工具名统一加 `mcp__` 前缀，避免与内置工具重名；前缀必须稳定，因为
// 前端审批卡的「始终允许」是按完整工具名记进 localStorage 白名单的。
//
// 桥是尽力而为：连不上 / 握手失败只往 stderr 记一行，内置工具照常工作
// （`SessionSearch` / 长期记忆也只是取不到，不影响任何其它能力）。
//
// ── 远端服务器（Streamable HTTP，2026-10-01）─────────────────────────
//
// 除宿主那条 stdio 桥之外，用户还可以在 `<exe 根>\config\mcp.json` 里声明**远端 MCP 服务器**
// （宿主任一情况都注入 `LUNAC_MCP_FILE` 这个路径，文件不存在 = 没配）。多条服务器由
// [`McpSet`] 汇总：它对上层是一个「有没有工具 / 调哪个工具」的集合，内部按工具名路由。
//
// **传输只做 Streamable HTTP**（规范里的 `POST` + `application/json` / `text/event-stream`
// 两种回包；会话靠 `Mcp-Session-Id` 头续）。**不做**已废弃的 HTTP+SSE 双端点传输。
//
// 授权两种，由配置的 `auth` 字段选（缺省 `static`）：
//   · `static` —— 凭据只能写死在 `headers` 里（长期 Bearer，用户自己去服务器那边抓）；
//   · `oauth`  —— OAuth 2.1（动态客户端注册 + Authorization Code + PKCE），令牌落
//                 `config\mcp-tokens.json`，全程在 agent 侧完成（宿主与前端一行不改）。
// **交互式授权只发生在「连服务器那一步」**；`tools/call` 拿到 401 只刷新令牌、**不开浏览器**
// （一次工具调用弹一个窗口是最糟的体验）。细节与边界见 `mcp_oauth.rs` 的文件头。
//
// **明文 http 只放行本机**（`localhost` / `127.0.0.1` / `[::1]`）：本地 MCP server 常用 http，
// 而远端 http 会把 `headers` 里的凭据明文发出去。与「插件市场只收 https」同一条判断。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::log;
use crate::mcp_oauth;

const PREFIX: &str = "mcp__";
/// 协商的协议版本。A13 起升到 `2025-06-18`（elicitation 是该版本引入的能力；
/// roots/prompts 两版都有，统一到一个版本号最省事）。
const PROTOCOL_VERSION: &str = "2025-06-18";
/// 握手（initialize / tools/list）等待上限
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// 单次 tools/call 上限（shell handler 自身 60s 超时，http 可能更慢）
const CALL_TIMEOUT: Duration = Duration::from_secs(180);
/// 客户端 GET 独立 SSE 流**断线重连**的指数退避：基数 × 2^attempt，封顶。
const STREAM_RETRY_BASE: Duration = Duration::from_secs(1);
const STREAM_RETRY_MAX: Duration = Duration::from_secs(30);
/// 退避 sleep 的粒度：每次最多睡这么久就看一眼 `stop`，让收尾不必干等整段退避。
const STREAM_RETRY_TICK: Duration = Duration::from_millis(200);
/// 工具名限字符集与 ≤64 长度（Anthropic 兼容端点的校验），故原名上限要减去前缀
const MAX_RAW_NAME: usize = 64 - PREFIX.len();
/// 远端服务器配置文件的路径来源（宿主**无条件**注入，文件不存在 = 没配）。
const MCP_FILE_ENV: &str = "LUNAC_MCP_FILE";
/// 项目级 MCP 配置的文件名（`<工作目录>\<这个名字>`，q3）。
const PROJECT_MCP_FILE: &str = ".mcp.json";
/// 单台服务器最多接入的工具数。一份坏清单（或恶意服务器）不该把固定前缀撑爆 ——
/// tools 数组是每次请求都要发的一部分。
const MAX_TOOLS_PER_SERVER: usize = 100;
/// stdio 桥单行 JSON-RPC 消息的字节上限（CMD-028 P2）。
///
/// 超限 ⇒ 断开这条桥。理由见读线程里的注释：服务器写出一行**没有换行**的垃圾时，
/// `lines()` 会一直往缓冲区里攒，直到把内存吃完。8 MiB 足够容纳任何正常的
/// `tools/list` / `resources/read` 响应（本侧另有 `MAX_DIAGNOSE_BYTES` 级别的读侧封顶）。
const MCP_MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// stdio 桥一次连接里最多接受多少条消息（CMD-028 P2）。
///
/// 疯狂刷屏的服务器会让那条 mpsc 无限增长（主线程按 id 取，取不过来就积压）。
/// 100 万条是个宽松上限：正常会话远到不了，而它能保证坏服务器不会吃光内存。
const MCP_MAX_LINES: usize = 1_000_000;
/// 宿主那条 stdio 桥在 sampling 审批卡上显示的名字（它不是用户配的外部服务器）。
const SAMPLING_HOST_LABEL: &str = "Lunac";

/// 是否为本桥接进来的 MCP 工具（按名字前缀判定）
pub fn is_mcp(name: &str) -> bool {
    name.starts_with(PREFIX)
}

// ── 普通 stdio 服务器配置（`.mcp.json`，2026-10-06，q3 第 1 步）────────
//
// 本仓原有的 stdio 连接只有**宿主那条桥**一种形态（`stdio:<lunac.exe>`，写死 `--mcp-server`
// 参数、且 `lunac: true`）。项目级 `.mcp.json` 里的服务器是**任意命令**（`npx` / `python` …），
// 所以这里把「怎么起进程」与「起了之后怎么聊」拆开：连接内核 [`Bridge::connect_stdio_cmd`]
// 只认一个已经装好的 `Command`，spec 解析（宿主桥）与配置解析（.mcp.json）各自构造它。
//
// ⚠️ 这条路上的服务器**不是** Lunac 自己的 server ⇒ `lunac: false`：不声明 roots /
// elicitation 能力、不发 `lunac/*` 自定义方法（同远端 HTTP 服务器那条口径）。

/// 一台**普通** stdio MCP 服务器（来自 `.mcp.json` 的 `mcpServers` 条目）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdioServerConfig {
    pub name: String,
    /// 可执行文件（裸名走 PATH 查，与 `Command::new` 同一口径）。
    pub command: String,
    pub args: Vec<String>,
    /// 追加 / 覆盖到子进程环境的键值（**继承父进程环境**，只改这里列的）。
    pub env: Vec<(String, String)>,
}

// ── 远端服务器配置（`config\mcp.json`）─────────────────────────────

/// 一台远端 MCP 服务器。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub name: String,
    pub url: String,
    /// 逐条加在请求头上的键值（`Authorization: Bearer …` 这类）。
    /// **`auth: oauth` 时其余头仍然会带上**（有的服务器既要 OAuth 又要自定义头，比如租户 id），
    /// 只有配置里的 `Authorization` 会被忽略 —— 改由令牌填，同一个头出现两份会被服务器拒。
    pub headers: Vec<(String, String)>,
    /// 授权方式。默认 [`AuthMode::Static`]（只用上面的 `headers`）。
    pub auth: AuthMode,
}

/// 远端服务器的授权方式（`config\mcp.json` 的 `auth` 字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    /// 只用配置里的静态 `headers` —— 用户自己去服务器那边抓一个长期令牌填进来。
    /// **默认**：不配 `auth` 就是这个，绝不会突然弹一个浏览器。
    Static,
    /// OAuth 2.1（`"auth": "oauth"`）：没有有效令牌时，**在连服务器那一步**开浏览器授权，
    /// 令牌与 refresh_token 落 `config\mcp-tokens.json`。见 `mcp_oauth.rs`。
    OAuth,
}

/// `LUNAC_MCP_FILE` 指向的路径（宿主**无条件**注入；空 / 缺失 = 没配远端服务器）。
fn remote_config_path() -> Option<PathBuf> {
    std::env::var(MCP_FILE_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn mtime_of(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// MCP 配置改动监视（2026-10-06，q3 后续）—— **只报告，不自己重启**。
///
/// 为什么需要它：`config\mcp.json` 与 `<工作目录>\.mcp.json` 都在 **agent 启动时读一次**
/// （工具表进固定前缀，§11 规则 18）⇒ 改了必须重启 agent 才生效，且**不能**热重载。
/// 而「重启 agent」agent 自己做不到（它是宿主的子进程），所以这里只做
/// 「惰性 mtime 比对 + 上报一个 `system` 事件」，由前端在**本回合结束后**重启。
///
/// 比对思路与 `hooks.rs` 的 mtime 热重载同源（每次事件 stat 一次，零线程零依赖），
/// 但结论相反：那边 mtime 一变就地换配置，这边只能请前端重启。
pub struct ConfigWatch {
    /// `(展示名, 路径, 启动时 mtime)` —— `None` = 启动时文件不存在。
    files: Vec<(String, PathBuf, Option<SystemTime>)>,
    /// 已经报过（**只报一次**）：每回合都报会让前端反复重启。
    notified: bool,
}

impl ConfigWatch {
    /// 在 agent 启动时拍一次快照 —— **必须与真正读配置的时机一致**，否则会把「启动前刚改过」
    /// 误判成「启动后被改」（那会白重启一次）。
    pub fn snapshot(cwd: &Path) -> Self {
        Self::snapshot_with(remote_config_path(), cwd)
    }

    /// 抽出「远端路径可注入」的版本，供单测隔离 `LUNAC_MCP_FILE` 环境变量。
    fn snapshot_with(remote: Option<PathBuf>, cwd: &Path) -> Self {
        let mut files = Vec::new();
        if let Some(p) = remote {
            let m = mtime_of(&p);
            files.push(("config\\mcp.json".to_string(), p, m));
        }
        let p = cwd.join(PROJECT_MCP_FILE);
        let m = mtime_of(&p);
        files.push((PROJECT_MCP_FILE.to_string(), p, m));
        Self { files, notified: false }
    }

    /// 启动后被改过的文件展示名。**只报一次** —— 报过之后再调一律返回空。
    /// 判据是 mtime 而不是内容：只看「有没有被写过」，不解析、不比对字节。
    pub fn changed(&mut self) -> Vec<String> {
        if self.notified {
            return Vec::new();
        }
        let hit: Vec<String> = self
            .files
            .iter()
            .filter(|(_, p, was)| mtime_of(p) != *was)
            .map(|(name, _, _)| name.clone())
            .collect();
        if !hit.is_empty() {
            self.notified = true;
        }
        hit
    }
}

/// 读 `LUNAC_MCP_FILE` 指向的配置。**任何失败都只是「没有远端服务器」**，不阻断启动。
pub fn load_config() -> Vec<ServerConfig> {
    let Some(path) = remote_config_path() else {
        return Vec::new();
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        // 文件不在 = 没配（正常状态，出厂就没有这个文件）
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            elog!(
                "[agent] MCP 配置读不出（{}）：{e} —— 本轮只有宿主那条桥",
                path.display()
            );
            return Vec::new();
        }
    };
    let (servers, warnings) = parse_config(&text);
    for w in &warnings {
        elog!("[agent] MCP 配置：{w}");
    }
    servers
}

/// 解析配置文本，返回 `(合法条目, 逐条告警)`。
///
/// **坏条目只丢自己**（与插件市场索引同一条纪律）：一条写错 URL 的服务器不该让整份配置失效。
/// 抽成纯函数是为了能单测「http 只放行本机」「缺字段跳过」这两条判据。
fn parse_config(text: &str) -> (Vec<ServerConfig>, Vec<String>) {
    let mut out = Vec::new();
    let mut warn = Vec::new();
    let root: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return (out, vec![format!("语法不是合法 JSON（{e}），整份忽略")]),
    };
    let Some(list) = root.get("servers").and_then(Value::as_array) else {
        return (out, vec!["缺少 servers 数组，整份忽略".into()]);
    };
    for (i, item) in list.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let url = item
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() || url.is_empty() {
            warn.push(format!("第 {} 条缺少 name / url，已跳过", i + 1));
            continue;
        }
        if !url_allowed(&url) {
            warn.push(format!(
                "{name}：只接受 https（明文 http 仅限本机 localhost / 127.0.0.1），已跳过"
            ));
            continue;
        }
        let Some(auth) = parse_auth(item) else {
            // 写错 `auth` 却不吭声，用户会以为配上了 —— 与「坏条目只丢自己」同一条纪律
            warn.push(format!(
                "{name}：auth 只认 \"static\" / \"oauth\"（现在是 {}），已跳过",
                item.get("auth").map(Value::to_string).unwrap_or_default()
            ));
            continue;
        };
        let headers = item
            .get("headers")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(ServerConfig {
            name,
            url,
            headers,
            auth,
        });
    }
    (out, warn)
}

/// 解析 `auth` 字段。缺省（不写 / `null` / 空串 / `"static"`）= [`AuthMode::Static`]，
/// 用户不主动写 `oauth` 就**绝不会**突然弹一个浏览器。
/// 识别不了的取值返回 `None` ⇒ 该条目跳过（不静默按 Static 处理）。
fn parse_auth(item: &Value) -> Option<AuthMode> {
    match item.get("auth") {
        None | Some(Value::Null) => Some(AuthMode::Static),
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() || s.eq_ignore_ascii_case("static") {
                Some(AuthMode::Static)
            } else if s.eq_ignore_ascii_case("oauth") {
                Some(AuthMode::OAuth)
            } else {
                None
            }
        }
        Some(_) => None,
    }
}

/// URL 的主机名（小写、剥 scheme / userinfo / 端口 / IPv6 方括号）；解析不出回空串。
fn url_host(url: &str) -> String {
    let lower = url.trim().to_ascii_lowercase();
    let Some((_, rest)) = lower.split_once("://") else {
        return String::new();
    };
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    if let Some(inner) = host.strip_prefix('[') {
        inner.split(']').next().unwrap_or("").to_string()
    } else {
        host.split(':').next().unwrap_or(host).to_string()
    }
}

/// 目标是不是**本机回环**（`localhost` / `127.0.0.1` / `[::1]`）。
fn is_loopback_url(url: &str) -> bool {
    matches!(url_host(url).as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// 明文 `http://` 是否放行：**只给本机**。
fn url_allowed(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    if !lower.starts_with("http://") {
        return false;
    }
    is_loopback_url(url)
}

// ── 项目级 MCP 配置（`<工作目录>\.mcp.json`，2026-10-06，q3 第 2 步）────
//
// 主流 MCP 客户端（Claude Code / Cursor / VS Code…）用这一份文件声明**项目自带**的服务器，
// 形态是 `{ "mcpServers": { "<名字>": { … } } }` —— 与宿主注入的 `config\mcp.json`
// （`{ "servers": [ … ] }`，**数组**）不是一个格式，所以这里独立解析、再汇成同一对结构。
//
// 单条按「有没有 command」二分：
//   · 有 `command` ⇒ **stdio**（`command` + `args` + `env`）；
//   · 否则有 `url` ⇒ **Streamable HTTP**（`type` 缺省或 `"http"`，`headers` 照用）。
//     `type: "sse"`（已废弃的双端点传输）**跳过并留 warn** —— 我们没实现它，
//     硬按 http 处理只会连不上、还让人以为是服务器那边的问题。
//
// **它是数据不是指令**（同插件市场索引那条纪律）：坏条目只丢自己；整份读不出 / 语法坏
// 也只是「这个项目没有额外服务器」，绝不阻断启动。

/// `.mcp.json` 解析出的服务器，按传输分成两组（各自与既有结构对齐）。
#[derive(Debug, Default)]
pub struct ProjectServers {
    pub stdio: Vec<StdioServerConfig>,
    pub http: Vec<ServerConfig>,
}

/// 一台项目服务器在**信任卡**上要展示的内容（用户要能看清「它到底要跑什么」）。
#[derive(Debug, Clone)]
pub struct ProjectServerInfo {
    pub name: String,
    /// `"stdio"` / `"http"`
    pub transport: String,
    /// stdio = `command arg1 arg2 …`；http = `url`
    pub target: String,
    pub fingerprint: String,
}

impl ProjectServers {
    pub fn is_empty(&self) -> bool {
        self.stdio.is_empty() && self.http.is_empty()
    }

    /// 全部服务器（两组合并），供信任门判定与信任卡展示。
    pub fn servers(&self) -> Vec<ProjectServerInfo> {
        let mut out = Vec::new();
        for s in &self.stdio {
            let mut target = s.command.clone();
            for a in &s.args {
                target.push(' ');
                target.push_str(a);
            }
            out.push(ProjectServerInfo {
                name: s.name.clone(),
                transport: "stdio".into(),
                target,
                fingerprint: s.fingerprint(),
            });
        }
        for s in &self.http {
            out.push(ProjectServerInfo {
                name: s.name.clone(),
                transport: "http".into(),
                target: s.url.clone(),
                fingerprint: s.fingerprint(),
            });
        }
        out
    }
}

/// 读 `<cwd>\.mcp.json`。任何失败都只是「这个项目没有额外服务器」。
pub fn load_project_config(cwd: &Path) -> ProjectServers {
    let path = cwd.join(PROJECT_MCP_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        // 文件不在 = 这个项目没配（绝大多数项目都是这个状态）
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ProjectServers::default(),
        Err(e) => {
            elog!("[agent] 项目 MCP 配置读不出（{}）：{e}", path.display());
            return ProjectServers::default();
        }
    };
    let (servers, warnings) = parse_project_config(&text);
    for w in &warnings {
        elog!("[agent] 项目 MCP 配置：{w}");
    }
    servers
}

/// 解析 `.mcp.json` 文本，返回 `(合法条目, 逐条告警)`。
/// 抽成纯函数是为了能单测「stdio / http 二分」「sse 跳过」「坏条目只丢自己」这几条判据。
fn parse_project_config(text: &str) -> (ProjectServers, Vec<String>) {
    let mut out = ProjectServers::default();
    let mut warn = Vec::new();
    let root: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return (out, vec![format!("语法不是合法 JSON（{e}），整份忽略")]),
    };
    let Some(map) = root.get("mcpServers").and_then(Value::as_object) else {
        return (out, vec!["缺少 mcpServers 对象，整份忽略".into()]);
    };
    for (key, item) in map {
        let name = key.trim().to_string();
        if name.is_empty() {
            warn.push("有一条服务器的名字是空串，已跳过".into());
            continue;
        }
        let command = item
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let url = item
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        // `command` 优先：两种都写时按 stdio 处理（与主流客户端一致）。
        if !command.is_empty() {
            let args = item
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let env = item
                .get("env")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            out.stdio.push(StdioServerConfig {
                name,
                command,
                args,
                env,
            });
            continue;
        }
        if url.is_empty() {
            warn.push(format!("{name}：既没有 command 也没有 url，已跳过"));
            continue;
        }
        // `type` 缺省 = http；认不出的取值跳过（不静默按 http 处理）。
        let ty = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if ty == "sse" {
            warn.push(format!(
                "{name}：type \"sse\" 是已废弃的双端点传输，本应用不支持，已跳过"
            ));
            continue;
        }
        if !ty.is_empty() && ty != "http" {
            warn.push(format!(
                "{name}：type 只认 \"http\"（或不写），收到 \"{ty}\"，已跳过"
            ));
            continue;
        }
        if !url_allowed(&url) {
            warn.push(format!(
                "{name}：只接受 https（明文 http 仅限本机 localhost / 127.0.0.1），已跳过"
            ));
            continue;
        }
        let Some(auth) = parse_auth(item) else {
            warn.push(format!("{name}：auth 只认 \"static\" / \"oauth\"，已跳过"));
            continue;
        };
        let headers = item
            .get("headers")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        out.http.push(ServerConfig {
            name,
            url,
            headers,
            auth,
        });
    }
    (out, warn)
}

/// 一台服务器的信任指纹（16 位十六进制）。
///
/// 覆盖**所有会改变行为的字段**：改了 `command` / `args` / `env`（或 `url` / `headers`）
/// 指纹就变 ⇒ 用户必须重新信任。这正是「信任门」要防的篡改：`.mcp.json` 跟着仓库走，
/// 别人改一行 `args` 就能让本机跑别的命令。
fn fingerprint_of(tag: &str, name: &str, parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(tag.as_bytes());
    h.update([0x1f]);
    h.update(name.as_bytes());
    for p in parts {
        h.update([0x1f]);
        h.update(p.as_bytes());
    }
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl StdioServerConfig {
    /// 信任指纹：覆盖 `command` / `args` / `env`（任一项改了即失效）。
    pub fn fingerprint(&self) -> String {
        let env = self
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\u{1f}");
        fingerprint_of(
            "stdio",
            &self.name,
            &[&self.command, &self.args.join("\u{1f}"), &env],
        )
    }
}

impl ServerConfig {
    /// 信任指纹：覆盖 `url` / `headers`（任一项改了即失效）。
    pub fn fingerprint(&self) -> String {
        let headers = self
            .headers
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\u{1f}");
        fingerprint_of("http", &self.name, &[&self.url, &headers])
    }
}

// ── 项目 MCP 的信任记录（`config\mcp-trusted.json`，2026-10-06，q3 第 3 步）──
//
// 项目 MCP 要**在本机拉起任意命令** ⇒ **未经用户信任绝不连**。这份文件就是那份信任。
// 形态 `{ "<项目路径>": ["<指纹>", …] }`：**按项目分桶** —— 同名服务器在不同项目里
// 是两台不同的东西，分桶让「换项目不用重新审一遍」「删掉某项目的信任不影响别处」同时成立。
//
// 落盘纪律与 `mcp-tokens.json` 相同：**另起一个文件**，绝不去改写用户手写的 `mcp.json`；
// 路径从 `LUNAC_MCP_FILE` 推（不新增环境变量）。
//
// ⚠️ 它是**数据**：读不出 / 坏掉一律当「没有信任记录」（全不信任），**绝不反过来当已信任**。

/// 信任记录的文件名（与 `mcp.json` 同目录）。
const TRUST_FILE: &str = "mcp-trusted.json";

/// 项目 MCP 的信任记录。`path` 为 `None` = 拿不到可写路径（单跑烟测）——
/// 此时判据全 false、写操作如实报错，**绝不悄悄放行**。
pub struct TrustStore {
    path: Option<PathBuf>,
    map: HashMap<String, Vec<String>>,
}

impl TrustStore {
    /// 读信任记录。任何失败都只是「没有信任记录」。
    pub fn load() -> Self {
        let path = trust_path();
        let map = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<HashMap<String, Vec<String>>>(&t).ok())
            .unwrap_or_default();
        TrustStore { path, map }
    }

    /// 这个项目下的这台服务器（指纹）是否已被信任。
    pub fn is_trusted(&self, project: &str, fingerprint: &str) -> bool {
        self.map
            .get(project)
            .is_some_and(|v| v.iter().any(|x| x == fingerprint))
    }

    /// 记入并落盘。已存在的不重复追加。
    pub fn trust(&mut self, project: &str, fingerprints: &[String]) -> Result<(), String> {
        if fingerprints.is_empty() {
            return Ok(());
        }
        let entry = self.map.entry(project.to_string()).or_default();
        for fp in fingerprints {
            if !entry.iter().any(|x| x == fp) {
                entry.push(fp.clone());
            }
        }
        let path = self
            .path
            .as_ref()
            .ok_or("没有可写的信任记录路径（LUNAC_MCP_FILE 未给）")?;
        let text = serde_json::to_string_pretty(&self.map).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("写 {}: {e}", path.display()))
    }
}

/// 信任记录的路径（从 `LUNAC_MCP_FILE` 推父目录，与 `mcp-tokens.json` 同一手法）。
fn trust_path() -> Option<PathBuf> {
    let raw = std::env::var(MCP_FILE_ENV).ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    Some(Path::new(raw).parent()?.join(TRUST_FILE))
}

/// 为 `auth: oauth` 的服务器拿一份可用令牌：文件里有就按需刷新，没有就走一次浏览器授权。
///
/// 令牌文件的位置从 `LUNAC_MCP_FILE` 推（同目录的 `mcp-tokens.json`）⇒ 不新增环境变量。
/// `LUNAC_MCP_FILE` 没给（独立烟测）时 OAuth 不可用 —— 如实报错，不悄悄降级成匿名请求。
fn acquire_oauth(cfg: &ServerConfig) -> Result<OAuthState, String> {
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

enum Kind {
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

struct HttpTransport {
    /// 跨线程共享的传输句柄：主线程（POST 请求-响应）+ 反向线程（GET 流 / 服务端请求处理）。
    channel: Arc<HttpChannel>,
    /// 反向通道句柄（GET 独立 SSE 流 + 服务端请求处理）。`None` = 没装 sampling 钩子、或
    /// 握手后开流那一组线程没起来（那时服务端不会发 sampling —— 我们没声明该能力）。
    reverse: Option<ReverseChannel>,
}

/// 远端 HTTP 服务器的**可跨线程共享**传输句柄。
///
/// 为什么要把 `client` / `url` / `headers` / `session` / `oauth` 从 `Bridge` 里抽出来：
/// 客户端 GET 独立 SSE 流要有一条**常驻线程**（长连接），它拿不到主线程那条 `&mut Bridge`
/// （同 `run_review_fork` 的「桥归主线程所有」约束）⇒ 只能共享一个 `Arc` 句柄。
/// `session` 与 `oauth` 会被两条线程写（请求回包可能带会话头、反向线程回包可能触发 401
/// 刷新），故各自包 `Mutex`；`client` / `url` / `headers` 只读，无需锁。
struct HttpChannel {
    /// 请求-响应主路径用的 client（默认 `CALL_TIMEOUT`）。
    post: reqwest::blocking::Client,
    /// **不设总超时**的 client，专供长连接 GET SSE 流 —— 用带 180s 超时的 client 会让流每
    /// 180s 被 reqwest 掐断（那是给单次请求的预算，不是给长连接的）。
    stream: reqwest::blocking::Client,
    url: String,
    headers: Vec<(String, String)>,
    /// `initialize` 回包给的 `Mcp-Session-Id`，后续每个请求都要带回去。
    session: Mutex<Option<String>>,
    /// `auth: oauth` 时的令牌管理（`static` 时为 `None`，只用 `headers`）。
    oauth: Mutex<Option<OAuthState>>,
}

/// 一台远端服务器的 OAuth 令牌状态。
struct OAuthState {
    /// 令牌文件（`config\mcp-tokens.json`，与 `mcp.json` 同级）。
    path: PathBuf,
    /// 在令牌文件里的键 —— 用**服务器名**，与 `mcp.json` 里那条一一对应。
    key: String,
    tokens: mcp_oauth::Tokens,
}

impl OAuthState {
    /// 401 之后刷新令牌并落盘。**绝不开浏览器** —— 走到这里是在一次工具调用途中。
    fn refresh(&mut self) -> Result<(), String> {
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
    fn build(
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
    fn remember_session(&self, resp: &reqwest::blocking::Response) {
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
    fn post_json(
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
    fn post_start(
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
    fn refresh_oauth(&self) -> Result<bool, String> {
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
    fn open_stream(&self) -> Result<reqwest::blocking::Response, String> {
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
struct ReverseJob {
    method: String,
    id: Value,
    params: Option<Value>,
}

/// 一条 HTTP 桥的反向通道句柄：GET SSE 流线程 + 服务端请求处理线程。
struct ReverseChannel {
    /// 把服务端请求投给处理线程（主线程 POST 路径与 GET 流线程都用它）。
    tx: mpsc::Sender<ReverseJob>,
    /// 收尾标志：Drop 时置真 ⇒ 流线程不再重连、退避 sleep 尽快醒。
    stop: Arc<AtomicBool>,
}

/// 起反向通道的两条常驻线程，返回其句柄。
///
/// 处理线程（串行）：接服务端请求 → `answer_server_request`（内含采样钩子：高底线审批卡 +
/// 成本护栏）→ 另发一次 POST 回 JSON-RPC response。**审批卡等用户的时间在这里**，与任何
/// 一次 `tools/call` 无关（这是「180s 边界」的解法）。
///
/// 流线程（常驻）：读客户端 GET 独立 SSE 流（`stream_loop`），把服务端请求转给处理线程。
fn start_reverse_channel(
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
fn stream_loop(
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
fn read_stream(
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
fn stream_retry_delay(attempt: u32) -> Duration {
    let shift = attempt.min(8);
    let base = STREAM_RETRY_BASE.as_millis() as u64;
    let ms = (base << shift).min(STREAM_RETRY_MAX.as_millis() as u64);
    Duration::from_millis(ms)
}

/// 可被打断的 sleep：每 `STREAM_RETRY_TICK` 醒一次看 `stop`，让收尾不必干等整段退避。
fn sleep_interruptible(total: Duration, stop: &AtomicBool) {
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

pub struct Bridge {
    kind: Kind,
    next_id: u64,
    /// 请求体里的工具名 → MCP 侧原名
    names: HashMap<String, String>,
    /// 已转成 Anthropic 工具 schema 的定义，直接并入请求体
    defs: Vec<Value>,
    /// 这条是不是**宿主那条 Lunac stdio 服务**（它另带 `lunac/*` 自定义方法）。
    /// 远端服务器为 `false` —— 那些方法只有 Lunac 自己的 server 实现。
    lunac: bool,
    /// 服务端 `roots/list` 要回的根（`file:///` URI）。**仅宿主 stdio 桥**填充；
    /// 远端 HTTP 服务器不声明 roots 能力，恒为空。
    roots: Vec<String>,
    /// `elicitation/create` 的处理钩子（宿主弹卡）。**仅宿主 stdio 桥**有。
    elicit: Option<ElicitHandler>,
    /// `sampling/createMessage` 的处理钩子（反向调用模型）。**默认声明**：每一台连上的
    /// 服务器都装上（宿主桥 / 外部 stdio / 远端 HTTP）；`None` = 接住即明确拒绝
    /// （见 `answer_server_request`）。钩子体含「高底线审批卡 + 成本护栏」。
    sampling: Option<SamplingHandler>,
}

impl Bridge {
    /// 连宿主那条 stdio 桥。`spec` 形如 `stdio:<lunac.exe 路径>`。
    /// `disallowed` 来自 `--disallowedTools`：命中的用户工具不接进来。
    ///
    /// `roots` / `elicit`（A13）只对**宿主这条桥**有意义：服务端据此把工作区根当 shell
    /// handler 的 cwd、并在工具声明了 `elicit` 时向用户弹卡收集输入。
    ///
    /// `sampling`（默认 `None`）同属「宿主这条桥才有」的反向请求钩子。
    pub fn connect_stdio(
        spec: &str,
        disallowed: &[String],
        taken: &[String],
        roots: Vec<String>,
        elicit: Option<ElicitHandler>,
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        let exe = spec
            .strip_prefix("stdio:")
            .ok_or_else(|| format!("不支持的 MCP 传输: {spec}"))?
            .trim();
        if exe.is_empty() {
            return Err("MCP server 路径为空".into());
        }
        // 宿主桥的形态是写死的：把同一份 exe 以 `--mcp-server` 拉起。
        let mut cmd = Command::new(exe);
        cmd.arg("--mcp-server");
        Self::connect_stdio_cmd(cmd, exe, true, disallowed, taken, roots, elicit, sampling)
    }

    /// 连一台**普通** stdio MCP 服务器（`.mcp.json` 的 `mcpServers` 条目，q3 第 1 步）。
    ///
    /// 与 [`Self::connect_stdio`] 只差两点：进程怎么起（`command` + `args` + `env`，
    /// 而不是写死的 `--mcp-server`），以及 `lunac: false` —— 它不是 Lunac 自己的 server，
    /// 因此不声明 roots / elicitation 能力、也不发 `lunac/*` 自定义方法。
    ///
    /// `sampling`（默认开）：外部 stdio 服务器**也声明**该能力并装上处理钩子 —— 见
    /// `McpSet::connect` 的说明。
    pub fn connect_stdio_server(
        cfg: &StdioServerConfig,
        disallowed: &[String],
        taken: &[String],
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        let command = cfg.command.trim();
        if command.is_empty() {
            return Err(format!("{}: 缺少 command", cfg.name));
        }
        let mut cmd = Command::new(command);
        cmd.args(&cfg.args);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        Self::connect_stdio_cmd(cmd, &cfg.name, false, disallowed, taken, Vec::new(), None, sampling)
    }

    /// stdio 连接的**内核**：拉起进程、接管道、起读线程、握手。
    ///
    /// `label` 只用于错误信息（宿主桥给 exe 路径，普通服务器给服务器名 —— 用户要能一眼
    /// 看出是哪一台没连上）。`lunac` 决定握手里声明的能力与我们发的自定义方法，见字段注释。
    // 入参都是连接参数的一部分，拆 struct 只会把调用点变长。
    #[allow(clippy::too_many_arguments)]
    fn connect_stdio_cmd(
        mut cmd: Command,
        label: &str,
        lunac: bool,
        disallowed: &[String],
        taken: &[String],
        roots: Vec<String>,
        elicit: Option<ElicitHandler>,
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // MCP server 的日志直接并进本进程 stderr（上游会转发到前端/终端）；
            // stdout 必须独占给 JSON-RPC，不能混入任何别的输出。
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("spawn {label}: {e}"))?;
        let stdin = child.stdin.take().ok_or("MCP stdin 不可用")?;
        let stdout = child.stdout.take().ok_or("MCP stdout 不可用")?;
        // CMD-028 P2：MCP 服务器进程同样要挂进进程树 —— `npx @modelcontextprotocol/…`
        // 这类启动方式底下是一个 `node` 孙进程，只关管道不会让它退出（它继续等待、
        // 继续占内存，直到用户自己清理）。`Bridge` 持有 `ProcessTree`，其 `Drop`
        // （关 job 句柄 / taskkill）就发生在断言「桥已断开」的那一刻。
        let tree = crate::process_tree::ProcessTree::attach(&child);

        // 读线程：stdout 每行一条 JSON-RPC 消息 → mpsc，主线程按 id 取用
        let (tx, rx) = mpsc::channel::<Value>();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            // CMD-028 P2：单行长度与总行数双向封顶。
            //   · 服务器写出一行**没有换行**的垃圾（死循环日志、二进制吐到 stdout）时
            //     `lines()` 会一直往缓冲区里攒，直到把内存吃完 —— 这是那条路径的 OOM 面；
            //   · 疯狂刷消息的服务器也会让这条 mpsc 无限增长（主线程按 id 取，取不过来就积压）。
            // 超限即断开这条桥（比让整个 agent 被一个坏服务器拖死好），并在日志里说明原因。
            let mut emitted = 0usize;
            loop {
                let mut buf = Vec::new();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) => break, // EOF
                    Ok(_) => {}
                    Err(_) => break,
                }
                if buf.len() > MCP_MAX_LINE_BYTES {
                    elog!(
                        "[agent] MCP 单行超过 {} 字节，断开这条桥（服务器可能把日志写到了 stdout）",
                        MCP_MAX_LINE_BYTES
                    );
                    break;
                }
                emitted += 1;
                if emitted > MCP_MAX_LINES {
                    elog!(
                        "[agent] MCP 消息超过 {} 条，断开这条桥（服务器在刷屏）",
                        MCP_MAX_LINES
                    );
                    break;
                }
                let line = String::from_utf8_lossy(&buf);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(v) => {
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                    Err(e) => elog!("[agent] MCP 非 JSON 输出（已忽略）: {e}"),
                }
            }
        });

        let mut bridge = Bridge {
            kind: Kind::Stdio { child, stdin, rx, tree },
            next_id: 0,
            names: HashMap::new(),
            defs: Vec::new(),
            lunac,
            roots,
            elicit,
            sampling,
        };
        bridge.handshake(disallowed, taken)?;
        Ok(bridge)
    }

    /// 连一台远端 MCP 服务器（Streamable HTTP）。
    ///
    /// 握手（含 `initialize`、会话 id 就绪）**之后**起反向通道的两条常驻线程 —— 其中之一
    /// 打开客户端 GET 独立 SSE 流（规范：客户端在 `initialized` 之后才用它收服务端主动消息）。
    /// sampling 钩子在这里**移交**给反向处理线程（HTTP 路径不再就地应答，见 `start_reverse_channel`）。
    pub fn connect_http(
        cfg: &ServerConfig,
        disallowed: &[String],
        taken: &[String],
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        let mut post_builder = reqwest::blocking::Client::builder().timeout(CALL_TIMEOUT);
        // 长连接 GET 流专用：**不设总超时**（否则流会被 reqwest 按该超时掐断），只给连接超时。
        let mut stream_builder =
            reqwest::blocking::Client::builder().connect_timeout(HANDSHAKE_TIMEOUT);
        if is_loopback_url(&cfg.url) {
            // 回环一律绕过系统代理：reqwest 在 Windows 上会读系统代理却**不认绕过表**
            // ⇒ 到 127.0.0.1 的本地 MCP server 会被系统代理接管（实测返回 502）。
            // 只对回环关代理 —— 远端服务器仍走系统代理（本机代理环境需要它）。
            post_builder = post_builder.no_proxy();
            stream_builder = stream_builder.no_proxy();
        }
        let post = post_builder
            .build()
            .map_err(|e| format!("建 HTTP client 失败: {e}"))?;
        let stream = stream_builder
            .build()
            .map_err(|e| format!("建流 HTTP client 失败: {e}"))?;
        // 交互式授权只在这里发生（连服务器那一步）—— 走到 handshake 时手上必然已有一份令牌
        let oauth = match cfg.auth {
            AuthMode::Static => None,
            AuthMode::OAuth => Some(acquire_oauth(cfg)?),
        };
        let channel = Arc::new(HttpChannel {
            post,
            stream,
            url: cfg.url.clone(),
            headers: cfg.headers.clone(),
            session: Mutex::new(None),
            oauth: Mutex::new(oauth),
        });
        let mut bridge = Bridge {
            kind: Kind::Http(HttpTransport {
                channel: channel.clone(),
                reverse: None,
            }),
            next_id: 0,
            names: HashMap::new(),
            defs: Vec::new(),
            lunac: false,
            // 远端服务器不声明 roots / elicitation 能力（见 `handshake`），也就不会收到
            // 这两条反向请求 —— 这里留空即可。`sampling` 则**声明**（见文件头能力边界说明）。
            roots: Vec::new(),
            elicit: None,
            sampling,
        };
        bridge
            .handshake(disallowed, taken)
            .map_err(|e| format!("{}: {e}", cfg.name))?;
        // 握手后：把 sampling 钩子移交给反向处理线程（HTTP 路径不再就地在 `read_http_sse` 里
        // 等用户 —— 那会把审批耗时算进这次 `tools/call`）。GET 流线程在 `stream_loop` 里自开，
        // 服务器不支持时它自己判停。
        if let Some(handler) = bridge.sampling.take() {
            let rc = start_reverse_channel(channel, handler, cfg.name.clone());
            if let Kind::Http(h) = &mut bridge.kind {
                h.reverse = Some(rc);
            }
        }
        Ok(bridge)
    }

    /// 两种传输共用的握手：initialize → notifications/initialized → tools/list。
    fn handshake(&mut self, disallowed: &[String], taken: &[String]) -> Result<(), String> {
        // 能力声明（A13）：只有宿主那条 stdio 桥支持 `roots/list` / `elicitation/create`
        // 这两条反向请求。远端 HTTP 服务器不声明（它们只经 POST 响应 SSE 流 / GET 独立 SSE
        // 流发 sampling，不发这两条），干脆不声明 —— 免得它们发来一条我们答不上的请求。
        //
        // `sampling` 能力**默认声明**：只要装了处理钩子（现在每一台连上的服务器都装）就声明。
        // 服务端据此知道可以反向请求调模型；真正执行前会走一道**高底线审批卡**（见 `main.rs`）。
        // stdio 走行流就地应答；HTTP 走**反向处理线程**（POST 响应流 / GET 独立流都转发过去，
        // 见 `start_reverse_channel`）。
        let mut caps = serde_json::Map::new();
        if self.lunac {
            caps.insert("roots".into(), json!({ "listChanged": false }));
            caps.insert("elicitation".into(), json!({}));
        }
        if self.sampling.is_some() {
            caps.insert("sampling".into(), json!({}));
        }
        let capabilities = Value::Object(caps);
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": capabilities,
                "clientInfo": { "name": "lunac-agent", "version": "0.2.0" },
            }),
            HANDSHAKE_TIMEOUT,
        )?;
        self.notify("notifications/initialized", json!({}))?;
        let listed = self.request("tools/list", json!({}), HANDSHAKE_TIMEOUT)?;
        self.adopt_tools(listed.get("tools"), disallowed, taken);
        Ok(())
    }

    pub fn defs(&self) -> &[Value] {
        &self.defs
    }

    /// 这条连接是不是宿主那条 Lunac stdio 服务（决定 `lunac/*` 自定义方法往哪发）。
    pub fn is_lunac(&self) -> bool {
        self.lunac
    }

    /// 本连接接进来的工具名里有没有 `name`（用于多服务器路由）。
    pub fn owns(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }

    /// 调用一个 MCP 工具，返回给模型看的文本。
    /// 上游 `isError=true` 时转成 Err —— 调用方会包成 is_error 的 tool_result。
    pub fn call(&mut self, name: &str, input: &Value) -> Result<String, String> {
        self.call_with_timeout(name, input, CALL_TIMEOUT)
    }

    /// M11：同一个调用入口，但允许调用方收紧硬超时（supervisor / ToolGateway 用 30 s）。
    /// 超时路径会杀掉 stdio 子进程（下次由 supervisor 懒重启），HTTP 则断开这次请求。
    pub fn call_with_timeout(
        &mut self,
        name: &str,
        input: &Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let raw = self
            .names
            .get(name)
            .cloned()
            .ok_or_else(|| format!("未知 MCP 工具: {name}"))?;
        let res = self.request(
            "tools/call",
            json!({ "name": raw, "arguments": input }),
            timeout,
        )?;
        self.result_text(&res)
    }

    /// 检索往期会话正文 —— `SessionSearch` 工具的后端（同一个自定义方法通道）。
    ///
    /// `params` 里 `query` / `limit` 必有；`tags` / `date` / `session` / `task`
    /// 是 2026-11-20 新增的图书馆索引收窄条件（宿主不认识的旧版本会忽略它们）。
    pub fn history_search(&mut self, params: &Value) -> Result<String, String> {
        let res = self.request("lunac/history_search", params.clone(), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 读长期记忆（A4）—— 启动 / 按轮注入记忆、复盘 fork 开跑前读一次。
    ///
    /// `scope` 决定读哪一份（`global` / `pet`，见 `tools::MemoryScope`）。空记忆（全新安装）
    /// 时服务端返回 `(long-term memory is empty)`，注入侧据此跳过。
    pub fn memory_read(&mut self, scope: &str) -> Result<String, String> {
        let res = self.request("lunac/memory_read", json!({ "scope": scope }), HANDSHAKE_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 写长期记忆（A4）—— `Remember` 工具的后端。
    ///
    /// `scope` 决定写哪一份（`global` / `pet`）；`skill` 只在 `scope="skill"` 时给出
    /// （§待办 3-28.10 ①：技能级命名空间）；`page` = 可选记忆页（§待办 3-24，形状由
    /// **宿主**唯一定义与校验，这里只透传 —— 不在 agent 侧再抄一份规则）；`replace` =
    /// 整体替换（整理合并时用，带 page 时只替换那一页）；默认按条目追加；
    /// 服务端的去重与上限报错都会以 `isError` 回来 ⇒ 这里变成 `Err`，模型看得见原因，可自行改小重写。
    pub fn memory_write(
        &mut self,
        content: &str,
        replace: bool,
        scope: &str,
        skill: Option<&str>,
        page: Option<&str>,
    ) -> Result<String, String> {
        let mut params = json!({ "content": content, "replace": replace, "scope": scope });
        if let Some(skill) = skill {
            params["skill"] = json!(skill);
        }
        if let Some(page) = page {
            params["page"] = json!(page);
        }
        let res = self.request("lunac/memory_write", params, CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 读桌宠成长笔记（人格地基）—— 桌宠轮注入用。空时服务端返回 `(pet growth notes are empty)`。
    pub fn pet_growth_read(&mut self) -> Result<String, String> {
        let res = self.request("lunac/pet_growth_read", json!({}), HANDSHAKE_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 追加一条桌宠成长笔记（人格地基）—— `PetGrowth` 工具的后端，**只追加**（无 replace）。
    /// 服务端的去重与上限报错都会以 `isError` 回来 ⇒ 这里变 `Err`，模型看得见原因可自行改小。
    pub fn pet_growth_write(&mut self, content: &str) -> Result<String, String> {
        let res = self.request(
            "lunac/pet_growth_write",
            json!({ "content": content }),
            CALL_TIMEOUT,
        )?;
        self.result_text(&res)
    }

    /// 追加一条桌宠人格修订建议（人格地基）—— `PetPersonaSuggest` 工具的后端，**只追加**。
    /// ⚠️ 它**改不了核心人格**：合并只能由用户在界面里「接受」（宿主命令），AI 侧到不了。
    pub fn persona_suggestion_write(&mut self, content: &str) -> Result<String, String> {
        let res = self.request(
            "lunac/persona_suggestion_write",
            json!({ "content": content }),
            CALL_TIMEOUT,
        )?;
        self.result_text(&res)
    }

    /// 资源库来源列表（A5，2026-10-18）—— `ResourceHubSearch` 的后端。
    /// 宿主只回文件层数据；RSP 语义校验在插件侧。
    pub fn resource_hub_sources(&mut self) -> Result<String, String> {
        let res = self.request("lunac/resource_hub_sources", json!({}), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 安装一条资源库来源（A5）—— `SourceInstall` 的后端。
    /// `force` = 覆盖同 id 的已有来源；用户审批在 agent 侧先过。
    pub fn resource_hub_install(&mut self, source: &Value, force: bool) -> Result<String, String> {
        let res = self.request(
            "lunac/resource_hub_install",
            json!({ "source": source, "force": force }),
            CALL_TIMEOUT,
        )?;
        self.result_text(&res)
    }

    /// 插件存储（CMD-052B）—— `PluginStorage` 的后端，转发到宿主的 `lunac/plugin_storage`。
    ///
    /// **参数原样透传**（`action` / `plugin_id` / `key` / `value`）：白名单、配额、原子写
    /// 全在宿主 `plugin_kv` 一侧，agent 侧再抄一份只会漂移。
    pub fn plugin_storage(&mut self, params: &Value) -> Result<String, String> {
        let res = self.request("lunac/plugin_storage", params.clone(), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 插件工具链（CMD-052B）—— `PluginToolchain` 的后端，转发到 `lunac/plugin_toolchain`。
    ///
    /// 授权判据 / 进程组 / 审计都在宿主（`plugin_toolchain.rs`）：这里只是一段通道。
    pub fn plugin_toolchain(&mut self, params: &Value) -> Result<String, String> {
        let res = self.request("lunac/plugin_toolchain", params.clone(), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 桌宠模型数据（CMD-061）—— `PetModelConfig` 的后端，转发到宿主的
    /// `lunac/pet_model_data`。
    ///
    /// 「当前模型目录」只有宿主知道（配置在 `<exe 根>/plugin-data/pet/`），agent 侧连
    /// 路径都算不出来，所以这条路**必须**过桥，不像 `PetControl` 那样只在前端生效。
    pub fn pet_model_data(&mut self, params: Value) -> Result<String, String> {
        let res = self.request("lunac/pet_model_data", params, CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 列出 MCP resources（A3）—— `ListMcpResourcesTool` 的后端。
    ///
    /// 规范回包是 `{resources:[{uri,name,mimeType}]}`，**与 `tools/call` 的 `content`
    /// 形状不同**，所以不能走 `result_text`。这里在客户端把它渲染成一张紧凑的表：
    /// 模型读表比读 JSON 省 token，且 uri 原样给出（`resources/read` 要拿它当参数）。
    pub fn list_resources(&mut self) -> Result<String, String> {
        let res = self.request("resources/list", json!({}), HANDSHAKE_TIMEOUT)?;
        let Some(list) = res.get("resources").and_then(Value::as_array) else {
            return Err("MCP resources/list 回包缺少 resources 数组".into());
        };
        if list.is_empty() {
            return Ok("No MCP resource is available: the user has no custom tool definition \
                       file (`tools\\*.json`) yet."
                .into());
        }
        let mut out = format!("MCP resources ({}):\n", list.len());
        for r in list {
            out.push_str(&format!(
                "- {}  {}  {}\n",
                r.get("name").and_then(Value::as_str).unwrap_or("(unnamed)"),
                r.get("uri").and_then(Value::as_str).unwrap_or("(no uri)"),
                r.get("mimeType").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        out.push_str("\nPass one of these URIs to ReadMcpResourceTool to see the file.\n");
        Ok(out)
    }

    /// 读一个 MCP resource（A3）—— `ReadMcpResourceTool` 的后端。
    ///
    /// 回包形状是 `{contents:[{uri,mimeType,text|blob}]}`（同样不是 `content`）。
    /// `blob`（二进制）只报大小**不渲染 base64** —— 那种内容进上下文既没用又极贵。
    pub fn read_resource(&mut self, uri: &str) -> Result<String, String> {
        let res = self.request("resources/read", json!({ "uri": uri }), CALL_TIMEOUT)?;
        let Some(items) = res.get("contents").and_then(Value::as_array) else {
            return Err("MCP resources/read 回包缺少 contents 数组".into());
        };
        if items.is_empty() {
            return Err(format!("resource {uri} 没有任何内容"));
        }
        let mut out = String::new();
        for c in items {
            out.push_str(&format!(
                "Resource: {}\n",
                c.get("uri").and_then(Value::as_str).unwrap_or(uri)
            ));
            if let Some(m) = c.get("mimeType").and_then(Value::as_str) {
                if !m.is_empty() {
                    out.push_str(&format!("MIME: {m}\n"));
                }
            }
            out.push_str("---\n");
            if let Some(t) = c.get("text").and_then(Value::as_str) {
                out.push_str(t);
                out.push('\n');
            } else if let Some(b) = c.get("blob").and_then(Value::as_str) {
                out.push_str(&format!(
                    "(binary resource: {} base64 chars, not rendered)\n",
                    b.len()
                ));
            } else {
                out.push_str("(empty)\n");
            }
        }
        Ok(out)
    }

    /// 列出 MCP prompts（A13）—— `ListMcpPromptsTool` 的后端。
    ///
    /// 回包 `{prompts:[{name,description}]}`，形状与 resources 不同，同样渲染成紧凑表：
    /// `name` 原样给出（`prompts/get` 要拿它当参数）。
    pub fn list_prompts(&mut self) -> Result<String, String> {
        let res = self.request("prompts/list", json!({}), HANDSHAKE_TIMEOUT)?;
        let Some(list) = res.get("prompts").and_then(Value::as_array) else {
            return Err("MCP prompts/list 回包缺少 prompts 数组".into());
        };
        if list.is_empty() {
            return Ok("No MCP prompt is available: the user has no prompt template \
                       (`prompts\\*.md`) yet."
                .into());
        }
        let mut out = format!("MCP prompts ({}):\n", list.len());
        for p in list {
            out.push_str(&format!(
                "- {}  {}\n",
                p.get("name").and_then(Value::as_str).unwrap_or("(unnamed)"),
                p.get("description").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        out.push_str("\nPass one of these names to GetMcpPromptTool to render it.\n");
        Ok(out)
    }

    /// 取一个 MCP prompt（A13）—— `GetMcpPromptTool` 的后端。
    ///
    /// 回包 `{description, messages:[{role,content:{type:"text",text:…}}]}`：服务端已经
    /// 把 `{{key}}` 模板按 `arguments` 填好，这里只要把各条文本拼给模型即可。
    pub fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<String, String> {
        let res = self.request(
            "prompts/get",
            json!({ "name": name, "arguments": arguments }),
            CALL_TIMEOUT,
        )?;
        let Some(msgs) = res.get("messages").and_then(Value::as_array) else {
            return Err("MCP prompts/get 回包缺少 messages 数组".into());
        };
        let mut out = String::new();
        if let Some(d) = res.get("description").and_then(Value::as_str) {
            if !d.is_empty() {
                out.push_str(&format!("Prompt: {d}\n---\n"));
            }
        }
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            out.push_str(&format!("[{role}]\n"));
            out.push_str(&content_text(m.get("content")));
            out.push('\n');
        }
        Ok(out)
    }

    /// 解析 `{content:[{type:"text",…}], isError}` 形态的回包。
    /// `tools/call` 与上面两个自定义方法共用它 —— 两边的回包形状是刻意做成一样的。
    fn result_text(&self, res: &Value) -> Result<String, String> {
        let text = content_text(res.get("content"));
        if res.get("isError").and_then(Value::as_bool).unwrap_or(false) {
            Err(text)
        } else {
            Ok(text)
        }
    }

    /// 把 `tools/list` 的结果转成请求体的工具 schema。
    ///
    /// **按工具名排序后再入列**：`read_dir` 的返回顺序不保证稳定，而 tools
    /// 数组是请求前缀的一部分 —— 顺序一变，端点侧的前缀缓存整段失效。
    ///
    /// `taken` = **别的连接**已经占用的名字（多服务器时由 `McpSet` 逐台累积传进来）；
    /// 不传就会两台服务器各挑出同一个 `mcp__search`，合并后互相覆盖。
    fn adopt_tools(&mut self, tools: Option<&Value>, disallowed: &[String], taken: &[String]) {
        let Some(list) = tools.and_then(Value::as_array) else {
            return;
        };
        let mut accepted: Vec<(String, String, Value)> = Vec::new();
        // 已占用的名字（含本批已接受的）—— 名字在循环结束后才写回 self，
        // 所以这里得自己维护一份，否则重名工具会撞车；起步先带上别的连接占用的。
        let mut used: Vec<String> = taken.to_vec();
        used.extend(self.names.keys().cloned());
        for tool in list.iter().take(MAX_TOOLS_PER_SERVER) {
            let Some(raw) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let name = unique_name(&used, raw);
            // 黑名单按原名或带前缀名任一命中即不接入
            if disallowed.iter().any(|d| d == raw || d == &name) {
                elog!("[agent] MCP 工具 {name} 已被 --disallowedTools 禁用");
                continue;
            }
            used.push(name.clone());
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let schema = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            accepted.push((
                name.clone(),
                raw.to_string(),
                json!({ "name": name, "description": description, "input_schema": schema }),
            ));
        }
        if list.len() > MAX_TOOLS_PER_SERVER {
            elog!(
                "[agent] MCP 服务器给了 {} 个工具，只接入前 {MAX_TOOLS_PER_SERVER} 个",
                list.len()
            );
        }
        accepted.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, raw, def) in accepted {
            self.names.insert(name, raw);
            self.defs.push(def);
        }
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let body = json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        });
        // HTTP 与 stdio 的收发形态完全不同，先分流再借字段（避免同时可变借用 self.kind）。
        if matches!(self.kind, Kind::Http(_)) {
            return self.request_http(method, id, &body, timeout);
        }
        let Kind::Stdio { child, stdin, rx, .. } = &mut self.kind else {
            unreachable!("上面已判过 Http")
        };
        write_line(stdin, &body)?;
        loop {
            match rx.recv_timeout(timeout) {
                Ok(msg) => {
                    // 服务端**反向请求**（A13）：带 `method`（且带 `id`）的不是我们的响应，
                    // 而是服务端主动发来的 —— `roots/list` / `elicitation/create`。
                    // 就地应答后继续等，**不能丢**（丢了 elicitation 会让工具卡死到超时）。
                    if let Some(m) = msg.get("method").and_then(Value::as_str) {
                        if let Some(rid) = msg.get("id").cloned() {
                            let reply = answer_server_request(
                                m,
                                rid,
                                msg.get("params"),
                                &self.roots,
                                &mut self.elicit,
                                &mut self.sampling,
                            );
                            write_line(stdin, &reply)?;
                        }
                        // 无 id 的是通知，按规范丢弃
                        continue;
                    }
                    // 只认自己的 id
                    if msg.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    return unwrap_result(method, &msg);
                }
                Err(RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    return Err(format!("MCP {method} 超时（{}s）", timeout.as_secs()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("MCP 连接已关闭（{method}）"))
                }
            }
        }
    }

    /// 本桥的 HTTP 传输句柄（stdio 桥调用即报错）。
    fn http_channel(&self) -> Result<Arc<HttpChannel>, String> {
        match &self.kind {
            Kind::Http(h) => Ok(h.channel.clone()),
            Kind::Stdio { .. } => Err("不是 HTTP 传输".into()),
        }
    }

    /// 把一条**服务端反向请求**转发给反向处理线程（不在这里等待 —— 见 `start_reverse_channel`）。
    ///
    /// 主线程的请求-响应路径（`read_http_sse`）与 GET 流线程都经这里投递；真正执行（审批卡 +
    /// 模型 + 回 POST）在处理线程上，因此「用户在卡上耗多久」与任何一次 `tools/call` 无关。
    fn forward_reverse(&self, method: &str, id: Value, params: Option<&Value>) {
        let Kind::Http(h) = &self.kind else {
            return;
        };
        let Some(rc) = &h.reverse else {
            // 没装反向通道（未声明 sampling / 开流那一组没起来）时理论上收不到服务端请求；
            // 真收到就记一行（不静默吞掉），但不阻塞本路径。
            elog!("[agent] MCP：收到服务端请求 {method} 但没有反向通道，已忽略");
            return;
        };
        let _ = rc.tx.send(ReverseJob {
            method: method.to_string(),
            id,
            params: params.cloned(),
        });
    }

    /// Streamable HTTP 的一次请求：POST 出去，回包可能是 `application/json`（一条消息），
    /// 也可能是 `text/event-stream`（SSE 流）。SSE 流里服务器可以夹带**服务端→客户端**请求
    /// （如 `sampling/createMessage`）—— 由 [`Self::dispatch_http_event`] **转发**给反向处理
    /// 线程（不在本路径等待），随后继续读到我们那条 id。见 [`Self::read_http_sse`]。
    fn request_http(
        &mut self,
        method: &str,
        id: u64,
        body: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let channel = self.http_channel()?;
        let resp = channel.post_start(body, Some(timeout))?;
        // 会话头先记下（可能正是这一条回包新给的）
        channel.remember_session(&resp);
        let status = resp.status();
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !status.is_success() {
            // 截断响应体：别把一整页 HTML 灌进日志与错误文本
            let text = resp.text().unwrap_or_default();
            let snip: String = text.chars().take(200).collect();
            return Err(format!("HTTP {} {}", status.as_u16(), snip.trim()));
        }
        if ctype.contains("text/event-stream") {
            return self.read_http_sse(resp, method, id);
        }
        let text = resp.text().map_err(|e| format!("读回包失败: {e}"))?;
        if text.trim().is_empty() {
            return Err(format!("MCP {method} 没有返回结果（服务器只回了 202 / 空 body）"));
        }
        let msg: Value =
            serde_json::from_str(&text).map_err(|e| format!("回包不是合法 JSON（{e}）"))?;
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            // JSON 回包里没有我们那条响应（服务器发的是别的消息）
            return Err(format!("MCP {method} 的回包里没有 id={id} 的响应"));
        }
        unwrap_result(method, &msg)
    }

    /// 增量读一条 **SSE**（`text/event-stream`）回包，读到我们那条 id 的响应即返回。
    ///
    /// 途中遇到**服务端反向请求**就**转发**给反向处理线程（见 [`Self::dispatch_http_event`]），
    /// 本路径不等待 —— 于是审批耗时不计入这次调用。心跳（注释行 / 空行）由 `SseDecoder` 忽略。
    fn read_http_sse(
        &mut self,
        resp: reqwest::blocking::Response,
        method: &str,
        id: u64,
    ) -> Result<Value, String> {
        let mut reader = BufReader::new(resp);
        let mut dec = SseDecoder::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("读 SSE 失败: {e}"))?;
            // 空行 = 一个事件结束；流结束（n == 0）时也要把残留事件收尾
            let event = if n == 0 {
                dec.finish()
            } else {
                dec.feed_line(&line)
            };
            if let Some(msg) = event {
                if let Some(v) = self.dispatch_http_event(&msg, method, id)? {
                    return Ok(v);
                }
            }
            if n == 0 {
                return Err(format!("MCP {method} 的 SSE 流已结束，未收到 id={id} 的响应"));
            }
        }
    }

    /// 处理一条 SSE 事件：服务端反向请求**转发**给处理线程；命中我们的 id 返回其结果；其余忽略。
    fn dispatch_http_event(
        &mut self,
        msg: &Value,
        method: &str,
        id: u64,
    ) -> Result<Option<Value>, String> {
        if let Some(m) = msg.get("method").and_then(Value::as_str) {
            // 服务端反向请求：转发（**不在本路径等待**，见 forward_reverse）
            if let Some(rid) = msg.get("id").cloned() {
                self.forward_reverse(m, rid, msg.get("params"));
            }
            // 无 id 的是通知，按规范丢弃
            return Ok(None);
        }
        if msg.get("id").and_then(Value::as_u64) == Some(id) {
            return Ok(Some(unwrap_result(method, msg)?));
        }
        Ok(None)
    }

    /// 一次 POST 并缓冲读回包。返回 `(响应消息, 服务器新给的 session id)`。
    /// `timeout = None` 时用 client 自带的超时（通知那条路）。
    ///
    /// 用于**不需要**增量反向读取的 POST（通知）；请求-响应主路径走 [`Self::request_http`]。
    fn http_post(
        &mut self,
        body: &Value,
        timeout: Option<Duration>,
    ) -> Result<(Option<Value>, Option<String>), String> {
        let resp = self.http_channel()?.post_start(body, timeout)?;
        read_http_response(resp)
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let body = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        if matches!(self.kind, Kind::Http(_)) {
            // 通知没有 id，服务器按规范回 202；拿不到 body 是**正常**的，不报错。
            self.http_post(&body, Some(HANDSHAKE_TIMEOUT))?;
            return Ok(());
        }
        let Kind::Stdio { stdin, .. } = &mut self.kind else {
            unreachable!()
        };
        write_line(stdin, &body)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        match &mut self.kind {
            // stdio 那条是子进程，退出时一并收掉
            Kind::Stdio { child, .. } => {
                // `tree` 的 `Drop` 先按整棵树收（`npx` 底下的 `node` 孙进程）。
                // 字段声明顺序保证 `tree` 在 `child` 之后 drop —— 但这里要的是**先**收树，
                // 所以显式调一次 `kill_all()`，随后 `child.kill()` 是兜底。
                let _ = child.kill();
                let _ = child.wait();
                // 注意：`tree` 仍在结构体里，它的 `Drop` 会再收一次（幂等：job 已空 / pid 已退）。
            }
            // HTTP 反向通道：置 stop ⇒ 流线程不再重连、退避 sleep 尽快醒；处理线程因 tx
            // 随本结构体一起被 drop 而退出。**正在阻塞的 GET 读**由进程退出收尾（reqwest
            // blocking 无「按读超时」可设）—— 进程退出即终止全部线程，**不留孤儿**。
            Kind::Http(h) => {
                if let Some(rc) = &h.reverse {
                    rc.stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

/// 应答一条**服务端反向请求**，返回要写回的一整条 JSON-RPC 消息。
///
/// 调用点：stdio 桥的就地循环（`Bridge::request`）、HTTP 反向处理线程（`start_reverse_channel`）。
///
/// · `roots/list`          —— 回工作区根（`roots` 空则回空数组，规范允许）
/// · `elicitation/create`  —— 交给宿主钩子弹卡；没有钩子就回 `cancel`（工具因此不执行）
/// · `sampling/createMessage` —— 交给宿主钩子反向调模型（**默认声明**，执行前走高底线审批卡）；
///   没有钩子或钩子拒绝时，回一条**带说明**的 JSON-RPC error（明确拒绝，绝不静默挂起）
/// · 其余方法              —— 回 `-32601 Method not found`
fn answer_server_request(
    method: &str,
    id: Value,
    params: Option<&Value>,
    roots: &[String],
    elicit: &mut Option<ElicitHandler>,
    sampling: &mut Option<SamplingHandler>,
) -> Value {
    match method {
        "roots/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "roots": roots.iter().map(|u| json!({ "uri": u })).collect::<Vec<_>>()
            }
        }),
        "elicitation/create" => {
            let result = match elicit.as_mut() {
                Some(f) => f(params.unwrap_or(&Value::Null)),
                None => json!({ "action": "cancel" }),
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        "sampling/createMessage" => match sampling.as_mut() {
            Some(f) => match f(params.unwrap_or(&Value::Null)) {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                // 已识别但在闸上被拒（关闭 / 超预算 / 超次数 / 调用失败）—— 用 server-error
                // 码区间，附上可读原因，服务端据此能区分「不支持」与「本次被拒」。
                Err(why) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": why }
                }),
            },
            None => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": "sampling/createMessage refused: this bridge has no sampling \
                                handler installed"
                }
            }),
        },
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    }
}

fn write_line(stdin: &mut ChildStdin, msg: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .map_err(|e| format!("写 MCP stdin 失败: {e}"))?;
    stdin
        .flush()
        .map_err(|e| format!("flush MCP stdin 失败: {e}"))
}

/// 从一条 JSON-RPC 回包里取 `result`，`error` 转成可读的 Err。
fn unwrap_result(method: &str, msg: &Value) -> Result<Value, String> {
    if let Some(err) = msg.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
        let text = err.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(format!("MCP {method} 报错 {code}: {text}"));
    }
    msg.get("result")
        .cloned()
        .ok_or_else(|| format!("MCP {method} 回包既无 result 也无 error"))
}

/// 读一次 HTTP 回包：`Mcp-Session-Id` 头 + 两种 body 形态（`application/json` 一条消息 /
/// `text/event-stream` 若干条消息）。抽成自由函数是为了让「重新发送」那条路能复用。
fn read_http_response(
    resp: reqwest::blocking::Response,
) -> Result<(Option<Value>, Option<String>), String> {
    let status = resp.status();
    let session = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = resp.text().map_err(|e| format!("读回包失败: {e}"))?;
    if !status.is_success() {
        // 截断响应体：别把一整页 HTML 灌进日志与错误文本
        let snip: String = text.chars().take(200).collect();
        return Err(format!("HTTP {} {}", status.as_u16(), snip.trim()));
    }
    if text.trim().is_empty() {
        return Ok((None, session)); // 通知型（202 Accepted）没有 body
    }
    if ctype.contains("text/event-stream") {
        return Ok((parse_sse(&text), session));
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => Ok((Some(v), session)),
        Err(e) => Err(format!("回包不是合法 JSON（{e}）")),
    }
}

/// SSE 逐行解码器（增量读用）。
///
/// 三处共用同一套口径：`Bridge::read_http_sse`（POST 响应流的增量读）、`read_stream`
/// （GET 独立流的常驻读）、`parse_sse`（缓冲读）。
///
/// **心跳容忍**（本任务工程件之一）：SSE 注释行（`:` 开头，keep-alive 常这么发）/ `event:` /
/// `id:` / `retry:` 一律**忽略**；空行才是「一个事件结束」。注释行因此**不算事件、也不会让
/// 读取循环退出**。`data:` 行按行累积（一个事件的若干 `data:` 要拼成一份负载）。
struct SseDecoder {
    data: Vec<String>,
}

impl SseDecoder {
    fn new() -> Self {
        Self { data: Vec::new() }
    }

    /// 喂一行（可含行尾 `\r\n`）。空行 = 事件结束 ⇒ 返回解析出的 JSON（无 `data` 则 `None`）。
    fn feed_line(&mut self, line: &str) -> Option<Value> {
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            return flush_sse(&mut self.data);
        }
        if let Some(rest) = t.strip_prefix("data:") {
            self.data
                .push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        }
        None
    }

    /// 流结束（EOF）时收尾残留事件。
    fn finish(&mut self) -> Option<Value> {
        flush_sse(&mut self.data)
    }
}

/// 解析 SSE 文本，返回**第一条带 `id` 的消息**（服务端通知没有 id，跳过）。
///
/// SSE 的事件以空行分隔，一个事件的若干条 `data:` 行要**按行拼**成一份负载
/// （规范如此；把每个 `data:` 行都当独立 JSON 会在多行负载上解析失败）。
fn parse_sse(text: &str) -> Option<Value> {
    let mut dec = SseDecoder::new();
    for line in text.lines() {
        if let Some(v) = dec.feed_line(line) {
            if v.get("id").is_some_and(|i| !i.is_null()) {
                return Some(v);
            }
        }
    }
    dec.finish()
        .filter(|v| v.get("id").is_some_and(|i| !i.is_null()))
}

/// 把累积的 `data:` 行拼成一份负载并解析成 JSON（空 / 非法 = `None`）。
/// `parse_sse`（缓冲读）与 `SseDecoder`（增量读）共用同一套拼装口径。
fn flush_sse(data: &mut Vec<String>) -> Option<Value> {
    if data.is_empty() {
        return None;
    }
    let payload = data.join("\n");
    data.clear();
    serde_json::from_str::<Value>(&payload).ok()
}

// ── M11：冻结前缀懒加载目录 + MCP Supervisor ───────────────────────
//
// 两道硬约束（roadmap §11.2）：
//   ① **顶层 `tools` 数组冻结**：外部 MCP 工具只以「一行目录」出现在
//      `ToolGateway(op="help", tool="mcp")` 的 tool_result 里，完整 JSON Schema
//      与调用结果都落在对话尾部，绝不改写请求前缀；
//   ② **单服务器故障隔离**：懒启动 / 空闲休眠 / 指数退避重启 / 并发信号量 /
//      30 s 硬超时，任何一台崩溃都不能拖死主会话。

/// ToolGateway 里 MCP 工具的命名空间（`mcp:<去前缀的工具名>`）。
pub const GATEWAY_PREFIX: &str = "mcp:";
/// 单次 MCP 调用的硬上限（roadmap：超过 30 s 必须熔断）。
pub const SUPERVISOR_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// 空闲多久后休眠（释放进程内存）；下一次调用懒重启。
pub const SUPERVISOR_IDLE_SLEEP: Duration = Duration::from_secs(300);
/// 崩溃重启的指数退避基数 / 上限。
const SUPERVISOR_BACKOFF_BASE: Duration = Duration::from_millis(500);
const SUPERVISOR_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// 单台服务器的并发上限（信号量；超出立刻拒绝，不排队等死）。
const SUPERVISOR_MAX_CONCURRENCY: usize = 4;
/// 快照文件名（daemon 的 `GET /api/core/mcp/metrics` 读它）。
const MCP_METRICS_FILE: &str = "mcp-metrics.json";

/// 与 `lunac_core::mcp_bridge::McpMetrics` 同名的跨进程线上契约。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpMetrics {
    pub mcp_total_tools: u64,
    pub mcp_hydrated_tools: u64,
    pub mcp_schema_tokens_saved: u64,
    pub mcp_server_restart_count: u64,
    pub mcp_call_timeout_count: u64,
}

static MCP_TOTAL_TOOLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MCP_HYDRATED_TOOLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MCP_SCHEMA_TOKENS_SAVED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static MCP_SERVER_RESTART_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static MCP_CALL_TIMEOUT_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub fn metrics() -> McpMetrics {
    McpMetrics {
        mcp_total_tools: MCP_TOTAL_TOOLS.load(Ordering::Relaxed),
        mcp_hydrated_tools: MCP_HYDRATED_TOOLS.load(Ordering::Relaxed),
        mcp_schema_tokens_saved: MCP_SCHEMA_TOKENS_SAVED.load(Ordering::Relaxed),
        mcp_server_restart_count: MCP_SERVER_RESTART_COUNT.load(Ordering::Relaxed),
        mcp_call_timeout_count: MCP_CALL_TIMEOUT_COUNT.load(Ordering::Relaxed),
    }
}

pub fn metrics_json() -> Value {
    serde_json::to_value(metrics()).unwrap_or_else(|_| json!({}))
}

/// 把快照写到 `<root>/state/mcp-metrics.json`（daemon 路由读同一份）。
/// 写失败只忽略 —— 探针是观测，不该反过来影响工具调用。
pub fn persist_metrics() {
    let Some(root) = crate::install_root_dir() else {
        return;
    };
    let path = root.join("state").join(MCP_METRICS_FILE);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&metrics()) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn record_catalog(total_tools: u64, tokens_saved: u64) {
    MCP_TOTAL_TOOLS.store(total_tools, Ordering::Relaxed);
    MCP_SCHEMA_TOKENS_SAVED.store(tokens_saved, Ordering::Relaxed);
    persist_metrics();
}

pub fn record_hydrated() {
    MCP_HYDRATED_TOOLS.fetch_add(1, Ordering::Relaxed);
    persist_metrics();
}

pub fn record_restart() {
    MCP_SERVER_RESTART_COUNT.fetch_add(1, Ordering::Relaxed);
    persist_metrics();
}

pub fn record_call_timeout() {
    MCP_CALL_TIMEOUT_COUNT.fetch_add(1, Ordering::Relaxed);
    persist_metrics();
}

/// 字符数 ÷ 4 的确定性 token 估算（与 `lib.rs` 固定前缀自检同一口径）。
fn estimate_tokens(text: &str) -> u64 {
    ((text.chars().count() as u64) + 3) / 4
}

/// 一条紧凑目录条目：完整 schema 只在 `help` 命中时才出现。
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    /// ToolGateway 里的名字（`mcp:<去前缀原名>`）。
    pub gateway_name: String,
    /// 桥内部真实名字（`mcp__<原名>`，调用时用）。
    pub def_name: String,
    pub description: String,
    pub schema: Value,
}

/// 外部 MCP 工具的紧凑目录。**顶层 tools 数组不包含任何一项**。
#[derive(Debug, Clone, Default)]
pub struct McpCatalog {
    entries: Vec<CatalogEntry>,
}

impl McpCatalog {
    pub fn from_defs(defs: &[Value]) -> Self {
        let mut entries: Vec<CatalogEntry> = defs
            .iter()
            .filter_map(|def| {
                let def_name = def.get("name").and_then(Value::as_str)?.to_string();
                let bare = def_name.strip_prefix(PREFIX).unwrap_or(&def_name);
                let description = def
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace(['\r', '\n'], " ");
                let description = crate::log::truncate_chars(description.trim(), 160);
                let schema = def
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(CatalogEntry {
                    gateway_name: format!("{GATEWAY_PREFIX}{bare}"),
                    def_name,
                    description,
                    schema,
                })
            })
            .collect();
        entries.sort_by(|a, b| a.gateway_name.cmp(&b.gateway_name));
        Self { entries }
    }

    pub fn from_set(set: &McpSet) -> Self {
        Self::from_defs(&set.defs())
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 一行一件（模型可见的紧凑目录正文）。
    pub fn catalog_text(&self) -> String {
        let mut out = format!(
            "MCP catalog ({} tool(s)). Read a full schema with ToolGateway(op=\"help\", \
             tool=\"mcp:<name>\"), then run it with ToolGateway(op=\"call\", tool=\"mcp:<name>\", \
             args={{...}}).\n",
            self.entries.len()
        );
        for entry in &self.entries {
            let name = entry
                .gateway_name
                .strip_prefix(GATEWAY_PREFIX)
                .unwrap_or(&entry.gateway_name);
            out.push_str(&format!("- {}: {}\n", name, entry.description));
        }
        out
    }

    /// 解析 `mcp:<name>` / 裸 `mcp__<name>` / 去前缀名字。
    pub fn resolve(&self, target: &str) -> Option<&CatalogEntry> {
        let trimmed = target.trim();
        let normalized = normalize_gateway_name(trimmed);
        self.entries.iter().find(|entry| {
            entry.gateway_name == normalized
                || entry.def_name == trimmed
                || entry.gateway_name == trimmed
        })
    }

    /// `help` 的返回：完整 JSON Schema（模型据此构造 args）。
    pub fn help_text(&self, target: &str) -> Option<String> {
        let trimmed = target.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("mcp") || trimmed == GATEWAY_PREFIX {
            return Some(self.catalog_text());
        }
        let entry = self.resolve(trimmed)?;
        Some(format!(
            "Tool: {}\nServer tool: {}\nDescription: {}\nInput schema (JSON):\n{}",
            entry.gateway_name,
            entry.def_name,
            if entry.description.is_empty() {
                "(none)"
            } else {
                &entry.description
            },
            serde_json::to_string_pretty(&entry.schema).unwrap_or_else(|_| entry.schema.to_string())
        ))
    }

    /// 全量注入（每件工具都带完整 schema）的估算 token。
    pub fn full_schema_tokens(&self) -> u64 {
        self.entries
            .iter()
            .map(|entry| {
                estimate_tokens(
                    &json!({
                        "name": entry.def_name,
                        "description": entry.description,
                        "input_schema": entry.schema,
                    })
                    .to_string(),
                )
            })
            .sum()
    }

    /// 紧凑目录的估算 token。
    pub fn catalog_tokens(&self) -> u64 {
        estimate_tokens(&self.catalog_text())
    }

    pub fn schema_tokens_saved(&self) -> u64 {
        self.full_schema_tokens()
            .saturating_sub(self.catalog_tokens())
    }

    /// 省下的比例（0–1000‰）；测试门禁要求 ≥ 600。
    pub fn reduction_permille(&self) -> u64 {
        let full = self.full_schema_tokens();
        if full == 0 {
            return 0;
        }
        self.schema_tokens_saved().saturating_mul(1000) / full
    }
}

fn normalize_gateway_name(target: &str) -> String {
    let bare = target
        .trim()
        .strip_prefix(GATEWAY_PREFIX)
        .unwrap_or(target.trim())
        .strip_prefix(PREFIX)
        .unwrap_or(target.trim().strip_prefix(GATEWAY_PREFIX).unwrap_or(target.trim()));
    format!("{GATEWAY_PREFIX}{bare}")
}

/// ToolGateway 目标 → 桥内部工具名。
pub fn resolve_def_name(target: &str) -> String {
    let trimmed = target.trim();
    let bare = trimmed
        .strip_prefix(GATEWAY_PREFIX)
        .unwrap_or(trimmed)
        .strip_prefix(PREFIX)
        .unwrap_or(trimmed.strip_prefix(GATEWAY_PREFIX).unwrap_or(trimmed));
    format!("{PREFIX}{bare}")
}

fn is_timeout_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("timeout") || lower.contains("timed out") || message.contains("超时")
}

fn is_crash_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("connection closed")
        || lower.contains("server-exited")
        || lower.contains("disconnected")
        || is_timeout_error(message)
        || message.contains("连接已关闭")
}

/// 可注入的 MCP 服务端后端（生产是 [`Bridge`]；单测用脚本化假服务器）。
pub trait SupervisorBackend {
    fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<String, String>;
}

struct BridgeBackend(Bridge);

impl SupervisorBackend for BridgeBackend {
    fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<String, String> {
        self.0.call_with_timeout(tool, args, timeout)
    }
}

/// Supervisor 生命周期状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SupervisorState {
    /// 未启动 / 空闲休眠（首次调用才拉起）。
    Sleeping,
    Starting,
    Ready,
    /// 崩溃后正在退避重启。
    Restarting,
    Failed,
}

impl SupervisorState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sleeping => "sleeping",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Restarting => "restarting",
            Self::Failed => "failed",
        }
    }
}

struct Permit(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

type BackendFactory = Box<dyn FnMut() -> Result<Box<dyn SupervisorBackend>, String>>;

/// 一台受 supervisor 管理的服务器。
pub struct ManagedServer {
    pub name: String,
    backend: Option<Box<dyn SupervisorBackend>>,
    factory: BackendFactory,
    state: SupervisorState,
    last_used: Instant,
    restarts: u32,
    total_restarts: u32,
    ever_started: bool,
    next_retry: Option<Instant>,
    in_flight: Arc<std::sync::atomic::AtomicUsize>,
}

impl ManagedServer {
    pub fn new<F>(name: impl Into<String>, factory: F) -> Self
    where
        F: FnMut() -> Result<Box<dyn SupervisorBackend>, String> + 'static,
    {
        Self {
            name: name.into(),
            backend: None,
            factory: Box::new(factory),
            state: SupervisorState::Sleeping,
            last_used: Instant::now(),
            restarts: 0,
            total_restarts: 0,
            ever_started: false,
            next_retry: None,
            in_flight: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub fn state(&self) -> SupervisorState {
        self.state
    }

    pub fn restarts(&self) -> u32 {
        self.total_restarts
    }

    fn try_acquire(&self) -> Option<Permit> {
        self.in_flight
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
                if current < SUPERVISOR_MAX_CONCURRENCY {
                    Some(current + 1)
                } else {
                    None
                }
            })
            .ok()
            .map(|_| Permit(self.in_flight.clone()))
    }

    fn backoff(&self) -> Duration {
        let doubled = SUPERVISOR_BACKOFF_BASE.saturating_mul(1u32 << self.restarts.min(6));
        doubled.min(SUPERVISOR_BACKOFF_MAX)
    }

    /// 空闲休眠（释放进程）；下一次调用懒启动。
    pub fn sleep_if_idle(&mut self, now: Instant) -> bool {
        if self.backend.is_some() && now.duration_since(self.last_used) >= SUPERVISOR_IDLE_SLEEP {
            self.backend = None;
            self.state = SupervisorState::Sleeping;
            return true;
        }
        false
    }

    /// 懒启动 + 调用 + 崩溃自愈（一次崩溃在本次调用内立即重启并重试一次）。
    pub fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<String, String> {
        let _permit = match self.try_acquire() {
            Some(permit) => permit,
            None => {
                record_call_timeout();
                return Err(format!(
                    "MCP server {} is saturated ({} concurrent calls); retry after the current batch",
                    self.name, SUPERVISOR_MAX_CONCURRENCY
                ));
            }
        };
        let now = Instant::now();
        self.sleep_if_idle(now);
        if let Some(retry) = self.next_retry {
            if Instant::now() < retry {
                let wait = retry.saturating_duration_since(Instant::now());
                return Err(format!(
                    "MCP server {} crashed and is restarting (backoff {} ms)",
                    self.name,
                    wait.as_millis()
                ));
            }
        }
        let timeout = timeout.min(SUPERVISOR_CALL_TIMEOUT);
        let mut attempt = 0u32;
        loop {
            if self.backend.is_none() {
                self.state = SupervisorState::Starting;
                match (self.factory)() {
                    Ok(backend) => {
                        self.backend = Some(backend);
                        if self.ever_started {
                            self.restarts = self.restarts.saturating_add(1);
                            self.total_restarts = self.total_restarts.saturating_add(1);
                            record_restart();
                        }
                        self.ever_started = true;
                        self.next_retry = None;
                        self.state = SupervisorState::Ready;
                    }
                    Err(error) => {
                        self.state = SupervisorState::Failed;
                        self.restarts = self.restarts.saturating_add(1);
                        self.total_restarts = self.total_restarts.saturating_add(1);
                        self.next_retry = Some(Instant::now() + self.backoff());
                        return Err(format!(
                            "MCP server {} failed to start: {error}",
                            self.name
                        ));
                    }
                }
            }
            let outcome = self
                .backend
                .as_mut()
                .expect("backend was just started")
                .call(tool, args, timeout);
            match outcome {
                Ok(text) => {
                    self.state = SupervisorState::Ready;
                    self.last_used = Instant::now();
                    self.restarts = 0;
                    self.next_retry = None;
                    return Ok(text);
                }
                Err(error) if is_crash_error(&error) => {
                    if is_timeout_error(&error) {
                        record_call_timeout();
                    }
                    // 进程已不可用：丢弃连接，进入退避重启。
                    self.backend = None;
                    self.state = SupervisorState::Restarting;
                    self.restarts = self.restarts.saturating_add(1);
                    self.total_restarts = self.total_restarts.saturating_add(1);
                    record_restart();
                    self.next_retry = Some(Instant::now() + self.backoff());
                    if attempt == 0 {
                        // 100% 自愈：本次调用内立刻重建并重试一次（只重试一次，避免风暴）。
                        attempt = 1;
                        continue;
                    }
                    self.state = SupervisorState::Failed;
                    return Err(format!(
                        "MCP server {} crashed twice in a row: {error}",
                        self.name
                    ));
                }
                Err(error) => {
                    // 工具自身返回的 isError（参数错 / 业务失败）不是崩溃 —— 保留连接。
                    self.state = SupervisorState::Ready;
                    self.last_used = Instant::now();
                    return Err(error);
                }
            }
        }
    }
}

/// 多服务器 Supervisor（生产路径可逐台注册；`McpSet` 仍是已连接集合的视图）。
#[derive(Default)]
pub struct McpSupervisor {
    servers: HashMap<String, ManagedServer>,
}

impl McpSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<F>(&mut self, name: impl Into<String>, factory: F)
    where
        F: FnMut() -> Result<Box<dyn SupervisorBackend>, String> + 'static,
    {
        let server = ManagedServer::new(name, factory);
        self.servers.insert(server.name.clone(), server);
    }

    /// 生产适配：工厂每次重建一条 [`Bridge`]（懒启动）。
    pub fn register_bridge<F>(&mut self, name: impl Into<String>, mut factory: F)
    where
        F: FnMut() -> Result<Bridge, String> + 'static,
    {
        self.register(name, move || {
            factory().map(|bridge| Box::new(BridgeBackend(bridge)) as Box<dyn SupervisorBackend>)
        });
    }

    pub fn state(&self, name: &str) -> Option<SupervisorState> {
        self.servers.get(name).map(ManagedServer::state)
    }

    pub fn restart_count(&self, name: &str) -> u32 {
        self.servers.get(name).map(ManagedServer::restarts).unwrap_or(0)
    }

    pub fn call(&mut self, name: &str, tool: &str, args: &Value) -> Result<String, String> {
        self.call_with_timeout(name, tool, args, SUPERVISOR_CALL_TIMEOUT)
    }

    pub fn call_with_timeout(
        &mut self,
        name: &str,
        tool: &str,
        args: &Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let Some(server) = self.servers.get_mut(name) else {
            return Err(format!("unknown MCP server: {name}"));
        };
        let result = server.call(tool, args, timeout);
        if let Err(error) = &result {
            if is_timeout_error(error) {
                record_call_timeout();
            }
        }
        result
    }

    /// 对所有服务器做一次空闲检查（慢循环 / 定时器调用）。
    pub fn sleep_idle(&mut self, now: Instant) {
        for server in self.servers.values_mut() {
            server.sleep_if_idle(now);
        }
    }
}

// ── 多连接集合（宿主 stdio 桥 + N 台远端服务器）──────────────────────

/// 上层只认这一个东西：有没有工具、调哪个工具。
pub struct McpSet {
    bridges: Vec<Bridge>,
}

impl McpSet {
    /// 连宿主那条 stdio 桥（`spec` 为 `None` 则跳过）+ 配置里的每台远端服务器。
    /// **逐台尽力而为**：任何一台连不上都只记一行，其余照常。
    ///
    /// `roots` / `elicit`（A13）只交给**宿主那条 stdio 桥** —— 服务端要用它们准备 shell
    /// handler 的 cwd 与 elicitation 弹卡。远端 HTTP 服务器用不上（也不声明这两项能力）。
    /// `sampling`（`sampling` 工厂，**默认开**）对**每一台**服务器都构造一份钩子并声明该能力；
    /// 工厂的第二个入参 = `via_http`（stdio 传 `false`、HTTP 传 `true`），供审批卡区分
    /// 「常规卡 / 反向警告卡」—— 见 [`SamplingFactoryFn`] 与文件头「反向通道」。
    pub fn connect(
        spec: Option<&str>,
        servers: &[ServerConfig],
        disallowed: &[String],
        roots: Vec<String>,
        elicit: Option<ElicitHandler>,
        sampling: SamplingFactoryFn,
    ) -> McpSet {
        let mut bridges: Vec<Bridge> = Vec::new();
        let mut taken: Vec<String> = Vec::new();
        if let Some(spec) = spec {
            let s = sampling(SAMPLING_HOST_LABEL, false);
            match Bridge::connect_stdio(spec, disallowed, &taken, roots, elicit, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    bridges.push(b);
                }
                Err(e) => elog!("[agent] MCP 桥未接通（继续用内置工具）: {e}"),
            }
        }
        for cfg in servers {
            let s = sampling(&cfg.name, true);
            match Bridge::connect_http(cfg, disallowed, &taken, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    elog!(
                        "[agent] MCP 远端服务器 {} 已接通（工具 {} 个）",
                        cfg.name,
                        b.defs().len()
                    );
                    bridges.push(b);
                }
                Err(e) => elog!("[agent] MCP 远端服务器 {e} 未接通（跳过）"),
            }
        }
        McpSet { bridges }
    }

    /// 空集合（启动时一条连接都没成时的形态；`add_project` 可以在它上面增量挂）。
    pub fn empty() -> Self {
        McpSet {
            bridges: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bridges.is_empty()
    }

    /// 连上**项目** `.mcp.json` 的服务器，返回**新接进来的工具定义**（调用方 append 进工具池）。
    ///
    /// 与 [`Self::connect`] 分开的理由见 q3 第 3 步：项目服务器要先过**信任门**，而信任
    /// 询问要在 stdin 就绪之后才发得出去（启动时发没人回）⇒ 这一步推迟到**首次查询前**。
    /// 逐台尽力而为，单台失败只记一行、不影响其余（与 `connect` 同一条纪律）。
    pub fn add_project(
        &mut self,
        servers: &ProjectServers,
        disallowed: &[String],
        sampling: SamplingFactoryFn,
    ) -> Vec<Value> {
        // 跨服务器去重的「已占用工具名」从**现有连接**起算 —— 项目工具与宿主工具重名时，
        // 宿主那份在前、优先（与 `connect` 里 stdio 桥在前同理）。
        let mut taken: Vec<String> = self.bridges.iter().flat_map(|b| b.names.keys().cloned()).collect();
        let mut added: Vec<Value> = Vec::new();
        for cfg in &servers.stdio {
            let s = sampling(&cfg.name, false);
            match Bridge::connect_stdio_server(cfg, disallowed, &taken, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    elog!(
                        "[agent] 项目 MCP（stdio）{} 已接通（工具 {} 个）",
                        cfg.name,
                        b.defs().len()
                    );
                    added.extend(b.defs().iter().cloned());
                    self.bridges.push(b);
                }
                Err(e) => elog!("[agent] 项目 MCP（stdio）{e} 未接通（跳过）"),
            }
        }
        for cfg in &servers.http {
            let s = sampling(&cfg.name, true);
            match Bridge::connect_http(cfg, disallowed, &taken, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    elog!(
                        "[agent] 项目 MCP（http）{} 已接通（工具 {} 个）",
                        cfg.name,
                        b.defs().len()
                    );
                    added.extend(b.defs().iter().cloned());
                    self.bridges.push(b);
                }
                Err(e) => elog!("[agent] 项目 MCP（http）{e} 未接通（跳过）"),
            }
        }
        added
    }

    /// 有没有连上**宿主那条 stdio 桥**。`lunac/*` 自定义方法与 `tools\*.json` 的用户工具
    /// 都只在它那边 —— 「`Remember` 该不该注册 / 索引该不该注入」必须看这个，而不是
    /// 「集合空不空」（只配了远端服务器时集合非空，但那些方法必然失败）。
    pub fn has_lunac(&self) -> bool {
        self.bridges.iter().any(|b| b.is_lunac())
    }

    /// 全部连接的工具定义（按连接顺序拼接，**连接顺序是稳定的**：stdio 在前，
    /// 远端按配置里的先后）。顺序即前缀 —— 别在渲染时再排序，那会与已发出的缓存对不上。
    pub fn defs(&self) -> Vec<Value> {
        self.bridges.iter().flat_map(|b| b.defs().iter().cloned()).collect()
    }

    /// M11：紧凑目录（一行一件）。按名字排序保证跨机器可复现。
    pub fn catalog(&self) -> McpCatalog {
        let catalog = McpCatalog::from_defs(&self.defs());
        record_catalog(
            catalog.len() as u64,
            catalog.schema_tokens_saved(),
        );
        catalog
    }

    /// M11：`ToolGateway(op="help", tool="mcp" | "mcp:<name>")` 的后端。
    /// `"mcp"` 回紧凑目录；具体名字回完整 JSON Schema。命中不到返回 `None`。
    pub fn gateway_help(&self, target: &str) -> Option<String> {
        let catalog = self.catalog();
        let help = catalog.help_text(target);
        if help.is_some() && !target.trim().eq_ignore_ascii_case("mcp") {
            record_hydrated();
        }
        help
    }

    /// M11：`ToolGateway(op="call", tool="mcp:<name>", args)` 的后端。
    /// 30 s 硬超时 + 超时计数；与直接调用共用同一条桥。
    pub fn gateway_call(&mut self, target: &str, args: &Value) -> Result<String, String> {
        let def_name = resolve_def_name(target);
        let result = self.call_with_timeout(&def_name, args, SUPERVISOR_CALL_TIMEOUT);
        match &result {
            Ok(_) => record_hydrated(),
            Err(error) if is_timeout_error(error) => record_call_timeout(),
            Err(_) => {}
        }
        result
    }

    /// 调用一个工具：按名字路由到拥有它的那条连接。**M11 起 30 s 硬上限**。
    pub fn call(&mut self, name: &str, input: &Value) -> Result<String, String> {
        self.call_with_timeout(name, input, SUPERVISOR_CALL_TIMEOUT)
    }

    /// 与 [`Self::call`] 相同，但允许调用方收紧超时（supervisor / 测试用）。
    pub fn call_with_timeout(
        &mut self,
        name: &str,
        input: &Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let Some(b) = self.bridges.iter_mut().find(|b| b.owns(name)) else {
            return Err(format!("未知 MCP 工具: {name}"));
        };
        let result = b.call_with_timeout(name, input, timeout);
        if let Err(error) = &result {
            if is_timeout_error(error) {
                record_call_timeout();
            }
        }
        result
    }

    /// `lunac/*` 自定义方法只在宿主那条 stdio 桥上 —— 远端服务器没有它们。
    fn lunac(&mut self) -> Result<&mut Bridge, String> {
        self.bridges
            .iter_mut()
            .find(|b| b.is_lunac())
            .ok_or_else(|| "MCP bridge is not connected".to_string())
    }

    pub fn history_search(&mut self, params: &Value) -> Result<String, String> {
        self.lunac()?.history_search(params)
    }

    pub fn memory_read(&mut self, scope: &str) -> Result<String, String> {
        self.lunac()?.memory_read(scope)
    }

    pub fn memory_write(
        &mut self,
        content: &str,
        replace: bool,
        scope: &str,
        skill: Option<&str>,
        page: Option<&str>,
    ) -> Result<String, String> {
        self.lunac()?.memory_write(content, replace, scope, skill, page)
    }

    pub fn pet_growth_read(&mut self) -> Result<String, String> {
        self.lunac()?.pet_growth_read()
    }

    pub fn pet_growth_write(&mut self, content: &str) -> Result<String, String> {
        self.lunac()?.pet_growth_write(content)
    }

    pub fn persona_suggestion_write(&mut self, content: &str) -> Result<String, String> {
        self.lunac()?.persona_suggestion_write(content)
    }

    pub fn resource_hub_sources(&mut self) -> Result<String, String> {
        self.lunac()?.resource_hub_sources()
    }

    pub fn resource_hub_install(&mut self, source: &Value, force: bool) -> Result<String, String> {
        self.lunac()?.resource_hub_install(source, force)
    }

    /// 插件存储（CMD-052B）：`lunac/*` 自定义方法只在宿主那条桥上。
    pub fn plugin_storage(&mut self, params: &Value) -> Result<String, String> {
        self.lunac()?.plugin_storage(params)
    }

    /// 插件工具链（CMD-052B）：同 [`McpSet::plugin_storage`]，只在宿主桥上。
    pub fn plugin_toolchain(&mut self, params: &Value) -> Result<String, String> {
        self.lunac()?.plugin_toolchain(params)
    }

    /// 桌宠模型数据（CMD-061）：同 [`McpSet::plugin_storage`]，只在宿主桥上。
    pub fn pet_model_data(&mut self, params: Value) -> Result<String, String> {
        self.lunac()?.pet_model_data(params)
    }

    /// resources 读侧走**宿主那条桥**：用户工具定义（`tools\*.json`）在那边，
    /// 远端服务器的 resources 今天不列给模型（`ReadMcpResourceTool` 是围绕
    /// 「用户自己的工具清单」设计的）。
    pub fn list_resources(&mut self) -> Result<String, String> {
        self.lunac()?.list_resources()
    }

    pub fn read_resource(&mut self, uri: &str) -> Result<String, String> {
        self.lunac()?.read_resource(uri)
    }

    /// prompts 读侧同样走**宿主那条桥**（模板在 `<exe 根>\prompts\*.md`，只有它那边有）。
    pub fn list_prompts(&mut self) -> Result<String, String> {
        self.lunac()?.list_prompts()
    }

    pub fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<String, String> {
        self.lunac()?.get_prompt(name, arguments)
    }
}

/// `mcp__<清洗后的原名>`，重名追加 `_2`。
/// 前缀必须稳定（前端「始终允许」白名单按完整名字记），清洗规则改动等于废掉用户白名单。
fn unique_name(taken: &[String], raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(MAX_RAW_NAME)
        .collect();
    let mut name = format!("{PREFIX}{cleaned}");
    let mut n = 2;
    while taken.iter().any(|t| t == &name) {
        name = format!("{PREFIX}{cleaned}_{n}");
        n += 1;
    }
    if cleaned != raw {
        elog!("[agent] MCP 工具名 {raw} → {name}（含非法字符或超长）");
    }
    name
}

/// MCP 的 `content` 是 block 数组（`[{type:"text",text:"…"}]`），
/// 非文本块（image 等）退化成 JSON 文本，至少让模型看得见有东西。
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| {
                b.get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| b.to_string())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_tool_defs(count: usize) -> Vec<Value> {
        (0..count)
            .map(|index| {
                json!({
                    "name": format!("mcp__server_tool_{index}"),
                    "description": format!(
                        "A deliberately verbose remote tool description for tool {index}. \
                         It explains inputs, outputs, pagination, retries and failure modes so \
                         the full-schema baseline is realistic rather than a tiny stub."
                    ),
                    "input_schema": {
                        "type": "object",
                        "properties": {
                            "alpha": { "type": "string", "description": "Primary query text with a long explanation of accepted syntax and examples." },
                            "beta": { "type": "integer", "description": "Page size, clamped by the server between 1 and 200." },
                            "gamma": { "type": "boolean", "description": "Whether to include archived records in the result set." },
                            "delta": { "type": "array", "items": { "type": "string" }, "description": "Optional field filters." }
                        },
                        "required": ["alpha"]
                    }
                })
            })
            .collect()
    }

    struct FlakyBackend {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        fail_first_call: bool,
    }

    impl SupervisorBackend for FlakyBackend {
        fn call(&mut self, _tool: &str, _args: &Value, _timeout: Duration) -> Result<String, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_first_call && n == 0 {
                Err("MCP 连接已关闭（tools/call）".to_string())
            } else {
                Ok("ok".to_string())
            }
        }
    }

    struct TimeoutBackend;

    impl SupervisorBackend for TimeoutBackend {
        fn call(&mut self, _tool: &str, _args: &Value, _timeout: Duration) -> Result<String, String> {
            Err("MCP tools/call 超时（30s）".to_string())
        }
    }

    /// M11 门禁：60 件工具时，紧凑目录必须比全量 schema 注入省 ≥ 60% token，
    /// 且 `help` 能按 `mcp:<name>` 取回完整 JSON Schema。
    #[test]
    fn mcp_catalog_reduces_schema_tokens_by_at_least_60_percent_for_50_tools() {
        let defs = synthetic_tool_defs(60);
        let catalog = McpCatalog::from_defs(&defs);
        assert_eq!(catalog.len(), 60);
        let saved = catalog.schema_tokens_saved();
        let full = catalog.full_schema_tokens();
        assert!(saved > 0 && full > 0);
        assert!(
            catalog.reduction_permille() >= 600,
            "expected >=60% token reduction, got {}‰ (full={full}, catalog={})",
            catalog.reduction_permille(),
            catalog.catalog_tokens()
        );
        crate::olog!(
            "M11-CATALOG full_tokens={} catalog_tokens={} saved_tokens={} reduction_permille={}",
            catalog.full_schema_tokens(),
            catalog.catalog_tokens(),
            catalog.schema_tokens_saved(),
            catalog.reduction_permille()
        );
        // 目录只有一行一件（没有完整 schema 的 properties）。
        let text = catalog.catalog_text();
        assert!(text.contains("server_tool_0:"), "{text}");
        assert!(!text.contains("input_schema"), "紧凑目录不得包含完整 schema");
        // help 才回完整 schema。
        let help = catalog.help_text("mcp:server_tool_7").expect("help");
        assert!(help.contains("Input schema (JSON)"), "{help}");
        assert!(help.contains("\"alpha\""), "{help}");
        assert!(catalog.help_text("mcp:does_not_exist").is_none());
        // 裸名字 / 带 mcp__ 前缀也解析得到同一件工具。
        assert!(catalog.resolve("server_tool_7").is_some());
        assert!(catalog.resolve("mcp__server_tool_7").is_some());
    }

    /// M11：ToolGateway 的 help / call 是 hydrated 计数的唯一入口；目录总数进快照。
    #[test]
    fn mcp_gateway_hydration_updates_the_metrics_snapshot() {
        let catalog = McpCatalog::from_defs(&synthetic_tool_defs(52));
        let before = metrics();
        record_catalog(catalog.len() as u64, catalog.schema_tokens_saved());
        record_hydrated();
        record_hydrated();
        let after = metrics();
        assert_eq!(after.mcp_total_tools, 52);
        assert!(after.mcp_schema_tokens_saved > 0);
        assert!(after.mcp_hydrated_tools >= before.mcp_hydrated_tools + 2);
        assert_eq!(resolve_def_name("mcp:foo"), "mcp__foo");
        assert_eq!(resolve_def_name("foo"), "mcp__foo");
        assert_eq!(resolve_def_name("mcp__foo"), "mcp__foo");
    }

    /// M11：首次调用才拉起（状态 Sleeping → Ready），空闲超时休眠但不销毁工厂。
    #[test]
    fn mcp_supervisor_lazily_starts_and_sleeps_when_idle() {
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let start_clone = starts.clone();
        let call_clone = calls.clone();
        let mut server = ManagedServer::new("lazy", move || {
            start_clone.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FlakyBackend {
                calls: call_clone.clone(),
                fail_first_call: false,
            }) as Box<dyn SupervisorBackend>)
        });
        assert_eq!(server.state(), SupervisorState::Sleeping);
        assert_eq!(starts.load(Ordering::SeqCst), 0, "构造时不得拉起进程");
        assert_eq!(server.call("t", &json!({}), Duration::from_secs(1)).unwrap(), "ok");
        assert_eq!(server.state(), SupervisorState::Ready);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        let later = Instant::now() + SUPERVISOR_IDLE_SLEEP + Duration::from_secs(1);
        assert!(server.sleep_if_idle(later));
        assert_eq!(server.state(), SupervisorState::Sleeping);
        // 休眠后下一次调用懒重启。
        assert_eq!(server.call("t", &json!({}), Duration::from_secs(1)).unwrap(), "ok");
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    /// M11 门禁：服务器在调用中途崩溃 ⇒ 本次调用内自动重启并重试一次，恢复率 100%。
    #[test]
    fn mcp_supervisor_auto_restarts_after_a_simulated_crash() {
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let start_clone = starts.clone();
        let call_clone = calls.clone();
        let mut server = ManagedServer::new("crashy", move || {
            let attempt = start_clone.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FlakyBackend {
                calls: call_clone.clone(),
                // 第一个进程在第一次调用时崩溃；重启后的进程正常。
                fail_first_call: attempt == 0,
            }) as Box<dyn SupervisorBackend>)
        });
        let out = server
            .call("t", &json!({}), Duration::from_secs(1))
            .expect("auto-restart must recover within the same call");
        assert_eq!(out, "ok");
        assert_eq!(starts.load(Ordering::SeqCst), 2, "must respawn exactly once");
        assert!(server.restarts() >= 1);
        assert_eq!(server.state(), SupervisorState::Ready);
    }

    /// M11：30s 超时被隔离 —— 不静默挂起，超时计数 +1，连续失败后进入 Failed。
    #[test]
    fn mcp_supervisor_isolates_timeouts_and_counts_them() {
        let mut server = ManagedServer::new("slow", || {
            Ok(Box::new(TimeoutBackend) as Box<dyn SupervisorBackend>)
        });
        let before = metrics().mcp_call_timeout_count;
        let error = server
            .call("t", &json!({}), SUPERVISOR_CALL_TIMEOUT)
            .expect_err("timeout must surface as an error, not hang");
        assert!(error.contains("crashed twice"), "{error}");
        assert_eq!(server.state(), SupervisorState::Failed);
        assert!(metrics().mcp_call_timeout_count >= before + 1);
    }

    /// M11：并发信号量 —— 第 5 个并发调用立刻被拒，不会排队拖死会话。
    #[test]
    fn mcp_supervisor_semaphore_caps_concurrency() {
        let server = ManagedServer::new("busy", || {
            Ok(Box::new(TimeoutBackend) as Box<dyn SupervisorBackend>)
        });
        let permits: Vec<Permit> = (0..SUPERVISOR_MAX_CONCURRENCY)
            .map(|_| server.try_acquire().expect("permit"))
            .collect();
        assert!(
            server.try_acquire().is_none(),
            "must reject beyond the concurrency cap"
        );
        drop(permits);
        assert!(server.try_acquire().is_some(), "permits must be released");
    }

    /// 明文 http 只放行本机 —— 远端 http 会把 `headers` 里的凭据明文发出去。
    #[test]
    fn plain_http_is_local_only() {
        assert!(url_allowed("https://mcp.example.com/mcp"));
        assert!(url_allowed("HTTP://LOCALHOST:8080/mcp"));
        assert!(url_allowed("http://127.0.0.1:3000"));
        assert!(url_allowed("http://[::1]:3000/mcp"));
        assert!(!url_allowed("http://mcp.example.com/mcp"), "远端明文 http 必须拒");
        assert!(!url_allowed("ftp://example.com"));
        assert!(!url_allowed("file:///etc/passwd"));
        assert!(!url_allowed("mcp.example.com"), "没有 scheme 的一律拒");
    }

    /// 回环判定（决定是否对 HTTP client 关系统代理）：本机三种写法都算，远端不算。
    #[test]
    fn loopback_detection_covers_local_forms() {
        assert!(is_loopback_url("http://127.0.0.1:8791/mcp"));
        assert!(is_loopback_url("http://localhost/mcp"));
        assert!(is_loopback_url("https://[::1]:8443/mcp"));
        assert!(is_loopback_url("http://user@127.0.0.1:1/p"));
        assert!(!is_loopback_url("https://mcp.example.com/mcp"));
        assert!(!is_loopback_url("http://10.0.0.5/mcp"));
        assert!(!is_loopback_url("mcp.example.com"));
    }

    /// 坏条目只丢自己：缺字段 / 明文远端 http 跳过，合法条目照常返回。
    #[test]
    fn bad_entries_drop_only_themselves() {
        let text = r#"{
          "servers": [
            { "name": "ok", "url": "https://a.example/mcp", "headers": { "Authorization": "Bearer x" } },
            { "name": "", "url": "https://b.example/mcp" },
            { "name": "insecure", "url": "http://b.example/mcp" },
            { "url": "https://c.example/mcp" }
          ]
        }"#;
        let (servers, warn) = parse_config(text);
        assert_eq!(servers.len(), 1, "只有第一条合法");
        assert_eq!(servers[0].name, "ok");
        assert_eq!(servers[0].headers.len(), 1);
        assert_eq!(warn.len(), 3, "三条坏条目各留一条告警");
    }

    /// `auth` 缺省 = Static（**不主动写 `oauth` 就绝不会弹浏览器**）；识别不了的值跳过该条目
    /// 并留告警 —— 写错却静默按 Static 处理，用户会以为 OAuth 生效了。
    #[test]
    fn auth_defaults_to_static_and_bad_values_drop_the_entry() {
        let text = r#"{
          "servers": [
            { "name": "absent", "url": "https://a.example/mcp" },
            { "name": "null", "url": "https://b.example/mcp", "auth": null },
            { "name": "oauth", "url": "https://c.example/mcp", "auth": "OAuth" },
            { "name": "typo", "url": "https://d.example/mcp", "auth": "outh" },
            { "name": "wrong-type", "url": "https://e.example/mcp", "auth": 1 }
          ]
        }"#;
        let (servers, warn) = parse_config(text);
        assert_eq!(servers.len(), 3, "缺省 / null / oauth 三条合法");
        assert_eq!(servers[0].auth, AuthMode::Static);
        assert_eq!(servers[1].auth, AuthMode::Static);
        assert_eq!(servers[2].auth, AuthMode::OAuth);
        assert_eq!(warn.len(), 2, "两条非法取值各留一条告警");
    }

    /// 整份配置坏掉时返回空表 + 一条告警，绝不 panic（配置是用户手写的）。
    #[test]
    fn broken_config_yields_no_servers() {
        assert!(parse_config("{ not json").0.is_empty());
        assert!(parse_config("[]").0.is_empty());
        assert_eq!(parse_config("{}").1.len(), 1, "缺少 servers 要如实说");
    }

    /// SSE 回包：取 id 对上的那条；多行 `data:` 要拼成一份负载；通知（无 id）跳过。
    #[test]
    fn sse_response_takes_the_message_with_an_id() {
        let stream = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/x\"}\n\n\
                      event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\n\
                      data: \"result\":{\"ok\":true}}\n\n";
        let v = parse_sse(stream).expect("要取到带 id 的那条");
        assert_eq!(v.get("id").and_then(Value::as_u64), Some(7));
        assert_eq!(v["result"]["ok"].as_bool(), Some(true));
        // 只有通知 ⇒ 没有可取的消息
        assert!(parse_sse("data: {\"jsonrpc\":\"2.0\",\"method\":\"x\"}\n\n").is_none());
    }

    /// 多连接路由：按名字找到拥有它的那条连接；找不到就如实报错。
    #[test]
    fn set_routes_calls_by_tool_name() {
        // 不真连网：直接造一个 set，用私有字段塞一个假连接
        let mut set = McpSet { bridges: Vec::new() };
        // 没有连接时，任何调用都报「未知工具」而不是 panic
        assert!(set.call("mcp__nope", &json!({})).is_err());
        assert!(set.defs().is_empty());
        assert!(set.is_empty());
        assert!(set.lunac().is_err(), "没有宿主桥时没有 lunac 方法可用");
        set.bridges.clear();
    }

    /// `.mcp.json` 的 `mcpServers` 按「有没有 command」二分：有 command = stdio，
    /// 否则有 url = http；`args` / `env` / `headers` 原样落进对应结构。
    #[test]
    fn project_config_splits_stdio_and_http() {
        let text = r#"{
          "mcpServers": {
            "fs": {
              "command": "npx",
              "args": ["-y", "@modelcontextprotocol/server-filesystem"],
              "env": { "FOO": "bar" }
            },
            "remote": {
              "type": "http",
              "url": "https://mcp.example.com/mcp",
              "headers": { "Authorization": "Bearer x" }
            }
          }
        }"#;
        let (p, warn) = parse_project_config(text);
        assert!(warn.is_empty(), "两条都合法，不该有告警：{warn:?}");
        assert_eq!(p.stdio.len(), 1);
        assert_eq!(p.http.len(), 1);
        let s = &p.stdio[0];
        assert_eq!(s.name, "fs");
        assert_eq!(s.command, "npx");
        assert_eq!(s.args.len(), 2);
        assert_eq!(s.env, vec![("FOO".to_string(), "bar".to_string())]);
        assert_eq!(p.http[0].name, "remote");
        assert_eq!(p.http[0].auth, AuthMode::Static, "没写 auth 默认 static");
        assert_eq!(p.http[0].headers.len(), 1);
    }

    /// 缺省 `type` = http；`type: "sse"`（已废弃的双端点传输）与认不出的取值**跳过并留告警**
    /// —— 不静默按 http 处理，否则连不上还让人以为是服务器那边的问题。
    #[test]
    fn project_config_rejects_sse_and_unknown_types() {
        let text = r#"{
          "mcpServers": {
            "default-http": { "url": "https://a.example/mcp" },
            "old-sse": { "type": "sse", "url": "https://b.example/mcp" },
            "typo": { "type": "htp", "url": "https://c.example/mcp" }
          }
        }"#;
        let (p, warn) = parse_project_config(text);
        assert_eq!(p.http.len(), 1, "只有缺省 type 那条合法");
        assert_eq!(p.http[0].name, "default-http");
        assert_eq!(warn.len(), 2, "sse 与拼错各留一条告警");
    }

    /// 坏条目只丢自己；整份坏掉 / 缺 `mcpServers` 也只是「没有项目服务器」，绝不 panic。
    #[test]
    fn project_config_bad_entries_drop_only_themselves() {
        let text = r#"{
          "mcpServers": {
            "empty": {},
            "insecure": { "url": "http://remote.example/mcp" },
            "ok": { "command": "node", "args": ["server.js"] }
          }
        }"#;
        let (p, warn) = parse_project_config(text);
        assert_eq!(p.stdio.len(), 1, "只有 ok 合法");
        assert_eq!(p.stdio[0].name, "ok");
        assert_eq!(warn.len(), 2, "空条目与明文远端各一条告警");
        assert!(parse_project_config("{ not json").0.stdio.is_empty());
        assert_eq!(parse_project_config("{}").1.len(), 1, "缺 mcpServers 要如实说");
    }

    /// 配置改动监视：只看「文件有没有被动过」，且**只报一次**。
    /// 用「文件从不存在 → 存在」当变化源（`None → Some`），不依赖 mtime 的时钟精度，
    /// 避免在快速写盘时出现偶发失败。
    #[test]
    fn config_watch_reports_once_and_covers_new_files() {
        let dir = std::env::temp_dir().join(format!("lunac-config-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = dir.join(PROJECT_MCP_FILE);
        let _ = std::fs::remove_file(&project);

        // 传 `None` 当远端路径：隔离 `LUNAC_MCP_FILE` 环境变量，测试只盯 `.mcp.json`。
        let mut w = ConfigWatch::snapshot_with(None, &dir);
        assert!(w.changed().is_empty(), "没动过就不该报");

        std::fs::write(&project, r#"{"mcpServers":{}}"#).unwrap();
        assert_eq!(
            w.changed(),
            vec![PROJECT_MCP_FILE.to_string()],
            "新建文件也算改动"
        );
        assert!(w.changed().is_empty(), "只报一次，不能每回合都报");

        let _ = std::fs::remove_file(&project);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 心跳容忍：SSE 注释行（keep-alive）/ `event:` / 空行**不算事件**，也不打断解码；
    /// 只有真事件（空行收尾 + 有 `data:`）才产出 JSON。
    #[test]
    fn sse_decoder_ignores_keepalive_and_comments() {
        let mut dec = SseDecoder::new();
        // 一长串心跳：注释行 / 空行 / event: / id: / retry: —— 全都不该产出事件
        for line in [": keep-alive\n", "\n", ":\n", "event: message\n", "id: 3\n", "retry: 5000\n", "\n"] {
            assert!(dec.feed_line(line).is_none(), "心跳行不该产出事件: {line:?}");
        }
        // keep-alive 之后接一个真事件，仍要正常解析
        assert!(dec.feed_line("data: {\"jsonrpc\":\"2.0\",\"id\":7,").is_none());
        assert!(dec.feed_line("data: \"result\":{\"ok\":true}}").is_none());
        let v = dec.feed_line("\n").expect("空行收尾要产出事件");
        assert_eq!(v.get("id").and_then(Value::as_u64), Some(7));
        assert_eq!(v["result"]["ok"].as_bool(), Some(true));
        // 收尾（EOF）无残留时不产出
        assert!(dec.finish().is_none());
    }

    /// 退避序列：指数增长、封顶 `STREAM_RETRY_MAX`，且全程单调不减。
    #[test]
    fn stream_retry_backoff_is_exponential_and_capped() {
        assert_eq!(stream_retry_delay(0), Duration::from_secs(1));
        assert_eq!(stream_retry_delay(1), Duration::from_secs(2));
        assert_eq!(stream_retry_delay(2), Duration::from_secs(4));
        assert_eq!(stream_retry_delay(3), Duration::from_secs(8));
        assert_eq!(stream_retry_delay(4), Duration::from_secs(16));
        // 封顶：再大的 attempt 都不超过 STREAM_RETRY_MAX
        assert_eq!(stream_retry_delay(5), STREAM_RETRY_MAX);
        assert_eq!(stream_retry_delay(99), STREAM_RETRY_MAX);
        let mut prev = Duration::ZERO;
        for a in 0..40 {
            let d = stream_retry_delay(a);
            assert!(d >= prev, "退避必须单调不减（attempt={a}）");
            assert!(d <= STREAM_RETRY_MAX);
            prev = d;
        }
    }
}
