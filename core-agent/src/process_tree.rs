// core-agent/src/process_tree.rs
// 子进程树回收（CMD-028 Wave 4，2026-12-27，P1-26）。
//
// 为什么需要它：`Cmd` / `PowerShell` 起的是 `cmd /C …` / `powershell -Command …`，
// **真正干活的程序常常是它的孙进程**（`npm run dev` → `node`、`cargo build` → `rustc`、
// `python x.py` → 一堆 worker）。此前超时 / 用户点「停止」只 `Child::kill()` 打的是**直接
// 子进程**：解释器死了，孙进程继续跑、继续占端口、继续烧 CPU，用户在任务管理器里还能看见
// 它们，而 agent 已经报了「已终止」。这是**最坏的两种状态之一** —— 用户以为停了，实际没停。
//
// 两道机制，缺一不可：
//   ① **Windows Job Object**（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）：进程一挂进 job，
//      job 句柄**关闭时**内核原子地杀掉 job 里**所有**进程 —— 不依赖我们逐个枚举 PID，
//      也不怕孙进程在被杀之前又生了曾孙（窗口期被内核封住）。这是主路径。
//   ② **`taskkill /T /F /PID <pid>`**：建 job / 挂进程失败（权限、已退出、被别的 job 抢占）
//      时的兜底。仍然按 `/T`（整棵树）杀 —— 比 `Child::kill()` 强。
//
// 语义（**这是本模块最容易用错的地方**）：
//   · `attach()` 出来的树默认是**武装（armed）**的：`Drop` 时真杀。所以「函数提前 return」
//     这类漏网路径也会回收，不会把孙进程漏在后台。
//   · 正常跑完 / 转后台时必须显式 `disarm()` —— 前者意味着命令自己收工（用户可能故意
//     留了一个常驻服务，见 `tools.rs` 里 detached 进程那段注释），后者意味着**它就该继续跑**。
//     忘了 `disarm()` 的后果是「命令跑完了、它启动的服务也被杀了」，所以两条结账路径都写死在
//     调用点上并各有一条注释。
//
// 非 Windows：没有 job 对象，`kill_all` 退到 `kill -9 <pid>`（整棵树不在保障范围内 ——
// 该平台本来也不是交付目标，如实写明，不假装支持）。

/// Windows job 句柄的薄封装。**非 `Copy`**：句柄的所有权 = 「谁负责关它」。
pub struct ProcessTree {
    /// 目标进程 pid（兜底 `taskkill /T` 用它；也是日志里的锚点）
    pid: u32,
    /// job 句柄（`None` = 建不出来的降级形态，只能靠 `taskkill`）
    #[cfg(windows)]
    job: Option<JobHandle>,
    /// 是否还武装着：`true` ⇒ `Drop` 时杀整棵树。
    armed: bool,
}

impl ProcessTree {
    /// 挂到一个刚 `spawn()` 出来的子进程上。
    ///
    /// 失败**不报错**：调用方要的是「尽量保证不漏孙进程」，不是「挂了 job 才允许跑命令」。
    /// 建不出 job 就退回 `taskkill /T /F /PID`，能力弱一点但**不会把命令本身弄失败**。
    pub fn attach(child: &std::process::Child) -> Self {
        let pid = child.id();
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let job = JobHandle::create_and_assign(pid, child.as_raw_handle() as isize);
            ProcessTree { pid, job, armed: true }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            ProcessTree { pid, armed: true }
        }
    }

    /// 没有子进程句柄时的形态（`run_one` 之外、或只有 pid 的场合）：只靠 pid 走 `taskkill`。
    // 生产路径目前都从 `attach()` 来（手上有 `Child`）；这个形态与 [`Self::pid`] 由单测
    // 覆盖兜底分支 —— 保留它们是因为「只有 pid」的调用点随时会再出现（例如进程注册表）。
    #[allow(dead_code)]
    pub fn from_pid(pid: u32) -> Self {
        ProcessTree {
            pid,
            #[cfg(windows)]
            job: None,
            armed: true,
        }
    }

    /// 目标 pid（日志 / 事件里用）。
    #[allow(dead_code)]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 立刻杀掉**整棵树**（超时 / 用户停止 / 出错收尾都走这里）。
    ///
    /// 顺序：先 `TerminateJobObject`（内核一次性结账、连曾孙一起），再在 job 缺席或失败时
    /// 退到 `taskkill /T /F /PID`。两条都失败只留日志 —— 没有第三条路，不该假装有。
    pub fn kill_all(&self) {
        #[cfg(windows)]
        {
            if let Some(job) = &self.job {
                if job.terminate() {
                    return;
                }
            }
            kill_pid_tree(self.pid);
        }
        #[cfg(not(windows))]
        {
            kill_pid_tree(self.pid);
        }
    }

    /// **解除武装**：命令正常跑完 / 被转后台时调用，之后 `Drop` 只关句柄、不杀任何进程。
    ///
    /// Windows 上还必须**清掉** `KILL_ON_JOB_CLOSE` 这个限制位 —— 光「不调用 kill_all」
    /// 是不够的：内核在句柄关闭那一刻按 limit 自己动手。清位失败就**不关句柄**（宁可泄露
    /// 一个句柄，也不能把用户特意留下的常驻进程杀掉）。
    pub fn disarm(&mut self) {
        self.armed = false;
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                if job.clear_kill_on_close() {
                    drop(job);
                } else {
                    // 清不掉 ⇒ 句柄**不关**（`JobHandle` 的 Drop 已被 `into_raw` 取消）
                    let _ = job.into_raw();
                }
            }
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        if self.armed {
            self.kill_all();
        }
    }
}

/// `taskkill /T /F /PID <pid>`：按**整棵树**强制结束。
///
/// `CREATE_NO_WINDOW`（0x0800_0000）—— release 是 GUI 进程，不加会闪一次黑框。
/// 输出全部丢弃：这是收尾动作，它的 stdout 对谁都没用（失败只留一行日志）。
pub fn kill_pid_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let mut cmd = std::process::Command::new("taskkill");
    cmd.arg("/T").arg("/F").arg("/PID").arg(pid.to_string());
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let why = String::from_utf8_lossy(&out.stderr);
            crate::log::warn(format!(
                "taskkill /T /F /PID {pid} 失败（可能已退出）：{}",
                crate::log::truncate_chars(why.trim(), 200)
            ));
        }
        Err(e) => crate::log::warn(format!("taskkill 起不来（pid={pid}）：{e}")),
    }
}

// ── Windows：Job Object ──────────────────────────────────────────
//
// 用**裸 FFI** 而不是给 `windows` crate 再加 feature group（`Win32_System_JobObjects`）：
// 这里只用到 6 个 kernel32 导出，手写声明的体积与编译代价都远小于再拉一个 feature 组
// （release 是 LTO + opt-level=z，任何新依赖都直接体现在体积上）。

#[cfg(windows)]
mod job_consts {
    pub type Handle = *mut core::ffi::c_void;

    /// `JOBOBJECTINFOCLASS::JobObjectExtendedLimitInformation`
    pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`：job 最后一个句柄关闭时杀掉 job 内所有进程。
    pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    pub const PROCESS_SET_QUOTA: u32 = 0x0100;
    pub const PROCESS_TERMINATE: u32 = 0x0001;

    /// `JOBOBJECT_BASIC_LIMIT_INFORMATION`
    #[repr(C)]
    #[derive(Default)]
    pub struct JobBasicLimitInformation {
        pub per_process_user_time_limit: i64,
        pub per_job_user_time_limit: i64,
        pub limit_flags: u32,
        pub minimum_working_set_size: usize,
        pub maximum_working_set_size: usize,
        pub active_process_limit: u32,
        pub affinity: usize,
        pub priority_class: u32,
        pub scheduling_class: u32,
    }

    /// `IO_COUNTERS`
    #[repr(C)]
    #[derive(Default)]
    pub struct IoCounters {
        pub read_operation_count: u64,
        pub write_operation_count: u64,
        pub other_operation_count: u64,
        pub read_transfer_count: u64,
        pub write_transfer_count: u64,
        pub other_transfer_count: u64,
    }

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`
    #[repr(C)]
    #[derive(Default)]
    pub struct JobExtendedLimitInformation {
        pub basic_limit_information: JobBasicLimitInformation,
        pub io_info: IoCounters,
        pub process_memory_limit: usize,
        pub job_memory_limit: usize,
        pub peak_process_memory_used: usize,
        pub peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateJobObjectW(attributes: *mut core::ffi::c_void, name: *const u16) -> Handle;
        pub fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const core::ffi::c_void,
            len: u32,
        ) -> i32;
        pub fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        pub fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        pub fn CloseHandle(object: Handle) -> i32;
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    }
}

/// 一个已建好、已挂上目标进程的 job 句柄（**拥有所有权**：`Drop` 关闭它）。
#[cfg(windows)]
struct JobHandle {
    raw: job_consts::Handle,
}

#[cfg(windows)]
impl JobHandle {
    /// 建 job → 置 `KILL_ON_JOB_CLOSE` → 把子进程挂进去。任一步失败返回 `None`
    /// （调用方退到 `taskkill`，命令本身照常跑）。
    fn create_and_assign(pid: u32, raw_child: isize) -> Option<Self> {
        use job_consts::*;
        // SAFETY: 全是标准 Win32 调用；句柄所有权由本结构体统一管理（见 Drop / into_raw）。
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if raw.is_null() {
                crate::log::warn(format!("JobObject 建不出来（pid={pid}），退到 taskkill"));
                return None;
            }
            let job = JobHandle { raw };
            if !job.set_kill_on_close() {
                crate::log::warn(format!("JobObject 置 KILL_ON_JOB_CLOSE 失败（pid={pid}）"));
                return None;
            }
            // 优先用 spawn 出来的**进程句柄**（一定有权限）；没有就按 pid 开一个。
            let owned = raw_child == 0 || raw_child == -1;
            let handle = if owned {
                OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid)
            } else {
                raw_child as Handle
            };
            if handle.is_null() {
                crate::log::warn(format!("OpenProcess 失败（pid={pid}），退到 taskkill"));
                return None;
            }
            let ok = AssignProcessToJobObject(job.raw, handle) != 0;
            if owned {
                CloseHandle(handle);
            }
            if !ok {
                // 常见原因：进程已经退出（race）或已被别的 job 独占
                crate::log::warn(format!("AssignProcessToJobObject 失败（pid={pid}），退到 taskkill"));
                return None;
            }
            Some(job)
        }
    }

    fn set_kill_on_close(&self) -> bool {
        self.write_limit_flags(job_consts::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    fn clear_kill_on_close(&self) -> bool {
        self.write_limit_flags(0)
    }

    /// `SetInformationJobObject(JobObjectExtendedLimitInformation)` 的唯一落点
    /// （置位与清位必须同一套结构体构造，否则布局漂移会静默失效）。
    fn write_limit_flags(&self, flags: u32) -> bool {
        use job_consts::*;
        let mut info = JobExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = flags;
        // SAFETY: 结构与长度一致，全部是 POD。
        unsafe {
            SetInformationJobObject(
                self.raw,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JobExtendedLimitInformation>() as u32,
            ) != 0
        }
    }

    /// 杀掉 job 内所有进程。`false` = 调用失败（调用方退到 `taskkill`）。
    fn terminate(&self) -> bool {
        // SAFETY: `self.raw` 是 CreateJobObjectW 的返回值，生命周期由本结构体持有。
        unsafe { job_consts::TerminateJobObject(self.raw, 1) != 0 }
    }

    /// 放弃关闭（见 `ProcessTree::disarm`：清位失败时宁可泄露一个句柄，也不误杀进程）。
    fn into_raw(self) -> isize {
        let raw = self.raw as isize;
        std::mem::forget(self);
        raw
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: 同上，句柄由本结构体独占。
            unsafe {
                job_consts::CloseHandle(self.raw);
            }
        }
    }
}

// JobHandle 只包一个内核句柄：跨线程移交（转后台那条路把整棵树塞进 `BackgroundJob`）是安全的。
#[cfg(windows)]
unsafe impl Send for JobHandle {}
unsafe impl Send for ProcessTree {}

// ── 测试 ─────────────────────────────────────────────────────────

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// 起一个**会一直跑**的 `cmd /C ping`（几十秒），返回 (child, tree)。
    /// 为什么用 `ping`：Windows 上没有 sleep 命令，`ping -n N 127.0.0.1` 是最稳的「等 N 秒」。
    fn spawn_sleeper(secs: u32) -> (std::process::Child, ProcessTree) {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(format!("ping -n {secs} 127.0.0.1 > nul"));
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
        let child = cmd.spawn().expect("spawn cmd");
        let tree = ProcessTree::attach(&child);
        (child, tree)
    }

    fn wait_exit(child: &mut std::process::Child, ms: u64) -> bool {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// 挂上 job 之后 `kill_all` 必须真的把它收掉（不是「调了一次 API」就算数）。
    #[test]
    fn attach_and_kill_all_reaps_the_process() {
        let (mut child, tree) = spawn_sleeper(60);
        assert!(!wait_exit(&mut child, 50), "ping 60 秒不该这么快退出");
        tree.kill_all();
        assert!(wait_exit(&mut child, 5_000), "kill_all 之后子进程必须退出");
        std::mem::forget(tree); // 已被显式杀掉，别让 Drop 再杀一次
    }

    /// `Drop` 默认武装：忘了显式收尾也不会把孙进程漏在后台（这是安全默认的方向）。
    #[test]
    fn drop_kills_when_still_armed() {
        let (mut child, tree) = spawn_sleeper(60);
        drop(tree);
        assert!(wait_exit(&mut child, 5_000), "armed 的 Drop 必须杀掉子进程");
    }

    /// `disarm` 之后关闭句柄**不许**杀进程 —— 「正常跑完」与「转后台」都依赖这一条。
    ///
    /// 断言的是「子进程仍活着」（而不是「job 句柄关了」）：`KILL_ON_JOB_CLOSE` 若没被清掉，
    /// 句柄一关就会连带杀掉它，那正是本测试要抓的回归。
    #[test]
    fn disarm_then_drop_leaves_the_process_running() {
        let (mut child, mut tree) = spawn_sleeper(20);
        tree.disarm();
        drop(tree);
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            matches!(child.try_wait(), Ok(None)),
            "disarm 之后 Drop 不得杀掉进程"
        );
        // 收尾：自己清掉，别把 ping 留在机器上
        let _ = child.kill();
        let _ = child.wait();
    }

    /// `kill_pid_tree` 对**不存在的 pid** 必须安静失败（收尾路径常撞到「已经退了」）。
    #[test]
    fn kill_pid_tree_tolerates_missing_pid() {
        kill_pid_tree(0); // pid 0 = 空操作
        // 一个几乎不可能存在的 pid：函数只许告警、不许 panic。
        kill_pid_tree(0x7FFF_FFFE);
    }

    /// `from_pid` 没有 job 句柄，`kill_all` 走 `taskkill` 兜底 —— 这条路径要能跑通。
    #[test]
    fn from_pid_fallback_kills_the_tree() {
        let (mut child, _kill_me) = spawn_sleeper(60);
        let tree = ProcessTree::from_pid(child.id());
        tree.kill_all();
        assert!(wait_exit(&mut child, 5_000), "from_pid 的兜底也必须杀掉子进程");
    }
}
