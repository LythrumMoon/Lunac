// Wave 3A：按应用（PID）音频混音注册表 + Windows Process Loopback 捕获骨架。
//
// 目标：在 `mixer`（音源混音）模式下，用户可按 PID 单独开关某个软件（音乐播放器 /
// 浏览器）并给独立音量，把它混进游戏语音；`isolated` 模式彻底不混入任何应用声。
// 隔离铁律：Process Loopback 只按**目标 PID 的进程树**采集，游戏 / 麦克风输出不在
// 目标树里 ⇒ 永远不会把游戏进程自己的声音混进队友。

use super::*;

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::engine_io::{ring_capacity, SampleRing};

/// 单应用混音音量的上限（与 `mixer_master_volume` 同口径，允许轻度放大）。
pub const MAX_APP_MIX_VOLUME: f32 = 1.5;
/// 单应用混音音量的默认值。
pub const DEFAULT_APP_MIX_VOLUME: f32 = 0.8;
/// 捕获真实生效（环形缓冲里有数据在流）。
pub const CAPTURE_MODE_LOOPBACK: &str = "loopback";
/// 捕获降级：开关 / 音量已登记，但本机不支持或权限不足，不会有声音混入。
pub const CAPTURE_MODE_FALLBACK: &str = "fallback";

/// 软限幅拐点：与音效板同口径（`|x| ≤ 0.8` 原样通过，以上压进 ±1.0）。
const SOFT_LIMIT_KNEE: f32 = 0.8;

/// 单个应用的混音目标（对外可序列化）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppMixTarget {
    pub pid: u32,
    pub name: String,
    pub enabled: bool,
    pub volume: f32,
}

impl Default for AppMixTarget {
    fn default() -> Self {
        Self {
            pid: 0,
            name: String::new(),
            enabled: false,
            volume: DEFAULT_APP_MIX_VOLUME,
        }
    }
}

/// 注册表里的一条：目标 + 该应用的环形 PCM 缓冲（无锁 SPSC）+ 捕获线程状态。
struct AppMixEntry {
    target: AppMixTarget,
    ring: Arc<SampleRing>,
    stop: Arc<AtomicBool>,
    capture_started: bool,
    capture_mode: &'static str,
    capture_note: Option<String>,
}

#[derive(Default)]
struct AppMixRegistry {
    entries: BTreeMap<u32, AppMixEntry>,
}

fn registry() -> &'static Mutex<AppMixRegistry> {
    static REGISTRY: OnceLock<Mutex<AppMixRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(AppMixRegistry::default()))
}

fn lock_registry() -> std::sync::MutexGuard<'static, AppMixRegistry> {
    registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 热路径闸门：false ⇒ 没有任何「已启用且有数据」的应用，音频回调一次原子读就返回。
static HAS_PENDING: AtomicUsize = AtomicUsize::new(0);

/// 音量限幅到 `0.0..=1.5`（NaN / 负数一律归零）。
fn clamp_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, MAX_APP_MIX_VOLUME)
    } else {
        0.0
    }
}

/// 尽力查一个 PID 的映像名（查不到就用 `PID <n>`），绝不阻塞、绝不 panic。
fn process_name_for_pid(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        return super::running_processes()
            .into_iter()
            .find(|(id, _)| *id == pid)
            .map(|(_, name)| name);
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

/// 单条目标的 JSON 视图（同时给出驼峰 / 下划线两套键，前端兼容）。
fn target_value(entry: &AppMixEntry) -> Value {
    let target = &entry.target;
    json!({
        "pid": target.pid,
        "name": target.name,
        "enabled": target.enabled,
        "volume": target.volume,
        "mixEnabled": target.enabled,
        "mix_enabled": target.enabled,
        "mixVolume": target.volume,
        "mix_volume": target.volume,
        "captureMode": entry.capture_mode,
        "capture_mode": entry.capture_mode,
        "captureNote": entry.capture_note.clone().unwrap_or_default(),
    })
}

/// 注册表里的目标列表（按 PID 升序）。
pub fn list_app_mix_targets() -> Vec<AppMixTarget> {
    let registry = lock_registry();
    registry.entries.values().map(|e| e.target.clone()).collect()
}

/// `POST /api/tuning/mic/app-mix` 的实现：新增或更新一条按应用混音目标。
///
/// 已启用的目标会尽力拉起后台捕获线程；系统不支持 / 权限不足时**优雅降级**为
/// `captureMode: "fallback"`（开关仍生效，只是没有声音混入），绝不 panic。
pub fn set_app_mix(pid: u32, name: Option<String>, enabled: bool, volume: f32) -> Value {
    let volume = clamp_volume(volume);
    let mut registry = lock_registry();
    let resolved_name = name
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| registry.entries.get(&pid).map(|e| e.target.name.clone()))
        .or_else(|| process_name_for_pid(pid))
        .unwrap_or_else(|| format!("PID {pid}"));

    let entry = registry.entries.entry(pid).or_insert_with(|| AppMixEntry {
        target: AppMixTarget { pid, ..AppMixTarget::default() },
        ring: Arc::new(SampleRing::with_capacity(ring_capacity(44_100))),
        stop: Arc::new(AtomicBool::new(false)),
        capture_started: false,
        capture_mode: CAPTURE_MODE_FALLBACK,
        capture_note: Some("尚未尝试捕获".to_string()),
    });
    entry.target.name = resolved_name;
    entry.target.enabled = enabled;
    entry.target.volume = volume;

    if enabled {
        if !entry.capture_started {
            start_capture(entry, pid);
        }
    } else {
        // 关掉就停掉捕获线程（句柄放生，线程看到 stop 自行退出），并清空陈旧数据。
        entry.stop.store(true, Ordering::SeqCst);
        entry.capture_started = false;
        while entry.ring.pop().is_some() {}
        HAS_PENDING.store(0, Ordering::Release);
    }

    let targets: Vec<Value> = registry.entries.values().map(target_value).collect();
    let mode = registry
        .entries
        .values()
        .find(|e| e.target.enabled)
        .map(|e| e.capture_mode)
        .unwrap_or(CAPTURE_MODE_FALLBACK);
    json!({
        "ok": true,
        "pid": pid,
        "captureMode": mode,
        "capture_mode": mode,
        "targets": targets,
    })
}

/// 拉起（或降级）某条目标的捕获线程；调用方已持有注册表锁，这里只做判定与起线程。
fn start_capture(entry: &mut AppMixEntry, pid: u32) {
    entry.stop = Arc::new(AtomicBool::new(false));
    entry.capture_mode = CAPTURE_MODE_FALLBACK;
    entry.capture_note = Some("正在尝试建立应用级捕获…".to_string());
    match spawn_app_capture(pid, entry.ring.clone(), entry.stop.clone()) {
        Ok(()) => {
            entry.capture_started = true;
        }
        Err(reason) => {
            entry.capture_started = false;
            entry.capture_mode = CAPTURE_MODE_FALLBACK;
            entry.capture_note = Some(reason);
        }
    }
}

/// 捕获线程回写自己的真实状态（`loopback` / `fallback` + 原因）。锁只握极短时间。
fn mark_capture_state(pid: u32, mode: &'static str, note: Option<String>) {
    let mut registry = lock_registry();
    if let Some(entry) = registry.entries.get_mut(&pid) {
        entry.capture_mode = mode;
        entry.capture_note = note;
    }
}

/// 捕获线程 / 测试往某个 PID 的环形缓冲写 mono PCM（按样本音量的线性浮点）。
/// 返回实际入环的样本数；目标不存在或未启用时直接丢弃。
pub fn push_app_pcm(pid: u32, samples: &[f32]) -> usize {
    if samples.is_empty() {
        return 0;
    }
    let registry = lock_registry();
    let Some(entry) = registry.entries.get(&pid) else {
        return 0;
    };
    let written = entry.ring.push_dropping_oldest(samples);
    if written > 0 && entry.target.enabled {
        HAS_PENDING.store(1, Ordering::Release);
    }
    written
}

/// 音频回调热路径：把当前活跃应用的 PCM 按 `volume × master_volume` 混进 `buffer`。
///
/// 无活跃捕获数据时**一次原子读就返回**（零锁零分配）；需要混入时只做一次
/// `try_lock`，抢不到锁立刻放弃（宁可这一块不混，也绝不阻塞音频回调）。
pub fn mix_active_apps_into(buffer: &mut [f32], master_volume: f32) {
    if buffer.is_empty() || HAS_PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let master = if master_volume.is_finite() {
        master_volume.clamp(0.0, MAX_MIXER_MASTER_VOLUME)
    } else {
        0.0
    };
    let Ok(registry) = registry().try_lock() else {
        return;
    };
    let mut pending = 0_usize;
    for entry in registry.entries.values() {
        if !entry.target.enabled {
            drain_discard(&entry.ring);
            continue;
        }
        let gain = clamp_volume(entry.target.volume) * master;
        if gain <= 0.0 {
            // 音量为 0：消费掉陈旧数据，避免下次开大音量时涌出旧音频。
            drain_discard(&entry.ring);
            continue;
        }
        if entry.ring.len() == 0 {
            continue;
        }
        mix_ring_into(&entry.ring, buffer, gain);
        if entry.ring.len() > 0 {
            pending += 1;
        }
    }
    HAS_PENDING.store(pending, Ordering::Release);
}

/// 把环形缓冲里的样本按 `gain` 叠加进 `buffer`（含软限幅，不削波）。
fn mix_ring_into(ring: &SampleRing, buffer: &mut [f32], gain: f32) {
    for sample in buffer.iter_mut() {
        let Some(value) = ring.pop() else {
            break;
        };
        *sample = soft_limit(*sample + value * gain);
    }
}

/// 丢弃某个环里的陈旧样本。
fn drain_discard(ring: &SampleRing) {
    while ring.pop().is_some() {}
}

/// 软限幅（与 `soundboard::soft_limit` 同口径，这里独立一份避免跨模块可见性扩散）。
fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let magnitude = sample.abs();
    if magnitude <= SOFT_LIMIT_KNEE {
        return sample;
    }
    let span = 1.0 - SOFT_LIMIT_KNEE;
    let compressed = SOFT_LIMIT_KNEE + span * ((magnitude - SOFT_LIMIT_KNEE) / span).tanh();
    if sample.is_sign_negative() {
        -compressed
    } else {
        compressed
    }
}

/// 给 `list_audio_sessions` 用：把注册表里每条目标的 `mixEnabled` / `mixVolume`
/// 与捕获模式合并进 `activeApps` 条目（没登记过的默认 `false` / `0.8`）。
pub(super) fn merge_session_app_mix(apps: &mut [Value]) {
    let registry = lock_registry();
    for app in apps.iter_mut() {
        let Some(pid) = app.get("pid").and_then(Value::as_u64).map(|v| v as u32) else {
            continue;
        };
        let (enabled, volume, mode) = match registry.entries.get(&pid) {
            Some(entry) => (
                entry.target.enabled,
                entry.target.volume,
                entry.capture_mode,
            ),
            None => (false, DEFAULT_APP_MIX_VOLUME, CAPTURE_MODE_FALLBACK),
        };
        app["mixEnabled"] = json!(enabled);
        app["mix_enabled"] = json!(enabled);
        app["mixVolume"] = json!(volume);
        app["mix_volume"] = json!(volume);
        app["mixCaptureMode"] = json!(mode);
        app["mix_capture_mode"] = json!(mode);
    }
}

// ── Process Loopback 捕获骨架（Windows 真拉起 / 其它平台优雅降级）──────

#[cfg(not(windows))]
fn spawn_app_capture(
    pid: u32,
    _ring: Arc<SampleRing>,
    _stop: Arc<AtomicBool>,
) -> Result<(), String> {
    Err(format!(
        "当前平台没有应用级捕获后端（PID {pid}）：已降级为 fallback"
    ))
}

#[cfg(windows)]
fn spawn_app_capture(pid: u32, ring: Arc<SampleRing>, stop: Arc<AtomicBool>) -> Result<(), String> {
    if !process_loopback_supported() {
        return Err(
            "当前 Windows 版本不支持 Process Loopback 应用捕获（需 Windows 11 / Server 2022 及以上）：已降级为 fallback"
                .to_string(),
        );
    }
    if !process_alive(pid) {
        return Err(format!("进程 {pid} 不存在或无权访问：已降级为 fallback"));
    }
    std::thread::Builder::new()
        .name(format!("lunac-app-mix-{pid}"))
        .spawn(move || capture_worker(pid, ring, stop))
        .map(|_| ())
        .map_err(|error| format!("启动应用捕获线程失败：{error}"))
}

/// Process Loopback 需要 Windows 10 build 20348（Server 2022 / Win11）及以上。
#[cfg(windows)]
fn process_loopback_supported() -> bool {
    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }

    #[allow(clashing_extern_declarations)]
    #[link(name = "ntdll")]
    extern "system" {
        #[link_name = "RtlGetVersion"]
        fn rtl_get_version(info: *mut OsVersionInfoW) -> i32;
    }

    let mut info = OsVersionInfoW {
        size: std::mem::size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        csd: [0; 128],
    };
    if unsafe { rtl_get_version(&mut info) } != 0 {
        return false;
    }
    info.major > 10 || (info.major == 10 && info.build >= 20_348)
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(windows)]
fn capture_worker(pid: u32, ring: Arc<SampleRing>, stop: Arc<AtomicBool>) {
    // 失败一律降级并诚实标注，绝不 panic、绝不让线程带着错误状态假装在采集。
    if let Err(reason) = run_process_loopback(pid, &ring, &stop) {
        mark_capture_state(pid, CAPTURE_MODE_FALLBACK, Some(reason));
    }
}

// ── 手写 COM 完成回调（`windows` crate 未开 `implement` feature，故用裸 vtable）──

#[cfg(windows)]
#[repr(C)]
struct ProcLoopbackHandlerVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const windows::core::GUID, *mut *mut c_void)
            -> windows::core::HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    activate_completed:
        unsafe extern "system" fn(*mut c_void, *mut c_void) -> windows::core::HRESULT,
}

#[cfg(windows)]
#[repr(C)]
struct ProcLoopbackHandler {
    vtbl: *const ProcLoopbackHandlerVtbl,
    refs: AtomicU32,
    event: AtomicUsize,
    activated: AtomicUsize,
    hr: AtomicI32,
}

#[cfg(windows)]
static PROC_HANDLER_VTBL: ProcLoopbackHandlerVtbl = ProcLoopbackHandlerVtbl {
    query_interface: proc_handler_query_interface,
    add_ref: proc_handler_add_ref,
    release: proc_handler_release,
    activate_completed: proc_handler_activate_completed,
};

#[cfg(windows)]
unsafe extern "system" fn proc_handler_query_interface(
    this: *mut c_void,
    riid: *const windows::core::GUID,
    out: *mut *mut c_void,
) -> windows::core::HRESULT {
    use windows::core::Interface;
    use windows::Win32::Foundation::{E_INVALIDARG, E_NOINTERFACE, E_POINTER};
    use windows::Win32::Media::Audio::IActivateAudioInterfaceCompletionHandler;
    if riid.is_null() || out.is_null() {
        return if out.is_null() { E_POINTER } else { E_INVALIDARG };
    }
    let iid = unsafe { *riid };
    let wanted = iid == <IActivateAudioInterfaceCompletionHandler as Interface>::IID
        || iid == <windows::core::IUnknown as Interface>::IID;
    if !wanted {
        return E_NOINTERFACE;
    }
    unsafe {
        *out = this;
        proc_handler_add_ref(this);
    }
    windows::core::HRESULT(0)
}

#[cfg(windows)]
unsafe extern "system" fn proc_handler_add_ref(this: *mut c_void) -> u32 {
    let handler = unsafe { &*(this as *const ProcLoopbackHandler) };
    handler.refs.fetch_add(1, Ordering::AcqRel) + 1
}

#[cfg(windows)]
unsafe extern "system" fn proc_handler_release(this: *mut c_void) -> u32 {
    let handler = unsafe { &*(this as *const ProcLoopbackHandler) };
    let remaining = handler.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
    if remaining == 0 {
        drop(unsafe { Box::from_raw(this as *mut ProcLoopbackHandler) });
    }
    remaining
}

#[cfg(windows)]
unsafe extern "system" fn proc_handler_activate_completed(
    this: *mut c_void,
    operation: *mut c_void,
) -> windows::core::HRESULT {
    use windows::core::Interface;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Media::Audio::IActivateAudioInterfaceAsyncOperation;
    use windows::Win32::System::Threading::SetEvent;

    let handler = unsafe { &*(this as *const ProcLoopbackHandler) };
    if !operation.is_null() {
        // 借来的 operation 指针：用 ManuallyDrop 避免误释放不属于我们的引用。
        let op = std::mem::ManuallyDrop::new(unsafe {
            IActivateAudioInterfaceAsyncOperation::from_raw(operation)
        });
        let mut hr = windows::core::HRESULT(0);
        let mut activated: Option<windows::core::IUnknown> = None;
        match unsafe { op.GetActivateResult(&mut hr, &mut activated) } {
            Ok(()) if hr.is_ok() => {
                if let Some(unknown) = activated {
                    handler
                        .activated
                        .store(unknown.into_raw() as usize, Ordering::Release);
                }
            }
            Ok(()) => handler.hr.store(hr.0, Ordering::Release),
            Err(error) => handler.hr.store(error.code().0, Ordering::Release),
        }
    }
    let event = handler.event.load(Ordering::Acquire) as *mut c_void;
    if !event.is_null() {
        let _ = unsafe { SetEvent(HANDLE(event)) };
    }
    windows::core::HRESULT(0)
}

/// 按目标 PID 打开 Process Loopback 捕获流并把 mono PCM 写进 `ring`。
///
/// 只采**目标进程树**的声音：游戏 / 麦克风输出不在目标树里，天然不会被混进队友。
/// 任何一步失败都返回 `Err(原因)`，由调用方标注 `fallback`，绝不 panic。
#[cfg(windows)]
fn run_process_loopback(
    pid: u32,
    ring: &Arc<SampleRing>,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    use windows::core::Interface;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Media::Audio::{
        ActivateAudioInterfaceAsync, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceAsyncOperation, IAudioCaptureClient, IAudioClient,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVE_FORMAT_PCM,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::Win32::System::Variant::VARENUM;

    const VT_BLOB: u16 = 65;
    let _ = IActivateAudioInterfaceAsyncOperation::IID;

    unsafe {
        // MTA 套间；已经初始化过（RPC_E_CHANGED_MODE）也无所谓。
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let mut activation = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        let mut prop = PROPVARIANT::default();
        (*prop.Anonymous.Anonymous).vt = VARENUM(VT_BLOB);
        (*prop.Anonymous.Anonymous).Anonymous.blob.cbSize =
            std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32;
        (*prop.Anonymous.Anonymous).Anonymous.blob.pBlobData =
            &mut activation as *mut AUDIOCLIENT_ACTIVATION_PARAMS as *mut u8;

        let event = match CreateEventW(None, false, false, None) {
            Ok(handle) => handle,
            Err(error) => return Err(format!("创建应用捕获事件失败：{error}")),
        };
        let handler_raw = Box::into_raw(Box::new(ProcLoopbackHandler {
            vtbl: &PROC_HANDLER_VTBL,
            refs: AtomicU32::new(1),
            event: AtomicUsize::new(event.0 as usize),
            activated: AtomicUsize::new(0),
            hr: AtomicI32::new(0),
        }));
        let handler = IActivateAudioInterfaceCompletionHandler::from_raw(handler_raw as *mut c_void);
        let activation_result = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&prop as *const PROPVARIANT),
            Some(&handler),
        );
        let operation = match activation_result {
            Ok(operation) => operation,
            Err(error) => {
                drop(handler);
                let _ = CloseHandle(event);
                return Err(format!("Process Loopback 激活调用失败：{error}"));
            }
        };
        // 等完成回调（3 秒超时）：超时 / 被拒绝都视为降级。
        let _ = WaitForSingleObject(event, 3_000);
        let activated_ptr = (*handler_raw).activated.load(Ordering::Acquire) as *mut c_void;
        let hr = (*handler_raw).hr.load(Ordering::Acquire);
        drop(operation);
        drop(handler);
        if activated_ptr.is_null() {
            let _ = CloseHandle(event);
            return Err(format!(
                "系统拒绝为 PID {pid} 建立 Process Loopback（HRESULT 0x{:08X}）",
                hr as u32
            ));
        }

        let client = IAudioClient::from_raw(activated_ptr);
        // Process Loopback 的格式是固定的：44.1kHz / 16bit / 立体声。
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 44_100,
            nAvgBytesPerSec: 44_100 * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        if let Err(error) = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            200_000,
            0,
            &format,
            None,
        ) {
            let _ = CloseHandle(event);
            return Err(format!("初始化 Process Loopback 流失败：{error}"));
        }
        if let Err(error) = client.SetEventHandle(event) {
            let _ = CloseHandle(event);
            return Err(format!("绑定捕获事件失败：{error}"));
        }
        let capture: IAudioCaptureClient = match client.GetService() {
            Ok(capture) => capture,
            Err(error) => {
                let _ = CloseHandle(event);
                return Err(format!("获取 IAudioCaptureClient 失败：{error}"));
            }
        };
        if let Err(error) = client.Start() {
            let _ = CloseHandle(event);
            return Err(format!("启动 Process Loopback 捕获失败：{error}"));
        }
        // 流真的开起来了：这是唯一会把 captureMode 置为 loopback 的地方。
        mark_capture_state(pid, CAPTURE_MODE_LOOPBACK, None);

        let mut mono: Vec<f32> = Vec::with_capacity(4096);
        while !stop.load(Ordering::SeqCst) {
            let _ = WaitForSingleObject(event, 200);
            loop {
                let packet = match capture.GetNextPacketSize() {
                    Ok(size) => size,
                    Err(_) => break,
                };
                if packet == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0_u32;
                let mut flags = 0_u32;
                if capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if frames > 0
                    && !data.is_null()
                    && (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) == 0
                {
                    // 立体声 16bit 交错 → mono f32（虚拟麦是单声道）。
                    let samples = frames as usize * 2;
                    let source = data as *const i16;
                    mono.clear();
                    let mut index = 0_usize;
                    while index + 1 < samples {
                        let left = *source.add(index) as f32 / 32_768.0;
                        let right = *source.add(index + 1) as f32 / 32_768.0;
                        mono.push((left + right) * 0.5);
                        index += 2;
                    }
                    if ring.push_dropping_oldest(&mono) > 0 {
                        HAS_PENDING.store(1, Ordering::Release);
                    }
                }
                let _ = capture.ReleaseBuffer(frames);
            }
        }
        let _ = client.Stop();
        let _ = CloseHandle(event);
        Ok(())
    }
}

#[cfg(test)]
mod app_mix_tests {
    use super::*;

    fn app_mix_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn set_app_mix_upserts_and_clamps_volume() {
        let _guard = app_mix_test_lock();
        let pid = 9_100_001;
        let value = set_app_mix(pid, Some("Music.exe".to_string()), true, 0.42);
        assert_eq!(value["captureMode"], json!(CAPTURE_MODE_FALLBACK));
        let targets = list_app_mix_targets();
        let target = targets.iter().find(|t| t.pid == pid).expect("目标应已登记");
        assert_eq!(target.name, "Music.exe");
        assert!(target.enabled);
        assert!((target.volume - 0.42).abs() < 1e-6);

        // 上限 1.5。
        set_app_mix(pid, None, true, 9.0);
        let target = list_app_mix_targets().into_iter().find(|t| t.pid == pid).unwrap();
        assert!((target.volume - MAX_APP_MIX_VOLUME).abs() < 1e-6);
        assert_eq!(target.name, "Music.exe", "未给名字时保留原名");

        // 下限 0.0（负数 / NaN 归零）。
        set_app_mix(pid, Some("".to_string()), false, -3.0);
        let target = list_app_mix_targets().into_iter().find(|t| t.pid == pid).unwrap();
        assert!((target.volume - 0.0).abs() < 1e-6);
        assert!(!target.enabled);
        set_app_mix(pid, None, false, f32::NAN);
        let target = list_app_mix_targets().into_iter().find(|t| t.pid == pid).unwrap();
        assert_eq!(target.volume, 0.0);
    }

    #[test]
    fn mix_active_apps_scales_by_volume_and_master() {
        let _guard = app_mix_test_lock();
        let pid = 9_100_002;
        set_app_mix(pid, Some("Player.exe".to_string()), true, 0.5);
        assert_eq!(push_app_pcm(pid, &[0.4, -0.4, 0.2, 0.2]), 4);

        let mut out = [0.1_f32; 4];
        mix_active_apps_into(&mut out, 0.5);
        // 0.1 + 0.4 × (0.5 × 0.5) = 0.2; 0.1 + (-0.4) × 0.25 = 0.0
        assert!((out[0] - 0.2).abs() < 1e-6, "out0 = {}", out[0]);
        assert!(out[1].abs() < 1e-6, "out1 = {}", out[1]);
        assert!((out[2] - 0.15).abs() < 1e-6, "out2 = {}", out[2]);
        assert!((out[3] - 0.15).abs() < 1e-6, "out3 = {}", out[3]);

        // 数据被消费掉后再混不再叠加。
        let mut again = [0.1_f32; 4];
        mix_active_apps_into(&mut again, 0.5);
        assert_eq!(again, [0.1, 0.1, 0.1, 0.1]);
        set_app_mix(pid, None, false, 0.0);
    }

    #[test]
    fn disabled_app_never_mixes_into_output() {
        let _guard = app_mix_test_lock();
        let pid = 9_100_003;
        set_app_mix(pid, Some("Browser.exe".to_string()), false, 1.0);
        // 未启用时入环数据直接丢弃（count 仍如实反映写入），且绝不混入输出。
        let _ = push_app_pcm(pid, &[0.5, 0.5, 0.5, 0.5]);
        let mut out = [0.0_f32; 4];
        mix_active_apps_into(&mut out, 1.0);
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0], "enabled=false 时绝不允许混入");
        set_app_mix(pid, None, false, 0.0);
    }
}
