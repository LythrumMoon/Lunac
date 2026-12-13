//! 预览区终端：跨平台真 PTY + 零乱码 + 低延迟推送（Wave 3 `P-TERM-1`）。
//!
//! 口径（用户 2026-12-13：Wave 3 重设计）：
//!   · **跨平台真 PTY**：Windows 走 `portable-pty` 的 ConPTY（同目录若有随包的
//!     `conpty.dll` / `OpenConsole.exe`，`portable-pty` 会优先加载它，绕开
//!     Win11 26100/26200 的系统 ConPTY 哑巴坑）；Linux / macOS 走原生 `openpty`，
//!     支持 `bash` / `zsh` / `sh` / `pwsh`。**不再有 300ms 永久静音锁**：PTY 起来后
//!     就一直是 PTY，绝不因为首屏慢而被永久判死。
//!   · **编码零乱码**：`cmd` 启动即 `chcp 65001`；PowerShell 把
//!     `InputEncoding` / `OutputEncoding` / `$OutputEncoding` 全部设成 UTF-8。
//!     输出层是「UTF-8 优先 + GBK 智能回退」的增量解码器，跨 chunk 的半个汉字会被
//!     留到下一轮，不会出现 `U+FFFD` 方块。
//!   · **低延迟推送**：读者线程解码后同时写入 64 KB 环形历史与订阅通道；daemon 的
//!     `/ws/terminal/:id` 直接阻塞等通道（不再 50ms 轮询），重连时先回放历史。
//!   · **极端管道兜底**：PTY 起不来时退到 stdin/stdout 管道，内置轻量行编辑器
//!     （处理 `\x7f` / `\x08` 退格、本地回显避免双倍回声）。
//!
//! 窗口尺寸 / 会话生命周期 / JSON 契约与旧接口保持逐字节兼容：
//! `list_sessions_json` / `start_json` / `write_json` / `resize_json` /
//! `read_session_json` / `stop_session_json` / `shutdown`。

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};

/// 环形历史上限：64 KB。WebSocket 重连时整段回放，前端因此不会丢上下文。
const HISTORY_BYTES: usize = 64 * 1024;
/// 单条 PTY 的「首屏监听窗口」：只在这条会话上判断「建成功但一个字都不输出」，
/// **不是**进程级永久锁（见 `conpty_is_silent`）。慢机器可调
/// `LUNAC_TERMINAL_PROBE_MS`（200–5000ms），默认 1500ms。
const CONPTY_SILENT_PROBE_MS: u64 = 1500;
/// 兼容旧 `read_session_json` 轮询接口的待取输出上限。
const MAX_PENDING_BYTES: usize = 256 * 1024;
/// 默认会话号（旧接口全部落到它上面）。
const DEFAULT_SESSION_ID: &str = "default";
/// 同时最多保留多少个终端会话。
const MAX_SESSIONS: usize = 8;

/// PTY 还是管道（界面据此显示能力边界）。
#[cfg(windows)]
const PTY_MODE: &str = "conpty";
#[cfg(not(windows))]
const PTY_MODE: &str = "pty";

// ── 增量编码解码（UTF-8 优先 + GBK 智能回退）──────────────────────────
//
// 逐 chunk 解码，半截多字节序列留在 `pending` 里等下一轮。UTF-8 一旦出现
// 「非半截」的非法序列，就认为这条流是 GBK 并锁存到会话结束；GBK 的尾字节
// （0x81..=0xFE 的引导字节单独到达）同样留到下一轮。
#[derive(Default)]
struct OutputDecoder {
    pending: Vec<u8>,
    gbk: bool,
}

impl OutputDecoder {
    fn push(&mut self, chunk: &[u8]) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(chunk);
        if self.gbk {
            return decode_gbk(&mut data, &mut self.pending);
        }
        match std::str::from_utf8(&data) {
            Ok(text) => text.to_string(),
            Err(error) => {
                let valid = error.valid_up_to();
                // 半截 UTF-8：长度必然 < 4，留到下一轮。
                if error.error_len().is_none() && data.len() - valid < 4 {
                    self.pending = data[valid..].to_vec();
                    return String::from_utf8_lossy(&data[..valid]).into_owned();
                }
                // 出现非法 UTF-8 字节：先整段按 GBK 试一次。GBK 文本（例如
                // D6 D0 CE C4 = 中文）在 UTF-8 看来一定非法，但整段 GBK 解码
                // 无错；只有「真 UTF-8 前缀 + 后面混入 GBK」才会走进拆分路径。
                let (full, had_errors) = decode_gbk_checked(&data);
                if !had_errors {
                    self.gbk = true;
                    self.pending.clear();
                    return full;
                }
                let mut rest = data[valid..].to_vec();
                self.gbk = true;
                let mut out = String::from_utf8_lossy(&data[..valid]).into_owned();
                out.push_str(&decode_gbk(&mut rest, &mut self.pending));
                out
            }
        }
    }
}

/// GBK 是「1 字节 ASCII + 2 字节汉字」：从前往后配对，只有**队尾落单的引导
/// 字节**才算半截。不能只看最后一个字节是否 >= 0x81 —— 汉字尾字节也在这个
/// 区间，会把完整汉字误判成半截。
fn gbk_incomplete_tail(data: &[u8]) -> usize {
    let mut index = 0;
    while index < data.len() {
        let byte = data[index];
        if (0x81..=0xFE).contains(&byte) {
            if index + 1 < data.len() {
                index += 2;
            } else {
                return 1;
            }
        } else {
            index += 1;
        }
    }
    0
}

/// 整段 GBK 试解码，并报告是否有非法序列（用于「真 UTF-8 前缀 + GBK」混合判断）。
fn decode_gbk_checked(data: &[u8]) -> (String, bool) {
    let (text, _encoding, had_errors) = encoding_rs::GBK.decode(data);
    (text.into_owned(), had_errors)
}

/// 解码一段 GBK，末尾单独的引导字节保留到下一次。
fn decode_gbk(data: &mut Vec<u8>, pending: &mut Vec<u8>) -> String {
    let keep = gbk_incomplete_tail(data);
    if keep > 0 {
        let tail = data.split_off(data.len() - keep);
        pending.clear();
        pending.extend_from_slice(&tail);
    } else {
        pending.clear();
    }
    decode_gbk_checked(data).0
}

// ── 轻量行编辑器（仅管道兜底）────────────────────────────────────────
//
// 管道模式下 shell 没有控制台行编辑：`\x7f` 只会被当成普通字节吞掉。这里在
// 本地维护当前行，退格时回显 `\x08 \x08`，回车时补 `\r\n`。shell 本身用 `/Q`
// 启动（不回显输入），因此本地回显就是唯一一份，不会出现双倍回声。
#[derive(Default)]
struct LineEditor {
    line: String,
}

impl LineEditor {
    /// 返回 `(要写给 shell 的字节, 本地回显)`。
    ///
    /// 管道里的 shell 没有控制台行编辑（`cmd.exe` 读 pipe 时不会处理退格），
    /// 所以这里**在本地把整行编辑好**，回车时一次性把最终行写进去。这样
    /// `abc<Backspace>d<Enter>` 执行的是 `abd`，而不是一条带 `\x08` 的坏命令。
    fn process(&mut self, data: &str) -> (String, String) {
        let mut send = String::new();
        let mut echo = String::new();
        let mut last_cr = false;
        for ch in data.chars() {
            match ch {
                '\r' => {
                    send.push_str(&self.line);
                    send.push_str("\r\n");
                    // 回显已在每个可打印字符到达时逐字追加；这里只补换行，
                    // 不能再推一次整行（那会变成双倍回显）。
                    echo.push_str("\r\n");
                    self.line.clear();
                    last_cr = true;
                }
                '\n' => {
                    if last_cr {
                        last_cr = false;
                    } else {
                        send.push_str(&self.line);
                        send.push_str("\r\n");
                        echo.push_str("\r\n");
                        self.line.clear();
                    }
                }
                '\u{7f}' | '\u{8}' => {
                    if self.line.pop().is_some() {
                        echo.push_str("\u{8} \u{8}");
                    }
                    last_cr = false;
                }
                control if control.is_control() => {
                    // Ctrl+C 这类信号键立即直达；它会打断当前行。
                    send.push(control);
                    if control == '\u{3}' {
                        self.line.clear();
                    }
                    last_cr = false;
                }
                printable => {
                    self.line.push(printable);
                    echo.push(printable);
                    last_cr = false;
                }
            }
        }
        (send, echo)
    }
}

// ── 环形历史 + 订阅通道 ─────────────────────────────────────────────
#[derive(Default)]
struct History {
    bytes: VecDeque<u8>,
}

impl History {
    fn push_str(&mut self, text: &str) {
        self.bytes.extend(text.as_bytes());
        while self.bytes.len() > HISTORY_BYTES {
            self.bytes.pop_front();
        }
    }

    /// 回放快照。环形缓冲按字节截断，开头可能落在某个 UTF-8 汉字的续字节上；
    /// 跳过这些续字节再解码，避免重连回放的第一屏出现乱码。
    fn snapshot(&self) -> String {
        let bytes: Vec<u8> = self.bytes.iter().copied().collect();
        let start = bytes
            .iter()
            .position(|byte| (*byte & 0xC0) != 0x80)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}

#[derive(Default)]
struct OutputState {
    history: History,
    pending: VecDeque<String>,
    subscribers: Vec<Sender<String>>,
}

impl OutputState {
    fn publish(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.history.push_str(text);
        self.pending.push_back(text.to_string());
        let mut total: usize = self.pending.iter().map(String::len).sum();
        while total > MAX_PENDING_BYTES {
            let Some(front) = self.pending.pop_front() else {
                break;
            };
            total = total.saturating_sub(front.len());
        }
        self.subscribers.retain(|sender| sender.send(text.to_string()).is_ok());
    }
}

fn publish(output: &Arc<Mutex<OutputState>>, text: &str) {
    if text.is_empty() {
        return;
    }
    let mut state = output.lock().unwrap_or_else(|error| error.into_inner());
    state.publish(text);
}

/// 读者线程主体：一直读到 EOF，把解码文本推进历史 / 轮询缓冲 / 订阅通道。
fn read_loop(
    mut reader: Box<dyn Read + Send>,
    output: Arc<Mutex<OutputState>>,
    alive: Arc<AtomicBool>,
) {
    let mut decoder = OutputDecoder::default();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let text = decoder.push(&chunk[..read]);
                publish(&output, &text);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    alive.store(false, Ordering::SeqCst);
    // 清空订阅者会让所有 Receiver 立刻看到 Disconnected —— daemon 据此发 exit 帧。
    if let Ok(mut state) = output.lock() {
        state.subscribers.clear();
    }
}

// ── 会话后端 ───────────────────────────────────────────────────────
struct PtyBackend {
    master: Mutex<Box<dyn MasterPty>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
}

struct PipesBackend {
    stdin: Mutex<Option<std::process::ChildStdin>>,
    child: Mutex<std::process::Child>,
    editor: Mutex<LineEditor>,
}

#[derive(Clone)]
enum Backend {
    Pty(Arc<PtyBackend>),
    Pipes(Arc<PipesBackend>),
}

struct Term {
    backend: Backend,
    output: Arc<Mutex<OutputState>>,
    alive: Arc<AtomicBool>,
    readers: Vec<thread::JoinHandle<()>>,
    /// `conpty` / `pty` / `pipes`（界面据此显示能力边界）。
    mode: &'static str,
    /// `cmd` / `powershell` / `bash` / `zsh` / `sh` / `pwsh`。
    shell: &'static str,
    pid: u32,
    cwd: String,
}

/// 一次 WebSocket 订阅：历史快照 + 实时输出通道。
///
/// `history` 必须在 `receiver` 注册的**同一把锁**里取快照 —— 这样「快照」与
/// 「后来的实时帧」之间既没有空洞，也不会重复。
pub struct TerminalSubscription {
    pub id: String,
    pub history: String,
    pub receiver: Receiver<String>,
    pub alive: bool,
    pub mode: &'static str,
    pub pid: u32,
    pub cwd: String,
    pub shell: &'static str,
}

static TERMS: std::sync::OnceLock<Mutex<HashMap<String, Term>>> = std::sync::OnceLock::new();

fn terms() -> &'static Mutex<HashMap<String, Term>> {
    TERMS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn session_id_from(value: &Value) -> String {
    value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or(DEFAULT_SESSION_ID)
        .to_string()
}

fn normalize_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        DEFAULT_SESSION_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

fn error_json(message: &str) -> String {
    json!({ "ok": false, "error": message }).to_string()
}

// ── shell 解析 ─────────────────────────────────────────────────────

#[cfg(windows)]
fn program_files_path(relative: &str) -> Option<PathBuf> {
    let root = std::env::var("ProgramFiles").ok()?;
    let path = PathBuf::from(root).join(relative);
    path.is_file().then_some(path)
}

#[cfg(windows)]
fn system32_path(relative: &str) -> Option<PathBuf> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let path = PathBuf::from(root).join("System32").join(relative);
    path.is_file().then_some(path)
}

#[cfg(windows)]
fn powershell_path() -> Option<PathBuf> {
    program_files_path("PowerShell\\7\\pwsh.exe")
        .or_else(|| system32_path("WindowsPowerShell\\v1.0\\powershell.exe"))
}

/// shell 归一化。Windows 默认 `cmd`（原生体验）；显式 `powershell` / `pwsh`
/// 仍支持。机器上真没有 PowerShell 时如实落到 `cmd`。
#[cfg(windows)]
fn normalize_shell(value: Option<&str>) -> &'static str {
    match value.map(str::trim) {
        Some(raw) if raw.eq_ignore_ascii_case("powershell") => "powershell",
        Some(raw) if raw.eq_ignore_ascii_case("powershell.exe") => "powershell",
        Some(raw) if raw.eq_ignore_ascii_case("pwsh") => "powershell",
        Some(raw) if raw.eq_ignore_ascii_case("pwsh.exe") => "powershell",
        _ => "cmd",
    }
}

/// Unix：`bash` / `zsh` / `sh` / `pwsh`，缺省跟随 `$SHELL`，再不行 `sh`。
#[cfg(not(windows))]
fn normalize_shell(value: Option<&str>) -> &'static str {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("bash") => "bash",
        Some("zsh") => "zsh",
        Some("sh") => "sh",
        Some("pwsh") | Some("powershell") => "pwsh",
        _ => {
            let shell = std::env::var("SHELL").unwrap_or_default();
            let base = shell
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match base.as_str() {
                "bash" => "bash",
                "zsh" => "zsh",
                "pwsh" => "pwsh",
                _ => "sh",
            }
        }
    }
}

/// 启动命令。`pipes = true` 时 `cmd.exe` 带 `/Q` 关掉自身回显（由本地行编辑器
/// 负责回显，避免双倍回声）；真 PTY 模式保留原生回显与横幅。
#[cfg(windows)]
fn shell_spec(shell: &str, pipes: bool) -> Result<(String, Vec<String>), String> {
    if shell == "cmd" {
        let exe = system32_path("cmd.exe")
            .unwrap_or_else(|| PathBuf::from("C:\\Windows\\System32\\cmd.exe"));
        let mut args = Vec::new();
        if pipes {
            args.push("/Q".to_string());
        }
        args.push("/K".to_string());
        // Wave 3：cmd 必须在启动时切到 CP65001（UTF-8），否则中文输出是 GBK。
        args.push("chcp 65001>nul".to_string());
        return Ok((exe.to_string_lossy().into_owned(), args));
    }
    let exe = powershell_path().ok_or_else(|| "找不到 PowerShell".to_string())?;
    let encoding = "[Console]::InputEncoding=[Text.Encoding]::UTF8;\
                    [Console]::OutputEncoding=[Text.Encoding]::UTF8;\
                    $OutputEncoding=[Text.Encoding]::UTF8";
    Ok((
        exe.to_string_lossy().into_owned(),
        vec![
            "-NoLogo".to_string(),
            "-NoExit".to_string(),
            "-Command".to_string(),
            encoding.to_string(),
        ],
    ))
}

#[cfg(not(windows))]
fn shell_spec(shell: &str, _pipes: bool) -> Result<(String, Vec<String>), String> {
    let exe = match shell {
        "bash" => "bash",
        "zsh" => "zsh",
        "pwsh" => "pwsh",
        _ => "sh",
    };
    let mut args = Vec::new();
    if exe == "pwsh" {
        args.push("-NoLogo".to_string());
    }
    Ok((exe.to_string(), args))
}

// ── 启动 ───────────────────────────────────────────────────────────

fn default_cwd(exe_root: &Path) -> PathBuf {
    let (dir, _) = crate::sandbox::preview_root(exe_root);
    if dir.is_dir() {
        dir
    } else {
        crate::sandbox::prepare(exe_root).unwrap_or_else(|_| exe_root.to_path_buf())
    }
}

/// 起一个终端会话。
///
/// 入参可带 `id`（缺省 `default`）、`cwd`、`cols` / `rows`、`shell`。
/// 同号会话已在运行 ⇒ 先干净关掉再替换；会话数上限 8 个。
pub fn start_json(json_text: &str, exe_root: &Path) -> String {
    let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
    let id = session_id_from(&value);
    let mut shell = normalize_shell(value.get("shell").and_then(Value::as_str));
    #[cfg(windows)]
    if shell == "powershell" && powershell_path().is_none() {
        shell = "cmd";
    }
    let cols = value
        .get("cols")
        .and_then(Value::as_u64)
        .unwrap_or(120)
        .clamp(20, 400) as u16;
    let rows = value
        .get("rows")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(5, 200) as u16;

    let cwd = match value.get("cwd").and_then(Value::as_str).map(str::trim) {
        Some(raw) if !raw.is_empty() => {
            let requested = PathBuf::from(raw);
            if !requested.is_dir() {
                return json!({
                    "ok": false,
                    "id": id,
                    "pid": 0,
                    "cwd": raw,
                    "mode": "",
                    "shell": shell,
                    "error": "工作目录不存在",
                })
                .to_string();
            }
            requested
        }
        _ => default_cwd(exe_root),
    };
    let cwd_text = cwd.to_string_lossy().to_string();

    let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(old) = sessions.remove(&id) {
        close(old);
    }
    if sessions.len() >= MAX_SESSIONS {
        return json!({
            "ok": false,
            "id": id,
            "pid": 0,
            "cwd": cwd_text,
            "mode": "",
            "shell": shell,
            "error": format!("同时最多 {MAX_SESSIONS} 个终端会话"),
        })
        .to_string();
    }

    let force_pipes = std::env::var("LUNAC_TERMINAL_PIPES").ok().as_deref() == Some("1");
    let mut warning = String::new();
    let started = if force_pipes {
        start_pipes(&cwd, shell)
    } else {
        match start_pty(cols, rows, &cwd, shell) {
            Ok(term) => {
                if conpty_is_silent(&term) {
                    // 本机 ConPTY「建成功、进程活着、只回 VT 初始化序列」的坏档：
                    // 只替换这一条会话，不写任何进程级永久锁。
                    warning = "伪终端无任何输出，已改用管道模式".to_string();
                    close(term);
                    match start_pipes(&cwd, shell) {
                        Ok(term) => Ok(term),
                        Err(pipe_reason) => {
                            Err(format!("伪终端无输出；管道模式也不可用：{pipe_reason}"))
                        }
                    }
                } else {
                    Ok(term)
                }
            }
            Err(reason) => match start_pipes(&cwd, shell) {
                Ok(term) => {
                    warning = format!("{reason}，已改用管道模式");
                    Ok(term)
                }
                Err(pipe_reason) => Err(format!("{reason}；管道模式也不可用：{pipe_reason}")),
            },
        }
    };

    match started {
        Ok(term) => {
            // 先等首屏（横幅 / 提示符）落地再回 `ok`：这样 WebSocket 一订阅
            // 就能拿到历史快照，用户的第一条命令不会和提示符抢先后顺序
            // （管道模式下否则会出现「结果粘在提示符后面」的假象）。
            wait_for_first_output(&term, 800);
            let mode = term.mode;
            let pid = term.pid;
            sessions.insert(id.clone(), term);
            json!({
                "ok": true,
                "id": id,
                "pid": pid,
                "cwd": cwd_text,
                "mode": mode,
                "shell": shell,
                "reused": false,
                "warning": warning,
                "error": "",
            })
            .to_string()
        }
        Err(reason) => json!({
            "ok": false,
            "id": id,
            "pid": 0,
            "cwd": cwd_text,
            "mode": "",
            "shell": shell,
            "error": reason,
        })
        .to_string(),
    }
}

fn start_pty(cols: u16, rows: u16, cwd: &Path, shell: &'static str) -> Result<Term, String> {
    let (program, args) = shell_spec(shell, false)?;
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| format!("系统不支持伪终端：{error}"))?;

    let mut command = CommandBuilder::new(&program);
    for arg in &args {
        command.arg(arg);
    }
    command.cwd(cwd);
    command.env("TERM", "xterm-256color");
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| format!("启动 shell 失败：{error}"))?;
    let pid = child.process_id().unwrap_or(0);
    // slave 只用于 spawn，父进程不再持有；drop 它会关闭我们不需要的那一端。
    drop(pair.slave);
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| format!("读取终端输出失败：{error}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|error| format!("写入终端失败：{error}"))?;

    Ok(build_term(
        Backend::Pty(Arc::new(PtyBackend {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
        })),
        vec![reader],
        pid,
        cwd,
        PTY_MODE,
        shell,
    ))
}

fn start_pipes(cwd: &Path, shell: &'static str) -> Result<Term, String> {
    let (program, args) = shell_spec(shell, true)?;
    let mut command = std::process::Command::new(&program);
    command
        .args(&args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("TERM", "xterm-256color");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动 shell 失败：{error}"))?;
    let pid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法接管 shell 输入".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法接管 shell 输出".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "无法接管 shell 错误输出".to_string())?;

    Ok(build_term(
        Backend::Pipes(Arc::new(PipesBackend {
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(child),
            editor: Mutex::new(LineEditor::default()),
        })),
        vec![
            Box::new(stdout) as Box<dyn Read + Send>,
            Box::new(stderr) as Box<dyn Read + Send>,
        ],
        pid,
        cwd,
        "pipes",
        shell,
    ))
}

fn build_term(
    backend: Backend,
    sources: Vec<Box<dyn Read + Send>>,
    pid: u32,
    cwd: &Path,
    mode: &'static str,
    shell: &'static str,
) -> Term {
    let output = Arc::new(Mutex::new(OutputState::default()));
    let alive = Arc::new(AtomicBool::new(true));
    let readers = sources
        .into_iter()
        .map(|reader| {
            let output = Arc::clone(&output);
            let alive = Arc::clone(&alive);
            thread::spawn(move || read_loop(reader, output, alive))
        })
        .collect();
    Term {
        backend,
        output,
        alive,
        readers,
        mode,
        shell,
        pid,
        cwd: cwd.to_string_lossy().to_string(),
    }
}

/// 统计「去掉 ANSI 转义后」还有多少可打印字节。
fn printable_bytes(bytes: &[u8]) -> usize {
    let mut index = 0;
    let mut seen = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == 0x1b {
            index += 1;
            match bytes.get(index).copied() {
                Some(b'[') => {
                    index += 1;
                    while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                        index += 1;
                    }
                    index += 1;
                }
                Some(b']') => {
                    index += 1;
                    while index < bytes.len() && bytes[index] != 0x07 {
                        index += 1;
                    }
                    index += 1;
                }
                Some(b'\\') => index += 1,
                _ => {}
            }
            continue;
        }
        if (0x20..=0x7e).contains(&byte) || byte >= 0x80 {
            seen += 1;
        }
        index += 1;
    }
    seen
}

fn conpty_probe_ms() -> u64 {
    std::env::var("LUNAC_TERMINAL_PROBE_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .map(|value| value.clamp(200, 5_000))
        .unwrap_or(CONPTY_SILENT_PROBE_MS)
}

/// 只对**这一条**新会话做首屏监听：窗口期内只有 VT 初始化序列（例如
/// `\x1b[6n`）、没有任何可打印输出，就认为这条 PTY 在本机是哑巴，改用管道。
///
/// 与旧 `CONPTY_MUTE` 的区别：旧实现把结论缓存成**进程级永久锁**，一旦某次
/// 首屏慢就再也不用 PTY；这里只影响当前这一条会话，且窗口更长、可配置。
/// 已经输出过内容的 PTY 永远不会被它判死。
fn conpty_is_silent(term: &Term) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(conpty_probe_ms());
    loop {
        {
            let state = term.output.lock().unwrap_or_else(|error| error.into_inner());
            let bytes: Vec<u8> = state.history.bytes.iter().copied().collect();
            if printable_bytes(&bytes) > 0 {
                return false;
            }
        }
        if !term.alive.load(Ordering::SeqCst) || std::time::Instant::now() >= deadline {
            return true;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// 等首屏输出（最多 `timeout_ms`）。慢机器 / 杀毒冷扫描时等满超时也无妨，
/// 只是让第一次 `start` 稍慢；正常机器几十毫秒就有提示符。
fn wait_for_first_output(term: &Term, timeout_ms: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        {
            let state = term.output.lock().unwrap_or_else(|error| error.into_inner());
            if !state.history.bytes.is_empty() || !state.pending.is_empty() {
                return;
            }
        }
        if !term.alive.load(Ordering::SeqCst) || std::time::Instant::now() >= deadline {
            return;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn close(term: Term) {
    match &term.backend {
        Backend::Pty(pty) => {
            if let Ok(mut child) = pty.child.lock() {
                let _ = child.kill();
            }
            // 丢掉 master 会关闭 PTY，读者线程随即 EOF。
            if let Ok(mut writer) = pty.writer.lock() {
                let _ = writer.flush();
            }
        }
        Backend::Pipes(pipes) => {
            if let Ok(mut stdin) = pipes.stdin.lock() {
                stdin.take();
            }
            if let Ok(mut child) = pipes.child.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    for reader in term.readers {
        while !reader.is_finished() && std::time::Instant::now() < deadline {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        if reader.is_finished() {
            let _ = reader.join();
        }
    }
}

// ── 写入 / 尺寸 ─────────────────────────────────────────────────────

/// 往终端写一串字符（按键 / 粘贴 / 整行命令）。
pub fn write_json(json_text: &str) -> String {
    let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
    let id = session_id_from(&value);
    let data = value
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let found = {
        let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
        sessions.get(&id).map(|term| {
            (
                term.alive.load(Ordering::SeqCst),
                term.backend.clone(),
                Arc::clone(&term.output),
            )
        })
    };
    let Some((alive, backend, output)) = found else {
        return error_json(&format!("会话不存在：{id}"));
    };
    if !alive {
        return error_json("终端没有在运行");
    }
    if data.is_empty() {
        return json!({ "ok": true, "id": id, "error": "" }).to_string();
    }
    match backend {
        Backend::Pty(pty) => {
            let bytes = data.as_bytes();
            let written = match pty.writer.lock() {
                Ok(mut writer) => writer.write_all(bytes).and_then(|_| writer.flush()),
                Err(error) => Err(std::io::Error::other(error.to_string())),
            };
            match written {
                Ok(()) => json!({ "ok": true, "id": id, "error": "" }).to_string(),
                Err(error) => error_json(&format!("写入终端失败：{error}")),
            }
        }
        Backend::Pipes(pipes) => {
            let (send, echo) = match pipes.editor.lock() {
                Ok(mut editor) => editor.process(&data),
                Err(error) => return error_json(&format!("写入终端失败：{error}")),
            };
            // 先把本地回显推进输出管线，再写 shell：命令输出几乎立刻到达，
            // 反过来的话会先看到「粘在提示符后面的结果」，回显反而排在后面。
            publish(&output, &echo);
            let written = match pipes.stdin.lock() {
                Ok(mut guard) => match guard.as_mut() {
                    Some(stdin) => stdin.write_all(send.as_bytes()).and_then(|_| stdin.flush()),
                    None => return error_json("终端没有在运行"),
                },
                Err(error) => return error_json(&format!("写入终端失败：{error}")),
            };
            match written {
                Ok(()) => json!({ "ok": true, "id": id, "error": "" }).to_string(),
                Err(error) => error_json(&format!("写入终端失败：{error}")),
            }
        }
    }
}

/// 改终端尺寸（真 PTY 才有效；管道模式如实返回成功但不起作用）。
pub fn resize_json(json_text: &str) -> String {
    let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
    let id = session_id_from(&value);
    let cols = value
        .get("cols")
        .and_then(Value::as_u64)
        .unwrap_or(120)
        .clamp(20, 400) as u16;
    let rows = value
        .get("rows")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(5, 200) as u16;
    let found = {
        let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
        match sessions.get(&id) {
            Some(term) if term.alive.load(Ordering::SeqCst) => Some(term.backend.clone()),
            Some(_) => None,
            None if id == DEFAULT_SESSION_ID => None,
            None => return error_json(&format!("会话不存在：{id}")),
        }
    };
    let Some(Backend::Pty(pty)) = found else {
        return json!({ "ok": true, "id": id, "error": "" }).to_string();
    };
    let resized = pty.master.lock().map_err(|error| error.to_string()).and_then(|master| {
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| error.to_string())
    });
    match resized {
        Ok(()) => json!({ "ok": true, "id": id, "error": "" }).to_string(),
        Err(error) => error_json(&format!("调整终端尺寸失败：{error}")),
    }
}

// ── 读取 / 会话管理 ─────────────────────────────────────────────────

/// 取走某个会话待显示的输出（兼容旧的轮询接口）。
pub fn read_session_json(id: &str) -> String {
    let id = normalize_id(id);
    let found = {
        let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
        sessions.get(&id).map(|term| {
            let mut state = term.output.lock().unwrap_or_else(|error| error.into_inner());
            let data: String = state.pending.drain(..).collect();
            (
                data,
                term.alive.load(Ordering::SeqCst),
                term.mode,
                term.pid,
                term.cwd.clone(),
            )
        })
    };
    let Some((data, alive, mode, pid, cwd)) = found else {
        if id == DEFAULT_SESSION_ID {
            return json!({
                "ok": true,
                "id": id,
                "data": "",
                "alive": false,
                "mode": "",
                "error": "",
            })
            .to_string();
        }
        return json!({
            "ok": false,
            "id": id,
            "data": "",
            "alive": false,
            "mode": "",
            "error": "会话不存在",
        })
        .to_string();
    };
    json!({
        "ok": true,
        "id": id,
        "data": data,
        "alive": alive,
        "mode": mode,
        "pid": pid,
        "cwd": cwd,
        "error": "",
    })
    .to_string()
}

pub fn read_json() -> String {
    read_session_json(DEFAULT_SESSION_ID)
}

/// 订阅一条会话：先原子地取 64 KB 历史快照并注册实时通道，再交给 WebSocket 线程。
pub fn subscribe_session(id: &str) -> Result<TerminalSubscription, String> {
    let id = normalize_id(id);
    let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
    let term = sessions.get(&id).ok_or_else(|| format!("会话不存在：{id}"))?;
    let alive = term.alive.load(Ordering::SeqCst);
    let mut state = term.output.lock().unwrap_or_else(|error| error.into_inner());
    let history = state.history.snapshot();
    let (sender, receiver) = mpsc::channel();
    if alive {
        state.subscribers.push(sender);
    } else {
        // 已经退出：立刻 drop sender，让 Receiver 立即 Disconnected（daemon 发 exit）。
        drop(sender);
    }
    Ok(TerminalSubscription {
        id,
        history,
        receiver,
        alive,
        mode: term.mode,
        pid: term.pid,
        cwd: term.cwd.clone(),
        shell: term.shell,
    })
}

pub fn session_alive(id: &str) -> bool {
    let id = normalize_id(id);
    let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
    sessions
        .get(&id)
        .is_some_and(|term| term.alive.load(Ordering::SeqCst))
}

pub fn stop_session_json(id: &str) -> String {
    let id = normalize_id(id);
    let term = {
        let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
        sessions.remove(&id)
    };
    match term {
        Some(term) => {
            close(term);
            json!({ "ok": true, "id": id, "stopped": true, "error": "" }).to_string()
        }
        None if id == DEFAULT_SESSION_ID => {
            json!({ "ok": true, "id": id, "stopped": false, "error": "" }).to_string()
        }
        None => json!({
            "ok": false,
            "id": id,
            "stopped": false,
            "error": "会话不存在",
        })
        .to_string(),
    }
}

pub fn stop_json() -> String {
    stop_session_json(DEFAULT_SESSION_ID)
}

pub fn list_sessions_json() -> String {
    let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
    let mut ids: Vec<&String> = sessions.keys().collect();
    ids.sort();
    let items: Vec<Value> = ids
        .into_iter()
        .filter_map(|id| sessions.get(id).map(|term| (id, term)))
        .map(|(id, term)| {
            json!({
                "id": id,
                "pid": term.pid,
                "cwd": term.cwd,
                "alive": term.alive.load(Ordering::SeqCst),
                "mode": term.mode,
                "shell": term.shell,
            })
        })
        .collect();
    json!({ "ok": true, "sessions": items }).to_string()
}

pub fn shutdown() {
    let drained: Vec<Term> = {
        let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
        sessions.drain().map(|(_, term)| term).collect()
    };
    for term in drained {
        close(term);
    }
}

// ── 单测 ───────────────────────────────────────────────────────────
#[cfg(test)]
mod tests {
    use super::*;

    /// 会话表是进程级全局单例：并发跑的测试会互相 `shutdown()`，必须串行。
    static SESSION_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn utf8_split_across_chunks_is_preserved() {
        let mut decoder = OutputDecoder::default();
        // 「中」= E4 B8 AD，分三次到达。
        assert_eq!(decoder.push(&[0xE4]), "");
        assert_eq!(decoder.push(&[0xB8]), "");
        assert_eq!(decoder.push(&[0xAD]), "中");
        assert!(!decoder.push(b"hello").contains('\u{FFFD}'));
    }

    #[test]
    fn utf8_four_byte_split_is_preserved() {
        let mut decoder = OutputDecoder::default();
        // 「😀」= F0 9F 98 80。
        assert_eq!(decoder.push(&[0xF0, 0x9F]), "");
        assert_eq!(decoder.push(&[0x98]), "");
        assert_eq!(decoder.push(&[0x80]), "😀");
    }

    #[test]
    fn gbk_fallback_decodes_chinese() {
        let mut decoder = OutputDecoder::default();
        // 「中文」GBK = D6 D0 CE C4。
        assert_eq!(decoder.push(&[0xD6, 0xD0, 0xCE, 0xC4]), "中文");
    }

    #[test]
    fn gbk_lead_byte_is_kept_between_chunks() {
        let mut decoder = OutputDecoder::default();
        assert_eq!(decoder.push(&[0xD6]), "");
        assert_eq!(decoder.push(&[0xD0]), "中");
        assert_eq!(decoder.push(&[0xCE, 0xC4]), "文");
    }

    #[test]
    fn history_ring_keeps_the_last_64kb_without_mojibake() {
        let mut history = History::default();
        for _ in 0..20_000 {
            history.push_str("中");
        }
        assert!(history.bytes.len() <= HISTORY_BYTES);
        let snapshot = history.snapshot();
        assert!(!snapshot.contains('\u{FFFD}'), "环形截断不能切出半个汉字");
        assert!(snapshot.ends_with('中'));
    }

    #[test]
    fn line_editor_handles_backspace_and_composes_crlf() {
        let mut editor = LineEditor::default();
        let (send, echo) = editor.process("abc\u{7f}d\r");
        assert_eq!(send, "abd\r\n");
        assert!(echo.contains("abc"));
        assert!(echo.contains("\u{8} \u{8}"));
        assert!(echo.ends_with("\r\n"));
    }

    #[test]
    fn subscriptions_replay_history_and_receive_live_output() {
        let _guard = SESSION_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        shutdown();
        {
            let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            let output = Arc::new(Mutex::new(OutputState::default()));
            publish(&output, "before");
            sessions.insert(
                "sub-test".to_string(),
                Term {
                    backend: Backend::Pipes(Arc::new(PipesBackend {
                        stdin: Mutex::new(None),
                        child: Mutex::new(
                            std::process::Command::new("cmd")
                                .arg("/C")
                                .arg("exit 0")
                                .spawn()
                                .expect("spawn cmd for fake session"),
                        ),
                        editor: Mutex::new(LineEditor::default()),
                    })),
                    output,
                    alive: Arc::new(AtomicBool::new(true)),
                    readers: Vec::new(),
                    mode: "pipes",
                    shell: "cmd",
                    pid: 1,
                    cwd: "C:\\tmp".to_string(),
                },
            );
        }
        let sub = subscribe_session("sub-test").expect("subscribe");
        assert_eq!(sub.history, "before");
        assert!(sub.alive);
        // 注册之后的新输出必须从通道到达。
        {
            let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            let term = sessions.get("sub-test").expect("term");
            publish(&term.output, "after");
        }
        assert_eq!(sub.receiver.recv().unwrap(), "after");
        let _ = stop_session_json("sub-test");
        shutdown();
    }

    #[test]
    fn shell_names_are_normalized() {
        #[cfg(windows)]
        {
            assert_eq!(normalize_shell(Some("cmd")), "cmd");
            assert_eq!(normalize_shell(Some("CMD")), "cmd");
            assert_eq!(normalize_shell(Some("powershell")), "powershell");
            assert_eq!(normalize_shell(Some("pwsh")), "powershell");
            assert_eq!(normalize_shell(Some("bash")), "cmd");
            assert_eq!(normalize_shell(None), "cmd");
        }
        #[cfg(not(windows))]
        {
            assert_eq!(normalize_shell(Some("bash")), "bash");
            assert_eq!(normalize_shell(Some("zsh")), "zsh");
            assert_eq!(normalize_shell(Some("pwsh")), "pwsh");
            assert_eq!(normalize_shell(Some("sh")), "sh");
        }
    }

    #[cfg(windows)]
    #[test]
    fn cmd_shell_sets_utf8_and_disables_pipe_echo() {
        let (_exe, command) = shell_spec("cmd", false).expect("cmd spec");
        assert!(command.iter().any(|arg| arg.contains("chcp 65001")));
        assert!(!command.iter().any(|arg| arg == "/Q"));
        let (_exe, piped) = shell_spec("cmd", true).expect("cmd pipe spec");
        assert!(piped.iter().any(|arg| arg == "/Q"));
        assert!(piped.iter().any(|arg| arg.contains("chcp 65001")));
    }

    #[test]
    fn pipe_mode_echoes_a_command_once_after_the_prompt() {
        let _guard = SESSION_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        shutdown();
        let root = std::env::temp_dir().join("lunac-pipe-probe");
        let _ = std::fs::create_dir_all(&root);
        let term = start_pipes(&root, "cmd").expect("pipe term");
        // `start_json` 会先等首屏；这里直接构造 Term，手动补同一步。
        wait_for_first_output(&term, 800);
        terms()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert("pipe-probe".to_string(), term);
        let wrote = write_json(r#"{"id":"pipe-probe","data":"echo probe-ok\r"}"#);
        assert!(wrote.contains("\"ok\":true"), "{wrote}");

        let mut collected = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let raw = read_session_json("pipe-probe");
            if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                if let Some(data) = value.get("data").and_then(Value::as_str) {
                    collected.push_str(data);
                }
            }
            // 「echo probe-ok」是本地回显，「probe-ok」单独出现是命令输出。
            if collected.matches("probe-ok").count() >= 2 {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(
            collected.matches("echo probe-ok").count(),
            1,
            "本地回显只能出现一次（不能双倍）：{collected:?}"
        );
        assert!(
            collected.contains("\r\nprobe-ok") || collected.contains("\nprobe-ok"),
            "命令输出必须在新的一行：{collected:?}"
        );
        let _ = stop_session_json("pipe-probe");
        shutdown();
    }

    #[test]
    #[ignore = "requires a real desktop / ConPTY; run with --ignored"]
    fn pty_mode_echoes_on_a_real_console() {
        let _guard = SESSION_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        shutdown();
        let root = std::env::temp_dir().join("lunac-pty-probe");
        let _ = std::fs::create_dir_all(&root);
        let started: Value =
            serde_json::from_str(&start_json(r#"{"id":"pty-probe","cols":100,"rows":30}"#, &root))
                .unwrap();
        println!("started={started}");
        assert_eq!(started["ok"], true, "{started}");
        let _ = write_json(r#"{"id":"pty-probe","data":"echo lunac-pty-ok\r"}"#);
        let mut collected = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            let raw = read_session_json("pty-probe");
            if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                if let Some(data) = value.get("data").and_then(Value::as_str) {
                    collected.push_str(data);
                }
            }
            if collected.matches("lunac-pty-ok").count() >= 2 {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(100));
        }
        println!("collected={collected:?}");
        let _ = stop_session_json("pty-probe");
        shutdown();
        assert!(
            collected.matches("lunac-pty-ok").count() >= 2,
            "PTY 没有回显命令：{collected:?}"
        );
    }

    #[test]
    fn multi_session_bookkeeping_and_unknown_ids() {
        let _guard = SESSION_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        shutdown();
        {
            let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            for index in 0..MAX_SESSIONS {
                let output = Arc::new(Mutex::new(OutputState::default()));
                sessions.insert(
                    format!("s{index}"),
                    Term {
                        backend: Backend::Pipes(Arc::new(PipesBackend {
                            stdin: Mutex::new(None),
                            child: Mutex::new(
                                std::process::Command::new("cmd")
                                    .args(["/C", "exit 0"])
                                    .spawn()
                                    .expect("spawn cmd for fake session"),
                            ),
                            editor: Mutex::new(LineEditor::default()),
                        })),
                        output,
                        alive: Arc::new(AtomicBool::new(true)),
                        readers: Vec::new(),
                        mode: "pipes",
                        shell: "cmd",
                        pid: 1000 + index as u32,
                        cwd: "C:\\tmp".to_string(),
                    },
                );
            }
        }

        let listed: Value = serde_json::from_str(&list_sessions_json()).unwrap();
        assert_eq!(listed["ok"], true);
        let items = listed["sessions"].as_array().unwrap();
        assert_eq!(items.len(), MAX_SESSIONS);
        assert_eq!(items[0]["id"], "s0");
        assert_eq!(items[7]["id"], "s7");

        let root = std::env::temp_dir().join("lunac-terminal-sessions");
        let _ = std::fs::create_dir_all(&root);
        let full: Value =
            serde_json::from_str(&start_json(r#"{"id":"overflow"}"#, &root)).unwrap();
        assert_eq!(full["ok"], false);
        assert!(full["error"].as_str().unwrap().contains("8"));

        for (label, value) in [
            ("read", read_session_json("nope")),
            ("write", write_json(r#"{"id":"nope","data":"x"}"#)),
            (
                "resize",
                resize_json(r#"{"id":"nope","cols":100,"rows":30}"#),
            ),
            ("stop", stop_session_json("nope")),
        ] {
            let parsed: Value = serde_json::from_str(&value).unwrap();
            assert_eq!(parsed["ok"], false, "{label} 的未知会话号必须报错");
            assert!(parsed["error"].as_str().unwrap().contains("不存在"));
        }

        let stopped: Value = serde_json::from_str(&stop_session_json("s0")).unwrap();
        assert_eq!(stopped["stopped"], true);
        let listed: Value = serde_json::from_str(&list_sessions_json()).unwrap();
        assert_eq!(listed["sessions"].as_array().unwrap().len(), MAX_SESSIONS - 1);

        let legacy_read: Value = serde_json::from_str(&read_json()).unwrap();
        assert_eq!(legacy_read["ok"], true);
        assert_eq!(legacy_read["alive"], false);
        let legacy_stop: Value = serde_json::from_str(&stop_json()).unwrap();
        assert_eq!(legacy_stop["ok"], true);

        shutdown();
        let listed: Value = serde_json::from_str(&list_sessions_json()).unwrap();
        assert!(listed["sessions"].as_array().unwrap().is_empty());
    }
}
