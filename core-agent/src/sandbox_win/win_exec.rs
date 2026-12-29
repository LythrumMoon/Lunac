// core-agent/src/sandbox_win/win_exec.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use super::*;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use std::ffi::c_void;
use super::win_ffi::*;
/// Job 句柄（`KILL_ON_JOB_CLOSE`）：进程一挂进去，句柄关闭时内核原子地杀掉 job 内
/// **所有**进程 —— 不依赖我们逐个枚举 PID，也不怕孙进程在被杀之前又生了曾孙。
pub struct JobObject {
    pub(super) raw: Handle,
    pub(super) limits: JobLimits,
}

impl JobObject {
    fn create(limits: JobLimits) -> Option<Self> {
        // SAFETY: 标准 Win32；句柄由本结构体独占。
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if raw.is_null() {
                return None;
            }
            let job = JobObject { raw, limits };
            if !job.write_limits(limits, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) {
                return None;
            }
            Some(job)
        }
    }

    /// Apply the same three ceilings as `lunac-core::sandbox_win`:
    /// kill-on-close, process/job memory cap and active process count.
    fn write_limits(&self, limits: JobLimits, mut flags: u32) -> bool {
        let mut info = JobExtendedLimit::default();
        if limits.max_memory_bytes > 0 {
            flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.process_memory_limit = limits.max_memory_bytes as usize;
            info.job_memory_limit = limits.max_memory_bytes as usize;
        }
        if limits.max_active_processes > 0 {
            flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.basic.active_process_limit = limits.max_active_processes;
        }
        info.basic.limit_flags = flags;
        // SAFETY: 结构与长度一致，全是 POD。
        unsafe {
            SetInformationJobObject(
                self.raw,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JobExtendedLimit>() as u32,
            ) != 0
        }
    }

    fn assign(&self, process: Handle) -> bool {
        // SAFETY: 句柄来自 CreateProcess*，调用期间有效。
        unsafe { AssignProcessToJobObject(self.raw, process) != 0 }
    }

    fn terminate(&self) -> bool {
        // SAFETY: 同上。
        unsafe { TerminateJobObject(self.raw, 1) != 0 }
    }

    /// 正常跑完时清掉 `KILL_ON_JOB_CLOSE`：命令自己拉起的常驻服务是用户要的，
    /// 不该因为「命令结束 + 句柄关闭」被连带杀掉（与 `ProcessTree::disarm` 同一条口径）。
    fn disarm(&self) {
        self.write_limits(self.limits, 0);
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: 句柄由本结构体独占。
            unsafe {
                CloseHandle(self.raw);
            }
        }
    }
}

unsafe impl Send for JobObject {}

/// 启动一个沙箱进程并抓完输出。
///
/// 三条启动路径按 `Sandbox::level` 降序试：AppContainer → 受限令牌 → 普通进程 + job。
/// 无论走哪条，进程都先以 `CREATE_SUSPENDED` 起、**挂进 job 再 resume** —— 否则孙进程
/// 会有逃出 job 的窗口期。返回值里的 `meta.level` 是**真正走通**的那一级。
pub fn exec(
    sandbox: &Sandbox,
    command: &str,
    cwd: Option<&Path>,
    timeout: Duration,
    max_out: usize,
    cancel: &dyn CancelFlag,
) -> Result<Outcome, String> {
    let mut meta = ExecMeta::default();

    let attrs = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        security_descriptor: std::ptr::null_mut(),
        inherit_handle: 1,
    };
    let (out_r, out_w) = pipe_pair(&attrs)?;
    let (err_r, err_w) = match pipe_pair(&attrs) {
        Ok(v) => v,
        Err(e) => {
            // SAFETY: 上一对的句柄归本函数所有。
            unsafe {
                CloseHandle(out_r);
                CloseHandle(out_w);
            }
            return Err(e);
        }
    };
    // 读端不许被继承：否则子进程自己也攥着写端，EOF 永不到来（`run_shell` 的读线程
    // 早就踩过这个坑的另一面）。
    // SAFETY: 两个句柄都有效。
    unsafe {
        SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);
    }

    // `cmd.exe /C <command>`：用户写的本来就是 shell 语法（与 Cmd 工具同形）。
    let mut cmdline = wide("cmd.exe /C ");
    cmdline.pop(); // 去掉 wide() 的 NUL，继续拼
    cmdline.extend(command.encode_utf16());
    cmdline.push(0);
    let cwd_w = cwd.map(|p| wide(&p.display().to_string()));

    // ── 属性表：只有 AppContainer 需要 ──
    let mut siex = startup_ex(out_w, err_w);
    let mut attr_buf: Vec<u8> = Vec::new();
    let mut caps: Vec<SidAndAttributes> = Vec::new();
    let mut cap_sid: Option<OwnedSid> = None;
    let mut sc = SecurityCapabilities {
        app_container_sid: std::ptr::null_mut(),
        capabilities: std::ptr::null_mut(),
        capability_count: 0,
        reserved: 0,
    };
    let wants_container = sandbox.level() == SandboxLevel::AppContainer
        && sandbox.app_container_sid.is_some();
    if wants_container {
        if let Some(sid) = sandbox.app_container_sid.as_ref() {
            if sandbox.spec.network {
                let mut raw: Psid = std::ptr::null_mut();
                let w = wide(NETWORK_CAPABILITY_SID);
                // SAFETY: w 是本函数的宽字符串；raw 成功后归 cap_sid 管。
                let ok = unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut raw) };
                if ok != 0 && !raw.is_null() {
                    caps.push(SidAndAttributes {
                        sid: raw,
                        attributes: SE_GROUP_ENABLED,
                    });
                    cap_sid = Some(OwnedSid {
                        raw,
                        from_profile: false,
                    });
                } else {
                    crate::log::warn("网络能力 SID 解析失败 —— 本次按无网络执行");
                }
            }
            sc.app_container_sid = sid.as_ptr();
            sc.capabilities = if caps.is_empty() {
                std::ptr::null_mut()
            } else {
                caps.as_mut_ptr()
            };
            sc.capability_count = caps.len() as u32;
        }
        let mut size: usize = 0;
        // SAFETY: 标准两段式调用：先问大小。
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        }
        if size > 0 {
            attr_buf = vec![0u8; size];
            // SAFETY: 缓冲区按 API 报的大小分配。
            let ok = unsafe {
                InitializeProcThreadAttributeList(attr_buf.as_mut_ptr() as *mut c_void, 1, 0, &mut size)
            };
            if ok != 0 {
                siex.attribute_list = attr_buf.as_mut_ptr() as *mut c_void;
                // SAFETY: sc 活到 exec 结束（本函数栈上），属性表只引用它。
                let ok = unsafe {
                    UpdateProcThreadAttribute(
                        siex.attribute_list,
                        0,
                        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                        &mut sc as *mut SecurityCapabilities as *mut c_void,
                        std::mem::size_of::<SecurityCapabilities>(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    crate::log::warn(
                        "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) 失败 —— 本次不用容器",
                    );
                    // SAFETY: 表是上一行建的。
                    unsafe {
                        DeleteProcThreadAttributeList(siex.attribute_list);
                    }
                    attr_buf.clear();
                    siex.attribute_list = std::ptr::null_mut();
                }
            } else {
                attr_buf.clear();
            }
        }
    }

    // CMD-068：显式传一份**剥掉宿主私有变量**的环境块，而不是 `nullptr`（= 继承全部）。
    // 三条启动路径共用同一份；块活到 `unsafe` 块结束，指针只在 CreateProcess* 调用期间
    // 被内核读取，因此不需要额外所有权管理。
    let env_block = child_environment_block();
    let env_ptr = env_block.as_ptr() as *const c_void;

    let mut pi = ProcessInformation {
        process: std::ptr::null_mut(),
        thread: std::ptr::null_mut(),
        process_id: 0,
        thread_id: 0,
    };
    let mut level = sandbox.level();
    let mut created = false;
    // SAFETY: 实参在本函数内全部有效；pi / 句柄由下面统一关闭。
    unsafe {
        if wants_container && !attr_buf.is_empty() {
            let flags = CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT;
            let ok = CreateProcessW(
                std::ptr::null(),
                cmdline.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                env_ptr,
                cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                &mut siex as *mut StartupInfoExW as *mut StartupInfoW,
                &mut pi,
            );
            created = ok != 0;
            if !created {
                let err = GetLastError();
                crate::log::warn(format!("AppContainer 启动失败(err={err}) —— 降级重试"));
            }
        }
        if !created && sandbox.level() != SandboxLevel::JobOnly {
            let mut token: Handle = std::ptr::null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
                &mut token,
            ) != 0
                && !token.is_null()
            {
                let mut restricted: Handle = std::ptr::null_mut();
                let ok = CreateRestrictedToken(
                    token,
                    DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &mut restricted,
                );
                if ok != 0 && !restricted.is_null() {
                    let mut si = startup_ex(std::ptr::null_mut(), std::ptr::null_mut());
                    si.startup_info.std_output = out_w;
                    si.startup_info.std_error = err_w;
                    let ok = CreateProcessAsUserW(
                        restricted,
                        std::ptr::null(),
                        cmdline.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        1,
                        CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                        env_ptr,
                        cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                        &mut si.startup_info,
                        &mut pi,
                    );
                    created = ok != 0;
                    if created {
                        level = SandboxLevel::RestrictedToken;
                    } else {
                        let err = GetLastError();
                        crate::log::warn(format!(
                            "受限令牌启动失败(err={err}) —— 退到 JobOnly 口径"
                        ));
                    }
                    CloseHandle(restricted);
                }
                CloseHandle(token);
            }
        }
        if !created {
            // 最后一条路：普通进程 + job。**不构成隔离**，头部行会如实写 job_only。
            let mut si = startup_ex(std::ptr::null_mut(), std::ptr::null_mut());
            si.startup_info.std_output = out_w;
            si.startup_info.std_error = err_w;
            let ok = CreateProcessW(
                std::ptr::null(),
                cmdline.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                env_ptr,
                cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                &mut si.startup_info,
                &mut pi,
            );
            if ok == 0 {
                let err = GetLastError();
                CloseHandle(out_r);
                CloseHandle(out_w);
                CloseHandle(err_r);
                CloseHandle(err_w);
                return Err(format!(
                    "CreateProcess failed(err={err}); the sandbox could not start a shell at all"
                ));
            }
            level = SandboxLevel::JobOnly;
        }
    }
    meta.level = level;
    if !attr_buf.is_empty() {
        // SAFETY: 表是 InitializeProcThreadAttributeList 建的，进程已起、属性已拷走。
        unsafe {
            DeleteProcThreadAttributeList(attr_buf.as_mut_ptr() as *mut c_void);
        }
    }

    // 父进程立刻放掉写端（否则读不到 EOF）。
    // SAFETY: 两个写端由本进程独占。
    unsafe {
        CloseHandle(out_w);
        CloseHandle(err_w);
    }
    // 挂 job（进程还 suspended ⇒ 没有窗口期），再把 `ProcessTree` 武装成兜底：
    // from_pid 形态没有 job，它的 kill_all 走 `taskkill /T /F`，补上「job 建不出来」那一段。
    let job = JobObject::create(JobLimits::default());
    if let Some(j) = job.as_ref() {
        if !j.assign(pi.process) {
            crate::log::warn("AssignProcessToJobObject 失败 —— 只靠 taskkill 兜底");
        }
    }
    let mut tree = crate::process_tree::ProcessTree::from_pid(pi.process_id);
    // SAFETY: pi.thread 有效（CREATE_SUSPENDED 起出来的）。
    unsafe {
        ResumeThread(pi.thread);
        CloseHandle(pi.thread);
    }

    // ── 抽干两路管道 ──
    let out_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let err_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h_out = spawn_drain(out_r, Arc::clone(&out_buf), Arc::clone(&done), max_out);
    let h_err = spawn_drain(err_r, Arc::clone(&err_buf), Arc::clone(&done), max_out);

    // ── 等：退出 / 回合取消 / 用户停止 / 超时，四件事一起看 ──
    let started = std::time::Instant::now();
    let mut exit_code: Option<i32> = None;
    loop {
        let mut code: u32 = 0;
        // SAFETY: pi.process 有效，直到下面 CloseHandle。
        let exited = unsafe { GetExitCodeProcess(pi.process, &mut code) } != 0
            && code != STILL_ACTIVE;
        if exited {
            exit_code = Some(code as i32);
            break;
        }
        if cancel.turn_cancelled() || cancel.stop() {
            meta.stopped = true;
            break;
        }
        if started.elapsed() > timeout {
            meta.timed_out = true;
            break;
        }
        // SAFETY: 只是等一个内核事件 / 超时，不消耗句柄。
        unsafe {
            WaitForSingleObject(pi.process, 25);
        }
    }
    if meta.stopped || meta.timed_out {
        // 先 job（内核一次性结账、连曾孙），再 taskkill 兜底，最后 TerminateProcess。
        if let Some(j) = job.as_ref() {
            j.terminate();
        }
        tree.kill_all();
        // SAFETY: 句柄仍有效；进程可能已退出，失败无所谓。
        unsafe {
            TerminateProcess(pi.process, 1);
        }
    }

    // 读线程收尾：**有界**等待（管道可能被孙进程攥着 —— 与 `tools::run_shell` 同一个坑）。
    let join_start = std::time::Instant::now();
    while done.load(Ordering::Relaxed) < 2 {
        if join_start.elapsed() > Duration::from_millis(2_000) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for h in [h_out, h_err].into_iter().flatten() {
        // 仍攥着管道的读线程无法 join（会永久阻塞）—— 只 join 已经结束的。
        if h.is_finished() {
            let _ = h.join();
        }
    }
    // SAFETY: 进程句柄归本函数所有。
    unsafe {
        CloseHandle(pi.process);
    }
    // 正常跑完 ⇒ 解除武装：命令自己拉起的常驻服务不该被连带杀掉。
    if exit_code.is_some() {
        if let Some(j) = job.as_ref() {
            j.disarm();
        }
        tree.disarm();
    }
    drop(tree);
    drop(job);
    drop(cap_sid);

    let out_bytes = out_buf.lock().map(|v| v.clone()).unwrap_or_default();
    let err_bytes = err_buf.lock().map(|v| v.clone()).unwrap_or_default();
    meta.stdout_bytes = out_bytes.len();
    meta.stderr_bytes = err_bytes.len();
    meta.truncated = out_bytes.len() >= max_out || err_bytes.len() >= max_out;
    meta.exit_code = exit_code;
    meta.level = level;

    Ok(Outcome {
        meta,
        stdout: decode(&out_bytes),
        stderr: decode(&err_bytes),
        note: None,
    })
}

/// 全零的 `STARTUPINFOEXW`（里面有裸指针，不用 `zeroed()`，显式写更清楚）。
pub(super) fn startup_ex(out: Handle, err: Handle) -> StartupInfoExW {
    StartupInfoExW {
        startup_info: StartupInfoW {
            cb: std::mem::size_of::<StartupInfoExW>() as u32,
            reserved: std::ptr::null_mut(),
            desktop: std::ptr::null_mut(),
            title: std::ptr::null_mut(),
            x: 0,
            y: 0,
            x_size: 0,
            y_size: 0,
            x_count_chars: 0,
            y_count_chars: 0,
            fill_attribute: 0,
            flags: STARTF_USESTDHANDLES,
            show_window: 0,
            reserved2: 0,
            reserved2_ptr: std::ptr::null_mut(),
            std_input: std::ptr::null_mut(),
            std_output: out,
            std_error: err,
        },
        attribute_list: std::ptr::null_mut(),
    }
}

pub(super) fn pipe_pair(attrs: &SecurityAttributes) -> Result<(Handle, Handle), String> {
    let mut r: Handle = std::ptr::null_mut();
    let mut w: Handle = std::ptr::null_mut();
    // SAFETY: 出参是局部变量；成功后两个句柄归调用方。
    let ok = unsafe { CreatePipe(&mut r, &mut w, attrs, 0) };
    if ok == 0 || r.is_null() || w.is_null() {
        // SAFETY: 只是读错误码。
        return Err(format!("CreatePipe failed(err={})", unsafe { GetLastError() }));
    }
    Ok((r, w))
}

/// 起一个读线程把管道抽干。`max_out` 之后**继续读但不再存** —— 不读会把子进程憋死。
pub(super) fn spawn_drain(
    handle: Handle,
    sink: Arc<std::sync::Mutex<Vec<u8>>>,
    done: Arc<std::sync::atomic::AtomicUsize>,
    max_out: usize,
) -> Option<std::thread::JoinHandle<()>> {
    // 句柄本质上是个整数，跨线程移交是安全的；Rust 的裸指针默认不 Send，
    // 这里用一个只包指针的壳把所有权明确地交给读线程（生产代码里唯一的 unsafe impl）。
    struct Pipe(Handle);
    impl Pipe {
        /// 用方法取走指针（而不是 `pipe.0`）：2021 的精确捕获会闭包只捕获那个字段，
        /// 于是 `Send` 判据落在裸指针上、`Pipe` 的 impl 被绕过。
        fn take(self) -> Handle {
            self.0
        }
    }
    unsafe impl Send for Pipe {}
    let pipe = Pipe(handle);
    std::thread::Builder::new()
        .name("lunac-sbx-drain".into())
        .spawn(move || {
            let handle = pipe.take();
            let mut buf = vec![0u8; 8192];
            loop {
                let mut read: u32 = 0;
                // SAFETY: handle 归本线程使用（父进程启动后就不再持有它）。
                let ok = unsafe {
                    ReadFile(
                        handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut read,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || read == 0 {
                    break;
                }
                if let Ok(mut v) = sink.lock() {
                    let room = max_out.saturating_sub(v.len());
                    if room > 0 {
                        let take = room.min(read as usize);
                        v.extend_from_slice(&buf[..take]);
                    }
                }
            }
            // SAFETY: 本线程是唯一持有者。
            unsafe {
                CloseHandle(handle);
            }
            done.fetch_add(1, Ordering::Relaxed);
        })
        .ok()
}

/// 字节 → 文本：先严 UTF-8，不合法再按 GBK 兜底。
///
/// GBK 有一万多个码位，手写映射表的代价远大于收益，而这里**只影响显示**
/// （退出码与字节数才是判定依据）⇒ 非 UTF-8 的字节按 Latin-1 逐字节呈现，
/// 并明确标注「编码未识别」，不假装是正常中文。
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let mut s = String::with_capacity(bytes.len());
            for b in bytes {
                s.push(*b as char);
            }
            s.push_str("\n[bytes were not valid UTF-8; shown as Latin-1]");
            s
        }
    }
}
