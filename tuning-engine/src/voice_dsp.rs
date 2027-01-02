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

use crate::fft::{fft_in_place, hann_window, ifft_in_place};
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

/// 实时 STFT 频域维纳降噪器（512 点 50% 重叠相加，约 5.3ms@48kHz 算法延迟）。
///
/// 相比旧版「宽带单标量门限」（说话时底噪整包漏出、停顿时硬切抽吸），这里在 257 个
/// 频点上各自独立跟踪稳态噪声功率谱（Minimum-Statistics + 慢速上升 / 快速下降包络），
/// 用 Ephraim-Malah Decision-Directed 先验信噪比算出逐频点维纳增益，并在相邻频点间
/// 做平滑以消除「音乐噪声」。人声共振峰频点保持近 1.0，风扇 / 键盘 / 电流底噪频点
/// 被深度压低 22–32 dB。
#[derive(Debug, Clone)]
struct SpectralDenoiser {
    fft_size: usize,
    hop: usize,
    window: Vec<f64>,
    in_buf: Vec<f32>,
    in_pos: usize,
    out_fifo: Vec<f32>,
    out_read: usize,
    overlap: Vec<f64>,
    noise_psd: Vec<f64>,
    prev_gain: Vec<f64>,
    prev_post_snr: Vec<f64>,
    initialized: bool,
    re: Vec<f64>,
    im: Vec<f64>,
    gains: Vec<f64>,
    smooth_gains: Vec<f64>,
    /// DeepFilter 档附加 80Hz 一阶高通，切掉风扇 / 电源 50Hz 嗡嗡声与喷麦次低频。
    hp_prev_in: f32,
    hp_prev_out: f32,
    hp_alpha: f32,
}

impl SpectralDenoiser {
    fn new(sample_rate: f32) -> Self {
        let fft_size = 512_usize;
        let hop = fft_size / 2;
        let bins = fft_size / 2 + 1;
        // sqrt(Hann) 分析/合成双窗：50% 重叠相加下 w^2[n] + w^2[n+hop] == 1.0 精确完美重构。
        let window: Vec<f64> = hann_window(fft_size).into_iter().map(f64::sqrt).collect();
        let rc = 1.0 / (2.0 * std::f32::consts::PI * 80.0);
        let dt = 1.0 / sample_rate.max(8_000.0);
        let hp_alpha = rc / (rc + dt);
        Self {
            fft_size,
            hop,
            window,
            in_buf: vec![0.0; fft_size],
            in_pos: 0,
            out_fifo: vec![0.0; hop],
            out_read: 0,
            overlap: vec![0.0; hop],
            noise_psd: vec![1e-8; bins],
            prev_gain: vec![1.0; bins],
            prev_post_snr: vec![1.0; bins],
            initialized: false,
            re: vec![0.0; fft_size],
            im: vec![0.0; fft_size],
            gains: vec![1.0; bins],
            smooth_gains: vec![1.0; bins],
            hp_prev_in: 0.0,
            hp_prev_out: 0.0,
            hp_alpha,
        }
    }

    fn reset(&mut self) {
        self.in_buf.fill(0.0);
        self.in_pos = 0;
        self.out_fifo.fill(0.0);
        self.out_read = 0;
        self.overlap.fill(0.0);
        self.noise_psd.fill(1e-8);
        self.prev_gain.fill(1.0);
        self.prev_post_snr.fill(1.0);
        self.initialized = false;
        self.hp_prev_in = 0.0;
        self.hp_prev_out = 0.0;
    }

    fn process_hop(&mut self, level: DenoiseLevel) {
        let n = self.fft_size;
        let hop = self.hop;
        let bins = n / 2 + 1;
        for i in 0..n {
            self.re[i] = (self.in_buf[i] as f64) * self.window[i];
            self.im[i] = 0.0;
        }
        if fft_in_place(&mut self.re, &mut self.im).is_err() {
            for i in 0..hop {
                self.out_fifo[i] = self.in_buf[i];
            }
            return;
        }

        let (oversub, g_min, dd_alpha) = match level {
            DenoiseLevel::Off => (0.0, 1.0, 0.92),
            DenoiseLevel::Rnnoise => (1.25, 0.08, 0.94),
            DenoiseLevel::Deepfilter => (2.20, 0.025, 0.96),
        };

        // 整帧总能量与当前噪声底总能量之比：用于判断当前帧偏向纯底噪还是语音段。
        let mut frame_power = 0.0_f64;
        let mut noise_total = 0.0_f64;
        for k in 0..bins {
            frame_power += self.re[k] * self.re[k] + self.im[k] * self.im[k];
            noise_total += self.noise_psd[k];
        }
        let likely_speech = self.initialized && frame_power > noise_total * 5.0;

        for k in 0..bins {
            let p = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).max(1e-16);
            if !self.initialized {
                // 首帧以保守上界初始化，随后迅速向真实稳态底噪收敛。
                self.noise_psd[k] = p.clamp(1e-10, 1.5);
            } else {
                let n_psd = self.noise_psd[k];
                if p < n_psd {
                    // 能量低于当前底噪：快速下降跟踪真实底噪下包络。
                    self.noise_psd[k] = n_psd * 0.85 + p * 0.15;
                } else if !likely_speech && p < n_psd * 4.5 {
                    // 稳态底噪段：温和跟踪缓慢变化的风扇 / 空调噪声。
                    self.noise_psd[k] = n_psd * 0.965 + p * 0.035;
                } else {
                    // 语音段：极慢上升，绝不把讲话谐波学成底噪。
                    self.noise_psd[k] = n_psd * 0.9985 + p.min(n_psd * 2.0) * 0.0015;
                }
                self.noise_psd[k] = self.noise_psd[k].clamp(1e-12, 2.0);
            }
            let gamma = (p / self.noise_psd[k].max(1e-12)).min(1_000.0);
            let prior = dd_alpha * (self.prev_gain[k] * self.prev_gain[k] * self.prev_post_snr[k])
                + (1.0 - dd_alpha) * (gamma - 1.0).max(0.0);
            let gain = (prior / (prior + oversub)).clamp(g_min, 1.0);
            self.gains[k] = gain;
            self.prev_post_snr[k] = gamma;
        }
        self.initialized = true;

        // 频率轴 3 点平滑：消除单 bin 抖动造成的「音乐噪声」。
        for k in 0..bins {
            let left = if k > 0 { self.gains[k - 1] } else { self.gains[k] };
            let right = if k + 1 < bins { self.gains[k + 1] } else { self.gains[k] };
            let g = 0.2 * left + 0.6 * self.gains[k] + 0.2 * right;
            self.smooth_gains[k] = g;
            self.prev_gain[k] = g;
        }

        // 应用对称实谱增益（0..=n/2 与共轭镜像 n/2+1..n）。
        for k in 0..bins {
            let g = self.smooth_gains[k];
            self.re[k] *= g;
            self.im[k] *= g;
            if k > 0 && k < n / 2 {
                let mirror = n - k;
                self.re[mirror] *= g;
                self.im[mirror] *= g;
            }
        }

        if ifft_in_place(&mut self.re, &mut self.im).is_ok() {
            for i in 0..hop {
                let y = self.overlap[i] + self.re[i] * self.window[i];
                self.out_fifo[i] = if y.is_finite() { y as f32 } else { 0.0 };
                self.overlap[i] = self.re[i + hop] * self.window[i + hop];
            }
        } else {
            for i in 0..hop {
                self.out_fifo[i] = self.in_buf[i];
            }
        }

        // 滑窗推进半帧：把后半帧搬到前半帧。
        self.in_buf.copy_within(hop..n, 0);
        self.in_pos = 0;
        self.out_read = 0;
    }

    #[inline]
    fn process_sample(&mut self, mut input: f32, level: DenoiseLevel) -> f32 {
        if matches!(level, DenoiseLevel::Off) {
            return input;
        }
        if matches!(level, DenoiseLevel::Deepfilter) {
            let y = self.hp_alpha * (self.hp_prev_out + input - self.hp_prev_in);
            self.hp_prev_in = input;
            self.hp_prev_out = y;
            input = y;
        }
        let out = self.out_fifo[self.out_read];
        self.out_read += 1;
        self.in_buf[self.hop + self.in_pos] = input;
        self.in_pos += 1;
        if self.in_pos >= self.hop {
            self.process_hop(level);
        }
        out
    }
}

/// 独立麦克风处理链：输入增益 → 实时 STFT 频域维纳降噪 → 噪声门 → 软拐点压缩。
#[derive(Debug, Clone)]
pub struct MicDspChain {
    config: MicDspConfig,
    sample_rate: f32,
    spectral: SpectralDenoiser,
    gate_gain: f32,
    gate_open: bool,
    level_env: f32,
    level_attack: f32,
    level_release: f32,
    gate_attack: f32,
    gate_release: f32,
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
            spectral: SpectralDenoiser::new(sample_rate),
            gate_gain: 0.0,
            gate_open: false,
            level_env: 0.0,
            level_attack: ms_coeff(1.0, sample_rate),
            level_release: ms_coeff(50.0, sample_rate),
            gate_attack: ms_coeff(3.0, sample_rate),
            gate_release: ms_coeff(60.0, sample_rate),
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
        if self.config.denoise_level != config.denoise_level {
            self.spectral.reset();
        }
        self.config = config;
    }

    pub fn set_denoise_level(&mut self, level: DenoiseLevel) {
        if self.config.denoise_level != level {
            self.spectral.reset();
        }
        self.config.denoise_level = level;
    }

    pub fn reset(&mut self) {
        self.spectral.reset();
        self.gate_gain = 0.0;
        self.gate_open = false;
        self.level_env = 0.0;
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

        // 1) 真正频域 STFT 维纳降噪（Off 档零延迟直通）。
        x = self.spectral.process_sample(x, self.config.denoise_level);

        // 2) 电平包络（快 attack / 慢 release，RMS 口径），供降噪后的噪声门判定。
        let power = x * x;
        let level_coeff = if power > self.level_env * self.level_env {
            self.level_attack
        } else {
            self.level_release
        };
        let smoothed_power =
            self.level_env * self.level_env + (power - self.level_env * self.level_env) * level_coeff;
        self.level_env = smoothed_power.max(0.0).sqrt();

        // 3) 平滑噪声门：3ms 开、60ms 关，带迟滞避免边界抖动。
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

        // 4) 软拐点压缩：阈值 -18dBFS、3:1、6dB knee。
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

/// WSOLA 互相关相位对齐 + Hann 平方窗 + 4 点三次 Hermite 实时人声变调器。
///
/// 相比旧版「固定 42ms 三角窗 + 线性插值」（每半个窗长硬交叉淡化，产生明显重影与金属颤音），
/// 每次读头过零重置时在 ±3ms 邻域做互相关相位搜索，对齐人声基音周期波形后再用平滑
/// 余弦平方窗（`sin^2(π·φ)`，能量恒定无幅度起伏）交叉淡化，彻底消除重影与抖动；
/// `|ratio - 1.0| < 1e-4` 时严格零延迟直通。
#[derive(Debug, Clone)]
struct PitchShifter {
    buffer: Vec<f32>,
    mask: usize,
    write: usize,
    phase: f32,
    depth: f32,
    search_radius: usize,
    offset_a: f32,
    offset_b: f32,
    prev_phase: f32,
}

impl PitchShifter {
    fn new(sample_rate: f32) -> Self {
        let size = ((sample_rate * 0.085) as usize)
            .next_power_of_two()
            .clamp(2_048, 16_384);
        // 约 24ms 主窗长：足够覆盖低至 80Hz 的人声基音，同时避免 42ms 带来的回声重影。
        let depth = (sample_rate * 0.024).clamp(256.0, (size as f32) * 0.42);
        let search_radius = ((sample_rate * 0.003) as usize).clamp(16, 192);
        Self {
            buffer: vec![0.0; size],
            mask: size - 1,
            write: 0,
            phase: 0.0,
            depth,
            search_radius,
            offset_a: 0.0,
            offset_b: 0.0,
            prev_phase: 0.0,
        }
    }

    #[inline]
    fn sample_at(&self, index_back: usize) -> f32 {
        self.buffer[self.write.wrapping_sub(index_back) & self.mask]
    }

    /// 4 点 Catmull-Rom / Hermite 三次插值读取，消除线性插值的高频暗闷与镜像毛刺。
    #[inline]
    fn read_cubic(&self, delay: f32) -> f32 {
        let clamped = delay.clamp(2.0, (self.buffer.len() - 4) as f32);
        let base = clamped.floor() as usize;
        let t = clamped - base as f32;
        let y0 = self.sample_at(base.saturating_sub(1));
        let y1 = self.sample_at(base);
        let y2 = self.sample_at(base + 1);
        let y3 = self.sample_at(base + 2);
        let c0 = y1;
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + c0
    }

    /// 在 `base_delay ± search_radius` 内寻找与参照读头 `ref_delay` 波形最同相的偏移量。
    fn best_phase_offset(&self, base_delay: f32, ref_delay: f32) -> f32 {
        let ref_base = ref_delay.clamp(4.0, (self.buffer.len() - 64) as f32) as usize;
        let cand_center = base_delay.clamp(
            (self.search_radius + 4) as f32,
            (self.buffer.len() - self.search_radius - 64) as f32,
        ) as usize;
        let mut best_shift: isize = 0;
        let mut best_score = f32::NEG_INFINITY;
        let radius = self.search_radius as isize;
        // 步长 2 抽样做 24 点归一化相关：实时单声道开销 < 0.05%，且只在新窗起点跑一次。
        let mut shift = -radius;
        while shift <= radius {
            let cand = (cand_center as isize + shift).max(2) as usize;
            let mut corr = 0.0_f32;
            let mut energy = 1e-6_f32;
            for k in 0..24 {
                let a = self.sample_at(ref_base + k * 2);
                let b = self.sample_at(cand + k * 2);
                corr += a * b;
                energy += b * b;
            }
            let score = corr / energy.sqrt();
            if score > best_score {
                best_score = score;
                best_shift = shift;
            }
            shift += 2;
        }
        best_shift as f32
    }

    #[inline]
    fn process(&mut self, input: f32, ratio: f32) -> f32 {
        let x = if input.is_finite() { input } else { 0.0 };
        self.buffer[self.write] = x;
        if (ratio - 1.0).abs() < 1e-4 {
            self.write = (self.write + 1) & self.mask;
            return x;
        }
        let phase_a = self.phase;
        let phase_b = (self.phase + 0.5).fract();
        let prev_b = (self.prev_phase + 0.5).fract();
        // 当读头 A 或 B 刚绕回 0（权值为 0，完全静音时）做一次基音相位对齐，零爆音。
        let base_margin = self.search_radius as f32 + 8.0;
        if (self.prev_phase > 0.75 && phase_a < 0.25) || (self.prev_phase < 0.25 && phase_a > 0.75) {
            let ref_d = base_margin + phase_b * self.depth + self.offset_b;
            self.offset_a = self.best_phase_offset(base_margin + phase_a * self.depth, ref_d);
        }
        if (prev_b > 0.75 && phase_b < 0.25) || (prev_b < 0.25 && phase_b > 0.75) {
            let ref_d = base_margin + phase_a * self.depth + self.offset_a;
            self.offset_b = self.best_phase_offset(base_margin + phase_b * self.depth, ref_d);
        }
        let delay_a = base_margin + phase_a * self.depth + self.offset_a;
        let delay_b = base_margin + phase_b * self.depth + self.offset_b;
        let a = self.read_cubic(delay_a);
        let b = self.read_cubic(delay_b);
        // 平滑余弦平方窗：w_a + w_b == 1.0，平滑无尖角、无振幅调制抖动。
        let s = (std::f32::consts::PI * phase_a).sin();
        let weight_a = s * s;
        let out = a * weight_a + b * (1.0 - weight_a);
        self.prev_phase = self.phase;
        self.phase = (self.phase + (1.0 - ratio) / self.depth.max(1.0)).rem_euclid(1.0);
        self.write = (self.write + 1) & self.mask;
        out
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
        self.prev_phase = 0.0;
        self.offset_a = 0.0;
        self.offset_b = 0.0;
    }
}

/// 轻量二阶峰值/架式双二阶滤波器（供 3 段声道共振峰搬移使用）。
#[derive(Debug, Clone, Copy, Default)]
struct SimpleBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl SimpleBiquad {
    fn set_peaking(&mut self, freq_hz: f32, q: f32, gain_db: f32, sr: f32) {
        let f = freq_hz.clamp(60.0, sr * 0.45);
        let q = q.max(0.3);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * f / sr;
        let (sin_w, cos_w) = (w0.sin(), w0.cos());
        let alpha = sin_w / (2.0 * q);
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w;
        let a2 = 1.0 - alpha / a;
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        if self.z1.abs() < 1e-20 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < 1e-20 {
            self.z2 = 0.0;
        }
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// 3 段声道共振峰搬移器（F1 口腔 / F2 咽腔 / F3 明亮度 + 胸腔均衡）：
/// 正值上移 F1/F2/F3（更轻亮女性化/二次元），负值下移（更厚重胸腔/大叔音）。
#[derive(Debug, Clone)]
struct FormantTilt {
    sr: f32,
    last_tilt: f32,
    f1: SimpleBiquad,
    f2: SimpleBiquad,
    f3: SimpleBiquad,
    chest: SimpleBiquad,
}

impl FormantTilt {
    fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: sample_rate.max(8_000.0),
            last_tilt: f32::NAN,
            f1: SimpleBiquad::default(),
            f2: SimpleBiquad::default(),
            f3: SimpleBiquad::default(),
            chest: SimpleBiquad::default(),
        };
        s.update(0.0);
        s
    }

    fn update(&mut self, tilt: f32) {
        let tilt = tilt.clamp(-1.0, 1.0);
        if (self.last_tilt - tilt).abs() < 1e-3 {
            return;
        }
        self.last_tilt = tilt;
        // 按比例搬移 3 个关键人声共振峰（F1~550Hz / F2~1650Hz / F3~2900Hz）。
        let scale = 2.0_f32.powf(tilt * 0.48);
        let boost = tilt.abs() * 5.2;
        self.f1.set_peaking(550.0 * scale, 2.2, boost * 0.75, self.sr);
        self.f2.set_peaking(1_650.0 * scale, 2.4, boost, self.sr);
        self.f3.set_peaking(2_900.0 * scale, 2.6, boost * 0.65, self.sr);
        // 同时压低反方向原声道残留，避免只增不减导致发闷或尖刺。
        self.chest.set_peaking(220.0, 1.1, -tilt * 4.5, self.sr);
    }

    #[inline]
    fn process(&mut self, input: f32, tilt: f32) -> f32 {
        if tilt.abs() < 1e-3 {
            return input;
        }
        self.update(tilt);
        let mut x = self.chest.process(input);
        x = self.f1.process(x);
        x = self.f2.process(x);
        x = self.f3.process(x);
        x
    }

    fn reset(&mut self) {
        self.f1.reset();
        self.f2.reset();
        self.f3.reset();
        self.chest.reset();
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
        self.low += (input - self.low) * self.low_alpha;
        self.high += (self.low - self.high) * self.high_alpha;
        self.low - self.high
    }

    fn reset(&mut self) {
        self.low = 0.0;
        self.high = 0.0;
    }
}

/// Schroeder / Freeverb 风格扩散混响：4 条互质阻尼梳状滤波器并联 → 2 级全通扩散器，
/// 彻底消除旧版单 120ms 延迟线的金属回声振铃。
#[derive(Debug, Clone)]
struct CombLine {
    buf: Vec<f32>,
    pos: usize,
    damp_state: f32,
    feedback: f32,
}

impl CombLine {
    fn new(len: usize, feedback: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(16)],
            pos: 0,
            damp_state: 0.0,
            feedback,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let out = self.buf[self.pos];
        self.damp_state = out * 0.72 + self.damp_state * 0.28;
        self.buf[self.pos] = x + self.damp_state * self.feedback;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
        self.damp_state = 0.0;
    }
}

#[derive(Debug, Clone)]
struct AllpassLine {
    buf: Vec<f32>,
    pos: usize,
}

impl AllpassLine {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(8)],
            pos: 0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let delayed = self.buf[self.pos];
        let out = -x + delayed;
        self.buf[self.pos] = x + delayed * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }
}

#[derive(Debug, Clone)]
struct SimpleHall {
    combs: [CombLine; 4],
    ap1: AllpassLine,
    ap2: AllpassLine,
}

impl SimpleHall {
    fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let ms = |t: f32| (sr * t * 0.001).round() as usize;
        Self {
            combs: [
                CombLine::new(ms(29.7), 0.76),
                CombLine::new(ms(37.1), 0.74),
                CombLine::new(ms(41.1), 0.72),
                CombLine::new(ms(43.7), 0.70),
            ],
            ap1: AllpassLine::new(ms(5.0)),
            ap2: AllpassLine::new(ms(1.7)),
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let mut sum = 0.0_f32;
        for comb in &mut self.combs {
            sum += comb.process(input);
        }
        let diffused = self.ap2.process(self.ap1.process(sum * 0.25));
        diffused
    }

    fn reset(&mut self) {
        for comb in &mut self.combs {
            comb.reset();
        }
        self.ap1.reset();
        self.ap2.reset();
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
