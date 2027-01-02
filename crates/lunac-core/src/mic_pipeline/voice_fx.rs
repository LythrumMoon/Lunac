// A4：变声器配置面。

use super::*;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tuning_engine::voice_dsp::VoiceFxPreset;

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
    let mut preset_changed = false;
    if let Some(raw) = get_str(body, &["preset"]) {
        let parsed = VoiceFxPreset::parse(&raw)
            .ok_or_else(|| format!("未知变声预设：{raw}"))?;
        if parsed != config.preset {
            preset_changed = true;
            config.preset = parsed;
            // 切换预设时立即同步该预设的默认 pitch / formant / mix，避免沿用旧预设的 0.0。
            let mut probe = tuning_engine::voice_dsp::VoiceFxProcessor::new(48_000.0);
            probe.apply_preset(parsed);
            let (p, f, m) = probe.params();
            config.pitch_semitones = p;
            config.formant_shift = f;
            config.mix = m;
            if get_bool(body, &["enabled"]).is_none() {
                config.enabled = parsed != VoiceFxPreset::Off;
            }
        }
    }
    if let Some(enabled) = get_bool(body, &["enabled"]) {
        config.enabled = enabled;
        // 单独打开开关但当前仍为 off / mix=0 时，至少给一个温和可见默认混合度，防止开了没反应。
        if enabled && !preset_changed && config.mix <= 0.0 && config.preset != VoiceFxPreset::Off {
            let mut probe = tuning_engine::voice_dsp::VoiceFxProcessor::new(48_000.0);
            probe.apply_preset(config.preset);
            config.mix = probe.params().2.max(0.5);
        }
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
