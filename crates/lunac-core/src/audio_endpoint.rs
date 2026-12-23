//! Windows 默认播放设备接管（COM `IPolicyConfig::SetDefaultEndpoint`）。
//!
//! 为什么需要它：VB-Cable 把系统播放链拆成
//! `系统/浏览器/游戏 -> CABLE Input(播放) -> CABLE Output(录音) -> 调音桥 -> 物理输出`。
//! 桥跑起来只说明「我们在采集 CABLE Output」，**还得让 Windows 的默认播放设备真的
//! 指向配对的 CABLE Input**，系统混音才会送进虚拟声卡。关闭全局模式 / 退出应用时必须
//! 把默认设备切回原来那台物理扬声器，否则用户「没声音」。
//!
//! 两条纪律：
//!   ① `IPolicyConfig` 是**未文档化**的 COM 接口：CLSID / IID 固定、vtable 槽位固定
//!      （`SetDefaultEndpoint` 在槽 13）。这里只调用它一个方法，别的一个都不碰。
//!   ② 设备 ID 一律从 `IMMDeviceEnumerator` 枚举真实 endpoint 得到（`IMMDevice::GetId`
//!      或 `GetDefaultAudioEndpoint`），绝不拿 cpal 的内部 ID / 设备名当 endpoint ID。
//!
//! 实现上用**手写 vtable**而不是 `windows` crate 的生成类型：少一份 feature 依赖，
//! 也不会因为生成类型改名而在离线环境里编不过（本机无 `cargo` 可即时验证）。
//! 非 Windows 平台提供同名空实现，保证跨平台编译。

/// `IPolicyConfig` 的 CLSID（`CPolicyConfigClient`）。
pub const POLICY_CONFIG_CLSID: &str = "{870af99c-171d-4f9e-af0d-e63df40c2bc9}";
/// `IPolicyConfig` 的 IID。
pub const POLICY_CONFIG_IID: &str = "{f8679f50-850a-41cf-9c72-430f290290c8}";

/// 一条可选的播放 endpoint（ID + 友好名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointInfo {
    pub id: String,
    pub name: String,
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use super::EndpointInfo;

    // ── 常量 ────────────────────────────────────────────────────────────
    const CLSCTX_ALL: u32 = 0x17;
    const COINIT_MULTITHREADED: u32 = 0x0;
    /// `DEVICE_STATE_ACTIVE`
    const DEVICE_STATE_ACTIVE: u32 = 0x1;
    /// `eRender`
    const E_RENDER: u32 = 0;
    /// `eConsole` / `eMultimedia` / `eCommunications`
    pub(crate) const ROLE_CONSOLE: i32 = 0;
    pub(crate) const ROLE_MULTIMEDIA: i32 = 1;
    pub(crate) const ROLE_COMMUNICATIONS: i32 = 2;
    /// A2：一次 `SetDefaultEndpoint` 必须把三个角色全部覆盖（尤其是 `eMultimedia`，
    /// 媒体播放器走的就是它）。
    pub(crate) const DEFAULT_ENDPOINT_ROLES: [i32; 3] =
        [ROLE_CONSOLE, ROLE_MULTIMEDIA, ROLE_COMMUNICATIONS];
    /// `STGM_READ`
    const STGM_READ: u32 = 0;
    /// `VT_LPWSTR`
    const VT_LPWSTR: u16 = 31;
    /// `IPolicyConfig::SetDefaultEndpoint` 的 vtable 槽位：
    /// IUnknown 占 0..2，`IPolicyConfig` 自身方法自 3 起按声明顺序排
    /// （GetMixFormat / GetDeviceFormat / ResetDeviceFormat / SetDeviceFormat /
    /// GetProcessingPeriod / SetProcessingPeriod / GetShareMode / SetShareMode /
    /// GetPropertyValue / SetPropertyValue 之后才是它）。
    const SET_DEFAULT_ENDPOINT_SLOT: usize = 13;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Guid {
        Guid {
            data1,
            data2,
            data3,
            data4,
        }
    }

    /// `CLSID_MMDeviceEnumerator`
    const CLSID_MM_DEVICE_ENUMERATOR: Guid =
        guid(0xbcde0395, 0xe52f, 0x467c, [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e]);
    /// `IID_IMMDeviceEnumerator`
    const IID_MM_DEVICE_ENUMERATOR: Guid =
        guid(0xa95664d2, 0x9614, 0x4f35, [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6]);
    /// `CLSID_CPolicyConfigClient`
    const CLSID_POLICY_CONFIG: Guid =
        guid(0x870af99c, 0x171d, 0x4f9e, [0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9]);
    /// `IID_IPolicyConfig`
    const IID_POLICY_CONFIG: Guid =
        guid(0xf8679f50, 0x850a, 0x41cf, [0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8]);

    /// `PKEY_Device_FriendlyName`：`{a45c254e-df1c-4efd-8020-67d146a850e0}`，pid 14。
    #[repr(C)]
    struct PropertyKey {
        fmtid: Guid,
        pid: u32,
    }

    const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
        fmtid: guid(0xa45c254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]),
        pid: 14,
    };

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoTaskMemFree(pv: *const c_void);
        fn CoCreateInstance(
            rclsid: *const Guid,
            outer: *mut c_void,
            clsctx: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn PropVariantClear(pvar: *mut c_void) -> i32;
    }

    /// 单调套间守卫：`RPC_E_CHANGED_MODE`（已在别的套间）不算失败，只是不配对
    /// `CoUninitialize`。
    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn enter() -> Self {
            let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED) };
            Self {
                should_uninit: hr >= 0,
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// 裸 COM 指针包装：离开作用域自动 `Release`。
    struct ComPtr(*mut c_void);

    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { release(self.0) };
            }
        }
    }

    unsafe fn vtable(obj: *mut c_void) -> *const usize {
        *(obj as *const *const usize)
    }

    unsafe fn release(obj: *mut c_void) {
        let func: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable(obj).add(2));
        let _ = func(obj);
    }

    unsafe fn create(clsid: &Guid, iid: &Guid) -> Result<ComPtr, String> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(clsid, std::ptr::null_mut(), CLSCTX_ALL, iid, &mut raw);
        if hr < 0 || raw.is_null() {
            return Err(format!("创建 COM 对象失败 (0x{:08X})", hr as u32));
        }
        Ok(ComPtr(raw))
    }

    unsafe fn wide_to_string(ptr: *mut u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }

    /// `IMMDevice::GetId()` → 设备 ID 字符串（同时 `CoTaskMemFree` 归还内存）。
    unsafe fn device_id(device: *mut c_void) -> Result<String, String> {
        let get_id: extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            std::mem::transmute(*vtable(device).add(5));
        let mut raw: *mut u16 = std::ptr::null_mut();
        let hr = get_id(device, &mut raw);
        if hr < 0 || raw.is_null() {
            return Err(format!("读取设备 ID 失败 (0x{:08X})", hr as u32));
        }
        let text = wide_to_string(raw);
        CoTaskMemFree(raw as *const c_void);
        Ok(text)
    }

    /// `IMMDevice::OpenPropertyStore(STGM_READ)` → `PKEY_Device_FriendlyName`。
    unsafe fn friendly_name(device: *mut c_void) -> String {
        let open_store: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtable(device).add(4));
        let mut store: *mut c_void = std::ptr::null_mut();
        if open_store(device, STGM_READ, &mut store) < 0 || store.is_null() {
            return String::new();
        }
        let guard = ComPtr(store);
        let get_value: extern "system" fn(*mut c_void, *const PropertyKey, *mut c_void) -> i32 =
            std::mem::transmute(*vtable(guard.0).add(5));
        // PROPVARIANT：vt(2) + 3 个 WORD 保留位 = 8 字节头部，union 紧跟其后。
        let mut variant = [0u8; 32];
        let hr = get_value(
            guard.0,
            &PKEY_DEVICE_FRIENDLY_NAME,
            variant.as_mut_ptr() as *mut c_void,
        );
        if hr < 0 {
            return String::new();
        }
        let vt = u16::from_ne_bytes([variant[0], variant[1]]);
        let mut out = String::new();
        if vt == VT_LPWSTR {
            let mut ptr_bytes = [0u8; std::mem::size_of::<usize>()];
            ptr_bytes.copy_from_slice(&variant[8..8 + std::mem::size_of::<usize>()]);
            let ptr = usize::from_ne_bytes(ptr_bytes) as *mut u16;
            out = wide_to_string(ptr);
        }
        PropVariantClear(variant.as_mut_ptr() as *mut c_void);
        out
    }

    /// 枚举所有「启用中」的播放 endpoint（顺序即系统枚举顺序）。
    pub fn list_render_endpoints() -> Result<Vec<EndpointInfo>, String> {
        let _guard = ComGuard::enter();
        unsafe {
            let enumerator = create(&CLSID_MM_DEVICE_ENUMERATOR, &IID_MM_DEVICE_ENUMERATOR)?;
            let enum_endpoints: extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*vtable(enumerator.0).add(3));
            let mut collection: *mut c_void = std::ptr::null_mut();
            let hr = enum_endpoints(
                enumerator.0,
                E_RENDER,
                DEVICE_STATE_ACTIVE,
                &mut collection,
            );
            if hr < 0 || collection.is_null() {
                return Err(format!("枚举播放端点失败 (0x{:08X})", hr as u32));
            }
            let collection = ComPtr(collection);
            let get_count: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                std::mem::transmute(*vtable(collection.0).add(3));
            let item: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(collection.0).add(4));
            let mut count = 0u32;
            if get_count(collection.0, &mut count) < 0 {
                return Err("读取播放端点数量失败".to_string());
            }
            let mut out = Vec::with_capacity(count as usize);
            for index in 0..count {
                let mut device: *mut c_void = std::ptr::null_mut();
                if item(collection.0, index, &mut device) < 0 || device.is_null() {
                    continue;
                }
                let device = ComPtr(device);
                let Ok(id) = device_id(device.0) else {
                    continue;
                };
                out.push(EndpointInfo {
                    id,
                    name: friendly_name(device.0),
                });
            }
            Ok(out)
        }
    }

    /// 当前默认播放端点的 ID（`eConsole` 角色）。
    pub fn current_default_output_id() -> Result<String, String> {
        let _guard = ComGuard::enter();
        unsafe {
            let enumerator = create(&CLSID_MM_DEVICE_ENUMERATOR, &IID_MM_DEVICE_ENUMERATOR)?;
            let get_default: extern "system" fn(
                *mut c_void,
                u32,
                i32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*vtable(enumerator.0).add(4));
            let mut device: *mut c_void = std::ptr::null_mut();
            let hr = get_default(enumerator.0, E_RENDER, ROLE_CONSOLE, &mut device);
            if hr < 0 || device.is_null() {
                return Err(format!("读取默认播放设备失败 (0x{:08X})", hr as u32));
            }
            let device = ComPtr(device);
            device_id(device.0)
        }
    }

    /// 把默认播放设备设成 `endpoint_id`（控制台 / 多媒体 / 通信三个角色全覆盖）。
    pub fn set_default_endpoint(endpoint_id: &str) -> Result<(), String> {
        let trimmed = endpoint_id.trim();
        if trimmed.is_empty() {
            return Err("设备 ID 为空".to_string());
        }
        let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        let _guard = ComGuard::enter();
        unsafe {
            let config = create(&CLSID_POLICY_CONFIG, &IID_POLICY_CONFIG)?;
            let slot = *vtable(config.0).add(SET_DEFAULT_ENDPOINT_SLOT);
            let set_default: extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(slot);
            // A2：必须同时覆盖 `eConsole`(0) 与 `eMultimedia`(1)。只切 eConsole 时
            // 媒体播放器（听歌 / 看视频）仍留在旧的物理扬声器上，于是播放器与全局音频
            // 看门狗互相抢默认设备（默认设备 ↔ CABLE In 16ch 反复横跳 + 断流）。
            // `eCommunications`(2) 一并覆盖，等价于 Windows 声音面板的「设为默认值」三合一。
            let mut failure: Option<i32> = None;
            for role in DEFAULT_ENDPOINT_ROLES {
                let hr = set_default(config.0, wide.as_ptr(), role);
                if hr < 0 {
                    failure = Some(hr);
                }
            }
            match failure {
                Some(hr) => Err(format!("切换默认播放设备失败 (0x{:08X})", hr as u32)),
                None => Ok(()),
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    #[allow(unused_imports)]
    use super::EndpointInfo;

    pub fn list_render_endpoints() -> Result<Vec<EndpointInfo>, String> {
        Ok(Vec::new())
    }

    pub fn current_default_output_id() -> Result<String, String> {
        Err("仅 Windows 支持接管默认播放设备".to_string())
    }

    pub fn set_default_endpoint(_endpoint_id: &str) -> Result<(), String> {
        Ok(())
    }
}

pub use imp::{current_default_output_id, list_render_endpoints, set_default_endpoint};

/// 按「ID 精确 → 友好名精确 → 友好名包含」解析一个 endpoint。
///
/// 返回的永远是 `IMMDeviceEnumerator` 枚举出来的真实 device ID，可以直接交给
/// `SetDefaultEndpoint`（不接受 cpal 的内部 ID）。
pub fn resolve_render_endpoint(selector: &str) -> Result<EndpointInfo, String> {
    let wanted = selector.trim();
    if wanted.is_empty() {
        return Err("设备选择器为空".to_string());
    }
    let endpoints = list_render_endpoints()?;
    if let Some(found) = endpoints.iter().find(|item| item.id == wanted) {
        return Ok(found.clone());
    }
    let wanted_lower = wanted.to_ascii_lowercase();
    if let Some(found) = endpoints
        .iter()
        .find(|item| item.name.trim().to_ascii_lowercase() == wanted_lower)
    {
        return Ok(found.clone());
    }
    if let Some(found) = endpoints
        .iter()
        .find(|item| item.name.to_ascii_lowercase().contains(&wanted_lower))
    {
        return Ok(found.clone());
    }
    Err(format!("找不到播放设备：{wanted}"))
}

/// VB-Cable 播放端是不是 16 声道那版（`16ch` / `16-ch` / `16 ch`）。
fn is_16ch_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("16ch") || lower.contains("16-ch") || lower.contains("16 ch")
}

/// 播放端是不是 VB-Cable 的 `CABLE Input` 或 `CABLE In 16ch`（真实 Windows 名称不含 `put`）。
fn is_cable_input_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable input") || lower.contains("cable in ") || lower == "cable in"
}

/// 从 `IMMDeviceEnumerator` 枚举到的**真实**播放设备里严格挑出 VB-Cable 的
/// `CABLE Input`，返回准确的 `IMMDevice` ID。
///
/// 为什么不拿 cpal 的设备名去模糊匹配：同一台机器可能同时装了普通 `CABLE` 与
/// `16ch` 两个包，`resolve_render_endpoint` 的「包含」匹配会把普通版错配成 16 声道
/// （或反之），系统声音就送进了另一块声卡。这里按 `cable input` + `16ch` 双条件
/// 严格匹配，和 `global_audio::pair_cable_names` 是同一条配对规则。
///
/// `prefer_16ch = true` 时**只接受** 16 声道版（找不到就报错，绝不偷偷退到普通版，
/// 否则会与已经选定的 16ch 录音端错配）；`prefer_16ch = false` 时只接受普通版。
pub fn resolve_cable_playback_endpoint(prefer_16ch: bool) -> Result<EndpointInfo, String> {
    let endpoints = list_render_endpoints()?;
    let picked = endpoints.iter().find(|item| {
        is_cable_input_name(&item.name) && is_16ch_name(&item.name) == prefer_16ch
    });
    match picked {
        Some(found) => Ok(found.clone()),
        None => Err(if prefer_16ch {
            "没有找到 16 声道版 VB-Cable 播放设备（CABLE Input 16ch）".to_string()
        } else {
            "没有找到 VB-Cable 播放设备（CABLE Input）".to_string()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_config_identifiers_are_stable() {
        assert_eq!(POLICY_CONFIG_CLSID, "{870af99c-171d-4f9e-af0d-e63df40c2bc9}");
        assert_eq!(POLICY_CONFIG_IID, "{f8679f50-850a-41cf-9c72-430f290290c8}");
    }

    #[test]
    fn resolve_rejects_empty_selector() {
        assert!(resolve_render_endpoint("  ").is_err());
    }

    #[test]
    fn default_endpoint_roles_cover_console_and_multimedia() {
        // A2：`set_default_endpoint` 必须同时覆盖 eConsole(0) 与 eMultimedia(1)，
        // 否则听歌时媒体播放器与全局音频看门狗互抢默认设备（反复横跳 + 断流）。
        #[cfg(windows)]
        {
            assert_eq!(imp::ROLE_CONSOLE, 0);
            assert_eq!(imp::ROLE_MULTIMEDIA, 1);
            assert!(imp::DEFAULT_ENDPOINT_ROLES.contains(&imp::ROLE_CONSOLE));
            assert!(imp::DEFAULT_ENDPOINT_ROLES.contains(&imp::ROLE_MULTIMEDIA));
            assert_eq!(imp::DEFAULT_ENDPOINT_ROLES.len(), 3);
        }
        // 非 Windows 平台没有 IPolicyConfig，测试只覆盖 Windows 分支。
    }
    #[test]
    fn cable_input_name_matching_is_strict_about_channel_count() {
        assert!(is_cable_input_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_cable_input_name("CABLE In 16ch"));
        assert!(is_cable_input_name("CABLE In 16ch (VB-Audio Virtual Cable)"));
        assert!(is_16ch_name("CABLE In 16ch"));
        assert!(is_cable_input_name("cable input (vb-audio virtual cable, 16ch)"));
        // 录音侧不算播放设备。
        assert!(!is_cable_input_name("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(is_16ch_name("CABLE Input (VB-Audio Virtual Cable, 16ch)"));
        assert!(is_16ch_name("CABLE Input-16-ch"));
        assert!(!is_16ch_name("CABLE Input (VB-Audio Virtual Cable)"));
    }
}
