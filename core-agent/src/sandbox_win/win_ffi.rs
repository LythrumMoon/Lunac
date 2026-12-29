// core-agent/src/sandbox_win/win_ffi.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use std::ffi::c_void;

pub type Handle = *mut c_void;
pub type Psid = *mut c_void;

// ── 常量 ──
pub const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// `lpEnvironment` 是 UTF-16 环境块（CMD-068）：不带这个标志时内核按 ANSI 解读。
pub const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
pub const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
/// `ProcThreadAttributeValue(ProcThreadAttributeSecurityCapabilities=9, FALSE, TRUE, FALSE)`
pub const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;
pub const SE_GROUP_ENABLED: u32 = 0x0000_0004;
pub const TRUSTEE_IS_SID: i32 = 0;
pub const TRUSTEE_IS_USER: i32 = 1;
pub const GRANT_ACCESS: i32 = 1;
pub const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 0x3;
pub const SE_FILE_OBJECT: i32 = 1;
pub const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
pub const STILL_ACTIVE: u32 = 259;
/// `FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE`
pub const READ: u32 = 0x0012_0089;
pub const WRITE: u32 = 0x0012_0116;
pub const EXEC: u32 = 0x0012_00A0;
pub const DELETE: u32 = 0x0001_0000;

/// 「会改变文件内容或属性」的那几位，**不含** `READ_CONTROL` / `SYNCHRONIZE`
/// （`0x0012_0000`）这类读写两侧共用的标准位 —— `FILE_GENERIC_WRITE` 里也含它们，
/// 所以直接拿 `READ|EXEC` 与 `WRITE` 做 AND 会误报。
///
/// `FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES |
///  DELETE | WRITE_DAC | WRITE_OWNER`
pub const WRITE_BITS: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0010
    | 0x0000_0100
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000;
pub const DISABLE_MAX_PRIVILEGE: u32 = 0x0000_0001;
pub const LUA_TOKEN: u32 = 0x0000_0004;
pub const TOKEN_QUERY: u32 = 0x0008;
pub const TOKEN_DUPLICATE: u32 = 0x0002;
pub const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
pub const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
pub const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
pub const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
pub const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;

/// 授给 AppContainer 的文件权限（只读档只要前两项）。
pub fn file_access(writable: bool) -> u32 {
    if writable {
        READ | WRITE | EXEC | DELETE
    } else {
        READ | EXEC
    }
}

/// 只读路径的授权掩码，并且**强制**断言它一位写权限都不含。
///
/// `file_access(false)` 是纯常量表达式，任何人不小心把 `WRITE` 加进去都不会有
/// 编译期反应；这里在运行时（debug 断言）把住这道门，工具链目录的授权只能走这个
/// 入口，于是「只读目录被授了写权限」永远不会静默发生。
pub fn read_exec_access() -> u32 {
    let mask = file_access(false);
    debug_assert_eq!(
        mask & WRITE_BITS,
        0,
        "只读授权掩码里出现了写位（mask={mask:#x}）"
    );
    mask
}

// ── 结构体 ──
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SidAndAttributes {
    pub sid: Psid,
    pub attributes: u32,
}

#[repr(C)]
pub struct SecurityCapabilities {
    pub app_container_sid: Psid,
    pub capabilities: *mut SidAndAttributes,
    pub capability_count: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct StartupInfoW {
    pub cb: u32,
    pub reserved: *mut u16,
    pub desktop: *mut u16,
    pub title: *mut u16,
    pub x: u32,
    pub y: u32,
    pub x_size: u32,
    pub y_size: u32,
    pub x_count_chars: u32,
    pub y_count_chars: u32,
    pub fill_attribute: u32,
    pub flags: u32,
    pub show_window: u16,
    pub reserved2: u16,
    pub reserved2_ptr: *mut u8,
    pub std_input: Handle,
    pub std_output: Handle,
    pub std_error: Handle,
}

#[repr(C)]
pub struct StartupInfoExW {
    pub startup_info: StartupInfoW,
    pub attribute_list: *mut c_void,
}

#[repr(C)]
pub struct ProcessInformation {
    pub process: Handle,
    pub thread: Handle,
    pub process_id: u32,
    pub thread_id: u32,
}

#[repr(C)]
pub struct SecurityAttributes {
    pub length: u32,
    pub security_descriptor: *mut c_void,
    pub inherit_handle: i32,
}

#[repr(C)]
pub struct TrusteeW {
    pub multiple_trustee: *mut c_void,
    pub multiple_trustee_operation: i32,
    pub trustee_form: i32,
    pub trustee_type: i32,
    pub name: *mut u16,
}

#[repr(C)]
pub struct ExplicitAccessW {
    pub access_permissions: u32,
    pub access_mode: i32,
    pub inheritance: u32,
    pub trustee: TrusteeW,
}

#[repr(C)]
#[derive(Default)]
pub struct JobBasicLimit {
    pub per_process_user_time: i64,
    pub per_job_user_time: i64,
    pub limit_flags: u32,
    pub minimum_working_set: usize,
    pub maximum_working_set: usize,
    pub active_process_limit: u32,
    pub affinity: usize,
    pub priority_class: u32,
    pub scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct IoCounters {
    pub read_operations: u64,
    pub write_operations: u64,
    pub other_operations: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub other_bytes: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct JobExtendedLimit {
    pub basic: JobBasicLimit,
    pub io: IoCounters,
    pub process_memory_limit: usize,
    pub job_memory_limit: usize,
    pub peak_process_memory: usize,
    pub peak_job_memory: usize,
}

// ── 导入 ──
#[link(name = "kernel32")]
extern "system" {
    pub(super) fn GetLastError() -> u32;
    pub(super) fn CreatePipe(
        read: *mut Handle,
        write: *mut Handle,
        attrs: *const SecurityAttributes,
        size: u32,
    ) -> i32;
    pub(super) fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    pub(super) fn ReadFile(
        file: Handle,
        buf: *mut u8,
        to_read: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    pub(super) fn CloseHandle(handle: Handle) -> i32;
    pub(super) fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    pub(super) fn TerminateProcess(process: Handle, code: u32) -> i32;
    pub(super) fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    pub(super) fn GetCurrentProcess() -> Handle;
    pub(super) fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    pub(super) fn CreateProcessW(
        app: *const u16,
        cmdline: *mut u16,
        proc_attrs: *const c_void,
        thread_attrs: *const c_void,
        inherit: i32,
        flags: u32,
        env: *const c_void,
        cwd: *const u16,
        startup: *mut StartupInfoW,
        info: *mut ProcessInformation,
    ) -> i32;
    pub(super) fn CreateProcessAsUserW(
        token: Handle,
        app: *const u16,
        cmdline: *mut u16,
        proc_attrs: *const c_void,
        thread_attrs: *const c_void,
        inherit: i32,
        flags: u32,
        env: *const c_void,
        cwd: *const u16,
        startup: *mut StartupInfoW,
        info: *mut ProcessInformation,
    ) -> i32;
    pub(super) fn InitializeProcThreadAttributeList(
        list: *mut c_void,
        count: u32,
        flags: u32,
        size: *mut usize,
    ) -> i32;
    pub(super) fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *mut c_void,
        size: usize,
        prev: *mut c_void,
        ret: *mut usize,
    ) -> i32;
    pub(super) fn DeleteProcThreadAttributeList(list: *mut c_void);
    pub(super) fn ResumeThread(thread: Handle) -> u32;
    pub(super) fn LocalFree(p: *mut c_void) -> *mut c_void;
    pub(super) fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> Handle;
    pub(super) fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, len: u32) -> i32;
    pub(super) fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    pub(super) fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    pub(super) fn CreateRestrictedToken(
        existing: Handle,
        flags: u32,
        disable_count: u32,
        disable: *const SidAndAttributes,
        delete_count: u32,
        delete: *const SidAndAttributes,
        restrict_count: u32,
        restrict: *const SidAndAttributes,
        token: *mut Handle,
    ) -> i32;
    pub(super) fn ConvertStringSidToSidW(s: *const u16, sid: *mut Psid) -> i32;
    pub(super) fn FreeSid(sid: Psid) -> Psid;
    pub(super) fn GetNamedSecurityInfoW(
        name: *const u16,
        object_type: i32,
        info: u32,
        owner: *mut Psid,
        group: *mut Psid,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
    pub(super) fn SetNamedSecurityInfoW(
        name: *mut u16,
        object_type: i32,
        info: u32,
        owner: Psid,
        group: Psid,
        dacl: *mut c_void,
        sacl: *mut c_void,
    ) -> u32;
    pub(super) fn SetEntriesInAclW(
        count: u32,
        entries: *const ExplicitAccessW,
        old_acl: *const c_void,
        new_acl: *mut *mut c_void,
    ) -> u32;
    pub(super) fn GetSecurityDescriptorDacl(
        sd: *const c_void,
        present: *mut i32,
        dacl: *mut *mut c_void,
        defaulted: *mut i32,
    ) -> i32;
}

#[link(name = "userenv")]
extern "system" {
    pub(super) fn CreateAppContainerProfile(
        name: *const u16,
        display: *const u16,
        desc: *const u16,
        caps: *const SidAndAttributes,
        cap_count: u32,
        sid: *mut Psid,
    ) -> i32;
    pub(super) fn DeriveAppContainerSidFromAppContainerName(name: *const u16, sid: *mut Psid) -> i32;
}

/// AppContainer profile 的名字（同一台机器上只有一个 agent 沙箱身份）。
pub const CONTAINER_NAME: &str = "Lunac.Agent.Sandbox";
/// `WinCapabilityInternetClientSid`（出站网络能力）。
pub(super) const NETWORK_CAPABILITY_SID: &str = "S-1-15-3-1";

/// Rust 字符串 → 以 NUL 结尾的宽字符串。
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 这个环境变量名是不是「绝不传给 shell」的宿主私有项（ASCII 大小写不敏感）。
///
/// Windows 环境变量名本身就大小写不敏感，`LUNAC_AI_CONFIG` 与 `lunac_ai_config`
/// 指向同一个值 —— 只按原样比较会漏掉后者。
pub fn env_key_is_stripped(key: &std::ffi::OsStr) -> bool {
    let Some(key) = key.to_str() else {
        return false;
    };
    crate::tools::SHELL_STRIPPED_ENV_VARS
        .iter()
        .any(|stripped| key.eq_ignore_ascii_case(stripped))
}

/// 构造传给 `CreateProcessW` / `CreateProcessAsUserW` 的 UTF-16 环境块。
///
/// 形态是 `KEY=VALUE\0KEY=VALUE\0…\0`（**双 NUL 结尾**）；空环境块必须是 `\0\0`，
/// 只有一个 NUL 会被内核当成「块里还有一项」而读到越界。
/// 剥掉的键见 `crate::tools::SHELL_STRIPPED_ENV_VARS` —— 与 `Cmd` / `PowerShell`
/// 的 `env_remove` 同一张表，两处不许各写一份（必然漂移）。
pub fn build_environment_block<I>(vars: I) -> Vec<u16>
where
    I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    use std::os::windows::ffi::OsStrExt;
    let mut block: Vec<u16> = Vec::new();
    for (key, value) in vars {
        if key.is_empty() || key.to_string_lossy().contains('=') {
            continue;
        }
        if env_key_is_stripped(&key) {
            continue;
        }
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    if block.len() == 1 {
        // 没有留下任何变量：补齐第二个 NUL。
        block.push(0);
    }
    block
}

/// 当前进程环境的「sans 宿主私有变量」版本（每次执行现算，不缓存 —— 宿主可以在
/// 会话中途改这些值，缓存只会把旧值带进来）。
pub fn child_environment_block() -> Vec<u16> {
    build_environment_block(std::env::vars_os())
}

/// 拥有所有权的 SID。`from_profile` 区分释放用 `FreeSid` 还是 `LocalFree`。
pub struct OwnedSid {
    pub(super) raw: Psid,
    pub(super) from_profile: bool,
}

impl OwnedSid {
    pub fn as_ptr(&self) -> Psid {
        self.raw
    }
}

impl Drop for OwnedSid {
    fn drop(&mut self) {
        if self.raw.is_null() {
            return;
        }
        // SAFETY: 指针来自 CreateAppContainerProfile / Derive… / ConvertStringSidToSidW，
        // 且只在这里释放一次（结构体独占所有权）。
        unsafe {
            if self.from_profile {
                FreeSid(self.raw);
            } else {
                LocalFree(self.raw);
            }
        }
    }
}

// OwnedSid 只是一个我们独占的裸指针：跨线程移交（Restorer 在 Arc<Mutex<…>> 里）是安全的。
unsafe impl Send for OwnedSid {}

/// 拥有所有权的安全描述符（`GetNamedSecurityInfoW` 的产物，`LocalFree` 释放）。
pub struct OwnedSd {
    pub(super) raw: *mut c_void,
}

impl OwnedSd {
    pub fn is_null(&self) -> bool {
        self.raw.is_null()
    }
}

impl Drop for OwnedSd {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: 由 GetNamedSecurityInfoW 分配、这里独占释放。
            unsafe {
                LocalFree(self.raw);
            }
        }
    }
}

unsafe impl Send for OwnedSd {}
