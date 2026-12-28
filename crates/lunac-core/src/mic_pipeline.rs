// ── 独立麦克风链 / 音效板 / 声纹 / 变声（第四阶段 A2–A4 的控制面）────
//
// 这个模块只做三件事：
//   1. 把 A1–A4 的配置持久化到 `<root>/config/*.json`；
//   2. 把「输入 / 输出虚拟通道」的冲突检测做成**可单测的纯函数**，并在
//      麦克风激活时真正拦截（`channelConflict` + 中文 `conflictReason`）；
//   3. 提供音效板播放状态机与声纹录入会话，让有麦 / 无麦环境（CI）都能跑。
//
// 音频算法全部在 `tuning_engine::spatial` / `tuning_engine::voice_dsp`，
// 这里不复制 DSP。设备枚举复用 `global_audio` 同一套 `rodio::cpal`。
//
// **通道隔离铁律**：麦克风输出（CABLE Input）和全局输出回环绝不能共用同一条
// VB-Cable，否则游戏语音会串进系统音乐。`detect_channel_conflict` 是唯一的
// 判定入口，`set_mic_config` 在启用时遇到冲突直接拒绝写盘。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{FromSample, Sample, SizedSample};
use rodio::Source;

use tuning_engine::spatial::{
    SpatialConfig, SpatialMode, SpatialVirtualizer, HrirPresetInfo,
};
use tuning_engine::voice_dsp::{
    cosine_similarity, extract_embedding, DenoiseLevel, MicDspChain, MicDspConfig, VoiceFxPreset,
    VoiceFxProcessor, VoiceprintGate, VoiceprintMode, VOICEPRINT_MIN_SNR_DB,
    VOICEPRINT_MIN_SPEECH_SECS,
};

use crate::global_audio;

// ── 路径 / 通用 JSON 读写 ────────────────────────────────────────────

fn spatial_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "spatial.json")
}

fn mic_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "mic_pipeline.json")
}

fn soundboard_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "soundboard.json")
}

fn voiceprint_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "voiceprint.json")
}

fn voice_fx_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "voice_fx.json")
}

fn hrir_dir(root: &Path) -> PathBuf {
    root.join("cache").join("hrir")
}

/// 可选重模型（声纹 / TSE / RVC）的缓存目录。当前纯 Rust 路径不读它，
/// 但下载器 / 未来 ONNX 后端按需落盘时统一用这个位置。
pub fn audio_models_dir(root: &Path) -> PathBuf {
    root.join("cache").join("models").join("audio")
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

fn pick<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| value.get(*key))
}

fn get_str(value: &Value, keys: &[&str]) -> Option<String> {
    pick(value, keys)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn get_bool(value: &Value, keys: &[&str]) -> Option<bool> {
    pick(value, keys).and_then(Value::as_bool)
}

fn get_f32(value: &Value, keys: &[&str]) -> Option<f32> {
    pick(value, keys).and_then(Value::as_f64).map(|v| v as f32)
}

fn get_u32(value: &Value, keys: &[&str]) -> Option<u32> {
    pick(value, keys)
        .and_then(Value::as_u64)
        .map(|v| v.min(u32::MAX as u64) as u32)
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// ═════════════════════════════════════════════════════════════════════
// A1：空间音效
// ═════════════════════════════════════════════════════════════════════

pub fn load_spatial(root: &Path) -> SpatialConfig {
    read_json(&spatial_path(root)).unwrap_or_default()
}

fn spatial_value(config: &SpatialConfig) -> Value {
    json!({
        "enabled": config.enabled,
        "mode": config.mode.as_str(),
        "presetId": config.preset_id,
        "preset_id": config.preset_id,
        "hrirPath": config.hrir_path,
        "hrir_path": config.hrir_path,
        "wetDry": config.wet_dry,
        "wet_dry": config.wet_dry,
    })
}

fn custom_hrir_presets(root: &Path) -> Vec<HrirPresetInfo> {
    let dir = hrir_dir(root);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_wav = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("wav"))
            .unwrap_or(false);
        if !is_wav {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("hrir")
            .to_string();
        out.push(HrirPresetInfo {
            id: format!("hrir:{}", stem.to_ascii_lowercase()),
            name: stem,
            builtin: false,
            taps: 0,
            description: "自定义 HRIR（来自 cache/hrir）".to_string(),
            path: Some(path.to_string_lossy().into_owned()),
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// `GET /api/tuning/spatial/presets` 的数据源。
pub fn spatial_presets(root: &Path) -> Value {
    let mut presets: Vec<HrirPresetInfo> = SpatialVirtualizer::builtin_presets();
    presets.extend(custom_hrir_presets(root));
    json!({
        "ok": true,
        "presets": presets,
        "modes": [SpatialMode::StereoVirtual.as_str(), SpatialMode::Native71.as_str()],
        "config": spatial_value(&load_spatial(root)),
        "hrirDir": hrir_dir(root).to_string_lossy(),
    })
}

/// `POST /api/tuning/spatial/config`。
pub fn set_spatial_config(root: &Path, body: &Value) -> Result<Value, String> {
    let mut config = load_spatial(root);
    if let Some(enabled) = get_bool(body, &["enabled"]) {
        config.enabled = enabled;
    }
    if let Some(raw) = get_str(body, &["mode"]) {
        config.mode = SpatialMode::parse(&raw)
            .ok_or_else(|| format!("未知空间模式：{raw}（可选 stereo_virtual / native_71）"))?;
    }
    if let Some(raw) = get_str(body, &["presetId", "preset_id"]) {
        if !raw.trim().is_empty() {
            config.preset_id = raw.trim().to_string();
            // 自定义 HRIR 只给 id 时，从 cache/hrir 扫描结果里补齐真实路径；
            // 切回内置预设则清掉旧路径，避免「预设已换、HRIR 还挂着」。
            if get_str(body, &["hrirPath", "hrir_path"]).is_none() {
                let custom = custom_hrir_presets(root)
                    .into_iter()
                    .find(|preset| preset.id == config.preset_id);
                config.hrir_path = if SpatialVirtualizer::has_builtin(&config.preset_id) {
                    None
                } else {
                    custom.and_then(|preset| preset.path)
                };
            }
        }
    }
    if let Some(raw) = get_str(body, &["hrirPath", "hrir_path"]) {
        let trimmed = raw.trim();
        config.hrir_path = if trimmed.is_empty() {
            None
        } else {
            let path = Path::new(trimmed);
            if !path.is_file() {
                return Err(format!("HRIR 文件不存在：{trimmed}"));
            }
            Some(trimmed.to_string())
        };
    }
    if let Some(wet) = get_f32(body, &["wetDry", "wet_dry"]) {
        if !(0.0..=1.0).contains(&wet) {
            return Err("wetDry 必须在 0.0–1.0 之间".to_string());
        }
        config.wet_dry = wet as f64;
    }

    // 真正构造一次虚拟器：HRIR 解析失败 / 采样率不支持在这里就拦住。
    SpatialVirtualizer::new(&config, 48_000.0)?;
    write_json(&spatial_path(root), &config)?;
    Ok(json!({ "ok": true, "config": spatial_value(&config) }))
}

// ═════════════════════════════════════════════════════════════════════
// A2：麦克风链 / 设备 / 通道冲突
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MicConfig {
    pub enabled: bool,
    pub input_device: String,
    pub virtual_output_device: String,
    pub denoise_level: DenoiseLevel,
    pub noise_gate_db: f32,
    pub gain_db: f32,
}

impl Default for MicConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            input_device: String::new(),
            virtual_output_device: String::new(),
            denoise_level: DenoiseLevel::Off,
            noise_gate_db: -45.0,
            gain_db: 0.0,
        }
    }
}

pub fn load_mic(root: &Path) -> MicConfig {
    read_json(&mic_path(root)).unwrap_or_default()
}

fn mic_value(config: &MicConfig) -> Value {
    json!({
        "enabled": config.enabled,
        "inputDevice": config.input_device,
        "input_device": config.input_device,
        "virtualOutputDevice": config.virtual_output_device,
        "virtual_output_device": config.virtual_output_device,
        "denoiseLevel": config.denoise_level.as_str(),
        "denoise_level": config.denoise_level.as_str(),
        "noiseGateDb": config.noise_gate_db,
        "noise_gate_db": config.noise_gate_db,
        "gainDb": config.gain_db,
        "gain_db": config.gain_db,
    })
}

struct DeviceSnapshot {
    physical_mics: Vec<Value>,
    virtual_outputs: Vec<Value>,
    virtual_output_count: usize,
    excluded_virtual_outputs: Vec<String>,
    error: Option<String>,
}

fn looks_virtual(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("cable")
        || lower.contains("vb-audio")
        || lower.contains("vb audio")
        || lower.contains("virtual")
}

/// 没有独立虚拟麦时给前端的提示文案（与 `virtualOutputAvailable: false` 配套）。
pub const VIRTUAL_OUTPUT_UNAVAILABLE_HINT: &str = "未检测到独立虚拟麦，当前仅本地监听可用";

/// 已被全局输出占用的 `CABLE In 16ch`：麦克风链绝不能再用它，否则必然串音。
pub fn is_global_reserved_virtual_output(name: &str) -> bool {
    global_audio::is_vbcable_output(name) && global_audio::is_vbcable_16ch(name)
}

/// 纯函数：把候选输出设备名分成「麦克风可用的虚拟麦」与「被全局输出占用而剔除的」。
pub fn filter_virtual_mic_outputs(names: &[String]) -> (Vec<String>, Vec<String>) {
    let mut available = Vec::new();
    let mut excluded = Vec::new();
    for name in names {
        if !looks_virtual(name) {
            continue;
        }
        if is_global_reserved_virtual_output(name) {
            excluded.push(name.clone());
        } else {
            available.push(name.clone());
        }
    }
    (available, excluded)
}

fn device_identity(device: &cpal::Device) -> (String, String) {
    let name = device
        .description()
        .map(|description| description.name().to_string())
        .unwrap_or_default();
    let id = device
        .id()
        .map(|id| id.to_string())
        .unwrap_or_else(|_| name.clone());
    let name = if name.trim().is_empty() {
        id.clone()
    } else {
        name
    };
    (id, name)
}

fn probe_devices() -> DeviceSnapshot {
    let host = cpal::default_host();
    let default_input = host
        .default_input_device()
        .and_then(|device| device.id().ok())
        .map(|id| id.to_string());
    let mut physical_mics = Vec::new();
    let mut virtual_outputs = Vec::new();
    let mut excluded_virtual_outputs = Vec::new();
    let mut error = None;

    match host.input_devices() {
        Ok(devices) => {
            for device in devices {
                let (id, name) = device_identity(&device);
                if name.trim().is_empty() {
                    continue;
                }
                if global_audio::is_vbcable_input(&name) {
                    continue;
                }
                let is_default = default_input.as_deref() == Some(id.as_str());
                physical_mics.push(json!({
                    "id": id,
                    "name": name,
                    "isDefault": is_default,
                }));
            }
        }
        Err(e) => error = Some(format!("枚举麦克风失败：{e}")),
    }

    match host.output_devices() {
        Ok(devices) => {
            for device in devices {
                let (id, name) = device_identity(&device);
                if name.trim().is_empty() || !looks_virtual(&name) {
                    continue;
                }
                if is_global_reserved_virtual_output(&name) {
                    excluded_virtual_outputs.push(name);
                    continue;
                }
                virtual_outputs.push(json!({
                    "id": id,
                    "name": name,
                    "isVirtual": true,
                }));
            }
        }
        Err(e) => {
            if error.is_none() {
                error = Some(format!("枚举虚拟输出失败：{e}"));
            }
        }
    }

    let virtual_output_count = virtual_outputs.len();
    DeviceSnapshot {
        physical_mics,
        virtual_outputs,
        virtual_output_count,
        excluded_virtual_outputs,
        error,
    }
}

/// **唯一**的通道冲突判定。返回 `Some(中文原因)` 表示必须阻止麦克风激活。
///
/// 规则：
///   · 全局输出没开（`internal`）⇒ 不可能冲突；
///   · 麦克风虚拟输出不是 VB-Cable ⇒ 不占用全局回环，不冲突；
///   · 目标是全局正在用的同一条 CABLE，或系统里只有 1 条电缆 ⇒ 冲突。
pub fn detect_channel_conflict(
    global_active: bool,
    virtual_output: &str,
    cable_input: Option<&str>,
    cable_output: Option<&str>,
    cable_count: usize,
) -> Option<String> {
    if !global_active {
        return None;
    }
    let target = virtual_output.trim();
    if target.is_empty() {
        return None;
    }
    let target_lower = target.to_ascii_lowercase();
    let targets_cable = global_audio::is_vbcable_output(target)
        || looks_virtual(target)
        || cable_input
            .map(|name| target_lower.contains(&name.to_ascii_lowercase()))
            .unwrap_or(false)
        || cable_output
            .map(|name| target_lower.contains(&name.to_ascii_lowercase()))
            .unwrap_or(false);
    if !targets_cable {
        return None;
    }
    let same_as_global = cable_input
        .map(|name| {
            target_lower.contains(&name.to_ascii_lowercase())
                || name.to_ascii_lowercase().contains(&target_lower)
        })
        .unwrap_or(false)
        || cable_output
            .map(|name| {
                target_lower.contains(&name.to_ascii_lowercase())
                    || name.to_ascii_lowercase().contains(&target_lower)
            })
            .unwrap_or(false);

    if same_as_global {
        return Some(
            "麦克风虚拟输出与全局输出正在共用同一条 VB-Cable。请给麦克风选择另一条虚拟通道，或先暂停全局输出调音，否则游戏语音会串入系统声音。"
                .to_string(),
        );
    }
    if cable_count <= 1 {
        return Some(
            "当前只检测到 1 条 VB-Cable，而全局输出已经占用它；麦克风再启用会与系统音乐共用同一通道。请安装第二条虚拟声卡，或先暂停全局输出调音。"
                .to_string(),
        );
    }
    None
}

fn mic_status_value(root: &Path) -> Value {
    sync_mic_engine(root);
    let config = load_mic(root);
    let snapshot = probe_devices();
    let global = global_audio::status(root);
    let global_active = global.mode == "global" && global.vbcable_installed;
    let reason = detect_channel_conflict(
        global_active,
        &config.virtual_output_device,
        global.cable_input_name.as_deref(),
        global.cable_output_name.as_deref(),
        snapshot.virtual_output_count,
    );
    let conflict = reason.is_some();
    let virtual_available = !snapshot.virtual_outputs.is_empty();
    let virtual_hint = if virtual_available {
        Value::Null
    } else {
        json!(VIRTUAL_OUTPUT_UNAVAILABLE_HINT)
    };
    let telemetry = telemetry_snapshot();
    let similarity = lock_runtime().live_similarity;
    let running = telemetry.running && !conflict;
    let latency_ms = if running { telemetry.latency_ms } else { 0.0 };
    let mut value = json!({
        "ok": true,
        "enabled": config.enabled,
        "inputDevice": config.input_device,
        "input_device": config.input_device,
        "virtualOutputDevice": config.virtual_output_device,
        "virtual_output_device": config.virtual_output_device,
        "denoiseLevel": config.denoise_level.as_str(),
        "denoise_level": config.denoise_level.as_str(),
        "noiseGateDb": config.noise_gate_db,
        "noise_gate_db": config.noise_gate_db,
        "gainDb": config.gain_db,
        "gain_db": config.gain_db,
        "config": mic_value(&config),
        "inputDevices": snapshot.physical_mics,
        "input_devices": snapshot.physical_mics,
        "physicalMics": snapshot.physical_mics,
        "physical_mics": snapshot.physical_mics,
        "virtualOutputs": snapshot.virtual_outputs,
        "virtual_outputs": snapshot.virtual_outputs,
        "channelConflict": conflict,
        "channel_conflict": conflict,
        "conflictReason": reason,
        "conflict_reason": reason,
        "globalMode": global.mode,
    });
    // json! 单次嵌套键太多会触发默认宏递归上限：其余字段逐项落到对象上。
    value["virtualOutputAvailable"] = json!(virtual_available);
    value["virtual_output_available"] = json!(virtual_available);
    value["virtualOutputHint"] = virtual_hint.clone();
    value["virtual_output_hint"] = virtual_hint;
    value["excludedVirtualOutputs"] = json!(snapshot.excluded_virtual_outputs);
    value["excluded_virtual_outputs"] = json!(snapshot.excluded_virtual_outputs);
    value["virtualOutputCount"] = json!(snapshot.virtual_output_count);
    value["running"] = json!(running);
    value["levelDb"] = json!(telemetry.input_level_db);
    value["inputLevelDb"] = json!(telemetry.input_level_db);
    value["input_level_db"] = json!(telemetry.input_level_db);
    value["outputLevelDb"] = json!(telemetry.output_level_db);
    value["output_level_db"] = json!(telemetry.output_level_db);
    value["voiceprintSimilarity"] = json!(similarity);
    value["voiceprint_similarity"] = json!(similarity);
    value["latencyMs"] = json!(latency_ms);
    value["latency_ms"] = json!(latency_ms);
    value["underrunCount"] = json!(telemetry.underruns);
    value["underrun_count"] = json!(telemetry.underruns);
    value["xrunCount"] = json!(telemetry.xruns);
    value["xrun_count"] = json!(telemetry.xruns);
    value["error"] = json!(snapshot.error.or(telemetry.error));
    value
}

pub fn mic_status(root: &Path) -> Value {
    mic_status_value(root)
}

/// 反向保护：全局输出即将开启时，如果麦克风已经锁定唯一一条 VB-Cable，
/// 返回冲突原因。路由层据此拒绝 `global` 切换，保证两个方向都拦得住。
pub fn global_activation_conflict(root: &Path) -> Option<String> {
    let config = load_mic(root);
    if !config.enabled || config.virtual_output_device.trim().is_empty() {
        return None;
    }
    let global = global_audio::status(root);
    if !global.vbcable_installed {
        return None;
    }
    let snapshot = probe_devices();
    detect_channel_conflict(
        true,
        &config.virtual_output_device,
        global.cable_input_name.as_deref(),
        global.cable_output_name.as_deref(),
        snapshot.virtual_output_count,
    )
}

/// `set_mic_config` 的三态结果：路由层据此决定 200 / 409 / 400。
pub enum MicConfigOutcome {
    Applied(Value),
    ChannelConflict(Value),
    Invalid(String),
}

pub fn set_mic_config(root: &Path, body: &Value) -> MicConfigOutcome {
    let mut config = load_mic(root);
    if let Some(enabled) = get_bool(body, &["enabled"]) {
        config.enabled = enabled;
    }
    if let Some(raw) = get_str(body, &["inputDevice", "input_device"]) {
        config.input_device = raw;
    }
    if let Some(raw) = get_str(body, &["virtualOutputDevice", "virtual_output_device"]) {
        // `CABLE In 16ch` 被全局输出占用：保存时自动剔除，绝不留下会静默撞车的选择。
        config.virtual_output_device = if is_global_reserved_virtual_output(&raw) {
            String::new()
        } else {
            raw
        };
    }
    if let Some(raw) = get_str(body, &["denoiseLevel", "denoise_level"]) {
        let Some(level) = DenoiseLevel::parse(&raw) else {
            return MicConfigOutcome::Invalid(format!(
                "未知降噪档位：{raw}（可选 off / rnnoise / deepfilter）"
            ));
        };
        config.denoise_level = level;
    }
    if let Some(gate) = get_f32(body, &["noiseGateDb", "noise_gate_db"]) {
        if !(-90.0..=0.0).contains(&gate) {
            return MicConfigOutcome::Invalid("noiseGateDb 必须在 -90–0 dB 之间".to_string());
        }
        config.noise_gate_db = gate;
    }
    if let Some(gain) = get_f32(body, &["gainDb", "gain_db"]) {
        if !(-24.0..=24.0).contains(&gain) {
            return MicConfigOutcome::Invalid("gainDb 必须在 -24–24 dB 之间".to_string());
        }
        config.gain_db = gain;
    }

    if config.enabled {
        let global = global_audio::status(root);
        let snapshot = probe_devices();
        let active = global.mode == "global" && global.vbcable_installed;
        if let Some(reason) = detect_channel_conflict(
            active,
            &config.virtual_output_device,
            global.cable_input_name.as_deref(),
            global.cable_output_name.as_deref(),
            snapshot.virtual_output_count,
        ) {
            let mut status = mic_status_value(root);
            status["config"] = mic_value(&config);
            status["enabled"] = json!(config.enabled);
            status["inputDevice"] = json!(config.input_device);
            status["input_device"] = json!(config.input_device);
            status["virtualOutputDevice"] = json!(config.virtual_output_device);
            status["virtual_output_device"] = json!(config.virtual_output_device);
            status["denoiseLevel"] = json!(config.denoise_level.as_str());
            status["denoise_level"] = json!(config.denoise_level.as_str());
            status["noiseGateDb"] = json!(config.noise_gate_db);
            status["noise_gate_db"] = json!(config.noise_gate_db);
            status["gainDb"] = json!(config.gain_db);
            status["gain_db"] = json!(config.gain_db);
            status["ok"] = json!(false);
            status["channelConflict"] = json!(true);
            status["channel_conflict"] = json!(true);
            status["conflictReason"] = json!(reason);
            status["conflict_reason"] = json!(reason);
            status["running"] = json!(false);
            return MicConfigOutcome::ChannelConflict(status);
        }
    }

    if let Err(error) = write_json(&mic_path(root), &config) {
        return MicConfigOutcome::Invalid(error);
    }
    bump_config_epoch();
    sync_mic_engine(root);
    MicConfigOutcome::Applied(mic_status_value(root))
}

// ═════════════════════════════════════════════════════════════════════
// A2：音效板
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SoundboardClip {
    pub id: String,
    pub name: String,
    pub path: String,
    pub hotkey: String,
    pub gain_db: f32,
    pub monitor_local: bool,
    pub send_to_mic: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SoundboardStore {
    clips: Vec<SoundboardClip>,
}

fn load_soundboard(root: &Path) -> SoundboardStore {
    read_json(&soundboard_path(root)).unwrap_or_default()
}

#[derive(Default)]
struct RuntimeState {
    enroll_root: Option<PathBuf>,
    enroll_samples: Vec<f32>,
    enroll_sample_rate: u32,
    enroll_simulated: bool,
    live_similarity: f32,
    gate_open: bool,
    playing_clip: Option<String>,
    stop_flag: Option<Arc<AtomicBool>>,
    mix_pcm: Vec<f32>,
    mix_pos: usize,
    mix_gain_db: f32,
}

fn runtime() -> &'static Mutex<RuntimeState> {
    static RUNTIME: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(RuntimeState::default()))
}

fn lock_runtime() -> std::sync::MutexGuard<'static, RuntimeState> {
    runtime()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn clips_value(store: &SoundboardStore, playing: Option<&str>) -> Value {
    json!({
        "ok": true,
        "clips": store.clips,
        "playingClipId": playing,
        "playing_clip_id": playing,
    })
}

pub fn soundboard_clips(root: &Path) -> Value {
    let store = load_soundboard(root);
    let playing = lock_runtime().playing_clip.clone();
    clips_value(&store, playing.as_deref())
}

fn sanitize_clip(raw: &Value) -> Result<SoundboardClip, String> {
    let name = get_str(raw, &["name"]).unwrap_or_default();
    if name.trim().is_empty() {
        return Err("音效名称不能为空".to_string());
    }
    let path = get_str(raw, &["path"]).unwrap_or_default();
    if path.trim().is_empty() {
        return Err("音效文件路径不能为空".to_string());
    }
    if !Path::new(path.trim()).is_file() {
        return Err(format!("音效文件不存在：{path}"));
    }
    let gain = get_f32(raw, &["gainDb", "gain_db"]).unwrap_or(0.0);
    if !(-24.0..=24.0).contains(&gain) {
        return Err("音效 gainDb 必须在 -24–24 dB 之间".to_string());
    }
    Ok(SoundboardClip {
        id: get_str(raw, &["id"]).unwrap_or_default(),
        name: name.trim().to_string(),
        path: path.trim().to_string(),
        hotkey: get_str(raw, &["hotkey"]).unwrap_or_default(),
        gain_db: gain,
        monitor_local: get_bool(raw, &["monitorLocal", "monitor_local"]).unwrap_or(true),
        send_to_mic: get_bool(raw, &["sendToMic", "send_to_mic"]).unwrap_or(true),
    })
}

pub fn add_soundboard_clip(root: &Path, body: &Value) -> Result<Value, String> {
    let mut clip = sanitize_clip(body)?;
    let mut store = load_soundboard(root);
    if clip.id.trim().is_empty() {
        clip.id = format!("clip-{}", now_millis());
    }
    if let Some(existing) = store.clips.iter_mut().find(|item| item.id == clip.id) {
        *existing = clip.clone();
    } else {
        store.clips.push(clip.clone());
    }
    write_json(&soundboard_path(root), &store)?;
    let playing = lock_runtime().playing_clip.clone();
    let mut value = clips_value(&store, playing.as_deref());
    value["clip"] = serde_json::to_value(&clip).unwrap_or(Value::Null);
    Ok(value)
}

pub fn delete_soundboard_clip(root: &Path, id: &str) -> Result<Value, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("缺少 clipId".to_string());
    }
    let mut store = load_soundboard(root);
    let before = store.clips.len();
    store.clips.retain(|clip| clip.id != id);
    if store.clips.len() == before {
        return Err(format!("没有这个音效：{id}"));
    }
    write_json(&soundboard_path(root), &store)?;
    let playing = lock_runtime().playing_clip.clone();
    Ok(clips_value(&store, playing.as_deref()))
}

fn decode_clip_pcm(path: &Path) -> Option<Vec<f32>> {
    let file = std::fs::File::open(path).ok()?;
    let decoder = rodio::Decoder::try_from(file).ok()?;
    let channels = decoder.channels().get() as usize;
    let max_frames = 48_000 * 60;
    let mut frames = Vec::new();
    for (index, sample) in decoder.enumerate() {
        let slot = index / channels;
        if slot >= max_frames {
            break;
        }
        if index % channels == 0 {
            frames.push(sample);
        } else if let Some(last) = frames.last_mut() {
            *last += sample;
        }
    }
    if channels > 1 {
        let scale = 1.0 / channels as f32;
        for sample in &mut frames {
            *sample *= scale;
        }
    }
    Some(frames)
}

fn spawn_monitor(path: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        crate::audio_thread::protect_current_audio_thread();
        let Ok(file) = std::fs::File::open(&path) else {
            return;
        };
        let Ok(decoder) = rodio::Decoder::try_from(file) else {
            return;
        };
        let Ok(mut sink) = rodio::DeviceSinkBuilder::open_default_sink() else {
            return;
        };
        sink.log_on_drop(false);
        let player = rodio::Player::connect_new(sink.mixer());
        player.set_volume(0.9);
        player.append(decoder);
        loop {
            if stop.load(Ordering::SeqCst) || player.empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        player.stop();
    });
}

/// `POST /api/tuning/soundboard/play`。
pub fn play_soundboard_clip(root: &Path, body: &Value) -> Result<Value, String> {
    let clip_id = get_str(body, &["clipId", "clip_id", "id"]).unwrap_or_default();
    if clip_id.trim().is_empty() {
        return Err("缺少 clipId".to_string());
    }
    let store = load_soundboard(root);
    let clip = store
        .clips
        .iter()
        .find(|clip| clip.id == clip_id.trim())
        .ok_or_else(|| format!("没有这个音效：{clip_id}"))?;
    let monitor_local =
        get_bool(body, &["monitorLocal", "monitor_local"]).unwrap_or(clip.monitor_local);
    let send_to_mic =
        get_bool(body, &["sendToMic", "send_to_mic"]).unwrap_or(clip.send_to_mic);
    let path = PathBuf::from(&clip.path);

    // 先停掉上一条（如果还在响）。
    {
        let mut state = lock_runtime();
        if let Some(flag) = state.stop_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        state.playing_clip = Some(clip.id.clone());
        state.mix_pcm.clear();
        state.mix_pos = 0;
        state.mix_gain_db = clip.gain_db;
    }

    let stop = Arc::new(AtomicBool::new(false));
    if monitor_local {
        spawn_monitor(path.clone(), stop.clone());
    }
    if send_to_mic {
        if let Some(pcm) = decode_clip_pcm(&path) {
            let mut state = lock_runtime();
            state.mix_pcm = pcm;
            state.mix_pos = 0;
        }
    }
    {
        let mut state = lock_runtime();
        state.stop_flag = Some(stop);
    }

    Ok(json!({
        "ok": true,
        "playing": true,
        "clipId": clip.id,
        "clip_id": clip.id,
        "monitorLocal": monitor_local,
        "monitor_local": monitor_local,
        "sendToMic": send_to_mic,
        "send_to_mic": send_to_mic,
        "gainDb": clip.gain_db,
    }))
}

/// `POST /api/tuning/soundboard/stop`。
pub fn stop_soundboard(root: &Path) -> Value {
    let mut state = lock_runtime();
    if let Some(flag) = state.stop_flag.take() {
        flag.store(true, Ordering::SeqCst);
    }
    let stopped = state.playing_clip.take();
    state.mix_pcm.clear();
    state.mix_pos = 0;
    let _ = root;
    json!({
        "ok": true,
        "stopped": stopped.is_some(),
        "clipId": stopped,
        "clip_id": stopped,
        "playing": false,
    })
}

/// 麦克风桥的音频回调可调用：把正在发送到麦克风的音效混进输出缓冲。
///
/// 没有桥 / 没有 sendToMic 时是 no-op；有数据时逐样本叠加并推进游标。
pub fn mix_soundboard_into(root: &Path, output: &mut [f32], gain: f32) {
    let _ = root;
    let mut state = lock_runtime();
    if state.mix_pcm.is_empty() || state.mix_pos >= state.mix_pcm.len() {
        return;
    }
    let gain = gain.clamp(-24.0, 24.0);
    let linear = 10.0_f32.powf(gain / 20.0);
    for sample in output.iter_mut() {
        if state.mix_pos >= state.mix_pcm.len() {
            state.mix_pcm.clear();
            state.mix_pos = 0;
            break;
        }
        *sample += state.mix_pcm[state.mix_pos] * linear;
        state.mix_pos += 1;
    }
    if state.mix_pos >= state.mix_pcm.len() {
        state.mix_pcm.clear();
        state.mix_pos = 0;
    }
}

// ═════════════════════════════════════════════════════════════════════
// A3：声纹录入 / 门控
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceprintConfig {
    pub enabled: bool,
    pub mode: VoiceprintMode,
    pub threshold: f32,
    pub monitor_isolation: bool,
}

impl Default for VoiceprintConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: VoiceprintMode::Gate,
            threshold: 0.72,
            monitor_isolation: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceprintStore {
    pub enrolled: bool,
    pub embedding: Vec<f32>,
    pub snr_db: f32,
    pub quality_score: f32,
    pub net_speech_secs: f32,
    pub clip_count: u32,
    pub config: VoiceprintConfig,
}

impl Default for VoiceprintStore {
    fn default() -> Self {
        Self {
            enrolled: false,
            embedding: Vec::new(),
            snr_db: 0.0,
            quality_score: 0.0,
            net_speech_secs: 0.0,
            clip_count: 0,
            config: VoiceprintConfig::default(),
        }
    }
}

pub fn load_voiceprint(root: &Path) -> VoiceprintStore {
    read_json(&voiceprint_path(root)).unwrap_or_default()
}

fn voiceprint_prompt_value() -> Value {
    json!({
        "ok": true,
        "sentences": [
            {
                "index": 1,
                "text": "今天天气晴朗，微风拂过山谷，我想测试一下自己的声音轮廓。",
                "focus": "常态语调 + 单元音 / 四声覆盖",
            },
            {
                "index": 2,
                "text": "清晨四点十分，星光洒在平静的海面上，顺便检查高频细节。",
                "focus": "高频擦音 / 齿音与前后鼻音共振峰覆盖",
            },
            {
                "index": 3,
                "text": "注意！左边脚步声靠近，马上准备切换装备，确认通讯清晰无杂音。",
                "focus": "实战动态响度与爆破音覆盖",
            },
        ],
        "qualityGate": {
            "minNetSpeechSecs": VOICEPRINT_MIN_SPEECH_SECS,
            "maxClipCount": 0,
            "minSnrDb": VOICEPRINT_MIN_SNR_DB,
            "targetSeconds": [10.0, 15.0],
        },
        "quality_gate": {
            "minNetSpeechSecs": VOICEPRINT_MIN_SPEECH_SECS,
            "maxClipCount": 0,
            "minSnrDb": VOICEPRINT_MIN_SNR_DB,
            "targetSeconds": [10.0, 15.0],
        },
        // 前端 adapter 直接读顶层门禁字段；这里同时保留 qualityGate 给新面板。
        "minNetSpeechSecs": VOICEPRINT_MIN_SPEECH_SECS,
        "maxClipCount": 0,
        "minSnrDb": VOICEPRINT_MIN_SNR_DB,
        "targetSeconds": [10.0, 15.0],
    })
}

/// `GET /api/tuning/voiceprint/prompt`。
pub fn voiceprint_prompt() -> Value {
    voiceprint_prompt_value()
}

fn voiceprint_status_value(root: &Path) -> Value {
    let store = load_voiceprint(root);
    let state = lock_runtime();
    let similarity = state.live_similarity;
    let gate_open = state.gate_open
        || (store.enrolled
            && store.config.enabled
            && similarity >= store.config.threshold);
    let enrolling = state.enroll_root.as_deref() == Some(root);
    let enroll_progress_secs = if state.enroll_sample_rate > 0 {
        state.enroll_samples.len() as f32 / state.enroll_sample_rate as f32
    } else {
        0.0
    };
    let quality_score = (store.quality_score * 100.0).clamp(0.0, 100.0);
    json!({
        "ok": true,
        "enrolled": store.enrolled,
        "enabled": store.config.enabled,
        "mode": store.config.mode.as_str(),
        "threshold": store.config.threshold,
        "monitorIsolation": store.config.monitor_isolation,
        "monitor_isolation": store.config.monitor_isolation,
        "enrolling": enrolling,
        "enrollProgressSecs": enroll_progress_secs,
        "enroll_progress_secs": enroll_progress_secs,
        "enrollLevelDb": if enrolling { -30.0 } else { -96.0 },
        "enroll_level_db": if enrolling { -30.0 } else { -96.0 },
        "snrDb": store.snr_db,
        "snr_db": store.snr_db,
        "qualityScore": quality_score,
        "quality_score": quality_score,
        "netSpeechSecs": store.net_speech_secs,
        "net_speech_secs": store.net_speech_secs,
        "clipCount": store.clip_count,
        "clip_count": store.clip_count,
        "similarity": similarity,
        "gateOpen": gate_open,
        "gate_open": gate_open,
        "config": {
            "enabled": store.config.enabled,
            "mode": store.config.mode.as_str(),
            "threshold": store.config.threshold,
            "monitorIsolation": store.config.monitor_isolation,
            "monitor_isolation": store.config.monitor_isolation,
        },
        "dimensions": tuning_engine::voice_dsp::VOICEPRINT_DIMS,
        "modelBackend": "rust-fallback",
        "modelDir": audio_models_dir(root).to_string_lossy(),
        "model_dir": audio_models_dir(root).to_string_lossy(),
    })
}

pub fn voiceprint_status(root: &Path) -> Value {
    voiceprint_status_value(root)
}

/// `POST /api/tuning/voiceprint/enroll/start`。
pub fn start_enroll(root: &Path, body: &Value) -> Result<Value, String> {
    let sample_rate = get_u32(body, &["sampleRate", "sample_rate"])
        .unwrap_or(48_000)
        .clamp(8_000, 192_000);
    let simulated = get_bool(body, &["simulated"]).unwrap_or(false);
    {
        let mut state = lock_runtime();
        state.enroll_root = Some(root.to_path_buf());
        state.enroll_samples.clear();
        state.enroll_sample_rate = sample_rate;
        state.enroll_simulated = simulated;
    }
    bump_config_epoch();
    sync_mic_engine(root);
    let mut value = voiceprint_status_value(root);
    value["ok"] = json!(true);
    value["active"] = json!(true);
    value["simulated"] = json!(simulated);
    value["sampleRate"] = json!(sample_rate);
    value["sample_rate"] = json!(sample_rate);
    value["targetNetSecs"] = json!(VOICEPRINT_MIN_SPEECH_SECS);
    value["target_net_secs"] = json!(VOICEPRINT_MIN_SPEECH_SECS);
    value["minSnrDb"] = json!(VOICEPRINT_MIN_SNR_DB);
    value["prompt"] = voiceprint_prompt_value();
    Ok(value)
}

/// 真实麦克风桥 / 测试可调用：把采集到的样本追加进当前录入会话。
pub fn append_enroll_capture(
    root: &Path,
    samples: &[f32],
    sample_rate: u32,
) -> Result<Value, String> {
    let mut state = lock_runtime();
    if state.enroll_root.as_deref() != Some(root) {
        return Err("尚未开始声纹录入，请先调用 enroll/start".to_string());
    }
    if state.enroll_sample_rate == 0 {
        state.enroll_sample_rate = sample_rate.max(8_000);
    }
    if sample_rate != 0 && sample_rate != state.enroll_sample_rate {
        return Err(format!(
            "录入采样率不一致：会话 {} Hz，当前 {sample_rate} Hz",
            state.enroll_sample_rate
        ));
    }
    state.enroll_samples.extend_from_slice(samples);
    let max_samples = (state.enroll_sample_rate as usize).saturating_mul(60);
    if state.enroll_samples.len() > max_samples {
        state.enroll_samples.truncate(max_samples);
    }
    Ok(json!({
        "ok": true,
        "capturedSamples": state.enroll_samples.len(),
        "captured_secs": state.enroll_samples.len() as f32 / state.enroll_sample_rate.max(1) as f32,
    }))
}

fn simulated_enroll_samples(sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate.max(8_000) as f32;
    let frames = (sr * 8.0) as usize;
    let mut samples = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f32 / sr;
        let voiced = t > 0.4 && t < 7.7 && (t % 2.0) < 1.82;
        let value = if voiced {
            let mut v = 0.0;
            for (freq, amp) in [
                (130.0_f32, 0.22_f32),
                (260.0, 0.16),
                (520.0, 0.12),
                (1_250.0, 0.08),
            ] {
                v += (t * freq * std::f32::consts::TAU).sin() * amp;
            }
            v * (0.75 + 0.25 * (t * 3.0).sin())
        } else {
            0.0
        };
        samples.push(value + 0.0004 * (i as f32 * 0.71).sin());
    }
    samples
}

/// `POST /api/tuning/voiceprint/enroll/finish`。
pub fn finish_enroll(root: &Path, body: &Value) -> Result<Value, String> {
    let (mut samples, sample_rate, simulated) = {
        let mut state = lock_runtime();
        if state.enroll_root.as_deref() != Some(root) {
            return Err("尚未开始声纹录入，请先调用 enroll/start".to_string());
        }
        let simulated = state.enroll_simulated
            || get_bool(body, &["simulated"]).unwrap_or(false);
        let sample_rate = get_u32(body, &["sampleRate", "sample_rate"])
            .unwrap_or(state.enroll_sample_rate)
            .clamp(8_000, 192_000);
        let samples = std::mem::take(&mut state.enroll_samples);
        state.enroll_root = None;
        (samples, sample_rate, simulated)
    };

    if simulated {
        samples = simulated_enroll_samples(sample_rate);
    } else if samples.is_empty() {
        return Err(
            "没有采集到麦克风音频，请检查输入设备后重新录入（无麦环境可用 simulated 模式做自检）。"
                .to_string(),
        );
    }

    let result = extract_embedding(&samples, sample_rate);
    if !result.ok {
        return Err(result
            .error
            .unwrap_or_else(|| "声纹质量不达标，请重新录入。".to_string()));
    }

    let mut store = load_voiceprint(root);
    store.enrolled = true;
    store.embedding = result.embedding.clone();
    store.snr_db = result.snr_db;
    store.quality_score = result.quality_score;
    store.net_speech_secs = result.net_speech_secs;
    store.clip_count = result.clip_count;
    store.config.enabled = true;
    write_json(&voiceprint_path(root), &store)?;
    {
        let mut state = lock_runtime();
        state.live_similarity = 1.0;
        state.gate_open = true;
    }
    bump_config_epoch();
    sync_mic_engine(root);
    let status = voiceprint_status_value(root);
    Ok(json!({
        "ok": true,
        "enrolled": true,
        "snrDb": result.snr_db,
        "qualityScore": (result.quality_score * 100.0).clamp(0.0, 100.0),
        "netSpeechSecs": result.net_speech_secs,
        "clipCount": result.clip_count,
        "status": status,
    }))
}

/// `DELETE /api/tuning/voiceprint`。
pub fn delete_voiceprint(root: &Path) -> Value {
    let mut store = load_voiceprint(root);
    store.enrolled = false;
    store.embedding.clear();
    store.snr_db = 0.0;
    store.quality_score = 0.0;
    store.net_speech_secs = 0.0;
    store.clip_count = 0;
    let _ = write_json(&voiceprint_path(root), &store);
    {
        let mut state = lock_runtime();
        state.live_similarity = 0.0;
        state.gate_open = false;
    }
    bump_config_epoch();
    voiceprint_status_value(root)
}

/// `POST /api/tuning/voiceprint/config`。
pub fn set_voiceprint_config(root: &Path, body: &Value) -> Result<Value, String> {
    let mut store = load_voiceprint(root);
    if let Some(enabled) = get_bool(body, &["enabled"]) {
        store.config.enabled = enabled;
    }
    if let Some(raw) = get_str(body, &["mode"]) {
        store.config.mode = VoiceprintMode::parse(&raw)
            .ok_or_else(|| format!("未知声纹模式：{raw}（可选 gate / tse）"))?;
    }
    if let Some(threshold) = get_f32(body, &["threshold"]) {
        if !(0.0..=1.0).contains(&threshold) {
            return Err("threshold 必须在 0.0–1.0 之间".to_string());
        }
        store.config.threshold = threshold;
    }
    if let Some(monitor) = get_bool(body, &["monitorIsolation", "monitor_isolation"]) {
        store.config.monitor_isolation = monitor;
    }
    write_json(&voiceprint_path(root), &store)?;
    bump_config_epoch();
    Ok(voiceprint_status_value(root))
}

/// 实时桥 / 测试可调用：更新当前相似度与门控状态。
pub fn set_voiceprint_live(similarity: f32, gate_open: bool) {
    let mut state = lock_runtime();
    state.live_similarity = similarity.clamp(-1.0, 1.0);
    state.gate_open = gate_open;
}

/// 用已录入声纹给一段音频打分（桥上层按块调用）。
pub fn voiceprint_similarity(root: &Path, samples: &[f32], sample_rate: u32) -> f32 {
    let store = load_voiceprint(root);
    if !store.enrolled || store.embedding.is_empty() {
        return 0.0;
    }
    let result = extract_embedding(samples, sample_rate);
    if result.embedding.is_empty() {
        return 0.0;
    }
    cosine_similarity(&store.embedding, &result.embedding)
}

// ═════════════════════════════════════════════════════════════════════
// A4：变声器
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceFxConfig {
    pub enabled: bool,
    pub preset: VoiceFxPreset,
    pub pitch_semitones: f32,
    pub formant_shift: f32,
    pub mix: f32,
    pub monitor_local: bool,
}

impl Default for VoiceFxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: VoiceFxPreset::Off,
            pitch_semitones: 0.0,
            formant_shift: 0.0,
            mix: 0.0,
            monitor_local: false,
        }
    }
}

pub fn load_voice_fx(root: &Path) -> VoiceFxConfig {
    read_json(&voice_fx_path(root)).unwrap_or_default()
}

fn voice_fx_value(config: &VoiceFxConfig) -> Value {
    json!({
        "enabled": config.enabled,
        "preset": config.preset.as_str(),
        "pitchSemitones": config.pitch_semitones,
        "pitch_semitones": config.pitch_semitones,
        "formantShift": config.formant_shift,
        "formant_shift": config.formant_shift,
        "mix": config.mix,
        "monitorLocal": config.monitor_local,
        "monitor_local": config.monitor_local,
    })
}

fn voice_fx_preset_descriptions() -> Value {
    json!([
        { "id": "off", "name": "关闭", "description": "完全直通，不做任何变声", "pitchSemitones": 0.0, "formantShift": 0.0, "mix": 0.0 },
        { "id": "radio", "name": "对讲机", "description": "300–3400Hz 带通 + 轻失真", "pitchSemitones": 0.0, "formantShift": 0.55, "mix": 0.85 },
        { "id": "robot", "name": "机器人", "description": "30Hz 环形调制，机械质感", "pitchSemitones": 0.0, "formantShift": -0.15, "mix": 0.75 },
        { "id": "hall", "name": "大厅混响", "description": "120ms 反馈延迟，空间尾音", "pitchSemitones": -0.5, "formantShift": -0.1, "mix": 0.55 },
        { "id": "broadcast", "name": "广播腔", "description": "低频收紧 + 饱和 + formant 提亮", "pitchSemitones": -1.0, "formantShift": 0.18, "mix": 0.8 },
        { "id": "chipmunk", "name": "花栗鼠", "description": "+7 半音，明亮高频", "pitchSemitones": 7.0, "formantShift": 0.42, "mix": 1.0 },
        { "id": "deep", "name": "低沉", "description": "-5 半音，厚重胸腔感", "pitchSemitones": -5.0, "formantShift": -0.42, "mix": 1.0 },
    ])
}

/// `GET /api/tuning/voice-fx/presets`。
pub fn voice_fx_presets(root: &Path) -> Value {
    json!({
        "ok": true,
        "presets": voice_fx_preset_descriptions(),
        "config": voice_fx_value(&load_voice_fx(root)),
        "pitchRange": [-12.0, 12.0],
        "formantRange": [-1.0, 1.0],
        "mixRange": [0.0, 1.0],
    })
}

/// `POST /api/tuning/voice-fx/config`。
pub fn set_voice_fx_config(root: &Path, body: &Value) -> Result<Value, String> {
    let mut config = load_voice_fx(root);
    if let Some(enabled) = get_bool(body, &["enabled"]) {
        config.enabled = enabled;
    }
    if let Some(raw) = get_str(body, &["preset"]) {
        config.preset = VoiceFxPreset::parse(&raw)
            .ok_or_else(|| format!("未知变声预设：{raw}"))?;
    }
    if let Some(pitch) = get_f32(body, &["pitchSemitones", "pitch_semitones"]) {
        if !(-12.0..=12.0).contains(&pitch) {
            return Err("pitchSemitones 必须在 -12–12 之间".to_string());
        }
        config.pitch_semitones = pitch;
    }
    if let Some(formant) = get_f32(body, &["formantShift", "formant_shift"]) {
        if !(-1.0..=1.0).contains(&formant) {
            return Err("formantShift 必须在 -1.0–1.0 之间".to_string());
        }
        config.formant_shift = formant;
    }
    if let Some(mix) = get_f32(body, &["mix"]) {
        if !(0.0..=1.0).contains(&mix) {
            return Err("mix 必须在 0.0–1.0 之间".to_string());
        }
        config.mix = mix;
    }
    if let Some(monitor) = get_bool(body, &["monitorLocal", "monitor_local"]) {
        config.monitor_local = monitor;
    }
    write_json(&voice_fx_path(root), &config)?;
    bump_config_epoch();
    sync_mic_engine(root);
    Ok(json!({
        "ok": true,
        "config": voice_fx_value(&config),
        "presets": voice_fx_preset_descriptions(),
    }))
}

// ═════════════════════════════════════════════════════════════════════
// 实时麦道：cpal 采集 -> 降噪/门控 -> 声纹 -> 变声 -> 音效板 -> 虚拟麦/监听
// ═════════════════════════════════════════════════════════════════════

/// 静音底（dBFS）。所有电平读数都夹在 [-60, +6]。
const SILENCE_DB: f32 = -60.0;
/// 处理线程空闲轮询间隔（毫秒）。
const MIC_ENGINE_POLL_MS: u64 = 3;

/// 配置版本号：`set_*` / 声纹录入状态变化时自增，实时线程据此热加载参数。
static CONFIG_EPOCH: AtomicU64 = AtomicU64::new(1);

fn bump_config_epoch() {
    CONFIG_EPOCH.fetch_add(1, Ordering::SeqCst);
}

struct MicTelemetry {
    running: AtomicBool,
    input_level_db: AtomicU32,
    output_level_db: AtomicU32,
    latency_ms: AtomicU32,
    underruns: AtomicU64,
    xruns: AtomicU64,
    generation: AtomicU64,
    error: Mutex<Option<String>>,
}

fn telemetry() -> &'static MicTelemetry {
    static TELEMETRY: OnceLock<MicTelemetry> = OnceLock::new();
    TELEMETRY.get_or_init(|| MicTelemetry {
        running: AtomicBool::new(false),
        input_level_db: AtomicU32::new(SILENCE_DB.to_bits()),
        output_level_db: AtomicU32::new(SILENCE_DB.to_bits()),
        latency_ms: AtomicU32::new(0.0_f32.to_bits()),
        underruns: AtomicU64::new(0),
        xruns: AtomicU64::new(0),
        generation: AtomicU64::new(0),
        error: Mutex::new(None),
    })
}

fn store_db(slot: &AtomicU32, value: f32) {
    slot.store(value.clamp(SILENCE_DB, 6.0).to_bits(), Ordering::Relaxed);
}

fn load_db(slot: &AtomicU32) -> f32 {
    f32::from_bits(slot.load(Ordering::Relaxed))
}

fn publish_mic_levels(input_db: f32, output_db: f32, latency_ms: f32) {
    let telemetry = telemetry();
    store_db(&telemetry.input_level_db, input_db);
    store_db(&telemetry.output_level_db, output_db);
    telemetry
        .latency_ms
        .store(latency_ms.max(0.0).to_bits(), Ordering::Relaxed);
}

struct TelemetrySnapshot {
    running: bool,
    input_level_db: f32,
    output_level_db: f32,
    latency_ms: f32,
    underruns: u64,
    xruns: u64,
    error: Option<String>,
}

fn telemetry_snapshot() -> TelemetrySnapshot {
    let telemetry = telemetry();
    TelemetrySnapshot {
        running: telemetry.running.load(Ordering::SeqCst),
        input_level_db: load_db(&telemetry.input_level_db),
        output_level_db: load_db(&telemetry.output_level_db),
        latency_ms: f32::from_bits(telemetry.latency_ms.load(Ordering::Relaxed)),
        underruns: telemetry.underruns.load(Ordering::Relaxed),
        xruns: telemetry.xruns.load(Ordering::Relaxed),
        error: telemetry
            .error
            .lock()
            .ok()
            .and_then(|slot| slot.clone()),
    }
}

fn reset_telemetry_idle() {
    let telemetry = telemetry();
    telemetry.running.store(false, Ordering::SeqCst);
    store_db(&telemetry.input_level_db, SILENCE_DB);
    store_db(&telemetry.output_level_db, SILENCE_DB);
    telemetry.latency_ms.store(0.0_f32.to_bits(), Ordering::Relaxed);
}

fn set_engine_error(message: Option<String>) {
    if let Ok(mut slot) = telemetry().error.lock() {
        *slot = message;
    }
}

/// 轻量有界单声道队列：采集回调写入、处理线程消费；输出侧则是处理线程写入、
/// 设备回调消费。回调里只 `try_lock`，绝不阻塞音频线程。
struct SampleQueue {
    inner: Mutex<VecDeque<f32>>,
    capacity: usize,
}

impl SampleQueue {
    fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            inner: Mutex::new(VecDeque::with_capacity(capacity.min(1 << 15))),
            capacity,
        }
    }

    fn push(&self, samples: &[f32]) {
        let Ok(mut queue) = self.inner.try_lock() else {
            return;
        };
        for &sample in samples {
            if !sample.is_finite() {
                continue;
            }
            if queue.len() >= self.capacity {
                queue.pop_front();
            }
            queue.push_back(sample);
        }
    }

    fn drain_up_to(&self, max: usize, out: &mut Vec<f32>) {
        if let Ok(mut queue) = self.inner.lock() {
            let take = max.min(queue.len());
            out.extend(queue.drain(..take));
        }
    }

    /// 输出回调取一帧：返回 `(样本, 是否欠载)`。
    fn next_frame(&self) -> (f32, bool) {
        match self.inner.try_lock() {
            Ok(mut queue) => match queue.pop_front() {
                Some(value) => (value, false),
                None => (0.0, true),
            },
            Err(_) => (0.0, false),
        }
    }

    fn len(&self) -> usize {
        self.inner.try_lock().map(|queue| queue.len()).unwrap_or(0)
    }
}

/// 单声道线性重采样器（输入速率 -> 输出速率）。
struct LinearResampler {
    step: f32,
    pos: f32,
    prev: f32,
    primed: bool,
}

impl LinearResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        let step = if out_rate == 0 {
            1.0
        } else {
            in_rate as f32 / out_rate as f32
        };
        Self {
            step: step.clamp(0.05, 20.0),
            pos: 0.0,
            prev: 0.0,
            primed: false,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &sample in input {
            if !self.primed {
                self.prev = sample;
                self.primed = true;
                continue;
            }
            while self.pos < 1.0 {
                out.push(self.prev + (sample - self.prev) * self.pos);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = sample;
        }
    }
}

struct OutputTarget {
    queue: Arc<SampleQueue>,
    resampler: Option<LinearResampler>,
}

fn measure_level_db(samples: &[f32]) -> f32 {
    let mut sum = 0.0_f32;
    let mut count = 0_usize;
    for sample in samples {
        if sample.is_finite() {
            sum += sample * sample;
            count += 1;
        }
    }
    if count == 0 {
        return SILENCE_DB;
    }
    let rms = (sum / count as f32).sqrt();
    let db = 20.0 * rms.max(1e-6).log10();
    db.clamp(SILENCE_DB, 6.0)
}

fn smooth_level(prev: f32, next: f32) -> f32 {
    let next = next.clamp(SILENCE_DB, 6.0);
    if next >= prev {
        next
    } else {
        (prev * 0.7 + next * 0.3).clamp(SILENCE_DB, 6.0)
    }
}

fn decay_level(prev: f32) -> f32 {
    (prev - 3.0).max(SILENCE_DB)
}

fn estimate_latency_ms(in_queue: &SampleQueue, targets: &[OutputTarget], in_rate: u32) -> f32 {
    let queued = in_queue.len()
        + targets
            .iter()
            .map(|target| target.queue.len())
            .max()
            .unwrap_or(0);
    let ms = queued as f32 * 1000.0 / in_rate.max(1) as f32 + MIC_ENGINE_POLL_MS as f32;
    ms.clamp(1.0, 500.0)
}

/// 处理链在「降噪/噪声门/增益」之后要插入的一步。
enum PcmStageHook<'a> {
    None,
    Enroll {
        root: &'a Path,
        sample_rate: u32,
    },
    Gate {
        gate: &'a mut VoiceprintGate,
        similarity: f32,
    },
}

/// 单块 PCM 处理：输入电平 → 降噪/噪声门/增益 → （录入或声纹门控）→ 变声 →
/// 音效板混入 → 输出电平。返回 `(输入 dBFS, 输出 dBFS)`。
fn process_mic_pcm(
    root: &Path,
    pcm: &mut [f32],
    dsp: &mut MicDspChain,
    fx: &mut VoiceFxProcessor,
    soundboard_gain_db: f32,
    hook: PcmStageHook<'_>,
) -> (f32, f32) {
    let in_db = measure_level_db(pcm);
    for sample in pcm.iter_mut() {
        *sample = dsp.process_sample(*sample);
    }
    match hook {
        PcmStageHook::None => {}
        PcmStageHook::Enroll { root, sample_rate } => {
            feed_enroll_capture(root, pcm, sample_rate);
        }
        PcmStageHook::Gate { gate, similarity } => {
            for sample in pcm.iter_mut() {
                *sample = gate.process_sample(*sample, similarity);
            }
        }
    }
    fx.process(pcm);
    mix_soundboard_into(root, pcm, soundboard_gain_db);
    for sample in pcm.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
    let out_db = measure_level_db(pcm);
    (in_db, out_db)
}

/// 实时线程把降噪后的 PCM 喂给声纹录入会话；采样率不一致且还没攒样本时自动对齐。
fn feed_enroll_capture(root: &Path, samples: &[f32], sample_rate: u32) {
    if samples.is_empty() {
        return;
    }
    {
        let mut state = lock_runtime();
        if state.enroll_root.as_deref() != Some(root) || state.enroll_simulated {
            return;
        }
        if state.enroll_samples.is_empty() && state.enroll_sample_rate != sample_rate {
            state.enroll_sample_rate = sample_rate;
        }
    }
    let _ = append_enroll_capture(root, samples, sample_rate);
}

fn apply_voice_fx(fx: &mut VoiceFxProcessor, config: &VoiceFxConfig) {
    fx.apply_preset(config.preset);
    if !config.enabled {
        fx.set_enabled(false);
        return;
    }
    fx.set_enabled(true);
    if config.pitch_semitones != 0.0 {
        fx.set_pitch(config.pitch_semitones);
    }
    if config.formant_shift != 0.0 {
        fx.set_formant(config.formant_shift);
    }
    if config.mix > 0.0 {
        fx.set_mix(config.mix);
    }
}

fn mic_input_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let stream_config = config.config();
    let channels = config.channels().max(1) as usize;
    device
        .build_input_stream::<T, _, _>(
            &stream_config,
            move |data: &[T], _| {
                let mut mono: Vec<f32> = Vec::with_capacity(data.len() / channels + 1);
                for frame in data.chunks(channels) {
                    let mut sum = 0.0_f32;
                    for sample in frame {
                        sum += f32::from_sample(*sample);
                    }
                    mono.push(sum / frame.len().max(1) as f32);
                }
                queue.push(&mono);
            },
            move |stream_error| {
                telemetry().xruns.fetch_add(1, Ordering::Relaxed);
                set_engine_error(Some(format!("麦克风采集流出错：{stream_error}")));
            },
            None,
        )
        .map_err(|error| format!("打开麦克风采集流失败：{error}"))
}

fn build_mic_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => mic_input_stream_for::<f32>(device, config, queue),
        cpal::SampleFormat::F64 => mic_input_stream_for::<f64>(device, config, queue),
        cpal::SampleFormat::I16 => mic_input_stream_for::<i16>(device, config, queue),
        cpal::SampleFormat::I32 => mic_input_stream_for::<i32>(device, config, queue),
        cpal::SampleFormat::I8 => mic_input_stream_for::<i8>(device, config, queue),
        cpal::SampleFormat::U16 => mic_input_stream_for::<u16>(device, config, queue),
        cpal::SampleFormat::U32 => mic_input_stream_for::<u32>(device, config, queue),
        cpal::SampleFormat::U8 => mic_input_stream_for::<u8>(device, config, queue),
        other => Err(format!("不支持的采集样本格式：{other:?}")),
    }
}

fn mic_output_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let stream_config = config.config();
    let channels = config.channels().max(1) as usize;
    device
        .build_output_stream::<T, _, _>(
            &stream_config,
            move |data: &mut [T], _| {
                let mut underruns = 0_u64;
                for frame in data.chunks_mut(channels) {
                    let (value, underrun) = queue.next_frame();
                    if underrun {
                        underruns += 1;
                    }
                    let value = value.clamp(-1.0, 1.0);
                    for slot in frame.iter_mut() {
                        *slot = T::from_sample(value);
                    }
                }
                if underruns > 0 {
                    telemetry().underruns.fetch_add(underruns, Ordering::Relaxed);
                }
            },
            move |stream_error| {
                telemetry().xruns.fetch_add(1, Ordering::Relaxed);
                set_engine_error(Some(format!("麦克风输出流出错：{stream_error}")));
            },
            None,
        )
        .map_err(|error| format!("打开输出流失败：{error}"))
}

fn build_mic_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => mic_output_stream_for::<f32>(device, config, queue),
        cpal::SampleFormat::F64 => mic_output_stream_for::<f64>(device, config, queue),
        cpal::SampleFormat::I16 => mic_output_stream_for::<i16>(device, config, queue),
        cpal::SampleFormat::I32 => mic_output_stream_for::<i32>(device, config, queue),
        cpal::SampleFormat::I8 => mic_output_stream_for::<i8>(device, config, queue),
        cpal::SampleFormat::U16 => mic_output_stream_for::<u16>(device, config, queue),
        cpal::SampleFormat::U32 => mic_output_stream_for::<u32>(device, config, queue),
        cpal::SampleFormat::U8 => mic_output_stream_for::<u8>(device, config, queue),
        other => Err(format!("不支持的输出样本格式：{other:?}")),
    }
}

fn resolve_mic_input_device(
    host: &cpal::Host,
    wanted: &str,
) -> Result<(cpal::Device, String), String> {
    let wanted = wanted.trim();
    let devices = host
        .input_devices()
        .map_err(|error| format!("枚举麦克风失败：{error}"))?;
    let mut fallback: Option<(cpal::Device, String)> = None;
    for device in devices {
        let (id, name) = device_identity(&device);
        if name.trim().is_empty() || global_audio::is_vbcable_input(&name) {
            continue;
        }
        if wanted.is_empty() {
            if fallback.is_none() {
                fallback = Some((device, name));
            }
            continue;
        }
        if id == wanted || name == wanted {
            return Ok((device, name));
        }
    }
    if wanted.is_empty() {
        if let Some(device) = host.default_input_device() {
            let (_, name) = device_identity(&device);
            if !name.trim().is_empty() && !global_audio::is_vbcable_input(&name) {
                return Ok((device, name));
            }
        }
        if let Some(pair) = fallback {
            return Ok(pair);
        }
        return Err("没有可用的物理麦克风".to_string());
    }
    Err(format!("找不到麦克风：{wanted}"))
}

fn resolve_virtual_mic_output(
    host: &cpal::Host,
    wanted: &str,
) -> Result<Option<(cpal::Device, String)>, String> {
    let wanted = wanted.trim();
    let devices = host
        .output_devices()
        .map_err(|error| format!("枚举输出设备失败：{error}"))?;
    let mut auto: Option<(cpal::Device, String)> = None;
    for device in devices {
        let (id, name) = device_identity(&device);
        if name.trim().is_empty()
            || !looks_virtual(&name)
            || is_global_reserved_virtual_output(&name)
        {
            continue;
        }
        if wanted.is_empty() {
            if auto.is_none() {
                auto = Some((device, name));
            }
            continue;
        }
        if id == wanted || name == wanted {
            return Ok(Some((device, name)));
        }
    }
    if wanted.is_empty() {
        return Ok(auto);
    }
    Ok(None)
}

fn virtual_mic_output_names(host: &cpal::Host) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            let (_, name) = device_identity(&device);
            if name.trim().is_empty() || !looks_virtual(&name) {
                continue;
            }
            if is_global_reserved_virtual_output(&name) {
                continue;
            }
            names.push(name);
        }
    }
    names
}

fn resolve_monitor_output(host: &cpal::Host) -> Option<(cpal::Device, String)> {
    if let Some(device) = host.default_output_device() {
        let (_, name) = device_identity(&device);
        if !name.trim().is_empty() && !looks_virtual(&name) {
            return Some((device, name));
        }
    }
    let devices = host.output_devices().ok()?;
    for device in devices {
        let (_, name) = device_identity(&device);
        if name.trim().is_empty() || looks_virtual(&name) {
            continue;
        }
        return Some((device, name));
    }
    None
}

fn pick_output_config(
    device: &cpal::Device,
    in_rate: u32,
) -> Option<cpal::SupportedStreamConfig> {
    let default = device.default_output_config().ok();
    let ranges: Vec<cpal::SupportedStreamConfigRange> = device
        .supported_output_configs()
        .map(|ranges| ranges.collect())
        .unwrap_or_default();
    for range in &ranges {
        if range.sample_format() == cpal::SampleFormat::F32
            && range.min_sample_rate() <= in_rate
            && in_rate <= range.max_sample_rate()
        {
            return Some(range.clone().with_sample_rate(in_rate));
        }
    }
    default.or_else(|| {
        ranges
            .into_iter()
            .next()
            .map(|range| range.with_sample_rate(range.min_sample_rate()))
    })
}

fn attach_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    in_rate: u32,
    streams: &mut Vec<cpal::Stream>,
    targets: &mut Vec<OutputTarget>,
) -> Result<(), String> {
    let out_rate = config.sample_rate().max(8_000);
    let queue = Arc::new(SampleQueue::new(out_rate as usize));
    let stream = build_mic_output_stream(device, config, queue.clone())?;
    stream
        .play()
        .map_err(|error| format!("启动输出流失败：{error}"))?;
    streams.push(stream);
    targets.push(OutputTarget {
        queue,
        resampler: if out_rate == in_rate {
            None
        } else {
            Some(LinearResampler::new(in_rate, out_rate))
        },
    });
    Ok(())
}

fn run_mic_engine(root: &Path, stop: &Arc<AtomicBool>) {
    let host = cpal::default_host();
    let mic_config = load_mic(root);

    let (input_device, _input_name) = match resolve_mic_input_device(&host, &mic_config.input_device)
    {
        Ok(pair) => pair,
        Err(error) => {
            set_engine_error(Some(error));
            return;
        }
    };
    let input_config = match input_device.default_input_config() {
        Ok(config) => config,
        Err(error) => {
            set_engine_error(Some(format!("读取麦克风采集格式失败：{error}")));
            return;
        }
    };
    let in_rate = input_config.sample_rate().max(8_000);
    let in_queue = Arc::new(SampleQueue::new(in_rate as usize));
    let input_stream = match build_mic_input_stream(&input_device, &input_config, in_queue.clone()) {
        Ok(stream) => stream,
        Err(error) => {
            set_engine_error(Some(error));
            return;
        }
    };
    if let Err(error) = input_stream.play() {
        set_engine_error(Some(format!("启动麦克风采集流失败：{error}")));
        return;
    }

    let mut output_streams: Vec<cpal::Stream> = Vec::new();
    let mut targets: Vec<OutputTarget> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    // 虚拟麦输出：`CABLE In 16ch` 已被全局输出占用，枚举与解析两处都会剔除；
    // 与全局输出发生通道冲突时也跳过（只留本地监听 / 声纹录入），绝不静默撞车。
    let global = global_audio::status(root);
    let global_active = global.mode == "global" && global.vbcable_installed;
    let cable_count = virtual_mic_output_names(&host).len();
    match resolve_virtual_mic_output(&host, &mic_config.virtual_output_device) {
        Ok(Some((device, name))) => {
            if let Some(reason) = detect_channel_conflict(
                global_active,
                &name,
                global.cable_input_name.as_deref(),
                global.cable_output_name.as_deref(),
                cable_count,
            ) {
                errors.push(reason);
            } else if let Some(config) = pick_output_config(&device, in_rate) {
                if let Err(error) =
                    attach_output_stream(&device, &config, in_rate, &mut output_streams, &mut targets)
                {
                    errors.push(error);
                }
            } else {
                errors.push(format!("虚拟麦设备 {name} 没有可用输出格式"));
            }
        }
        Ok(None) => {}
        Err(error) => errors.push(error),
    }

    // 本地监听：物理扬声器（变声试听 / 无虚拟麦时的唯一出声路径）。
    if load_voice_fx(root).monitor_local {
        if let Some((device, _name)) = resolve_monitor_output(&host) {
            match pick_output_config(&device, in_rate) {
                Some(config) => {
                    if let Err(error) = attach_output_stream(
                        &device,
                        &config,
                        in_rate,
                        &mut output_streams,
                        &mut targets,
                    ) {
                        errors.push(error);
                    }
                }
                None => errors.push("本地监听设备没有可用输出格式".to_string()),
            }
        } else {
            errors.push("没有可用的本地监听输出设备".to_string());
        }
    }

    set_engine_error(if errors.is_empty() {
        None
    } else {
        Some(errors.join("；"))
    });
    telemetry().running.store(true, Ordering::SeqCst);

    let mut dsp = MicDspChain::new(
        MicDspConfig {
            denoise_level: mic_config.denoise_level,
            noise_gate_db: mic_config.noise_gate_db,
            gain_db: mic_config.gain_db,
        },
        in_rate as f32,
    );
    let mut fx = VoiceFxProcessor::new(in_rate as f32);
    apply_voice_fx(&mut fx, &load_voice_fx(root));
    let mut voiceprint = load_voiceprint(root);
    let mut gate = VoiceprintGate::new(
        voiceprint.config.mode,
        voiceprint.config.threshold,
        in_rate as f32,
    );

    let mut chunk: Vec<f32> = Vec::with_capacity(2048);
    let mut resampled: Vec<f32> = Vec::with_capacity(2048);
    let mut sim_window: Vec<f32> = Vec::new();
    let sim_window_len = (in_rate as usize / 2).max(1024);
    let mut similarity = 0.0_f32;
    let mut in_level = SILENCE_DB;
    let mut out_level = SILENCE_DB;
    let mut epoch = u64::MAX;

    while !stop.load(Ordering::SeqCst) {
        let current_epoch = CONFIG_EPOCH.load(Ordering::SeqCst);
        if current_epoch != epoch {
            epoch = current_epoch;
            let mic = load_mic(root);
            dsp.set_config(MicDspConfig {
                denoise_level: mic.denoise_level,
                noise_gate_db: mic.noise_gate_db,
                gain_db: mic.gain_db,
            });
            apply_voice_fx(&mut fx, &load_voice_fx(root));
            voiceprint = load_voiceprint(root);
            gate.set_mode(voiceprint.config.mode);
            gate.set_threshold(voiceprint.config.threshold);
        }

        chunk.clear();
        in_queue.drain_up_to(1024, &mut chunk);
        if chunk.is_empty() {
            in_level = decay_level(in_level);
            out_level = decay_level(out_level);
            publish_mic_levels(
                in_level,
                out_level,
                estimate_latency_ms(&in_queue, &targets, in_rate),
            );
            std::thread::sleep(Duration::from_millis(MIC_ENGINE_POLL_MS));
            continue;
        }
        let drained = chunk.len();

        let enrolling = {
            let state = lock_runtime();
            state.enroll_root.as_deref() == Some(root) && !state.enroll_simulated
        };
        let mut gate_similarity: Option<f32> = None;
        let voiceprint_active =
            voiceprint.enrolled && voiceprint.config.enabled && !voiceprint.embedding.is_empty();
        if !enrolling && voiceprint_active {
            sim_window.extend_from_slice(&chunk);
            if sim_window.len() >= sim_window_len {
                let result = extract_embedding(&sim_window, in_rate);
                similarity = if result.embedding.is_empty() {
                    0.0
                } else {
                    cosine_similarity(&voiceprint.embedding, &result.embedding).clamp(-1.0, 1.0)
                };
                set_voiceprint_live(similarity, similarity >= voiceprint.config.threshold);
                sim_window.clear();
            }
            if voiceprint.config.monitor_isolation {
                gate_similarity = Some(similarity);
            }
        }

        let hook = if enrolling {
            PcmStageHook::Enroll {
                root,
                sample_rate: in_rate,
            }
        } else if let Some(value) = gate_similarity {
            PcmStageHook::Gate {
                gate: &mut gate,
                similarity: value,
            }
        } else {
            PcmStageHook::None
        };
        let mix_gain = lock_runtime().mix_gain_db;
        let (in_db, out_db) = process_mic_pcm(root, &mut chunk, &mut dsp, &mut fx, mix_gain, hook);
        in_level = smooth_level(in_level, in_db);
        out_level = smooth_level(out_level, out_db);
        publish_mic_levels(
            in_level,
            out_level,
            estimate_latency_ms(&in_queue, &targets, in_rate),
        );

        for target in targets.iter_mut() {
            resampled.clear();
            match target.resampler.as_mut() {
                Some(resampler) => resampler.process(&chunk, &mut resampled),
                None => resampled.extend_from_slice(&chunk),
            }
            target.queue.push(&resampled);
        }
        if drained < 128 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    drop(input_stream);
    drop(output_streams);
}

fn mic_engine_main(root: PathBuf, stop: Arc<AtomicBool>, alive: Arc<AtomicBool>) {
    alive.store(true, Ordering::SeqCst);
    let generation = telemetry().generation.fetch_add(1, Ordering::SeqCst) + 1;
    run_mic_engine(&root, &stop);
    alive.store(false, Ordering::SeqCst);
    let telemetry = telemetry();
    if telemetry.generation.load(Ordering::SeqCst) == generation {
        reset_telemetry_idle();
    }
}

struct EngineHandle {
    root: PathBuf,
    signature: String,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    started_at: Instant,
}

fn engine_slot() -> &'static Mutex<Option<EngineHandle>> {
    static SLOT: OnceLock<Mutex<Option<EngineHandle>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn lock_engine_slot() -> std::sync::MutexGuard<'static, Option<EngineHandle>> {
    engine_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn engine_signature(root: &Path) -> String {
    let mic = load_mic(root);
    let fx = load_voice_fx(root);
    format!(
        "{}|{}|{}",
        mic.input_device, mic.virtual_output_device, fx.monitor_local
    )
}

fn mic_engine_desired(root: &Path) -> bool {
    if load_mic(root).enabled {
        return true;
    }
    if load_voice_fx(root).monitor_local {
        return true;
    }
    let state = lock_runtime();
    state.enroll_root.as_deref() == Some(root) && !state.enroll_simulated
}

/// 单调度入口：按当前配置决定实时麦道线程的启动 / 重启 / 关闭。
///
/// 关闭态不保留任何线程与 cpal 流（0% CPU）。调用方不得持有 `runtime` 锁。
fn sync_mic_engine(root: &Path) {
    let want = mic_engine_desired(root);
    let signature = engine_signature(root);
    let mut detached: Option<std::thread::JoinHandle<()>> = None;
    {
        let mut slot = lock_engine_slot();
        let satisfied = slot.as_ref().is_some_and(|handle| {
            handle.root == root
                && handle.signature == signature
                && !handle.stop.load(Ordering::SeqCst)
                && (handle.alive.load(Ordering::SeqCst)
                    || handle.started_at.elapsed() < Duration::from_secs(2))
        });
        if want && !satisfied {
            if let Some(mut old) = slot.take() {
                old.stop.store(true, Ordering::SeqCst);
                detached = old.join.take();
            }
            let stop = Arc::new(AtomicBool::new(false));
            let alive = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            let worker_alive = alive.clone();
            let worker_root = root.to_path_buf();
            let spawned = std::thread::Builder::new()
                .name("lunac-mic-pipeline".to_string())
                .spawn(move || mic_engine_main(worker_root, worker_stop, worker_alive));
            match spawned {
                Ok(join) => {
                    *slot = Some(EngineHandle {
                        root: root.to_path_buf(),
                        signature,
                        stop,
                        alive,
                        join: Some(join),
                        started_at: Instant::now(),
                    });
                }
                Err(error) => {
                    set_engine_error(Some(format!("启动麦道实时线程失败：{error}")));
                    reset_telemetry_idle();
                }
            }
        } else if !want && slot.is_some() {
            if let Some(mut old) = slot.take() {
                old.stop.store(true, Ordering::SeqCst);
                detached = old.join.take();
            }
            reset_telemetry_idle();
        }
    }
    // 旧线程看到 stop 后会在一个轮询周期内退出并释放 cpal 流；这里不阻塞调用方。
    drop(detached);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-mic-pipeline-{name}-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn channel_conflict_blocks_the_only_shared_cable() {
        let reason = detect_channel_conflict(
            true,
            "CABLE Input (VB-Audio Virtual Cable)",
            Some("CABLE Input (VB-Audio Virtual Cable)"),
            Some("CABLE Output (VB-Audio Virtual Cable)"),
            1,
        );
        assert!(reason.is_some());
        let text = reason.unwrap();
        assert!(text.contains("共用") || text.contains("VB-Cable"));
    }

    #[test]
    fn second_cable_is_allowed() {
        assert!(detect_channel_conflict(
            true,
            "CABLE-B Input",
            Some("CABLE Input"),
            Some("CABLE Output"),
            2,
        )
        .is_none());
        assert!(detect_channel_conflict(false, "CABLE Input", None, None, 1).is_none());
        assert!(detect_channel_conflict(true, "Speakers", None, None, 2).is_none());
    }

    #[test]
    fn spatial_presets_scan_cache_and_config_round_trips() {
        let root = temp_root("spatial");
        let hrir = hrir_dir(&root);
        std::fs::create_dir_all(&hrir).unwrap();
        std::fs::write(hrir.join("my-room.wav"), b"RIFF").unwrap();

        let presets = spatial_presets(&root);
        let list = presets["presets"].as_array().unwrap();
        assert!(list.iter().any(|item| item["id"] == "studio_near"));
        assert!(list.iter().any(|item| item["name"] == "my-room"));

        let value = set_spatial_config(
            &root,
            &json!({
                "enabled": true,
                "mode": "stereo_virtual",
                "presetId": "cinema_71",
                "wetDry": 0.6,
            }),
        )
        .unwrap();
        assert!((value["config"]["wetDry"].as_f64().unwrap() - 0.6).abs() < 1e-6);
        assert_eq!(load_spatial(&root).preset_id, "cinema_71");
        assert!(set_spatial_config(&root, &json!({ "wetDry": 1.5 })).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn soundboard_clips_add_list_and_delete() {
        let root = temp_root("soundboard");
        let clip_file = root.join("clap.wav");
        std::fs::write(&clip_file, b"RIFF").unwrap();
        let added = add_soundboard_clip(
            &root,
            &json!({
                "name": "掌声",
                "path": clip_file.to_string_lossy(),
                "hotkey": "Ctrl+1",
                "gainDb": -3.0,
                "monitorLocal": false,
                "sendToMic": true,
            }),
        )
        .unwrap();
        let id = added["clip"]["id"].as_str().unwrap().to_string();
        assert_eq!(soundboard_clips(&root)["clips"].as_array().unwrap().len(), 1);

        let deleted = delete_soundboard_clip(&root, &id).unwrap();
        assert_eq!(deleted["clips"].as_array().unwrap().len(), 0);
        assert!(delete_soundboard_clip(&root, &id).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn voiceprint_prompt_matches_the_three_sentence_spec() {
        let prompt = voiceprint_prompt();
        let sentences = prompt["sentences"].as_array().unwrap();
        assert_eq!(sentences.len(), 3);
        assert!(sentences[0]["text"].as_str().unwrap().contains("今天天气晴朗"));
        assert!(sentences[1]["text"].as_str().unwrap().contains("清晨四点十分"));
        assert!(sentences[2]["text"].as_str().unwrap().contains("注意！左边脚步声"));
        assert_eq!(prompt["qualityGate"]["minNetSpeechSecs"], 6.0);
        assert_eq!(prompt["qualityGate"]["minSnrDb"], 10.0);
        assert_eq!(prompt["minNetSpeechSecs"], 6.0);
        assert_eq!(prompt["minSnrDb"], 10.0);
    }

    #[test]
    fn simulated_enrollment_round_trip() {
        let root = temp_root("voiceprint");
        let started = start_enroll(&root, &json!({ "simulated": true })).unwrap();
        assert_eq!(started["active"], true);
        assert_eq!(started["enrolling"], true);
        let finished = finish_enroll(&root, &json!({})).unwrap();
        assert_eq!(finished["enrolled"], true);
        assert!(finished["qualityScore"].as_f64().unwrap() > 0.5);
        assert!(finished["qualityScore"].as_f64().unwrap() <= 100.0);
        assert_eq!(finished["status"]["enrolling"], false);
        let status = voiceprint_status(&root);
        assert_eq!(status["enrolled"], true);
        assert_eq!(status["gateOpen"], true);
        assert!(load_voiceprint(&root).embedding.len() == tuning_engine::voice_dsp::VOICEPRINT_DIMS);

        let updated = set_voiceprint_config(
            &root,
            &json!({ "enabled": true, "mode": "tse", "threshold": 0.66, "monitorIsolation": false }),
        )
        .unwrap();
        assert_eq!(updated["config"]["mode"], "tse");

        let deleted = delete_voiceprint(&root);
        assert_eq!(deleted["enrolled"], false);
        assert!(load_voiceprint(&root).embedding.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn voice_fx_config_validates_ranges_and_persists() {
        let root = temp_root("voice-fx");
        let value = set_voice_fx_config(
            &root,
            &json!({
                "enabled": true,
                "preset": "chipmunk",
                "pitchSemitones": 7.0,
                "formantShift": 0.4,
                "mix": 1.0,
                "monitorLocal": true,
            }),
        )
        .unwrap();
        assert_eq!(value["config"]["preset"], "chipmunk");
        assert!(load_voice_fx(&root).enabled);
        assert!(set_voice_fx_config(&root, &json!({ "preset": "nope" })).is_err());
        assert!(set_voice_fx_config(&root, &json!({ "pitchSemitones": 20.0 })).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn soundboard_mix_into_buffer_advances_and_is_finite() {
        let root = temp_root("soundboard-mix");
        {
            let mut state = lock_runtime();
            state.mix_pcm = vec![0.5, -0.5, 0.25];
            state.mix_pos = 0;
        }
        let mut out = [0.0_f32; 4];
        mix_soundboard_into(&root, &mut out, 0.0);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert!((out[1] + 0.5).abs() < 1e-6);
        assert!((out[2] - 0.25).abs() < 1e-6);
        assert!(out[3] == 0.0);
        assert!(lock_runtime().mix_pcm.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn virtual_mic_outputs_exclude_global_cable_in_16ch() {
        let names: Vec<String> = vec![
            "CABLE In 16ch (VB-Audio Virtual Cable)".to_string(),
            "CABLE Input (VB-Audio Virtual Cable)".to_string(),
            "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)".to_string(),
            "Speakers (Realtek Audio)".to_string(),
        ];
        let (available, excluded) = filter_virtual_mic_outputs(&names);
        assert!(available
            .iter()
            .all(|name| !name.contains("16ch") && !name.contains("In 16ch")));
        assert_eq!(excluded.len(), 1);
        assert!(excluded[0].contains("CABLE In 16ch"));
        assert!(available
            .iter()
            .any(|name| name == "CABLE Input (VB-Audio Virtual Cable)"));
        assert!(available
            .iter()
            .any(|name| name.starts_with("VoiceMeeter Input")));
        assert!(available.iter().all(|name| !name.contains("Speakers")));
        assert!(is_global_reserved_virtual_output(
            "CABLE In 16ch (VB-Audio Virtual Cable)"
        ));
        assert!(!is_global_reserved_virtual_output(
            "CABLE Input (VB-Audio Virtual Cable)"
        ));

        // 只有一条被全局输出占用的 16ch 虚拟麦时：没有可用虚拟麦，只能本地监听。
        let only_reserved = vec!["CABLE In 16ch (VB-Audio Virtual Cable)".to_string()];
        let (none_left, dropped) = filter_virtual_mic_outputs(&only_reserved);
        assert!(none_left.is_empty());
        assert_eq!(dropped.len(), 1);
        assert_eq!(
            VIRTUAL_OUTPUT_UNAVAILABLE_HINT,
            "未检测到独立虚拟麦，当前仅本地监听可用"
        );
    }

    #[test]
    fn mic_config_drops_global_reserved_cable_in_16ch() {
        let root = temp_root("reserved-cable");
        let outcome = set_mic_config(
            &root,
            &json!({
                "enabled": false,
                "inputDevice": "麦克风 (USB Audio)",
                "virtualOutputDevice": "CABLE In 16ch (VB-Audio Virtual Cable)",
            }),
        );
        match outcome {
            MicConfigOutcome::Applied(value) => {
                assert_eq!(value["virtualOutputDevice"].as_str(), Some(""));
                assert!(value.get("virtualOutputAvailable").is_some());
                assert!(value["excludedVirtualOutputs"].is_array());
            }
            MicConfigOutcome::ChannelConflict(_) => panic!("关闭态不应报通道冲突"),
            MicConfigOutcome::Invalid(error) => panic!("保存失败：{error}"),
        }
        let saved = load_mic(&root);
        assert!(saved.virtual_output_device.is_empty());
        assert_eq!(saved.input_device, "麦克风 (USB Audio)");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mic_pcm_pipeline_updates_realtime_levels() {
        let root = temp_root("pcm-levels");
        let sample_rate = 48_000_u32;
        let mut dsp = MicDspChain::new(
            MicDspConfig {
                denoise_level: DenoiseLevel::Off,
                noise_gate_db: -60.0,
                gain_db: 0.0,
            },
            sample_rate as f32,
        );
        let mut fx = VoiceFxProcessor::new(sample_rate as f32);
        let mut pcm: Vec<f32> = (0..4_800)
            .map(|index| {
                (index as f32 * 440.0 * std::f32::consts::TAU / sample_rate as f32).sin() * 0.5
            })
            .collect();
        let (in_db, out_db) =
            process_mic_pcm(&root, &mut pcm, &mut dsp, &mut fx, 0.0, PcmStageHook::None);
        assert!(in_db > -20.0 && in_db < 0.0, "input level {in_db}");
        assert!(out_db > -30.0, "output level {out_db}");
        assert!(pcm.iter().all(|sample| sample.is_finite()));

        publish_mic_levels(in_db, out_db, 12.5);
        let snapshot = telemetry_snapshot();
        assert!(snapshot.input_level_db > -20.0);
        assert!(snapshot.output_level_db > -30.0);
        assert!((snapshot.latency_ms - 12.5).abs() < 0.01);

        // 静音块必须让电平回到静音底（读数随真实 PCM 跳动，而不是常量）。
        let mut silence = vec![0.0_f32; 4_800];
        let (quiet_in, quiet_out) =
            process_mic_pcm(&root, &mut silence, &mut dsp, &mut fx, 0.0, PcmStageHook::None);
        assert!(quiet_in <= -59.0, "quiet input {quiet_in}");
        assert!(quiet_out <= -59.0, "quiet output {quiet_out}");

        reset_telemetry_idle();
        let idle = telemetry_snapshot();
        assert!(!idle.running);
        assert!((idle.latency_ms).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&root);
    }
}
