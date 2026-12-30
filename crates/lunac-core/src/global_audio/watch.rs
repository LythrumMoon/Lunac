//! 默认输出守护：IMMNotificationClient 回调、看门狗状态机与端点映射。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 当前 Windows 默认播放设备是不是 VB-Cable 虚拟声卡（按友好名判断）。
pub(super) fn current_default_is_vbcable() -> bool {
    let Ok(id) = crate::audio_endpoint::current_default_output_id() else {
        return false;
    };
    match crate::audio_endpoint::list_render_endpoints() {
        Ok(items) => items
            .iter()
            .find(|item| item.id == id)
            // 播放侧（CABLE Input）与录音侧（CABLE Output）都算虚拟声卡。
            .is_some_and(|item| is_vbcable_output(&item.name) || is_vbcable_input(&item.name)),
        Err(_) => false,
    }
}

// ── 设备事件守护（IMMNotificationClient 事件驱动，替代 3 秒轮询看门狗）──

/// 事件回调唤醒后的极短防抖窗口：不再等 6 / 3 秒轮询，毫秒级收口。
pub(super) const ENDPOINT_EVENT_DEBOUNCE: Duration = Duration::from_millis(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WatchdogDecision {
    /// 默认输出仍在配对的 CABLE 上：不动手。
    Wait,
    /// 默认输出偏离目标 CABLE：立刻切回。
    Switch,
}

/// 纯函数：事件驱动守护的切换判定。系统音频端点事件本身已经代表「默认输出 /
/// 设备状态刚变过」，只要此刻默认输出不是配对的 CABLE Input 就毫秒级切回，
/// 仍在 CABLE 上（例如别的软件只是查询了默认设备）则什么都不做。
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn watchdog_switch_decision(default_is_cable: bool) -> WatchdogDecision {
    if default_is_cable {
        WatchdogDecision::Wait
    } else {
        WatchdogDecision::Switch
    }
}

/// 新插入 / 新启用的物理输出是不是耳机或蓝牙设备（需要自动把桥的物理输出切过去）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_headphone_like_output(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    const KEYS: [&str; 10] = [
        "headphone",
        "headset",
        "earphone",
        "earbud",
        "airpods",
        "buds",
        "bluetooth",
        "耳机",
        "耳麦",
        "蓝牙",
    ];
    KEYS.iter().any(|key| lower.contains(key))
}

/// Windows 原生 COM `IMMNotificationClient` 守护（纯 Win32 COM FFI，零新 crate）。
///
/// 独立轻量线程深度睡眠在条件变量上（空闲 0 次唤醒 = 空闲 0% CPU），只有系统
/// 音频端点回调（`OnDefaultDeviceChanged` / `OnDeviceStateChanged`）才会唤醒它；
/// 唤醒后先做 180ms 极短防抖合并抖动，再：
///   ① 检测到新插入 / 新启用的物理耳机 / 蓝牙设备时，自动把物理输出目标切到新设备
///      并保持系统默认输出在配对的 `CABLE In 16ch`；
///   ② 其他软件误改了系统默认输出时，毫秒级静默切回 `CABLE In 16ch`。
#[cfg(windows)]
pub(super) mod endpoint_watch {
    use super::*;
    use std::ffi::c_void;
    use std::sync::{Condvar, OnceLock};

    const CLSCTX_ALL: u32 = 0x17;
    const COINIT_MULTITHREADED: u32 = 0x0;
    /// `eRender`
    const E_RENDER: u32 = 0;
    const S_OK: i32 = 0;
    const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;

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

    fn guid_eq(a: &Guid, b: &Guid) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    /// `CLSID_MMDeviceEnumerator`
    const CLSID_MM_DEVICE_ENUMERATOR: Guid =
        guid(0xbcde0395, 0xe52f, 0x467c, [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e]);
    /// `IID_IMMDeviceEnumerator`
    const IID_MM_DEVICE_ENUMERATOR: Guid =
        guid(0xa95664d2, 0x9614, 0x4f35, [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6]);
    /// `IID_IMMNotificationClient`
    const IID_MM_NOTIFICATION_CLIENT: Guid =
        guid(0x7991eec9, 0x7e89, 0x4d85, [0x83, 0x90, 0x6c, 0x70, 0x3c, 0xec, 0x60, 0xc0]);
    /// `IID_IUnknown`
    const IID_IUNKNOWN: Guid =
        guid(0x00000000, 0x0000, 0x0000, [0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46]);

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            outer: *mut c_void,
            clsctx: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    /// 事件信号：COM 回调线程只做 `seq += 1` + `notify_all`，守护线程在条件变量上
    /// 深度睡眠（空闲零轮询、零唤醒）。
    struct EventSignal {
        seq: Mutex<u64>,
        cv: Condvar,
    }

    static SIGNAL: OnceLock<EventSignal> = OnceLock::new();

    fn signal() -> &'static EventSignal {
        SIGNAL.get_or_init(|| EventSignal {
            seq: Mutex::new(0),
            cv: Condvar::new(),
        })
    }

    fn wake_signal() {
        if let Some(sig) = SIGNAL.get() {
            let mut guard = match sig.seq.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *guard = (*guard).wrapping_add(1);
            sig.cv.notify_all();
        }
    }

    /// 最小化 `IMMNotificationClient` vtable：IUnknown 占槽 0..2，接口自身方法自槽 3
    /// 起依次为 OnDefaultDeviceChanged / OnDeviceAdded / OnDeviceRemoved /
    /// OnDeviceStateChanged / OnPropertyValueChanged。
    #[repr(C)]
    struct NotifyVtable {
        query_interface:
            unsafe extern "system" fn(*mut NotifyClient, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut NotifyClient) -> u32,
        release: unsafe extern "system" fn(*mut NotifyClient) -> u32,
        on_default_device_changed:
            unsafe extern "system" fn(*mut NotifyClient, u32, i32, *const u16) -> i32,
        on_device_added: unsafe extern "system" fn(*mut NotifyClient, *const u16) -> i32,
        on_device_removed: unsafe extern "system" fn(*mut NotifyClient, *const u16) -> i32,
        on_device_state_changed:
            unsafe extern "system" fn(*mut NotifyClient, *const u16, u32) -> i32,
        on_property_value_changed:
            unsafe extern "system" fn(*mut NotifyClient, *const u16, *const c_void) -> i32,
    }

    #[repr(C)]
    struct NotifyClient {
        vtable: *const NotifyVtable,
    }

    static CLIENT_REFS: AtomicU32 = AtomicU32::new(1);

    unsafe extern "system" fn client_query_interface(
        this: *mut NotifyClient,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32 {
        if riid.is_null() || out.is_null() {
            return E_NOINTERFACE;
        }
        let wanted = &*riid;
        if guid_eq(wanted, &IID_MM_NOTIFICATION_CLIENT) || guid_eq(wanted, &IID_IUNKNOWN) {
            CLIENT_REFS.fetch_add(1, Ordering::SeqCst);
            *out = this as *mut c_void;
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn client_add_ref(_this: *mut NotifyClient) -> u32 {
        CLIENT_REFS.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "system" fn client_release(_this: *mut NotifyClient) -> u32 {
        CLIENT_REFS
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1)
    }

    unsafe extern "system" fn on_default_device_changed(
        _this: *mut NotifyClient,
        flow: u32,
        _role: i32,
        _device_id: *const u16,
    ) -> i32 {
        // 只关心播放侧（eRender）的默认设备变更。
        if flow == E_RENDER {
            wake_signal();
        }
        S_OK
    }

    unsafe extern "system" fn on_device_added(
        _this: *mut NotifyClient,
        _device_id: *const u16,
    ) -> i32 {
        S_OK
    }

    unsafe extern "system" fn on_device_removed(
        _this: *mut NotifyClient,
        _device_id: *const u16,
    ) -> i32 {
        S_OK
    }

    unsafe extern "system" fn on_device_state_changed(
        _this: *mut NotifyClient,
        _device_id: *const u16,
        _state: u32,
    ) -> i32 {
        // 新插入 / 新启用 / 拔出都会走这里：统一唤醒，由守护线程复读最新设备表。
        wake_signal();
        S_OK
    }

    unsafe extern "system" fn on_property_value_changed(
        _this: *mut NotifyClient,
        _device_id: *const u16,
        _key: *const c_void,
    ) -> i32 {
        S_OK
    }

    static VTABLE: NotifyVtable = NotifyVtable {
        query_interface: client_query_interface,
        add_ref: client_add_ref,
        release: client_release,
        on_default_device_changed,
        on_device_added,
        on_device_removed,
        on_device_state_changed,
        on_property_value_changed,
    };

    unsafe fn vtable(obj: *mut c_void) -> *const usize {
        *(obj as *const *const usize)
    }

    unsafe fn release(obj: *mut c_void) {
        let func: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable(obj).add(2));
        let _ = func(obj);
    }

    struct Registration {
        enumerator: *mut c_void,
        client: *mut NotifyClient,
    }

    impl Registration {
        /// `UnregisterEndpointNotificationCallback`（槽 7）后释放枚举器与客户端。
        unsafe fn unregister(self) {
            let unregister: extern "system" fn(*mut c_void, *mut NotifyClient) -> i32 =
                std::mem::transmute(*vtable(self.enumerator).add(7));
            let _ = unregister(self.enumerator, self.client);
            release(self.enumerator);
            drop(Box::from_raw(self.client));
        }
    }

    /// `CoCreateInstance(IMMDeviceEnumerator)` + `RegisterEndpointNotificationCallback`（槽 6）。
    unsafe fn register_notification_client() -> Option<Registration> {
        let mut enumerator: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_MM_DEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr < 0 || enumerator.is_null() {
            eprintln!(
                "[global-audio] CoCreateInstance(MMDeviceEnumerator) failed (0x{:08X})",
                hr as u32
            );
            return None;
        }
        let client = Box::into_raw(Box::new(NotifyClient {
            vtable: &VTABLE as *const NotifyVtable,
        }));
        let register: extern "system" fn(*mut c_void, *mut NotifyClient) -> i32 =
            std::mem::transmute(*vtable(enumerator).add(6));
        let hr = register(enumerator, client);
        if hr < 0 {
            eprintln!(
                "[global-audio] RegisterEndpointNotificationCallback failed (0x{:08X})",
                hr as u32
            );
            drop(Box::from_raw(client));
            release(enumerator);
            return None;
        }
        Some(Registration {
            enumerator,
            client,
        })
    }

    fn current_endpoint_ids() -> Vec<String> {
        crate::audio_endpoint::list_render_endpoints()
            .unwrap_or_default()
            .into_iter()
            .map(|endpoint| endpoint.id)
            .collect()
    }

    fn bridge_is_running() -> bool {
        match BRIDGE.lock() {
            Ok(guard) => guard
                .as_ref()
                .is_some_and(|bridge| bridge.running.load(Ordering::SeqCst)),
            Err(_) => false,
        }
    }

    struct WatchState {
        root: PathBuf,
        cable_16ch: bool,
        /// 上一次处理事件时的启用中播放端点 ID 集合（用来识别「新插入 / 新启用」）。
        seen: Vec<String>,
    }

    fn handle_event(state: &mut WatchState) {
        // 只有全局桥真正在跑时才接管默认设备；桥停了 / 已切回 internal 一律不动系统。
        if !bridge_is_running() || !is_global_mode_configured(&state.root) {
            state.seen = current_endpoint_ids();
            return;
        }
        let endpoints = crate::audio_endpoint::list_render_endpoints().unwrap_or_default();
        let mut appeared: Option<String> = None;
        for endpoint in &endpoints {
            if state.seen.iter().any(|id| id == &endpoint.id) {
                continue;
            }
            if is_vbcable_output(&endpoint.name) || is_vbcable_input(&endpoint.name) {
                continue;
            }
            if is_headphone_like_output(&endpoint.name) {
                appeared = Some(endpoint.name.clone());
                break;
            }
        }
        state.seen = endpoints
            .iter()
            .map(|endpoint| endpoint.id.clone())
            .collect();
        if let Some(name) = appeared {
            eprintln!(
                "[global-audio] endpoint event: new headphone/Bluetooth output detected ({name}), retargeting physical output"
            );
            match set_mode(&state.root, true, Some(&name), None) {
                // set_mode 已重新接管并把系统默认输出切回配对 CABLE。
                Ok(_) => return,
                Err(err) => eprintln!(
                    "[global-audio] retarget physical output failed ({}): {}",
                    err.code, err.error
                ),
            }
        }
        let default_is_cable = current_default_is_exact_cable(state.cable_16ch);
        if watchdog_switch_decision(default_is_cable) == WatchdogDecision::Switch {
            match switch_default_output_to_cable(state.cable_16ch) {
                Ok(()) => {
                    eprintln!(
                        "[global-audio] endpoint event: silently restored default output to paired CABLE device"
                    );
                    // 默认输出被拉回 CABLE：内置播放器也跟着迁到新默认设备。
                    rebind_player_output();
                }
                Err(err) => {
                    eprintln!("[global-audio] endpoint event restore default output failed: {err}");
                    crate::pet_proactive::record_event("audio_disconnect", &err);
                }
            }
        }
    }

    fn run_watcher(root: PathBuf, cable_16ch: bool, stop: Arc<AtomicBool>) {
        let _ = signal();
        unsafe {
            let hr = CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED);
            if hr < 0 {
                eprintln!(
                    "[global-audio] CoInitializeEx for endpoint watcher failed (0x{:08X})",
                    hr as u32
                );
                return;
            }
        }
        let Some(registration) = (unsafe { register_notification_client() }) else {
            unsafe { CoUninitialize() };
            return;
        };
        let mut state = WatchState {
            root,
            cable_16ch,
            seen: current_endpoint_ids(),
        };
        let sig = signal();
        let mut last_seq = 0u64;
        loop {
            // 深度睡眠：等系统音频端点事件（或 stop 的显式唤醒）。
            let mut guard = match sig.seq.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            while *guard == last_seq && !stop.load(Ordering::SeqCst) {
                guard = match sig.cv.wait(guard) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            if stop.load(Ordering::SeqCst) {
                break;
            }
            // 180ms 极短防抖：窗口内继续到来的事件只顺延截止时间，最终合并成一次处理。
            let mut deadline = Instant::now() + ENDPOINT_EVENT_DEBOUNCE;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() || stop.load(Ordering::SeqCst) {
                    break;
                }
                let seen_seq = *guard;
                let (next, timeout) = match sig.cv.wait_timeout(guard, remaining) {
                    Ok(pair) => pair,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard = next;
                if timeout.timed_out() {
                    break;
                }
                if *guard != seen_seq {
                    deadline = Instant::now() + ENDPOINT_EVENT_DEBOUNCE;
                }
            }
            last_seq = *guard;
            drop(guard);
            if stop.load(Ordering::SeqCst) {
                break;
            }
            handle_event(&mut state);
        }
        unsafe {
            registration.unregister();
            CoUninitialize();
        }
    }

    struct WatchThreadHandle {
        stop: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    }

    static WATCH: Mutex<Option<WatchThreadHandle>> = Mutex::new(None);

    pub(super) fn start(root: &Path, cable_16ch: bool) {
        stop();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag = stop_flag.clone();
        let root_buf = root.to_path_buf();
        match std::thread::Builder::new()
            .name("lunac-audio-endpoint-watch".to_string())
            .spawn(move || run_watcher(root_buf, cable_16ch, flag))
        {
            Ok(thread) => match WATCH.lock() {
                Ok(mut guard) => {
                    *guard = Some(WatchThreadHandle {
                        stop: stop_flag,
                        thread,
                    });
                }
                Err(poisoned) => {
                    poisoned.into_inner().replace(WatchThreadHandle {
                        stop: stop_flag,
                        thread,
                    });
                }
            },
            Err(error) => {
                eprintln!("[global-audio] failed to spawn endpoint watcher thread: {error}")
            }
        }
    }

    pub(super) fn stop() {
        let handle = match WATCH.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        let Some(handle) = handle else {
            return;
        };
        handle.stop.store(true, Ordering::SeqCst);
        wake_signal();
        // 由守护线程自身（热插拔重定向输出触发 set_mode 重启）调用时不能 join 自己。
        if handle.thread.thread().id() == std::thread::current().id() {
            return;
        }
        let _ = handle.thread.join();
    }
}

#[cfg(windows)]
pub(super) fn start_endpoint_watch(root: &Path, cable_16ch: bool) {
    endpoint_watch::start(root, cable_16ch);
}

#[cfg(not(windows))]
pub(super) fn start_endpoint_watch(_root: &Path, _cable_16ch: bool) {}

#[cfg(windows)]
pub(super) fn stop_endpoint_watch() {
    endpoint_watch::stop();
}

#[cfg(not(windows))]
pub(super) fn stop_endpoint_watch() {}
