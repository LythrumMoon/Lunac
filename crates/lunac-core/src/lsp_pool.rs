//! M11：按工作区复用的常驻 LSP 池 + 500 ms 增量诊断闭环。
//!
//! 形态（与 `core-agent/src/lsp.rs` 的一次性会话互补）：
//!   · **按工作区复用**：同一工作区的 `rust-analyzer` / `typescript-language-server`
//!     进程只拉起一次，后续 `didChange` 复用同一条 JSON-RPC 连接；
//!   · **自动发现、失败即放行**：只认 PATH 上的可执行文件（Windows 额外试
//!     `.exe` / `.cmd` / `.bat` / `.com`）。没装 ⇒ `reason="no-server"`、零报错、
//!     不阻塞编辑 —— **绝不把 LSP 二进制打进安装包**；
//!   · **硬预算**：每次增量诊断都带 deadline，超过 `LIVE_DIAG_BUDGET_MS` 立刻返回
//!     编辑结果 + `timed_out=true`，后台预热留到下一次读取；
//!   · **只回本次新增 / 修改行附近的 Error / Warning**：历史噪音按文件指纹过滤，
//!     避免每轮把同一批旧报错灌回模型。
//!
//! 探针（`GET /api/core/lsp/metrics`）：
//! `lsp_warm_servers` / `lsp_diag_latency_p50_ms` / `lsp_diag_latency_p95_ms` /
//! `lsp_diag_timeout_fallback_count` / `edit_immediate_error_caught_count` /
//! `full_build_checks_saved`。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `Write` / `Edit` 落盘后等待增量诊断的硬上限（roadmap §11.2）。
pub const LIVE_DIAG_BUDGET_MS: u64 = 500;
/// 常驻进程空闲多久后休眠（释放内存）；下一次调用再懒启动。
const IDLE_SLEEP: Duration = Duration::from_secs(300);
/// 同时保留的工作区进程上限（超出按最久未用淘汰）。
const MAX_WARM_SERVERS: usize = 8;
/// 单个 LSP 帧上限（防畸形 Content-Length 把内存打爆）。
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// 单次返回给模型的诊断条数上限。
const MAX_DIAGNOSTICS: usize = 50;
/// 单条诊断消息的字符上限（够定位，不把整段模板字符串灌进上下文）。
const MAX_MESSAGE_CHARS: usize = 300;
/// 失败重启的指数退避上限。
const RESTART_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// 延迟样本保留条数（P50 / P95 的滑动窗口）。
const LATENCY_SAMPLES: usize = 512;

// ── 语言与服务发现 ────────────────────────────────────────────────

/// 本项目首批支持的两类常驻语言服务器。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LspLanguage {
    Rust,
    TypeScript,
    JavaScript,
}

impl LspLanguage {
    /// 扩展名 → 语言（小写、不带点）。不认识的扩展名返回 `None`（调用方 `unsupported-extension`）。
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            _ => None,
        }
    }

    /// LSP `languageId`。
    pub fn language_id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
        }
    }

    /// 服务端可执行名 + 启动参数。
    fn server(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Rust => ("rust-analyzer", &[]),
            Self::TypeScript | Self::JavaScript => ("typescript-language-server", &["--stdio"]),
        }
    }
}

/// 在 PATH（+ Windows 常见可执行后缀）里找可执行文件。
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        if cfg!(windows) {
            for ext in [".exe", ".cmd", ".bat", ".com"] {
                let with_ext = dir.join(format!("{name}{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

/// 返回 `(program, args)`；PATH 上没有 ⇒ `None`（上层回 `no-server`，零报错）。
fn discover(language: LspLanguage) -> Option<(PathBuf, Vec<String>)> {
    let (name, args) = language.server();
    find_on_path(name).map(|program| (program, args.iter().map(|arg| (*arg).to_string()).collect()))
}

// ── 传输抽象（真进程 / 测试里的脚本化对端共用同一段会话逻辑）────────

/// 收一条消息的结果：**超时与对端退出必须分开**。
#[derive(Debug)]
pub enum Recv {
    Msg(Value),
    Timeout,
    Closed,
}

/// 只做「发一条 JSON」与「在预算内收一条 JSON」。
pub trait LspTransport: Send {
    fn send(&mut self, msg: &Value) -> Result<(), String>;
    fn recv(&mut self, timeout: Duration) -> Recv;
}

/// 真子进程传输：stdin 写、stdout 由后台线程按 `Content-Length` 帧读到 mpsc。
struct ProcessTransport {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
}

impl ProcessTransport {
    fn spawn(program: &Path, args: &[String], cwd: &Path) -> Result<Self, String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // 服务器日志不进模型上下文；保持管道静默（stdout 必须独占 JSON-RPC）。
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .spawn()
            .map_err(|error| format!("spawn {}: {error}", program.display()))?;
        let stdin = child.stdin.take().ok_or("LSP stdin 不可用")?;
        let stdout = child.stdout.take().ok_or("LSP stdout 不可用")?;
        let (tx, rx) = mpsc::channel::<Value>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_frame(&mut reader) {
                    Ok(Some(msg)) => {
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        Ok(Self { child, stdin, rx })
    }
}

impl LspTransport for ProcessTransport {
    fn send(&mut self, msg: &Value) -> Result<(), String> {
        write_frame(&mut self.stdin, msg).map_err(|error| format!("write: {error}"))
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        match self.rx.recv_timeout(timeout) {
            Ok(msg) => Recv::Msg(msg),
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }
}

impl Drop for ProcessTransport {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ── LSP 帧编解码（`Content-Length: N\r\n\r\n<json>`）──────────────────

fn read_frame<R: BufRead>(reader: &mut R) -> std::io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse::<usize>().ok();
        }
    }
    let Some(len) = content_length else {
        return Ok(None);
    };
    if len > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "LSP frame too large",
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    serde_json::from_slice::<Value>(&buf)
        .map(Some)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

fn write_frame<W: Write>(writer: &mut W, msg: &Value) -> std::io::Result<()> {
    let body = msg.to_string();
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()
}

fn to_file_uri(path: &Path) -> String {
    let lossy = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    if lossy.starts_with('/') {
        out = String::from("file://");
    }
    for byte in lossy.bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ── 单连接客户端（握手 + didOpen/didChange + 请求应答）──────────────

struct Client {
    transport: Box<dyn LspTransport>,
    next_id: u64,
    initialized: bool,
    open_files: HashSet<PathBuf>,
}

impl Client {
    fn new(transport: Box<dyn LspTransport>) -> Self {
        Self {
            transport,
            next_id: 0,
            initialized: false,
            open_files: HashSet::new(),
        }
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// 应答服务端反向请求（`workspace/configuration` / `client/registerCapability` …），
    /// 否则服务器可能一直等回包、把 `publishDiagnostics` 拖到超时。
    fn answer_server_request(&mut self, msg: &Value) {
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return;
        };
        let Some(id) = msg.get("id").cloned() else {
            return;
        };
        let result = if method == "workspace/configuration" {
            let items = msg
                .pointer("/params/items")
                .and_then(Value::as_array)
                .map(|items| vec![Value::Null; items.len()])
                .unwrap_or_default();
            Value::Array(items)
        } else {
            Value::Null
        };
        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let _ = self.transport.send(&reply);
    }

    /// 初始化握手；`deadline` 到点返回 `Err("timeout")`。
    fn initialize(&mut self, workspace: &Path, deadline: Instant) -> Result<(), String> {
        if self.initialized {
            return Ok(());
        }
        let id = self.next_id();
        let root_uri = to_file_uri(workspace);
        self.transport.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "processId": Value::Null,
                "clientInfo": { "name": "lunac-daemon", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }],
                "capabilities": {
                    "textDocument": {
                        "publishDiagnostics": { "relatedInformation": false },
                        "definition": { "linkSupport": false },
                        "references": {}
                    }
                }
            }
        }))?;
        loop {
            let remaining = remaining(deadline);
            if remaining.is_zero() {
                return Err("initialized-timeout".into());
            }
            match self.transport.recv(remaining) {
                Recv::Msg(msg) => {
                    if msg.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(error) = msg.get("error") {
                            return Err(format!("initialize-failed: {error}"));
                        }
                        self.initialized = true;
                        let _ = self.transport.send(&json!({
                            "jsonrpc": "2.0",
                            "method": "initialized",
                            "params": {}
                        }));
                        return Ok(());
                    }
                    self.answer_server_request(&msg);
                }
                Recv::Timeout => return Err("initialized-timeout".into()),
                Recv::Closed => return Err("server-exited".into()),
            }
        }
    }

    /// 把文件的新全文推给服务器（`didOpen` 第一次、之后 `didChange` 全量替换）。
    fn sync_file(&mut self, file: &Path, text: &str) -> Result<(), String> {
        let uri = to_file_uri(file);
        let language_id = LspLanguage::from_path(file)
            .map(LspLanguage::language_id)
            .unwrap_or("plaintext");
        let msg = if self.open_files.contains(file) {
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": {
                    "textDocument": { "uri": uri, "version": 1 },
                    "contentChanges": [{ "text": text }]
                }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": language_id,
                        "version": 1,
                        "text": text
                    }
                }
            })
        };
        self.transport.send(&msg)?;
        self.open_files.insert(file.to_path_buf());
        Ok(())
    }

    /// 收若干条消息，直到 `publishDiagnostics` 命中 `uri` 或 deadline 到点。
    fn wait_diagnostics(&mut self, uri: &str, deadline: Instant) -> Result<Vec<Value>, String> {
        loop {
            let remaining = remaining(deadline);
            if remaining.is_zero() {
                return Err("timeout".into());
            }
            match self.transport.recv(remaining) {
                Recv::Msg(msg) => {
                    if msg.get("method").and_then(Value::as_str)
                        == Some("textDocument/publishDiagnostics")
                        && msg.pointer("/params/uri").and_then(Value::as_str) == Some(uri)
                    {
                        return Ok(msg
                            .pointer("/params/diagnostics")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default());
                    }
                    self.answer_server_request(&msg);
                }
                Recv::Timeout => return Err("timeout".into()),
                Recv::Closed => return Err("server-exited".into()),
            }
        }
    }

    /// 发一条请求并等到同 id 的响应（用于 `definition` / `references`）。
    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value, String> {
        let id = self.next_id();
        self.transport.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params
        }))?;
        loop {
            let remaining = remaining(deadline);
            if remaining.is_zero() {
                return Err("timeout".into());
            }
            match self.transport.recv(remaining) {
                Recv::Msg(msg) => {
                    if msg.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(error) = msg.get("error") {
                            return Err(format!("{method} failed: {error}"));
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                    self.answer_server_request(&msg);
                }
                Recv::Timeout => return Err("timeout".into()),
                Recv::Closed => return Err("server-exited".into()),
            }
        }
    }
}

fn remaining(deadline: Instant) -> Duration {
    deadline
        .checked_duration_since(Instant::now())
        .unwrap_or(Duration::ZERO)
}

// ── 诊断指纹与过滤 ────────────────────────────────────────────────

/// 一条诊断的稳定指纹（用于「只回本次新增」）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DiagKey {
    line: u64,
    column: u64,
    severity: u8,
    message: String,
}

fn diag_key(raw: &Value) -> DiagKey {
    DiagKey {
        line: raw
            .pointer("/range/start/line")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        column: raw
            .pointer("/range/start/character")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        severity: raw.get("severity").and_then(Value::as_u64).unwrap_or(1) as u8,
        message: raw
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

fn severity_name(value: u8) -> &'static str {
    match value {
        1 => "error",
        2 => "warning",
        3 => "info",
        _ => "hint",
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// 一条过滤后的诊断（1 基行列，给模型看）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveDiagnostic {
    pub line: u64,
    pub column: u64,
    pub severity: &'static str,
    pub message: String,
}

impl LiveDiagnostic {
    fn render(&self) -> String {
        format!(
            "- {}:{}: {}: {}",
            self.line, self.column, self.severity, self.message
        )
    }
}

// ── 池 ────────────────────────────────────────────────────────────

/// 可注入的传输工厂：生产环境按 PATH 发现并拉起真进程；单测给脚本化对端。
pub type TransportFactory =
    Box<dyn Fn(LspLanguage, &Path) -> Result<Box<dyn LspTransport>, String> + Send + Sync>;

struct Slot {
    client: Option<Client>,
    /// 没装服务器 / 拉起失败时的稳定原因（下一次调用直接 fail-open，不反复 spawn）。
    unavailable: Option<String>,
    last_used: Instant,
    restarts: u32,
    next_retry: Option<Instant>,
    /// 每个文件上一次看到的诊断指纹（过滤历史噪音）。
    seen: HashMap<PathBuf, HashSet<DiagKey>>,
}

impl Slot {
    fn new() -> Self {
        Self {
            client: None,
            unavailable: None,
            last_used: Instant::now(),
            restarts: 0,
            next_retry: None,
            seen: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspMetrics {
    /// 当前常驻（已握手）的语言服务器数量。
    pub lsp_warm_servers: u64,
    pub lsp_diag_latency_p50_ms: u64,
    pub lsp_diag_latency_p95_ms: u64,
    /// 超预算、非阻塞降级的次数。
    pub lsp_diag_timeout_fallback_count: u64,
    /// 编辑后立刻捕获到的 Error 次数（模型据此就地修，不必再跑全量编译）。
    pub edit_immediate_error_caught_count: u64,
    /// 因为拿到了增量诊断而省掉的全量 `cargo check` / `tsc --noEmit` 次数。
    pub full_build_checks_saved: u64,
}

struct Counters {
    warm: AtomicU64,
    timeout_fallback: AtomicU64,
    immediate_errors: AtomicU64,
    builds_saved: AtomicU64,
}

impl Default for Counters {
    fn default() -> Self {
        Self {
            warm: AtomicU64::new(0),
            timeout_fallback: AtomicU64::new(0),
            immediate_errors: AtomicU64::new(0),
            builds_saved: AtomicU64::new(0),
        }
    }
}

pub struct WarmLspPool {
    factory: TransportFactory,
    slots: Mutex<HashMap<PathBuf, Slot>>,
    latencies: Mutex<VecDeque<u64>>,
    counters: Counters,
}

impl WarmLspPool {
    /// 生产用：按 PATH 自动发现；未安装时第一次调用即 `no-server`。
    pub fn new() -> Self {
        Self::with_factory(Box::new(|language, workspace| {
            let (program, args) = discover(language).ok_or_else(|| "no-server".to_string())?;
            ProcessTransport::spawn(&program, &args, workspace)
                .map(|t| Box::new(t) as Box<dyn LspTransport>)
        }))
    }

    /// 单测 / 自定义宿主：注入传输工厂。
    pub fn with_factory(factory: TransportFactory) -> Self {
        Self {
            factory,
            slots: Mutex::new(HashMap::new()),
            latencies: Mutex::new(VecDeque::new()),
            counters: Counters::default(),
        }
    }

    pub fn metrics(&self) -> LspMetrics {
        let mut samples: Vec<u64> = self
            .latencies
            .lock()
            .map(|guard| guard.iter().copied().collect())
            .unwrap_or_default();
        samples.sort_unstable();
        LspMetrics {
            lsp_warm_servers: self.counters.warm.load(Ordering::Relaxed),
            lsp_diag_latency_p50_ms: percentile(&samples, 50),
            lsp_diag_latency_p95_ms: percentile(&samples, 95),
            lsp_diag_timeout_fallback_count: self.counters.timeout_fallback.load(Ordering::Relaxed),
            edit_immediate_error_caught_count: self
                .counters
                .immediate_errors
                .load(Ordering::Relaxed),
            full_build_checks_saved: self.counters.builds_saved.load(Ordering::Relaxed),
        }
    }

    fn record_latency(&self, ms: u64) {
        if let Ok(mut guard) = self.latencies.lock() {
            if guard.len() >= LATENCY_SAMPLES {
                guard.pop_front();
            }
            guard.push_back(ms);
        }
    }

    fn warm_count(&self) -> u64 {
        self.slots
            .lock()
            .map(|slots| slots.values().filter(|slot| slot.client.is_some()).count() as u64)
            .unwrap_or(0)
    }

    fn refresh_warm(&self) {
        self.counters
            .warm
            .store(self.warm_count(), Ordering::Relaxed);
    }

    /// 同步预热一个工作区（daemon 启动 / 打开项目时调用；失败只是没预热，不报错）。
    pub fn warm_up(&self, workspace: &Path, budget: Duration) -> Result<(), String> {
        let Some(language) = detect_workspace_language(workspace) else {
            return Err("unsupported-workspace".into());
        };
        self.warm_up_for(language, workspace, budget)
    }

    /// 显式指定语言预热（测试 / 宿主已知项目类型时用，跳过 `Cargo.toml` 探测）。
    pub fn warm_up_for(
        &self,
        language: LspLanguage,
        workspace: &Path,
        budget: Duration,
    ) -> Result<(), String> {
        let mut slots = self
            .slots
            .lock()
            .map_err(|_| "lsp pool poisoned".to_string())?;
        evict_if_needed(&mut slots, workspace);
        let deadline = Instant::now() + budget;
        let factory = &self.factory;
        let slot = slots
            .entry(workspace_key(workspace))
            .or_insert_with(Slot::new);
        if slot.unavailable.is_some() {
            return Err(slot.unavailable.clone().unwrap_or_default());
        }
        if slot.client.is_none() {
            let transport = factory(language, workspace).map_err(|error| {
                slot.unavailable = Some(error.clone());
                error
            })?;
            slot.client = Some(Client::new(transport));
        }
        let initialized = {
            let client = slot.client.as_mut().ok_or("no-client")?;
            client.initialize(workspace, deadline)
        };
        initialized.map_err(|error| {
            slot.client = None;
            slot.unavailable = Some(error.clone());
            error
        })?;
        slot.last_used = Instant::now();
        drop(slots);
        self.refresh_warm();
        Ok(())
    }

    /// 编辑落盘后的增量诊断（默认 500 ms 预算）。**永不 panic、永不返回硬错误**。
    pub fn live_diagnostics(
        &self,
        workspace: &Path,
        file: &Path,
        text: &str,
        near_lines: Option<(u32, u32)>,
    ) -> LiveDiagnostics {
        self.live_diagnostics_budget(workspace, file, text, near_lines, LIVE_DIAG_BUDGET_MS)
    }

    pub fn live_diagnostics_budget(
        &self,
        workspace: &Path,
        file: &Path,
        text: &str,
        near_lines: Option<(u32, u32)>,
        budget_ms: u64,
    ) -> LiveDiagnostics {
        let started = Instant::now();
        let deadline = started + Duration::from_millis(budget_ms.max(1));
        let Some(language) = LspLanguage::from_path(file) else {
            return LiveDiagnostics::skipped("unsupported-extension", started);
        };
        let Ok(mut slots) = self.slots.try_lock() else {
            self.counters
                .timeout_fallback
                .fetch_add(1, Ordering::Relaxed);
            return LiveDiagnostics::timed_out("pool-busy", started);
        };
        evict_if_needed(&mut slots, workspace);
        let key = workspace_key(workspace);
        let factory = &self.factory;
        let slot = slots.entry(key).or_insert_with(Slot::new);
        // 空闲休眠：进程释放，下一次调用再懒启动。
        if slot.client.is_some() && slot.last_used.elapsed() > IDLE_SLEEP {
            slot.client = None;
        }
        if let Some(retry) = slot.next_retry {
            if Instant::now() < retry {
                return LiveDiagnostics::skipped("backoff", started);
            }
        }
        if let Some(reason) = &slot.unavailable {
            return LiveDiagnostics::skipped(reason.clone(), started);
        }
        if slot.client.is_none() {
            match factory(language, workspace) {
                Ok(transport) => {
                    slot.client = Some(Client::new(transport));
                    slot.restarts = 0;
                }
                Err(error) => {
                    slot.unavailable = Some(error.clone());
                    drop(slots);
                    self.refresh_warm();
                    return LiveDiagnostics::skipped(error, started);
                }
            }
        }
        let (_uri, diagnostics) = {
            let client = match slot.client.as_mut() {
                Some(client) => client,
                None => return LiveDiagnostics::skipped("no-client", started),
            };
            if let Err(error) = client.initialize(workspace, deadline) {
                slot.client = None;
                slot.restarts = slot.restarts.saturating_add(1);
                slot.next_retry = Some(Instant::now() + backoff(slot.restarts));
                drop(slots);
                self.refresh_warm();
                return if error == "initialized-timeout" {
                    self.counters
                        .timeout_fallback
                        .fetch_add(1, Ordering::Relaxed);
                    LiveDiagnostics::timed_out(error, started)
                } else {
                    LiveDiagnostics::skipped(error, started)
                };
            }
            if let Err(error) = client.sync_file(file, text) {
                slot.client = None;
                slot.restarts = slot.restarts.saturating_add(1);
                slot.next_retry = Some(Instant::now() + backoff(slot.restarts));
                drop(slots);
                self.refresh_warm();
                return LiveDiagnostics::skipped(error, started);
            }
            let uri = to_file_uri(file);
            match client.wait_diagnostics(&uri, deadline) {
                Ok(raw) => (uri, raw),
                Err(error) => {
                    let timed_out = error == "timeout";
                    if timed_out {
                        // 超时不杀已握手的连接：下一次 didChange 还能接着用；
                        // 但初始化阶段的超时已在上面处理（连接直接丢弃）。
                        self.counters
                            .timeout_fallback
                            .fetch_add(1, Ordering::Relaxed);
                    } else {
                        slot.client = None;
                        slot.restarts = slot.restarts.saturating_add(1);
                        slot.next_retry = Some(Instant::now() + backoff(slot.restarts));
                    }
                    drop(slots);
                    self.refresh_warm();
                    return LiveDiagnostics::timed_out(error, started);
                }
            }
        };
        // —— 过滤：只保留本次新增 or 修改行附近的 Error / Warning ——
        let near = near_lines.map(|(start, end)| {
            let lo = start.saturating_sub(2);
            let hi = end.saturating_add(2);
            (lo, hi)
        });
        let current: HashSet<DiagKey> = diagnostics.iter().map(diag_key).collect();
        let previous = slot.seen.get(file);
        let mut picked: Vec<LiveDiagnostic> = Vec::new();
        let total = diagnostics.len();
        for raw in &diagnostics {
            let key = diag_key(raw);
            if key.severity != 1 && key.severity != 2 {
                continue; // 只要 Error / Warning
            }
            let is_new = previous.is_none_or(|seen| !seen.contains(&key));
            let line = key.line.saturating_add(1);
            let near_edit = near
                .map(|(lo, hi)| line >= lo as u64 && line <= hi as u64)
                .unwrap_or(false);
            if !is_new && !near_edit {
                continue;
            }
            picked.push(LiveDiagnostic {
                line,
                column: key.column + 1,
                severity: severity_name(key.severity),
                message: truncate_chars(&key.message, MAX_MESSAGE_CHARS),
            });
        }
        picked.sort_by_key(|diag| (diag.line, diag.column));
        picked.truncate(MAX_DIAGNOSTICS);
        slot.seen.insert(file.to_path_buf(), current);
        slot.last_used = Instant::now();
        drop(slots);
        self.refresh_warm();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        self.record_latency(elapsed_ms);
        let errors = picked
            .iter()
            .filter(|diag| diag.severity == "error")
            .count();
        if errors > 0 {
            self.counters
                .immediate_errors
                .fetch_add(errors as u64, Ordering::Relaxed);
            // 一条精准报错让模型就地修，省掉一次 `cargo check` / `tsc --noEmit`。
            self.counters.builds_saved.fetch_add(1, Ordering::Relaxed);
        }
        LiveDiagnostics {
            block: if picked.is_empty() {
                None
            } else {
                Some(render_block(&picked))
            },
            errors,
            warnings: picked.len().saturating_sub(errors),
            total,
            latency_ms: elapsed_ms,
            timed_out: false,
            reason: "ok".into(),
        }
    }

    /// `LspDefinition`：跳到定义（返回紧凑 `file:line:col` 列表）。
    pub fn definition(
        &self,
        workspace: &Path,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<String, String> {
        self.location_request("textDocument/definition", workspace, file, line, character)
    }

    /// `LspReferences`：查引用。
    pub fn references(
        &self,
        workspace: &Path,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<String, String> {
        self.location_request("textDocument/references", workspace, file, line, character)
    }

    fn location_request(
        &self,
        method: &str,
        workspace: &Path,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<String, String> {
        let language = LspLanguage::from_path(file).ok_or("unsupported-extension")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut slots = self
            .slots
            .lock()
            .map_err(|_| "lsp pool poisoned".to_string())?;
        let key = workspace_key(workspace);
        let slot = slots.entry(key).or_insert_with(Slot::new);
        if slot.unavailable.is_some() {
            return Err(slot.unavailable.clone().unwrap_or_default());
        }
        if slot.client.is_none() {
            let transport = (self.factory)(language, workspace)?;
            slot.client = Some(Client::new(transport));
        }
        let open = {
            let client = slot.client.as_mut().ok_or("no-client")?;
            client.initialize(workspace, deadline)?;
            // 位置查询之前确保文件已 open（内容由磁盘读；这里只发 didOpen，不发 didChange）。
            if !client.open_files.contains(file) {
                match std::fs::read_to_string(file) {
                    Ok(text) => Some(client.sync_file(file, &text)),
                    Err(error) => return Err(format!("read-failed: {error}")),
                }
            } else {
                None
            }
        };
        if let Some(Err(error)) = open {
            return Err(error);
        }
        let client = slot.client.as_mut().ok_or("no-client")?;
        let mut params = json!({
            "textDocument": { "uri": to_file_uri(file) },
            "position": { "line": line.saturating_sub(1), "character": character }
        });
        if method == "textDocument/references" {
            params["context"] = json!({ "includeDeclaration": true });
        }
        let result = client.request(method, params, deadline)?;
        slot.last_used = Instant::now();
        drop(slots);
        self.refresh_warm();
        Ok(render_locations(&result))
    }
}

impl Default for WarmLspPool {
    fn default() -> Self {
        Self::new()
    }
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((sorted.len() - 1) * pct) / 100;
    sorted[rank.min(sorted.len() - 1)]
}

fn backoff(restarts: u32) -> Duration {
    let base = Duration::from_millis(200);
    let doubled = base.saturating_mul(1u32 << restarts.min(7));
    doubled.min(RESTART_BACKOFF_MAX)
}

fn workspace_key(workspace: &Path) -> PathBuf {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
}

fn evict_if_needed(slots: &mut HashMap<PathBuf, Slot>, keep: &Path) {
    if slots.len() < MAX_WARM_SERVERS || slots.contains_key(&workspace_key(keep)) {
        return;
    }
    let victim = slots
        .iter()
        .filter(|(key, _)| key.as_path() != keep)
        .min_by_key(|(_, slot)| slot.last_used)
        .map(|(key, _)| key.clone());
    if let Some(victim) = victim {
        slots.remove(&victim);
    }
}

/// 按工作区里最常见的源文件猜语言（用于预热；猜不到就不预热）。
pub fn detect_workspace_language(workspace: &Path) -> Option<LspLanguage> {
    if workspace.join("Cargo.toml").is_file() {
        return Some(LspLanguage::Rust);
    }
    if workspace.join("package.json").is_file() || workspace.join("tsconfig.json").is_file() {
        return Some(LspLanguage::TypeScript);
    }
    None
}

fn render_block(diags: &[LiveDiagnostic]) -> String {
    let mut out = String::from("<live_diagnostics>\n");
    for diag in diags {
        out.push_str(&diag.render());
        out.push('\n');
    }
    out.push_str("</live_diagnostics>");
    out
}

fn render_locations(result: &Value) -> String {
    let mut items: Vec<Value> = Vec::new();
    match result {
        Value::Array(values) => {
            for value in values {
                // `Location` 或 `LocationLink`（targetUri / targetSelectionRange）。
                if value.get("uri").is_some() {
                    items.push(value.clone());
                } else if let Some(uri) = value.get("targetUri") {
                    let range = value
                        .get("targetSelectionRange")
                        .cloned()
                        .unwrap_or(Value::Null);
                    items.push(json!({ "uri": uri, "range": range }));
                }
            }
        }
        Value::Object(_) if result.get("uri").is_some() => items.push(result.clone()),
        _ => {}
    }
    if items.is_empty() {
        return "No result: the language server returned no location.".into();
    }
    let mut out = format!("{} location(s):\n", items.len());
    for item in items {
        let uri = item.get("uri").and_then(Value::as_str).unwrap_or("");
        let path = uri
            .strip_prefix("file:///")
            .or_else(|| uri.strip_prefix("file://"))
            .unwrap_or(uri)
            .replace("%20", " ");
        let line = item
            .pointer("/range/start/line")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let column = item
            .pointer("/range/start/character")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        out.push_str(&format!("- {path}:{line}:{column}\n"));
    }
    out
}

/// 一次增量诊断的结果。`block=None` 表示没有需要回灌的新 Error / Warning。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveDiagnostics {
    pub block: Option<String>,
    pub errors: usize,
    pub warnings: usize,
    pub total: usize,
    pub latency_ms: u64,
    pub timed_out: bool,
    pub reason: String,
}

impl LiveDiagnostics {
    fn skipped(reason: impl Into<String>, started: Instant) -> Self {
        Self {
            block: None,
            errors: 0,
            warnings: 0,
            total: 0,
            latency_ms: started.elapsed().as_millis() as u64,
            timed_out: false,
            reason: reason.into(),
        }
    }

    fn timed_out(reason: impl Into<String>, started: Instant) -> Self {
        Self {
            block: None,
            errors: 0,
            warnings: 0,
            total: 0,
            latency_ms: started.elapsed().as_millis() as u64,
            timed_out: true,
            reason: reason.into(),
        }
    }
}

// ── 全局单例（daemon 路由读它）────────────────────────────────────

static GLOBAL_POOL: OnceLock<WarmLspPool> = OnceLock::new();

/// 进程级共享池：daemon 的所有工作区共用一份（按 workspace 分槽）。
pub fn global() -> &'static WarmLspPool {
    GLOBAL_POOL.get_or_init(WarmLspPool::new)
}

/// `GET /api/core/lsp/metrics` 的唯一数据源。
pub fn metrics() -> LspMetrics {
    global().metrics()
}

/// 后台预热（不阻塞调用方）。
pub fn warm_in_background(workspace: PathBuf) {
    std::thread::spawn(move || {
        let _ = global().warm_up(&workspace, Duration::from_secs(20));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Arc;

    /// 脚本化对端：按收到的方法回包。`publish` 决定本次编辑的诊断。
    struct MockTransport {
        inbox: VecDeque<Value>,
        sent: Vec<Value>,
        publish: Arc<Mutex<Vec<Value>>>,
        delay_ms: u64,
        silent_diagnostics: bool,
        initialize_responds: bool,
    }

    impl MockTransport {
        fn new(publish: Arc<Mutex<Vec<Value>>>, delay_ms: u64) -> Self {
            Self {
                inbox: VecDeque::new(),
                sent: Vec::new(),
                publish,
                delay_ms,
                silent_diagnostics: false,
                initialize_responds: true,
            }
        }
        fn silent(mut self) -> Self {
            self.silent_diagnostics = true;
            self
        }
        fn no_initialize(mut self) -> Self {
            self.initialize_responds = false;
            self
        }
    }

    impl LspTransport for MockTransport {
        fn send(&mut self, msg: &Value) -> Result<(), String> {
            self.sent.push(msg.clone());
            let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
            if method == "initialize" {
                if self.initialize_responds {
                    let id = msg.get("id").cloned().unwrap_or(Value::Null);
                    self.inbox.push_back(json!({
                        "jsonrpc": "2.0", "id": id, "result": { "capabilities": {} }
                    }));
                }
            } else if method == "textDocument/didOpen" || method == "textDocument/didChange" {
                let uri = msg
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !self.silent_diagnostics {
                    if self.delay_ms > 0 {
                        std::thread::sleep(Duration::from_millis(self.delay_ms));
                    }
                    let diagnostics = self
                        .publish
                        .lock()
                        .map(|guard| guard.clone())
                        .unwrap_or_default();
                    self.inbox.push_back(json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/publishDiagnostics",
                        "params": { "uri": uri, "diagnostics": diagnostics }
                    }));
                }
            } else if method == "textDocument/definition" || method == "textDocument/references" {
                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                self.inbox.push_back(json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": [{ "uri": "file:///D:/w/lib.rs",
                                 "range": { "start": { "line": 4, "character": 2 } } }]
                }));
            }
            Ok(())
        }
        fn recv(&mut self, timeout: Duration) -> Recv {
            if self.delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.delay_ms));
            }
            match self.inbox.pop_front() {
                Some(msg) => Recv::Msg(msg),
                None => {
                    if timeout.is_zero() {
                        Recv::Timeout
                    } else {
                        Recv::Timeout
                    }
                }
            }
        }
    }

    fn diagnostic(line: u64, severity: u64, message: &str) -> Value {
        json!({
            "range": { "start": { "line": line, "character": 3 } },
            "severity": severity,
            "message": message
        })
    }

    fn pool_with(diagnostics: Vec<Value>, delay_ms: u64) -> (WarmLspPool, Arc<Mutex<Vec<Value>>>) {
        let state = Arc::new(Mutex::new(diagnostics));
        let shared = state.clone();
        let pool = WarmLspPool::with_factory(Box::new(move |_language, _workspace| {
            Ok(Box::new(MockTransport::new(shared.clone(), delay_ms)) as Box<dyn LspTransport>)
        }));
        (pool, state)
    }

    #[test]
    fn discovery_is_fail_open_when_no_server_is_on_path() {
        assert!(find_on_path("definitely-not-a-real-lsp-binary-lunac").is_none());
        // 工厂回 `no-server`：结果必须是 0 错误、0 阻塞、可安全忽略。
        let pool = WarmLspPool::with_factory(Box::new(|_language, _workspace| {
            Err("no-server".to_string())
        }));
        let result = pool.live_diagnostics(
            Path::new("D:/w"),
            Path::new("D:/w/lib.rs"),
            "fn main() {}",
            None,
        );
        assert_eq!(result.reason, "no-server");
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.block.is_none());
        assert!(!result.timed_out);
        assert!(result.latency_ms < LIVE_DIAG_BUDGET_MS);
    }

    #[test]
    fn warm_pool_p95_stays_under_500ms_and_filters_to_near_edit_or_new() {
        let (pool, state) = pool_with(
            vec![
                diagnostic(1, 1, "old error"),
                diagnostic(80, 1, "far away old error"),
            ],
            2,
        );
        let workspace = Path::new("D:/w");
        let file = Path::new("D:/w/lib.rs");
        // 冷启动（模拟 daemon 启动预热）。
        pool.warm_up_for(LspLanguage::Rust, workspace, Duration::from_secs(2))
            .expect("warm");
        let first = pool.live_diagnostics(workspace, file, "fn main() {}", None);
        assert_eq!(first.errors, 2, "首轮应拿到已有报错");
        assert!(first.block.unwrap().contains("<live_diagnostics>"));

        // 第二次编辑：旧报错 + 修改行附近的新报错 + 远处的旧报错。
        *state.lock().unwrap() = vec![
            diagnostic(1, 1, "old error"),
            diagnostic(5, 1, "new error near edit"),
            diagnostic(80, 1, "far away old error"),
            diagnostic(6, 2, "new warning near edit"),
        ];
        let mut samples = Vec::new();
        for _ in 0..20 {
            let result =
                pool.live_diagnostics(workspace, file, "fn main() { broken }", Some((6, 6)));
            assert!(
                result.latency_ms < LIVE_DIAG_BUDGET_MS,
                "{}",
                result.latency_ms
            );
            let block = result.block.expect("应有新诊断");
            assert!(block.contains("new error near edit"), "{block}");
            assert!(block.contains("new warning near edit"), "{block}");
            assert!(!block.contains("old error"), "历史噪音必须被过滤：{block}");
            assert!(!block.contains("far away old error"), "{block}");
            samples.push(result.latency_ms);
        }
        samples.sort_unstable();
        let p95 = percentile(&samples, 95);
        assert!(p95 < LIVE_DIAG_BUDGET_MS, "P95={p95}ms");
        let metrics = pool.metrics();
        assert_eq!(metrics.lsp_warm_servers, 1);
        assert!(metrics.lsp_diag_latency_p95_ms < LIVE_DIAG_BUDGET_MS);
        assert!(metrics.edit_immediate_error_caught_count >= 20);
        assert!(metrics.full_build_checks_saved >= 20);
        assert_eq!(metrics.lsp_diag_timeout_fallback_count, 0);
        println!(
            "M11-LSP warm={} p50={}ms p95={}ms immediate_errors={} builds_saved={}",
            metrics.lsp_warm_servers,
            metrics.lsp_diag_latency_p50_ms,
            metrics.lsp_diag_latency_p95_ms,
            metrics.edit_immediate_error_caught_count,
            metrics.full_build_checks_saved
        );
    }

    #[test]
    fn timeout_falls_back_non_blocking_and_counts_the_fallback() {
        let shared = Arc::new(Mutex::new(Vec::new()));
        let pool = WarmLspPool::with_factory(Box::new(move |_language, _workspace| {
            Ok(Box::new(MockTransport::new(shared.clone(), 0).silent()) as Box<dyn LspTransport>)
        }));
        let workspace = Path::new("D:/w");
        pool.warm_up_for(LspLanguage::Rust, workspace, Duration::from_secs(2))
            .expect("warm");
        let started = Instant::now();
        let result = pool.live_diagnostics_budget(
            workspace,
            Path::new("D:/w/lib.rs"),
            "fn main() {}",
            None,
            50,
        );
        let elapsed = started.elapsed();
        assert!(result.timed_out, "must report a non-blocking fallback");
        assert_eq!(result.reason, "timeout");
        assert!(result.block.is_none());
        assert!(
            elapsed < Duration::from_millis(500),
            "timeout fallback must stay well under 500ms, got {elapsed:?}"
        );
        assert_eq!(pool.metrics().lsp_diag_timeout_fallback_count, 1);
    }

    #[test]
    fn initialize_timeout_is_non_blocking_and_not_fatal() {
        let shared = Arc::new(Mutex::new(Vec::new()));
        let pool = WarmLspPool::with_factory(Box::new(move |_language, _workspace| {
            Ok(
                Box::new(MockTransport::new(shared.clone(), 0).no_initialize())
                    as Box<dyn LspTransport>,
            )
        }));
        let started = Instant::now();
        let result = pool.live_diagnostics_budget(
            Path::new("D:/w"),
            Path::new("D:/w/lib.rs"),
            "fn main() {}",
            None,
            40,
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(result.errors, 0);
        assert!(result.timed_out);
        assert!(result.block.is_none());
    }

    #[test]
    fn unknown_language_is_skipped_not_an_error() {
        let pool = WarmLspPool::with_factory(Box::new(|_language, _workspace| {
            panic!("must not spawn for an unsupported extension")
        }));
        let result = pool.live_diagnostics_budget(
            Path::new("D:/w"),
            Path::new("D:/w/notes.txt"),
            "hello",
            None,
            50,
        );
        assert_eq!(result.reason, "unsupported-extension");
        assert_eq!(result.errors, 0);
    }

    #[test]
    fn definition_and_references_return_compact_locations() {
        let (pool, _state) = pool_with(Vec::new(), 0);
        let workspace = Path::new("D:/w");
        // 位置查询会读文件；先在临时目录造一个。
        let dir = std::env::temp_dir().join(format!("lunac-lsp-pool-def-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file_path = dir.join("lib.rs");
        std::fs::write(&file_path, "fn main() {}").unwrap();
        let out = pool
            .definition(workspace, &file_path, 2, 3)
            .expect("definition");
        assert!(out.contains("lib.rs:5:3"), "{out}");
        let out = pool
            .references(workspace, &file_path, 2, 3)
            .expect("references");
        assert!(out.contains("location(s)"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metrics_default_to_zero_for_a_fresh_pool() {
        let pool =
            WarmLspPool::with_factory(Box::new(|_language, _workspace| Err("no-server".into())));
        assert_eq!(pool.metrics(), LspMetrics::default());
    }

    #[test]
    fn workspace_language_detection_uses_manifest_files() {
        let dir = std::env::temp_dir().join(format!("lunac-lsp-pool-lang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(detect_workspace_language(&dir), None);
        std::fs::write(dir.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(detect_workspace_language(&dir), Some(LspLanguage::Rust));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
