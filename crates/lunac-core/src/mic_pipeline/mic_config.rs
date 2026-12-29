// A2：麦克风链配置 / 设备快照 / 通道冲突检测。

use super::*;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use tuning_engine::voice_dsp::DenoiseLevel;
use crate::global_audio;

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

pub(super) fn looks_virtual(name: &str) -> bool {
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

pub(super) fn device_identity(device: &cpal::Device) -> (String, String) {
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
