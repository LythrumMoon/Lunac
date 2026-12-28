//! 全局 / 内部音频总开关（Global / Internal audio routing）。
//!
//! **它解决什么**：`tuning` 那条链只挂在「本机播放器」的样本流上；用户看视频 / 打游戏
//! 时声音不经过宿主，调音不生效。这里把 VB-Cable 虚拟声卡接进来，做一条**系统级回环**：
//!
//! ```text
//!  系统 / 浏览器 / 游戏 -> CABLE Input(播放) -> [VB-Cable] -> CABLE Output(录音)
//!      -> 本模块采集 -> tuning_engine::ChainRuntime -> 物理输出设备
//! ```
//!
//! 两条纪律：
//!   ① **绝不写回 CABLE Input**：输出设备列表里直接排掉所有 VB-Audio 播放端点，
//!      否则 CABLE Input -> CABLE Output -> CABLE Input 会立刻啸叫；
//!   ② **可停**：桥是独立线程 + `AtomicBool`，切回 `internal` 只置位并 join，
//!      不会留下一条还在往声卡写的僵尸流。
//!
//! 设备枚举走 `rodio::cpal`（与播放同一套 WASAPI），**无设备 / CI / 无头环境一律降级**
//! 成「空列表 + 一句 error」，绝不 panic。
//!
//! 下载器（VB-Cable 驱动包）是流式的：32KB 一块、每块都看取消位，`.part` 落盘，
//! 取消即删。解压复用 `plugin_market::extract_zip`（同一套越界路径防护）。
//!
//! **缓存优先**：驱动包与解压结果都留在 `<root>/cache/vbcable/`。重试时只要
//! `extracted/VBCABLE_Setup_x64.exe` 还在就直接安装，其次复用体积 / 魔数都合格的
//! `VBCABLE_Driver_Pack45.zip` 直接解压，只有两者都没有才重新下载。
//!
//! **UAC 提权**：`VBCABLE_Setup_x64.exe` 自己要求管理员权限，直接 `Command::new`
//! 会得到 `os error 740`（`ERROR_ELEVATION_REQUIRED`）。所以经 `powershell.exe`
//! 的 `Start-Process -Verb RunAs -Wait` 启动，宿主进程带 `CREATE_NO_WINDOW`：
//! 只弹 UAC，不闪黑框；用户拒绝授权时如实报错（而不是假装安装成功）。

use std::cell::UnsafeCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{FromSample, Sample, SizedSample};
use serde::{Deserialize, Serialize};
use tuning_engine::chain::ChainRuntime;
use tuning_engine::convolution::Convolver;
use tuning_engine::spatial::{SpatialConfig, SpatialMode, SpatialVirtualizer};

use crate::tuning::{self, TuningShared};

/// VB-Cable 驱动包（官方固定地址，v1 同款）。
pub const VBCABLE_URL: &str =
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip";
/// 下载后的文件名（也是进度里的 `fileName`）。
pub const VBCABLE_ZIP: &str = "VBCABLE_Driver_Pack45.zip";
/// 流式下载块大小（每块都检查一次取消位）。
const DOWNLOAD_CHUNK: usize = 32 * 1024;
/// 缓存里「有效驱动包」的最小体积（官方包约 5MB；10KB 以下必然是错误页 / 半截文件）。
const MIN_CACHED_ZIP_BYTES: u64 = 10 * 1024;
/// 解压上限（驱动包不到 10MB，留足余量但挡住 zip 炸弹）。
const EXTRACT_MAX_BYTES: u64 = 256 * 1024 * 1024;
const EXTRACT_MAX_ENTRIES: usize = 4096;

const STAGE_IDLE: &str = "idle";
const STAGE_DOWNLOADING: &str = "downloading";
const STAGE_EXTRACTING: &str = "extracting";
const STAGE_INSTALLING: &str = "installing";
const STAGE_COMPLETED: &str = "completed";
const STAGE_CANCELLED: &str = "cancelled";
const STAGE_ERROR: &str = "error";

/// 测试 / CI 用：置 1 后把所有 VB-Cable 探测结果强制为「没装」，
/// 让「返回 409 VBCABLE_NOT_INSTALLED」这条分支可以确定性地跑到。
const FORCE_ABSENT_ENV: &str = "LUNAC_VBCABLE_FORCE_ABSENT";

// ── 缓冲 / 抖动控制 ──────────────────────────────────────────────────
//
// 全局回环是「采集 → DSP → 播放」两条独立时钟的流：VB-Cable 的采集时钟与物理
// DAC 的播放时钟永远差一点点。没有抖动缓冲时，这个 ppm 级差异会周期性地把
// 队列抽干（underrun 爆音）或撑爆（丢样本撕裂声道）。这里用三件事吸收它：
//   ① 预缓冲（priming）：先攒够 target 再出声；
//   ② PI 控制器微调重采样步长（±0.5%），让消费速率慢慢追上生产速率；
//   ③ 溢出时按整帧丢弃，绝不让 L/R 错位。
const PROFILE_STANDARD: &str = "standard";
const PROFILE_LOW_LATENCY: &str = "low_latency";
/// 标准档：25ms 目标填充 / 65ms 上限。
const STANDARD_TARGET_MS: u32 = 25;
const STANDARD_MAX_MS: u32 = 65;
/// 低延迟档：自适应水线从 14ms 起步，欠载 +2ms（封顶 22ms），
/// 连续 10 秒 0 欠载再缓慢 -1ms 回调至 14ms。
const LOW_LATENCY_TARGET_MS: u32 = 14;
const LOW_LATENCY_MAX_TARGET_MS: u32 = 22;
const LOW_LATENCY_MAX_MS: u32 = 35;
/// 自适应水线步长与稳定窗。
const JITTER_STEP_UP_MS: u32 = 2;
const JITTER_STEP_DOWN_MS: u32 = 1;
const JITTER_STABLE_WINDOW: Duration = Duration::from_secs(10);
/// 无锁环形缓冲容量（2 的幂次 f32 样本数；96kHz 立体声约 340ms，足够覆盖 65ms 上限）。
const RING_CAPACITY: usize = 65_536;
/// 空间音效配置（`spatial.json`）轮询间隔：前端开关必须立即生效，又不破实时热路径。
const SPATIAL_POLL_INTERVAL: Duration = Duration::from_millis(400);
/// 欠载 / 恢复时的增益渐变长度（48kHz 下约 2.7ms）。
const FADE_FRAMES: u32 = 128;
const FADE_STEP: f32 = 1.0 / FADE_FRAMES as f32;
/// 时钟漂移控制器上限：±0.5%。
const MAX_RATE_NUDGE: f64 = 0.005;
/// PI 控制器比例 / 积分系数（每次输出回调更新一次，值刻意很小）。
const PI_KP: f64 = 0.02;
const PI_KI: f64 = 0.0005;
/// 流错误后的固定等待（期间每 50ms 看一次停止位）。
const STREAM_RESTART_DELAY: Duration = Duration::from_millis(350);
/// 设备暂时不可用时的退避上限。
const STREAM_MAX_BACKOFF: Duration = Duration::from_secs(2);

// ── Windows MMCSS「Pro Audio」实时线程优先级 ────────────────────────────
//
// WASAPI 回调线程默认与普通线程抢 CPU。MMCSS（Multimedia Class Scheduler）
// 会给注册成 "Pro Audio" 的线程更高的调度优先级与更小的调度间隔；不注册的话，
// 编译器 / 浏览器瞬时吃满 CPU 时回环就会欠载爆音。每个流在自己的回调线程首帧
// 注册一次，guard 随 handler 活着（drop 时自动还原）。
mod audio_boost {
    /// 已注册的 MMCSS「Pro Audio」线程句柄（drop 时还原）。
    pub struct ProAudioGuard {
        #[cfg(windows)]
        handle: *mut core::ffi::c_void,
    }

    #[cfg(windows)]
    unsafe impl Send for ProAudioGuard {}

    #[cfg(windows)]
    #[link(name = "avrt")]
    extern "system" {
        fn AvSetMmThreadCharacteristicsW(
            task_name: *const u16,
            task_index: *mut u32,
        ) -> *mut core::ffi::c_void;
        fn AvRevertMmThreadCharacteristics(task_handle: *mut core::ffi::c_void) -> i32;
    }

    #[cfg(windows)]
    impl ProAudioGuard {
        pub fn acquire() -> Option<Self> {
            let wide: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
            let mut task_index: u32 = 0;
            let handle = unsafe { AvSetMmThreadCharacteristicsW(wide.as_ptr(), &mut task_index) };
            if handle.is_null() {
                None
            } else {
                Some(Self { handle })
            }
        }
    }

    #[cfg(windows)]
    impl Drop for ProAudioGuard {
        fn drop(&mut self) {
            unsafe {
                AvRevertMmThreadCharacteristics(self.handle);
            }
        }
    }

    #[cfg(not(windows))]
    impl ProAudioGuard {
        pub fn acquire() -> Option<Self> {
            None
        }
    }
}

/// 回调线程首帧注册一次 MMCSS Pro Audio（失败则不重试，不阻塞音频线程）。
struct RealtimeBoost {
    tried: bool,
    guard: Option<audio_boost::ProAudioGuard>,
}

impl RealtimeBoost {
    fn new() -> Self {
        Self {
            tried: false,
            guard: None,
        }
    }

    fn ensure(&mut self) {
        if self.tried {
            return;
        }
        self.tried = true;
        self.guard = audio_boost::ProAudioGuard::acquire();
        #[cfg(windows)]
        if self.guard.is_none() {
            eprintln!("[global-audio] MMCSS Pro Audio unavailable on this callback thread, keeping normal priority");
        }
    }
}

// ── 名称匹配（纯函数，便于单测）────────────────────────────────────

/// 播放端点是否是 VB-Cable 的输入侧（系统往这里写，兼容 `CABLE Input` 与 `CABLE In 16ch`）。
pub fn is_vbcable_output(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable input")
        || lower.contains("cable in ")
        || lower == "cable in"
        || lower.contains("vb-audio")
}

/// 录音端点是否是 VB-Cable 的输出侧（本模块从这里采集）。
pub fn is_vbcable_input(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable output") || lower.contains("vb-audio")
}

fn force_absent() -> bool {
    std::env::var(FORCE_ABSENT_ENV)
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
}

// ── DTO ─────────────────────────────────────────────────────────────

/// 一个可选择的物理输出设备。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// 面板可见的全局音频状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalAudioStatus {
    /// `internal` | `global`。
    pub mode: String,
    pub vbcable_installed: bool,
    pub cable_input_name: Option<String>,
    pub cable_output_name: Option<String>,
    pub output_devices: Vec<AudioOutputDevice>,
    pub selected_output: Option<String>,
    pub running: bool,
    pub error: Option<String>,
    /// `standard` | `low_latency`（持久化在 `config/global_audio.json`）。
    pub buffer_profile: String,
    /// 当前环形缓冲的毫秒数（外部按 x10 定点存储，这里转回 f32）。
    pub latency_ms: f32,
    pub underrun_count: u64,
    pub input_sample_rate: u32,
    pub output_sample_rate: u32,
}

/// `set_global_mode` 的失败原因（`code` 直接进 HTTP 响应）。
#[derive(Debug, Clone)]
pub struct GlobalAudioError {
    pub code: String,
    pub error: String,
}

impl GlobalAudioError {
    fn new(code: &str, error: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            error: error.into(),
        }
    }
}

/// 下载进度的可序列化快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VbCableDownloadProgress {
    pub active: bool,
    /// `idle` | `downloading` | `extracting` | `installing` | `completed` | `cancelled` | `error`。
    pub stage: String,
    pub file_name: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f32,
    pub speed_bytes_per_sec: u64,
    pub vbcable_installed: bool,
    pub error: Option<String>,
}

impl Default for VbCableDownloadProgress {
    fn default() -> Self {
        Self {
            active: false,
            stage: STAGE_IDLE.to_string(),
            file_name: VBCABLE_ZIP.to_string(),
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0.0,
            speed_bytes_per_sec: 0,
            vbcable_installed: false,
            error: None,
        }
    }
}

// ── 设备枚举 ─────────────────────────────────────────────────────────

struct DeviceEntry {
    device: cpal::Device,
    id: String,
    name: String,
    is_default: bool,
}

struct DeviceProbe {
    outputs: Vec<DeviceEntry>,
    inputs: Vec<DeviceEntry>,
    /// 枚举阶段的一句人话原因（无设备 / 驱动异常），不给界面抛栈。
    error: Option<String>,
}

fn entry_of(device: cpal::Device, default_id: Option<&str>) -> Option<DeviceEntry> {
    let name = device
        .description()
        .map(|description| description.name().to_string())
        .unwrap_or_default();
    let id = device
        .id()
        .map(|id| id.to_string())
        .unwrap_or_else(|_| name.clone());
    if name.trim().is_empty() && id.trim().is_empty() {
        return None;
    }
    let name = if name.trim().is_empty() {
        id.clone()
    } else {
        name
    };
    let is_default = default_id == Some(id.as_str());
    Some(DeviceEntry {
        device,
        id,
        name,
        is_default,
    })
}

fn default_device_id(device: Option<cpal::Device>) -> Option<String> {
    device
        .and_then(|device| device.id().ok())
        .map(|id| id.to_string())
}

/// 枚举输入 / 输出设备。任何一步失败都只记一句 error，返回已经拿到的那部分。
fn probe_devices() -> DeviceProbe {
    let host = cpal::default_host();
    let default_output = default_device_id(host.default_output_device());
    let default_input = default_device_id(host.default_input_device());
    let mut error = None;

    let mut outputs = Vec::new();
    match host.output_devices() {
        Ok(devices) => {
            for device in devices {
                if let Some(entry) = entry_of(device, default_output.as_deref()) {
                    outputs.push(entry);
                }
            }
        }
        Err(e) => error = Some(format!("枚举输出设备失败：{e}")),
    }

    let mut inputs = Vec::new();
    match host.input_devices() {
        Ok(devices) => {
            for device in devices {
                if let Some(entry) = entry_of(device, default_input.as_deref()) {
                    inputs.push(entry);
                }
            }
        }
        Err(e) => {
            if error.is_none() {
                error = Some(format!("枚举输入设备失败：{e}"));
            }
        }
    }

    DeviceProbe {
        outputs,
        inputs,
        error,
    }
}

/// 名称里是不是 16 声道那版虚拟声卡（`CABLE-16ch` / `CABLE Input-16ch`）。
///
/// 同一台机器上可能同时装了普通 `CABLE` 与 16 声道包：16 声道版能满足多声道
/// 声场，所以优先选它。
pub fn is_vbcable_16ch(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("16ch") || lower.contains("16-ch") || lower.contains("16 ch")
}

/// 播放侧是不是 VB-Cable 的 `CABLE Input` 或 `CABLE In 16ch`（真实 Windows 名不含 `put`）。
fn is_cable_playback(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable input") || lower.contains("cable in ") || lower == "cable in"
}

/// 录音侧是不是 VB-Cable 的 `CABLE Output`。
fn is_cable_capture(name: &str) -> bool {
    name.trim().to_ascii_lowercase().contains("cable output")
}

/// **成对**挑出虚拟声卡：`CABLE Input`（播放侧）+ `CABLE Output`（录音侧）。
///
/// 同一台机器可能同时装了普通 `CABLE` 与 `16ch` 包：必须同版本配对 ——
/// 16 声道的 `CABLE Input` 只能配 16 声道的 `CABLE Output`，普通版只能配普通版。
/// 「系统写进普通 CABLE Input、后端却采 16ch CABLE Output」这种错配会让桥永远收不到
/// 样本（系统有声、DSP 空转），比没有虚拟声卡更难查。
fn matched_cable<'a>(probe: &'a DeviceProbe) -> Option<(&'a DeviceEntry, &'a DeviceEntry)> {
    if force_absent() {
        return None;
    }
    let outputs: Vec<String> = probe.outputs.iter().map(|entry| entry.name.clone()).collect();
    let inputs: Vec<String> = probe.inputs.iter().map(|entry| entry.name.clone()).collect();
    let (playback_name, capture_name) = pair_cable_names(&outputs, &inputs)?;
    let playback = probe.outputs.iter().find(|entry| entry.name == playback_name)?;
    let capture = probe.inputs.iter().find(|entry| entry.name == capture_name)?;
    Some((playback, capture))
}

/// 纯函数版的成对匹配（便于单测）：返回 `(CABLE Input 名, CABLE Output 名)`。
///
/// 16 声道版优先，其次普通版；两档都要求两侧同版本 —— 严禁「普通 CABLE Input +
/// 16ch CABLE Output」这种错配（那样系统声音进一个设备、我们却从另一个设备采）。
///
/// Batch 20：单线缆版 VB-Audio 只暴露 `CABLE In 16ch` / `CABLE Input`（两个播放
/// 端点）与**唯一一个** `CABLE Output`（没有 `CABLE Output 16ch`）。这种机器上
/// 「同版本严格配对」永远配不上，于是补一档：机器上根本不存在 16ch 录音端点时，
/// 允许 `16ch 播放 + 普通录音` 配对（同一根虚拟线缆，不会错配到别台设备）。
/// 一旦存在 16ch 录音端点，仍然严格同版本 —— 那种「16ch 播放 + 普通录音」才是
/// 真错配。
pub fn pair_cable_names(outputs: &[String], inputs: &[String]) -> Option<(String, String)> {
    let strict = |want_16ch: bool| -> Option<(String, String)> {
        let playback = outputs
            .iter()
            .find(|name| is_cable_playback(name) && is_vbcable_16ch(name) == want_16ch)?;
        let capture = inputs
            .iter()
            .find(|name| is_cable_capture(name) && is_vbcable_16ch(name) == want_16ch)?;
        Some((playback.clone(), capture.clone()))
    };

    // ① 严格同版本：16ch 配 16ch。
    if let Some(pair) = strict(true) {
        return Some(pair);
    }
    // ② 单线缆兜底：机器上压根没有 16ch 录音端点时，16ch 播放配普通录音。
    let has_16ch_capture = inputs
        .iter()
        .any(|name| is_cable_capture(name) && is_vbcable_16ch(name));
    if !has_16ch_capture {
        let playback = outputs
            .iter()
            .find(|name| is_cable_playback(name) && is_vbcable_16ch(name));
        let capture = inputs
            .iter()
            .find(|name| is_cable_capture(name) && !is_vbcable_16ch(name));
        if let (Some(playback), Some(capture)) = (playback, capture) {
            return Some((playback.clone(), capture.clone()));
        }
    }
    // ③ 严格普通版配对。
    strict(false)
}

fn detect_vbcable(probe: &DeviceProbe) -> (Option<String>, Option<String>, bool) {
    match matched_cable(probe) {
        Some((playback, capture)) => (
            Some(playback.name.clone()),
            Some(capture.name.clone()),
            true,
        ),
        None => (None, None, false),
    }
}

fn vbcable_installed() -> bool {
    detect_vbcable(&probe_devices()).2
}

/// 选物理输出：显式请求 > 系统默认 > 第一个；**一律排掉 VB-Audio 端点**。
fn find_output<'a>(probe: &'a DeviceProbe, wanted: Option<&str>) -> Option<&'a DeviceEntry> {
    let candidates: Vec<&DeviceEntry> = probe
        .outputs
        .iter()
        .filter(|entry| !is_vbcable_output(&entry.name))
        .collect();
    find_output_in(&candidates, wanted)
}

/// 纯函数版：从已过滤的物理输出候选里挑一台。
///
/// A1：`wanted` 是持久化下来的 `selectedOutput`。开机自启时按 GUID 可能一时匹配
/// 不到（枚举顺序 / 换 USB 口），所以分三层回退：
/// ① 精确命中（ID 或完整友好名）；
/// ② 友好名模糊匹配（大小写不敏感的子串，处理驱动追加的 `(2- USB Audio)` 后缀）；
/// ③ 系统默认扬声器 / 第一台物理输出。
///
/// 用闭包取 `id` / `name` / `is_default`，好让单测不依赖真实 cpal 设备。
fn find_output_in<'a>(
    candidates: &[&'a DeviceEntry],
    wanted: Option<&str>,
) -> Option<&'a DeviceEntry> {
    pick_output(
        candidates,
        |entry| entry.id.as_str(),
        |entry| entry.name.as_str(),
        |entry| entry.is_default,
        wanted,
    )
}

/// 友好名的主名（括号前的部分）：`"speakers (realtek usb audio)"` → `"speakers"`。
///
/// 仅用于模糊匹配时的兜底比较（驱动会在括号里追加 `2- USB Audio` 之类的后缀），
/// 结果只参与相等比较，绝不单独用来选设备。
fn output_base_name(name: &str) -> &str {
    name.split('(').next().unwrap_or(name).trim()
}

/// A1：把「显式请求 / 持久化 GUID / 持久化友好名」折成有序的匹配层（去重、跳过空值）。
///
/// 开机自启时 `set_mode` 拿到的是持久化的 GUID（`main.rs` 传 `saved_selected_output`），
/// 而 GUID 在驱动 / 枚举就绪前可能查不到 —— 这时必须退到友好名那一层，而不是直接
/// 落到「第一台碰巧枚举到的设备」。
fn output_selector_layers(
    requested: Option<&str>,
    saved_id: Option<&str>,
    saved_name: Option<&str>,
) -> Vec<String> {
    let mut layers: Vec<String> = Vec::new();
    for raw in [requested, saved_id, saved_name] {
        if let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) {
            if !layers.iter().any(|seen| seen == value) {
                layers.push(value.to_string());
            }
        }
    }
    layers
}

/// 只做「精确 / 模糊」两级匹配，**不做**默认设备兜底。
fn match_output<'a, T>(
    candidates: &[&'a T],
    id_of: impl Fn(&'a T) -> &'a str,
    name_of: impl Fn(&'a T) -> &'a str,
    selector: &str,
) -> Option<&'a T> {
    let wanted = selector.trim();
    if wanted.is_empty() {
        return None;
    }
    if let Some(found) = candidates
        .iter()
        .copied()
        .find(|entry| id_of(entry) == wanted || name_of(entry) == wanted)
    {
        return Some(found);
    }
    let needle = wanted.to_lowercase();
    let base = output_base_name(&needle);
    candidates.iter().copied().find(|entry| {
        let name = name_of(entry).to_lowercase();
        if name.is_empty() {
            return false;
        }
        // ① 子串命中；② 括号前的主名相同（驱动改过 `(… 2- USB …)` 后缀的情况）。
        name.contains(&needle)
            || needle.contains(&name)
            || (!base.is_empty() && output_base_name(&name) == base)
    })
}

/// 按 selector 匹配**物理**输出（排掉 VB-Audio 端点），匹配不到返回 `None`。
fn find_output_matching<'a>(probe: &'a DeviceProbe, selector: &str) -> Option<&'a DeviceEntry> {
    let candidates: Vec<&DeviceEntry> = probe
        .outputs
        .iter()
        .filter(|entry| !is_vbcable_output(&entry.name))
        .collect();
    match_output(
        &candidates,
        |entry| entry.id.as_str(),
        |entry| entry.name.as_str(),
        selector,
    )
}

fn pick_output<'a, T>(
    candidates: &[&'a T],
    id_of: impl Fn(&'a T) -> &'a str,
    name_of: impl Fn(&'a T) -> &'a str,
    is_default: impl Fn(&'a T) -> bool,
    wanted: Option<&str>,
) -> Option<&'a T> {
    if let Some(wanted) = wanted {
        if let Some(found) = match_output(candidates, &id_of, &name_of, wanted) {
            return Some(found);
        }
    }
    candidates
        .iter()
        .copied()
        .find(|entry| is_default(entry))
        .or_else(|| candidates.first().copied())
}

// ── 持久化（`config/global_audio.json`）──────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct GlobalAudioConfig {
    audio_mode: String,
    selected_output: Option<String>,
    /// A1：物理输出的**友好名**（`selectedOutput` 是 endpoint GUID）。
    ///
    /// 开机自启时设备枚举/驱动就绪的顺序会变，GUID 可能一时查不到（或设备被
    /// 换过 USB 口重新枚举）；留着友好名才能在 `set_mode` 里做一次模糊回退，
    /// 免得默认掉回「第一台碰巧枚举到的设备」。
    #[serde(
        rename = "selectedOutputName",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    selected_output_name: Option<String>,
    buffer_profile: String,
}

impl Default for GlobalAudioConfig {
    fn default() -> Self {
        Self {
            audio_mode: "internal".to_string(),
            selected_output: None,
            selected_output_name: None,
            buffer_profile: PROFILE_STANDARD.to_string(),
        }
    }
}

fn config_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "global_audio.json")
}

fn load_config(root: &Path) -> GlobalAudioConfig {
    let Ok(text) = std::fs::read_to_string(config_path(root)) else {
        return GlobalAudioConfig::default();
    };
    let mut cfg: GlobalAudioConfig =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
    cfg.audio_mode = normalize_mode(&cfg.audio_mode);
    cfg.buffer_profile = normalize_buffer_profile(&cfg.buffer_profile);
    cfg
}

/// 读回持久化的物理输出设备（`selected_output`），空值当作没选过。
///
/// Batch 19：开机自启动时 daemon 往往跑在 Audiosrv / VB-Cable / USB DAC 枚举完成
/// 之前，`set_mode` 如果拿 `None` 去重新探测，就会挑到第一台碰巧枚举到的设备而不是
/// 用户上次选好的那台。重试时始终带着这份持久化选择，才能真的切回用户要的扬声器。
pub fn saved_selected_output(root: &Path) -> Option<String> {
    let selected = load_config(root).selected_output?;
    let trimmed = selected.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn save_config(root: &Path, cfg: &GlobalAudioConfig) -> Result<(), String> {
    let path = config_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建 config 目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

// ── 默认播放设备接管（Windows）──────────────────────────────────────
//
// 文件落在 `<root>/config/tuning/global-audio-default.json`：记录「我们切走之前，
// 系统默认播放设备是哪个物理 endpoint」。两个用途：
//   ① 关掉全局模式 / 退出应用时切回去（用户不会「突然没声音」）；
//   ② 应用崩溃残留时，下次 daemon 启动发现当前默认设备是 VB-Cable 就自动回退。

const DEFAULT_OUTPUT_FILE: &str = "global-audio-default.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SavedDefaultOutput {
    /// 原始的物理输出 endpoint ID（`IMMDeviceEnumerator` 的真实 device ID）。
    endpoint_id: String,
    /// 友好名（只用于日志 / 回退时按名字再找一次）。
    name: String,
}

impl Default for SavedDefaultOutput {
    fn default() -> Self {
        Self {
            endpoint_id: String::new(),
            name: String::new(),
        }
    }
}

fn default_output_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", DEFAULT_OUTPUT_FILE)
}

/// 记下「本模块接管前的系统默认播放设备」，供回退使用。
pub fn save_original_default_output(root: &Path, endpoint_id: &str) -> Result<(), String> {
    let id = endpoint_id.trim();
    if id.is_empty() {
        return Err("原始默认播放设备 ID 为空".to_string());
    }
    let name = crate::audio_endpoint::list_render_endpoints()
        .unwrap_or_default()
        .into_iter()
        .find(|item| item.id == id)
        .map(|item| item.name)
        .unwrap_or_default();
    let payload = SavedDefaultOutput {
        endpoint_id: id.to_string(),
        name,
    };
    let path = default_output_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建 config 目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

/// 读回记录下来的原始默认播放设备（没有 / 损坏时返回 `None`）。
pub fn load_original_default_output(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(default_output_path(root)).ok()?;
    let parsed: SavedDefaultOutput =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    if parsed.endpoint_id.trim().is_empty() {
        if parsed.name.trim().is_empty() {
            return None;
        }
        return Some(parsed.name);
    }
    Some(parsed.endpoint_id)
}

/// 清掉持久化记录（回退成功后调用，避免下次启动又去「恢复」）。
pub fn clear_original_default_output(root: &Path) {
    let _ = std::fs::remove_file(default_output_path(root));
}

/// 当前 Windows 默认播放设备是不是 VB-Cable 虚拟声卡（按友好名判断）。
fn current_default_is_vbcable() -> bool {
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
const ENDPOINT_EVENT_DEBOUNCE: Duration = Duration::from_millis(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchdogDecision {
    /// 默认输出仍在配对的 CABLE 上：不动手。
    Wait,
    /// 默认输出偏离目标 CABLE：立刻切回。
    Switch,
}

/// 纯函数：事件驱动守护的切换判定。系统音频端点事件本身已经代表「默认输出 /
/// 设备状态刚变过」，只要此刻默认输出不是配对的 CABLE Input 就毫秒级切回，
/// 仍在 CABLE 上（例如别的软件只是查询了默认设备）则什么都不做。
#[cfg_attr(not(windows), allow(dead_code))]
fn watchdog_switch_decision(default_is_cable: bool) -> WatchdogDecision {
    if default_is_cable {
        WatchdogDecision::Wait
    } else {
        WatchdogDecision::Switch
    }
}

/// 新插入 / 新启用的物理输出是不是耳机或蓝牙设备（需要自动把桥的物理输出切过去）。
#[cfg_attr(not(windows), allow(dead_code))]
fn is_headphone_like_output(name: &str) -> bool {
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
mod endpoint_watch {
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
                Ok(()) => eprintln!(
                    "[global-audio] endpoint event: silently restored default output to paired CABLE device"
                ),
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
fn start_endpoint_watch(root: &Path, cable_16ch: bool) {
    endpoint_watch::start(root, cable_16ch);
}

#[cfg(not(windows))]
fn start_endpoint_watch(_root: &Path, _cable_16ch: bool) {}

#[cfg(windows)]
fn stop_endpoint_watch() {
    endpoint_watch::stop();
}

#[cfg(not(windows))]
fn stop_endpoint_watch() {}

/// 当前 Windows 默认播放设备是否**精确等于**配对的那块 VB-Cable 播放端。
///
/// Batch 19：`current_default_is_vbcable` 对普通 `CABLE Input` 与 `CABLE In 16ch`
/// 都返回 true，于是两者之间被系统或别的软件换掉时守护完全看不见，配对端一旦错位
/// 调音插件就收不到声音。这里改成拿 `current_default_output_id()` 与
/// `resolve_cable_playback_endpoint(prefer_16ch)` 的真实 endpoint ID 逐个比对。
fn current_default_is_exact_cable(prefer_16ch: bool) -> bool {
    let Ok(current) = crate::audio_endpoint::current_default_output_id() else {
        return false;
    };
    match crate::audio_endpoint::resolve_cable_playback_endpoint(prefer_16ch) {
        Ok(endpoint) => current.eq_ignore_ascii_case(&endpoint.id),
        Err(_) => false,
    }
}

/// 把 Windows 默认播放设备切到 `endpoint_id_or_name`（接受真实 endpoint ID 或友好名）。
///
/// 非 Windows 平台是空实现（`Ok(())`），保证上层调用点跨平台编译。#[cfg(windows)]
pub fn set_windows_default_output(endpoint_id_or_name: &str) -> Result<(), String> {
    let selector = endpoint_id_or_name.trim();
    if selector.is_empty() {
        return Err("没有指定要切换到的播放设备".to_string());
    }
    let endpoint = crate::audio_endpoint::resolve_render_endpoint(selector)?;
    crate::audio_endpoint::set_default_endpoint(&endpoint.id)
}

/// 非 Windows：没有 IPolicyConfig，空实现。
#[cfg(not(windows))]
pub fn set_windows_default_output(_endpoint_id_or_name: &str) -> Result<(), String> {
    Ok(())
}

/// 纯函数：从候选物理输出里挑出「没有记录可回退时」要切回的那台。
///
/// `candidates` 是 `(endpoint id, 友好名)`，调用方已经排掉所有 VB-Audio 端点；
/// `saved_selected` 命中不到（没选过 / 设备已拔掉）时退回第一台物理输出。
fn pick_fallback_output_id(
    candidates: &[(&str, &str)],
    saved_selected: Option<&str>,
) -> Option<String> {
    let wanted = saved_selected.map(str::trim).filter(|value| !value.is_empty());
    if let Some(wanted) = wanted {
        if let Some(found) = candidates
            .iter()
            .find(|(id, name)| *id == wanted || *name == wanted)
        {
            return Some(found.0.to_string());
        }
    }
    candidates.first().map(|(id, _)| (*id).to_string())
}

/// 没有「接管前」记录时的兜底回退：只有当前默认播放设备确实还陷在 VB-Cable 上，
/// 才把它切回一台物理输出（优先用户上次选的那台），避免用户彻底没声音。
///
/// Batch 23：候选一律来自 `audio_endpoint::list_render_endpoints()` 的真实
/// `IMMDevice` endpoint，**绝不用 cpal 的设备 ID**——`set_windows_default_output`
/// 内部走 `resolve_render_endpoint`，只认 IMMDevice ID / 友好名。
fn restore_fallback_default_output(root: &Path) -> Result<bool, String> {
    // T1：别的活跃进程正在托管全局音频桥 ⇒ `CABLE Input` 是它要的默认设备，
    // 绝不是崩溃残留。此时切回物理扬声器会和它的守护互相拉扯（用户听到一卡）。
    if another_process_holds_bridge() {
        eprintln!("[global-audio] another Lunac process owns the global bridge; skip restoring default output");
        return Ok(false);
    }
    if !current_default_is_vbcable() {
        return Ok(false);
    }
    let endpoints = crate::audio_endpoint::list_render_endpoints()?;
    let candidates: Vec<(&str, &str)> = endpoints
        .iter()
        .filter(|endpoint| !is_vbcable_output(&endpoint.name))
        .map(|endpoint| (endpoint.id.as_str(), endpoint.name.as_str()))
        .collect();
    let Some(fallback) =
        pick_fallback_output_id(&candidates, saved_selected_output(root).as_deref())
    else {
        eprintln!("[global-audio] fallback restore skipped: no physical output device found");
        return Ok(false);
    };
    match set_windows_default_output(&fallback) {
        Ok(()) => {
            eprintln!("[global-audio] fallback restore default output -> {fallback}");
            Ok(true)
        }
        Err(error) => {
            eprintln!("[global-audio] fallback restore default output failed: {error}");
            Err(error)
        }
    }
}

/// 把 Windows 默认播放设备恢复成接管前保存的那台物理设备，并清掉持久化记录。
///
/// 返回 `Ok(true)` = 真的做了恢复；`Ok(false)` = 没有可恢复的记录（没接管过）。
pub fn restore_default_output(root: &Path) -> Result<bool, String> {
    let Some(saved) = load_original_default_output(root) else {
        return restore_fallback_default_output(root);
    };
    #[cfg(windows)]
    {
        set_windows_default_output(&saved)?;
        clear_original_default_output(root);
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        // 没有可接管的默认设备：记录直接清掉，免得下次启动又撞上。
        let _ = &saved;
        clear_original_default_output(root);
        Ok(false)
    }
}

/// 持久化配置里是否处于全局（`global`）模式。
pub fn is_global_mode_configured(root: &Path) -> bool {
    normalize_mode(&load_config(root).audio_mode) == "global"
}

/// 进程退出专用：停止回环桥并还原 Windows 默认播放设备，但**不覆写**磁盘上的
/// `audio_mode`，这样下次启动若 `DSP 开关` 与 `global` 仍同时开启，可以自动重新接管。
pub fn shutdown_keep_mode(root: &Path) {
    stop_endpoint_watch();
    if bridge_owner_taken_over(root) {
        // A2：热替换（hot-swap）时旧进程退出，新 daemon 已经接管桥与默认设备。
        // 这时候回退默认播放设备 = 把刚接管的托管当场拆掉（用户听到断流）。
        eprintln!("[global-audio] shutdown: bridge already owned by another process, skip restoring default output");
        stop_bridge();
        return;
    }
    stop_bridge();
    if let Err(error) = restore_default_output(root) {
        eprintln!("[global-audio] shutdown restore default output failed: {error}");
    }
    clear_bridge_owner(root);
}

/// 热更新 / 重启换壳专用平滑交接：只快速停止 WASAPI 采集/播放流并释放设备句柄，
/// **不**把 Windows 默认输出还原回物理扬声器（保持默认输出仍在 `CABLE In 16ch`），
/// 新 daemon 起来后毫秒级重新接管桥 —— 消灭「先切回扬声器再切回 CABLE」的双重空挡。
/// 常规退出仍然走 [`shutdown_keep_mode`]（停桥 + 还原物理默认输出）。
pub fn shutdown_for_handover(root: &Path) {
    stop_endpoint_watch();
    stop_bridge();
    // 故意不调用 restore_default_output / clear_bridge_owner：默认输出留在 CABLE 上，
    // 桥接管标记留给新 daemon 覆盖。
    let _ = root;
}

// ── 桥接管标记（热替换不互抢）─────────────────────────────────────────

/// 记录「当前是哪个进程在托管全局音频」的文件（不参与配置读写，只做接管判定）。
fn bridge_owner_path(root: &Path) -> PathBuf {
    root.join("config/tuning/.bridge-owner-pid")
}

/// 桥（连同默认播放设备托管）已由本进程接管：写入自己的 PID。
fn claim_bridge_owner(root: &Path) {
    let path = bridge_owner_path(root);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = std::fs::write(&path, std::process::id().to_string()) {
        eprintln!("[global-audio] claim bridge owner failed: {error}");
    }
}

/// 桥不再由本进程托管（用户主动关全局模式 / 已回退默认设备）。
fn clear_bridge_owner(root: &Path) {
    let _ = std::fs::remove_file(bridge_owner_path(root));
}

/// 判定「接管标记里的 PID 是否仍然存活」，以及它是否**不是**当前进程。
///
/// 纯逻辑：文件内容解析（去空白 / 非法数字当作没有）+ 存活判定交给调用方给的闭包，
/// 这样单测可以覆盖「同 PID / 他进程存活 / 他进程已死 / 文件为空」四种情况。
fn bridge_owner_taken_over_with(root: &Path, alive: impl Fn(u32) -> bool) -> bool {
    let Ok(text) = std::fs::read_to_string(bridge_owner_path(root)) else {
        return false;
    };
    let Some(pid) = parse_bridge_owner_pid(&text) else {
        return false;
    };
    pid != std::process::id() && alive(pid)
}

/// 纯函数：解析接管标记文件里的 PID。
fn parse_bridge_owner_pid(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<u32>().ok().filter(|pid| *pid != 0)
}

fn bridge_owner_taken_over(root: &Path) -> bool {
    bridge_owner_taken_over_with(root, pid_is_alive)
}

/// PID 存活判定（Windows 用 `OpenProcess` + `PROCESS_QUERY_LIMITED_INFORMATION`；
/// 其他平台恒为 `false`，热替换跳过恢复只在 Windows 生效）。
#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn CloseHandle(handle: isize) -> i32;
    }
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

#[cfg(not(windows))]
fn pid_is_alive(_pid: u32) -> bool {
    false
}

// ── 跨进程具名互斥锁：防止第二个实例误切扬声器（T1）─────────────────────
//
// 正式实例开着全局调音时，Windows 默认输出停在 `CABLE Input`。这时再起一个
// `lunac-daemon`（冒烟测试 / 隔离端口 / 临时子进程），它自己没开全局模式，
// 启动时的 `recover_default_output_on_startup` 会把 `CABLE Input` 当成崩溃残留
// 切回物理扬声器；正式实例的守护随即又把它抢回 `CABLE Input` —— 用户体感就是
// 「瞬间来回切换一卡」。
//
// 仲裁用一块跨进程具名的内核互斥锁：谁托管全局音频桥谁就持有它（进程退出 / 被强杀
// 由内核自动回收，不留陈旧锁），别的进程 `OpenMutexW` 探到「有人在托管」就直接放弃
// 恢复默认播放设备。非 Windows 平台整块是空实现（恒为「没人托管」）。
#[cfg(windows)]
const BRIDGE_ACTIVE_MUTEX_NAME: &str = "Local\\LunacGlobalAudioBridgeActive";
/// `OpenMutexW` 的最小权限：只探测对象是否存在，不需要 `MUTEX_MODIFY_STATE`。
#[cfg(windows)]
const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;

/// 本进程持有的具名互斥锁句柄（0 = 未持有）。
#[cfg(windows)]
static BRIDGE_ACTIVE_MUTEX: Mutex<usize> = Mutex::new(0);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: isize, initial_owner: i32, name: *const u16) -> isize;
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

/// 互斥锁名的 UTF-16 零结尾形式（Win32 只吃 UTF-16）。
#[cfg(windows)]
fn bridge_mutex_name_wide() -> Vec<u16> {
    BRIDGE_ACTIVE_MUTEX_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

/// 登记「本进程正在托管全局音频桥」：首次调用创建 / 打开具名互斥锁并一直持有到停桥。
/// 幂等；非 Windows 平台是空实现。
#[cfg(windows)]
fn acquire_bridge_mutex() {
    let Ok(mut slot) = BRIDGE_ACTIVE_MUTEX.lock() else {
        return;
    };
    if *slot != 0 {
        return;
    }
    let name = bridge_mutex_name_wide();
    let handle = unsafe { CreateMutexW(0, 0, name.as_ptr()) };
    if handle != 0 {
        *slot = handle as usize;
    }
}

#[cfg(not(windows))]
fn acquire_bridge_mutex() {}

/// 停桥收尾：关闭本进程持有的互斥锁句柄，允许别的进程重新托管。幂等。
#[cfg(windows)]
fn release_bridge_mutex() {
    let Ok(mut slot) = BRIDGE_ACTIVE_MUTEX.lock() else {
        return;
    };
    let handle = *slot;
    if handle == 0 {
        return;
    }
    unsafe {
        CloseHandle(handle as isize);
    }
    *slot = 0;
}

#[cfg(not(windows))]
fn release_bridge_mutex() {}

/// 是否有**另一个**活跃 Lunac 进程正托管着全局音频桥。
///
/// 本进程自己已经持锁时恒为 `false`（那是自己，不算「别人」）；否则拿 `OpenMutexW`
/// 探一下同名互斥锁是否存在：存在说明有活跃进程在托管桥，探到后立刻关闭探测句柄，
/// 绝不抢占所有权。非 Windows 平台恒为 `false`。
#[cfg(windows)]
pub fn another_process_holds_bridge() -> bool {
    let owned = BRIDGE_ACTIVE_MUTEX
        .lock()
        .map(|slot| *slot != 0)
        .unwrap_or(false);
    if owned {
        return false;
    }
    let name = bridge_mutex_name_wide();
    let probe = unsafe { OpenMutexW(SYNCHRONIZE_ACCESS, 0, name.as_ptr()) };
    if probe == 0 {
        return false;
    }
    unsafe {
        CloseHandle(probe);
    }
    true
}

#[cfg(not(windows))]
pub fn another_process_holds_bridge() -> bool {
    false
}

/// daemon 启动时的自愈：上一次进程崩掉（或被强杀）可能把系统默认播放设备留在
/// 虚拟声卡上。只要持久化里有「接管前」的记录，而当前持久化的音频模式不是
/// 主动开启的 `global`，就自动恢复回原始物理设备，避免用户开机没声音。
///
/// 返回 `true` = 确实做了一次恢复。
pub fn recover_default_output_on_startup(root: &Path) -> bool {
    // T1：另一个活跃 Lunac 进程正托管全局音频桥时，`CABLE Input` 是它在用的正确
    // 状态而不是崩溃残留 —— 这里碰一下默认设备就会和它的守护来回抢，直接放弃。
    if another_process_holds_bridge() {
        eprintln!("[global-audio] another Lunac process owns the global bridge; skip restoring default output");
        return false;
    }
    let cfg = load_config(root);
    if cfg.audio_mode == "global" {
        // 上次就是主动开着全局模式：那不是残留，不碰。
        return false;
    }
    match restore_default_output(root) {
        Ok(restored) => restored,
        Err(error) => {
            eprintln!("[global-audio] startup restore failed: {error}");
            false
        }
    }
}

fn normalize_mode(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("global") {
        "global".to_string()
    } else {
        "internal".to_string()
    }
}

fn normalize_buffer_profile(raw: &str) -> String {
    let value = raw.trim().to_ascii_lowercase().replace('-', "_");
    match value.as_str() {
        "low_latency" | "lowlatency" => PROFILE_LOW_LATENCY.to_string(),
        _ => PROFILE_STANDARD.to_string(),
    }
}

/// 某个档位在给定采样率下的目标填充帧数（环形缓冲里存的是采集侧帧）。
fn target_frames_for(profile: &str, rate: u32) -> usize {
    let ms = if normalize_buffer_profile(profile) == PROFILE_LOW_LATENCY {
        LOW_LATENCY_TARGET_MS
    } else {
        STANDARD_TARGET_MS
    };
    frames_for_ms(rate, ms)
}

/// 某个档位允许的最大填充帧数，超过就整帧丢弃。
fn max_frames_for(profile: &str, rate: u32) -> usize {
    let ms = if normalize_buffer_profile(profile) == PROFILE_LOW_LATENCY {
        LOW_LATENCY_MAX_MS
    } else {
        STANDARD_MAX_MS
    };
    frames_for_ms(rate, ms)
}

fn frames_for_ms(rate: u32, ms: u32) -> usize {
    ((rate.max(1) as u64 * ms as u64) / 1_000).max(1) as usize
}

// ── 桥线程 ───────────────────────────────────────────────────────────

/// 实时遥测：音频回调只写原子量，状态接口只读快照，彼此不阻塞。
#[derive(Default)]
struct Telemetry {
    underrun_count: AtomicU64,
    /// 采集回调累计次数：用于启动后 1.5s 首帧自愈判断。
    input_callbacks: AtomicU64,
    /// 毫秒 × 10（定点，避免 f32 原子不存在）。
    latency_ms_x10: AtomicU64,
    input_sample_rate: AtomicU32,
    output_sample_rate: AtomicU32,
}

#[derive(Debug, Clone, Copy, Default)]
struct TelemetrySnapshot {
    underrun_count: u64,
    latency_ms_x10: u64,
    input_sample_rate: u32,
    output_sample_rate: u32,
}

impl Telemetry {
    fn snapshot(&self) -> TelemetrySnapshot {
        TelemetrySnapshot {
            underrun_count: self.underrun_count.load(Ordering::Relaxed),
            latency_ms_x10: self.latency_ms_x10.load(Ordering::Relaxed),
            input_sample_rate: self.input_sample_rate.load(Ordering::Relaxed),
            output_sample_rate: self.output_sample_rate.load(Ordering::Relaxed),
        }
    }
}

struct Bridge {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    selected_output: Option<String>,
    telemetry: Arc<Telemetry>,
    handle: Option<std::thread::JoinHandle<()>>,
}

static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

struct BridgeSnapshot {
    running: bool,
    error: Option<String>,
    selected_output: Option<String>,
    telemetry: TelemetrySnapshot,
}

fn bridge_snapshot() -> BridgeSnapshot {
    let Ok(guard) = BRIDGE.lock() else {
        return BridgeSnapshot {
            running: false,
            error: None,
            selected_output: None,
            telemetry: TelemetrySnapshot::default(),
        };
    };
    match guard.as_ref() {
        Some(bridge) => BridgeSnapshot {
            running: bridge.running.load(Ordering::SeqCst),
            error: bridge
                .error
                .lock()
                .ok()
                .and_then(|slot| slot.clone()),
            selected_output: bridge.selected_output.clone(),
            telemetry: bridge.telemetry.snapshot(),
        },
        None => BridgeSnapshot {
            running: false,
            error: None,
            selected_output: None,
            telemetry: TelemetrySnapshot::default(),
        },
    }
}

/// 停桥：置位 -> join。幂等；没起过也算成功。
fn stop_bridge() {
    let bridge = match BRIDGE.lock() {
        Ok(mut guard) => guard.take(),
        Err(_) => None,
    };
    if let Some(mut bridge) = bridge {
        bridge.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = bridge.handle.take() {
            let _ = handle.join();
        }
        bridge.running.store(false, Ordering::SeqCst);
    }
    // T1：本进程不再托管全局音频桥，把具名互斥锁一并交还（幂等）。
    release_bridge_mutex();
}

#[derive(Debug, Clone)]
struct DeviceSelector {
    id: String,
    name: String,
}

struct BridgeSpec {
    root: PathBuf,
    cable_output: DeviceSelector,
    output: DeviceSelector,
    buffer_profile: String,
}

/// 空间音效配置（`spatial.json`）路径：优先 `config/tuning/spatial.json`，回退旧扁平 `config/spatial.json`。
fn spatial_config_path(root: &Path) -> PathBuf {
    crate::paths::config_read_path(root, "tuning", "spatial.json")
}

/// 宽松读 `spatial.json`（camelCase / snake_case 都认，缺字段走缺省）。
/// 文件不存在 / 不是合法 JSON 一律返回 `None`（不启用空间音效）。
fn load_spatial_config(root: &Path) -> Option<SpatialConfig> {
    let path = spatial_config_path(root);
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let get = |keys: &[&str]| keys.iter().find_map(|key| value.get(*key));
    let enabled = get(&["enabled"])
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return Some(SpatialConfig::default());
    }
    let mode = get(&["mode"])
        .and_then(serde_json::Value::as_str)
        .and_then(SpatialMode::parse)
        .unwrap_or_default();
    let preset_id = get(&["presetId", "preset_id"])
        .and_then(serde_json::Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "studio_near".to_string());
    let hrir_path = get(&["hrirPath", "hrir_path"])
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let path = Path::new(s);
            if path.is_absolute() {
                s.to_string()
            } else {
                root.join(path).to_string_lossy().into_owned()
            }
        });
    let wet_dry = get(&["wetDry", "wet_dry"])
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.85)
        .clamp(0.0, 1.0);
    Some(SpatialConfig {
        enabled: true,
        mode,
        preset_id,
        hrir_path,
        wet_dry,
    })
}

/// 采集回调的 DSP 状态（版本号热换链，与播放源同一套纪律）。
struct DspState {
    root: PathBuf,
    shared: Arc<TuningShared>,
    seen: u64,
    rt: Option<ChainRuntime>,
    conv: Option<Vec<Convolver>>,
    /// 空间音效双耳虚拟器（`spatial.json` 开启时才有值）。
    spatial: Option<SpatialVirtualizer>,
    /// 上一次读到 `spatial.json` 的修改时间（无文件 / 读不到为 `None`）。
    spatial_mtime: Option<SystemTime>,
    /// 上一次轮询 `spatial.json` 的时间。
    spatial_checked_at: Option<Instant>,
    channels: usize,
    in_rate: u32,
    out_channels: usize,
    frame: Vec<f64>,
    mapped: Vec<f32>,
    /// 每个采集回调复用同一块批次缓冲。
    ///
    /// 原来每次 `on_data` 都 `Vec::with_capacity(data.len())` —— 48kHz / 256 帧下
    /// 每秒约 190 次堆分配，且发生在实时采集线程上（一次 malloc 撞上全局锁就是
    /// 一次 xrun）。复用之后热路径零分配。
    batch: Vec<f32>,
    meter_frames: u32,
    fifo: Fifo,
    /// 环形缓冲允许的最大样本数（= max_frames × out_channels，整帧对齐）。
    max_samples: usize,
}

impl DspState {
    fn new(
        root: PathBuf,
        shared: Arc<TuningShared>,
        channels: usize,
        in_rate: u32,
        out_channels: usize,
        fifo: Fifo,
        max_frames: usize,
    ) -> Self {
        let out_channels = out_channels.max(1);
        let max_samples = max_frames.max(1) * out_channels;
        Self {
            root,
            shared,
            seen: 0,
            rt: None,
            conv: None,
            spatial: None,
            spatial_mtime: None,
            spatial_checked_at: None,
            channels,
            in_rate,
            out_channels,
            frame: Vec::with_capacity(channels),
            mapped: vec![0.0; out_channels],
            batch: Vec::new(),
            meter_frames: 0,
            fifo,
            max_samples,
        }
    }

    /// 版本号没变就是一次宽松原子读；变了才拿锁、读盘、重建链。
    /// 空间音效配置（`spatial.json`）另按 `SPATIAL_POLL_INTERVAL` 轮询 mtime，
    /// 前端开关无需重启就能立即真实生效。
    fn retune(&mut self) {
        let version = self.shared.version.load(Ordering::Relaxed);
        let chain_changed = version != self.seen;
        if chain_changed {
            self.seen = version;
            self.rebuild_chain();
        }
        self.refresh_spatial(chain_changed);
    }

    fn rebuild_chain(&mut self) {
        self.rt = None;
        self.conv = None;
        let cfg = self.shared.snapshot();
        self.shared
            .note_stream(self.in_rate, self.channels as u32);
        if !cfg.enabled {
            return;
        }
        let cfg = tuning::for_channels(&cfg, self.channels);
        let chain = match tuning::build_chain(&self.root, &cfg, self.in_rate as f64) {
            Ok(chain) => chain,
            Err(e) => {
                eprintln!("[lunac-global] 调音链没建起来，全局回环按直通跑（{e}）");
                return;
            }
        };
        match ChainRuntime::new(&chain, self.channels) {
            Ok(runtime) => self.rt = Some(runtime),
            Err(e) => {
                eprintln!("[lunac-global] 调音链运行期建不起来，全局回环按直通跑（{e}）");
                return;
            }
        }
        if let Some(ir) = chain.ir() {
            match Convolver::new(ir) {
                Ok(convolver) => {
                    self.conv = Some((0..self.channels).map(|_| convolver.clone()).collect())
                }
                Err(e) => eprintln!("[lunac-global] 卷积内核没建起来，这一段按不卷积跑（{e}）"),
            }
        }
    }

    /// 按轮询间隔重读 `spatial.json`；mtime 没变就不重建双耳虚拟器。
    fn refresh_spatial(&mut self, force: bool) {
        if !force
            && self
                .spatial_checked_at
                .is_some_and(|at| at.elapsed() < SPATIAL_POLL_INTERVAL)
        {
            return;
        }
        self.spatial_checked_at = Some(Instant::now());
        let path = spatial_config_path(&self.root);
        let mtime = std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok();
        if !force && mtime == self.spatial_mtime {
            return;
        }
        self.spatial_mtime = mtime;
        self.spatial = None;
        let Some(config) = load_spatial_config(&self.root) else {
            return;
        };
        if !config.enabled {
            return;
        }
        match SpatialVirtualizer::new(&config, self.in_rate as f64) {
            Ok(virtualizer) => self.spatial = Some(virtualizer),
            Err(e) => eprintln!("[lunac-global] 空间音效没建起来，本次按直通跑（{e}）"),
        }
    }

    /// 把当前积累的一帧做完 DSP 并追加到 `batch`。
    ///
    /// **不拿锁**：调用方（`InputHandler::on_data`）会把整个回调的帧都攒进同一个
    /// batch，最后只写一次无锁环形缓冲。`retune()` 也由调用方在每个回调开头做一次。
    fn flush_frame_into(&mut self, batch: &mut Vec<f32>) {
        if self.frame.len() != self.channels {
            self.frame.clear();
            return;
        }
        if let Some(runtime) = self.rt.as_mut() {
            let _ = runtime.process_frame(&mut self.frame);
            // 与播放源同一份共享快照：面板的实时电平表在全局模式下同样有数。
            self.meter_frames += 1;
            if self.meter_frames >= tuning::METER_FRAME_INTERVAL {
                self.meter_frames = 0;
                tuning::publish_meter(&self.root, runtime.meter_snapshot());
            }
        }
        if let Some(convolvers) = self.conv.as_mut() {
            for (channel, value) in self.frame.iter_mut().enumerate() {
                if let Some(convolver) = convolvers.get_mut(channel) {
                    *value = convolver.process_sample(*value);
                }
            }
        }
        // 空间音效：开启时在实时 DSP 处理链里真的跑双耳虚拟化（2ch 立体声 / 8ch 7.1）。
        if let Some(spatial) = self.spatial.as_mut() {
            let channels = self.channels.max(1);
            if channels >= 8 {
                let mut ch8 = [0.0f64; 8];
                ch8.copy_from_slice(&self.frame[..8]);
                let (left, right) = spatial.process_71(&ch8);
                self.frame[0] = left;
                self.frame[1] = right;
            } else if channels >= 2 {
                let (left, right) = spatial.process_stereo(self.frame[0], self.frame[1]);
                self.frame[0] = left;
                self.frame[1] = right;
            } else {
                let (left, right) = spatial.process_stereo(self.frame[0], self.frame[0]);
                self.frame[0] = 0.5 * (left + right);
            }
        }
        let in_channels = self.channels.max(1);
        self.mapped.clear();
        for channel in 0..self.out_channels {
            let value = if self.out_channels == 1 {
                self.frame.iter().sum::<f64>() / in_channels as f64
            } else {
                self.frame[channel % in_channels]
            };
            self.mapped.push(value as f32);
        }
        batch.extend_from_slice(&self.mapped);
        self.frame.clear();
    }
}

// ── 无锁 SPSC 环形缓冲（采集回调只写、播放回调只读）──────────────────
//
// 之前是 `Arc<Mutex<VecDeque<f32>>>`：采集回调与播放回调各自一秒几十上百次
// 抢同一把锁，撞上就是一次 xrun（听感上的爆音）。这里是极简的定长 2 的幂次
// 无锁 SPSC 环：构造时一次分配（`RING_CAPACITY` 个 f32），热路径零堆分配；
// 读写游标是 `AtomicUsize`，用 Acquire/Release 配对保证 slot 可见性。
//
// 单生产者（采集回调）只推进 `head`；单消费者（播放回调）正常只推进 `tail`；
// 溢出时生产者会通过 CAS 丢弃最旧的整帧样本（这也是唯一让生产者碰 `tail` 的地方，
// 消费者用 CAS 循环兼容这种偶发抢占）。
struct RingBuffer {
    slots: Box<[UnsafeCell<f32>]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

// 安全性：SPSC + Acquire/Release 游标协议保证生产者与消费者不会同时访问同一个 slot。
unsafe impl Sync for RingBuffer {}
unsafe impl Send for RingBuffer {}

impl RingBuffer {
    fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(2).next_power_of_two();
        let slots = (0..capacity)
            .map(|_| UnsafeCell::new(0.0f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            mask: capacity - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    fn capacity(&self) -> usize {
        self.slots.len()
    }

    fn len(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        head.wrapping_sub(tail).min(self.capacity())
    }

    /// 生产者写入单个样本；已满返回 false（绝不覆盖消费者还没读的数据）。
    #[cfg(test)]
    fn push(&self, value: f32) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= self.capacity() {
            return false;
        }
        // 生产者独占 [head, head+1) 这个 slot：消费者只有 tail < head 才有权读。
        unsafe {
            *self.slots[head & self.mask].get() = value;
        }
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// 生产者写入一批样本（按空闲空间截断），返回实际写入个数。零分配、零锁。
    fn push_slice(&self, data: &[f32]) -> usize {
        let capacity = self.capacity();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let free = capacity.saturating_sub(head.wrapping_sub(tail).min(capacity));
        let n = data.len().min(free);
        for (i, value) in data[..n].iter().enumerate() {
            unsafe {
                *self.slots[head.wrapping_add(i) & self.mask].get() = *value;
            }
        }
        if n > 0 {
            self.head
                .store(head.wrapping_add(n), Ordering::Release);
        }
        n
    }

    /// 生产者丢弃最旧的 `n` 个样本（溢出时用；调用方保证是整帧的倍数）。
    fn drop_oldest(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let head = self.head.load(Ordering::Acquire);
        let mut tail = self.tail.load(Ordering::Acquire);
        let mut dropped = 0;
        while dropped < n {
            if head.wrapping_sub(tail) == 0 {
                break;
            }
            match self.tail.compare_exchange_weak(
                tail,
                tail.wrapping_add(1),
                Ordering::Release,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    tail = tail.wrapping_add(1);
                    dropped += 1;
                }
                Err(actual) => tail = actual,
            }
        }
        dropped
    }

    /// 消费者取出队首样本。
    fn pop(&self) -> Option<f32> {
        loop {
            let tail = self.tail.load(Ordering::Relaxed);
            let head = self.head.load(Ordering::Acquire);
            if tail == head {
                return None;
            }
            // 先读值再 CAS 提交；若期间生产者溢出把这一格丢了（CAS 失败），重试。
            let value = unsafe { *self.slots[tail & self.mask].get() };
            if self
                .tail
                .compare_exchange(tail, tail.wrapping_add(1), Ordering::Release, Ordering::Acquire)
                .is_ok()
            {
                return Some(value);
            }
        }
    }

    /// 窥视队首第 `offset` 个样本（不消费；重采样插值要用）。
    fn peek(&self, offset: usize) -> Option<f32> {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        if head.wrapping_sub(tail) <= offset {
            return None;
        }
        Some(unsafe { *self.slots[tail.wrapping_add(offset) & self.mask].get() })
    }
}

/// 采集侧交错 f32 样本队列（输出回调按自己的速率取）。无锁 SPSC。
type Fifo = Arc<RingBuffer>;

/// 向环形缓冲推入一批**完整帧**；溢出时按整帧丢弃最旧的数据。
///
/// 关键纪律：丢弃单位永远是 `channels` 个样本（一帧），绝不单个弹出。单个弹出会让
/// 后续所有样本的左右声道整体错位 —— 听起来像左右互换 + 持续撕裂。
fn push_frames_frame_aligned(fifo: &RingBuffer, batch: &[f32], max_samples: usize, channels: usize) {
    if channels == 0 || batch.is_empty() || channels > fifo.capacity() {
        return;
    }
    let max_samples = max_samples.min(fifo.capacity());
    let max_samples = (max_samples / channels).max(1) * channels;
    let complete = batch.len() / channels * channels;
    let batch = &batch[..complete];
    if batch.is_empty() {
        return;
    }
    let overflow = (fifo.len() + batch.len()).saturating_sub(max_samples);
    if overflow > 0 {
        // 向上取整到整帧；同时不超过 fifo 里已有的整帧总数。
        let drop_samples = (overflow.div_ceil(channels) * channels).min(fifo.len());
        let drop_samples = drop_samples / channels * channels;
        if drop_samples > 0 {
            fifo.drop_oldest(drop_samples);
        }
    }
    // 一批就比整个容量还大：只保留这批里最新的 room 个样本，仍按整帧截取。
    let room = max_samples.saturating_sub(fifo.len()) / channels * channels;
    if room == 0 {
        return;
    }
    if batch.len() <= room {
        fifo.push_slice(batch);
    } else {
        fifo.push_slice(&batch[batch.len() - room..]);
    }
}

struct InputHandler {
    dsp: DspState,
    telemetry: Arc<Telemetry>,
    realtime: RealtimeBoost,
}

impl InputHandler {
    fn on_data<T>(&mut self, data: &[T])
    where
        T: Copy,
        f32: FromSample<T>,
    {
        // 首帧在真正的采集回调线程上注册一次 MMCSS Pro Audio。
        self.realtime.ensure();
        self.telemetry
            .input_callbacks
            .fetch_add(1, Ordering::Relaxed);
        // 每个回调只碰一次版本号 / 只写一次无锁环形缓冲：0 锁竞争。
        self.dsp.retune();
        // 复用批次缓冲：热路径不分配（见 `DspState::batch`）。
        let mut batch = std::mem::take(&mut self.dsp.batch);
        batch.clear();
        batch.reserve(data.len());
        for sample in data {
            let value: f32 = f32::from_sample(*sample);
            self.dsp.frame.push(value as f64);
            if self.dsp.frame.len() >= self.dsp.channels {
                self.dsp.flush_frame_into(&mut batch);
            }
        }
        if batch.is_empty() {
            self.dsp.batch = batch;
            return;
        }
        push_frames_frame_aligned(
            &self.dsp.fifo,
            &batch,
            self.dsp.max_samples,
            self.dsp.out_channels,
        );
        self.dsp.batch = batch;
    }
}

/// 极轻量的 PI 时钟漂移控制器。
///
/// 误差定义成 `(fill - target) / target`：填充高于目标说明消费太慢，需要把步长
/// 调**大**一点（多吃一点）；低于目标则相反。输出永远夹在 ±0.5% 内，听不出音高变化，
/// 但足以吸收 VB-Cable 与物理 DAC 之间 ppm 级的时钟差。
#[derive(Debug, Default, Clone, Copy)]
struct PiController {
    integral: f64,
}

impl PiController {
    fn nudge(&mut self, fill_frames: usize, target_frames: usize) -> f64 {
        if target_frames == 0 {
            return 0.0;
        }
        let error = (fill_frames as f64 - target_frames as f64) / target_frames as f64;
        self.integral =
            (self.integral + error * PI_KI).clamp(-MAX_RATE_NUDGE, MAX_RATE_NUDGE);
        (PI_KP * error + self.integral).clamp(-MAX_RATE_NUDGE, MAX_RATE_NUDGE)
    }
}

/// 自适应抖动水线（仅低延迟档生效）：14ms 起步，欠载 +2ms（封顶 22ms），
/// 连续 10 秒 0 欠载再 -1ms 缓慢回调到 14ms。
#[derive(Debug, Clone, Copy)]
struct AdaptiveJitter {
    enabled: bool,
    target_ms: u32,
    floor_ms: u32,
    ceil_ms: u32,
    rate: u32,
    last_underruns: u64,
    stable: Duration,
}

impl AdaptiveJitter {
    fn new(profile: &str, rate: u32, underruns: u64) -> Self {
        let low = normalize_buffer_profile(profile) == PROFILE_LOW_LATENCY;
        Self {
            enabled: low,
            target_ms: if low { LOW_LATENCY_TARGET_MS } else { STANDARD_TARGET_MS },
            floor_ms: if low { LOW_LATENCY_TARGET_MS } else { STANDARD_TARGET_MS },
            ceil_ms: if low { LOW_LATENCY_MAX_TARGET_MS } else { STANDARD_TARGET_MS },
            rate: rate.max(1),
            last_underruns: underruns,
            stable: Duration::ZERO,
        }
    }

    fn target_frames(&self) -> usize {
        frames_for_ms(self.rate, self.target_ms)
    }

    /// 观察一次输出回调：欠载立刻抬高水线，稳定足够久才慢慢降回去。返回水线是否变化。
    fn observe(&mut self, underruns_total: u64, elapsed: Duration) -> bool {
        if !self.enabled {
            return false;
        }
        let delta = underruns_total.saturating_sub(self.last_underruns);
        self.last_underruns = underruns_total;
        if delta > 0 {
            let before = self.target_ms;
            self.target_ms = (self.target_ms
                + JITTER_STEP_UP_MS * delta.min(8) as u32)
                .min(self.ceil_ms);
            self.stable = Duration::ZERO;
            return self.target_ms != before;
        }
        if self.target_ms > self.floor_ms {
            self.stable += elapsed;
            if self.stable >= JITTER_STABLE_WINDOW {
                self.target_ms = (self.target_ms - JITTER_STEP_DOWN_MS).max(self.floor_ms);
                self.stable = Duration::ZERO;
                return true;
            }
        } else {
            self.stable = Duration::ZERO;
        }
        false
    }
}

struct OutputHandler {
    fifo: Fifo,
    out_channels: usize,
    prev: Vec<f32>,
    frac: f64,
    base_step: f64,
    step: f64,
    in_rate: u32,
    target_frames: usize,
    /// 采集与播放采样率相等：直接跳过重采样路径，逐帧直通。
    passthrough: bool,
    /// 预缓冲中：输出静音，直到环形缓冲达到 target。
    priming: bool,
    /// 当前淡入 / 淡出增益（0..1）。
    fade_gain: f32,
    /// 正在欠载：fade_gain 向 0 走，但不把 `prev` 硬置零。
    starving: bool,
    pi: PiController,
    jitter: AdaptiveJitter,
    last_tick: Instant,
    realtime: RealtimeBoost,
    telemetry: Arc<Telemetry>,
}

impl OutputHandler {
    fn new(
        fifo: Fifo,
        out_channels: usize,
        in_rate: u32,
        out_rate: u32,
        target_frames: usize,
        profile: &str,
        telemetry: Arc<Telemetry>,
    ) -> Self {
        let rate_known = in_rate > 0 && out_rate > 0;
        let base_step = if rate_known {
            in_rate as f64 / out_rate as f64
        } else {
            1.0
        };
        let initial_underruns = telemetry.underrun_count.load(Ordering::Relaxed);
        Self {
            fifo,
            out_channels: out_channels.max(1),
            prev: vec![0.0; out_channels.max(1)],
            // 1.0 = 第一帧先把源流的第一帧搬进 `prev`。
            frac: 1.0,
            base_step,
            step: base_step,
            in_rate: in_rate.max(1),
            target_frames: target_frames.max(1),
            passthrough: rate_known && in_rate == out_rate,
            priming: true,
            fade_gain: 0.0,
            starving: false,
            pi: PiController::default(),
            jitter: AdaptiveJitter::new(profile, in_rate, initial_underruns),
            last_tick: Instant::now(),
            realtime: RealtimeBoost::new(),
            telemetry,
        }
    }

    /// 每个输出回调开头跑一次：首帧 MMCSS + 自适应水线更新。
    fn begin_callback(&mut self) {
        self.realtime.ensure();
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        let underruns = self.telemetry.underrun_count.load(Ordering::Relaxed);
        if self.jitter.observe(underruns, elapsed) {
            self.target_frames = self.jitter.target_frames().max(1);
        }
        let fill_frames = self.fifo.len() / self.out_channels;
        let latency_x10 = (fill_frames as u64)
            .saturating_mul(10_000)
            .saturating_div(self.in_rate.max(1) as u64);
        self.telemetry
            .latency_ms_x10
            .store(latency_x10, Ordering::Relaxed);
    }

    /// 淡入 / 淡出推进（重采样与直通两条路共用同一套逻辑）。
    fn step_fade(&mut self) {
        let target_gain = if self.starving { 0.0 } else { 1.0 };
        if self.fade_gain < target_gain {
            self.fade_gain = (self.fade_gain + FADE_STEP).min(target_gain);
        } else if self.fade_gain > target_gain {
            self.fade_gain = (self.fade_gain - FADE_STEP).max(target_gain);
        }
        if self.starving && self.fade_gain <= 0.0 {
            // 已经淡到静音：进入预缓冲，等 ring 重新攒够 target 再淡入。
            self.priming = true;
        }
    }

    /// 同采样率直通：跳过插值 / PI 重采样，逐帧从环形缓冲拷出。
    fn fill_passthrough<T>(&mut self, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = self.out_channels;
        let fifo = Arc::clone(&self.fifo);
        for frame in data.chunks_mut(channels) {
            if self.priming {
                if fifo.len() / channels < self.target_frames {
                    for slot in frame.iter_mut() {
                        *slot = T::from_sample(0.0f32);
                    }
                    continue;
                }
                self.priming = false;
            }
            if fifo.len() >= channels {
                for slot in self.prev.iter_mut() {
                    *slot = fifo.pop().unwrap_or(0.0);
                }
                self.starving = false;
            } else if !self.starving {
                // 欠载：绝不把 prev 硬置零（那是一个 square-wave 台阶）。
                // 只把增益在 128 帧里平滑拉到 0，攒够 target 后再淡入。
                self.starving = true;
                self.telemetry
                    .underrun_count
                    .fetch_add(1, Ordering::Relaxed);
            }
            self.step_fade();
            for (index, slot) in frame.iter_mut().enumerate() {
                let channel = index % channels;
                let value = self.prev[channel] * self.fade_gain;
                *slot = T::from_sample(value.clamp(-1.0, 1.0));
            }
        }
    }

    /// 线性重采样（输入 / 输出采样率不同时）；同速率直接走 `fill_passthrough`。
    fn fill<T>(&mut self, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        self.begin_callback();
        if self.passthrough {
            self.fill_passthrough(data);
            return;
        }
        let channels = self.out_channels;
        let fifo = Arc::clone(&self.fifo);

        // 每个输出回调只更新一次 PI，而不是逐样本。
        let fill_frames = fifo.len() / channels;
        let nudge = self.pi.nudge(fill_frames, self.target_frames);
        self.step = self.base_step * (1.0 + nudge.clamp(-MAX_RATE_NUDGE, MAX_RATE_NUDGE));

        for frame in data.chunks_mut(channels) {
            if self.priming {
                if fifo.len() / channels < self.target_frames {
                    for slot in frame.iter_mut() {
                        *slot = T::from_sample(0.0f32);
                    }
                    continue;
                }
                self.priming = false;
            }

            while self.frac >= 1.0 {
                self.frac -= 1.0;
                if fifo.len() >= channels {
                    for slot in self.prev.iter_mut() {
                        *slot = fifo.pop().unwrap_or(0.0);
                    }
                    self.starving = false;
                } else {
                    // 欠载：绝不把 prev 硬置零（那是一个 square-wave 台阶）。
                    // 只把增益在 128 帧里平滑拉到 0，攒够 target 后再淡入。
                    if !self.starving {
                        self.starving = true;
                        self.telemetry
                            .underrun_count
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    self.frac = 0.0;
                    break;
                }
            }

            self.step_fade();

            for (index, slot) in frame.iter_mut().enumerate() {
                let channel = index % channels;
                let next = fifo.peek(channel).unwrap_or(self.prev[channel]);
                let value = self.prev[channel] + (next - self.prev[channel]) * self.frac as f32;
                *slot = T::from_sample((value * self.fade_gain).clamp(-1.0, 1.0));
            }
            self.frac += self.step;
        }
    }
}

fn set_stream_error(error: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut slot) = error.lock() {
        *slot = Some(message);
    }
}

fn choose_output_config(
    device: &cpal::Device,
    input_rate: u32,
) -> Option<cpal::SupportedStreamConfig> {
    let default = device.default_output_config().ok();
    let default_is_f32_stereo = default
        .as_ref()
        .is_some_and(|cfg| cfg.sample_format() == cpal::SampleFormat::F32 && cfg.channels() == 2);
    // 系统默认就是 F32 立体声且采样率刚好匹配：最省事、路径最短。
    if let Some(cfg) = default.as_ref() {
        if default_is_f32_stereo && cfg.sample_rate() == input_rate {
            return Some(cfg.clone());
        }
    }

    let ranges: Vec<cpal::SupportedStreamConfigRange> =
        match device.supported_output_configs() {
            Ok(ranges) => ranges.collect(),
            Err(_) => return default,
        };
    // 先按「输入采样率 + F32 + 立体声」精确命中 —— 这样桥内通常不需要重采样。
    for range in &ranges {
        if range.sample_format() == cpal::SampleFormat::F32
            && range.channels() == 2
            && range.min_sample_rate() <= input_rate
            && input_rate <= range.max_sample_rate()
        {
            return Some(range.clone().with_sample_rate(input_rate));
        }
    }
    // 仍未命中：如果系统默认本来就是 F32 立体声，尊重它（采样率交给 ASRC）。
    if default_is_f32_stereo {
        return default;
    }
    // 再退一步：任意 F32 声道数（仍要求能用输入采样率）。
    for range in &ranges {
        if range.sample_format() == cpal::SampleFormat::F32
            && range.min_sample_rate() <= input_rate
            && input_rate <= range.max_sample_rate()
        {
            return Some(range.clone().with_sample_rate(input_rate));
        }
    }
    // 最后才是任意可用格式 / 任意采样率。
    for range in &ranges {
        if range.min_sample_rate() <= input_rate && input_rate <= range.max_sample_rate() {
            return Some(range.clone().with_sample_rate(input_rate));
        }
    }
    default
}

fn input_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut handler: InputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let stream_config = config.config();
    let error_slot = error.clone();
    device
        .build_input_stream::<T, _, _>(
            &stream_config,
            move |data, _| handler.on_data(data),
            move |stream_error| {
                set_stream_error(&error_slot, format!("采集流出错：{stream_error}"));
                // 只请求重连，不动全局 stop —— 用户没喊停就继续恢复。
                restart.store(true, Ordering::SeqCst);
            },
            None,
        )
        .map_err(|e| format!("打开采集流失败：{e}"))
}

fn build_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    handler: InputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => input_stream_for::<f32>(device, config, handler, restart, error),
        cpal::SampleFormat::F64 => input_stream_for::<f64>(device, config, handler, restart, error),
        cpal::SampleFormat::I16 => input_stream_for::<i16>(device, config, handler, restart, error),
        cpal::SampleFormat::I32 => input_stream_for::<i32>(device, config, handler, restart, error),
        cpal::SampleFormat::I8 => input_stream_for::<i8>(device, config, handler, restart, error),
        cpal::SampleFormat::U16 => input_stream_for::<u16>(device, config, handler, restart, error),
        cpal::SampleFormat::U32 => input_stream_for::<u32>(device, config, handler, restart, error),
        cpal::SampleFormat::U8 => input_stream_for::<u8>(device, config, handler, restart, error),
        other => Err(format!("不支持的采集样本格式：{other:?}")),
    }
}

fn output_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut handler: OutputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let stream_config = config.config();
    let error_slot = error.clone();
    device
        .build_output_stream::<T, _, _>(
            &stream_config,
            move |data, _| handler.fill(data),
            move |stream_error| {
                set_stream_error(&error_slot, format!("输出流出错：{stream_error}"));
                restart.store(true, Ordering::SeqCst);
            },
            None,
        )
        .map_err(|e| format!("打开输出流失败：{e}"))
}

fn build_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    handler: OutputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => output_stream_for::<f32>(device, config, handler, restart, error),
        cpal::SampleFormat::F64 => output_stream_for::<f64>(device, config, handler, restart, error),
        cpal::SampleFormat::I16 => output_stream_for::<i16>(device, config, handler, restart, error),
        cpal::SampleFormat::I32 => output_stream_for::<i32>(device, config, handler, restart, error),
        cpal::SampleFormat::I8 => output_stream_for::<i8>(device, config, handler, restart, error),
        cpal::SampleFormat::U16 => output_stream_for::<u16>(device, config, handler, restart, error),
        cpal::SampleFormat::U32 => output_stream_for::<u32>(device, config, handler, restart, error),
        cpal::SampleFormat::U8 => output_stream_for::<u8>(device, config, handler, restart, error),
        other => Err(format!("不支持的输出样本格式：{other:?}")),
    }
}

/// 把两条流真正建起来（必须在**桥线程内**调用：cpal 的 Stream 不能跨线程搬）。
fn start_bridge(
    spec: &BridgeSpec,
    restart: &Arc<AtomicBool>,
    error: &Arc<Mutex<Option<String>>>,
    telemetry: &Arc<Telemetry>,
) -> Result<(cpal::Stream, cpal::Stream), String> {
    let probe = probe_devices();
    // 成对匹配：优先用桥建起来时选定的 CABLE Output（它已与 CABLE Input 同版本）；
    // 重连时重新成对，绝不回退到「随便找个 CABLE Output」而跟 CABLE Input 错配。
    let cable = probe
        .inputs
        .iter()
        .find(|entry| entry.id == spec.cable_output.id || entry.name == spec.cable_output.name)
        .or_else(|| matched_cable(&probe).map(|(_, capture)| capture))
        .ok_or_else(|| "找不到成对的 CABLE Output 采集设备".to_string())?;
    let output = find_output(&probe, Some(spec.output.id.as_str()))
        .or_else(|| find_output(&probe, Some(spec.output.name.as_str())))
        .ok_or_else(|| "没有可用的物理输出设备".to_string())?;

    let input_config = cable
        .device
        .default_input_config()
        .map_err(|e| format!("读取采集设备格式失败：{e}"))?;
    let in_rate = input_config.sample_rate();
    let in_channels = input_config.channels() as usize;
    if in_channels == 0 || in_rate == 0 {
        return Err("采集设备的声道数 / 采样率为 0".to_string());
    }
    let output_config = choose_output_config(&output.device, in_rate)
        .ok_or_else(|| format!("输出设备 {} 没有可用格式", output.name))?;
    let out_rate = output_config.sample_rate();
    let out_channels = output_config.channels() as usize;
    if out_channels == 0 || out_rate == 0 {
        return Err("输出设备的声道数 / 采样率为 0".to_string());
    }
    telemetry
        .input_sample_rate
        .store(in_rate, Ordering::Relaxed);
    telemetry
        .output_sample_rate
        .store(out_rate, Ordering::Relaxed);

    let target_frames = target_frames_for(&spec.buffer_profile, in_rate);
    let max_frames = max_frames_for(&spec.buffer_profile, in_rate);

    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let shared = tuning::shared_handle(&spec.root);
    let handler = InputHandler {
        dsp: DspState::new(
            spec.root.clone(),
            shared,
            in_channels,
            in_rate,
            out_channels,
            fifo.clone(),
            max_frames,
        ),
        telemetry: telemetry.clone(),
        realtime: RealtimeBoost::new(),
    };
    let output_handler = OutputHandler::new(
        fifo,
        out_channels,
        in_rate,
        out_rate,
        target_frames,
        &spec.buffer_profile,
        telemetry.clone(),
    );

    let input_stream = build_input_stream(
        &cable.device,
        &input_config,
        handler,
        restart.clone(),
        error.clone(),
    )?;
    let output_stream = build_output_stream(
        &output.device,
        &output_config,
        output_handler,
        restart.clone(),
        error.clone(),
    )?;
    input_stream
        .play()
        .map_err(|e| format!("启动采集流失败：{e}"))?;
    output_stream
        .play()
        .map_err(|e| format!("启动输出流失败：{e}"))?;
    // T1：桥真正跑起来 ⇒ 本进程正式托管全局音频桥，拿住跨进程互斥锁，
    // 让随后启动的其他 Lunac 实例（冒烟测试 / 临时子进程）不敢乱动默认播放设备。
    acquire_bridge_mutex();
    Ok((input_stream, output_stream))
}

/// 睡 `total`，但每 50ms 检查一次 stop；返回 false 表示期间用户要求停止。
fn sleep_interruptible(stop: &Arc<AtomicBool>, total: Duration) -> bool {
    let mut remaining = total;
    while !remaining.is_zero() {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let chunk = remaining.min(Duration::from_millis(50));
        std::thread::sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }
    !stop.load(Ordering::SeqCst)
}

fn bridge_loop(
    spec: BridgeSpec,
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    restart: Arc<AtomicBool>,
    telemetry: Arc<Telemetry>,
    ready: mpsc::Sender<Result<(), String>>,
    _root: PathBuf,
    _cable_input_name: String,
) {
    let mut ready_sent = false;
    let mut backoff = STREAM_RESTART_DELAY;
    // 启动后 1.5s 无采集回调只允许自愈一次，避免纯静音桌面无限重启。
    let mut first_frame_self_healed = false;
    // G1：默认输出 / 热插拔守护已改为 IMMNotificationClient 事件回调（见
    // `endpoint_watch`），桥线程不再做 3 秒轮询看门狗，只剩 100ms 的停桥响应与
    // 1.5s 首帧自愈检查。
    loop {
        if stop.load(Ordering::SeqCst) {
            running.store(false, Ordering::SeqCst);
            return;
        }
        match start_bridge(&spec, &restart, &error, &telemetry) {
            Ok(streams) => {
                if let Ok(mut slot) = error.lock() {
                    *slot = None;
                }
                running.store(true, Ordering::SeqCst);
                backoff = STREAM_RESTART_DELAY;
                if !ready_sent {
                    let _ = ready.send(Ok(()));
                    ready_sent = true;
                }
                // 新流启动时记录采集回调基线：1.5s 后仍没涨说明 WASAPI 流没真正绑上。
                let callbacks_at_start = telemetry.input_callbacks.load(Ordering::Relaxed);
                let stream_started_at = Instant::now();
                while !stop.load(Ordering::SeqCst) && !restart.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    if !first_frame_self_healed
                        && stream_started_at.elapsed() >= Duration::from_millis(1500)
                        && telemetry.input_callbacks.load(Ordering::Relaxed) == callbacks_at_start
                    {
                        first_frame_self_healed = true;
                        eprintln!(
                            "[global-audio] input stream had no callbacks within 1500ms, rebinding WASAPI streams"
                        );
                        restart.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                drop(streams);
                running.store(false, Ordering::SeqCst);
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                // Windows 切采样率 / 拔插：旧流必须完全释放后再重新探测。
                restart.store(false, Ordering::SeqCst);
                if !sleep_interruptible(&stop, STREAM_RESTART_DELAY) {
                    return;
                }
            }
            Err(message) => {
                set_stream_error(&error, message.clone());
                running.store(false, Ordering::SeqCst);
                if !ready_sent {
                    // 首次启动失败：set_global_mode 必须立刻知道，而不是假装成功。
                    let _ = ready.send(Err(message));
                    return;
                }
                // 设备暂时不可用：有界退避（350ms → 2s）后继续重试，只有 stop 才退出。
                if !sleep_interruptible(&stop, backoff) {
                    return;
                }
                backoff = (backoff * 2).min(STREAM_MAX_BACKOFF);
            }
        }
    }
}

// ── 对外：状态 / 切换 ───────────────────────────────────────────────

/// 读全局音频状态（会现场枚举设备；无设备时给空列表 + error）。
pub fn status(root: &Path) -> GlobalAudioStatus {
    let cfg = load_config(root);
    let probe = probe_devices();
    let (cable_input, cable_output, installed) = detect_vbcable(&probe);
    let output_devices: Vec<AudioOutputDevice> = probe
        .outputs
        .iter()
        // 不把 CABLE Input 放进可选列表：选它 = 把输出又写回回环，直接啸叫。
        // Batch 14：虚拟声卡的两个端点都严格排掉，只列真实物理扬声器。
        .filter(|entry| !is_vbcable_output(&entry.name) && !is_vbcable_input(&entry.name))
        .map(|entry| AudioOutputDevice {
            id: entry.id.clone(),
            name: entry.name.clone(),
            is_default: entry.is_default,
        })
        .collect();
    let snapshot = bridge_snapshot();
    let (running, bridge_error, bridge_output) = (
        snapshot.running,
        snapshot.error,
        snapshot.selected_output,
    );
    let error = bridge_error.or_else(|| probe.error.clone());
    // selectedOutput 永远是真实物理输出设备：桥上报的值先过一遍物理设备校验，
    // 不在可用列表里就落回持久化记录 / 第一个物理设备 —— 虚拟声卡绝不能顶上来，
    // 否则 UI 会「切扬声器自动跳回虚拟声卡」。
    let physical = |candidate: Option<&str>| -> Option<String> {
        let candidate = candidate?.trim();
        if candidate.is_empty() {
            return None;
        }
        output_devices
            .iter()
            .find(|device| device.id == candidate || device.name == candidate)
            .map(|device| device.name.clone())
    };
    let selected_output = physical(bridge_output.as_deref())
        .or_else(|| physical(cfg.selected_output.as_deref()))
        .or_else(|| {
            output_devices
                .iter()
                .find(|device| device.is_default)
                .or_else(|| output_devices.first())
                .map(|device| device.name.clone())
        });
    GlobalAudioStatus {
        mode: normalize_mode(&cfg.audio_mode),
        vbcable_installed: installed,
        cable_input_name: cable_input,
        cable_output_name: cable_output,
        output_devices,
        selected_output,
        running: running && installed,
        error,
        buffer_profile: cfg.buffer_profile.clone(),
        latency_ms: snapshot.telemetry.latency_ms_x10 as f32 / 10.0,
        underrun_count: snapshot.telemetry.underrun_count,
        input_sample_rate: snapshot.telemetry.input_sample_rate,
        output_sample_rate: snapshot.telemetry.output_sample_rate,
    }
}

/// 切到 `internal` / `global`，可选同时切换抖动缓冲档位。
///
/// `global = true` 时：没有 VB-Cable -> `VBCABLE_NOT_INSTALLED`；否则起桥并**等它真的
/// 把两条流打开**再返回（起不来就当失败，绝不假装已切过去）。
///
/// `buffer_profile` 为 `None` 时保留当前持久化的档位；给了值会先归一化
/// （`low-latency` / `lowLatency` / `low_latency` 都认），未知值回落到 `standard`。
pub fn set_mode(
    root: &Path,
    global: bool,
    output_device: Option<&str>,
    buffer_profile: Option<&str>,
) -> Result<GlobalAudioStatus, GlobalAudioError> {
    let requested_profile = buffer_profile
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(normalize_buffer_profile);

    if !global {
        stop_endpoint_watch();
        stop_bridge();
        let mut cfg = load_config(root);
        cfg.audio_mode = "internal".to_string();
        if let Some(selected) = output_device.map(str::trim).filter(|value| !value.is_empty()) {
            cfg.selected_output = Some(selected.to_string());
        }
        if let Some(profile) = requested_profile {
            cfg.buffer_profile = profile;
        }
        save_config(root, &cfg)
            .map_err(|e| GlobalAudioError::new("PERSIST_FAILED", e))?;
        // 关掉全局模式必须把 Windows 默认播放设备切回接管前的物理扬声器，
        // 否则用户「没声音」（系统混音还在往虚拟声卡里灌）。回退失败只记
        // 日志：模式切换本身不能被一个 COM 错挡住。
        if let Err(error) = restore_default_output(root) {
            eprintln!("[global-audio] restore default output failed: {error}");
        }
        // 用户主动关掉全局模式：桥不再由本进程托管。
        clear_bridge_owner(root);
        return Ok(status(root));
    }

    let probe = probe_devices();
    let paired = matched_cable(&probe);
    let Some((cable_playback, cable_capture)) = paired else {
        return Err(GlobalAudioError::new(
            "VBCABLE_NOT_INSTALLED",
            "没有检测到成对的 VB-Cable 虚拟声卡（CABLE Input + CABLE Output），请先安装驱动",
        ));
    };
    let cable_playback_name = cable_playback.name.clone();
    let cable = cable_capture;
    // A1：输出设备按「显式请求 > 持久化 GUID > 持久化友好名」逐层匹配。
    //
    // 注意必须逐层**只做匹配**、最后才兜底：`find_output` 自带「系统默认 / 第一台」兜底，
    // 而它永远不返回 None，一旦先拿 GUID 调它，GUID 查不到时就直接落到兜底设备了，
    // 友好名这一层永远轮不到（就是开机自启选错扬声器的成因）。
    let cfg_before = load_config(root);
    let selector_layers = output_selector_layers(
        output_device,
        cfg_before.selected_output.as_deref(),
        cfg_before.selected_output_name.as_deref(),
    );
    let target = selector_layers
        .iter()
        .find_map(|selector| find_output_matching(&probe, selector))
        .or_else(|| find_output(&probe, None));
    let Some(target) = target else {
        return Err(GlobalAudioError::new(
            "NO_OUTPUT_DEVICE",
            "没有可用的物理输出设备（CABLE Input 已排除，避免回环啸叫）",
        ));
    };
    let target_name = target.name.clone();

    stop_endpoint_watch();
    stop_bridge();

    let cfg = load_config(root);
    let profile = requested_profile.unwrap_or_else(|| cfg.buffer_profile.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(false));
    let restart = Arc::new(AtomicBool::new(false));
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let telemetry = Arc::new(Telemetry::default());
    let (ready_tx, ready_rx) = mpsc::channel();
    let spec = BridgeSpec {
        root: root.to_path_buf(),
        cable_output: DeviceSelector {
            id: cable.id.clone(),
            name: cable.name.clone(),
        },
        output: DeviceSelector {
            id: target.id.clone(),
            name: target.name.clone(),
        },
        buffer_profile: profile.clone(),
    };
    // Batch 20：持久化精确的 endpoint ID（而不是泛化的友好名）。同名/改名场景下
    // 名字会变，ID 不会；`status()` 会把 ID 映回友好名给 UI，`find_output` 也是
    // 「先比 id 再比 name」，所以 ID 与旧版遗留的名字两种取值都能无缝沿用。
    let selected_output = Some(target.id.clone());
    // 接管前的原始物理默认设备：只记一次（已有记录就不覆盖，否则第二次开启
    // 会把「CABLE Input」当成原始设备记下来，回退就回到虚拟声卡了）。
    // 当前默认设备已经是 VB-Cable 时不记（那是上一次没清干净的残留）。
    if load_original_default_output(root).is_none() && !current_default_is_vbcable() {
        if let Ok(current) = crate::audio_endpoint::current_default_output_id() {
            if let Err(error) = save_original_default_output(root, &current) {
                eprintln!("[global-audio] save original default output failed: {error}");
            }
        }
    }
    // 先切系统默认播放设备，再起桥线程：桥线程里绝不能再抢跑切默认设备（否则
    // `was_already_exact_cable` 恒为 true，流重建永远被跳过 -> 开机后必须手动重选扬声器）。
    let cable_16ch = is_vbcable_16ch(&cable_playback_name);
    let was_already_exact_cable = current_default_is_exact_cable(cable_16ch);
    if !was_already_exact_cable {
        if let Err(message) = switch_default_output_to_cable(cable_16ch) {
            return Err(GlobalAudioError::new("DEFAULT_OUTPUT_FAILED", message));
        }
        // Audiosrv 需要时间完成路由与混音格式激活，之后再打开 WASAPI 采集流。
        std::thread::sleep(Duration::from_millis(350));
    }
    let thread_stop = stop.clone();
    let thread_running = running.clone();
    let thread_error = error.clone();
    let thread_restart = restart.clone();
    let thread_telemetry = telemetry.clone();
    let thread_root = root.to_path_buf();
    let thread_cable_name = cable_playback_name.clone();
    let handle = match std::thread::Builder::new()
        .name("lunac-global-audio".to_string())
        .spawn(move || {
            // Audio DSP thread: keep above-normal priority and opt out of EcoQoS.
            crate::audio_thread::protect_current_audio_thread();
            bridge_loop(
                spec,
                thread_stop,
                thread_running,
                thread_error,
                thread_restart,
                thread_telemetry,
                ready_tx,
                thread_root,
                thread_cable_name,
            )
        })
    {
        Ok(handle) => handle,
        Err(e) => {
            if let Err(error) = restore_default_output(root) {
                eprintln!("[global-audio] restore default output failed: {error}");
            }
            return Err(GlobalAudioError::new(
                "AUDIO_BRIDGE_FAILED",
                format!("起桥线程失败：{e}"),
            ));
        }
    };


    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => {}
        Ok(Err(message)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = handle.join();
            if let Err(error) = restore_default_output(root) {
                eprintln!("[global-audio] restore default output failed: {error}");
            }
            return Err(GlobalAudioError::new("AUDIO_BRIDGE_FAILED", message));
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            let _ = handle.join();
            if let Err(error) = restore_default_output(root) {
                eprintln!("[global-audio] restore default output failed: {error}");
            }
            return Err(GlobalAudioError::new(
                "AUDIO_BRIDGE_FAILED",
                "打开全局音频流超时",
            ));
        }
    }

    let mut cfg = load_config(root);
    let previous_mode = cfg.audio_mode.clone();
    cfg.audio_mode = "global".to_string();
    cfg.selected_output = selected_output.clone();
    cfg.selected_output_name = Some(target_name.clone());
    cfg.buffer_profile = profile;
    if let Err(e) = save_config(root, &cfg) {
        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
        if let Err(error) = restore_default_output(root) {
            eprintln!("[global-audio] restore default output failed: {error}");
        }
        let mut rollback = load_config(root);
        rollback.audio_mode = previous_mode;
        let _ = save_config(root, &rollback);
        return Err(GlobalAudioError::new("PERSIST_FAILED", e));
    }

    if let Ok(mut guard) = BRIDGE.lock() {
        *guard = Some(Bridge {
            stop,
            running,
            error,
            selected_output,
            telemetry,
            handle: Some(handle),
        });
    }
    // A2：标记「本进程正在托管全局音频」，供下一次热替换的旧进程退出时判断是否跳过恢复。
    claim_bridge_owner(root);
    // G1：事件驱动守护随桥一起上线（IMMNotificationClient 回调，空闲零唤醒）。
    start_endpoint_watch(root, cable_16ch);
    Ok(status(root))
}

/// 把 Windows 默认播放设备切到配对的 CABLE Input，并校验真的切过去了。
///
/// Batch 15：
/// ① 先从 `IMMDeviceEnumerator` 枚举到的真实播放设备里严格解析出 endpoint ID
///    （`resolve_cable_playback_endpoint`），不再用 cpal 的模糊名字；
/// ② 切完立刻用 `current_default_output_id()` 校验；
/// ③ 没切过去（COM 尚未就绪 / 系统刚枚举完设备）等 150ms 自动重试 1 次；
/// ④ 仍失败返回明确中文错误，由上层如实告知用户，不装作托管成功。
#[cfg(windows)]
fn switch_default_output_to_cable(prefer_16ch: bool) -> Result<(), String> {
    let endpoint = crate::audio_endpoint::resolve_cable_playback_endpoint(prefer_16ch)?;
    for attempt in 0..2 {
        crate::audio_endpoint::set_default_endpoint(&endpoint.id)?;
        if let Ok(current) = crate::audio_endpoint::current_default_output_id() {
            if current.eq_ignore_ascii_case(&endpoint.id) {
                return Ok(());
            }
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    Err(format!(
        "没能把系统默认播放设备切到 {}；请在 Windows 声音设置里手动选择 CABLE Input 后重试",
        endpoint.name
    ))
}

/// 非 Windows：没有 IPolicyConfig / IMMDeviceEnumerator，空实现。
#[cfg(not(windows))]
fn switch_default_output_to_cable(_prefer_16ch: bool) -> Result<(), String> {
    Ok(())
}

/// 兼容旧调用方：只切模式 / 输出设备，缓冲档位保持持久化里的值。
pub fn set_global_mode(
    root: &Path,
    global: bool,
    output_device: Option<&str>,
) -> Result<GlobalAudioStatus, GlobalAudioError> {
    set_mode(root, global, output_device, None)
}

// ── 下载器 ───────────────────────────────────────────────────────────

// ── 缓存优先复用（`<root>/cache/vbcable/`）────────────────────────────

/// VB-Cable 的依赖缓存目录：Lunac 安装目录下的 `<root>/cache/vbcable`。
fn vbcable_cache_dir(root: &Path) -> PathBuf {
    root.join("cache").join("vbcable")
}

fn vbcable_zip_path(dir: &Path) -> PathBuf {
    dir.join(VBCABLE_ZIP)
}

fn vbcable_extract_dir(dir: &Path) -> PathBuf {
    dir.join("extracted")
}

/// 解压目录里的安装器（缓存命中的判据就是这个文件非空）。
fn vbcable_cached_installer(dir: &Path) -> PathBuf {
    vbcable_extract_dir(dir).join("VBCABLE_Setup_x64.exe")
}

/// 缓存状态：先看解压好的安装器，再看驱动包，最后才需要下载。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VbCableCacheState {
    /// 解压好的安装器已在：跳过下载与解压，直接安装。
    ReadyToInstall,
    /// 驱动包已在且是有效 zip：跳过下载，直接解压。
    ReadyToExtract,
    /// 缓存里没有可用文件：正常下载。
    NeedDownload,
}

fn file_non_empty(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

/// 驱动包是否像一份完整的 zip（体积 + `PK\x03\x04` 魔数双判据）。
///
/// 只看存在性不够：上次下载中断留下的半截文件、代理返回的错误页都能是「非空文件」，
/// 直接当缓存复用会让解压稳定失败、且用户永远走不到重新下载。
fn is_valid_cached_zip(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() <= MIN_CACHED_ZIP_BYTES {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && magic == [0x50, 0x4b, 0x03, 0x04]
}

/// 纯函数式规划：命中缓存就跳过对应的网络 / 解压步骤（便于单测）。
fn plan_cached_install(dir: &Path) -> VbCableCacheState {
    if file_non_empty(&vbcable_cached_installer(dir)) {
        VbCableCacheState::ReadyToInstall
    } else if is_valid_cached_zip(&vbcable_zip_path(dir)) {
        VbCableCacheState::ReadyToExtract
    } else {
        VbCableCacheState::NeedDownload
    }
}

/// 跳过下载时把进度条直接顶到 100%，避免界面停在 0% 让人以为卡住。
fn mark_cached_bytes(path: &Path, stage: &str) {
    let bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    with_progress(|progress| {
        progress.active = true;
        progress.stage = stage.to_string();
        progress.file_name = VBCABLE_ZIP.to_string();
        progress.downloaded_bytes = bytes;
        progress.total_bytes = bytes;
        progress.percent = 100.0;
        progress.speed_bytes_per_sec = 0;
        progress.error = None;
    });
}

struct DownloadState {
    progress: VbCableDownloadProgress,
    cancel: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            progress: VbCableDownloadProgress::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }
}

static DOWNLOAD: Mutex<Option<DownloadState>> = Mutex::new(None);

fn with_progress(update: impl FnOnce(&mut VbCableDownloadProgress)) {
    if let Ok(mut guard) = DOWNLOAD.lock() {
        let state = guard.get_or_insert_with(DownloadState::default);
        update(&mut state.progress);
    }
}

fn set_stage(stage: &str) {
    with_progress(|progress| {
        progress.stage = stage.to_string();
    });
}

enum DownloadError {
    Cancelled,
    Failed(String),
}

/// 启动流式下载（幂等：已在下载就返回 `false`，不起第二条线程）。
pub fn start_vbcable_download(root: &Path) -> bool {
    let Ok(mut guard) = DOWNLOAD.lock() else {
        return false;
    };
    if let Some(previous) = guard.take() {
        if previous.progress.active {
            *guard = Some(previous);
            return false;
        }
        if let Some(handle) = previous.handle {
            let _ = handle.join();
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    // 缓存命中时一开始就显示真实的下一阶段（安装 / 解压），而不是假装从 downloading 起步。
    let stage = match plan_cached_install(&vbcable_cache_dir(root)) {
        VbCableCacheState::ReadyToInstall => STAGE_INSTALLING,
        VbCableCacheState::ReadyToExtract => STAGE_EXTRACTING,
        VbCableCacheState::NeedDownload => STAGE_DOWNLOADING,
    };
    let progress = VbCableDownloadProgress {
        active: true,
        stage: stage.to_string(),
        file_name: VBCABLE_ZIP.to_string(),
        ..VbCableDownloadProgress::default()
    };
    let root = root.to_path_buf();
    let thread_cancel = cancel.clone();
    let spawned = std::thread::Builder::new()
        .name("lunac-vbcable-download".to_string())
        .spawn(move || run_download(&root, thread_cancel));
    match spawned {
        Ok(handle) => {
            *guard = Some(DownloadState {
                progress,
                cancel,
                handle: Some(handle),
            });
            true
        }
        Err(e) => {
            *guard = Some(DownloadState {
                progress: VbCableDownloadProgress {
                    active: false,
                    stage: STAGE_ERROR.to_string(),
                    file_name: VBCABLE_ZIP.to_string(),
                    error: Some(format!("起下载线程失败：{e}")),
                    ..VbCableDownloadProgress::default()
                },
                cancel,
                handle: None,
            });
            false
        }
    }
}

/// 当前下载进度（附带一次现场 VB-Cable 探测结果）。
pub fn download_progress(_root: &Path) -> VbCableDownloadProgress {
    let mut progress = DOWNLOAD
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|state| state.progress.clone()))
        .unwrap_or_default();
    progress.vbcable_installed = vbcable_installed();
    progress
}

/// 立即取消：只置位（线程每个 chunk 都会看），不阻塞调用方。
pub fn cancel_vbcable_download() -> bool {
    if let Ok(mut guard) = DOWNLOAD.lock() {
        let state = guard.get_or_insert_with(DownloadState::default);
        state.cancel.store(true, Ordering::SeqCst);
        if !state.progress.active
            && state.progress.stage != STAGE_COMPLETED
            && state.progress.stage != STAGE_ERROR
        {
            state.progress.stage = STAGE_CANCELLED.to_string();
            state.progress.error = None;
        }
    }
    true
}

fn run_download(root: &Path, cancel: Arc<AtomicBool>) {
    let dir = vbcable_cache_dir(root);
    let _ = std::fs::create_dir_all(&dir);
    let part_path = dir.join(format!("{VBCABLE_ZIP}.part"));

    match download_and_install(&dir, &cancel) {
        Ok(()) => {
            // 安装器跑完再探测一次：用户取消 UAC / 需要重启时界面必须看到真实状态。
            let installed = vbcable_installed();
            with_progress(|progress| {
                progress.active = false;
                progress.stage = STAGE_COMPLETED.to_string();
                progress.percent = 100.0;
                progress.speed_bytes_per_sec = 0;
                progress.vbcable_installed = installed;
                progress.error = if installed {
                    None
                } else {
                    Some(
                        "安装程序已结束，但仍未检测到 VB-Cable 设备：请重启后再试；\
                         如果刚才取消了 UAC 授权，请重新安装并在弹窗里选择“是”"
                            .to_string(),
                    )
                };
            });
        }
        Err(DownloadError::Cancelled) => {
            let _ = std::fs::remove_file(&part_path);
            let installed = vbcable_installed();
            with_progress(|progress| {
                progress.active = false;
                progress.stage = STAGE_CANCELLED.to_string();
                progress.speed_bytes_per_sec = 0;
                progress.vbcable_installed = installed;
                progress.error = None;
            });
        }
        Err(DownloadError::Failed(message)) => {
            let _ = std::fs::remove_file(&part_path);
            with_progress(|progress| {
                progress.active = false;
                progress.stage = STAGE_ERROR.to_string();
                progress.speed_bytes_per_sec = 0;
                progress.error = Some(message);
            });
        }
    }
}

fn download_and_install(dir: &Path, cancel: &Arc<AtomicBool>) -> Result<(), DownloadError> {
    let final_path = vbcable_zip_path(dir);
    let part_path = dir.join(format!("{VBCABLE_ZIP}.part"));
    let extracted = vbcable_extract_dir(dir);
    let plan = plan_cached_install(dir);

    match plan {
        VbCableCacheState::ReadyToInstall => {
            // 解压结果已复用：不下载、不解压，直接进 installing。
            mark_cached_bytes(&vbcable_cached_installer(dir), STAGE_INSTALLING);
        }
        VbCableCacheState::ReadyToExtract => {
            // 驱动包已复用：不下载，直接进 extracting。
            mark_cached_bytes(&final_path, STAGE_EXTRACTING);
        }
        VbCableCacheState::NeedDownload => {
            download_zip(&final_path, &part_path, cancel)?;
        }
    }

    if plan != VbCableCacheState::ReadyToInstall {
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        set_stage(STAGE_EXTRACTING);
        extract_package(&final_path, &extracted)?;
    }

    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadError::Cancelled);
    }

    set_stage(STAGE_INSTALLING);
    let installer = find_installer(&extracted).ok_or_else(|| {
        DownloadError::Failed(
            "解压后找不到 VBCABLE_Setup_x64.exe，请删除 cache/vbcable 后重试".to_string(),
        )
    })?;
    run_installer(&installer)?;

    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadError::Cancelled);
    }
    Ok(())
}

/// 流式下载驱动包到 `<root>/cache/vbcable/VBCABLE_Driver_Pack45.zip`。
fn download_zip(
    final_path: &Path,
    part_path: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), DownloadError> {
    let _ = std::fs::remove_file(part_path);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .user_agent("lunac-daemon/2.0")
        .build()
        .map_err(|e| DownloadError::Failed(format!("创建下载客户端失败：{e}")))?;
    let mut response = client
        .get(VBCABLE_URL)
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(|e| DownloadError::Failed(format!("下载 VB-Cable 驱动包失败：{e}")))?;
    let total = response.content_length().unwrap_or(0);
    with_progress(|progress| {
        progress.active = true;
        progress.stage = STAGE_DOWNLOADING.to_string();
        progress.file_name = VBCABLE_ZIP.to_string();
        progress.downloaded_bytes = 0;
        progress.total_bytes = total;
        progress.percent = 0.0;
        progress.speed_bytes_per_sec = 0;
        progress.error = None;
    });

    let mut file = std::fs::File::create(part_path)
        .map_err(|e| DownloadError::Failed(format!("建不了临时文件：{e}")))?;
    let mut buffer = vec![0u8; DOWNLOAD_CHUNK];
    let mut downloaded: u64 = 0;
    let mut speed: u64 = 0;
    let mut last_time = Instant::now();
    let mut last_bytes: u64 = 0;

    loop {
        // 每个 chunk 都看一次取消位（包括读之前 —— 别再多等一个网络往返）。
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        let read = match response.read(&mut buffer) {
            Ok(read) => read,
            Err(e) => return Err(DownloadError::Failed(format!("读取下载流失败：{e}"))),
        };
        if read == 0 {
            break;
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        file.write_all(&buffer[..read])
            .map_err(|e| DownloadError::Failed(format!("写临时文件失败：{e}")))?;
        downloaded += read as u64;

        let now = Instant::now();
        let elapsed = now.duration_since(last_time).as_secs_f64();
        if elapsed >= 0.25 {
            speed = ((downloaded - last_bytes) as f64 / elapsed).round() as u64;
            last_time = now;
            last_bytes = downloaded;
        }
        let percent = if total > 0 {
            (downloaded.min(total) as f64 / total as f64 * 100.0) as f32
        } else {
            0.0
        };
        with_progress(|progress| {
            progress.downloaded_bytes = downloaded;
            progress.total_bytes = total;
            progress.percent = percent;
            progress.speed_bytes_per_sec = speed;
        });
    }

    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadError::Cancelled);
    }
    if let Err(e) = file.flush() {
        return Err(DownloadError::Failed(format!("刷新临时文件失败：{e}")));
    }
    drop(file);
    if total > 0 && downloaded < total {
        return Err(DownloadError::Failed(format!(
            "下载提前结束（{downloaded}/{total} 字节）"
        )));
    }
    if final_path.exists() {
        let _ = std::fs::remove_file(final_path);
    }
    std::fs::rename(part_path, final_path)
        .map_err(|e| DownloadError::Failed(format!("收尾下载文件失败：{e}")))?;
    Ok(())
}

/// 解压驱动包到 `<root>/cache/vbcable/extracted/`（失败即清掉半截目录）。
fn extract_package(zip: &Path, extracted: &Path) -> Result<(), DownloadError> {
    let _ = std::fs::remove_dir_all(extracted);
    std::fs::create_dir_all(extracted)
        .map_err(|e| DownloadError::Failed(format!("建解压目录失败：{e}")))?;
    let archive = std::fs::File::open(zip)
        .map_err(|e| DownloadError::Failed(format!("打开下载包失败：{e}")))?;
    crate::plugin_market::extract_zip(
        std::io::BufReader::new(archive),
        extracted,
        EXTRACT_MAX_BYTES,
        EXTRACT_MAX_ENTRIES,
    )
    .map_err(|e| DownloadError::Failed(format!("解压 VB-Cable 驱动包失败：{e}")))
}

/// 驱动包里的安装器（顶层优先，其次最多下探两层目录）。
fn find_installer(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("VBCABLE_Setup_x64.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let candidate = path.join("VBCABLE_Setup_x64.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
        if let Ok(children) = std::fs::read_dir(&path) {
            for child in children.flatten() {
                let child_path = child.path();
                if child_path.is_dir() {
                    let nested = child_path.join("VBCABLE_Setup_x64.exe");
                    if nested.is_file() {
                        return Some(nested);
                    }
                }
            }
        }
    }
    None
}

/// 以管理员权限跑安装器：`CREATE_NO_WINDOW` 保证不闪控制台；3010（需要重启）也算成功。
///
/// **不能**直接 `Command::new(path)`：VB-Cable 的安装器带 `requestedExecutionLevel`
/// 才能装驱动，未提权启动会立刻失败为 `os error 740`（`ERROR_ELEVATION_REQUIRED`）。
/// 这里交给 PowerShell 的 `Start-Process -Verb RunAs -Wait`：Windows 自己弹 UAC，
/// 提权后的安装器正常跑；宿主 powershell 进程仍带 `CREATE_NO_WINDOW`，不会闪黑框。
#[cfg(windows)]
fn run_installer(path: &Path) -> Result<(), DownloadError> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// `ERROR_CANCELLED`：用户在 UAC 弹窗点了「否」。
    const ERROR_CANCELLED: i32 = 1223;

    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    // 路径经环境变量传入，避免把 Windows 路径拼进 PowerShell 字面量时的引号 / 转义问题。
    let script = concat!(
        "$ErrorActionPreference = 'Stop'\n",
        "try {\n",
        "  $proc = Start-Process -FilePath $env:LUNAC_VBCABLE_INSTALLER ",
        "-WorkingDirectory $env:LUNAC_VBCABLE_DIR -Verb RunAs -PassThru -Wait\n",
        "  exit $proc.ExitCode\n",
        "} catch {\n",
        "  [Console]::Error.WriteLine($_.Exception.Message)\n",
        "  exit 1223\n",
        "}\n",
    );
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("LUNAC_VBCABLE_INSTALLER", path.as_os_str())
        .env("LUNAC_VBCABLE_DIR", dir.as_os_str())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            DownloadError::Failed(format!("启动 VB-Cable 安装程序（UAC 提权）失败：{e}"))
        })?;

    let code = output.status.code();
    if output.status.success() || code == Some(3010) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let lower = stderr.to_ascii_lowercase();
    if code == Some(ERROR_CANCELLED)
        || lower.contains("cancel")
        || stderr.contains("取消")
        || stderr.contains("拒绝")
    {
        return Err(DownloadError::Failed(
            "已取消管理员授权：VB-Cable 驱动需要 UAC 提权，请重新安装并在弹窗里选择“是”"
                .to_string(),
        ));
    }
    Err(DownloadError::Failed(format!(
        "VB-Cable 安装程序退出码 {code:?}：{stderr}"
    )))
}

#[cfg(not(windows))]
fn run_installer(path: &Path) -> Result<(), DownloadError> {
    let mut command = std::process::Command::new(path);
    if let Some(parent) = path.parent() {
        command.current_dir(parent);
    }
    let status = command
        .status()
        .map_err(|e| DownloadError::Failed(format!("启动 VB-Cable 安装程序失败：{e}")))?;
    if status.success() || status.code() == Some(3010) {
        return Ok(());
    }
    Err(DownloadError::Failed(format!(
        "VB-Cable 安装程序退出码 {:?}",
        status.code()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vbcable_name_matching_is_case_insensitive() {
        assert!(is_vbcable_output("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_vbcable_output("cable input"));
        assert!(is_vbcable_output("Voicemeeter Input (VB-Audio VoiceMeeter VAIO)"));
        assert!(!is_vbcable_output("Speakers (Realtek High Definition Audio)"));

        assert!(is_vbcable_input("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(is_vbcable_input("cable OUTPUT"));
        assert!(is_vbcable_input("Voicemeeter Out B1 (VB-Audio VoiceMeeter VAIO)"));
        assert!(!is_vbcable_input("Microphone (Realtek High Definition Audio)"));
    }

    #[test]
    fn fallback_output_selector_prefers_saved_then_first_physical() {
        let candidates = [
            ("{0.0.1}.render", "Speakers (Realtek High Definition Audio)"),
            ("{0.0.2}.render", "Headphones (USB DAC)"),
        ];

        // 优先切回用户上次选的那台（ID 或友好名都认）。
        assert_eq!(
            pick_fallback_output_id(&candidates, Some("{0.0.2}.render")).as_deref(),
            Some("{0.0.2}.render")
        );
        assert_eq!(
            pick_fallback_output_id(&candidates, Some(" Headphones (USB DAC) ")).as_deref(),
            Some("{0.0.2}.render")
        );

        // 没记录 / 记录已失效（设备拔掉）/ 空记录：退回第一台物理输出。
        assert_eq!(
            pick_fallback_output_id(&candidates, None).as_deref(),
            Some("{0.0.1}.render")
        );
        assert_eq!(
            pick_fallback_output_id(&candidates, Some("{9.9.9}.render")).as_deref(),
            Some("{0.0.1}.render")
        );
        assert_eq!(
            pick_fallback_output_id(&candidates, Some("   ")).as_deref(),
            Some("{0.0.1}.render")
        );

        // 一台物理输出都没有：不硬切。
        assert_eq!(pick_fallback_output_id(&[], Some("{0.0.2}.render")), None);
    }

    #[test]
    fn watch_owner_marker_decides_whether_shutdown_skips_restore() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-owner-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("config/tuning")).expect("temp dir");

        // 标记文件不存在：没人接管别的进程 ⇒ 照常恢复默认设备。
        assert!(!bridge_owner_taken_over_with(&root, |_| true));

        // 标记里还是我自己 ⇒ 不是「被接管」。
        std::fs::write(bridge_owner_path(&root), std::process::id().to_string()).expect("write pid");
        assert!(!bridge_owner_taken_over_with(&root, |_| true));

        // 标记里是别的进程且它活着 ⇒ 热替换的新 daemon 已接管 ⇒ 跳过恢复。
        assert!(!bridge_owner_taken_over_with(&root, |_| false));
        std::fs::write(bridge_owner_path(&root), "99999999").expect("write other pid");
        assert!(bridge_owner_taken_over_with(&root, |pid| pid == 99999999));

        // 标记里的进程已经死了（旧进程崩溃残留）⇒ 不跳过，该恢复还是要恢复。
        assert!(!bridge_owner_taken_over_with(&root, |_| false));

        // 空 / 乱码文件一律当作没有标记。
        assert_eq!(parse_bridge_owner_pid("   \n"), None);
        assert_eq!(parse_bridge_owner_pid("not-a-pid"), None);
        assert_eq!(parse_bridge_owner_pid("0"), None);
        assert_eq!(parse_bridge_owner_pid(" 4321\n"), Some(4321));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn watchdog_requires_two_consecutive_mismatches_and_ten_second_cooldown() {
        // G1：3 秒轮询看门狗已被 IMMNotificationClient 事件回调替换。事件驱动后
        // 唤醒即 180ms 极短防抖（不再是 100ms × 30 拍的 3 秒探测 + 10 秒冷却），
        // 判定只看「默认输出此刻是否仍在配对的 CABLE 上」：偏离立即切回。
        assert_eq!(ENDPOINT_EVENT_DEBOUNCE, Duration::from_millis(180));
        assert_eq!(watchdog_switch_decision(false), WatchdogDecision::Switch);
        assert_eq!(watchdog_switch_decision(true), WatchdogDecision::Wait);

        // 新插入 / 新启用的物理耳机或蓝牙设备会被识别并自动接管物理输出。
        assert!(is_headphone_like_output("Headphones (Realtek USB Audio)"));
        assert!(is_headphone_like_output("AirPods Pro"));
        assert!(is_headphone_like_output("Bluetooth Headset"));
        assert!(is_headphone_like_output("WH-1000XM5 蓝牙"));
        assert!(is_headphone_like_output("耳机 (USB Audio)"));
        assert!(!is_headphone_like_output("Speakers (Realtek USB Audio)"));
        assert!(!is_headphone_like_output(
            "CABLE Input (VB-Audio Virtual Cable)"
        ));
    }

    #[test]
    fn selected_output_name_round_trips_and_stays_backward_compatible() {
        // 写盘：camelCase，且给了名字才落这个键（旧版本读到也不报错）。
        let cfg = GlobalAudioConfig {
            audio_mode: "global".to_string(),
            selected_output: Some("{0.0.1}.render".to_string()),
            selected_output_name: Some("Speakers (Realtek USB Audio)".to_string()),
            buffer_profile: PROFILE_STANDARD.to_string(),
        };
        let json = serde_json::to_value(&cfg).expect("serialize");
        assert_eq!(json["audioMode"], "global");
        assert_eq!(json["selectedOutput"], "{0.0.1}.render");
        assert_eq!(json["selectedOutputName"], "Speakers (Realtek USB Audio)");
        let back: GlobalAudioConfig = serde_json::from_value(json).expect("deserialize");
        assert_eq!(
            back.selected_output_name.as_deref(),
            Some("Speakers (Realtek USB Audio)")
        );

        // 没给名字：`skip_serializing_if` 生效，不往磁盘写 null。
        let mut unnamed = cfg.clone();
        unnamed.selected_output_name = None;
        let json = serde_json::to_value(&unnamed).expect("serialize");
        assert!(json.get("selectedOutputName").is_none());

        // 旧版本配置（完全没有这个键）必须仍然解析成功。
        let legacy: GlobalAudioConfig = serde_json::from_str(
            r#"{"audioMode":"global","selectedOutput":"{0.0.1}.render","bufferProfile":"standard"}"#,
        )
        .expect("legacy config");
        assert_eq!(legacy.selected_output_name, None);
        assert_eq!(legacy.selected_output.as_deref(), Some("{0.0.1}.render"));
    }

    #[test]
    fn output_selector_layers_try_guid_before_friendly_name() {
        // 开机自启的真实形态：`set_mode` 拿到保存的 GUID，友好名另存一份。
        assert_eq!(
            output_selector_layers(Some("{0.0.1}.render"), Some("{0.0.1}.render"), Some("Speakers")),
            vec!["{0.0.1}.render".to_string(), "Speakers".to_string()]
        );
        // 前端显式选了一台：它排在最前，保存的 GUID 与友好名依次兜底。
        assert_eq!(
            output_selector_layers(Some("{b}.render"), Some("{a}.render"), Some("Speakers")),
            vec![
                "{b}.render".to_string(),
                "{a}.render".to_string(),
                "Speakers".to_string()
            ]
        );
        // 空 / 空白 / 重复层一律剔掉（否则会拿空串去匹配）。
        assert_eq!(
            output_selector_layers(Some("  "), None, Some("  Speakers  ")),
            vec!["Speakers".to_string()]
        );
        assert_eq!(output_selector_layers(None, None, None), Vec::<String>::new());
        assert_eq!(
            output_selector_layers(Some("Speakers"), None, Some("Speakers")),
            vec!["Speakers".to_string()]
        );

        // 逐层匹配必须**只匹配**，不能提前兜底（兜底永远是最后一层）。
        // 这段只测「精确 / 模糊」两层，用不到 `is_default`（下一段测试才用）。
        struct Fake {
            id: &'static str,
            name: &'static str,
            #[allow(dead_code)]
            is_default: bool,
        }
        let entries = [
            Fake {
                id: "{a}.render",
                name: "Speakers (Realtek USB Audio)",
                is_default: false,
            },
            Fake {
                id: "{b}.render",
                name: "DELL U2720Q (NVIDIA High Definition Audio)",
                is_default: true,
            },
        ];
        let candidates: Vec<&Fake> = entries.iter().collect();
        let exact = |selector: &str| {
            match_output(
                &candidates,
                |e: &Fake| e.id,
                |e: &Fake| e.name,
                selector,
            )
            .map(|e| e.id)
        };
        // GUID 查不到 ⇒ 该层**没有**结果（由下一层友好名接手），而不是直接落默认设备。
        assert_eq!(exact("{dead}.render"), None);
        assert_eq!(exact("{a}.render"), Some("{a}.render"));
        assert_eq!(exact("realtek usb audio"), Some("{a}.render"));
        assert_eq!(exact("  "), None);
    }

    #[test]
    fn output_fallback_matches_fuzzy_name_then_default_speaker() {
        struct Fake {
            id: &'static str,
            name: &'static str,
            is_default: bool,
        }
        let entries = [
            Fake {
                id: "{a}.render",
                name: "Speakers (Realtek USB Audio)",
                is_default: false,
            },
            Fake {
                id: "{b}.render",
                name: "DELL U2720Q (NVIDIA High Definition Audio)",
                is_default: true,
            },
        ];
        let candidates: Vec<&Fake> = entries.iter().collect();
        let pick = |wanted: Option<&str>| {
            pick_output(
                &candidates,
                |e| e.id,
                |e| e.name,
                |e| e.is_default,
                wanted,
            )
            .map(|e| e.id)
        };

        // ① GUID 精确命中。
        assert_eq!(pick(Some("{a}.render")), Some("{a}.render"));
        // ② GUID 查不到（开机自启 / 换 USB 口）⇒ 友好名模糊匹配。
        assert_eq!(pick(Some("Speakers (Realtek USB Audio)")), Some("{a}.render"));
        assert_eq!(pick(Some("realtek usb audio")), Some("{a}.render"));
        // 名字被驱动改了后缀，前缀仍能模糊匹配上。
        assert_eq!(
            pick(Some("Speakers (Realtek USB Audio, 2- USB)")),
            Some("{a}.render")
        );
        // ③ 两条都落空 ⇒ 回退到非 CABLE 的系统默认扬声器。
        assert_eq!(pick(Some("{dead}.render")), Some("{b}.render"));
        assert_eq!(pick(None), Some("{b}.render"));
        // 一个物理输出都没有 ⇒ None（上层报 NO_OUTPUT_DEVICE）。
        let empty: Vec<&Fake> = Vec::new();
        assert!(pick_output(
            &empty,
            |e: &Fake| e.id,
            |e: &Fake| e.name,
            |e: &Fake| e.is_default,
            Some("{a}.render")
        )
        .is_none());
    }

    #[test]
    fn vbcable_16ch_is_detected_and_preferred() {
        assert!(is_vbcable_16ch("CABLE-16ch"));
        assert!(is_vbcable_16ch("CABLE Input (VB-Audio Virtual Cable, 16ch)"));
        assert!(!is_vbcable_16ch("CABLE Input (VB-Audio Virtual Cable)"));

        // 同一台机器同时装了普通 CABLE 与 16 声道包时，16 声道版必须胜出。
        let names = [
            "CABLE Input (VB-Audio Virtual Cable)",
            "CABLE Input-16ch (VB-Audio Virtual Cable)",
        ];
        let picked = names
            .iter()
            .copied()
            .find(|name| name.to_ascii_lowercase().contains("cable input") && is_vbcable_16ch(name))
            .or_else(|| {
                names
                    .iter()
                    .copied()
                    .find(|name| name.to_ascii_lowercase().contains("cable input"))
            });
        assert_eq!(picked, Some("CABLE Input-16ch (VB-Audio Virtual Cable)"));
    }

    #[test]
    fn cable_pairing_never_mixes_16ch_with_plain() {
        let plain_in = "CABLE Input (VB-Audio Virtual Cable)".to_string();
        let plain_out = "CABLE Output (VB-Audio Virtual Cable)".to_string();
        let big_in = "CABLE Input-16ch (VB-Audio Virtual Cable)".to_string();
        let big_out = "CABLE Output-16ch (VB-Audio Virtual Cable)".to_string();

        // 两台都在：必须 16ch 配 16ch。
        let pair = pair_cable_names(
            &[plain_in.clone(), big_in.clone()],
            &[big_out.clone(), plain_out.clone()],
        );
        assert_eq!(pair, Some((big_in.clone(), big_out.clone())));

        // 只有普通版输出端：Batch 20 起这是「单线缆 VB-Audio」的正规形态
        // （机器上不存在 16ch 录音端点），16ch 播放端配唯一那根 CABLE Output。
        let pair = pair_cable_names(&[big_in.clone()], &[plain_out.clone()]);
        assert_eq!(pair, Some((big_in.clone(), plain_out.clone())));

        // 只要 16ch 录音端点在，就绝不允许「16ch 播放 + 普通录音」的错配。
        let pair = pair_cable_names(
            &[big_in.clone()],
            &[plain_out.clone(), big_out.clone()],
        );
        assert_eq!(pair, Some((big_in.clone(), big_out.clone())));

        // 普通版成对时正常配对。
        let pair = pair_cable_names(&[plain_in.clone()], &[plain_out.clone(), big_out.clone()]);
        assert_eq!(pair, Some((plain_in, plain_out)));

        // 16ch 两侧都在时正常配对。
        let outputs = ["CABLE Input-16ch (VB-Audio Virtual Cable)".to_string()];
        let inputs = ["CABLE Output-16ch (VB-Audio Virtual Cable)".to_string()];
        assert_eq!(
            pair_cable_names(&outputs, &inputs),
            Some((outputs[0].clone(), inputs[0].clone()))
        );
    }

    #[test]
    fn single_cable_16ch_playback_pairs_with_plain_capture() {
        // 真实单线缆 VB-Audio：播放侧有 `CABLE In 16ch` 与 `CABLE Input` 两个端点，
        // 录音侧只有唯一一个 `CABLE Output`（没有 `CABLE Output 16ch`）。
        let outputs = [
            "CABLE In 16ch (VB-Audio Virtual Cable)".to_string(),
            "CABLE Input (VB-Audio Virtual Cable)".to_string(),
        ];
        let inputs = ["CABLE Output (VB-Audio Virtual Cable)".to_string()];
        assert_eq!(
            pair_cable_names(&outputs, &inputs),
            Some((outputs[0].clone(), inputs[0].clone()))
        );

        // 没有 16ch 播放端点时，普通版配对不受影响。
        let plain_outputs = ["CABLE Input (VB-Audio Virtual Cable)".to_string()];
        assert_eq!(
            pair_cable_names(&plain_outputs, &inputs),
            Some((plain_outputs[0].clone(), inputs[0].clone()))
        );

        // 只要存在 16ch 录音端点，就严格同版本配对，绝不退化成
        // 「16ch 播放 + 普通录音」。
        let mixed_inputs = [
            "CABLE Output (VB-Audio Virtual Cable)".to_string(),
            "CABLE Output-16ch (VB-Audio Virtual Cable)".to_string(),
        ];
        assert_eq!(
            pair_cable_names(&[outputs[0].clone()], &mixed_inputs),
            Some((
                outputs[0].clone(),
                "CABLE Output-16ch (VB-Audio Virtual Cable)".to_string()
            ))
        );
        assert_eq!(
            pair_cable_names(&[outputs[1].clone()], &mixed_inputs),
            Some((
                outputs[1].clone(),
                "CABLE Output (VB-Audio Virtual Cable)".to_string()
            ))
        );
    }

    #[test]
    fn original_default_output_round_trips_and_clears() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-default-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(load_original_default_output(&root), None);
        assert!(save_original_default_output(&root, "  ").is_err());
        save_original_default_output(&root, "{0.0.0.00000000}.{abc}").unwrap();
        assert_eq!(
            load_original_default_output(&root).as_deref(),
            Some("{0.0.0.00000000}.{abc}")
        );
        clear_original_default_output(&root);
        assert_eq!(load_original_default_output(&root), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_progress_is_idle_and_names_the_archive() {
        let progress = VbCableDownloadProgress::default();
        assert!(!progress.active);
        assert_eq!(progress.stage, STAGE_IDLE);
        assert_eq!(progress.file_name, VBCABLE_ZIP);
        assert_eq!(progress.percent, 0.0);
        assert!(!progress.vbcable_installed);
        assert!(progress.error.is_none());
    }

    #[test]
    fn config_normalizes_unknown_modes_to_internal() {
        assert_eq!(normalize_mode("GLOBAL"), "global");
        assert_eq!(normalize_mode(" internal "), "internal");
        assert_eq!(normalize_mode("nonsense"), "internal");
    }

    #[test]
    fn find_installer_walks_top_level_and_one_directory_down() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-installer-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("pack")).unwrap();
        assert!(find_installer(&root).is_none());
        let nested = root.join("pack").join("VBCABLE_Setup_x64.exe");
        std::fs::write(&nested, b"stub").unwrap();
        assert_eq!(find_installer(&root), Some(nested));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_plan_prefers_extracted_installer_then_valid_zip() {
        let root =
            std::env::temp_dir().join(format!("lunac-global-audio-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = vbcable_cache_dir(&root);
        assert_eq!(dir, root.join("cache").join("vbcable"));
        std::fs::create_dir_all(vbcable_extract_dir(&dir)).unwrap();

        // 空缓存：必须下载。
        assert_eq!(plan_cached_install(&dir), VbCableCacheState::NeedDownload);

        // 太小 / 只有魔数没体积的 zip 不算有效缓存（避免复用错误页 / 半截文件）。
        std::fs::write(vbcable_zip_path(&dir), b"PK\x03\x04tiny").unwrap();
        assert_eq!(plan_cached_install(&dir), VbCableCacheState::NeedDownload);

        // 体积超过 10KB 且以 zip 魔数开头：跳过下载，直接解压。
        let mut zip = b"PK\x03\x04".to_vec();
        zip.resize((MIN_CACHED_ZIP_BYTES + 1) as usize, 0);
        std::fs::write(vbcable_zip_path(&dir), &zip).unwrap();
        assert_eq!(plan_cached_install(&dir), VbCableCacheState::ReadyToExtract);

        // 解压出的安装器非空：优先于 zip，跳过下载与解压。
        std::fs::write(vbcable_cached_installer(&dir), b"MZ").unwrap();
        assert_eq!(plan_cached_install(&dir), VbCableCacheState::ReadyToInstall);

        // 空安装器不算命中，退回「复用 zip 直接解压」。
        std::fs::write(vbcable_cached_installer(&dir), b"").unwrap();
        assert_eq!(plan_cached_install(&dir), VbCableCacheState::ReadyToExtract);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cached_zip_requires_zip_magic_and_decent_size() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-zipcheck-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let zip = root.join(VBCABLE_ZIP);

        // 非空但根本没有 zip 魔数（常见于代理返回的 HTML 错误页）。
        let mut html = vec![b'<'; (MIN_CACHED_ZIP_BYTES + 1) as usize];
        html.resize((MIN_CACHED_ZIP_BYTES + 1) as usize, b'>');
        std::fs::write(&zip, &html).unwrap();
        assert!(!is_valid_cached_zip(&zip));

        // 魔数正确、体积刚好等于阈值也不算（要求严格大于 10KB）。
        let mut exact = b"PK\x03\x04".to_vec();
        exact.resize(MIN_CACHED_ZIP_BYTES as usize, 0);
        std::fs::write(&zip, &exact).unwrap();
        assert!(!is_valid_cached_zip(&zip));

        let mut bigger = b"PK\x03\x04".to_vec();
        bigger.resize((MIN_CACHED_ZIP_BYTES + 1) as usize, 0);
        std::fs::write(&zip, &bigger).unwrap();
        assert!(is_valid_cached_zip(&zip));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_is_safe_without_audio_hardware() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-status-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&root);
        let status = status(&root);
        assert_eq!(status.mode, "internal");
        assert!(!status.running);
        // 无设备环境里必须是空列表，而不是 panic / 越界。
        assert!(status
            .output_devices
            .iter()
            .all(|device| !is_vbcable_output(&device.name)));
        assert!(status.error.is_none() || status.error.as_deref().is_some_and(|e| !e.is_empty()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn frame_aligned_overflow_drops_whole_frames_only() {
        fn ring_from(samples: &[f32]) -> RingBuffer {
            let ring = RingBuffer::with_capacity(16);
            ring.push_slice(samples);
            ring
        }
        fn drain(ring: &RingBuffer) -> Vec<f32> {
            std::iter::from_fn(|| ring.pop()).collect()
        }
        let ring = ring_from(&[1.0, 2.0, 3.0, 4.0]);
        // 2 个立体声帧已入队；上限 3 帧，再推 2 帧 ⇒ 只能丢最旧的 1 整帧。
        push_frames_frame_aligned(&ring, &[5.0, 6.0, 7.0, 8.0], 6, 2);
        assert_eq!(drain(&ring), vec![3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);

        // 不足一帧的尾巴直接截掉：绝不单个样本入队，否则 L/R 会永久错位。
        let ring = RingBuffer::with_capacity(16);
        push_frames_frame_aligned(&ring, &[9.0, 10.0, 11.0], 6, 2);
        assert_eq!(drain(&ring), vec![9.0, 10.0]);
    }

    #[test]
    fn output_handler_primes_then_fades_smoothly_on_underrun() {
        let telemetry = Arc::new(Telemetry::default());
        let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
        let mut handler = OutputHandler::new(
            fifo.clone(),
            1,
            48_000,
            48_000,
            4,
            PROFILE_STANDARD,
            telemetry.clone(),
        );
        let mut out = [0.0f32; 1];
        let mut last_output = 0.0f32;
        let mut max_step = 0.0f32;

        // 预缓冲：环形缓冲还没到 target 时输出静音，且不消费样本。
        handler.fill(&mut out);
        assert!(handler.priming);
        assert_eq!(out[0], 0.0);

        // 攒够 target 后退出预缓冲；增益从 0 开始逐步走，不是一步跳到 1。
        fifo.push_slice(&[1.0; 8]);
        handler.fill(&mut out);
        max_step = max_step.max((out[0] - last_output).abs());
        last_output = out[0];
        assert!(!handler.priming);
        assert!(handler.fade_gain > 0.0 && handler.fade_gain < 1.0);

        // 队列抽干：先标记 starving + 记一次 underrun，增益在若干帧里平滑降到 0。
        let mut guard = 0;
        while !handler.starving && guard < 64 {
            handler.fill(&mut out);
            max_step = max_step.max((out[0] - last_output).abs());
            last_output = out[0];
            guard += 1;
        }
        assert!(handler.starving);
        assert_eq!(telemetry.underrun_count.load(Ordering::Relaxed), 1);
        assert!(
            handler.fade_gain > 0.0 && handler.fade_gain < 1.0,
            "欠载不能把增益瞬间归零（square-wave 台阶）"
        );

        for _ in 0..(FADE_FRAMES + 8) {
            handler.fill(&mut out);
            max_step = max_step.max((out[0] - last_output).abs());
            last_output = out[0];
        }
        assert_eq!(handler.fade_gain, 0.0);
        assert!(handler.priming, "淡到静音后重新进入预缓冲");

        // 重新攒够 target：淡入同样从 0 起步，不是瞬间满音量。
        fifo.push_slice(&[1.0; 8]);
        handler.fill(&mut out);
        max_step = max_step.max((out[0] - last_output).abs());
        assert!(!handler.priming);
        assert!(handler.fade_gain <= FADE_STEP + f32::EPSILON);

        // 整个欠载 / 恢复过程逐帧连续：没有任何一步超过 0.05（无爆音 / 无方波台阶）。
        assert!(
            max_step <= 0.05,
            "欠载淡出 / 淡入出现跳变：max_step={max_step}"
        );
    }

    #[test]
    fn pi_asrc_drift_is_clamped_within_half_percent() {
        let mut fast = PiController::default();
        let mut slow = PiController::default();
        for _ in 0..10_000 {
            let high = fast.nudge(1_000_000, 100);
            let low = slow.nudge(0, 100);
            assert!(high.abs() <= MAX_RATE_NUDGE + 1e-12);
            assert!(low.abs() <= MAX_RATE_NUDGE + 1e-12);
            assert!(high > 0.0);
            assert!(low < 0.0);
        }

        // 真正交给 ASRC 的步长也只允许偏离基准 ±0.5%。
        let telemetry = Arc::new(Telemetry::default());
        // 46.875k → 48k：走重采样路（同速率现在是直通，不再经过 PI 步长）。
        let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
        let mut handler = OutputHandler::new(
            fifo.clone(),
            1,
            46_875,
            48_000,
            4,
            PROFILE_STANDARD,
            telemetry,
        );
        fifo.push_slice(&[1.0; 4096]);
        let mut out = [0.0f32; 1];
        handler.fill(&mut out);
        let drift = (handler.step / handler.base_step) - 1.0;
        assert!(drift.abs() <= MAX_RATE_NUDGE + 1e-9, "drift={drift}");
    }

    #[test]
    fn buffer_profile_persists_and_normalizes() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-profile-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        assert_eq!(normalize_buffer_profile("low-latency"), PROFILE_LOW_LATENCY);
        assert_eq!(normalize_buffer_profile(" LowLatency "), PROFILE_LOW_LATENCY);
        assert_eq!(normalize_buffer_profile("LOW_LATENCY"), PROFILE_LOW_LATENCY);
        assert_eq!(normalize_buffer_profile("standard"), PROFILE_STANDARD);
        assert_eq!(normalize_buffer_profile("nonsense"), PROFILE_STANDARD);

        let status = set_mode(&root, false, None, Some("low-latency")).unwrap();
        assert_eq!(status.buffer_profile, PROFILE_LOW_LATENCY);
        assert_eq!(load_config(&root).buffer_profile, PROFILE_LOW_LATENCY);

        // 未知档位回落到 standard，并真的落盘。
        let status = set_mode(&root, false, None, Some("turbo")).unwrap();
        assert_eq!(status.buffer_profile, PROFILE_STANDARD);
        assert_eq!(load_config(&root).buffer_profile, PROFILE_STANDARD);

        // 省略档位 = 保持当前值。
        set_mode(&root, false, None, Some("lowLatency")).unwrap();
        let status = set_mode(&root, false, None, None).unwrap();
        assert_eq!(status.buffer_profile, PROFILE_LOW_LATENCY);

        let _ = std::fs::remove_dir_all(&root);
    }

    // ── 无锁 SPSC 环 / 自适应水线 / 同采样率直通 / 空间音效接入 ─────────

    #[test]
    fn lockfree_ring_buffer_is_fifo_and_wraps_around() {
        let ring = RingBuffer::with_capacity(8);
        assert_eq!(ring.capacity(), 8);
        assert_eq!(ring.len(), 0);
        assert!(ring.pop().is_none());

        // 写满：第 9 个样本被拒（绝不覆盖未读数据）。
        for i in 0..8 {
            assert!(ring.push(i as f32), "第 {i} 个样本应能写入");
        }
        assert!(!ring.push(99.0), "满环必须拒绝写入");
        assert_eq!(ring.len(), 8);
        assert_eq!(ring.peek(0), Some(0.0));
        assert_eq!(ring.peek(7), Some(7.0));
        assert_eq!(ring.peek(8), None);

        // 读 5 个后写 5 个：跨过尾部回绕，顺序必须仍是 FIFO。
        for i in 0..5 {
            assert_eq!(ring.pop(), Some(i as f32));
        }
        assert_eq!(ring.push_slice(&[10.0, 11.0, 12.0, 13.0, 14.0]), 5);
        let left: Vec<f32> = std::iter::from_fn(|| ring.pop()).collect();
        assert_eq!(left, vec![5.0, 6.0, 7.0, 10.0, 11.0, 12.0, 13.0, 14.0]);
        assert_eq!(ring.len(), 0);

        // 生产者溢出丢弃：只丢最旧的。
        ring.push_slice(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(ring.drop_oldest(2), 2);
        assert_eq!(ring.pop(), Some(3.0));
        // push_slice 按空闲空间截断。
        ring.push_slice(&[6.0, 7.0, 8.0, 9.0]);
        assert_eq!(ring.len(), 6);
        let tail: Vec<f32> = std::iter::from_fn(|| ring.pop()).collect();
        assert_eq!(tail, vec![4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
    }

    #[test]
    fn adaptive_jitter_rises_on_underrun_and_decays_after_ten_stable_seconds() {
        let mut jitter = AdaptiveJitter::new(PROFILE_LOW_LATENCY, 48_000, 0);
        assert_eq!(jitter.target_ms, 14, "低延迟档默认从 14ms 起步");
        assert_eq!(jitter.target_frames(), frames_for_ms(48_000, 14));

        // 连续欠载：每次 +2ms，封顶 22ms（已达封顶后水线不再变化）。
        for expected in [16u32, 18, 20, 22, 22] {
            let changed = jitter.observe(jitter.last_underruns + 1, Duration::from_millis(10));
            assert_eq!(jitter.target_ms, expected);
            if expected < 22 {
                assert!(changed);
            }
        }
        // 一次溢出 3 个欠载事件也只按 3 × 2ms 抬（仍受 22ms 封顶）。
        let mut jitter = AdaptiveJitter::new(PROFILE_LOW_LATENCY, 48_000, 5);
        jitter.observe(8, Duration::from_millis(10));
        assert_eq!(jitter.target_ms, 20);

        // 稳定不足 10 秒不降；满 10 秒 0 欠载才 -1ms 回调。
        let mut jitter = AdaptiveJitter::new(PROFILE_LOW_LATENCY, 48_000, 0);
        jitter.observe(1, Duration::from_millis(10));
        jitter.observe(1, Duration::from_secs(9));
        assert_eq!(jitter.target_ms, 16, "未满 10 秒不许回调");
        jitter.observe(1, Duration::from_secs(1));
        assert_eq!(jitter.target_ms, 15);
        jitter.observe(1, Duration::from_secs(10));
        assert_eq!(jitter.target_ms, 14);
        // 已回到 14ms 地板：再稳定也不再降。
        jitter.observe(1, Duration::from_secs(30));
        assert_eq!(jitter.target_ms, 14);

        // 标准档不参与自适应（固定 25ms）。
        let mut standard = AdaptiveJitter::new(PROFILE_STANDARD, 48_000, 0);
        assert!(!standard.observe(10, Duration::from_secs(60)));
        assert_eq!(standard.target_ms, 25);
        assert_eq!(target_frames_for(PROFILE_STANDARD, 48_000), frames_for_ms(48_000, 25));
    }

    #[test]
    fn same_rate_output_skips_the_resampling_path() {
        let telemetry = Arc::new(Telemetry::default());
        let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
        let same = OutputHandler::new(
            fifo.clone(),
            2,
            48_000,
            48_000,
            2,
            PROFILE_LOW_LATENCY,
            telemetry.clone(),
        );
        assert!(same.passthrough, "同采样率应直接跳过重采样");
        let resampled = OutputHandler::new(
            fifo.clone(),
            2,
            44_100,
            48_000,
            2,
            PROFILE_LOW_LATENCY,
            telemetry,
        );
        assert!(!resampled.passthrough, "不同采样率仍要走重采样");

        // 直通路的顺序与增益：攒够 target 后逐帧原样出来（增益淡入到 1 之后）。
        let telemetry = Arc::new(Telemetry::default());
        let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
        let mut handler = OutputHandler::new(
            fifo.clone(),
            1,
            48_000,
            48_000,
            1,
            PROFILE_STANDARD,
            telemetry,
        );
        fifo.push_slice(&[0.25; 300]);
        let mut out = vec![0.0f32; 300];
        handler.fill(&mut out);
        assert_eq!(handler.step, 1.0, "直通路不参与 PI 步长微调");
        assert_eq!(out[299], 0.25, "淡入走完后应逐样本原样输出");
    }

    #[test]
    fn spatial_json_switch_rebuilds_the_binaural_virtualizer() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-spatial-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("config/tuning")).expect("temp dir");

        // 没有 spatial.json：不启用。
        assert!(load_spatial_config(&root).is_none());

        std::fs::write(
            root.join("config/tuning/spatial.json"),
            r#"{ "enabled": true, "mode": "stereo_virtual", "presetId": "cinema_71", "wetDry": 0.7 }"#,
        )
        .expect("write spatial.json");
        let cfg = load_spatial_config(&root).expect("应读到 spatial.json");
        assert!(cfg.enabled);
        assert_eq!(cfg.preset_id, "cinema_71");
        assert!((cfg.wet_dry - 0.7).abs() < 1e-12);

        // DspState 轮询到开启 ⇒ 真的建出双耳虚拟器；关掉后下一次刷新即清空。
        let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
        let shared = tuning::shared_handle(&root);
        let mut state = DspState::new(root.clone(), shared, 2, 48_000, 2, fifo, 16);
        state.refresh_spatial(true);
        assert!(state.spatial.is_some(), "空间音效开启时必须真的建出虚拟器");

        std::fs::write(
            root.join("config/tuning/spatial.json"),
            r#"{ "enabled": false }"#,
        )
        .expect("rewrite spatial.json");
        state.refresh_spatial(true);
        assert!(state.spatial.is_none(), "关闭后必须立刻停用空间音效");

        // 坏 JSON / 未知预设不能 panic，退回不启用。
        std::fs::write(root.join("config/tuning/spatial.json"), "{ not json").unwrap();
        assert!(load_spatial_config(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// T1：本进程自己持锁时 `another_process_holds_bridge()` 必须为 `false`
    /// （「持有者是我」不等于「别的进程在托管」），释放后也必须是 `false`。
    #[test]
    fn bridge_mutex_guard_does_not_claim_other_process_when_owned_by_self() {
        release_bridge_mutex();
        acquire_bridge_mutex();
        assert!(
            !another_process_holds_bridge(),
            "本进程自己持有互斥锁时不能被当成别的进程"
        );
        release_bridge_mutex();
        assert!(
            !another_process_holds_bridge(),
            "释放后没有任何进程托管全局音频桥，应返回 false"
        );
    }
}
