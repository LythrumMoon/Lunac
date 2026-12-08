//! 预览区终端（Windows）。
//!
//! 口径（用户 2026-11-15：预览区做成「小 VSCode」，里面要有终端）：
//!   · **优先真伪终端**：`CreatePseudoConsole` + 子进程（`powershell`：`pwsh` →
//!     `powershell.exe`；`cmd`：`cmd.exe /K`），这样 `cd` / 交互式程序 / 颜色都能用；
//!   · **伪终端不可用时降级为管道模式**：shell 的 stdin/stdout 走匿名管道，
//!     逐行执行、状态（cwd / 变量）在同一进程里保留。功能少一截（没有全屏交互程序），
//!     但任何 Windows 都能跑；界面上的标签会如实写「管道模式」。
//!     （本机就是这一档：`CreatePseudoConsole` 在这台机器的 Windows 11 26100/26200 上
//!     直接返回 `0x80070006`（ERROR_INVALID_HANDLE），用纯 PowerShell P/Invoke 复现，
//!     与调用方式无关 —— 见 docs/todo.md M5z-补71。）
//!   · **cwd = 沙箱盘**（与 agent 同一个受控工作目录），终端里改的文件和 AI 看到的是同一份；
//!   · **单向缓冲**：输出由后台线程读进环形缓冲，Dart 每 120 ms 轮询一次
//!     （C ABI 不能从工作线程回调进 Flutter engine，只能轮询）；
//!   · 最多同时 8 个终端会话（默认 `id = default`）；同号重开前先干净关掉。
//!
//! 为什么手写而不用 `portable-pty`：本机 cargo registry 没有它的缓存（离线拉不到），
//! 而 ConPTY 只需要 5 个 API，手写比引一个新依赖更可控。

use std::collections::VecDeque;

/// 未完成的 UTF-8 尾巴：整块解码前把它留到下一轮，避免半个汉字变成乱码方块。
fn incomplete_tail(bytes: &[u8]) -> usize {
    let n = bytes.len();
    for back in 1..=core::cmp::min(3, n) {
        let byte = bytes[n - back];
        if byte < 0x80 {
            // ASCII：末尾完整，不用留。
            return 0;
        }
        if (0x80..=0xBF).contains(&byte) {
            // 续字节：继续往前找开头字节。
            continue;
        }
        let need = match byte {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return 0,
        };
        return if back < need { back } else { 0 };
    }
    0
}

/// 从缓冲区取走全部输出（排空），末尾不完整的 UTF-8 序列留到下一轮。
fn drain_utf8(buffer: &std::sync::Mutex<VecDeque<u8>>) -> String {
    let mut guard = buffer.lock().unwrap_or_else(|error| error.into_inner());
    let mut all: Vec<u8> = guard.drain(..).collect();
    let keep = incomplete_tail(&all);
    if keep > 0 {
        for byte in all.split_off(all.len() - keep) {
            guard.push_back(byte);
        }
    }
    drop(guard);
    String::from_utf8_lossy(&all).into_owned()
}

#[cfg(windows)]
pub use imp::{
    list_sessions_json, read_json, read_session_json, resize_json, shutdown, start_json,
    stop_json, stop_session_json, write_json,
};

#[cfg(windows)]
mod imp {
    use std::collections::{HashMap, VecDeque};
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use serde_json::{json, Value};
    use windows::core::{Error as WinError, BOOL, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows::Win32::System::Console::{
        ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
        GetExitCodeProcess, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        CREATE_NO_WINDOW,
        EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    };

    /// 输出缓冲上限（超出丢最早的）：Dart 每 120 ms 排空一次，正常远到不了这里。
    const MAX_PENDING_BYTES: usize = 256 * 1024;

    /// ConPTY 子进程启动后观察窗口：无交互会话里 ConPTY 会「建成功、进程秒退」，
    /// 这段时间内进程退出就认为伪终端不可用。
    const CONPTY_PROBE_MS: u32 = 40;

    /// `WaitForSingleObject` 的超时返回码（`windows` crate 暴露为 `WAIT_EVENT`）。
    const WAIT_TIMEOUT: windows::Win32::Foundation::WAIT_EVENT =
        windows::Win32::Foundation::WAIT_TIMEOUT;

    // ── 句柄所有权（P1-16）─────────────────────────────────────────────
    //
    // 旧实现把裸 `HANDLE` 存进 `Term`：`write_json` 在锁里取出句柄、放锁、再 `WriteFile`，
    // 而另一个线程此时可以 `stop_json` → `close()` → `CloseHandle`。句柄被回收后
    // 那个数字可能立刻被系统发给别的对象，「写到别人的输入管道里」是真实发生过的
    // 一类事故（Windows 句柄复用周期极短）。
    //
    // 现在句柄由 [`OwnedHandle`] / [`OwnedPseudoConsole`] 独占，`Term` 里存 `Arc`：
    //   · `Arc` 保证「还有人要用」时 `Drop` 不会关它（clone 出去的那份仍有效）；
    //   · 内部 `Mutex<Option<HANDLE>>` 让 `close()` 与正在用的那次调用**互斥** ——
    //     任何一次读写要么完整执行完，要么看到 `None` 得到「终端已关闭」的干净错误。
    //
    // 这两个包装只在本模块用，所以是私有类型。

    /// 拥有一个 Win32 `HANDLE` 的 RAII 包装（`Arc` 共享）。
    struct OwnedHandle {
        /// `None` = 已关闭。持锁期间句柄一定有效 —— 这是与 `close()` 的互斥点。
        slot: Mutex<Option<HANDLE>>,
    }

    // 句柄本身是进程级对象，不属于某个线程；`Mutex` 已保证并发访问安全。
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl OwnedHandle {
        fn new(handle: HANDLE) -> Arc<Self> {
            Arc::new(Self {
                slot: Mutex::new(Some(handle)),
            })
        }

        /// 拿句柄做一件事。已关闭 ⇒ `Err`（调用方据此回一句可读的错，而不是写进野句柄）。
        fn with<T>(&self, use_handle: impl FnOnce(HANDLE) -> T) -> Result<T, String> {
            let guard = self.slot.lock().unwrap_or_else(|error| error.into_inner());
            match guard.as_ref() {
                Some(handle) => Ok(use_handle(*handle)),
                None => Err("终端已关闭".to_string()),
            }
        }

        /// 不解锁、直接拿原值（**只给读者线程自己那条连接用**：它必须在阻塞
        /// `ReadFile` 期间不持锁，否则 `close()` 会被卡住读到数据为止）。
        /// 读者线程与关闭方由 `close()` 里「先等线程结束再关」的次序保证不并发。
        fn raw(&self) -> Option<HANDLE> {
            let guard = self.slot.lock().unwrap_or_else(|error| error.into_inner());
            *guard
        }

        /// 关掉（幂等：第二次调用什么都不做）。不持锁即可调用。
        fn close(&self) {
            let mut guard = self.slot.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(handle) = guard.take() {
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // 最后一个 `Arc`：`get_mut` 不需要加锁，也没有并发调用方了。
            let slot = self.slot.get_mut().unwrap_or_else(|error| error.into_inner());
            if let Some(handle) = slot.take() {
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    /// 拥有一个 `HPCON`（伪终端会话句柄）的 RAII 包装（`Arc` 共享）。
    /// 语义与 [`OwnedHandle`] 一致：`resize` 与 `close` 互斥。
    struct OwnedPseudoConsole {
        slot: Mutex<Option<HPCON>>,
    }

    unsafe impl Send for OwnedPseudoConsole {}
    unsafe impl Sync for OwnedPseudoConsole {}

    impl OwnedPseudoConsole {
        fn new(pty: HPCON) -> Arc<Self> {
            Arc::new(Self {
                slot: Mutex::new(Some(pty)),
            })
        }

        fn with<T>(&self, use_pty: impl FnOnce(HPCON) -> T) -> Result<T, String> {
            let guard = self.slot.lock().unwrap_or_else(|error| error.into_inner());
            match guard.as_ref() {
                Some(pty) => Ok(use_pty(*pty)),
                None => Err("终端已关闭".to_string()),
            }
        }

        fn close(&self) {
            let mut guard = self.slot.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(pty) = guard.take() {
                unsafe {
                    ClosePseudoConsole(pty);
                }
            }
        }
    }

    impl Drop for OwnedPseudoConsole {
        fn drop(&mut self) {
            let slot = self.slot.get_mut().unwrap_or_else(|error| error.into_inner());
            if let Some(pty) = slot.take() {
                unsafe {
                    ClosePseudoConsole(pty);
                }
            }
        }
    }

    struct Term {
        /// 伪终端句柄；`None` = 管道模式。
        pty: Option<Arc<OwnedPseudoConsole>>,
        input: Arc<OwnedHandle>,
        output: Arc<OwnedHandle>,
        process: Arc<OwnedHandle>,
        buffer: Arc<Mutex<VecDeque<u8>>>,
        alive: Arc<AtomicBool>,
        reader: Option<thread::JoinHandle<()>>,
        /// `conpty` / `pipes`（界面据此显示能力边界）。
        mode: &'static str,
        /// `powershell` / `cmd`（CMD-072：同一套会话池支持两种 shell）。
        shell: &'static str,
        /// 子进程 PID（`list_sessions_json` 会上报，便于外部诊断）。
        pid: u32,
        /// 启动时的工作目录（绝对路径，回显给界面）。
        cwd: String,
    }

    // 句柄的线程安全已由 `OwnedHandle` / `OwnedPseudoConsole` 内部保证，
    // `Term` 本身只是这些 `Arc` 的容器。
    unsafe impl Send for Term {}

    /// 默认会话号（旧接口全部落到它上面）。
    const DEFAULT_SESSION_ID: &str = "default";
    /// 同时最多保留多少个终端会话。
    const MAX_SESSIONS: usize = 8;

    /// 多会话终端：键是调用方给的 `id`。旧版的单槽位语义由 `default` 保持。
    ///
    /// 用 `OnceLock` 而不是 `Mutex<HashMap>::new()`：后者在当前工具链里不是
    /// `const fn`，不能在 `static` 初始化器里直接调用。
    static TERMS: std::sync::OnceLock<Mutex<HashMap<String, Term>>> = std::sync::OnceLock::new();

    fn terms() -> &'static Mutex<HashMap<String, Term>> {
        TERMS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// 取会话号（缺省 / 空白都落到 `default`）。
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

    /// 读者线程的主体：一直读输出端，直到管道断开。
    ///
    /// 读的是 `Arc<OwnedHandle>`（不是裸句柄）：即使主线程已把 `Term` 从槽里摘掉，
    /// 这个 `Arc` 也保证句柄值不会被 `Drop` 回收；真正的 `CloseHandle` 由 `close()`
    /// 在本线程 `is_finished()` 之后才做。
    fn read_loop(handle: Arc<OwnedHandle>, buffer: Arc<Mutex<VecDeque<u8>>>, alive: Arc<AtomicBool>) {
        let mut chunk = [0u8; 8192];
        loop {
            let Some(raw) = handle.raw() else {
                alive.store(false, Ordering::SeqCst);
                break;
            };
            let mut read = 0u32;
            let ok = unsafe { ReadFile(raw, Some(&mut chunk), Some(&mut read), None) };
            if ok.is_err() || read == 0 {
                alive.store(false, Ordering::SeqCst);
                break;
            }
            let mut guard = buffer.lock().unwrap_or_else(|error| error.into_inner());
            guard.extend(&chunk[..read as usize]);
            while guard.len() > MAX_PENDING_BYTES {
                guard.pop_front();
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn program_files_path(relative: &str) -> Option<PathBuf> {
        let root = std::env::var("ProgramFiles").ok()?;
        let path = PathBuf::from(root).join(relative);
        path.is_file().then_some(path)
    }

    fn system32_path(relative: &str) -> Option<PathBuf> {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let path = PathBuf::from(root).join("System32").join(relative);
        path.is_file().then_some(path)
    }

    /// shell 归一化（Bug 8）：`cmd` / `cmd.exe`（大小写不敏感）⇒ `cmd`，
    /// `powershell` / `pwsh` / `powershell.exe` ⇒ `powershell`，
    /// **其余（缺省 / 空 / 未知）一律落到 `cmd`** —— 用户要的是 Windows 原生
    /// `cmd.exe` 体验，默认值不再是 PowerShell。
    fn normalize_shell(value: Option<&str>) -> &'static str {
        match value.map(str::trim) {
            Some(raw) if raw.eq_ignore_ascii_case("powershell") => "powershell",
            Some(raw) if raw.eq_ignore_ascii_case("powershell.exe") => "powershell",
            Some(raw) if raw.eq_ignore_ascii_case("pwsh") => "powershell",
            Some(raw) if raw.eq_ignore_ascii_case("pwsh.exe") => "powershell",
            _ => "cmd",
        }
    }

    /// 伪终端 / 管道模式用的 PowerShell：pwsh → Windows PowerShell。
    ///
    /// 带 `-NoExit`：ConPTY 下没有「交互式输入」的判定，进程必须自己赖着不退出。
    fn powershell_shell() -> Option<(PathBuf, String)> {
        let candidates = [
            program_files_path("PowerShell\\7\\pwsh.exe"),
            system32_path("WindowsPowerShell\\v1.0\\powershell.exe"),
        ];
        if let Some(exe) = candidates.into_iter().flatten().next() {
            // 输出强制 UTF-8：中文系统的控制台默认是 OEM 代码页（GBK）。
            let command = format!(
                "\"{}\" -NoLogo -NoExit -Command \"[Console]::OutputEncoding=[Text.Encoding]::UTF8\"",
                exe.display()
            );
            return Some((exe, command));
        }
        None
    }

    /// `cmd.exe` 的启动命令行（Bug 8）：只带 `/K`。
    ///
    /// 曾经的 `/Q /K chcp 65001>nul` 被去掉了：`/Q` 关掉命令回显后，用户敲的键
    /// 在界面上根本看不见（像「终端不能输入」）；`chcp` 又顶掉了 cmd.exe 的
    /// 原生开头。现在启动后就是真正的 `cmd.exe`：先打 `Microsoft Windows [版本 …]`
    /// 横幅和 `C:\...>` 提示符，输入逐字回显、回车后打命令本身。
    fn cmd_shell() -> (PathBuf, String) {
        let exe = system32_path("cmd.exe")
            .unwrap_or_else(|| PathBuf::from("C:\\Windows\\System32\\cmd.exe"));
        let command = format!("\"{}\" /K", exe.display());
        (exe, command)
    }

    /// 伪终端模式用的 shell（CMD-072：`powershell` / `cmd` 二选一）。
    fn conpty_shell(shell: &str) -> Option<(PathBuf, String)> {
        if shell == "cmd" {
            return Some(cmd_shell());
        }
        powershell_shell()
    }

    /// 管道模式用的 shell：`cmd.exe /K` 或 PowerShell（stdin 逐行读）。
    ///
    /// 管道档没有伪终端，shell 必须自己从 stdin 读命令 —— 两者都满足；
    /// 提示符（`D:\…>` / `PS D:\…>`）与输入回显会自己打出来。
    fn pipe_shell(shell: &str) -> (PathBuf, String) {
        if shell == "cmd" {
            return cmd_shell();
        }
        powershell_shell().unwrap_or_else(cmd_shell)
    }

    /// 起一个终端会话。
    ///
    /// 入参可带 `id`（缺省 `default`）、`cwd`、`cols` / `rows`、`shell`（`powershell` / `cmd`）。
    /// 同号会话已在运行 ⇒ 先干净关掉再替换（不把旧进程留在后台）；
    /// 会话数上限 8 个，满了拒绝新号（同号替换不受影响）。
    pub fn start_json(json_text: &str, exe_root: &Path) -> String {
        let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
        let id = session_id_from(&value);
        let shell = normalize_shell(value.get("shell").and_then(Value::as_str));
        // 机器上真没有 PowerShell 就如实落到 cmd，别在响应里谎报 shell。
        let shell = if shell == "powershell" && powershell_shell().is_none() {
            "cmd"
        } else {
            shell
        };
        let cols = value
            .get("cols")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(20, 400) as i16;
        let rows = value
            .get("rows")
            .and_then(Value::as_u64)
            .unwrap_or(30)
            .clamp(5, 200) as i16;

        let default_cwd = {
            let (dir, _) = crate::sandbox::preview_root(exe_root);
            if dir.is_dir() {
                dir
            } else {
                crate::sandbox::prepare(exe_root).unwrap_or_else(|_| exe_root.to_path_buf())
            }
        };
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
            _ => default_cwd,
        };
        let cwd_text = cwd.to_string_lossy().to_string();

        let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
        // 同号会话：先关掉旧的（无论活着还是已退出），保证「替换」是干净的。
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

        let mut warning = String::new();
        let started = if std::env::var("LUNAC_TERMINAL_PIPES").ok().as_deref() == Some("1") {
            // Deterministic test / CI path: skip ConPTY, use the pipe shell.
            start_pipes(&cwd, shell)
        } else {
            match start_conpty(cols, rows, &cwd, shell) {
                Ok(term) => {
                    if conpty_died_immediately(&term) {
                        // 伪终端「建成功、进程秒退」：在无交互会话里 ConPTY 会静默失败。
                        // 必须拆掉这具尸体再走管道档，否则用户刚打开终端就看到「进程已退出」。
                        warning = "伪终端启动后立即退出，已改用管道模式".into();
                        close(term);
                        start_pipes(&cwd, shell)
                    } else {
                        Ok(term)
                    }
                }
                Err(reason) => {
                    warning = reason;
                    start_pipes(&cwd, shell)
                }
            }
        };
        match started {
            Ok(term) => {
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
                    "error": ""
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

    /// 伪终端档：ConPTY + 子进程。
    fn start_conpty(cols: i16, rows: i16, cwd: &Path, shell: &'static str) -> Result<Term, String> {
        let Some((exe, command_line)) = conpty_shell(shell) else {
            return Err("找不到 PowerShell，已改用管道模式".into());
        };
        unsafe {
            let mut input_read = HANDLE(std::ptr::null_mut());
            let mut input_write = HANDLE(std::ptr::null_mut());
            let mut output_read = HANDLE(std::ptr::null_mut());
            let mut output_write = HANDLE(std::ptr::null_mut());
            if CreatePipe(&mut input_read, &mut input_write, None, 0).is_err() {
                return Err("创建输入管道失败".into());
            }
            if CreatePipe(&mut output_read, &mut output_write, None, 0).is_err() {
                let _ = CloseHandle(input_read);
                let _ = CloseHandle(input_write);
                return Err("创建输出管道失败".into());
            }
            let pty = match CreatePseudoConsole(
                COORD { X: cols, Y: rows },
                input_read,
                output_write,
                0,
            ) {
                Ok(pty) => pty,
                Err(error) => {
                    let _ = CloseHandle(input_read);
                    let _ = CloseHandle(input_write);
                    let _ = CloseHandle(output_read);
                    let _ = CloseHandle(output_write);
                    return Err(format!("系统不支持伪终端：{error}"));
                }
            };
            // 这两端已经交给伪终端，父进程不再持有。
            let _ = CloseHandle(input_read);
            let _ = CloseHandle(output_write);

            // 属性表：先问大小，再按 usize 对齐分配（只保证 1 字节对齐的缓冲不能直接用）。
            let mut attribute_size = 0usize;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut attribute_size);
            let unit = size_of::<usize>();
            let units = attribute_size.div_ceil(unit).max(1);
            let mut attribute_storage = vec![0usize; units];
            let attributes =
                LPPROC_THREAD_ATTRIBUTE_LIST(attribute_storage.as_mut_ptr() as *mut c_void);
            if InitializeProcThreadAttributeList(Some(attributes), 1, None, &mut attribute_size)
                .is_err()
            {
                let _ = CloseHandle(input_write);
                let _ = CloseHandle(output_read);
                ClosePseudoConsole(pty);
                return Err("初始化进程属性失败".into());
            }
            let updated = UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(pty.0 as *const c_void),
                size_of::<HPCON>(),
                None,
                None,
            );

            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attributes;

            let shell_wide = wide(&exe.to_string_lossy());
            let mut command_wide = wide(&command_line);
            let cwd_wide = wide(&cwd.to_string_lossy());
            let mut info: PROCESS_INFORMATION = zeroed();
            let created = if updated.is_ok() {
                CreateProcessW(
                    PCWSTR(shell_wide.as_ptr()),
                    Some(PWSTR(command_wide.as_mut_ptr())),
                    None,
                    None,
                    false,
                    EXTENDED_STARTUPINFO_PRESENT,
                    None,
                    PCWSTR(cwd_wide.as_ptr()),
                    &startup.StartupInfo,
                    &mut info,
                )
            } else {
                Err(WinError::from_win32())
            };
            DeleteProcThreadAttributeList(attributes);

            if let Err(error) = created {
                let _ = CloseHandle(input_write);
                let _ = CloseHandle(output_read);
                ClosePseudoConsole(pty);
                return Err(format!("启动 shell 失败：{error}"));
            }
            let _ = CloseHandle(info.hThread);
            Ok(build_term(
                Some(pty),
                input_write,
                output_read,
                info.hProcess,
                info.dwProcessId,
                cwd,
                "conpty",
                shell,
            ))
        }
    }

    /// 探测刚起的 ConPTY 子进程是否「秒退」。
    ///
    /// 无交互 / 无桌面会话里 `CreatePseudoConsole` 会返回句柄，子进程却立刻退出，
    /// 界面随后就显示「进程已退出」。这里等 [`CONPTY_PROBE_MS`]：
    /// 返回 `true` 表示进程在窗口期内结束（或已退出但还没回收），调用方应拆掉它改走管道档。
    fn conpty_died_immediately(term: &Term) -> bool {
        let waited = term
            .process
            .with(|handle| unsafe { WaitForSingleObject(handle, CONPTY_PROBE_MS) });
        let Ok(code) = waited else {
            // 句柄已关：进程肯定不在了，但那是别的原因，不必再回退。
            return false;
        };
        if code == WAIT_TIMEOUT {
            return false;
        }
        // 返回 WAIT_OBJECT_0 说明进程在窗口期内结束（headless 会话里 ConPTY 就是这样静默失败）。
        if let Ok(handle) = term.process.with(|value| value) {
            let mut exit_code = 0u32;
            let _ = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        }
        true
    }

    /// 管道档：shell 的 stdin/stdout 走匿名管道（逐行执行，状态保留）。
    fn start_pipes(cwd: &Path, shell: &'static str) -> Result<Term, String> {
        let (exe, command_line) = pipe_shell(shell);
        // 子进程要继承这两端，其余句柄不继承。
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: BOOL(1),
        };
        unsafe {
            let mut stdin_read = HANDLE(std::ptr::null_mut());
            let mut stdin_write = HANDLE(std::ptr::null_mut());
            let mut stdout_read = HANDLE(std::ptr::null_mut());
            let mut stdout_write = HANDLE(std::ptr::null_mut());
            if CreatePipe(&mut stdin_read, &mut stdin_write, Some(&attributes), 0).is_err() {
                return Err("创建输入管道失败".into());
            }
            if CreatePipe(&mut stdout_read, &mut stdout_write, Some(&attributes), 0).is_err() {
                let _ = CloseHandle(stdin_read);
                let _ = CloseHandle(stdin_write);
                return Err("创建输出管道失败".into());
            }
            let mut startup: STARTUPINFOW = zeroed();
            startup.cb = size_of::<STARTUPINFOW>() as u32;
            startup.dwFlags = STARTF_USESTDHANDLES;
            startup.hStdInput = stdin_read;
            startup.hStdOutput = stdout_write;
            startup.hStdError = stdout_write;

            let shell_wide = wide(&exe.to_string_lossy());
            let mut command_wide = wide(&command_line);
            let cwd_wide = wide(&cwd.to_string_lossy());
            let mut info: PROCESS_INFORMATION = zeroed();
            let created = CreateProcessW(
                PCWSTR(shell_wide.as_ptr()),
                Some(PWSTR(command_wide.as_mut_ptr())),
                None,
                None,
                true,
                CREATE_NO_WINDOW,
                None,
                PCWSTR(cwd_wide.as_ptr()),
                &startup,
                &mut info,
            );
            // 子进程已经拿到这两端，父进程的副本关掉。
            let _ = CloseHandle(stdin_read);
            let _ = CloseHandle(stdout_write);

            if let Err(error) = created {
                let _ = CloseHandle(stdin_write);
                let _ = CloseHandle(stdout_read);
                return Err(format!("启动 shell 失败：{error}"));
            }
            let _ = CloseHandle(info.hThread);
            Ok(build_term(
                None,
                stdin_write,
                stdout_read,
                info.hProcess,
                info.dwProcessId,
                cwd,
                "pipes",
                shell,
            ))
        }
    }

    fn build_term(
        pty: Option<HPCON>,
        input: HANDLE,
        output: HANDLE,
        process: HANDLE,
        pid: u32,
        cwd: &Path,
        mode: &'static str,
        shell: &'static str,
    ) -> Term {
        let buffer = Arc::new(Mutex::new(VecDeque::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let input = OwnedHandle::new(input);
        let output = OwnedHandle::new(output);
        let process = OwnedHandle::new(process);
        let reader = {
            let buffer = Arc::clone(&buffer);
            let alive = Arc::clone(&alive);
            // 读者线程拿到的是 `Arc`：主线程随后即使把 `Term` 摘出槽位，
            // `Drop` 也不会关掉这个句柄（真正的关闭点在 `close()`）。
            let read_handle = Arc::clone(&output);
            thread::spawn(move || read_loop(read_handle, buffer, alive))
        };
        Term {
            pty: pty.map(OwnedPseudoConsole::new),
            input,
            output,
            process,
            buffer,
            alive,
            reader: Some(reader),
            mode,
            shell,
            pid,
            cwd: cwd.to_string_lossy().to_string(),
        }
    }

    fn close(mut term: Term) {
        // 先关伪终端：它的输出端一断，读者线程的 `ReadFile` 就会返回。
        if let Some(pty) = term.pty.take() {
            pty.close();
        }
        // 子进程：先终止再放句柄（`TerminateProcess` 之后进程对象仍可用到关句柄为止）。
        let _ = term
            .process
            .with(|handle| unsafe { TerminateProcess(handle, 0) });
        term.process.close();
        term.input.close();
        if let Some(reader) = term.reader.take() {
            let mut waited = std::time::Duration::ZERO;
            while !reader.is_finished() && waited < std::time::Duration::from_secs(2) {
                std::thread::sleep(std::time::Duration::from_millis(10));
                waited += std::time::Duration::from_millis(10);
            }
            if reader.is_finished() {
                let _ = reader.join();
                term.output.close();
            }
            // 读者线程卡住时**不关**输出句柄：让它随进程退出回收，
            // 总好过和阻塞中的 `ReadFile` 抢同一个句柄。
        }
    }

    /// 往终端写一串字符（按键 / 粘贴 / 整行命令）。
    ///
    /// 管道模式下 shell 不会回显输入（`/Q`），所以这里把写出去的字节也放进缓冲，
    /// 让界面看到的顺序和真终端一致（提示符 → 命令 → 输出）。
    ///
    /// **放锁后才写**（P1-16）：这里 `clone` 的是输入句柄的 `Arc`，不是裸句柄值。
    /// 全局锁只用来取一份句柄所有权，`WriteFile` 全程在锁外跑 —— 期间
    /// `stop_json` 可以正常进锁、摘走 `Term`，但它 `close()` 时要等这次写完之后
    /// 才能关句柄（`OwnedHandle` 内部那把锁），所以写不会落到已回收的句柄上。
    pub fn write_json(json_text: &str) -> String {
        let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
        let id = session_id_from(&value);
        let data = value
            .get("data")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let (input, echo_buffer, missing) = {
            let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            match sessions.get(&id) {
                Some(term) if term.alive.load(Ordering::SeqCst) => (
                    Some(Arc::clone(&term.input)),
                    (term.mode == "pipes").then(|| Arc::clone(&term.buffer)),
                    false,
                ),
                Some(_) => (None, None, false),
                None => (None, None, true),
            }
        };
        if missing {
            return error_json(&format!("会话不存在：{id}"));
        }
        let Some(input) = input else {
            return error_json("终端没有在运行");
        };
        if data.is_empty() {
            return json!({ "ok": true, "id": id, "error": "" }).to_string();
        }
        // 管道模式下 xterm.js 回车发的是裸 `\r`，但 cmd.exe / PowerShell 读 stdin 管道必须见到 `\r\n` 才执行。
        let normalized: String;
        let bytes = if echo_buffer.is_some() && data.contains('\r') {
            normalized = data.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
            normalized.as_bytes()
        } else {
            data.as_bytes()
        };
        // 阻塞写：一次按键只有几个字节，管道几乎不会满。
        let written = input.with(|handle| {
            let mut written = 0u32;
            let result = unsafe { WriteFile(handle, Some(bytes), Some(&mut written), None) };
            (result, written)
        });
        match written {
            Ok((Ok(()), _)) => {
                if let Some(buffer) = echo_buffer {
                    let mut guard = buffer.lock().unwrap_or_else(|error| error.into_inner());
                    guard.extend(bytes);
                }
                json!({ "ok": true, "id": id, "error": "" }).to_string()
            }
            Ok((Err(error), _)) => error_json(&format!("写入终端失败：{error}")),
            Err(reason) => error_json(&format!("写入终端失败：{reason}")),
        }
    }

    /// 改终端尺寸（面板缩放时调；管道模式没有这个概念，直接返回成功）。
    ///
    /// 未知会话号报错；`default` 不存在时保持旧行为（`ok:true`，无终端不算失败）。
    pub fn resize_json(json_text: &str) -> String {
        let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
        let id = session_id_from(&value);
        let cols = value
            .get("cols")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(20, 400) as i16;
        let rows = value
            .get("rows")
            .and_then(Value::as_u64)
            .unwrap_or(30)
            .clamp(5, 200) as i16;
        let (pty, missing) = {
            let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            match sessions.get(&id) {
                Some(term) if term.alive.load(Ordering::SeqCst) => {
                    (term.pty.as_ref().map(Arc::clone), false)
                }
                Some(_) => (None, false),
                None => (None, true),
            }
        };
        if missing && id != DEFAULT_SESSION_ID {
            return error_json(&format!("会话不存在：{id}"));
        }
        let Some(pty) = pty else {
            return json!({ "ok": true, "id": id, "error": "" }).to_string();
        };
        // 同样是 `Arc`：`ResizePseudoConsole` 在锁外跑，`close()` 只能在其后关句柄。
        match pty.with(|handle| unsafe { ResizePseudoConsole(handle, COORD { X: cols, Y: rows }) }) {
            Ok(Ok(())) => json!({ "ok": true, "id": id, "error": "" }).to_string(),
            Ok(Err(error)) => error_json(&format!("调整终端尺寸失败：{error}")),
            Err(reason) => error_json(&format!("调整终端尺寸失败：{reason}")),
        }
    }

    /// 取走某个会话待显示的输出（排空）。`alive=false` 表示 shell 已经退出。
    pub fn read_session_json(id: &str) -> String {
        let id = normalize_id(id);
        let found = {
            let sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            sessions.get(&id).map(|term| {
                (
                    Arc::clone(&term.buffer),
                    term.alive.load(Ordering::SeqCst),
                    term.mode,
                    term.pid,
                    term.cwd.clone(),
                )
            })
        };
        let Some((buffer, alive, mode, pid, cwd)) = found else {
            // 旧接口落在 `default` 上：没有终端时回「空输出」而不是错误。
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
        let data = super::drain_utf8(&buffer);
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

    /// 默认会话的旧接口（100% 向后兼容）。
    pub fn read_json() -> String {
        read_session_json(DEFAULT_SESSION_ID)
    }

    /// 关掉某个会话（关标签 / 重新开始前）。未知会话号报错。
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
            // 旧接口落在 `default` 上：本来就没有终端时也返回成功。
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

    /// 默认会话的旧接口（100% 向后兼容）。
    pub fn stop_json() -> String {
        stop_session_json(DEFAULT_SESSION_ID)
    }

    /// 列出所有会话：`{ok, sessions:[{id,pid,cwd,alive,mode}]}`（按 id 排序）。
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

    /// 宿主退出：把所有会话都干净关掉（子进程不留在后台）。
    pub fn shutdown() {
        let terms: Vec<Term> = {
            let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
            sessions.drain().map(|(_, term)| term).collect()
        };
        for term in terms {
            close(term);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::Value;
        use std::time::{Duration, Instant};

        /// 不真正起 shell 的会话壳：只验证会话表的记账 / 上限 / 未知号报错。
        fn fake_term(pid: u32, cwd: &str) -> Term {
            Term {
                pty: None,
                input: OwnedHandle::new(HANDLE(std::ptr::null_mut())),
                output: OwnedHandle::new(HANDLE(std::ptr::null_mut())),
                process: OwnedHandle::new(HANDLE(std::ptr::null_mut())),
                buffer: Arc::new(Mutex::new(VecDeque::new())),
                alive: Arc::new(AtomicBool::new(true)),
                reader: None,
                mode: "pipes",
                shell: "powershell",
                pid,
                cwd: cwd.to_string(),
            }
        }

        /// CMD-070A：多会话记账、8 个上限、未知会话号报错、旧默认接口兼容。
        #[test]
        fn multi_session_bookkeeping_and_unknown_ids() {
            shutdown();
            {
                let mut sessions = terms().lock().unwrap_or_else(|error| error.into_inner());
                for index in 0..MAX_SESSIONS {
                    sessions.insert(
                        format!("s{index}"),
                        fake_term(1000 + index as u32, "C:\\tmp"),
                    );
                }
            }

            let listed: Value = serde_json::from_str(&list_sessions_json()).unwrap();
            assert_eq!(listed["ok"], true);
            let items = listed["sessions"].as_array().unwrap();
            assert_eq!(items.len(), MAX_SESSIONS, "8 个会话都要列出来");
            assert_eq!(items[0]["id"], "s0");
            assert_eq!(items[7]["id"], "s7");
            assert_eq!(items[0]["pid"].as_u64().unwrap(), 1000);
            assert_eq!(items[0]["alive"], true);
            assert_eq!(items[0]["mode"], "pipes");
            assert_eq!(items[0]["shell"], "powershell");

            // 满员 ⇒ 新会话号被拒（同号替换不受影响）。
            let root = std::env::temp_dir().join("lunac-terminal-sessions");
            let _ = std::fs::create_dir_all(&root);
            let full: Value =
                serde_json::from_str(&start_json(r#"{"id":"overflow"}"#, &root)).unwrap();
            assert_eq!(full["ok"], false);
            assert_eq!(full["id"], "overflow");
            assert!(full["error"].as_str().unwrap().contains("8"));

            let read: Value = serde_json::from_str(&read_session_json("s0")).unwrap();
            assert_eq!(read["ok"], true);
            assert_eq!(read["id"], "s0");
            assert_eq!(read["alive"], true);

            // 未知会话号：读 / 写 / 改尺寸 / 停都要如实报错。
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
                assert!(
                    parsed["error"].as_str().unwrap().contains("不存在"),
                    "{label} 的错误应说明会话不存在：{parsed}"
                );
            }

            // 停掉一个：列表少一个，重复停报错。
            let stopped: Value = serde_json::from_str(&stop_session_json("s0")).unwrap();
            assert_eq!(stopped["stopped"], true);
            let listed: Value = serde_json::from_str(&list_sessions_json()).unwrap();
            assert_eq!(listed["sessions"].as_array().unwrap().len(), MAX_SESSIONS - 1);
            let again: Value = serde_json::from_str(&stop_session_json("s0")).unwrap();
            assert_eq!(again["ok"], false);

            // 旧默认接口的向后兼容：没有默认会话时读 / 停都算成功。
            let legacy_read: Value = serde_json::from_str(&read_json()).unwrap();
            assert_eq!(legacy_read["ok"], true);
            assert_eq!(legacy_read["alive"], false);
            let legacy_stop: Value = serde_json::from_str(&stop_json()).unwrap();
            assert_eq!(legacy_stop["ok"], true);

            shutdown();
            let listed: Value = serde_json::from_str(&list_sessions_json()).unwrap();
            assert!(listed["sessions"].as_array().unwrap().is_empty());
        }

        /// CMD-072 + Bug 8：shell 归一化 —— 缺省 / 空 / 未知一律 `cmd`（Windows 原生
        /// 体验），显式 `powershell` / `pwsh` 仍然支持。
        #[test]
        fn shell_names_are_normalized() {
            assert_eq!(normalize_shell(Some("cmd")), "cmd");
            assert_eq!(normalize_shell(Some("CMD")), "cmd");
            assert_eq!(normalize_shell(Some(" cmd ")), "cmd");
            assert_eq!(normalize_shell(Some("cmd.exe")), "cmd");
            assert_eq!(normalize_shell(Some("powershell")), "powershell");
            assert_eq!(normalize_shell(Some("PowerShell")), "powershell");
            assert_eq!(normalize_shell(Some("powershell.exe")), "powershell");
            assert_eq!(normalize_shell(Some("pwsh")), "powershell");
            assert_eq!(normalize_shell(Some("PWSH")), "powershell");
            // Bug 8：默认值从 PowerShell 改成 cmd。
            assert_eq!(normalize_shell(Some("")), "cmd");
            assert_eq!(normalize_shell(Some("   ")), "cmd");
            assert_eq!(normalize_shell(Some("bash")), "cmd");
            assert_eq!(normalize_shell(None), "cmd");
        }

        /// Bug 8：`cmd.exe` 只带 `/K` —— 不加 `/Q`（它会吞掉输入回显，
        /// 让用户以为终端不能打字），也不拿 `chcp` 顶掉原生横幅。
        #[test]
        fn cmd_shell_command_line_keeps_echo_and_banner() {
            let (exe, command) = cmd_shell();
            assert!(
                exe.to_string_lossy().to_lowercase().ends_with("cmd.exe"),
                "cmd shell 必须指向 cmd.exe：{}",
                exe.display()
            );
            assert!(
                command.ends_with("\" /K"),
                "命令行必须只带 /K：{command}"
            );
            assert!(
                !command.to_lowercase().contains("/q"),
                "不能再带 /Q（会关掉输入回显）：{command}"
            );
            assert!(
                !command.to_lowercase().contains("chcp"),
                "不能再带 chcp（会顶掉 cmd.exe 的原生横幅）：{command}"
            );
        }

        /// 真起一个 shell，打一条命令，确认回显能从缓冲里读回来。
        ///
        /// 伪终端不可用时走的是管道档（本机就是这样），同样要能回显 ——
        /// 所以这条测试不区分档位，只验证「链路通」。
        #[test]
        #[ignore = "requires an interactive Windows console/ConPTY; run with --ignored on a real desktop"]
        fn terminal_spawns_and_echoes_a_command() {
            let root = std::env::temp_dir().join("lunac-terminal-test");
            let _ = std::fs::create_dir_all(&root);
            let opened = start_json("{\"cols\":100,\"rows\":30}", &root);
            assert!(opened.contains("\"ok\":true"), "终端没起来：{opened}");
            assert!(
                write_json("{\"data\":\"echo lunac-pty-ok\\r\\n\"}").contains("\"ok\":true")
            );

            let deadline = Instant::now() + Duration::from_secs(20);
            let mut collected = String::new();
            while Instant::now() < deadline {
                let raw = read_json();
                if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                    if let Some(data) = value.get("data").and_then(Value::as_str) {
                        collected.push_str(data);
                    }
                }
                if collected.matches("lunac-pty-ok").count() > 1 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = stop_json();
            assert!(
                collected.contains("lunac-pty-ok"),
                "终端没有回显命令，收到：{collected:?}"
            );
        }
    }
}

#[cfg(not(windows))]
fn unsupported() -> String {
    serde_json::json!({ "ok": false, "error": "终端只在 Windows 上可用" }).to_string()
}

#[cfg(not(windows))]
pub fn start_json(_json: &str, _exe_root: &std::path::Path) -> String {
    unsupported()
}

#[cfg(not(windows))]
pub fn write_json(_json: &str) -> String {
    unsupported()
}

#[cfg(not(windows))]
pub fn resize_json(_json: &str) -> String {
    unsupported()
}

#[cfg(not(windows))]
pub fn read_json() -> String {
    serde_json::json!({ "ok": true, "data": "", "alive": false, "mode": "" }).to_string()
}

#[cfg(not(windows))]
pub fn stop_json() -> String {
    unsupported()
}

#[cfg(not(windows))]
pub fn read_session_json(id: &str) -> String {
    serde_json::json!({
        "ok": false,
        "id": id,
        "data": "",
        "alive": false,
        "mode": "",
        "error": "终端只在 Windows 上可用",
    })
    .to_string()
}

#[cfg(not(windows))]
pub fn stop_session_json(id: &str) -> String {
    serde_json::json!({
        "ok": false,
        "id": id,
        "stopped": false,
        "error": "终端只在 Windows 上可用",
    })
    .to_string()
}

#[cfg(not(windows))]
pub fn list_sessions_json() -> String {
    serde_json::json!({ "ok": true, "sessions": [] }).to_string()
}

#[cfg(not(windows))]
pub fn shutdown() {}

#[cfg(test)]
mod unit_tests {
    use super::incomplete_tail;

    #[test]
    fn incomplete_tail_keeps_only_a_broken_sequence() {
        assert_eq!(incomplete_tail(b""), 0);
        assert_eq!(incomplete_tail(b"abc"), 0);
        assert_eq!(incomplete_tail("中".as_bytes()), 0);
        // 「中」= E4 B8 AD：只来了前两个字节。
        assert_eq!(incomplete_tail(&[0xE4, 0xB8]), 2);
        // 只来了开头字节。
        assert_eq!(incomplete_tail(&[0xE4]), 1);
        // ASCII 收尾：完整。
        assert_eq!(incomplete_tail(b"\xE4\xB8\xADa"), 0);
    }
}
