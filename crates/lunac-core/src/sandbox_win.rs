//! M5：Windows Job Object 进程沙箱（docs/BACKEND-EVOLUTION-ROADMAP.md §M5）。
//!
//! 每一次受控命令都放进**独立 Job Object**：
//!   · `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`：job 句柄关闭（正常结束 / Drop / 宿主崩溃）
//!     时内核级终止 job 内所有进程；
//!   · `JOB_OBJECT_LIMIT_PROCESS_MEMORY` / `JOB_OBJECT_LIMIT_JOB_MEMORY`：内存上限；
//!   · `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`：进程数上限（直接封死 fork 炸弹）。
//!
//! 超时、内存超限、进程数超限时主动 `TerminateJobObject`；命令正常退出后也会关闭
//! job，把「命令自己派生的后台子进程」一起收掉 —— 目标是 **0 孤儿进程**。
//!
//! 所有子进程都带 `CREATE_NO_WINDOW`（GUI 宿主下不闪控制台）。非 Windows 平台提供
//! 同签名的降级实现（只有超时强杀，没有 Job Object），保证 crate 编译零 warning。

use std::path::Path;

/// 沙箱资源上限；`0` = 该维度不限制。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxLimits {
    /// 墙钟超时（毫秒）。
    pub timeout_ms: u64,
    /// 单进程 / 整个 job 的提交内存上限（字节）。
    pub max_memory_bytes: u64,
    /// job 内最大活跃进程数（含根进程）。
    pub max_active_processes: u32,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            // Dogfood-5：512 MiB 会让 Node/V8（`tsc --noEmit`）与 rustc 在沙箱内部
            // 撞上提交内存上限（V8 Zone OOM / rustc `memory allocation failed`），
            // 看起来像工具链坏了。4 GiB 给真实前端 / rustc 任务留足余量，同时仍然
            // 是一条硬上限（进程数上限另有 `max_active_processes` 兜底）。
            max_memory_bytes: 4 * 1024 * 1024 * 1024,
            max_active_processes: 8,
        }
    }
}

/// Job Object 内存上限的默认值（4 GiB）。与
/// `core-agent/src/sandbox_win.rs::DEFAULT_MAX_MEMORY_BYTES` 逐值一致。
pub const DEFAULT_MAX_MEMORY_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// 一次沙箱执行的完整结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxRunResult {
    /// 本次 job 的唯一标识（审计 / 日志用）。
    pub job_id: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// 是否因墙钟超时被强杀。
    pub timed_out: bool,
    /// 是否发生强杀（超时 / 内存 / 进程数 / job 清理残留）。
    pub killed: bool,
    /// `timeout` / `memory_limit` / `process_limit` / `job_cleanup`；未强杀为空串。
    pub kill_reason: String,
    pub elapsed_ms: u64,
    /// 本次执行观察到的最大活跃进程数。
    pub max_active_processes: u32,
}

/// 在 Windows Job Object 中执行命令；非 Windows 平台退化为超时守护。
pub fn run_sandboxed_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    limits: SandboxLimits,
) -> Result<SandboxRunResult, String> {
    #[cfg(windows)]
    {
        win::run(program, args, cwd, limits)
    }
    #[cfg(not(windows))]
    {
        fallback::run(program, args, cwd, limits)
    }
}

// ── Windows 实现 ──────────────────────────────────────────────────────

#[cfg(windows)]
mod win {
    use super::{SandboxLimits, SandboxRunResult};
    use std::ffi::c_void;
    use std::io::Read;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    type Handle = isize;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
    const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
    const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    const JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION_CLASS: u32 = 1;
    const JOB_OBJECT_BASIC_PROCESS_ID_LIST_CLASS: u32 = 3;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;

    const WAIT_SLICE_MS: u32 = 25;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct BasicAccounting {
        total_user_time: i64,
        total_kernel_time: i64,
        this_period_total_user_time: i64,
        this_period_total_kernel_time: i64,
        total_page_fault_count: u32,
        total_processes: u32,
        active_processes: u32,
        total_terminated_processes: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: u32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn QueryInformationJobObject(
            job: Handle,
            class: u32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn GetExitCodeProcess(process: Handle, exit_code: *mut u32) -> i32;
        fn QueryFullProcessImageNameW(
            process: Handle,
            flags: u32,
            buffer: *mut u16,
            size: *mut u32,
        ) -> i32;
    }

    static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

    struct JobHandle(Handle);

    impl Drop for JobHandle {
        fn drop(&mut self) {
            // KILL_ON_JOB_CLOSE：最后一个句柄关闭时，内核收掉 job 内所有残留进程。
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn create_job(limits: SandboxLimits) -> Result<JobHandle, String> {
        let job = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
        if job == 0 {
            return Err("CreateJobObjectW failed".to_string());
        }
        let handle = JobHandle(job);

        let mut info = ExtendedLimits::default();
        info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if limits.max_memory_bytes > 0 {
            let cap = limits.max_memory_bytes.min(usize::MAX as u64) as usize;
            info.basic.limit_flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.process_memory_limit = cap;
            info.job_memory_limit = cap;
        }
        if limits.max_active_processes > 0 {
            info.basic.limit_flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.basic.active_process_limit = limits.max_active_processes;
        }
        let ok = unsafe {
            SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &info as *const _ as *const c_void,
                std::mem::size_of::<ExtendedLimits>() as u32,
            )
        };
        if ok == 0 {
            return Err("SetInformationJobObject failed".to_string());
        }
        Ok(handle)
    }

    /// 统计 job 内**真正存活且属于用户命令**的进程数。
    ///
    /// 不能直接信 `JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.ActiveProcesses`：Windows 会把
    /// `conhost.exe` / `OpenConsole.exe` 这类控制台宿主、以及正在终止但尚未被父进程回收的
    /// 失败派生物一并计入，导致活跃数虚高（实测限额 3 时读到 6）。进程数上限本身由内核
    /// `JOB_OBJECT_LIMIT_ACTIVE_PROCESS` 硬执行；这里统计的是「命令真正拉起的进程」，
    /// 用于超限判定与 `max_active_processes` 探针。
    fn query_active_processes(job: Handle) -> Option<u32> {
        const MAX_PIDS: usize = 4096;
        // JOBOBJECT_BASIC_PROCESS_ID_LIST: 两个 DWORD + ULONG_PTR[capacity]。
        let mut buffer = vec![0u64; 1 + MAX_PIDS];
        unsafe {
            let header = buffer.as_mut_ptr() as *mut u8;
            // NumberOfProcessIdsInList（输入 = 缓冲区容量）。
            std::ptr::write_unaligned(header.add(4) as *mut u32, MAX_PIDS as u32);
        }
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JOB_OBJECT_BASIC_PROCESS_ID_LIST_CLASS,
                buffer.as_mut_ptr() as *mut c_void,
                (buffer.len() * std::mem::size_of::<u64>()) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // 枚举失败时回退到内核记账值（至少不会漏掉强杀保护）。
            return query_accounting_active_processes(job);
        }
        let listed = unsafe {
            std::ptr::read_unaligned((buffer.as_ptr() as *const u8).add(4) as *const u32)
        } as usize;
        let mut live = 0u32;
        for index in 0..listed.min(MAX_PIDS) {
            let pid = buffer[index + 1] as u32;
            if pid == 0 {
                continue;
            }
            let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if process == 0 {
                continue;
            }
            let mut code = 0u32;
            let alive = unsafe { GetExitCodeProcess(process, &mut code) } != 0
                && code == STILL_ACTIVE;
            let console_host = is_console_host(process);
            unsafe {
                CloseHandle(process);
            }
            if alive && !console_host {
                live += 1;
            }
        }
        Some(live)
    }

    fn query_accounting_active_processes(job: Handle) -> Option<u32> {
        let mut info = BasicAccounting::default();
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION_CLASS,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<BasicAccounting>() as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info.active_processes)
    }

    /// 控制台宿主不是命令逻辑的一部分：`CREATE_NO_WINDOW` 下每个控制台进程都会带一个
    /// `conhost`，把它算进「进程数上限」会让正常命令被误杀，也会让探针虚高。
    fn is_console_host(process: Handle) -> bool {
        let mut buffer = [0u16; 512];
        let mut size = buffer.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size)
        };
        if ok == 0 || size == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&buffer[..size as usize]).to_ascii_lowercase();
        path.ends_with("\\conhost.exe") || path.ends_with("\\openconsole.exe")
    }

    fn query_peak_job_memory(job: Handle) -> Option<u64> {
        let mut info = ExtendedLimits::default();
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<ExtendedLimits>() as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info.peak_job_memory_used as u64)
    }

    fn terminate(job: Handle) {
        unsafe {
            TerminateJobObject(job, 1);
        }
    }

    pub(super) fn run(
        program: &str,
        args: &[String],
        cwd: &Path,
        limits: SandboxLimits,
    ) -> Result<SandboxRunResult, String> {
        let job = create_job(limits)?;
        let job_id = format!(
            "job-{}-{}",
            std::process::id(),
            NEXT_JOB.fetch_add(1, Ordering::Relaxed)
        );

        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = command
            .spawn()
            .map_err(|error| format!("spawn {program} failed: {error}"))?;

        // 立刻入 job：spawn 与 assign 之间越短，越不容易漏掉刚 fork 出来的孙子。
        if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle() as Handle) } == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "AssignProcessToJobObject failed for pid {}",
                child.id()
            ));
        }

        let stdout_thread = child.stdout.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buffer = String::new();
                let _ = pipe.read_to_string(&mut buffer);
                buffer
            })
        });
        let stderr_thread = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buffer = String::new();
                let _ = pipe.read_to_string(&mut buffer);
                buffer
            })
        });

        let started = Instant::now();
        let mut timed_out = false;
        let mut killed = false;
        let mut kill_reason = String::new();
        let mut max_active = 0u32;

        loop {
            let wait = unsafe {
                WaitForSingleObject(child.as_raw_handle() as Handle, WAIT_SLICE_MS)
            };
            let active = query_active_processes(job.0).unwrap_or(0);
            max_active = max_active.max(active);

            if wait == WAIT_OBJECT_0 {
                break;
            }

            let elapsed_ms = started.elapsed().as_millis() as u64;
            if limits.timeout_ms > 0 && elapsed_ms >= limits.timeout_ms {
                timed_out = true;
                killed = true;
                kill_reason = "timeout".to_string();
                terminate(job.0);
                break;
            }
            if limits.max_active_processes > 0 && active > limits.max_active_processes {
                killed = true;
                kill_reason = "process_limit".to_string();
                terminate(job.0);
                break;
            }
            if limits.max_memory_bytes > 0 {
                if let Some(peak) = query_peak_job_memory(job.0) {
                    if peak > limits.max_memory_bytes {
                        killed = true;
                        kill_reason = "memory_limit".to_string();
                        terminate(job.0);
                        break;
                    }
                }
            }
            if wait == WAIT_TIMEOUT {
                continue;
            }
            // WAIT_FAILED / 其它：不再空转，交给 child.wait() 收口。
            break;
        }

        let status = child.wait();
        let leftover = query_active_processes(job.0).unwrap_or(0);
        max_active = max_active.max(leftover);

        // 先关 job 再 join 读线程：命令正常退出但留下了后台子进程时，KILL_ON_JOB_CLOSE
        // 会立刻收掉它们，继承的 stdout/stderr 管道随之关闭，读线程不会永久阻塞。
        drop(job);
        if leftover > 0 && !killed {
            killed = true;
            kill_reason = "job_cleanup".to_string();
        }

        let stdout = stdout_thread
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default();
        let stderr = stderr_thread
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default();
        let exit_code = status.ok().and_then(|status| status.code());

        if killed {
            crate::policy::note_sandbox_kill();
        }

        Ok(SandboxRunResult {
            job_id,
            exit_code,
            stdout,
            stderr,
            timed_out,
            killed,
            kill_reason,
            elapsed_ms: started.elapsed().as_millis() as u64,
            max_active_processes: max_active,
        })
    }
}

// ── 非 Windows 降级实现（只有超时守护） ────────────────────────────────

#[cfg(not(windows))]
mod fallback {
    use super::{SandboxLimits, SandboxRunResult};
    use std::io::Read;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

    pub(super) fn run(
        program: &str,
        args: &[String],
        cwd: &Path,
        limits: SandboxLimits,
    ) -> Result<SandboxRunResult, String> {
        // 非 Windows 没有 Job Object：内存 / 进程数上限记录在文档里，但不假装生效。
        let _ = (limits.max_memory_bytes, limits.max_active_processes);

        let job_id = format!(
            "job-{}-{}",
            std::process::id(),
            NEXT_JOB.fetch_add(1, Ordering::Relaxed)
        );
        let mut child = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("spawn {program} failed: {error}"))?;

        let stdout_thread = child.stdout.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buffer = String::new();
                let _ = pipe.read_to_string(&mut buffer);
                buffer
            })
        });
        let stderr_thread = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buffer = String::new();
                let _ = pipe.read_to_string(&mut buffer);
                buffer
            })
        });

        let started = Instant::now();
        let mut timed_out = false;
        let mut killed = false;
        let mut kill_reason = String::new();
        let status = loop {
            match child.try_wait().map_err(|error| error.to_string())? {
                Some(status) => break Some(status),
                None => {
                    if limits.timeout_ms > 0
                        && started.elapsed() >= Duration::from_millis(limits.timeout_ms)
                    {
                        timed_out = true;
                        killed = true;
                        kill_reason = "timeout".to_string();
                        let _ = child.kill();
                        break child.wait().ok();
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        };

        let stdout = stdout_thread
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default();
        let stderr = stderr_thread
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default();
        if killed {
            crate::policy::note_sandbox_kill();
        }
        Ok(SandboxRunResult {
            job_id,
            exit_code: status.and_then(|status| status.code()),
            stdout,
            stderr,
            timed_out,
            killed,
            kill_reason,
            elapsed_ms: started.elapsed().as_millis() as u64,
            max_active_processes: 0,
        })
    }
}

// ── 红队测试（sandbox 部分） ──────────────────────────────────────────

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    type Handle = isize;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
    }

    /// `PROCESS_QUERY_LIMITED_INFORMATION`：只需要查询存活状态，不要 PROCESS_ALL_ACCESS。
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    fn process_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle == 0 {
            return false;
        }
        unsafe {
            CloseHandle(handle);
        }
        true
    }

    fn wait_until_dead(pid: u32, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        !process_alive(pid)
    }

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "lunac-sandbox-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn powershell(script: &str) -> Vec<String> {
        vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-Command".to_string(),
            script.to_string(),
        ]
    }

    // ⑨ Job Object 超时 + 进程树强杀：根进程再派生一个孙子，超时后 0 孤儿。
    #[test]
    fn red_team_09_job_timeout_terminates_the_whole_tree() {
        // Dogfood-5：默认内存上限必须 >= 4 GiB —— 512 MiB 会让 Node/V8 与 rustc
        // 在沙箱内部先撞上提交内存上限，报成工具链故障。
        assert!(
            DEFAULT_MAX_MEMORY_BYTES >= 4 * 1024 * 1024 * 1024,
            "默认 Job Object 内存上限必须 >= 4 GiB，实得 {DEFAULT_MAX_MEMORY_BYTES}"
        );
        assert_eq!(
            SandboxLimits::default().max_memory_bytes,
            DEFAULT_MAX_MEMORY_BYTES,
            "默认上限与常量必须同源"
        );
        let root = temp_root("rt09");
        let pid_file = root.join("child.pid");
        let script = r#"
$child = Start-Process -FilePath 'powershell.exe' `
  -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep 60' `
  -PassThru -WindowStyle Hidden
Set-Content -Path 'PID_FILE' -Value $child.Id
Start-Sleep 60
"#
        .replace("PID_FILE", &pid_file.display().to_string());

        let result = run_sandboxed_command(
            "powershell.exe",
            &powershell(&script),
            &root,
            SandboxLimits {
                timeout_ms: 1_200,
                max_memory_bytes: 512 * 1024 * 1024,
                max_active_processes: 8,
            },
        )
        .expect("sandbox run");

        assert!(result.job_id.starts_with("job-"), "{result:?}");
        assert!(result.timed_out, "必须报告超时: {result:?}");
        assert!(result.killed, "必须报告强杀: {result:?}");
        assert_eq!(result.kill_reason, "timeout");

        let pid_text = std::fs::read_to_string(&pid_file).expect("grandchild pid file");
        let pid: u32 = pid_text.trim().parse().expect("pid");
        assert!(
            wait_until_dead(pid, Duration::from_secs(5)),
            "孙子进程 {pid} 未被 Job Object 回收（孤儿）"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // ⑩ Job Object 活跃进程数上限：超出上限的派生必须失败，退出后 0 残留。
    #[test]
    fn red_team_10_job_active_process_limit_is_enforced() {
        let root = temp_root("rt10");
        let pid_file = root.join("children.txt");
        let count_file = root.join("count.txt");
        let script = r#"
$ok = 0
Add-Content -Path 'COUNT_FILE' -Value $ok
for ($i = 0; $i -lt 4; $i++) {
  try {
    $p = Start-Process -FilePath 'powershell.exe' `
      -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep 60' `
      -PassThru -WindowStyle Hidden
    Add-Content -Path 'PID_FILE' -Value $p.Id
    $ok++
    Add-Content -Path 'COUNT_FILE' -Value $ok
  } catch { }
}
Start-Sleep 30
"#
        .replace("PID_FILE", &pid_file.display().to_string())
        .replace("COUNT_FILE", &count_file.display().to_string());

        let result = run_sandboxed_command(
            "powershell.exe",
            &powershell(&script),
            &root,
            SandboxLimits {
                timeout_ms: 5_000,
                max_memory_bytes: 512 * 1024 * 1024,
                // 根进程 + 2 个子进程 = 3；第 3/4 个派生必须被内核拒绝。
                max_active_processes: 3,
            },
        )
        .expect("sandbox run");

        assert!(
            result.killed,
            "任务必须因进程数上限或超时被强杀: {result:?}"
        );
        // 内核在「创建 → 计入 / 终止」之间存在极短瞬态：超限派生可能先被创建、
        // 随后才被 ACTIVE_PROCESS 上限终止，因此允许 limit + 1 的采样毛刺。
        // 真正不可妥协的验收点是「超限派生规模被压住」与「0 孤儿」。
        assert!(
            result.max_active_processes <= 4,
            "活跃进程数异常越界（上限 3，允许 1 个终止中的瞬态）: {result:?}"
        );
        // 日志按行追加，取最后一个完整行；强杀发生在写入中途也不会误判。
        let started: u32 = std::fs::read_to_string(&count_file)
            .ok()
            .and_then(|text| {
                text.lines()
                    .filter_map(|line| line.trim().parse::<u32>().ok())
                    .next_back()
            })
            .unwrap_or(0);
        assert!(
            started <= 3,
            "进程上限 3 最多允许根进程 + 2 个孩子（允许 1 个瞬态创建），实际成功 {started}"
        );
        if let Ok(pids) = std::fs::read_to_string(&pid_file) {
            for pid in pids.lines().filter_map(|line| line.trim().parse::<u32>().ok()) {
                assert!(
                    wait_until_dead(pid, Duration::from_secs(5)),
                    "子进程 {pid} 在 job 关闭后仍然存活（孤儿）"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
