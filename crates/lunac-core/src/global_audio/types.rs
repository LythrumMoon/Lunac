//! 对外 DTO：设备、状态、错误与驱动下载进度。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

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
    /// 真实协商到的采集声道数（多声道虚拟声卡 7.1 采集时为 8）。
    #[serde(default)]
    pub input_channels: u32,
    /// 真实协商到的输出声道数。
    #[serde(default)]
    pub output_channels: u32,
    /// 防游戏开麦时 Windows 通信自动压低 80% 音量。
    #[serde(default)]
    pub anti_ducking: bool,
    /// DAC 直通优化开关。
    #[serde(default)]
    pub dac_direct: bool,
    /// 当前系统默认录音设备友好名（探测失败时为 `None`）。
    #[serde(default)]
    pub default_capture_device: Option<String>,
    /// 麦克风 / 蓝牙风险提示文案。
    #[serde(default)]
    pub mic_risk_warning: Option<String>,
    /// 物理输出或默认录音涉及蓝牙耳机 / Hands-Free。
    #[serde(default)]
    pub bluetooth_hfp_risk: bool,
    /// VB-Cable 注册表声明的内部采样率（`VBAudioCableWDM_SR`，未知时为 `None`）。
    #[serde(default)]
    pub vbcable_internal_rate: Option<u32>,
    /// 虚拟声卡内部采样率与系统端点不一致时的明确告警文案。
    #[serde(default)]
    pub sample_rate_mismatch_warning: Option<String>,
}

/// `set_global_mode` 的失败原因（`code` 直接进 HTTP 响应）。
#[derive(Debug, Clone)]
pub struct GlobalAudioError {
    pub code: String,
    pub error: String,
}

impl GlobalAudioError {
    pub(super) fn new(code: &str, error: impl Into<String>) -> Self {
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
