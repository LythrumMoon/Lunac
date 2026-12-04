//! Wintun 用户态驱动（`wintun.dll`）的动态加载与安装器（**仅 Windows**）。
//!
//! 为什么动态加载而不是链接：`wintun.dll` 是**可选**组件。静态链接会让「没装驱动」
//! 直接变成「整个程序起不来」。这里走 `LoadLibraryW` + `GetProcAddress`：拿不到库
//! 就如实报「缺驱动」，TUN 开关显示成需要安装，其余功能完全不受影响。
//!
//! 四条纪律：
//!   1. **零新 crate** —— 导出表靠系统 `LoadLibraryW`，SHA-256 用已在依赖树里的
//!      `ring`，ZIP 解包（含裸 deflate 解压）在本文件内自己实现。
//!   2. **不 `unwrap()` / `expect()`** —— 任何一步失败都回 `Err(String)`，中文原因。
//!   3. **RAII** —— `WintunLibrary` / `WintunAdapter` / `WintunSession` 按依赖顺序
//!      持有，`Drop` 负责 `WintunCloseAdapter` / `WintunEndSession` / `FreeLibrary`。
//!   4. **先校验再解包** —— 绝不把未核对的字节写进 `Modules/proxy/`。

use std::ffi::{c_void, OsStr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 官方 0.14.1 构建包的固定地址。
const DOWNLOAD_URL: &str = "https://www.wintun.net/builds/wintun-0.14.1.zip";
/// 该包的 SHA-256（下载后必须逐字节核对，绝不「先解包再说」）。
const EXPECTED_SHA256: &str = "07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51";
/// 下载上限：官方包约 430 KB，4 MiB 是很宽的余量。
const MAX_DOWNLOAD: usize = 4 * 1024 * 1024;
/// 解包上限：防止一个「看着像 zip」的包把内存吃光。
const MAX_UNPACKED: usize = 16 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 适配器名（出现在「网络连接」里；写死便于清理自己留下的路由）。
pub const ADAPTER_NAME: &str = "LunacTun";
/// 驱动要求的池名（同一 pool 下的适配器可被 `WintunOpenAdapter` 找到）。
const ADAPTER_POOL: &str = "Lunac";
/// TUN 网卡自身的地址与前缀长度（`198.18.0.1/16`，与 Fake-IP 池同一段）。
pub const ADAPTER_ADDRESS: [u8; 4] = [198, 18, 0, 1];
pub const ADAPTER_PREFIX_LEN: u8 = 16;
/// 会话环形缓冲（Wintun 要求 `0x20000..=0x4000000`）。
pub const SESSION_CAPACITY: u32 = 0x4_0000;

/// 驱动是否可用，以及实际会加载哪个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverStatus {
    pub available: bool,
    pub path: Option<PathBuf>,
    /// 不可用时的原因（中文，可直接展示给用户）。
    pub reason: String,
}

// ─────────────────────────── 候选路径 ───────────────────────────

/// 安装目标：`<root>/plugins/proxy/wintun.dll`（CMD-047A；旧位置 `<root>/Modules/proxy/`）。
pub fn target_path(root: &Path) -> PathBuf {
    crate::paths::plugin_dir(root, "proxy").join("wintun.dll")
}

/// 搜索顺序有意义：`plugins/proxy` 是安装器写入的位置，优先；旧布局的
/// `Modules/proxy`（只读回退，开发版升级途中不至于找不到），最后是
/// `<root>/wintun.dll` 留给「用户自己丢一份进来」的临时用法。
pub fn candidate_paths(root: &Path) -> Vec<PathBuf> {
    vec![
        target_path(root),
        crate::paths::legacy_plugin_dir(root, "proxy").join("wintun.dll"),
        root.join("wintun.dll"),
    ]
}

/// 第一个真正存在的 `wintun.dll`。
pub fn locate_driver(root: &Path) -> Option<PathBuf> {
    candidate_paths(root).into_iter().find(|path| path.is_file())
}

/// 带原因的驱动状态（给 `tun_status_json` 与安装提示用）。
pub fn driver_status(root: &Path) -> DriverStatus {
    match locate_driver(root) {
        Some(path) => DriverStatus {
            available: true,
            path: Some(path),
            reason: String::new(),
        },
        None => DriverStatus {
            available: false,
            path: None,
            reason: format!("缺少 wintun.dll（应位于 {}）", target_path(root).display()),
        },
    }
}

// ─────────────────────────── 导出函数表 ───────────────────────────

type AdapterHandle = *mut c_void;
type SessionHandle = *mut c_void;

/// Wintun 的导出函数表。
///
/// 只解析**真正会被调用**的 10 个导出，不多不少 —— 检查清单与字段表必须是同一份
/// 东西，否则「缺哪个导出」的判断会和「能不能用」脱节。
///
/// 官方 0.14.1 还有 `WintunGetRunningDriverVersion` 与 `WintunGetReadWaitEvent`，
/// 这里**故意不要求**：前者只是版本展示，后者我们不用（读循环用 2 ms 轮询，
/// 不依赖读事件）。要求了反而会让一批只缺这两个导出的旧构建装不上。
///
/// **ABI 纪律**：签名必须逐字照抄官方 `wintun.h`（0.14.1）。写错参数个数是
/// `extern "system"` 下最阴的一类 bug —— 多传一个 / 少传一个都不会在编译期报错，
/// 只会把某一个参数挪到错误的寄存器里，然后在第一次调用时崩掉。
#[derive(Clone, Copy)]
struct WintunApi {
    /// `WintunCreateAdapter(LPCWSTR Name, LPCWSTR TunnelType, const GUID *RequestedGUID)` —— **3** 个参数。
    create_adapter:
        unsafe extern "system" fn(*const u16, *const u16, *const c_void) -> AdapterHandle,
    open_adapter: unsafe extern "system" fn(*const u16) -> AdapterHandle,
    close_adapter: unsafe extern "system" fn(AdapterHandle),
    get_adapter_luid: unsafe extern "system" fn(AdapterHandle, *mut u64),
    start_session: unsafe extern "system" fn(AdapterHandle, u32) -> SessionHandle,
    end_session: unsafe extern "system" fn(SessionHandle),
    receive_packet: unsafe extern "system" fn(SessionHandle, *mut u32) -> *mut u8,
    release_receive_packet: unsafe extern "system" fn(SessionHandle, *const u8),
    allocate_send_packet: unsafe extern "system" fn(SessionHandle, u32) -> *mut u8,
    send_packet: unsafe extern "system" fn(SessionHandle, *const u8),
}

impl WintunApi {
    /// 逐个 `GetProcAddress`。任一个缺失 ⇒ 整库视为不可用（版本不匹配）。
    unsafe fn resolve(module: &LibraryHandle) -> Result<Self, String> {
        let mut missing: Vec<&str> = Vec::new();
        // 缺失时塞空指针：下面的 `if missing.is_empty()` 保证它永不被调用。
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                match module.symbol($name) {
                    Some(ptr) => std::mem::transmute::<*const c_void, $ty>(ptr),
                    None => {
                        missing.push($name);
                        null_sym::<$ty>()
                    }
                }
            }};
        }
        let api = WintunApi {
            create_adapter: sym!(
                "WintunCreateAdapter",
                unsafe extern "system" fn(*const u16, *const u16, *const c_void) -> AdapterHandle
            ),
            open_adapter: sym!(
                "WintunOpenAdapter",
                unsafe extern "system" fn(*const u16) -> AdapterHandle
            ),
            close_adapter: sym!(
                "WintunCloseAdapter",
                unsafe extern "system" fn(AdapterHandle)
            ),
            get_adapter_luid: sym!(
                "WintunGetAdapterLUID",
                unsafe extern "system" fn(AdapterHandle, *mut u64)
            ),
            start_session: sym!(
                "WintunStartSession",
                unsafe extern "system" fn(AdapterHandle, u32) -> SessionHandle
            ),
            end_session: sym!(
                "WintunEndSession",
                unsafe extern "system" fn(SessionHandle)
            ),
            receive_packet: sym!(
                "WintunReceivePacket",
                unsafe extern "system" fn(SessionHandle, *mut u32) -> *mut u8
            ),
            release_receive_packet: sym!(
                "WintunReleaseReceivePacket",
                unsafe extern "system" fn(SessionHandle, *const u8)
            ),
            allocate_send_packet: sym!(
                "WintunAllocateSendPacket",
                unsafe extern "system" fn(SessionHandle, u32) -> *mut u8
            ),
            send_packet: sym!(
                "WintunSendPacket",
                unsafe extern "system" fn(SessionHandle, *const u8)
            ),
        };
        if missing.is_empty() {
            Ok(api)
        } else {
            Err(format!(
                "wintun.dll 版本不匹配：缺少导出 {}",
                missing.join(" / ")
            ))
        }
    }
}

/// 缺失导出用的空指针占位。全零位模式对函数指针是合法值（只是不能调用）；
/// `missing` 非空时整个 `WintunApi` 会被丢弃，所以这些占位永远不会被调用。
unsafe fn null_sym<T>() -> T {
    std::mem::zeroed()
}

/// 已加载的 `wintun.dll`。`Drop` = `FreeLibrary`。
pub struct WintunLibrary {
    /// 只为了在析构里 `FreeLibrary` 而存在，从不参与读 —— 用 `expect` 而不是 `allow`：
    /// 将来真有人读它，这条会在编译期报「expect 未生效」，提醒把这行删掉。
    #[expect(dead_code, reason = "模块句柄的唯一用途是 Drop 时的 FreeLibrary")]
    module: LibraryHandle,
    api: WintunApi,
}

impl WintunLibrary {
    /// 按 [`candidate_paths`] 的顺序加载第一个可用库。
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = locate_driver(root).ok_or_else(|| driver_status(root).reason)?;
        Self::load_from(&path)
    }

    /// 从指定路径加载（缺导出就在 `Err` 里点名是哪几个）。
    pub fn load_from(path: &Path) -> Result<Self, String> {
        let module = LibraryHandle::open(path)?;
        let api = unsafe { WintunApi::resolve(&module) }?;
        Ok(WintunLibrary { module, api })
    }

    /// 打开**已存在**的适配器（不创建）。用于回收上次崩溃留下的网卡。
    ///
    /// 入参是 `Arc<Self>` 而不是 `&self`：返回的 [`WintunAdapter`] 必须**自己**持有库的
    /// 一份强引用。否则调用方一旦在适配器还活着的时候放掉库，`FreeLibrary` 就会把
    /// `WintunCloseAdapter` / `WintunReceivePacket` 的代码段从内存里撤掉 —— 下一次调用
    /// 直接 `0xC0000005`。
    pub fn open_adapter(self: &Arc<Self>, name: &str) -> Result<WintunAdapter, String> {
        let wide = wide_name(name);
        let handle = unsafe { (self.api.open_adapter)(wide.as_ptr()) };
        if handle.is_null() {
            return Err(format!("打开 Wintun 适配器「{name}」失败"));
        }
        Ok(WintunAdapter {
            handle,
            api: self.api,
            library: Arc::clone(self),
        })
    }

    /// 创建（或复用同名）适配器。需要管理员权限，失败原因会原样带回。
    pub fn create_adapter(self: &Arc<Self>, name: &str) -> Result<WintunAdapter, String> {
        let adapter_name = wide_name(name);
        let pool_name = wide_name(ADAPTER_POOL);
        let handle = unsafe {
            (self.api.create_adapter)(
                adapter_name.as_ptr(),
                pool_name.as_ptr(),
                // `RequestedGUID = NULL` ⇒ 驱动自己生成（官方的第四种用法）。
                std::ptr::null(),
            )
        };
        if handle.is_null() {
            return Err(format!(
                "创建 Wintun 适配器「{name}」失败（需要以管理员身份运行）"
            ));
        }
        Ok(WintunAdapter {
            handle,
            api: self.api,
            library: Arc::clone(self),
        })
    }
}

/// 已打开的适配器。`Drop` = `WintunCloseAdapter`。
///
/// 持有 `Arc<WintunLibrary>`（不再是 `&'a LibraryHandle`）：库的生命周期由引用计数
/// 决定，最后一个放手的那个负责 `FreeLibrary`。这样适配器可以在 `TunHandle` 里
/// 长期存活，不需要调用方额外维持一个「库比适配器活得久」的借用。
pub struct WintunAdapter {
    handle: AdapterHandle,
    api: WintunApi,
    /// 库的强引用：**字段顺序即 drop 顺序**，适配器先关、库后卸。
    library: Arc<WintunLibrary>,
}

impl WintunAdapter {
    /// 适配器 LUID（配地址 / 路由都用它，比 if_index 稳定）。
    pub fn luid(&self) -> u64 {
        let mut luid = 0u64;
        unsafe { (self.api.get_adapter_luid)(self.handle, &mut luid) };
        luid
    }

    /// 开会话；`capacity` 按 Wintun 约定夹到 `0x20000..=0x4000000`。
    pub fn start_session(&self, capacity: u32) -> Result<WintunSession, String> {
        let capacity = capacity.clamp(0x2_0000, 0x400_0000);
        let handle = unsafe { (self.api.start_session)(self.handle, capacity) };
        if handle.is_null() {
            return Err("Wintun 会话创建失败（驱动未就绪？）".to_string());
        }
        Ok(WintunSession {
            handle,
            api: self.api,
        })
    }
}

impl Drop for WintunAdapter {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.api.close_adapter)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
        // `library` 留在字段上，这里的函数体结束后才轮到它 —— 顺序天然正确。
        let _ = &self.library;
    }
}

// SAFETY：适配器句柄由 Wintun 内部加锁；外面统一用 `Mutex` 串行化使用。
unsafe impl Send for WintunAdapter {}

/// 已开始的会话。`Drop` = `WintunEndSession`。
pub struct WintunSession {
    handle: SessionHandle,
    api: WintunApi,
}

impl WintunSession {
    /// 收一个包。`None` = 当前没有包（**不是**错误，Wintun 用 `ERROR_NO_MORE_ITEMS` 表达）。
    pub fn receive(&self) -> Option<Vec<u8>> {
        let mut size = 0u32;
        let packet = unsafe { (self.api.receive_packet)(self.handle, &mut size) };
        if packet.is_null() || size == 0 {
            return None;
        }
        // 内核指针在 `release_receive_packet` 之前有效：先拷出来再还。
        let bytes = unsafe { std::slice::from_raw_parts(packet, size as usize) }.to_vec();
        unsafe { (self.api.release_receive_packet)(self.handle, packet) };
        Some(bytes)
    }

    /// 发一个包。环满（`None`）时回 `false`，调用方自己决定是否重试 —— 不假装成功。
    pub fn send(&self, packet: &[u8]) -> bool {
        if packet.is_empty() {
            return false;
        }
        let size = match u32::try_from(packet.len()) {
            Ok(size) => size,
            Err(_) => return false,
        };
        let buffer = unsafe { (self.api.allocate_send_packet)(self.handle, size) };
        if buffer.is_null() {
            return false;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(packet.as_ptr(), buffer, packet.len());
            (self.api.send_packet)(self.handle, buffer);
        }
        true
    }
}

impl Drop for WintunSession {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.api.end_session)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

// SAFETY：与适配器同口径。
unsafe impl Send for WintunSession {}

// ─────────────────────────── LoadLibrary 包装 ───────────────────────────

/// 一个 `HMODULE` 的 RAII 包装（`Drop` = `FreeLibrary`）。
pub struct LibraryHandle {
    module: windows::Win32::Foundation::HMODULE,
}

impl LibraryHandle {
    fn open(path: &Path) -> Result<Self, String> {
        use windows::core::PCWSTR;
        use windows::Win32::System::LibraryLoader::LoadLibraryW;

        let wide = wide_os(path.as_os_str());
        match unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) } {
            Ok(module) if !module.is_invalid() => Ok(LibraryHandle { module }),
            _ => Err(format!(
                "加载 {} 失败（文件损坏 / 架构不匹配 / 无权限）",
                path.display()
            )),
        }
    }

    /// `GetProcAddress`，返回裸指针供 `transmute` 成具体签名。
    fn symbol(&self, name: &str) -> Option<*const c_void> {
        use windows::core::PCSTR;
        use windows::Win32::System::LibraryLoader::GetProcAddress;

        let mut buffer = Vec::with_capacity(name.len() + 1);
        buffer.extend_from_slice(name.as_bytes());
        buffer.push(0);
        let proc = unsafe { GetProcAddress(self.module, PCSTR::from_raw(buffer.as_ptr())) };
        proc.map(|f| f as *const c_void)
    }
}

impl Drop for LibraryHandle {
    fn drop(&mut self) {
        use windows::Win32::Foundation::FreeLibrary;
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

// SAFETY：模块句柄不可变且线程安全（导出表在 `resolve` 后不再变化）。
unsafe impl Send for LibraryHandle {}
unsafe impl Sync for LibraryHandle {}

unsafe impl Send for WintunLibrary {}
unsafe impl Sync for WintunLibrary {}

// ─────────────────────────── 安装器 ───────────────────────────

/// 下载 + 校验 + 解包官方 Wintun 包，原子写到 `<root>/Modules/proxy/wintun.dll`。
///
/// 顺序严格：**先**核 SHA-256，**再**解包，**最后**临时文件 + rename。
/// 任何一步失败都不会在目标位置留下半个文件。
pub fn install_wintun_driver(root: &Path) -> Result<PathBuf, String> {
    let archive = download_archive()?;
    verify_sha256(&archive, EXPECTED_SHA256)?;
    let entry = format!("wintun/bin/{}/wintun.dll", arch_dir());
    let blob = extract_zip_entry(&archive, &entry)?;
    write_atomically(&target_path(root), &blob)
}

/// 目标架构目录名（官方包只有这两个）。
fn arch_dir() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    }
}

fn download_archive() -> Result<Vec<u8>, String> {
    use std::io::Read;

    let client = reqwest::blocking::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(format!("lunac/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("创建下载客户端失败：{e}"))?;
    let mut response = client
        .get(DOWNLOAD_URL)
        .send()
        .map_err(|e| format!("下载 Wintun 失败：{e}"))?;
    if !response.status().is_success() {
        return Err(format!("下载 Wintun 失败：HTTP {}", response.status()));
    }
    let mut out: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let read = response
            .read(&mut chunk)
            .map_err(|e| format!("读取 Wintun 下载流失败：{e}"))?;
        if read == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..read]);
        if out.len() > MAX_DOWNLOAD {
            return Err(format!(
                "Wintun 包超过 {} MiB 上限，已中止",
                MAX_DOWNLOAD / 1024 / 1024
            ));
        }
    }
    if out.is_empty() {
        return Err("Wintun 下载结果为空".to_string());
    }
    Ok(out)
}

/// 逐字节比对 SHA-256（`ring` 已在依赖树里，不新增下载）。
fn verify_sha256(blob: &[u8], expected: &str) -> Result<(), String> {
    let digest = ring::digest::digest(&ring::digest::SHA256, blob);
    let actual = digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "Wintun 包校验失败：期望 {expected}，实际 {actual}（已丢弃，不安装）"
        ))
    }
}

/// 从 ZIP 里取出**指定路径**的单个文件。
///
/// 支持的压缩方式只有 stored（0）与 deflate（8）—— 官方包只用这两种。
/// `filename` 必须精确匹配：任何 `.` / `..` 段、绝对路径、反斜杠、盘符一律拒（路径穿越）。
fn extract_zip_entry(archive: &[u8], wanted: &str) -> Result<Vec<u8>, String> {
    let eocd = find_eocd(archive).ok_or("不是有效的 ZIP：找不到中央目录结尾")?;
    let at = |offset: usize, len: usize| -> Result<&[u8], String> {
        archive
            .get(offset..offset + len)
            .ok_or_else(|| "ZIP 结构越界".to_string())
    };
    let read_u16 = |bytes: &[u8], index: usize| -> u16 {
        u16::from_le_bytes([bytes[index], bytes[index + 1]])
    };
    let read_u32 = |bytes: &[u8], index: usize| -> u32 {
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ])
    };

    let tail = at(eocd, 22)?;
    let entries = read_u16(tail, 10) as usize;
    let mut offset = read_u32(tail, 16) as usize;
    if entries == 0 {
        return Err("ZIP 里没有任何条目".to_string());
    }

    for _ in 0..entries {
        let header = at(offset, 46)?;
        if header.get(..4) != Some(b"PK\x01\x02") {
            return Err("ZIP 中央目录条目签名不对".to_string());
        }
        let method = read_u16(header, 10);
        let compressed_size = read_u32(header, 20) as usize;
        let name_len = read_u16(header, 28) as usize;
        let extra_len = read_u16(header, 30) as usize;
        let comment_len = read_u16(header, 32) as usize;
        let local_offset = read_u32(header, 42) as usize;
        let name_start = offset + 46;
        let name_bytes = at(name_start, name_len)?;
        let name = String::from_utf8_lossy(name_bytes).to_string();
        offset = name_start + name_len + extra_len + comment_len;

        if name != wanted {
            continue;
        }
        if !is_safe_relative_path(&name) {
            return Err(format!("Wintun 包里出现了不安全的路径：{name}"));
        }
        if method != 0 && method != 8 {
            return Err(format!("Wintun 包的压缩方式 {method} 不受支持"));
        }
        // 本地文件头：30 字节 + 文件名 + 扩展字段，之后才是数据。
        let local = at(local_offset, 30)?;
        if local.get(..4) != Some(b"PK\x03\x04") {
            return Err("ZIP 本地头签名不对".to_string());
        }
        let local_name_len = read_u16(local, 26) as usize;
        let local_extra_len = read_u16(local, 28) as usize;
        let data_start = local_offset + 30 + local_name_len + local_extra_len;
        let data = at(data_start, compressed_size)?;
        return match method {
            0 => {
                if data.len() > MAX_UNPACKED {
                    return Err("ZIP 条目超过解包上限".to_string());
                }
                Ok(data.to_vec())
            }
            _ => inflate_raw(data),
        };
    }
    Err(format!("Wintun 包里没有 {wanted}"))
}

/// 路径必须是不含 `..` / 根 / 盘符 / 反斜杠的相对路径。
fn is_safe_relative_path(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || name.contains(':')
    {
        return false;
    }
    !name.split('/').any(|seg| seg == ".." || seg == ".")
}

/// 从尾部找 `PK\x05\x06`（中央目录结尾；注释最长 65535 字节）。
fn find_eocd(archive: &[u8]) -> Option<usize> {
    if archive.len() < 22 {
        return None;
    }
    let start = archive.len().saturating_sub(22 + 0xFFFF);
    (start..=archive.len() - 22)
        .rev()
        .find(|&index| archive.get(index..index + 4) == Some(b"PK\x05\x06"))
}

/// 先写同目录临时文件，再 rename 覆盖 —— 半截文件永远不会出现在目标位置。
fn write_atomically(target: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let parent = target.parent().ok_or("Wintun 安装路径没有父目录")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    let temp = parent.join(format!("wintun.dll.tmp-{}", std::process::id()));
    std::fs::write(&temp, bytes).map_err(|e| format!("写入 {} 失败：{e}", temp.display()))?;
    if let Err(error) = std::fs::rename(&temp, target) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "安装到 {} 失败：{error}（驱动可能正被占用，请先关闭 TUN）",
            target.display()
        ));
    }
    Ok(target.to_path_buf())
}

// ─────────────────────────── 裸 deflate（RFC 1951） ───────────────────────────

/// LSB-first 位读取器。
struct BitReader<'a> {
    data: &'a [u8],
    /// 当前字节索引。
    byte: usize,
    /// 当前字节里已消耗的位数（0..8）。
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            byte: 0,
            bit: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32, String> {
        let Some(current) = self.data.get(self.byte) else {
            return Err("deflate 数据意外结束".to_string());
        };
        let value = ((current >> self.bit) & 1) as u32;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Ok(value)
    }

    fn read_bits(&mut self, count: u32) -> Result<u32, String> {
        let mut value = 0u32;
        for index in 0..count {
            value |= self.read_bit()? << index;
        }
        Ok(value)
    }

    /// 跳到字节边界（stored 块用）。
    fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.byte += 1;
        }
    }

    fn read_bytes(&mut self, count: usize) -> Result<&'a [u8], String> {
        let start = self.byte;
        self.data
            .get(start..start + count)
            .ok_or_else(|| "deflate stored 块越界".to_string())
    }
}

/// 规范 Huffman 解码表（`counts[len]` + 按码长排序的 `symbols`）。
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    /// 由码长表构造。码长 > 15 或「过订阅」都视为坏数据。
    fn new(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize >= counts.len() {
                return Err("deflate 码长超过 15".to_string());
            }
            counts[len as usize] += 1;
        }
        counts[0] = 0;
        // 检查是否过订阅（Kraft 不等式）。
        let mut left = 1i32;
        for &count in &counts[1..] {
            left = (left << 1) - count as i32;
            if left < 0 {
                return Err("deflate Huffman 过订阅".to_string());
            }
        }
        let mut offsets = [0u16; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                symbols[offsets[len as usize] as usize] = match u16::try_from(symbol) {
                    Ok(value) => value,
                    Err(_) => return Err("deflate 符号数超限".to_string()),
                };
                offsets[len as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    /// 解一个符号（经典 `puff` 式逐位推进）。
    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0usize;
        for len in 1..16usize {
            code |= reader.read_bit()? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                let position = index + (code - first) as usize;
                return self
                    .symbols
                    .get(position)
                    .copied()
                    .ok_or_else(|| "deflate 符号索引越界".to_string());
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("deflate 非法 Huffman 码".to_string())
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// 码长码的传输顺序（RFC 1951 §3.2.7）。
const CLEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// 裸 deflate 解压；输出上限 [`MAX_UNPACKED`]。
fn inflate_raw(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = BitReader::new(data);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let final_block = reader.read_bit()? == 1;
        let kind = reader.read_bits(2)?;
        match kind {
            0 => inflate_stored(&mut reader, &mut out)?,
            1 => {
                let (lit, dist) = fixed_tables();
                inflate_huffman(&mut reader, &mut out, &lit, &dist)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut reader)?;
                inflate_huffman(&mut reader, &mut out, &lit, &dist)?;
            }
            _ => return Err("deflate 块类型 3 非法".to_string()),
        }
        if out.len() > MAX_UNPACKED {
            return Err("Wintun 包解压后超过上限".to_string());
        }
        if final_block {
            break;
        }
    }
    if out.is_empty() {
        return Err("Wintun 包解压结果为空".to_string());
    }
    Ok(out)
}

fn inflate_stored(reader: &mut BitReader<'_>, out: &mut Vec<u8>) -> Result<(), String> {
    reader.align();
    // LEN / NLEN 紧随其后；NLEN 必须是 LEN 的反码。
    let len = reader.read_bits(16)?;
    let nlen = reader.read_bits(16)?;
    if len != (!nlen & 0xFFFF) {
        return Err("deflate stored 块长度校验失败".to_string());
    }
    let bytes = reader.read_bytes(len as usize)?;
    out.extend_from_slice(bytes);
    // 已经整字节消费：把指针推到数据之后。
    reader.byte += len as usize;
    Ok(())
}

fn fixed_tables() -> (Huffman, Huffman) {
    let mut lit_lengths = [0u8; 288];
    for (index, slot) in lit_lengths.iter_mut().enumerate() {
        *slot = match index {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let dist_lengths = [5u8; 30];
    // 定长表一定合法，`new` 的失败分支在这里不可达；仍然不 `unwrap`。
    match (Huffman::new(&lit_lengths), Huffman::new(&dist_lengths)) {
        (Ok(lit), Ok(dist)) => (lit, dist),
        _ => (
            Huffman {
                counts: [0; 16],
                symbols: Vec::new(),
            },
            Huffman {
                counts: [0; 16],
                symbols: Vec::new(),
            },
        ),
    }
}

fn dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman), String> {
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;

    let mut clen_lengths = [0u8; 19];
    for slot in CLEN_ORDER.iter().take(hclen) {
        clen_lengths[*slot] = reader.read_bits(3)? as u8;
    }
    let clen_code = Huffman::new(&clen_lengths)?;

    let mut lengths: Vec<u8> = Vec::with_capacity(hlit + hdist);
    while lengths.len() < hlit + hdist {
        let symbol = clen_code.decode(reader)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let previous = *lengths
                    .last()
                    .ok_or_else(|| "deflate 码长重复没有前值".to_string())?;
                let repeat = reader.read_bits(2)? as usize + 3;
                lengths.extend(std::iter::repeat_n(previous, repeat));
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                lengths.extend(std::iter::repeat_n(0u8, repeat));
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                lengths.extend(std::iter::repeat_n(0u8, repeat));
            }
            _ => return Err("deflate 码长符号越界".to_string()),
        }
    }
    if lengths.len() > hlit + hdist {
        return Err("deflate 码长数量超出声明".to_string());
    }
    let lit = Huffman::new(&lengths[..hlit])?;
    let dist = Huffman::new(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn inflate_huffman(
    reader: &mut BitReader<'_>,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), String> {
    loop {
        let symbol = lit.decode(reader)?;
        match symbol {
            0..=255 => out.push(symbol as u8),
            256 => return Ok(()),
            257..=285 => {
                let index = (symbol - 257) as usize;
                let extra = LENGTH_EXTRA
                    .get(index)
                    .ok_or("deflate 长度码越界".to_string())?;
                let base = LENGTH_BASE
                    .get(index)
                    .ok_or("deflate 长度码越界".to_string())?;
                let length = *base as usize + reader.read_bits(*extra as u32)? as usize;

                let dist_symbol = dist.decode(reader)? as usize;
                let dist_extra = DIST_EXTRA
                    .get(dist_symbol)
                    .ok_or("deflate 距离码越界".to_string())?;
                let dist_base = DIST_BASE
                    .get(dist_symbol)
                    .ok_or("deflate 距离码越界".to_string())?;
                let distance = *dist_base as usize + reader.read_bits(*dist_extra as u32)? as usize;

                if distance == 0 || distance > out.len() {
                    return Err("deflate 回溯距离越界".to_string());
                }
                // 逐字节复制（允许距离 == 1 的重叠展开）。
                let start = out.len() - distance;
                for index in 0..length {
                    let byte = out[start + index];
                    out.push(byte);
                }
            }
            _ => return Err("deflate 长度符号 286 / 287 非法".to_string()),
        }
        if out.len() > MAX_UNPACKED {
            return Err("Wintun 包解压后超过上限".to_string());
        }
    }
}

fn wide_name(text: &str) -> Vec<u16> {
    wide_os(OsStr::new(text))
}

fn wide_os(text: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_create_adapter_abi_is_the_official_three_argument_one() {
        // 官方 0.14.1：WintunCreateAdapter(LPCWSTR Name, LPCWSTR TunnelType,
        // const GUID *RequestedGUID) —— 只有 **3** 个参数。
        //
        // 断言方式是纯粹的**类型检查**：下面这行只有在 `WintunApi::create_adapter`
        // 的类型与官方签名**逐字节相同**时才能编译通过。谁把签名改回 4 参
        // （或把 `*const c_void` 改回 `*const u16` + `u32`），这里立刻编译报错，
        // 而不是等到运行时吃 0xC0000005。
        type Official =
            unsafe extern "system" fn(*const u16, *const u16, *const c_void) -> AdapterHandle;
        let _: fn(&WintunApi) -> Official = |api| api.create_adapter;

        // 顺带钉住规模：x64 上函数指针就是一个指针宽（防止有人在签名里塞结构体）。
        assert_eq!(
            std::mem::size_of::<Official>(),
            std::mem::size_of::<usize>()
        );
    }

    #[test]
    fn candidate_paths_put_the_module_folder_first() {
        let paths = candidate_paths(Path::new(r"D:\Lunac"));
        assert_eq!(
            paths,
            vec![
                PathBuf::from(r"D:\Lunac\extensions\market\proxy\wintun.dll"),
                PathBuf::from(r"D:\Lunac\Modules\proxy\wintun.dll"),
                PathBuf::from(r"D:\Lunac\wintun.dll"),
            ]
        );
        assert_eq!(target_path(Path::new(r"D:\Lunac")), paths[0]);
    }

    #[test]
    fn a_missing_driver_reports_the_expected_location() {
        let dir = std::env::temp_dir().join(format!("lunac-wintun-missing-{}", std::process::id()));
        assert!(locate_driver(&dir).is_none());
        let status = driver_status(&dir);
        assert!(!status.available);
        assert!(status.reason.contains("wintun.dll"), "原因要点名文件");
        assert!(status.reason.contains("extensions"), "原因要指向新安装目录");
    }

    #[test]
    fn path_traversal_is_rejected() {
        assert!(is_safe_relative_path("wintun/bin/amd64/wintun.dll"));
        assert!(!is_safe_relative_path("../wintun.dll"));
        assert!(!is_safe_relative_path("wintun/../../wintun.dll"));
        assert!(!is_safe_relative_path("./wintun.dll"));
        assert!(!is_safe_relative_path("/etc/wintun.dll"));
        assert!(!is_safe_relative_path(r"wintun\bin\amd64\wintun.dll"));
        assert!(!is_safe_relative_path("C:/wintun.dll"));
        assert!(!is_safe_relative_path(""));
    }

    #[test]
    fn sha256_check_accepts_only_the_expected_digest() {
        // `b"x"` 的 SHA-256（硬编码，独立于被测实现）。
        let digest = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
        assert!(verify_sha256(b"x", digest).is_ok());
        assert!(verify_sha256(b"y", digest).is_err());
        assert!(verify_sha256(b"x", EXPECTED_SHA256).is_err());
        // 十六进制无大小写语义。
        assert!(verify_sha256(b"x", &digest.to_uppercase()).is_ok());
    }

    /// 固定 Huffman：`[0x73, 0x04, 0x00]` 是「一个字符 A + 块结束」的最小流。
    /// 位序：BFINAL=1、BTYPE=01、字面量 65（`0x30 + 65` 的 8 位码）、EOB 7 位。
    #[test]
    fn a_fixed_huffman_block_decodes_one_literal() {
        let inflate = inflate_raw(&[0x73, 0x04, 0x00]).expect("固定 Huffman 必须解出来");
        assert_eq!(inflate, b"A");
    }

    #[test]
    fn a_stored_block_round_trips() {
        let payload = b"hello".to_vec();
        let mut stream = vec![0x01]; // BFINAL=1, BTYPE=00
        stream.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        stream.extend_from_slice(&(!(payload.len() as u16)).to_le_bytes());
        stream.extend_from_slice(&payload);
        assert_eq!(inflate_raw(&stream).expect("stored 块必须解出来"), payload);

        // NLEN 反码写错 ⇒ 必须拒（这是「包被截断」的典型特征）。
        let mut broken = stream.clone();
        broken[4] ^= 0xFF;
        assert!(inflate_raw(&broken).is_err());
    }

    /// 造一个最小 ZIP（stored）验证解包器：命中目标、拒绝穿越、缺条目报错。
    #[test]
    fn a_stored_entry_is_extracted_and_escaping_names_are_refused() {
        let payload = b"fake dll bytes".to_vec();
        let archive = build_stored_zip(&[
            ("wintun/bin/amd64/wintun.dll", payload.clone()),
            ("../evil.dll", b"evil".to_vec()),
        ]);
        assert_eq!(
            extract_zip_entry(&archive, "wintun/bin/amd64/wintun.dll").expect("必须解出来"),
            payload
        );
        assert!(extract_zip_entry(&archive, "../evil.dll").is_err(), "穿越必须被拒");
        assert!(extract_zip_entry(&archive, "not/there.dll").is_err());
        // 不是 zip：必须报「找不到中央目录」，而不是 panic。
        assert!(extract_zip_entry(b"not a zip at all", "x").is_err());
    }

    #[test]
    fn a_deflate_entry_is_inflated() {
        // 目标条目用固定 Huffman 流（"A"）压进去，验证 method 8 这条路。
        let archive = build_zip(&[("wintun/bin/arm64/wintun.dll", 8, vec![0x73, 0x04, 0x00])]);
        assert_eq!(
            extract_zip_entry(&archive, "wintun/bin/arm64/wintun.dll").expect("必须解出来"),
            b"A"
        );
    }

    fn build_stored_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let owned: Vec<(&str, u16, Vec<u8>)> = entries
            .iter()
            .map(|(name, data)| (*name, 0u16, data.clone()))
            .collect();
        build_zip(&owned)
    }

    fn build_zip(entries: &[(&str, u16, Vec<u8>)]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, method, data) in entries {
            let offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            // 本地头
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[20, 0, 0, 0]); // version + flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0, 0, 0, 0]); // time / date
            out.extend_from_slice(&[0, 0, 0, 0]); // crc（解包器不校验）
            out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // 压缩后
            out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // 原始
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            // 中央目录条目：总长必须是 46 字节（4 签名 + 42 字段）。
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&[20, 0, 20, 0]); // version made by / needed
            central.extend_from_slice(&[0, 0]); // flags
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0, 0, 0, 0]); // time / date
            central.extend_from_slice(&[0, 0, 0, 0]); // crc（解包器不校验）
            central.extend_from_slice(&(data.len() as u32).to_le_bytes()); // 压缩后
            central.extend_from_slice(&(data.len() as u32).to_le_bytes()); // 原始
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0, 0]); // extra len
            central.extend_from_slice(&[0, 0]); // comment len
            central.extend_from_slice(&[0, 0]); // disk number start
            central.extend_from_slice(&[0, 0]); // internal attrs
            central.extend_from_slice(&[0, 0, 0, 0]); // external attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let central_offset = out.len() as u32;
        let central_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&central_size.to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }
}
