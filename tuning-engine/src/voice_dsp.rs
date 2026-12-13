// ── 麦克风 DSP / 声纹 / 变声（第四阶段 A2–A4）────────────────────────
//
// 三块都在这里，彼此不依赖设备：
//   · A2 `MicDspChain`：噪声门 + 软拐点压缩 + 纯 Rust 自适应噪声底抑制。
//     逐样本、零分配，适合直接挂进音频回调。
//   · A3 `VoiceprintEngine` / `VoiceprintGate`：32 维 L2 归一化声纹向量、
//     质量门禁、余弦相似度与平滑门控。模型（ONNX）永远是可选的；没下载时
//     这套纯 Rust 特征就是稳定降级路径。
//   · A4 `VoiceFxProcessor`：双读头 overlap-add 变调 + formant tilt EQ +
//     对讲机 / 机器人 / 大厅 / 广播 / 花栗鼠 / 低沉 六种预设。
//
// **不引入任何 C/C++ 构建依赖**：所有算法都是朴素 Rust。ONNX / HRIR 的缓存
// 目录由上层 `lunac_core` 负责，本文件只提供纯 DSP。

use crate::fft::{fft_in_place, hann_window};
use serde::{Deserialize, Serialize};

fn ms_coeff(milliseconds: f32, sample_rate: f32) -> f32 {
    if milliseconds <= 0.0 || sample_rate <= 0.0 {
        return 1.0;
    }
    (1.0 - (-1.0 / (milliseconds * 0.001 * sample_rate)).exp()).clamp(0.0, 1.0)
}

fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn linear_to_db(value: f32) -> f32 {
    20.0 * value.max(1e-9).log10()
}

// ═════════════════════════════════════════════════════════════════════
// A2：降噪 / 噪声门 / 压缩器
// ═════════════════════════════════════════════════════════════════════

/// 降噪档位。`Rnnoise` / `Deepfilter` 是接口名，当前都用纯 Rust 自适应
/// 噪声底 + 频谱包络抑制实现；将来 ONNX 模型到位后可无缝替换内部实现。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenoiseLevel {
    Off,
    Rnnoise,
    Deepfilter,
}

impl Default for DenoiseLevel {
    fn default() -> Self {
        Self::Off
    }
}

impl DenoiseLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Rnnoise => "rnnoise",
            Self::Deepfilter => "deepfilter",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "rnnoise" | "rnn" => Some(Self::Rnnoise),
            "deepfilter" | "deep_filter" | "deepfilternet" => Some(Self::Deepfilter),
            _ => None,
        }
    }

    fn strength(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Rnnoise => 1.0,
            Self::Deepfilter => 1.6,
        }
    }
}

/// 麦克风链的实时参数。
#[derive(Debug, Clone, Copy)]
pub struct MicDspConfig {
    pub denoise_level: DenoiseLevel,
    /// 噪声门阈值（dBFS）。
    pub noise_gate_db: f32,
    /// 输入增益（dB）。
    pub gain_db: f32,
}

impl Default for MicDspConfig {
    fn default() -> Self {
        Self {
            denoise_level: DenoiseLevel::Off,
            noise_gate_db: -45.0,
            gain_db: 0.0,
        }
    }
}

/// 独立麦克风处理链：输入增益 → 自适应降噪 → 噪声门 → 软拐点压缩。
#[derive(Debug, Clone)]
pub struct MicDspChain {
    config: MicDspConfig,
    sample_rate: f32,
    gate_gain: f32,
    gate_open: bool,
    level_env: f32,
    level_attack: f32,
    level_release: f32,
    gate_attack: f32,
    gate_release: f32,
    floor_coeff: f32,
    denoise_attack: f32,
    denoise_release: f32,
    noise_floor: f32,
    denoise_gain: f32,
    comp_env: f32,
    comp_attack: f32,
    comp_release: f32,
    comp_gain: f32,
}

impl MicDspChain {
    pub fn new(config: MicDspConfig, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(8_000.0);
        Self {
            config,
            sample_rate,
            gate_gain: 0.0,
            gate_open: false,
            level_env: 0.0,
            level_attack: ms_coeff(1.0, sample_rate),
            level_release: ms_coeff(50.0, sample_rate),
            gate_attack: ms_coeff(3.0, sample_rate),
            gate_release: ms_coeff(60.0, sample_rate),
            floor_coeff: (1.0 / (sample_rate * 0.5)).clamp(0.00001, 0.01),
            denoise_attack: ms_coeff(5.0, sample_rate),
            denoise_release: ms_coeff(40.0, sample_rate),
            noise_floor: 0.0,
            denoise_gain: 1.0,
            comp_env: 0.0,
            comp_attack: ms_coeff(5.0, sample_rate),
            comp_release: ms_coeff(80.0, sample_rate),
            comp_gain: 1.0,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn config(&self) -> MicDspConfig {
        self.config
    }

    pub fn set_config(&mut self, config: MicDspConfig) {
        self.config = config;
    }

    pub fn set_denoise_level(&mut self, level: DenoiseLevel) {
        self.config.denoise_level = level;
    }

    pub fn reset(&mut self) {
        self.gate_gain = 0.0;
        self.gate_open = false;
        self.level_env = 0.0;
        self.noise_floor = 0.0;
        self.denoise_gain = 1.0;
        self.comp_env = 0.0;
        self.comp_gain = 1.0;
    }

    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        if !input.is_finite() {
            return 0.0;
        }
        let gain = db_to_linear(self.config.gain_db);
        let mut x = input * gain;

        // 1) 电平包络（快 attack / 慢 release），用 RMS 口径，避免峰值抖。
        let power = x * x;
        let level_coeff = if power > self.level_env * self.level_env {
            self.level_attack
        } else {
            self.level_release
        };
        let target_power = power;
        let smoothed_power =
            self.level_env * self.level_env + (target_power - self.level_env * self.level_env) * level_coeff;
        self.level_env = smoothed_power.max(0.0).sqrt();

        // 2) 自适应噪声底：安静段跟踪稳态底噪，明显高于底噪的语音段几乎不动。
        if self.noise_floor <= 1e-6 {
            self.noise_floor = self.level_env.clamp(1e-6, 0.12);
        } else if self.level_env < 0.12 {
            self.noise_floor += (self.level_env - self.noise_floor) * self.floor_coeff;
        } else {
            // 语音段：只极慢地回落，避免把讲话声学成噪声底。
            self.noise_floor *= 0.999_995;
        }
        self.noise_floor = self.noise_floor.clamp(1e-7, 0.5);

        // 3) 纯 Rust 抑制：Wiener 风格的谱包络减法。稳态风扇 / 键盘底噪
        //    与 noise_floor 同量级 ⇒ 增益接近 0；语音远高于底噪 ⇒ 接近 1。
        let strength = self.config.denoise_level.strength();
        let target_denoise = if strength <= 0.0 {
            1.0
        } else {
            let ratio = self.noise_floor / self.level_env.max(self.noise_floor);
            (1.0 - ratio * (0.55 + 0.45 * strength)).clamp(0.0, 1.0)
        };
        let denoise_coeff = if target_denoise > self.denoise_gain {
            self.denoise_attack
        } else {
            self.denoise_release
        };
        self.denoise_gain += (target_denoise - self.denoise_gain) * denoise_coeff;
        x *= self.denoise_gain;

        // 4) 平滑噪声门：3ms 开、60ms 关。阈值带一点迟滞，避免边界抖动。
        let open_threshold = db_to_linear(self.config.noise_gate_db);
        let close_threshold = open_threshold * 0.7;
        if self.gate_open {
            if self.level_env < close_threshold {
                self.gate_open = false;
            }
        } else if self.level_env >= open_threshold {
            self.gate_open = true;
        }
        let gate_target = if self.gate_open { 1.0 } else { 0.0 };
        let gate_coeff = if gate_target > self.gate_gain {
            self.gate_attack
        } else {
            self.gate_release
        };
        self.gate_gain += (gate_target - self.gate_gain) * gate_coeff;
        x *= self.gate_gain;

        // 5) 软拐点压缩：阈值 -18dBFS、3:1、6dB knee。
        let abs = x.abs();
        let comp_coeff = if abs > self.comp_env {
            self.comp_attack
        } else {
            self.comp_release
        };
        self.comp_env += (abs - self.comp_env) * comp_coeff;
        let level_db = linear_to_db(self.comp_env);
        let over = level_db + 18.0;
        let knee = 6.0_f32;
        let ratio = 3.0_f32;
        let reduction_db = if over <= -knee * 0.5 {
            0.0
        } else if over < knee * 0.5 {
            let t = (over + knee * 0.5) / knee;
            t * t * knee * 0.5 * (1.0 - 1.0 / ratio)
        } else {
            over * (1.0 - 1.0 / ratio)
        };
        let target_comp = 10.0_f32.powf(-reduction_db / 20.0);
        let comp_coeff = if target_comp > self.comp_gain {
            self.comp_attack
        } else {
            self.comp_release
        };
        self.comp_gain += (target_comp - self.comp_gain) * comp_coeff;
        x *= self.comp_gain;

        if !x.is_finite() {
            0.0
        } else {
            x.clamp(-1.0, 1.0)
        }
    }

    /// 整块原地处理（音频回调里可直接用）。
    pub fn process(&mut self, samples: &mut [f32]) {
        for sample in samples.iter_mut() {
            *sample = self.process_sample(*sample);
        }
    }
}

// ═════════════════════════════════════════════════════════════════════
// A3：声纹提取 / 相似度 / 门控
// ═════════════════════════════════════════════════════════════════════

pub const VOICEPRINT_DIMS: usize = 32;
pub const VOICEPRINT_MIN_SPEECH_SECS: f32 = 6.0;
pub const VOICEPRINT_MIN_SNR_DB: f32 = 10.0;

/// 声纹录入结果。`ok == false` 时 `error` 是给用户看的中文原因。
#[derive(Debug, Clone)]
pub struct VoiceprintEnrollResult {
    pub ok: bool,
    pub embedding: Vec<f32>,
    pub net_speech_secs: f32,
    pub clip_count: u32,
    pub snr_db: f32,
    /// 0.0–1.0，面板直接显示为百分比。
    pub quality_score: f32,
    pub error: Option<String>,
}

/// 声纹门控工作模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceprintMode {
    /// 25–40ms 平滑关门：相似度低于阈值就逐渐静音。
    Gate,
    /// 轻量 TSE 条件分离：相似度越低衰减越深，但不是硬关。
    Tse,
}

impl Default for VoiceprintMode {
    fn default() -> Self {
        Self::Gate
    }
}

impl VoiceprintMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gate => "gate",
            Self::Tse => "tse",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gate" | "gating" => Some(Self::Gate),
            "tse" | "separate" | "separation" => Some(Self::Tse),
            _ => None,
        }
    }
}

/// 纯 Rust 声纹特征提取器。
///
/// 32 维 = 28 个对数频带能量 + 过零率 + 基音强度 + 谱质心 + 谱滚降。
/// 全部 L2 归一化后，余弦相似度对音量不敏感，适合做声纹门控。
#[derive(Debug, Clone, Copy, Default)]
pub struct VoiceprintEngine;

impl VoiceprintEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn extract_embedding(&self, samples: &[f32], sample_rate: u32) -> VoiceprintEnrollResult {
        extract_embedding(samples, sample_rate)
    }
}

/// 便捷自由函数，等价于 `VoiceprintEngine::new().extract_embedding(...)`。
pub fn extract_embedding(samples: &[f32], sample_rate: u32) -> VoiceprintEnrollResult {
    let sr = sample_rate.max(8_000) as f32;
    let frame_size = 512_usize;
    let hop = 256_usize;
    let window = hann_window(frame_size);
    let n_bands = 28_usize;
    let nyquist = sr * 0.5;

    let mut clip_count = 0_u32;
    for sample in samples {
        if sample.abs() >= 0.999 {
            clip_count += 1;
        }
    }

    if samples.len() < frame_size {
        return failed_result(
            clip_count,
            "录音太短，请完整朗读三句台词并保持 10–15 秒。",
        );
    }

    let frame_count = 1 + (samples.len() - frame_size) / hop;
    // 每帧能量（时域均方），用于语音活动 / 信噪比 / 净时长。
    let mut energies = Vec::with_capacity(frame_count);
    // 频带能量与四个辅助特征的累加器。
    let mut band_energy = vec![0.0_f64; n_bands];
    let mut zcr_sum = 0.0_f64;
    let mut pitch_sum = 0.0_f64;
    let mut centroid_sum = 0.0_f64;
    let mut rolloff_sum = 0.0_f64;
    let mut speech_frames = 0_usize;

    for frame_index in 0..frame_count {
        let start = frame_index * hop;
        let frame = &samples[start..start + frame_size];
        let energy = frame
            .iter()
            .map(|v| (*v as f64) * (*v as f64))
            .sum::<f64>()
            / frame_size as f64;
        energies.push(energy as f32);
    }

    // 噪声底 / 语音峰：用分位数，避免单帧爆音把阈值抬高。
    let mut sorted = energies.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let noise_floor = sorted[sorted.len() / 10].max(1e-10) as f64;
    let peak = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)].max(1e-10) as f64;
    let speech_threshold = (noise_floor * 4.0).max(peak * 0.04).max(1e-9);

    for (frame_index, energy) in energies.iter().enumerate() {
        if (*energy as f64) < speech_threshold {
            continue;
        }
        speech_frames += 1;
        let start = frame_index * hop;
        let frame = &samples[start..start + frame_size];

        let mut re = vec![0.0_f64; frame_size];
        let mut im = vec![0.0_f64; frame_size];
        for (i, sample) in frame.iter().enumerate() {
            re[i] = (*sample as f64) * window[i];
        }
        if fft_in_place(&mut re, &mut im).is_err() {
            continue;
        }
        let bins = frame_size / 2;
        let mags: Vec<f64> = (0..=bins)
            .map(|bin| (re[bin] * re[bin] + im[bin] * im[bin]).sqrt())
            .collect();
        let bin_hz = sr as f64 / frame_size as f64;

        // 28 个对数频带：80Hz → min(8kHz, 0.95 * Nyquist)。
        let low_hz = 80.0_f64;
        let high_hz = 8_000.0_f64.min(nyquist as f64 * 0.95).max(low_hz * 1.5);
        let log_low = low_hz.ln();
        let log_high = high_hz.ln();
        for band in 0..n_bands {
            let lo = (log_low + (log_high - log_low) * band as f64 / n_bands as f64).exp();
            let hi =
                (log_low + (log_high - log_low) * (band + 1) as f64 / n_bands as f64).exp();
            let bin_lo = (lo / bin_hz).floor().max(1.0) as usize;
            let bin_hi = (hi / bin_hz).ceil().min(bins as f64) as usize;
            let mut sum = 0.0;
            for bin in bin_lo..=bin_hi.max(bin_lo) {
                if let Some(mag) = mags.get(bin) {
                    sum += mag * mag;
                }
            }
            band_energy[band] += sum / (bin_hi.saturating_sub(bin_lo) + 1).max(1) as f64;
        }

        // 过零率。
        let mut crossings = 0_usize;
        for pair in frame.windows(2) {
            if (pair[0] >= 0.0) != (pair[1] >= 0.0) {
                crossings += 1;
            }
        }
        zcr_sum += crossings as f64 / frame_size as f64;

        // 基音强度：80–400Hz 归一化自相关峰值。
        let min_lag = (sr as f64 / 400.0).max(2.0) as usize;
        let max_lag = (sr as f64 / 80.0).min((frame_size / 2) as f64) as usize;
        let mean = frame.iter().map(|v| *v as f64).sum::<f64>() / frame_size as f64;
        let centered: Vec<f64> = frame.iter().map(|v| *v as f64 - mean).collect();
        let zero_lag: f64 = centered.iter().map(|v| v * v).sum();
        let mut best = 0.0_f64;
        if zero_lag > 1e-12 {
            for lag in min_lag..=max_lag.max(min_lag) {
                let mut acc = 0.0;
                for i in 0..(frame_size - lag) {
                    acc += centered[i] * centered[i + lag];
                }
                best = best.max(acc / zero_lag);
            }
        }
        pitch_sum += best.clamp(0.0, 1.0);

        // 谱质心 / 85% 滚降。
        let total: f64 = mags.iter().sum();
        if total > 1e-12 {
            let centroid: f64 = mags
                .iter()
                .enumerate()
                .map(|(bin, mag)| bin as f64 * bin_hz * mag)
                .sum::<f64>()
                / total;
            centroid_sum += (centroid / nyquist as f64).clamp(0.0, 1.0);
            let target = total * 0.85;
            let mut running = 0.0;
            let mut rolloff_bin = 0_usize;
            for (bin, mag) in mags.iter().enumerate() {
                running += mag;
                if running >= target {
                    rolloff_bin = bin;
                    break;
                }
            }
            rolloff_sum += (rolloff_bin as f64 * bin_hz / nyquist as f64).clamp(0.0, 1.0);
        }
    }

    let net_speech_secs = speech_frames as f32 * hop as f32 / sr;
    let signal_power = if speech_frames > 0 {
        let sum: f64 = energies
            .iter()
            .filter(|energy| (**energy as f64) >= speech_threshold)
            .map(|energy| *energy as f64)
            .sum();
        sum / speech_frames as f64
    } else {
        0.0
    };
    let snr_db = if signal_power <= 1e-12 {
        0.0
    } else {
        (10.0 * (signal_power / noise_floor).log10()).clamp(0.0, 60.0) as f32
    };

    // 组合 32 维向量。
    let mut embedding = vec![0.0_f32; VOICEPRINT_DIMS];
    for band in 0..n_bands {
        let mean = band_energy[band] / speech_frames.max(1) as f64;
        embedding[band] = (1.0 + mean).ln() as f32;
    }
    let denom = speech_frames.max(1) as f64;
    embedding[28] = (zcr_sum / denom) as f32;
    embedding[29] = (pitch_sum / denom) as f32;
    embedding[30] = (centroid_sum / denom) as f32;
    embedding[31] = (rolloff_sum / denom) as f32;
    let norm = embedding
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    if norm > 1e-9 {
        for value in &mut embedding {
            *value /= norm;
        }
    }

    let quality_score = ((snr_db / 25.0).clamp(0.0, 1.0) * 0.45
        + (net_speech_secs / 10.0).clamp(0.0, 1.0) * 0.4
        + if clip_count == 0 { 0.15 } else { 0.0 })
    .clamp(0.0, 1.0);

    let mut errors = Vec::new();
    if net_speech_secs < VOICEPRINT_MIN_SPEECH_SECS {
        errors.push(format!(
            "有效语音净时长不足 {VOICEPRINT_MIN_SPEECH_SECS:.1} 秒（当前 {net_speech_secs:.1} 秒），请完整朗读三句台词。"
        ));
    }
    if clip_count > 0 {
        errors.push(format!(
            "检测到持续削波（{clip_count} 个样本），请降低麦克风增益后重新录入。"
        ));
    }
    if snr_db < VOICEPRINT_MIN_SNR_DB {
        errors.push(format!(
            "信噪比不足 {VOICEPRINT_MIN_SNR_DB:.1} dB（当前 {snr_db:.1} dB），请换到更安静的环境。"
        ));
    }

    VoiceprintEnrollResult {
        ok: errors.is_empty(),
        embedding,
        net_speech_secs,
        clip_count,
        snr_db,
        quality_score,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join(" "))
        },
    }
}

fn failed_result(clip_count: u32, message: &str) -> VoiceprintEnrollResult {
    VoiceprintEnrollResult {
        ok: false,
        embedding: vec![0.0; VOICEPRINT_DIMS],
        net_speech_secs: 0.0,
        clip_count,
        snr_db: 0.0,
        quality_score: 0.0,
        error: Some(message.to_string()),
    }
}

/// 余弦相似度。任一向量为空 / 零范数时返回 0，绝不产生 NaN。
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0_f32;
    let mut norm_a = 0.0_f32;
    let mut norm_b = 0.0_f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a <= 1e-12 || norm_b <= 1e-12 {
        return 0.0;
    }
    (dot / (norm_a.sqrt() * norm_b.sqrt())).clamp(-1.0, 1.0)
}

/// 实时声纹门控：相似度 → 平滑增益，非目标说话人渐弱而不是硬切。
#[derive(Debug, Clone)]
pub struct VoiceprintGate {
    mode: VoiceprintMode,
    threshold: f32,
    sample_rate: f32,
    gain: f32,
    attack: f32,
    release: f32,
}

impl VoiceprintGate {
    pub fn new(mode: VoiceprintMode, threshold: f32, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(8_000.0);
        Self {
            mode,
            threshold: threshold.clamp(0.0, 1.0),
            sample_rate,
            gain: 0.0,
            attack: ms_coeff(25.0, sample_rate),
            release: ms_coeff(40.0, sample_rate),
        }
    }

    pub fn set_mode(&mut self, mode: VoiceprintMode) {
        self.mode = mode;
    }

    pub fn set_threshold(&mut self, threshold: f32) {
        self.threshold = threshold.clamp(0.0, 1.0);
    }

    pub fn mode(&self) -> VoiceprintMode {
        self.mode
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    fn target_for(&self, similarity: f32) -> f32 {
        match self.mode {
            VoiceprintMode::Gate => {
                if similarity >= self.threshold {
                    1.0
                } else {
                    0.0
                }
            }
            VoiceprintMode::Tse => {
                let low = (self.threshold - 0.12).max(0.0);
                ((similarity - low) / 0.24).clamp(0.0, 1.0)
            }
        }
    }

    /// 推进 `samples` 个样本的增益包络（测试 / 预卷用）。
    pub fn tick(&mut self, similarity: f32, samples: usize) {
        let target = self.target_for(similarity);
        let coeff = if target > self.gain {
            self.attack
        } else {
            self.release
        };
        for _ in 0..samples {
            self.gain += (target - self.gain) * coeff;
        }
    }

    /// 逐样本门控。`similarity` 由桥上层按块算好后传进来。
    pub fn process_sample(&mut self, sample: f32, similarity: f32) -> f32 {
        let target = self.target_for(similarity);
        let coeff = if target > self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain += (target - self.gain) * coeff;
        if sample.is_finite() {
            sample * self.gain
        } else {
            0.0
        }
    }

    pub fn reset(&mut self) {
        self.gain = 0.0;
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
}

// ═════════════════════════════════════════════════════════════════════
// A4：实时变声器
// ═════════════════════════════════════════════════════════════════════

/// 变声预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceFxPreset {
    Off,
    Radio,
    Robot,
    Hall,
    Broadcast,
    Chipmunk,
    Deep,
}

impl Default for VoiceFxPreset {
    fn default() -> Self {
        Self::Off
    }
}

impl VoiceFxPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Radio => "radio",
            Self::Robot => "robot",
            Self::Hall => "hall",
            Self::Broadcast => "broadcast",
            Self::Chipmunk => "chipmunk",
            Self::Deep => "deep",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "radio" | "walkie" => Some(Self::Radio),
            "robot" => Some(Self::Robot),
            "hall" | "reverb" => Some(Self::Hall),
            "broadcast" | "studio" => Some(Self::Broadcast),
            "chipmunk" | "high" => Some(Self::Chipmunk),
            "deep" | "low" | "monster" => Some(Self::Deep),
            _ => None,
        }
    }

    pub fn all() -> [Self; 7] {
        [
            Self::Off,
            Self::Radio,
            Self::Robot,
            Self::Hall,
            Self::Broadcast,
            Self::Chipmunk,
            Self::Deep,
        ]
    }

    fn defaults(self) -> FxParams {
        match self {
            Self::Off => FxParams {
                pitch: 0.0,
                formant: 0.0,
                mix: 0.0,
                drive: 1.0,
                bandpass: false,
                ring_mod: false,
                reverb: false,
            },
            Self::Radio => FxParams {
                pitch: 0.0,
                formant: 0.55,
                mix: 0.85,
                drive: 1.25,
                bandpass: true,
                ring_mod: false,
                reverb: false,
            },
            Self::Robot => FxParams {
                pitch: 0.0,
                formant: -0.15,
                mix: 0.75,
                drive: 1.1,
                bandpass: false,
                ring_mod: true,
                reverb: false,
            },
            Self::Hall => FxParams {
                pitch: -0.5,
                formant: -0.1,
                mix: 0.55,
                drive: 1.0,
                bandpass: false,
                ring_mod: false,
                reverb: true,
            },
            Self::Broadcast => FxParams {
                pitch: -1.0,
                formant: 0.18,
                mix: 0.8,
                drive: 1.55,
                bandpass: false,
                ring_mod: false,
                reverb: false,
            },
            Self::Chipmunk => FxParams {
                pitch: 7.0,
                formant: 0.42,
                mix: 1.0,
                drive: 1.0,
                bandpass: false,
                ring_mod: false,
                reverb: false,
            },
            Self::Deep => FxParams {
                pitch: -5.0,
                formant: -0.42,
                mix: 1.0,
                drive: 1.05,
                bandpass: false,
                ring_mod: false,
                reverb: false,
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FxParams {
    pitch: f32,
    formant: f32,
    mix: f32,
    drive: f32,
    bandpass: bool,
    ring_mod: bool,
    reverb: bool,
}

#[derive(Debug, Clone)]
struct PitchShifter {
    buffer: Vec<f32>,
    write: usize,
    phase: f32,
    depth: f32,
}

impl PitchShifter {
    fn new(sample_rate: f32) -> Self {
        let size = ((sample_rate * 0.085) as usize)
            .next_power_of_two()
            .clamp(1_024, 8_192);
        Self {
            buffer: vec![0.0; size],
            write: 0,
            phase: 0.0,
            depth: (size as f32 - 4.0) * 0.5,
        }
    }

    #[inline]
    fn read(&self, delay: f32) -> f32 {
        let len = self.buffer.len();
        let mut pos = self.write as f32 - delay;
        while pos < 0.0 {
            pos += len as f32;
        }
        while pos >= len as f32 {
            pos -= len as f32;
        }
        let base = pos.floor() as usize % len;
        let next = (base + 1) % len;
        let frac = pos - pos.floor();
        self.buffer[base] * (1.0 - frac) + self.buffer[next] * frac
    }

    #[inline]
    fn process(&mut self, input: f32, ratio: f32) -> f32 {
        let len = self.buffer.len();
        self.buffer[self.write] = if input.is_finite() { input } else { 0.0 };
        let delay_a = self.phase * self.depth;
        let phase_b = (self.phase + 0.5).fract();
        let delay_b = phase_b * self.depth;
        let a = self.read(delay_a);
        let b = self.read(delay_b);
        let weight_a = 1.0 - (2.0 * self.phase - 1.0).abs();
        let out = a * weight_a + b * (1.0 - weight_a);
        // 延迟变化率 = 1 - ratio，除以 depth 得到 phase 步进。
        self.phase += (1.0 - ratio) / self.depth.max(1.0);
        self.phase = self.phase.rem_euclid(1.0);
        self.write = (self.write + 1) % len;
        out
    }

    fn reset(&mut self) {
        self.buffer.iter_mut().for_each(|v| *v = 0.0);
        self.write = 0;
        self.phase = 0.0;
    }
}

#[derive(Debug, Clone)]
struct FormantTilt {
    low: f32,
    alpha: f32,
}

impl FormantTilt {
    fn new(sample_rate: f32) -> Self {
        Self {
            low: 0.0,
            alpha: (1.0
                - (-2.0 * std::f32::consts::PI * 700.0 / sample_rate.max(8_000.0)).exp())
            .clamp(0.0, 1.0),
        }
    }

    #[inline]
    fn process(&mut self, input: f32, tilt: f32) -> f32 {
        self.low += (input - self.low) * self.alpha;
        let high = input - self.low;
        let tilt = tilt.clamp(-1.0, 1.0);
        self.low * (1.0 - tilt * 0.5) + high * (1.0 + tilt * 0.5)
    }

    fn reset(&mut self) {
        self.low = 0.0;
    }
}

#[derive(Debug, Clone)]
struct RadioFilter {
    low: f32,
    high: f32,
    low_alpha: f32,
    high_alpha: f32,
}

impl RadioFilter {
    fn new(sample_rate: f32) -> Self {
        let one_pole = |cutoff: f32| {
            (1.0 - (-2.0 * std::f32::consts::PI * cutoff / sample_rate).exp()).clamp(0.0, 1.0)
        };
        Self {
            low: 0.0,
            high: 0.0,
            low_alpha: one_pole(3_400.0),
            high_alpha: one_pole(300.0),
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        // 一阶低通（3.4kHz）+ 一阶高通（300Hz）。
        self.low += (input - self.low) * self.low_alpha;
        self.high += (self.low - self.high) * self.high_alpha;
        self.low - self.high
    }

    fn reset(&mut self) {
        self.low = 0.0;
        self.high = 0.0;
    }
}

#[derive(Debug, Clone)]
struct SimpleHall {
    buffer: Vec<f32>,
    pos: usize,
    damp: f32,
}

impl SimpleHall {
    fn new(sample_rate: f32) -> Self {
        Self {
            buffer: vec![0.0; (sample_rate * 0.12) as usize + 1],
            pos: 0,
            damp: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.buffer[self.pos];
        self.damp += (delayed - self.damp) * 0.66;
        self.buffer[self.pos] = input + self.damp * 0.38;
        self.pos = (self.pos + 1) % self.buffer.len();
        delayed
    }

    fn reset(&mut self) {
        self.buffer.iter_mut().for_each(|v| *v = 0.0);
        self.pos = 0;
        self.damp = 0.0;
    }
}

/// 实时变声器（纯 CPU，逐样本）。
#[derive(Debug, Clone)]
pub struct VoiceFxProcessor {
    sample_rate: f32,
    preset: VoiceFxPreset,
    params: FxParams,
    enabled: bool,
    pitch: PitchShifter,
    formant: FormantTilt,
    radio: RadioFilter,
    hall: SimpleHall,
    ring_phase: f32,
    ring_step: f32,
}

impl VoiceFxProcessor {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(8_000.0);
        Self {
            sample_rate,
            preset: VoiceFxPreset::Off,
            params: VoiceFxPreset::Off.defaults(),
            enabled: false,
            pitch: PitchShifter::new(sample_rate),
            formant: FormantTilt::new(sample_rate),
            radio: RadioFilter::new(sample_rate),
            hall: SimpleHall::new(sample_rate),
            ring_phase: 0.0,
            ring_step: 2.0 * std::f32::consts::PI * 30.0 / sample_rate,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn preset(&self) -> VoiceFxPreset {
        self.preset
    }

    pub fn params(&self) -> (f32, f32, f32) {
        (self.params.pitch, self.params.formant, self.params.mix)
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_pitch(&mut self, semitones: f32) {
        self.params.pitch = semitones.clamp(-12.0, 12.0);
    }

    pub fn set_formant(&mut self, formant: f32) {
        self.params.formant = formant.clamp(-1.0, 1.0);
    }

    pub fn set_mix(&mut self, mix: f32) {
        self.params.mix = mix.clamp(0.0, 1.0);
    }

    pub fn apply_preset(&mut self, preset: VoiceFxPreset) {
        self.preset = preset;
        self.params = preset.defaults();
        self.enabled = preset != VoiceFxPreset::Off;
    }

    /// 允许用户在预设之上覆盖 pitch / formant / mix。
    pub fn apply_overrides(&mut self, pitch: Option<f32>, formant: Option<f32>, mix: Option<f32>) {
        if let Some(pitch) = pitch {
            self.set_pitch(pitch);
        }
        if let Some(formant) = formant {
            self.set_formant(formant);
        }
        if let Some(mix) = mix {
            self.set_mix(mix);
        }
    }

    pub fn reset(&mut self) {
        self.pitch.reset();
        self.formant.reset();
        self.radio.reset();
        self.hall.reset();
        self.ring_phase = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        if !input.is_finite() {
            return 0.0;
        }
        if !self.enabled || self.params.mix <= 0.0 {
            return input;
        }
        let dry = input;
        let mut wet = input;

        // 双读头变调（±12 半音）。
        let ratio = 2.0_f32.powf(self.params.pitch / 12.0).clamp(0.25, 4.0);
        wet = self.pitch.process(wet, ratio);
        wet = self.formant.process(wet, self.params.formant);
        if self.params.bandpass {
            wet = self.radio.process(wet);
        }
        if self.params.ring_mod {
            self.ring_phase = (self.ring_phase + self.ring_step).rem_euclid(std::f32::consts::TAU);
            wet *= 0.55 + 0.45 * self.ring_phase.sin();
        }
        if self.params.reverb {
            let tail = self.hall.process(wet);
            wet = wet * 0.72 + tail * 0.55;
        }
        wet = (wet * self.params.drive).tanh();

        let mix = self.params.mix.clamp(0.0, 1.0);
        let out = dry + (wet - dry) * mix;
        if out.is_finite() {
            out.clamp(-2.0, 2.0)
        } else {
            0.0
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for sample in samples.iter_mut() {
            *sample = self.process_sample(*sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn mic_chain_suppresses_steady_noise() {
        let sr = 48_000.0_f32;
        let mut chain = MicDspChain::new(
            MicDspConfig {
                denoise_level: DenoiseLevel::Deepfilter,
                noise_gate_db: -80.0, // 门保持打开，单独验证降噪
                gain_db: 0.0,
            },
            sr,
        );
        let mut raw = Vec::new();
        let mut out = Vec::new();
        for i in 0..48_000 {
            let noise = (i as f32 * 2.0 * std::f32::consts::PI * 200.0 / sr).sin() * 0.02;
            raw.push(noise);
            out.push(chain.process_sample(noise));
        }
        // 前 0.2s 让噪声底收敛，比较后 0.5s。
        let tail = &out[24_000..48_000];
        let raw_tail = &raw[24_000..48_000];
        assert!(
            rms(tail) < rms(raw_tail) * 0.35,
            "稳态噪声应被明显压低：raw={} out={}",
            rms(raw_tail),
            rms(tail)
        );
    }

    #[test]
    fn mic_chain_keeps_speech_and_is_finite() {
        let sr = 48_000.0_f32;
        let mut chain = MicDspChain::new(MicDspConfig::default(), sr);
        for i in 0..48_000 {
            let speech = (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / sr).sin() * 0.35;
            let out = chain.process_sample(speech);
            assert!(out.is_finite());
            assert!(out.abs() <= 1.0);
        }
    }

    fn simulated_speech(sample_rate: u32) -> Vec<f32> {
        let sr = sample_rate as f32;
        let frames = (sr * 8.0) as usize;
        let mut samples = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / sr;
            let voiced = t > 0.4 && t < 7.7 && (t % 2.0) < 1.85;
            let value = if voiced {
                let mut v = 0.0;
                for (freq, amp) in [(130.0, 0.22), (260.0, 0.16), (520.0, 0.12), (1_250.0, 0.08)] {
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

    #[test]
    fn voiceprint_quality_gate_passes_for_clean_speech() {
        let result = extract_embedding(&simulated_speech(48_000), 48_000);
        assert!(result.ok, "干净语音应通过门禁：{:?}", result.error);
        assert!(result.net_speech_secs >= 6.0);
        assert_eq!(result.clip_count, 0);
        assert!(result.snr_db >= 10.0);
        assert_eq!(result.embedding.len(), VOICEPRINT_DIMS);
        let norm = result
            .embedding
            .iter()
            .map(|v| v * v)
            .sum::<f32>()
            .sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "声纹向量应 L2 归一化");
    }

    #[test]
    fn voiceprint_quality_gate_rejects_short_clipped_noisy_audio() {
        let short = vec![0.0_f32; 100];
        let result = extract_embedding(&short, 48_000);
        assert!(!result.ok);
        assert!(result.error.as_deref().unwrap_or("").contains("太短"));

        let mut clipped = simulated_speech(48_000);
        for sample in clipped.iter_mut().take(500) {
            *sample = 1.0;
        }
        let result = extract_embedding(&clipped, 48_000);
        assert!(!result.ok);
        assert!(result.error.as_deref().unwrap_or("").contains("削波"));

        // 稳态强噪声把语音淹没：净时长 / 信噪比门禁必须拒绝。
        let mut noisy = simulated_speech(48_000);
        for (index, sample) in noisy.iter_mut().enumerate() {
            *sample += 0.30 * (index as f32 * 0.37).sin();
        }
        let result = extract_embedding(&noisy, 48_000);
        assert!(!result.ok);
        let message = result.error.as_deref().unwrap_or("");
        assert!(
            message.contains("信噪比") || message.contains("净时长"),
            "噪声场景应给出可读原因：{message}"
        );
    }

    #[test]
    fn cosine_similarity_is_scale_invariant_and_safe() {
        let a = vec![0.2_f32, -0.5, 0.8];
        let b = vec![0.4_f32, -1.0, 1.6];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 1e-4);
        assert_eq!(cosine_similarity(&[], &b), 0.0);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &b), 0.0);
    }

    #[test]
    fn voiceprint_gate_attenuates_other_voice_smoothly() {
        let mut gate = VoiceprintGate::new(VoiceprintMode::Gate, 0.75, 48_000.0);
        gate.tick(0.10, 4_800);
        assert!(gate.gain() < 0.05, "非目标声纹应关闭门控");
        let closed = gate.gain();
        gate.tick(0.95, 6_000);
        assert!(gate.gain() > 0.95, "目标声纹应打开门控");
        assert!(gate.gain() - closed > 0.5);
        let out = gate.process_sample(1.0, 0.95);
        assert!(out.is_finite() && out <= 1.0);
    }

    #[test]
    fn voice_fx_is_finite_across_all_presets() {
        for preset in VoiceFxPreset::all() {
            let mut fx = VoiceFxProcessor::new(48_000.0);
            fx.apply_preset(preset);
            for i in 0..24_000 {
                let input = (i as f32 * 2.0 * std::f32::consts::PI * 330.0 / 48_000.0).sin() * 0.4;
                let out = fx.process_sample(input);
                assert!(
                    out.is_finite() && out.abs() <= 2.0,
                    "preset {:?} 输出异常：{out}",
                    preset
                );
            }
        }
    }

    #[test]
    fn voice_fx_pitch_override_changes_the_signal() {
        let mut fx = VoiceFxProcessor::new(48_000.0);
        fx.set_enabled(true);
        fx.apply_preset(VoiceFxPreset::Chipmunk);
        fx.apply_overrides(Some(12.0), Some(1.0), Some(1.0));
        let mut changed = false;
        for i in 0..2_000 {
            let input = (i as f32 * 2.0 * std::f32::consts::PI * 330.0 / 48_000.0).sin() * 0.4;
            let out = fx.process_sample(input);
            assert!(out.is_finite());
            if (out - input).abs() > 1e-3 {
                changed = true;
            }
        }
        assert!(changed, "变调后应明显不同");
    }
}
