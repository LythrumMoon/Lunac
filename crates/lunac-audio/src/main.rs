//! lunac-audio: 独立音频引擎子进程（架构解耦切片 D2）。
//!
//! 把原本寄生在 `lunac-daemon` 里的音频职责（本地音乐播放 / 全局 DSP 回环桥 /
//! 调音链）搬进一个独立可执行文件：`lunac-audio.exe`。
//!
//! 约定与 `lunac-daemon` 完全对齐：
//!   · 命令行：`--port <u16>`（默认 0 随机端口）、`--parent-pid <u32>`；
//!   · 数据根：`LUNAC_DATA_DIR` / `LUNAC_ROOT_DIR`；
//!   · stdout 只打印**一行** JSON 握手：`{"port":<u16>,"token":"<hex>","pid":<u32>}`；
//!   · 所有路由要求 `Authorization: Bearer <token>`（`GET /health` 免鉴权）。
//!
//! 崩溃自愈：父进程（`Lunac.exe` / `lunac-daemon.exe`）一旦消失 —— 包括异常闪退 ——
//! 本进程立刻优雅停机，停桥并把 Windows 默认播放设备还原回物理扬声器，
//! 绝不依赖 `KILL_ON_JOB_CLOSE`，绝不留僵尸进程、绝不锁死声卡。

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
/// 与 `lunac-daemon` 同口径的请求体上限（音乐 / 调音路由的 JSON 请求都很小，
/// 这里留足余量以免 vbcable 导入 / EAPO 预设这类大 JSON 被提前拒掉）。
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// `POST /shutdown` 带 `{"handover":true}` 时置位：退出收尾只停桥、不把 Windows
/// 默认输出还原回物理扬声器，供热更新 / 重启换壳无缝交接。
static HANDOVER_ON_EXIT: AtomicBool = AtomicBool::new(false);
/// `run()` 的停机信号与监听端口，供 HTTP 路由 `POST /shutdown` 触发优雅退出。
static SHUTDOWN_SIGNAL: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static SHUTDOWN_PORT: AtomicU16 = AtomicU16::new(0);

// ---------------------------------------------------------------------------
// 极简路由薄层：业务实现经 `#[path]` 直接复用 `lunac-daemon/src/routes/*.rs`
// ---------------------------------------------------------------------------

/// `lunac-daemon/src/routes/music.rs` 与 `tuning.rs` 只依赖 `super` 里的
/// `Response` / `body_json` / `query_param`。这里提供同名的三个 helper，
/// 再用 `#[path]` 把两份真实实现原样挂进来 —— 零业务逻辑复制、单真相源。
mod routes {
    use std::path::{Path, PathBuf};
    use std::sync::Once;

    use serde_json::{json, Value};

    // 注意：Rust 的 `#[path]` 写在 inline `mod` 块里时，基准目录是
    // 「main.rs 所在目录 + inline 模块名」，即 `crates/lunac-audio/src/routes/`，
    // 所以这里要四层 `..` 才回到仓库根，再进 `lunac-daemon/src/routes/`。
    #[path = "../../../../lunac-daemon/src/routes/music.rs"]
    pub mod music;
    #[path = "../../../../lunac-daemon/src/routes/tuning/mod.rs"]
    pub mod tuning;

    pub struct Response {
        pub status: &'static str,
        pub content_type: &'static str,
        pub body: String,
        pub binary: Option<Vec<u8>>,
    }

    impl Response {
        pub fn json(status: &'static str, value: Value) -> Self {
            Self {
                status,
                content_type: "application/json",
                body: value.to_string(),
                binary: None,
            }
        }

        pub fn ok(value: Value) -> Self {
            Self::json("200 OK", value)
        }

        pub fn error(status: &'static str, message: impl Into<String>) -> Self {
            Self::json(status, json!({ "ok": false, "error": message.into() }))
        }

        pub fn bytes(status: &'static str, content_type: &'static str, body: Vec<u8>) -> Self {
            let text = String::from_utf8_lossy(&body).to_string();
            Self {
                status,
                content_type,
                body: text,
                binary: Some(body),
            }
        }
    }

    /// 与 `lunac-daemon` 同口径的数据根解析：`LUNAC_DATA_DIR` / `LUNAC_ROOT_DIR`，
    /// 都缺省时回落到可执行文件所在目录；若该目录名为 `resources`（安装包内的
    /// 资源子目录），则取其父目录作为安装根，避免配置落进 `resources\config`。
    pub fn data_root() -> PathBuf {
        for key in ["LUNAC_DATA_DIR", "LUNAC_ROOT_DIR"] {
            if let Some(value) = std::env::var_os(key) {
                if !value.is_empty() {
                    return PathBuf::from(value);
                }
            }
        }
        let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
        else {
            return PathBuf::from(".");
        };
        let is_resources = dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("resources"));
        if is_resources {
            if let Some(parent) = dir.parent() {
                return parent.to_path_buf();
            }
        }
        dir
    }

    /// 一次性初始化进程级模块。
    ///
    /// 默认播放设备的启动恢复不在这里 —— 它和全局 DSP 自动接管是同一个决策，
    /// 统一由 `main.rs` 的启动线程处理（避免两个写者抢同一张虚拟声卡）。
    pub fn prepare(root: &Path) {
        static PREPARE: Once = Once::new();
        PREPARE.call_once(|| {
            lunac_core::crash::set_root(root);
            lunac_core::log::init("audio");
            lunac_core::crash::install_hooks();
            lunac_core::settings::init(root.to_path_buf());
        });
    }

    pub fn path_only(target: &str) -> &str {
        target.split('?').next().unwrap_or(target)
    }

    pub fn query_param(target: &str, key: &str) -> Option<String> {
        let query = target.split_once('?')?.1;
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }

    pub fn body_json(body: &[u8]) -> Result<Value, String> {
        if body.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(body).map_err(|error| format!("invalid JSON body: {error}"))
    }

    /// 只分发音频域路由；其余（含 `/api/internal/*`）一律 404。
    pub fn dispatch(root: &Path, method: &str, target: &str, body: &[u8]) -> Response {
        let path = path_only(target);
        if let Some(rest) = path.strip_prefix("/api/music/") {
            return music::dispatch(root, method, rest, target, body);
        }
        if let Some(rest) = path.strip_prefix("/api/tuning/") {
            return tuning::dispatch(root, method, rest, target, body);
        }
        Response::error("404 Not Found", "not_found")
    }
}

// ---------------------------------------------------------------------------
// 单实例互斥体（系统级；防双开抢虚拟声卡）
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod single_instance {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const ERROR_ALREADY_EXISTS: u32 = 183;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(attributes: *mut c_void, initial_owner: i32, name: *const u16) -> Handle;
        fn GetLastError() -> u32;
        fn CloseHandle(object: Handle) -> i32;
    }

    /// 持有 Named Mutex 的句柄；进程退出时由内核自动释放。
    pub struct Guard {
        handle: Handle,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                if !self.handle.is_null() {
                    CloseHandle(self.handle);
                }
            }
        }
    }

    /// 创建 `Local\LunacAudioEngineSingleInstance`；已有实例持有时返回 `Err`。
    ///
    /// `LUNAC_AUDIO_SINGLE_SUFFIX` 给测试隔离用（自动验收时多个临时实例共存）。
    pub fn acquire() -> Result<Guard, String> {
        let suffix = std::env::var("LUNAC_AUDIO_SINGLE_SUFFIX")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .map(|value| format!("-{value}"))
            .unwrap_or_default();
        let name = format!("Local\\LunacAudioEngineSingleInstance{suffix}");
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null_mut(), 0, wide.as_ptr());
            if handle.is_null() {
                return Err("CreateMutexW failed for single-instance guard".to_string());
            }
            // 必须紧跟在 CreateMutexW 之后读，中间不能再调别的 Win32 API。
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return Err(format!("another lunac-audio instance already holds {name}"));
            }
            Ok(Guard { handle })
        }
    }
}

#[cfg(not(windows))]
mod single_instance {
    pub struct Guard;

    /// 非 Windows 平台不做系统级互斥（宿主侧由 daemon 与端口分配保证唯一）。
    pub fn acquire() -> Result<Guard, String> {
        Ok(Guard)
    }
}

// ---------------------------------------------------------------------------
// 命令行 / token
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct Args {
    port: u16,
    parent_pid: Option<u32>,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("lunac-audio: {err}");
        std::process::exit(1);
    }
}

/// 生成 256-bit 随机 token（小写 hex）。
fn new_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_err() {
        // getrandom 在受支持平台必然可用；这里只是极端环境的确定性兜底。
        let mut state = u64::from(std::process::id())
            ^ std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos() as u64)
                .unwrap_or(0)
            | 1;
        for slot in bytes.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *slot = (state & 0xff) as u8;
        }
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 常量时间比较，避免在 loopback 上借时间差泄 token。
fn constant_time_eq(actual: &str, expected: &str) -> bool {
    let a = actual.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn bearer_token(headers: &str) -> Option<&str> {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("authorization") {
            continue;
        }
        let value = value.trim();
        let (scheme, token) = value.split_once(' ')?;
        if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() {
            return Some(token.trim());
        }
    }
    None
}

fn authorized(headers: &str, expected: &str) -> bool {
    bearer_token(headers)
        .map(|actual| constant_time_eq(actual, expected))
        .unwrap_or(false)
}

fn parse_args() -> Result<Args, String> {
    let mut args = parse_args_from(std::env::args().skip(1))?;
    if args.parent_pid.is_none() {
        if let Ok(value) = std::env::var("LUNAC_AUDIO_PARENT_PID") {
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
            println!("lunac-audio [--port <u16>] [--parent-pid <u32>]");
            std::process::exit(0);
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

// ---------------------------------------------------------------------------
// 握手 / 监听
// ---------------------------------------------------------------------------

fn run() -> Result<(), String> {
    let args = parse_args()?;
    // 系统级单实例互斥体（Windows）：双开会抢同一张 CABLE 虚拟声卡。
    let _instance = single_instance::acquire()?;
    let token = new_token();
    let root = routes::data_root();
    routes::prepare(&root);
    let listener = TcpListener::bind(("127.0.0.1", args.port))
        .map_err(|e| format!("bind 127.0.0.1:{}: {e}", args.port))?;
    // 阻塞监听：空闲零唤醒；停机由一条 dumb loopback 连接唤醒 accept。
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
    spawn_dsp_takeover(root.clone(), shutdown.clone());

    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                if shutdown.load(Ordering::SeqCst) {
                    // Dummy wake-up connection from `request_shutdown`.
                    drop(stream);
                    break;
                }
                let token = token.clone();
                let root = root.clone();
                thread::spawn(move || {
                    if let Err(err) = handle_connection(stream, &token, &root) {
                        eprintln!("lunac-audio: connection: {err}");
                    }
                });
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("lunac-audio: accept: {err}");
                break;
            }
        }
    }

    // 优雅退出：全局音频桥如果还在跑，退出前必须把 Windows 默认播放设备切回
    // 接管前的物理扬声器 —— 否则引擎一停，用户的系统就没有声音了
    // （桥没了、默认设备还指着虚拟声卡）。
    if HANDOVER_ON_EXIT.load(Ordering::SeqCst) {
        // 热更新 / 重启换壳交接：只停桥释放设备句柄，默认输出留在 CABLE 上。
        lunac_core::global_audio::shutdown_for_handover(&root);
    } else {
        // 常规退出：停桥 + 还原 Windows 默认扬声器 / 耳机，保留磁盘上的 audio_mode。
        lunac_core::global_audio::shutdown_keep_mode(&root);
    }
    Ok(())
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

/// 双保险之一：stdin EOF（宿主关掉管道）。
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

/// 双保险之二（主）：父进程句柄阻塞等待，父进程一死立刻触发优雅停机。
///
/// 绝不用 `KILL_ON_JOB_CLOSE`：那种方式会把本进程硬杀，来不及停桥 / 还原默认声卡。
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

    // 单次阻塞等待：零轮询唤醒，父进程（Lunac.exe / lunac-daemon.exe）异常闪退
    // 的毫秒级即被内核唤醒，随后走完整优雅停机。
    thread::spawn(move || {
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
    Path::new(&format!("/proc/{pid}")).exists()
}

// ---------------------------------------------------------------------------
// 启动期全局 DSP 自动接管（从 `lunac-daemon/src/main.rs` 迁入）
// ---------------------------------------------------------------------------

/// DSP 总开关：`lunac_core::tuning::get_json` 的响应形态是 `{ok, error, data}`，
/// 开关在 `data.enabled`（旧实现找 `state.enabled` / 顶层 `enabled` 永远读成 false）。
fn dsp_enabled(root: &Path) -> bool {
    let raw = lunac_core::tuning::get_json(root);
    serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|value| {
            value
                .pointer("/data/enabled")
                .or_else(|| value.pointer("/state/enabled"))
                .or_else(|| value.get("enabled"))
                .and_then(|flag| flag.as_bool())
        })
        .unwrap_or(false)
}

/// 当前是否在播放音乐：以播放器实时快照为准，未起播时回落到持久化的
/// `state/music/music-state.json`。
fn music_playing(root: &Path) -> bool {
    if lunac_core::player::status_snapshot().playing {
        return true;
    }
    lunac_core::hot_config_cache::read_cached_string(&lunac_core::paths::music_state_path(root))
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .pointer("/playback/playing")
                .and_then(|flag| flag.as_bool())
        })
        .unwrap_or(false)
}

/// 启动时同时检查「DSP 开关 == true」与「audio_mode == global」：两者兼备则自动
/// 拉起配对的 16ch 回环桥并把 Windows 默认播放设备切到 CABLE In 16ch，无需用户
/// 再进调音插件切扬声器或去系统声音设置手动切换；否则把上次异常退出可能留在
/// 虚拟声卡上的默认输出恢复回物理扬声器。
fn spawn_dsp_takeover(root: std::path::PathBuf, shutdown: Arc<AtomicBool>) {
    // 开机自启动时引擎往往跑在 Audiosrv / VB-Cable / USB DAC 枚举完成之前，
    // 只调一次 `set_mode` 会直接失败（或者拿 None 挑错设备），然后全局音频就
    // 永远没接管。这里带上有界退避重试（1s→2s→…→5s 封顶）并带上持久化的物理
    // 输出选择；等待期间每 100ms 看一次 shutdown，退出仍然是立即的。
    thread::spawn(move || {
        let enabled = dsp_enabled(&root);
        let global_configured = lunac_core::global_audio::is_global_mode_configured(&root);
        if enabled && global_configured {
            let saved_output = lunac_core::global_audio::saved_selected_output(&root);
            let mut done = false;
            for attempt in 1..=12u32 {
                if shutdown.load(Ordering::SeqCst) {
                    eprintln!("[lunac-audio] auto-enable global DSP cancelled (shutdown) at attempt {attempt}");
                    return;
                }
                match lunac_core::global_audio::set_mode(
                    &root,
                    true,
                    saved_output.as_deref(),
                    None,
                ) {
                    Ok(status) => {
                        eprintln!(
                            "[lunac-audio] auto-enabled global DSP audio on attempt {attempt}/12 (cable={:?}, out={:?})",
                            status.cable_input_name, status.selected_output
                        );
                        done = true;
                        break;
                    }
                    Err(err) => {
                        eprintln!(
                            "[lunac-audio] auto-enable global DSP attempt {attempt}/12 failed ({}): {}",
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
                    if shutdown.load(Ordering::SeqCst) {
                        eprintln!(
                            "[lunac-audio] auto-enable global DSP cancelled (shutdown) while waiting for retry {attempt}"
                        );
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                    waited_ms += 100;
                }
            }
            if !done {
                eprintln!("[lunac-audio] auto-enable global DSP gave up after 12 attempts");
            }
        } else {
            let _ = lunac_core::global_audio::recover_default_output_on_startup(&root);
        }
    });
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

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
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
    };

    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut parts = headers.lines().next().unwrap_or("").split_whitespace();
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
    Ok(HttpRequest {
        method,
        target,
        headers,
        body,
    })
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
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request body too large",
            ));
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

/// Restore blocking mode on an accepted socket (mirrors `lunac-daemon`).
fn prepare_accepted_stream(stream: &TcpStream) -> io::Result<()> {
    stream.set_nonblocking(false)
}

fn handle_connection(mut stream: TcpStream, token: &str, root: &Path) -> io::Result<()> {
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

    if request.method == "OPTIONS" {
        stream.write_all(cors_preflight_response().as_bytes())?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    // 免鉴权探活：拉起方 / 总指挥用它确认引擎已就绪，不携带 token。
    if request.method == "GET" && path == "/health" {
        write_response(
            &mut stream,
            "200 OK",
            r#"{"ok":true,"status":"ready","service":"lunac-audio"}"#,
        )?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    if !authorized(&request.headers, token) {
        write_response(&mut stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
    }

    // 优雅退出 / 热更交接入口。`{"handover":true}` = 只停桥不还原默认输出。
    if request.method == "POST" && path == "/shutdown" {
        let handover = serde_json::from_slice::<serde_json::Value>(&request.body)
            .ok()
            .and_then(|value| {
                value
                    .get("handover")
                    .and_then(serde_json::Value::as_bool)
            })
            .unwrap_or(false);
        HANDOVER_ON_EXIT.store(handover, Ordering::SeqCst);
        write_response(&mut stream, "200 OK", r#"{"ok":true}"#)?;
        stream.shutdown(Shutdown::Both).ok();
        if let Some(signal) = SHUTDOWN_SIGNAL.get() {
            request_shutdown(signal, SHUTDOWN_PORT.load(Ordering::SeqCst));
        }
        return Ok(());
    }

    // 空闲判定：既没在放音乐、也没开全局调音 ⇒ 休眠候选（可被宿主安全回收）。
    if request.method == "GET" && path == "/api/audio/idle" {
        let playing = music_playing(root);
        let dsp = dsp_enabled(root);
        // P0-1：独立麦克风管线正在跑（单独开麦 / 听着变声试听）时也必须算「忙」，
        // 否则 30 秒后空闲看门狗会把 lunac-audio 杀掉，麦直接断。
        let mic_running = lunac_core::mic_pipeline::is_running();
        let body = json!({
            "ok": true,
            "idle": !playing && !dsp && !mic_running,
            "playing": playing,
            "dspEnabled": dsp,
            "micRunning": mic_running,
        })
        .to_string();
        write_response(&mut stream, "200 OK", &body)?;
        stream.shutdown(Shutdown::Both).ok();
        return Ok(());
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
