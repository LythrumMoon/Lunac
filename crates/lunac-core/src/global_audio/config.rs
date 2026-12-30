//! `global_audio.json` / 默认输出记录持久化，以及模式与缓冲档位归一化。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GlobalAudioConfig {
    pub(super) audio_mode: String,
    pub(super) selected_output: Option<String>,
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
    pub(super) selected_output_name: Option<String>,
    pub(super) buffer_profile: String,
    /// 防游戏开麦时 Windows 通信自动压低 80% 音量（默认开启）。
    #[serde(rename = "antiDucking", default = "default_anti_ducking")]
    pub(super) anti_ducking: bool,
    /// DAC 直通优化：优先低抖动定长小包 + 原生采样率 F32 直传（默认关闭）。
    #[serde(rename = "dacDirect", default = "default_dac_direct")]
    pub(super) dac_direct: bool,
}

fn default_anti_ducking() -> bool {
    true
}

fn default_dac_direct() -> bool {
    false
}

impl Default for GlobalAudioConfig {
    fn default() -> Self {
        Self {
            audio_mode: "internal".to_string(),
            selected_output: None,
            selected_output_name: None,
            buffer_profile: PROFILE_STANDARD.to_string(),
            anti_ducking: default_anti_ducking(),
            dac_direct: default_dac_direct(),
        }
    }
}

pub(super) fn config_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "global_audio.json")
}

pub(super) fn load_config(root: &Path) -> GlobalAudioConfig {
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

pub(super) fn save_config(root: &Path, cfg: &GlobalAudioConfig) -> Result<(), String> {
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

pub(super) const DEFAULT_OUTPUT_FILE: &str = "global-audio-default.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct SavedDefaultOutput {
    /// 原始的物理输出 endpoint ID（`IMMDeviceEnumerator` 的真实 device ID）。
    pub(super) endpoint_id: String,
    /// 友好名（只用于日志 / 回退时按名字再找一次）。
    pub(super) name: String,
}

impl Default for SavedDefaultOutput {
    fn default() -> Self {
        Self {
            endpoint_id: String::new(),
            name: String::new(),
        }
    }
}

pub(super) fn default_output_path(root: &Path) -> PathBuf {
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

pub(super) fn normalize_mode(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("global") {
        "global".to_string()
    } else {
        "internal".to_string()
    }
}

pub(super) fn normalize_buffer_profile(raw: &str) -> String {
    let value = raw.trim().to_ascii_lowercase().replace('-', "_");
    match value.as_str() {
        "low_latency" | "lowlatency" => PROFILE_LOW_LATENCY.to_string(),
        _ => PROFILE_STANDARD.to_string(),
    }
}

/// 某个档位在给定采样率下的目标填充帧数（环形缓冲里存的是采集侧帧）。
pub(super) fn target_frames_for(profile: &str, rate: u32) -> usize {
    let ms = if normalize_buffer_profile(profile) == PROFILE_LOW_LATENCY {
        LOW_LATENCY_TARGET_MS
    } else {
        STANDARD_TARGET_MS
    };
    frames_for_ms(rate, ms)
}

/// 某个档位允许的最大填充帧数，超过就整帧丢弃。
pub(super) fn max_frames_for(profile: &str, rate: u32) -> usize {
    let ms = if normalize_buffer_profile(profile) == PROFILE_LOW_LATENCY {
        LOW_LATENCY_MAX_MS
    } else {
        STANDARD_MAX_MS
    };
    frames_for_ms(rate, ms)
}

pub(super) fn frames_for_ms(rate: u32, ms: u32) -> usize {
    ((rate.max(1) as u64 * ms as u64) / 1_000).max(1) as usize
}

// ── 桥线程 ───────────────────────────────────────────────────────────
