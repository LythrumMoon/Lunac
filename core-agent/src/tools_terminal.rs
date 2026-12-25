// core-agent/src/tools_terminal.rs
// Batch 10 (from tools.rs, pure mechanical move, zero behavior change): Terminal* (Wave 3 P-TERM-1
// persistent interactive sessions) + lightweight session pool.
//
// Every line below is moved verbatim from tools.rs; logic / error text / embedded tests unchanged.
// tools.rs re-exports so all callers stay untouched.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::tools::{effective_cwd, resolve, str_arg, Ctx};

// ── Terminal*（Wave 3 P-TERM-1：模型侧持久交互会话）──────────────────
//
// 双通道口径：
//   · 前端预览区拿到的是原始 VT 流（`lunac-core::terminal` 的真 PTY）；
//   · 模型只通过这组工具读 **ANSI 清洗后的快照**，不会把颜色 / 光标序列
//     当成内容去推理；
//   · 无状态原子命令（`Cmd` / `PowerShell`）仍是 `CleanCore` 顶层原语并走
//     Wave 1 的 OS 沙箱；这组会话工具只经 `ToolGateway` 按需调用。
//
// 这组工具在 agent 进程内维护一个**轻量持久会话池**（管道 + 行编辑），
// 与前端真 PTY 用同一套 `id` 语义；用户随时可以在预览区接管同一个会话名。

pub(crate) struct AgentTerminal {
    child: std::process::Child,
    stdin: Option<ChildStdin>,
    /// 管道模式的行缓冲：退格在本地编辑，回车时整行写入。
    line: String,
    /// 累积输出（ASCII 字节 + UTF-8），`TerminalRead` 取走并清洗 ANSI。
    output: Arc<Mutex<String>>,
    readers: Vec<thread::JoinHandle<()>>,
    shell: String,
    cwd: String,
}

pub(crate) static AGENT_TERMINALS: OnceLock<Mutex<HashMap<String, AgentTerminal>>> = OnceLock::new();
pub(crate) const AGENT_TERMINAL_MAX: usize = 4;
pub(crate) const AGENT_TERMINAL_CAP: usize = 256 * 1024;

pub(crate) fn agent_terminals() -> &'static Mutex<HashMap<String, AgentTerminal>> {
    AGENT_TERMINALS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn terminal_id(input: &Value) -> String {
    input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or("default")
        .to_string()
}

pub(crate) fn push_agent_output(buffer: &Arc<Mutex<String>>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Ok(mut guard) = buffer.lock() {
        guard.push_str(text);
        if guard.len() > AGENT_TERMINAL_CAP {
            let mut cut = guard.len() - AGENT_TERMINAL_CAP;
            while cut < guard.len() && !guard.is_char_boundary(cut) {
                cut += 1;
            }
            guard.drain(..cut);
        }
    }
}

pub(crate) fn spawn_agent_reader(
    mut reader: impl Read + Send + 'static,
    output: Arc<Mutex<String>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&chunk[..read]).into_owned();
                    push_agent_output(&output, &text);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

/// 持久会话的 shell 规格。`cmd` / `powershell` 与前端一致先切 UTF-8；
/// `cmd` 用 `/Q` 关掉自身回显（本地行编辑器负责唯一一份回显，避免双倍）。
pub(crate) fn agent_shell_spec(raw: &str) -> (String, Vec<String>, String) {
    let normalized = raw.trim().to_ascii_lowercase();
    if cfg!(windows) {
        match normalized.as_str() {
            "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" => (
                "powershell.exe".to_string(),
                vec![
                    "-NoLogo".to_string(),
                    "-NoExit".to_string(),
                    "-Command".to_string(),
                    "[Console]::InputEncoding=[Text.Encoding]::UTF8;\
                     [Console]::OutputEncoding=[Text.Encoding]::UTF8;\
                     $OutputEncoding=[Text.Encoding]::UTF8"
                        .to_string(),
                ],
                "powershell".to_string(),
            ),
            _ => (
                "cmd.exe".to_string(),
                vec![
                    "/Q".to_string(),
                    "/K".to_string(),
                    "chcp 65001>nul".to_string(),
                ],
                "cmd".to_string(),
            ),
        }
    } else {
        let shell = match normalized.as_str() {
            "zsh" => "zsh",
            "sh" => "sh",
            "pwsh" | "powershell" => "pwsh",
            _ => "bash",
        };
        let mut args = Vec::new();
        if shell == "pwsh" {
            args.push("-NoLogo".to_string());
        }
        (shell.to_string(), args, shell.to_string())
    }
}

pub(crate) fn terminal_start(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let raw_shell = input.get("shell").and_then(Value::as_str).unwrap_or("");
    let (program, args, shell) = agent_shell_spec(raw_shell);
    let cwd = match input.get("cwd").and_then(Value::as_str).map(str::trim) {
        Some(raw) if !raw.is_empty() => resolve(ctx, raw),
        _ => effective_cwd(ctx),
    };
    if !cwd.is_dir() {
        return Err(format!("cwd is not a directory: {}", cwd.display()));
    }

    let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(old) = sessions.remove(&id) {
        kill_agent_terminal(old);
    }
    if sessions.len() >= AGENT_TERMINAL_MAX {
        return Err(format!(
            "at most {AGENT_TERMINAL_MAX} persistent terminal sessions can be live"
        ));
    }

    let mut command = Command::new(&program);
    command
        .args(&args)
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TERM", "xterm-256color");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("start terminal shell failed: {error}"))?;
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let output = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    if let Some(stdout) = stdout {
        readers.push(spawn_agent_reader(stdout, Arc::clone(&output)));
    }
    if let Some(stderr) = stderr {
        readers.push(spawn_agent_reader(stderr, Arc::clone(&output)));
    }
    let cwd_text = cwd.to_string_lossy().to_string();
    sessions.insert(
        id.clone(),
        AgentTerminal {
            child,
            stdin,
            line: String::new(),
            output,
            readers,
            shell: shell.clone(),
            cwd: cwd_text.clone(),
        },
    );
    Ok(format!(
        "[terminal {id}] started\nshell={shell}\npid={pid}\ncwd={cwd_text}\n\
         keep the session id; TerminalWrite to run, TerminalRead for a clean snapshot."
    ))
}

/// 管道行编辑：`\x7f` / `\x08` 退格、`\r` / `\n` 回车、Ctrl+C 直达。
pub(crate) fn agent_line_input(line: &mut String, data: &str) -> String {
    let mut send = String::new();
    let mut last_cr = false;
    for ch in data.chars() {
        match ch {
            '\r' => {
                send.push_str(line);
                send.push_str("\r\n");
                line.clear();
                last_cr = true;
            }
            '\n' => {
                if last_cr {
                    last_cr = false;
                } else {
                    send.push_str(line);
                    send.push_str("\r\n");
                    line.clear();
                }
            }
            '\u{7f}' | '\u{8}' => {
                line.pop();
                last_cr = false;
            }
            control if control.is_control() => {
                send.push(control);
                if control == '\u{3}' {
                    line.clear();
                }
                last_cr = false;
            }
            printable => {
                line.push(printable);
                last_cr = false;
            }
        }
    }
    send
}

pub(crate) fn terminal_write(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let data = str_arg(input, "data")?;
    let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    let session = sessions
        .get_mut(&id)
        .ok_or_else(|| format!("terminal session not found: {id} (call TerminalStart first)"))?;
    let send = agent_line_input(&mut session.line, &data);
    if send.is_empty() {
        return Ok(format!("[terminal {id}] buffered (no newline yet)"));
    }
    let stdin = session
        .stdin
        .as_mut()
        .ok_or_else(|| format!("terminal {id} has no writable stdin"))?;
    stdin
        .write_all(send.as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|error| format!("write terminal {id} failed: {error}"))?;
    Ok(format!("[terminal {id}] wrote {} byte(s)", send.len()))
}

pub(crate) fn terminal_read(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    let session = sessions
        .get_mut(&id)
        .ok_or_else(|| format!("terminal session not found: {id} (call TerminalStart first)"))?;
    let data = {
        let mut buffer = session
            .output
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *buffer)
    };
    let alive = session
        .child
        .try_wait()
        .map(|status| status.is_none())
        .unwrap_or(false);
    let clean = strip_ansi(&data);
    let body = if clean.trim().is_empty() {
        "(no new output)"
    } else {
        clean.trim_end()
    };
    Ok(format!(
        "[terminal {id} alive={alive} shell={} cwd={}]\n{body}",
        session.shell, session.cwd
    ))
}

pub(crate) fn terminal_resize(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let cols = input.get("cols").and_then(Value::as_u64).unwrap_or(120).clamp(20, 400);
    let rows = input.get("rows").and_then(Value::as_u64).unwrap_or(30).clamp(5, 200);
    let sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    if !sessions.contains_key(&id) {
        return Err(format!("terminal session not found: {id}"));
    }
    Ok(format!(
        "[terminal {id}] resize acknowledged (cols={cols}, rows={rows}; \
         pipe sessions have no console geometry)"
    ))
}

pub(crate) fn terminal_stop(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let session = {
        let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
        sessions.remove(&id)
    };
    match session {
        Some(session) => {
            kill_agent_terminal(session);
            Ok(format!("[terminal {id}] stopped"))
        }
        None => Ok(format!("[terminal {id}] was not running")),
    }
}

pub(crate) fn kill_agent_terminal(mut session: AgentTerminal) {
    session.stdin.take();
    let _ = session.child.kill();
    let _ = session.child.wait();
    let deadline = Instant::now() + Duration::from_secs(2);
    for reader in session.readers {
        while !reader.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if reader.is_finished() {
            let _ = reader.join();
        }
    }
}

/// 去掉 CSI / OSC / 其它 ANSI 转义与 C0 控制符，只留可读文本。
/// 保留 `\n` / `\r` / `\t`，所以模型看到的换行结构与终端一致。
pub(crate) fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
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
        if matches!(byte, b'\n' | b'\r' | b'\t') || byte >= 0x20 {
            out.push(byte);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

