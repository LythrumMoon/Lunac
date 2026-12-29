// A3：声纹录入会话 / 门控状态 / 相似度。

use super::*;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tuning_engine::voice_dsp::{
    cosine_similarity,
    extract_embedding,
    VoiceprintMode,
    VOICEPRINT_MIN_SNR_DB,
    VOICEPRINT_MIN_SPEECH_SECS,
};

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
