//! lunac-daemon: a loopback-only HTTP/WS boundary around the existing
//! `lunac_core` crate for the Electron migration (EM-01).
//!
//! The process prints exactly one JSON handshake line on stdout:
//! `{"port":<u16>,"token":"<hex>","pid":<u32>}`.
//!
//! Every route requires `Authorization: Bearer <token>`. The daemon exits when
//! stdin reaches EOF (the Electron parent closes the pipe) or when an explicit
//! `--parent-pid` process disappears.

mod auth;
mod power_profile;
mod routes;
mod ws;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use serde_json::json;

const MAX_HEADER_BYTES: usize = 64 * 1024;
/// Largest request body the daemon accepts.
///
/// `POST /api/chat/history` sends the WHOLE session (every turn with its
/// answer, thinking text, tool cards and file changes), not one delta. A pasted
/// screenshot alone can carry a 512 KiB preview, and `chat_history` keeps up to
/// 200 messages per session, so 2 MiB rejected a long conversation outright —
/// the daemon dropped the connection before the handler ran, the renderer only
/// saw a failed fetch it used to swallow, and the answer never reached
/// `chat.db`. 16 MiB covers the worst case a session can legally carry.
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// `POST /shutdown` 带 `{"handover":true}` 时置位：退出收尾只停桥、不把 Windows
/// 默认输出还原回物理扬声器，供热更新 / 重启换壳无缝交接。
static HANDOVER_ON_EXIT: AtomicBool = AtomicBool::new(false);
/// `run()` 的停机信号与监听端口，供 HTTP 路由 `POST /shutdown` 触发优雅退出。
static SHUTDOWN_SIGNAL: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static SHUTDOWN_PORT: AtomicU16 = AtomicU16::new(0);

#[derive(Debug, PartialEq, Eq)]
struct Args {
    port: u16,
    parent_pid: Option<u32>,
}

fn main() {
    power_profile::init_runtime();
    // R1（2026-12-09）：单文件多模式后端。
    //
    // `lunac-daemon.exe --agent <args…>` = 独立 `agent.exe <args…>`。
    // 必须在 `bootstrap_elevated_args()` / 绑定 TCP / 打印 handshake **之前**分流：
    // agent 模式不是 daemon，绝不监听端口、绝不输出 `{"port":…}`。
    if let Some(code) = run_agent_mode() {
        std::process::exit(code);
    }
    bootstrap_elevated_args();
    if let Err(err) = run() {
        eprintln!("lunac-daemon: {err}");
        std::process::exit(1);
    }
}

/// 首个参数是 `--agent` 或 `--mcp-server` 时进入 agent 侧形态，其余交给 daemon 本体。
///
/// 第二个入口 `--mcp-server`（R1 遗留缺口）：agent 用 `--mcp-server stdio:<本 exe>`
/// 把**同一个二进制**当 stdio MCP 服务器拉起，桥工具（`Remember` / `MemorySearch` /
/// `SessionSearch` / 用户自定义工具 / 记忆注入）全靠它。以前这里只认 `--agent`，
/// 于是这一句落进 `parse_args` 的 `unknown argument` 分支直接退出，桥永远握手失败 ——
/// 表现为「MCP 桥未接通」、长期记忆恒空。
///
/// 返回 `None` = 不是这两种模式（继续走 daemon）；返回 `Some(code)` = 该模式已结束，
/// 由 `main` 立即 `std::process::exit(code)`。全程不碰 daemon 的任何初始化。
fn run_agent_mode() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    match agent_mode_of(args.next().as_deref()) {
        AgentMode::Agent => Some(lunac_agent::run_cli_from(args)),
        // `stdio:<exe>` 只是桥自己的标记，进程形态写死为「本 exe --mcp-server」，
        // 这里连值一起吞掉，绝不让它进 `parse_args`。
        AgentMode::McpServer => Some(lunac_core::lunac_mcp_serve()),
        AgentMode::Daemon => None,
    }
}

/// 首个参数决定进程形态（纯函数，单测不需要真的起 agent / 桥）。
#[derive(Debug, PartialEq, Eq)]
enum AgentMode {
    Agent,
    McpServer,
    Daemon,
}

fn agent_mode_of(first: Option<&str>) -> AgentMode {
    match first {
        Some("--agent") => AgentMode::Agent,
        Some("--mcp-server") => AgentMode::McpServer,
        _ => AgentMode::Daemon,
    }
}

/// Handle the arguments used when `auto_start` re-launches this process through
/// UAC. This must run before `run()` (and before argument parsing), because the
/// elevated child is not a daemon at all: it performs one `schtasks` action and
/// exits with the result code.
///
/// `--lunac-app-exe="<root>\Lunac.exe"` carries the real application path across
/// the UAC token boundary so the elevated child registers `Lunac.exe` instead of
/// `lunac-daemon.exe`.
fn bootstrap_elevated_args() {
    let mut action: Option<String> = None;
    for arg in std::env::args().skip(1) {
        if let Some(value) = arg.strip_prefix(lunac_core::auto_start::APP_EXE_FLAG) {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                std::env::set_var("LUNAC_APP_EXE", value);
            }
        } else if let Some(value) = arg.strip_prefix(lunac_core::auto_start::ELEVATED_FLAG) {
            action = Some(value.to_string());
        }
    }
    if let Some(action) = action {
        std::process::exit(lunac_core::auto_start::handle_elevated(&action));
    }
}

/// Paths that the pet window loads directly in an Electron `BrowserWindow`.
/// Those requests cannot carry an `Authorization` header (script tags, dynamic
/// `import()`, `<img>` textures, the chatbar's `fetch`), so they may
/// authenticate with `?token=`.
fn is_pet_asset_path(path: &str) -> bool {
    path == "/api/pet/host.html"
        || path.starts_with("/api/pet/engine/")
        || path.starts_with("/api/pet/fs/")
        || path == "/api/agent/pet/resume"
        || path == "/api/agent/pet/stop"
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let token = auth::new_token();
    let root = routes::data_root();
    routes::prepare(&root);
    // 切片 1：daemon 重启后进程内主动反应引擎是默认值（开 + 300s），盘上用户选的
    // 频次 / 开关 / 勿扰 / 场景开关会丢。进 accept 循环前先回灌一次，幂等。
    routes::pet::hydrate_proactive_from_disk(&root);
    // Strategy 1: queued upstream extensions drain in the background; startup
    // never waits on the network.
    routes::market::kick_pending_installs(&root);
    let listener = TcpListener::bind(("127.0.0.1", args.port))
        .map_err(|e| format!("bind 127.0.0.1:{}: {e}", args.port))?;
    // Zero idle CPU wakeups: keep the listener blocking and let `accept()`
    // sleep until a real connection arrives. Shutdown wakes it with a dummy
    // loopback connection (see `request_shutdown`).
    listener
        .set_nonblocking(false)
        .map_err(|e| format!("set_nonblocking: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?
        .port();

    let handshake = json!({
        "port": port,
        "token": token.clone(),
        "pid": std::process::id(),
    });
    println!("{handshake}");
    io::stdout()
        .flush()
        .map_err(|e| format!("flush handshake: {e}"))?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let _ = SHUTDOWN_SIGNAL.set(shutdown.clone());
    SHUTDOWN_PORT.store(port, Ordering::SeqCst);
    spawn_stdin_watch(shutdown.clone(), port);
    if let Some(parent) = args.parent_pid {
        spawn_parent_watch(shutdown.clone(), parent, port);
    }
    power_profile::spawn_idle_maintenance(shutdown.clone());

    // Boot-time resume sweep. Every journal row still marked `running` belongs
    // to the previous process: its tools can never commit, and its long command
    // died with it. Flipping them to `suspended` is what makes the interrupted
    // turn visible as `resumableRun` on /api/chat/history instead of looking
    // like a live run that never ends. Off the accept loop so a slow disk can
    // never delay the handshake.
    let sweep_root = root.clone();
    thread::spawn(move || {
        power_profile::enable_thread_eco_qos();
        lunac_agent::journal::init();
        let flipped = lunac_agent::journal::mark_stale_runs_interrupted();
        let resumable = lunac_agent::journal::resumable_runs().len();
        // 2.7-A：光扫 turn_journal 不够 —— 侧边栏读的是 chat.db 的 `status`。
        // 上次进程被杀时留下的 `running` / `waiting_approval` 行必须一并收敛，
        // 否则重启后左侧永远挂着僵尸「运行中 N」。
        let sessions = lunac_core::chat_history::interrupt_active_sessions(&sweep_root).unwrap_or(0);
        if flipped > 0 || resumable > 0 || sessions > 0 {
            eprintln!(
                "[lunac-daemon] resume sweep at {}: interrupted={flipped} resumable={resumable} sessions={sessions}",
                sweep_root.display()
            );
        }
    });

    // 启动时同时检查「DSP 开关 == true」与「audio_mode == global」：
    // 两者兼备则自动拉起配对的 16ch 回环桥并把 Windows 默认播放设备切到 CABLE In 16ch，
    // 无需用户再进调音插件切扬声器或去系统声音设置手动切换。
    let audio_root = root.clone();
    // Batch 19：开机自启动时 daemon 往往跑在 Audiosrv / VB-Cable / USB DAC 枚举完成
    // 之前，只调一次 `set_mode` 会直接失败（或者拿 None 挑错设备），然后全局音频就永远
    // 没接管。这里带上有界退避重试（1s→2s→3s→4s→5s）并带上持久化的物理输出选择；
    // 等待期间每 100ms 看一次 shutdown，退出仍然是立即的。
    let audio_shutdown = shutdown.clone();
    thread::spawn(move || {
        // D2（架构解耦）：音频域已拆成独立子进程 `lunac-audio.exe` 时，全局 DSP 的
        // 启动 / 还原完全归它 —— daemon 若再插手，两个进程会抢同一张虚拟声卡。
        // 所有权判定：`LUNAC_AUDIO_ENGINE_EXTERNAL=1` 或已配置 `LUNAC_AUDIO_ENGINE_PORT`。
        if routes::audio_engine_is_external() {
            eprintln!(
                "[lunac-daemon] external audio engine owns global DSP; skipping auto-takeover"
            );
            return;
        }
        let tuning_raw = lunac_core::tuning::get_json(&audio_root);
        // `get_json` 的响应形态是 `{ok, error, data}`，DSP 开关在 `data.enabled`
        // （对应 `config/tuning/tuning.json` 顶层的 `enabled` 字段）。旧实现找的是
        // `state.enabled` / 顶层 `enabled`，两个都不存在 ⇒ 永远读成 false，全局
        // DSP 重启后永远不自启。
        let dsp_enabled = serde_json::from_str::<serde_json::Value>(&tuning_raw)
            .ok()
            .and_then(|v| {
                v.pointer("/data/enabled")
                    .or_else(|| v.pointer("/state/enabled"))
                    .or_else(|| v.get("enabled"))
                    .and_then(|b| b.as_bool())
            })
            .unwrap_or(false);
        let global_configured = lunac_core::global_audio::is_global_mode_configured(&audio_root);
        if dsp_enabled && global_configured {
            let saved_output = lunac_core::global_audio::saved_selected_output(&audio_root);
            let mut done = false;
            for attempt in 1..=12u32 {
                if audio_shutdown.load(Ordering::SeqCst) {
                    eprintln!("[lunac-daemon] auto-enable global DSP cancelled (shutdown) at attempt {attempt}");
                    return;
                }
                match lunac_core::global_audio::set_mode(
                    &audio_root,
                    true,
                    saved_output.as_deref(),
                    None,
                ) {
                    Ok(status) => {
                        eprintln!(
                            "[lunac-daemon] auto-enabled global DSP audio on attempt {attempt}/12 (cable={:?}, out={:?})",
                            status.cable_input_name, status.selected_output
                        );
                        done = true;
                        break;
                    }
                    Err(err) => {
                        eprintln!(
                            "[lunac-daemon] auto-enable global DSP attempt {attempt}/12 failed ({}): {}",
                            err.code, err.error
                        );
                    }
                }
                if attempt == 12 {
                    break;
                }
                // 有界退避：1s → 2s → 3s → 4s → 5s（封顶 5s）。
                let wait_ms = (attempt.min(5) * 1000) as u64;
                let mut waited_ms = 0u64;
                while waited_ms < wait_ms {
                    if audio_shutdown.load(Ordering::SeqCst) {
                        eprintln!(
                            "[lunac-daemon] auto-enable global DSP cancelled (shutdown) while waiting for retry {attempt}"
                        );
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                    waited_ms += 100;
                }
            }
            if !done {
                eprintln!("[lunac-daemon] auto-enable global DSP gave up after 12 attempts");
            }
        } else {
            let _ = lunac_core::global_audio::recover_default_output_on_startup(&audio_root);
        }
    });

    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                power_profile::mark_activity();
                if shutdown.load(Ordering::SeqCst) {
                    // Dummy wake-up connection from `request_shutdown`.
                    drop(stream);
                    break;
                }
                let token = token.clone();
                let root = root.clone();
                thread::spawn(move || {
                    if let Err(err) = handle_connection(stream, &token, &root) {
                        eprintln!("lunac-daemon: connection: {err}");
                    }
                });
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("lunac-daemon: accept: {err}");
                break;
            }
        }
    }
    // Batch 14：优雅退出。全局音频桥如果还在跑，退出前必须把 Windows 默认
    // 播放设备切回接管前的物理扬声器 —— 否则 daemon 一停，用户的系统就没有
    // 声音了（桥没了、默认设备还指着虚拟声卡）。
    // Batch 14 + 17：优雅退出时停桥并把 Windows 默认播放设备切回原始物理扬声器，
    // 但保留磁盘上的 audio_mode，以便下次启动且 DSP 开启时自动重新接管。
    if routes::audio_engine_is_external() {
        // D2：全局音频桥的收尾（停桥 / 还原默认输出）归 `lunac-audio.exe`，
        // daemon 不碰 Windows 默认播放设备，避免两个进程互相覆盖。
        eprintln!(
            "[lunac-daemon] external audio engine owns global DSP; skipping shutdown restore"
        );
    } else if HANDOVER_ON_EXIT.load(Ordering::SeqCst) {
        // G1：热更新 / 重启换壳交接 —— 只停桥释放设备句柄，默认输出留在 CABLE 上。
        lunac_core::global_audio::shutdown_for_handover(&root);
    } else {
        lunac_core::global_audio::shutdown_keep_mode(&root);
    }
    // Batch C（BE-1）：退出时若系统代理还开着（宿主 `before-quit` 的通知没赶上 /
    // daemon 是被信号收掉的），在这里兜底还原启用前的备份快照。
    routes::proxy::restore_on_exit(&root);
    Ok(())
}

fn parse_args() -> Result<Args, String> {
    let mut args = parse_args_from(std::env::args().skip(1))?;
    if args.parent_pid.is_none() {
        if let Ok(value) = std::env::var("LUNAC_DAEMON_PARENT_PID") {
            if let Ok(pid) = value.trim().parse::<u32>() {
                args.parent_pid = (pid != 0).then_some(pid);
            }
        }
    }
    Ok(args)
}

fn parse_args_from<I>(mut args: I) -> Result<Args, String>
where
    I: Iterator<Item = String>,
{
    let mut port = 0u16;
    let mut parent_pid = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("lunac-daemon [--port <u16>] [--parent-pid <u32>]");
            std::process::exit(0);
        }
        // Consumed by `bootstrap_elevated_args`; ignore it if we are running as
        // a real daemon so a combined invocation is not rejected as unknown.
        if arg.starts_with(lunac_core::auto_start::APP_EXE_FLAG) {
            continue;
        }
        if let Some(value) = arg.strip_prefix("--port=") {
            port = value
                .parse()
                .map_err(|_| format!("invalid --port value: {value}"))?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--parent-pid=") {
            let pid: u32 = value
                .parse()
                .map_err(|_| format!("invalid --parent-pid value: {value}"))?;
            parent_pid = (pid != 0).then_some(pid);
            continue;
        }
        match arg.as_str() {
            "--port" => {
                let value = args.next().ok_or("--port requires a value")?;
                port = value
                    .parse()
                    .map_err(|_| format!("invalid --port value: {value}"))?;
            }
            "--parent-pid" => {
                let value = args.next().ok_or("--parent-pid requires a value")?;
                let pid: u32 = value
                    .parse()
                    .map_err(|_| format!("invalid --parent-pid value: {value}"))?;
                parent_pid = (pid != 0).then_some(pid);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args { port, parent_pid })
}

fn request_shutdown(shutdown: &Arc<AtomicBool>, port: u16) {
    if shutdown.swap(true, Ordering::SeqCst) {
        return;
    }
    if port != 0 {
        // Wake the blocking `listener.accept()` immediately (<5ms).
        let _ = TcpStream::connect(("127.0.0.1", port));
    }
}

fn spawn_stdin_watch(shutdown: Arc<AtomicBool>, port: u16) {
    thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut buffer = [0u8; 256];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        request_shutdown(&shutdown, port);
    });
}

#[cfg(windows)]
fn spawn_parent_watch(shutdown: Arc<AtomicBool>, parent: u32, port: u16) {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const INFINITE: u32 = 0xFFFF_FFFF;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(object: Handle) -> i32;
    }

    // Single blocking wait on the parent process handle: zero polling wakeups
    // and instant exit the moment the Electron parent terminates.
    thread::spawn(move || {
        power_profile::enable_thread_eco_qos();
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, parent);
            if handle.is_null() {
                request_shutdown(&shutdown, port);
                return;
            }
            WaitForSingleObject(handle, INFINITE);
            CloseHandle(handle);
        }
        request_shutdown(&shutdown, port);
    });
}

#[cfg(not(windows))]
fn spawn_parent_watch(shutdown: Arc<AtomicBool>, parent: u32, port: u16) {
    thread::spawn(move || {
        power_profile::enable_thread_eco_qos();
        while !shutdown.load(Ordering::SeqCst) {
            if !process_alive(parent) {
                request_shutdown(&shutdown, port);
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

struct HttpRequest {
    method: String,
    target: String,
    headers: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> io::Result<HttpRequest> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed before headers",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request headers too large"));
        }
    };

    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut parts = headers
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request method"))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request target"))?
        .to_string();
    let _version = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP version"))?;

    let content_length = content_length(&headers)?;
    let body_start = header_end + 4;
    let mut body = buffer.get(body_start..).unwrap_or(&[]).to_vec();
    if body.len() < content_length {
        let mut rest = vec![0u8; content_length - body.len()];
        stream.read_exact(&mut rest)?;
        body.extend_from_slice(&rest);
    }
    body.truncate(content_length);
    Ok(HttpRequest { method, target, headers, body })
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n".as_slice())
}

fn content_length(headers: &str) -> io::Result<usize> {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("content-length") {
            continue;
        }
        let length = value
            .trim()
            .parse::<usize>()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid content-length"))?;
        if length > MAX_BODY_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request body too large"));
        }
        return Ok(length);
    }
    Ok(0)
}

fn http_response_bytes(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
         Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

fn cors_preflight_response() -> &'static str {
    "HTTP/1.1 204 No Content\r\n\
     Access-Control-Allow-Origin: *\r\n\
     Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
     Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\n\
     Access-Control-Max-Age: 600\r\n\
     Content-Length: 0\r\n\
     Connection: close\r\n\
     \r\n"
}

fn write_bytes_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    stream.write_all(&http_response_bytes(status, content_type, body))
}

fn write_response(stream: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    write_bytes_response(stream, status, "application/json", body.as_bytes())
}

/// Restore blocking mode on an accepted socket.
///
/// The listener is non-blocking so the accept loop can notice shutdown, and on
/// Windows an accepted socket inherits that flag. `set_read_timeout` is then a
/// no-op (`SO_RCVTIMEO` only applies to blocking sockets), so every `read`
/// returned `WouldBlock` immediately and each idle WebSocket connection pinned a
/// whole core in a read/poll spin loop. Must run before any timeout is set.
fn prepare_accepted_stream(stream: &TcpStream) -> io::Result<()> {
    stream.set_nonblocking(false)
}

/// Handle one accepted TCP connection. Public so the EM-01/EM-02 tests can
/// drive the real HTTP/WS paths without starting a detached process.
pub fn handle_connection(mut stream: TcpStream, token: &str, root: &Path) -> io::Result<()> {
    power_profile::mark_activity();
    prepare_accepted_stream(&stream)?;
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(_) => {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"bad_request"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
    };
    let path = routes::path_only(&request.target);

    // Browser renderers send a CORS preflight for Authorization/JSON calls.
    // Preflights never carry the token, so answer them before authentication.
    if request.method == "OPTIONS" {
        stream.write_all(cors_preflight_response().as_bytes())?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    // Static pet assets (host.html / engine JS / model textures) are loaded by
    // the browser itself, which cannot attach `Authorization`; allow the
    // daemon token through the query string for those GETs only.
    let pet_asset_get = (request.method == "GET" || request.method == "POST")
        && is_pet_asset_path(&path);
    let authorized = auth::authorized_request(&request.headers, &request.target, token)
        || (pet_asset_get && auth::authorized_query(&request.target, token));
    if !authorized {
        write_response(&mut stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if request.method == "GET" && path == "/health" {
        write_response(&mut stream, "200 OK", r#"{"status":"idle"}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    // G1：优雅退出 / 热更新平滑交接入口。`{"handover":true}` = 只停桥不还原默认
    // 输出（新 daemon 毫秒级接管 CABLE 桥）；缺省 / false = 常规退出（还原物理默认输出）。
    if request.method == "POST" && path == "/shutdown" {
        let handover = serde_json::from_slice::<serde_json::Value>(&request.body)
            .ok()
            .and_then(|value| value.get("handover").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        HANDOVER_ON_EXIT.store(handover, Ordering::SeqCst);
        write_response(&mut stream, "200 OK", r#"{"ok":true}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        if let Some(signal) = SHUTDOWN_SIGNAL.get() {
            request_shutdown(signal, SHUTDOWN_PORT.load(Ordering::SeqCst));
        }
        return Ok(());
    }

    if request.method == "GET" && path == "/ws/events" {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        let key = ws::header_value(&request.headers, "sec-websocket-key").unwrap_or("");
        let accept = ws::accept_for(key);
        stream.write_all(ws::handshake_response(&accept).as_bytes())?;
        stream.write_all(&ws::text_frame(r#"{"type":"hello","status":"idle"}"#))?;
        stream.set_read_timeout(Some(Duration::from_millis(250)))?;
        loop {
            match ws::read_client_frame(&mut stream) {
                Ok(Some((0x8, _))) => {
                    stream.write_all(&ws::close_frame()).ok();
                    break;
                }
                Ok(Some((0x9, payload))) => {
                    stream.write_all(&ws::pong_frame(&payload))?;
                }
                Ok(Some((0x1, payload))) if payload.as_slice() == b"ping".as_slice() => {
                    stream.write_all(&ws::text_frame(r#"{"type":"pong"}"#))?;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(err)
                    if matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
                {
                    continue;
                }
                Err(_) => break,
            }
        }
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if let Some(slot) = path.strip_prefix("/ws/agent/") {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        let after_seq = routes::query_param(&request.target, "after_seq")
            .and_then(|value| value.parse::<u64>().ok());
        return lunac_core::log::with_plugin_scope("ai", || {
            routes::agent::serve_ws_from(stream, slot, &request.headers, root, after_seq)
        });
    }

    if let Some(id) = path.strip_prefix("/ws/terminal/") {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        return lunac_core::log::with_plugin_scope("ai", || {
            routes::terminal::serve_ws(stream, id, &request.headers, root)
        });
    }

    if path == "/ws/market" {
        if !ws::is_upgrade(&request.headers) {
            write_response(&mut stream, "400 Bad Request", r#"{"error":"websocket_upgrade_required"}"#)?;
            stream.shutdown(Shutdown::Both).ok();
            return Ok(());
        }
        return lunac_core::log::with_plugin_scope("market", || {
            routes::market::serve_ws(stream, &request.headers)
        });
    }

    // Track A：桌宠事件流（SSE 长连接）。HTTP 路由层是「整块响应 + 写完即关」，
    // 持续推送必须在连接层接管（照 `/ws/events` 那条分支的写法）；鉴权已在上面做过。
    if request.method == "GET" && path == "/api/pet/events" {
        return routes::pet::serve_events(stream);
    }

    if path.starts_with("/api/") {
        let response = routes::dispatch(root, &request.method, &request.target, &request.body);
        match &response.binary {
            Some(bytes) => write_bytes_response(
                &mut stream,
                response.status,
                response.content_type,
                bytes,
            )?,
            None => write_bytes_response(
                &mut stream,
                response.status,
                response.content_type,
                response.body.as_bytes(),
            )?,
        }
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    write_response(&mut stream, "404 Not Found", r#"{"error":"not_found"}"#)?;
    stream.shutdown(Shutdown::Both).ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_once(token: &str) -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("local addr").port();
        let token = token.to_string();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_connection(stream, &token, Path::new(".")).expect("handle connection");
        });
        (port, handle)
    }

    fn raw_request(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.write_all(request.as_bytes()).expect("write");
        stream.shutdown(Shutdown::Write).ok();
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("read");
        out
    }

    fn raw_request_bytes(port: u16, request: &str) -> Vec<u8> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.write_all(request.as_bytes()).expect("write");
        stream.shutdown(Shutdown::Write).ok();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).expect("read");
        out
    }

    /// Regression for the 30% CPU burn: an accepted socket must be blocking, or
    /// `set_read_timeout` silently does nothing and every idle WebSocket spins.
    #[test]
    fn accepted_socket_is_blocking_so_read_timeout_applies() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking listener");
        let port = listener.local_addr().expect("local addr").port();
        let client = TcpStream::connect(("127.0.0.1", port)).expect("connect");

        let mut accepted = None;
        while accepted.is_none() {
            match listener.accept() {
                Ok((stream, _)) => accepted = Some(stream),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("accept: {err}"),
            }
        }
        let mut stream = accepted.expect("accepted");
        prepare_accepted_stream(&stream).expect("prepare");
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("read timeout");

        // No bytes are sent, so a blocking socket with a 50 ms timeout must burn
        // a full timeout per call. A non-blocking one returns instantly.
        let start = std::time::Instant::now();
        let mut spins = 0u32;
        let mut head = [0u8; 2];
        while start.elapsed() < Duration::from_millis(400) {
            match stream.read_exact(&mut head) {
                Ok(()) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    spins += 1;
                }
                Err(err) => panic!("read: {err}"),
            }
        }
        drop(client);
        assert!(
            spins < 40,
            "accepted socket still spins (no blocking read): {spins} timeouts in 400ms"
        );
    }

    #[test]
    fn health_requires_bearer_and_returns_idle() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
        assert!(response.contains(r#"{"status":"idle"}"#), "{response}");
    }

    #[test]
    fn health_without_token_is_unauthorized() {
        let (port, handle) = spawn_once("test-token");
        let response = raw_request(
            port,
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "{response}");
        assert!(response.contains(r#"{"error":"unauthorized"}"#), "{response}");
    }

    #[test]
    fn pet_assets_accept_the_query_token() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "GET /api/pet/host.html?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
        assert!(
            response.contains("Content-Type: text/html; charset=utf-8\r\n"),
            "{response}"
        );
        assert!(response.contains("window.__lunacPetApplyConfig"), "{response}");
    }

    #[test]
    fn query_token_is_still_rejected_for_other_routes() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "GET /api/pet/status?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(
            response.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
            "{response}"
        );
    }

    #[test]
    fn unknown_route_is_404_after_auth() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 404 Not Found\r\n"), "{response}");
    }

    /// G1: `POST /shutdown` accepts an optional `{ "handover": bool }` body and
    /// records it for the exit path (`shutdown_for_handover` vs regular shutdown).
    #[test]
    fn shutdown_route_accepts_handover_flag() {
        let token = "test-token";
        for handover in [true, false] {
            let (port, handle) = spawn_once(token);
            let body = format!(r#"{{"handover":{handover}}}"#);
            let response = raw_request(
                port,
                &format!(
                    "POST /shutdown HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            );
            handle.join().expect("join");
            assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
            assert!(response.contains(r#"{"ok":true}"#), "{response}");
            assert_eq!(HANDOVER_ON_EXIT.load(Ordering::SeqCst), handover);
        }
        // 没有 body 时默认常规退出（不交接）。
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "POST /shutdown HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
        assert!(!HANDOVER_ON_EXIT.load(Ordering::SeqCst));
    }

    /// Regression: a multi-megabyte transcript POST used to be rejected before
    /// the handler ran, so the answer never reached `chat.db` and every session
    /// came back with its questions and no replies.
    #[test]
    fn large_history_body_is_accepted() {
        let token = "test-token";
        let body = format!(r#"{{"id":"s1","turns":[{{"answer":"{}"}}]}}"#, "x".repeat(3 * 1024 * 1024));
        assert!(body.len() > 2 * 1024 * 1024, "body must exceed the old limit");
        let (port, handle) = spawn_once(token);
        let response = raw_request(
            port,
            &format!(
                "POST /api/chat/history HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        handle.join().expect("join");
        assert!(
            !response.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "body was rejected: {}",
            &response[..response.len().min(120)]
        );
    }

    #[test]
    fn websocket_events_upgrades_and_sends_hello() {
        let token = "test-token";
        let (port, handle) = spawn_once(token);
        let response = raw_request_bytes(
            port,
            &format!(
                "GET /ws/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        );
        handle.join().expect("join");
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 101 Switching Protocols\r\n"), "{text}");
        assert!(
            text.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"),
            "{text}"
        );
        assert!(text.contains(r#"{"type":"hello","status":"idle"}"#), "{text}");
    }

    #[test]
    fn parse_args_accepts_both_forms() {
        let a = parse_args_from(vec!["--port".to_string(), "0".to_string()].into_iter()).expect("args");
        assert_eq!(a, Args { port: 0, parent_pid: None });
        let b = parse_args_from(
            vec![
                "--port=9123".to_string(),
                "--parent-pid=4242".to_string(),
            ]
            .into_iter(),
        )
        .expect("args");
        assert_eq!(b, Args { port: 9123, parent_pid: Some(4242) });
        assert!(parse_args_from(vec!["--wat".to_string()].into_iter()).is_err());
    }

    /// R1 之后 agent 与 daemon 共用一个 exe，宿主桥以 `--mcp-server` 拉起同一份二进制。
    /// 这条分流一旦丢了，桥会落进 `parse_args` 的 unknown-argument 分支直接退出，
    /// 表现就是「MCP 桥未接通」+ 长期记忆恒空（2026-12-12 实测回归）。
    #[test]
    fn first_arg_routes_to_mcp_server_mode() {
        assert_eq!(agent_mode_of(Some("--mcp-server")), AgentMode::McpServer);
        assert_eq!(agent_mode_of(Some("--agent")), AgentMode::Agent);
        assert_eq!(agent_mode_of(Some("--port")), AgentMode::Daemon);
        assert_eq!(agent_mode_of(None), AgentMode::Daemon);
    }

    #[test]
    fn core_crate_is_linked() {
        assert!(lunac_core::mind_embed::DEFAULT_DIM > 0);
    }
}
