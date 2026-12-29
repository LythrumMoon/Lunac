// core-agent/src/mcp/config.rs
// 配置与信任：`config\mcp.json` / 项目 `.mcp.json` 解析、URL 放行校验（明文 http 只许本机）、`ConfigWatch`、`TrustStore`。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value};


pub(super) const PREFIX: &str = "mcp__";
/// 协商的协议版本。A13 起升到 `2025-06-18`（elicitation 是该版本引入的能力；
/// roots/prompts 两版都有，统一到一个版本号最省事）。
pub(super) const PROTOCOL_VERSION: &str = "2025-06-18";
/// 握手（initialize / tools/list）等待上限
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// 单次 tools/call 上限（shell handler 自身 60s 超时，http 可能更慢）
pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(180);
/// 客户端 GET 独立 SSE 流**断线重连**的指数退避：基数 × 2^attempt，封顶。
pub(super) const STREAM_RETRY_BASE: Duration = Duration::from_secs(1);
pub(super) const STREAM_RETRY_MAX: Duration = Duration::from_secs(30);
/// 退避 sleep 的粒度：每次最多睡这么久就看一眼 `stop`，让收尾不必干等整段退避。
pub(super) const STREAM_RETRY_TICK: Duration = Duration::from_millis(200);
/// 工具名限字符集与 ≤64 长度（Anthropic 兼容端点的校验），故原名上限要减去前缀
pub(super) const MAX_RAW_NAME: usize = 64 - PREFIX.len();
/// 远端服务器配置文件的路径来源（宿主**无条件**注入，文件不存在 = 没配）。
pub(super) const MCP_FILE_ENV: &str = "LUNAC_MCP_FILE";
/// 项目级 MCP 配置的文件名（`<工作目录>\<这个名字>`，q3）。
pub(super) const PROJECT_MCP_FILE: &str = ".mcp.json";
/// 单台服务器最多接入的工具数。一份坏清单（或恶意服务器）不该把固定前缀撑爆 ——
/// tools 数组是每次请求都要发的一部分。
pub(super) const MAX_TOOLS_PER_SERVER: usize = 100;
/// stdio 桥单行 JSON-RPC 消息的字节上限（CMD-028 P2）。
///
/// 超限 ⇒ 断开这条桥。理由见读线程里的注释：服务器写出一行**没有换行**的垃圾时，
/// `lines()` 会一直往缓冲区里攒，直到把内存吃完。8 MiB 足够容纳任何正常的
/// `tools/list` / `resources/read` 响应（本侧另有 `MAX_DIAGNOSE_BYTES` 级别的读侧封顶）。
pub(super) const MCP_MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// stdio 桥一次连接里最多接受多少条消息（CMD-028 P2）。
///
/// 疯狂刷屏的服务器会让那条 mpsc 无限增长（主线程按 id 取，取不过来就积压）。
/// 100 万条是个宽松上限：正常会话远到不了，而它能保证坏服务器不会吃光内存。
pub(super) const MCP_MAX_LINES: usize = 1_000_000;
/// 宿主那条 stdio 桥在 sampling 审批卡上显示的名字（它不是用户配的外部服务器）。
pub(super) const SAMPLING_HOST_LABEL: &str = "Lunac";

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
pub(super) fn remote_config_path() -> Option<PathBuf> {
    std::env::var(MCP_FILE_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(super) fn mtime_of(path: &Path) -> Option<SystemTime> {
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
    pub(super) files: Vec<(String, PathBuf, Option<SystemTime>)>,
    /// 已经报过（**只报一次**）：每回合都报会让前端反复重启。
    pub(super) notified: bool,
}

impl ConfigWatch {
    /// 在 agent 启动时拍一次快照 —— **必须与真正读配置的时机一致**，否则会把「启动前刚改过」
    /// 误判成「启动后被改」（那会白重启一次）。
    pub fn snapshot(cwd: &Path) -> Self {
        Self::snapshot_with(remote_config_path(), cwd)
    }

    /// 抽出「远端路径可注入」的版本，供单测隔离 `LUNAC_MCP_FILE` 环境变量。
    pub(super) fn snapshot_with(remote: Option<PathBuf>, cwd: &Path) -> Self {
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
pub(super) fn parse_config(text: &str) -> (Vec<ServerConfig>, Vec<String>) {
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
pub(super) fn parse_auth(item: &Value) -> Option<AuthMode> {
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
pub(super) fn url_host(url: &str) -> String {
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
pub(super) fn is_loopback_url(url: &str) -> bool {
    matches!(url_host(url).as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// 明文 `http://` 是否放行：**只给本机**。
pub(super) fn url_allowed(url: &str) -> bool {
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
pub(super) fn parse_project_config(text: &str) -> (ProjectServers, Vec<String>) {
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
pub(super) fn fingerprint_of(tag: &str, name: &str, parts: &[&str]) -> String {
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
pub(super) const TRUST_FILE: &str = "mcp-trusted.json";

/// 项目 MCP 的信任记录。`path` 为 `None` = 拿不到可写路径（单跑烟测）——
/// 此时判据全 false、写操作如实报错，**绝不悄悄放行**。
pub struct TrustStore {
    pub(super) path: Option<PathBuf>,
    pub(super) map: HashMap<String, Vec<String>>,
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
pub(super) fn trust_path() -> Option<PathBuf> {
    let raw = std::env::var(MCP_FILE_ENV).ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    Some(Path::new(raw).parent()?.join(TRUST_FILE))
}
