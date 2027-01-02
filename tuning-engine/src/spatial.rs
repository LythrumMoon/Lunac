// ── 虚拟空间音效 / 7.1 双耳渲染（第四阶段 A1）─────────────────────────
//
// 目标：在**纯 Rust、零外部文件**的前提下，把立体声或原生 8 声道 7.1 混成
// 双耳（binaural）信号，兼容免费 VB-Cable 的 2ch 回环。
//
// 设计口径：
//   · 内置 3 套**合成 HRIR**（`studio_near` / `cinema_71` / `wide_stage`）：
//     由 ITD（Woodworth 球头模型）+ ILD（远近耳增益差）+ 远耳头影低通 +
//     低幅度、低通阻尼的早期反射场构成；长度由**物理时长**换算（4.8–9.0ms，
//     按采样率自适应、64–1024 taps），44.1 / 48 / 96 / 192 kHz 下行为一致。
//     48kHz 下逐样本直接 FIR，无需 FFT / 外部脉冲库，离线与实时两条路都能跑。
//   · 外部 HRIR：支持 mono / stereo / 14ch 的 16-bit PCM 或 32-bit float WAV。
//     14ch 按 HeSuVi 习惯的「每只耳朵一对」映射到 7 个扬声器；第 8 个（BR）
//     回退到 BL 那一对，避免数组越界。
//   · 逐样本状态全部在 `FirState` 的环形 history 里，**音频线程零分配**。
//   · 湿/干混合：`wet_dry == 0.0` 时严格直通（不推进卷积状态），便于 A/B。
//
// 它不负责设备枚举、VB-Cable 选择或 7.1 声道拆分 —— 那些在
// `lunac_core::global_audio` / `lunac_core::mic_pipeline` 里。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::wav;

/// 空间渲染模式。`StereoVirtual` 兼容免费 2ch VB-Cable；`Native71` 吃 8ch。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialMode {
    StereoVirtual,
    Native71,
}

impl Default for SpatialMode {
    fn default() -> Self {
        Self::StereoVirtual
    }
}

impl SpatialMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StereoVirtual => "stereo_virtual",
            Self::Native71 => "native_71",
        }
    }

    /// 接受 camelCase / snake_case / 简写；未知值返回 `None`。
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = raw
            .trim()
            .to_ascii_lowercase()
            .replace(['-', ' '], "_");
        match normalized.as_str() {
            "stereo_virtual" | "stereovirtual" | "stereo" => Some(Self::StereoVirtual),
            "native_71" | "native71" | "71" | "7_1" => Some(Self::Native71),
            _ => None,
        }
    }
}

/// 空间音效的持久化配置（`<root>/config/spatial.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpatialConfig {
    pub enabled: bool,
    pub mode: SpatialMode,
    /// 内置预设 id 或外部 HRIR 的展示名。
    pub preset_id: String,
    /// 外部 HRIR 的绝对路径；`None` / 空串表示使用内置预设。
    pub hrir_path: Option<String>,
    /// 0.0 = 完全干声，1.0 = 完全空间化。
    pub wet_dry: f64,
}

impl Default for SpatialConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: SpatialMode::StereoVirtual,
            preset_id: "studio_near".to_string(),
            hrir_path: None,
            wet_dry: 0.85,
        }
    }
}

/// 面板可见的 HRIR 预设元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HrirPresetInfo {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub taps: usize,
    pub description: String,
    pub path: Option<String>,
}

/// 一对双耳 HRIR（左耳 / 右耳各一条单声道脉冲响应）。
#[derive(Debug, Clone)]
pub struct HrirPair {
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

impl HrirPair {
    fn new(left: Vec<f64>, right: Vec<f64>) -> Self {
        Self { left, right }
    }

    /// L2 能量归一化：按双耳脉冲的能量（L2 范数）归一到 1.0，
    /// 让各预设 / 各采样率下的响度与音色保持一致（峰值归一化会随脉冲
    /// 长度变化，导致长发散预设整体发闷）。最后再做一次安全限幅。
    fn normalize_pair(&mut self) {
        let l_norm = self.left.iter().map(|v| v * v).sum::<f64>().sqrt();
        let r_norm = self.right.iter().map(|v| v * v).sum::<f64>().sqrt();
        let ref_norm = l_norm.max(r_norm);
        if ref_norm > 0.0 && ref_norm.is_finite() {
            let scale = 1.0 / ref_norm;
            for v in self.left.iter_mut().chain(self.right.iter_mut()) {
                *v *= scale;
            }
        }
        let peak = self
            .left
            .iter()
            .chain(self.right.iter())
            .fold(0.0_f64, |m, v| m.max(v.abs()));
        if peak > 1.0 {
            let scale = 1.0 / peak;
            for v in self.left.iter_mut().chain(self.right.iter_mut()) {
                *v *= scale;
            }
        }
    }
}

// ── 短 FIR（直接型，逐样本无分配）────────────────────────────────────

#[derive(Debug, Clone)]
struct FirState {
    coeffs: Vec<f64>,
    /// 镜像双倍长度环形缓冲：最近 `taps` 个样本总是连续存放在
    /// `history[pos..pos + taps]`（[x[n], x[n-1], ..., x[n-taps+1]]），
    /// 点积不必逐抽头判断回绕，也不再有分支。
    history: Vec<f64>,
    pos: usize,
}

impl FirState {
    fn new(coeffs: Vec<f64>) -> Self {
        let taps = coeffs.len().max(1);
        let mut coeffs = coeffs;
        coeffs.resize(taps, 0.0);
        Self {
            coeffs,
            history: vec![0.0; taps * 2],
            pos: 0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let taps = self.coeffs.len();
        self.pos = if self.pos == 0 { taps - 1 } else { self.pos - 1 };
        let pos = self.pos;
        self.history[pos] = x;
        self.history[pos + taps] = x;
        let window = &self.history[pos..pos + taps];
        let coeffs = &self.coeffs;
        // 四路累加解除浮点加法的串行依赖，让 LLVM 能向量化点积。
        let mut acc = [0.0f64; 4];
        let chunks = taps / 4;
        for i in 0..chunks {
            let j = i * 4;
            acc[0] += coeffs[j] * window[j];
            acc[1] += coeffs[j + 1] * window[j + 1];
            acc[2] += coeffs[j + 2] * window[j + 2];
            acc[3] += coeffs[j + 3] * window[j + 3];
        }
        let mut sum = (acc[0] + acc[1]) + (acc[2] + acc[3]);
        for k in chunks * 4..taps {
            sum += coeffs[k] * window[k];
        }
        sum
    }

    fn reset(&mut self) {
        self.history.iter_mut().for_each(|v| *v = 0.0);
        self.pos = 0;
    }
}

#[derive(Debug, Clone)]
struct BinauralSpeaker {
    left: FirState,
    right: FirState,
}

impl BinauralSpeaker {
    fn new(pair: HrirPair) -> Self {
        Self {
            left: FirState::new(pair.left),
            right: FirState::new(pair.right),
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> (f64, f64) {
        (self.left.process(x), self.right.process(x))
    }
}

// ── 内置 HRIR 合成 ───────────────────────────────────────────────────

struct PresetSpec {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    /// 脉冲响应的物理时长（毫秒）。实际 tap 数按采样率换算，
    /// 保证 44.1 / 48 / 96 / 192 kHz 下的声学行为完全一致（见 `taps_for`）。
    duration_ms: f64,
    head_scale: f64,
    ild_max_db: f64,
    reflection_scale: f64,
    spread: f64,
    /// 近耳高频空气感补偿量（dB，约 4 kHz 以上的一阶高架提升），
    /// 用来抵消远耳头影低通与 0.84 湿干混合造成的整体偏暗。
    air_db: f64,
}

const BUILTIN_PRESETS: [PresetSpec; 3] = [
    PresetSpec {
        id: "studio_near",
        name: "近场录音室",
        description: "紧凑声场、极干近场，适合耳机语音与长时间游戏",
        duration_ms: 4.8,
        head_scale: 0.92,
        ild_max_db: 9.0,
        reflection_scale: 0.20,
        spread: 0.25,
        air_db: 1.4,
    },
    PresetSpec {
        id: "cinema_71",
        name: "影院 7.1",
        description: "环绕感与早期反射更明显，适合电影与单机大作",
        duration_ms: 7.5,
        head_scale: 1.0,
        ild_max_db: 13.0,
        reflection_scale: 0.55,
        spread: 0.55,
        air_db: 1.6,
    },
    PresetSpec {
        id: "wide_stage",
        name: "宽声场",
        description: "拉宽左右与前后距离，音乐与竞技听声辨位兼顾",
        duration_ms: 9.0,
        head_scale: 1.08,
        ild_max_db: 16.0,
        reflection_scale: 0.72,
        spread: 0.8,
        air_db: 1.8,
    },
];

/// 名义 tap 数（按 48 kHz 换算），仅用于面板展示，保持 JSON 字段兼容。
fn nominal_taps(spec: &PresetSpec) -> usize {
    taps_for(spec, 48_000.0)
}

/// 采样率自适应 FIR 长度：由物理时长换算出实际 tap 数。
fn taps_for(spec: &PresetSpec, sample_rate: f64) -> usize {
    let sr = sample_rate.max(8_000.0);
    ((spec.duration_ms * 0.001 * sr).ceil() as usize).clamp(64, 1024)
}

fn preset_spec(id: &str) -> Option<&'static PresetSpec> {
    BUILTIN_PRESETS.iter().find(|spec| spec.id == id)
}

/// 解析生效的内置预设（空串 / 未知 id 回退到 `studio_near`）。
fn resolved_preset(config: &SpatialConfig) -> &'static PresetSpec {
    let id = config.preset_id.trim();
    let id = if id.is_empty() { "studio_near" } else { id };
    preset_spec(id)
        .or_else(|| preset_spec("studio_near"))
        .expect("studio_near 预设必须存在")
}

/// 脉冲响应主峰所在样本位置（用于干声对齐）。
fn direct_peak_index(values: &[f64]) -> usize {
    values
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(index, _)| index)
        .unwrap_or(0)
}

/// 内置反射场：(到达时间 ms, 基础增益)。
///
/// 幅度仅 -18 dB ~ -28 dB（再乘 `spec.reflection_scale`），低幅度 + 平滑
/// 分布 + 低通阻尼，才能只提供「外部化」线索而不留下金属染色。
const REFLECTION_TAPS: [(f64, f64); 4] = [
    (1.6, 0.065),
    (2.7, -0.048),
    (3.9, 0.036),
    (5.4, -0.026),
];

/// 合成一只扬声器位置上的双耳 HRIR。
///
/// `azimuth_deg`：-180..180，负 = 左、正 = 右、0 = 正前。
fn synth_pair(azimuth_deg: f64, sample_rate: f64, spec: &PresetSpec) -> HrirPair {
    let sr = sample_rate.max(8_000.0);
    let taps = taps_for(spec, sr);
    let azimuth = azimuth_deg.clamp(-180.0, 180.0);
    let lateral = (azimuth.abs() / 90.0).clamp(0.0, 1.0);

    // Woodworth 球头 ITD：theta + sin(theta)，单位秒。
    let theta = azimuth.abs().min(90.0).to_radians();
    let itd_sec = (0.0875 * spec.head_scale / 343.0) * (theta + theta.sin());
    let itd = itd_sec * sr;
    let left_delay = if azimuth < 0.0 { 0.0 } else { itd };
    let right_delay = if azimuth > 0.0 { 0.0 } else { itd };

    // ILD：远耳按角度衰减；正前 / 正后保持对称。
    let ild_db = spec.ild_max_db * lateral;
    let far_gain = 10.0_f64.powf(-ild_db / 20.0);
    let (left_gain, right_gain) = if azimuth < -0.5 {
        (1.0, far_gain)
    } else if azimuth > 0.5 {
        (far_gain, 1.0)
    } else {
        (1.0, 1.0)
    };

    let mut left = vec![0.0; taps];
    let mut right = vec![0.0; taps];

    // 直达声：只放一个干净脉冲（原先额外叠加的 +1 tap 弱分量会和主峰
    // 形成两抽头梳状滤波器，在 48/96 kHz 下频响漂移，已删除）。
    add_delayed(&mut left, left_delay, left_gain);
    add_delayed(&mut right, right_delay, right_gain);

    // 远耳头影低通：仅作用于直达声；cutoff 随 lateral 从 1250 Hz 平滑过渡到 750 Hz。
    // BS2B（Linkwitz 交叉馈送）口径：截止频率低于人声与器乐的核心频段
    // （1.5–8 kHz），使交叉馈送只承载「波长大于头径」的低频成分 —— 居中人声
    // （L ≈ R）叠加时不会在 2 kHz 附近与直达声反相抵出梳状凹陷（闷音）。
    if lateral > 0.05 {
        let cutoff = 1_250.0 - 500.0 * lateral;
        let alpha = 1.0 - (-2.0 * std::f64::consts::PI * cutoff / sr).exp();
        if azimuth < -0.5 {
            one_pole_lowpass(&mut right, alpha);
        } else if azimuth > 0.5 {
            one_pole_lowpass(&mut left, alpha);
        }
    }

    // 早期反射：先写进独立缓冲区，最后再并入直达声。
    let mut refl_l = vec![0.0; taps];
    let mut refl_r = vec![0.0; taps];
    // 末次反射若超出缓冲长度，按比例整体收缩时间轴 —— 4.8ms 的近场预设
    // 也能完整收下，且 44.1 / 48 / 96 kHz 的相对时间结构完全一致。
    let budget = (taps as f64) - 2.0;
    let wanted = REFLECTION_TAPS[REFLECTION_TAPS.len() - 1].0 * 0.001 * sr;
    let time_scale = if wanted > budget { budget / wanted } else { 1.0 };
    for (idx, (ms, base_gain)) in REFLECTION_TAPS.iter().enumerate() {
        let distance = ms * 0.001 * sr * time_scale;
        let gain = base_gain * spec.reflection_scale;
        let swing = spec.spread * if idx % 2 == 0 { 1.0 } else { -1.0 };
        let gl = if azimuth < -0.5 { 1.0 } else { 0.85 + 0.15 * swing };
        let gr = if azimuth > 0.5 { 1.0 } else { 0.85 - 0.15 * swing };
        add_delayed(&mut refl_l, distance, gain * gl);
        add_delayed(&mut refl_r, distance, gain * gr);
    }

    // 关键：只对反射缓冲区做一次低通阻尼（约 2600–3400 Hz），反射的高频
    // 被自然吸收，直达声脉冲保持透明干净 —— 彻底消除金属泛音与硬振铃。
    let refl_cutoff = (3_400.0 - 800.0 * spec.spread).clamp(2_600.0, 3_400.0);
    let refl_alpha = 1.0 - (-2.0 * std::f64::consts::PI * refl_cutoff / sr).exp();
    one_pole_lowpass(&mut refl_l, refl_alpha);
    one_pole_lowpass(&mut refl_r, refl_alpha);
    for index in 0..taps {
        left[index] += refl_l[index];
        right[index] += refl_r[index];
    }

    // 高频空气感补偿：在反射并入之后、归一化之前，给**近耳**脉冲施加一个
    // 温和的一阶高架提升（~4 kHz 以上补回 spec.air_db），抵消远耳头影滚降与
    // 湿干混合带来的高频偏暗，让人声与乐器保持通透。正前方 / 正后方左右对称，
    // 双耳同等补偿。
    if spec.air_db > 0.0 {
        let air_alpha = shelf_alpha(4_000.0, sr);
        if azimuth < -0.5 {
            add_high_shelf(&mut left, air_alpha, spec.air_db);
        } else if azimuth > 0.5 {
            add_high_shelf(&mut right, air_alpha, spec.air_db);
        } else {
            add_high_shelf(&mut left, air_alpha, spec.air_db);
            add_high_shelf(&mut right, air_alpha, spec.air_db);
        }
    }

    let mut pair = HrirPair::new(left, right);
    pair.normalize_pair();
    pair
}

fn add_delayed(coeffs: &mut [f64], delay: f64, amplitude: f64) {
    if coeffs.is_empty() || !delay.is_finite() || !amplitude.is_finite() {
        return;
    }
    let clamped = delay.max(0.0);
    let base = clamped.floor() as usize;
    let frac = clamped - base as f64;
    if base < coeffs.len() {
        coeffs[base] += amplitude * (1.0 - frac);
    }
    if base + 1 < coeffs.len() {
        coeffs[base + 1] += amplitude * frac;
    }
}

fn one_pole_lowpass(coeffs: &mut [f64], alpha: f64) {
    let alpha = alpha.clamp(0.0, 1.0);
    let mut y = 0.0;
    for v in coeffs.iter_mut() {
        y += alpha * (*v - y);
        *v = y;
    }
}

/// 一阶低通的平滑系数（与 `one_pole_lowpass` 同一口径）。
fn shelf_alpha(cutoff_hz: f64, sample_rate: f64) -> f64 {
    let sr = sample_rate.max(8_000.0);
    (1.0 - (-2.0 * std::f64::consts::PI * cutoff_hz.max(1.0) / sr).exp()).clamp(0.0, 1.0)
}

/// 一阶高架提升：低频增益保持 1.0，`cutoff_hz` 以上平滑抬升 `gain_db` dB。
///
/// 用「原信号 + (增益-1) × 一阶高通分量」实现；高通分量 = x - lowpass(x)，
/// 脉冲响应尾部按低通时间常数指数衰减，不会拖长 HRIR。
fn add_high_shelf(coeffs: &mut [f64], alpha: f64, gain_db: f64) {
    if gain_db <= 0.0 || !gain_db.is_finite() {
        return;
    }
    let gain = 10.0_f64.powf(gain_db / 20.0) - 1.0;
    let mut lp = 0.0;
    for v in coeffs.iter_mut() {
        let x = *v;
        lp += alpha * (x - lp);
        *v = x + gain * (x - lp);
    }
}

// ── 外部 HRIR 读入 ──────────────────────────────────────────────────

/// 读取一个 HRIR WAV，返回 **8 个扬声器位置** 的双耳脉冲响应。
///
/// 通道映射：
///   · 1ch   —— 同一脉冲给左右耳（单声道回退）；
///   · 2ch   —— ch0 = 左耳、ch1 = 右耳，8 个位置共用；
///   · ≥14ch —— 每 2 个通道一对，按 WASAPI 声道序依次给
///     FL/FR/FC/LFE/BL/BR/SL，SR 复用 SL 那一对。
///   · 3–13ch——按 2ch 处理（取前两通道）。
pub fn load_hrir_pairs(path: &Path, sample_rate: f64) -> Result<Vec<HrirPair>, String> {
    let audio = wav::read(path)?;
    let frames = audio.frames();
    if frames == 0 {
        return Err(format!("HRIR 文件为空：{}", path.display()));
    }
    let channels = audio.channels.max(1) as usize;
    let target_rate = sample_rate.max(8_000.0) as u32;
    let source_rate = audio.sample_rate.max(1);

    let channel = |ch: usize| -> Vec<f64> {
        let mut out = Vec::with_capacity(frames);
        for frame in 0..frames {
            out.push(audio.samples[frame * channels + ch.min(channels - 1)]);
        }
        resample_linear(&out, source_rate, target_rate)
    };

    let pairs: Vec<HrirPair> = if channels == 1 {
        let mono = channel(0);
        vec![HrirPair::new(mono.clone(), mono); 8]
    } else if channels < 14 {
        let left = channel(0);
        let right = channel(1);
        vec![HrirPair::new(left, right); 8]
    } else {
        (0..8)
            .map(|speaker| {
                let pair_index = speaker.min(6);
                HrirPair::new(channel(pair_index * 2), channel(pair_index * 2 + 1))
            })
            .collect()
    };

    // 外部 HRIR 可能很长；为了实时安全截到 1024 taps，并在归一化前检查。
    let pairs = pairs
        .into_iter()
        .map(|mut pair| {
            pair.left.truncate(1024);
            pair.right.truncate(1024);
            let left_len = pair.left.len().max(1);
            let right_len = pair.right.len().max(1);
            pair.left.resize(left_len, 0.0);
            pair.right.resize(right_len, 0.0);
            pair.normalize_pair();
            pair
        })
        .collect();
    Ok(pairs)
}

fn resample_linear(input: &[f64], from: u32, to: u32) -> Vec<f64> {
    if input.is_empty() || from == 0 {
        return Vec::new();
    }
    if from == to {
        return input.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let out_len = ((input.len() as f64) * ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src = i as f64 / ratio;
        let base = src.floor() as usize;
        let frac = src - base as f64;
        let a = input.get(base).copied().unwrap_or(0.0);
        let b = input.get(base + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

// ── 虚拟器 ───────────────────────────────────────────────────────────

/// Windows WASAPI WAVEFORMATEXTENSIBLE 的标准声道顺序：
/// `[FL, FR, FC, LFE, BL, BR, SL, SR]`。
const SPEAKER_AZIMUTHS: [f64; 8] = [-30.0, 30.0, 0.0, 0.0, -150.0, 150.0, -110.0, 110.0];
/// 立体声湿声主增益：只用 FL (-30°) / FR (+30°) 两个主扬声器做交叉馈送。
///
/// 取值经测试实测校准：BS2B 收窄头影低通后，远耳交叉馈送不再向中频段
/// 叠加能量（旧 5800 Hz 截止时它会“帮忙”抬响度），全频湿声在单位增益下
/// 已比干声低约 1.5 dB（`cinema_71` / 1kHz+440Hz 立体声实测）。取 0.96
/// 使 `wet_dry = 1.0` 与干声的总响度仍落在 ±2 dB 内（实测 -1.85 dB），
/// 同时保留足够余量；峰值削波由输出端 `soft_limit` 软限幅兼顾。
const STEREO_WET_GAIN: f64 = 0.96;
/// 7.1 湿声主增益：8 路扬声器叠加，取 0.5 避免过载。
const SURROUND_WET_GAIN: f64 = 0.5;
/// 干声对齐延迟的上限（样本），避免异常外部 HRIR 造成过大延迟。
const MAX_DRY_DELAY: usize = 1024;

/// 双耳虚拟器：把 2ch / 8ch 输入渲成 2ch 双耳输出。
#[derive(Debug, Clone)]
pub struct SpatialVirtualizer {
    config: SpatialConfig,
    sample_rate: f64,
    speakers: Vec<BinauralSpeaker>,
    /// 当前预设是否为 `wide_stage`（唯一允许 M/S 侧信号展宽的预设）。
    wide_stage: bool,
    /// 干声对齐用的零分配环形延迟线。
    dry_delay_l: Vec<f64>,
    dry_delay_r: Vec<f64>,
    dry_delay_pos: usize,
    dry_delay_len: usize,
}

impl SpatialVirtualizer {
    /// 内置预设元数据（面板下拉框直接用）。
    pub fn builtin_presets() -> Vec<HrirPresetInfo> {
        BUILTIN_PRESETS
            .iter()
            .map(|spec| HrirPresetInfo {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                builtin: true,
                taps: nominal_taps(spec),
                description: spec.description.to_string(),
                path: None,
            })
            .collect()
    }

    /// 是否有这个内置预设。
    pub fn has_builtin(id: &str) -> bool {
        preset_spec(id).is_some()
    }

    pub fn new(config: &SpatialConfig, sample_rate: f64) -> Result<Self, String> {
        if !sample_rate.is_finite() || sample_rate < 8_000.0 {
            return Err(format!("不支持的采样率：{sample_rate}"));
        }
        let mut normalized = config.clone();
        normalized.wet_dry = normalized.wet_dry.clamp(0.0, 1.0);
        let pairs = Self::load_pairs(&normalized, sample_rate)?;
        if pairs.len() < 8 {
            return Err("HRIR 预设必须覆盖 8 个虚拟扬声器位置".to_string());
        }
        // 干声延迟：取 pairs[0].left（FL 左耳）与 pairs[1].right（FR 右耳）的
        // 主峰位置。内置预设近耳主峰在 0 样本 → 零额外延迟；外部 HRIR 若
        // 主峰在 D 样本处则自动把干声对齐到 D 样本。
        let dry_delay_len = direct_peak_index(&pairs[0].left)
            .min(direct_peak_index(&pairs[1].right))
            .min(MAX_DRY_DELAY);
        let uses_external = normalized
            .hrir_path
            .as_deref()
            .map_or(false, |value| !value.trim().is_empty());
        let wide_stage = !uses_external && resolved_preset(&normalized).id == "wide_stage";
        let speakers = pairs.into_iter().take(8).map(BinauralSpeaker::new).collect();
        Ok(Self {
            config: normalized,
            sample_rate,
            speakers,
            wide_stage,
            dry_delay_l: vec![0.0; dry_delay_len],
            dry_delay_r: vec![0.0; dry_delay_len],
            dry_delay_pos: 0,
            dry_delay_len,
        })
    }

    fn load_pairs(config: &SpatialConfig, sample_rate: f64) -> Result<Vec<HrirPair>, String> {
        let external = config
            .hrir_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(path) = external {
            let file = Path::new(path);
            if !file.is_file() {
                return Err(format!("HRIR 文件不存在：{path}"));
            }
            return load_hrir_pairs(file, sample_rate);
        }
        let spec = resolved_preset(config);
        Ok(SPEAKER_AZIMUTHS
            .iter()
            .map(|az| synth_pair(*az, sample_rate, spec))
            .collect())
    }

    pub fn config(&self) -> &SpatialConfig {
        &self.config
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn set_config(&mut self, config: &SpatialConfig) -> Result<(), String> {
        let rebuilt = Self::new(config, self.sample_rate)?;
        *self = rebuilt;
        Ok(())
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.config.enabled = enabled;
    }

    pub fn set_wet_dry(&mut self, wet_dry: f64) {
        self.config.wet_dry = wet_dry.clamp(0.0, 1.0);
    }

    /// 清空所有卷积历史与干声延迟线（换设备 / seek 后调用）。
    pub fn reset(&mut self) {
        for speaker in &mut self.speakers {
            speaker.left.reset();
            speaker.right.reset();
        }
        self.dry_delay_l.iter_mut().for_each(|v| *v = 0.0);
        self.dry_delay_r.iter_mut().for_each(|v| *v = 0.0);
        self.dry_delay_pos = 0;
    }

    /// 立体声：只经 `FL (-30°)` 与 `FR (+30°)` 两个主扬声器做干净的心理声学
    /// 双耳交叉馈送（Crossfeed + Head-Shadow）。
    ///
    /// 不再把 `l` / `r` 同时送进 `SL/SR` —— 同一信号经两条 ITD 不同的路径
    /// 叠加正是「整体空场感 / 梳状塌陷」的根源。
    pub fn process_stereo(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.config.enabled || self.config.wet_dry <= 0.0 {
            return (l, r);
        }
        // 仅 wide_stage 允许极温和、相位干净的 M/S 侧信号展宽。
        let (fl, fr) = if self.wide_stage {
            let side = (l - r) * 0.5;
            (l + 0.14 * side, r - 0.14 * side)
        } else {
            (l, r)
        };
        // 立体声只喂 FL/FR 两个扬声器；其余 6 个位置恒为零输入、零历史，
        // 不必每帧都在实时采集回调里空跑 12 条 FIR（实测占单核 26%–189%）。
        let (fl_l, fl_r) = self.speakers[0].process(fl);
        let (fr_l, fr_r) = self.speakers[1].process(fr);
        let (raw_l, raw_r) = (fl_l + fr_l, fl_r + fr_r);
        let wet_l = raw_l * STEREO_WET_GAIN;
        let wet_r = raw_r * STEREO_WET_GAIN;
        let (dry_l, dry_r) = self.apply_dry_delay(l, r);
        let mix = self.config.wet_dry;
        (dry_l + (wet_l - dry_l) * mix, dry_r + (wet_r - dry_r) * mix)
    }

    /// 干声对齐：把干声延迟到与湿声直达峰同一位置，避免 `0 < wet_dry < 1`
    /// 时干湿两路因延迟差互相抵消。零分配环形延迟线。
    #[inline]
    fn apply_dry_delay(&mut self, l: f64, r: f64) -> (f64, f64) {
        if self.dry_delay_len == 0 {
            return (l, r);
        }
        let pos = self.dry_delay_pos.min(self.dry_delay_len - 1);
        let out_l = self.dry_delay_l[pos];
        let out_r = self.dry_delay_r[pos];
        self.dry_delay_l[pos] = l;
        self.dry_delay_r[pos] = r;
        self.dry_delay_pos = if pos + 1 >= self.dry_delay_len {
            0
        } else {
            pos + 1
        };
        (out_l, out_r)
    }

    /// 原生 7.1：`ch8 = [FL, FR, FC, LFE, BL, BR, SL, SR]`（WASAPI 声道序）。
    ///
    /// 左右、前后按方位角映射到对应 HRIR；LFE 走 0° 但会被严重衰减，
    /// 不会把低频能量堆到正前方。
    pub fn process_71(&mut self, ch8: &[f64; 8]) -> (f64, f64) {
        let dry = downmix_71(ch8);
        if !self.config.enabled || self.config.wet_dry <= 0.0 {
            return dry;
        }
        let mut feeds = *ch8;
        feeds[3] *= 0.35; // LFE 不参与方位感，只保留一点体感
        let (raw_l, raw_r) = self.render(&feeds);
        let wet_l = raw_l * SURROUND_WET_GAIN;
        let wet_r = raw_r * SURROUND_WET_GAIN;
        let (dry_l, dry_r) = self.apply_dry_delay(dry.0, dry.1);
        let mix = self.config.wet_dry;
        (
            dry_l + (wet_l - dry_l) * mix,
            dry_r + (wet_r - dry_r) * mix,
        )
    }

    #[inline]
    fn render(&mut self, feeds: &[f64; 8]) -> (f64, f64) {
        let mut left = 0.0;
        let mut right = 0.0;
        for (index, speaker) in self.speakers.iter_mut().enumerate() {
            let (l, r) = speaker.process(feeds[index]);
            left += l;
            right += r;
        }
        (left, right)
    }
}

/// 7.1 的标准 2ch 干声下混（未开启空间音效时使用）。
/// 输入按 WASAPI 声道序 `[FL, FR, FC, LFE, BL, BR, SL, SR]`；
/// 权重按 ITU-R BS.775：中置与环绕 0.7071、LFE 0.5，整体再乘 0.7071。
pub fn downmix_71(ch8: &[f64; 8]) -> (f64, f64) {
    let [fl, fr, fc, lfe, bl, br, sl, sr] = *ch8;
    let center = fc * 0.7071;
    let surround_l = (bl + sl) * 0.7071;
    let surround_r = (br + sr) * 0.7071;
    let low = lfe * 0.5;
    let left = (fl + center + surround_l + low) * 0.7071;
    let right = (fr + center + surround_r + low) * 0.7071;
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{Audio, SampleFormat};

    fn config(preset: &str) -> SpatialConfig {
        SpatialConfig {
            enabled: true,
            mode: SpatialMode::StereoVirtual,
            preset_id: preset.to_string(),
            hrir_path: None,
            wet_dry: 1.0,
        }
    }

    #[test]
    fn stereo_virtualizer_is_finite_for_all_builtin_presets() {
        for preset in ["studio_near", "cinema_71", "wide_stage"] {
            let mut virtualizer =
                SpatialVirtualizer::new(&config(preset), 48_000.0).expect("预设应能构造");
            let mut phase = 0.0_f64;
            for _ in 0..4_800 {
                phase += 2.0 * std::f64::consts::PI * 440.0 / 48_000.0;
                let (l, r) = virtualizer.process_stereo(phase.sin() * 0.5, phase.cos() * 0.5);
                assert!(l.is_finite() && r.is_finite(), "preset {preset} 出现非有限值");
                assert!(l.abs() < 4.0 && r.abs() < 4.0, "preset {preset} 输出失控");
            }
        }
    }

    #[test]
    fn wet_zero_is_exact_dry_passthrough() {
        let mut cfg = config("cinema_71");
        cfg.wet_dry = 0.0;
        let mut virtualizer = SpatialVirtualizer::new(&cfg, 48_000.0).unwrap();
        for i in 0..100 {
            let l = (i as f64 * 0.013).sin() * 0.4;
            let r = (i as f64 * 0.019).cos() * 0.3;
            let (out_l, out_r) = virtualizer.process_stereo(l, r);
            assert_eq!(out_l, l);
            assert_eq!(out_r, r);
        }
    }

    #[test]
    fn seven_one_left_is_localized_to_the_left_ear() {
        let mut virtualizer =
            SpatialVirtualizer::new(&config("cinema_71"), 48_000.0).unwrap();
        let mut left = vec![0.0; 512];
        let mut right = vec![0.0; 512];
        for i in 0..512 {
            let mut input = [0.0; 8];
            if i == 0 {
                input[0] = 1.0; // FL
            }
            let (l, r) = virtualizer.process_71(&input);
            left[i] = l;
            right[i] = r;
        }
        let energy = |values: &[f64]| values.iter().map(|v| v * v).sum::<f64>();
        assert!(
            energy(&left) > energy(&right) * 1.5,
            "FL 应更偏左耳：L={} R={}",
            energy(&left),
            energy(&right)
        );
        let peak_index = |values: &[f64]| {
            values
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
                .map(|(i, _)| i)
                .unwrap_or(0)
        };
        assert!(
            peak_index(&left) <= peak_index(&right),
            "左耳应不晚于右耳到达（ITD 方向错误）"
        );
    }

    #[test]
    fn presets_at_96khz_have_damped_tails_and_no_truncation() {
        let sr = 96_000.0;
        let one_ms = (0.001 * sr) as usize;
        for preset in ["studio_near", "cinema_71", "wide_stage"] {
            let virtualizer = SpatialVirtualizer::new(&config(preset), sr).expect("96kHz 应能构造");
            let spec = preset_spec(preset).expect("内置预设应存在");
            let expected = ((spec.duration_ms * 0.001 * sr).ceil() as usize).clamp(64, 1024);
            for (index, speaker) in virtualizer.speakers.iter().enumerate() {
                for coeffs in [&speaker.left.coeffs, &speaker.right.coeffs] {
                    assert_eq!(
                        coeffs.len(),
                        expected,
                        "{preset} speaker {index} 的 FIR 长度应随 96kHz 自适应（不得截断）"
                    );
                    assert!(
                        coeffs.iter().all(|v| v.is_finite()),
                        "{preset} speaker {index} 出现非有限系数"
                    );
                    let tail_peak = coeffs
                        .iter()
                        .skip(one_ms)
                        .fold(0.0_f64, |m, v| m.max(v.abs()));
                    assert!(
                        tail_peak < 0.15,
                        "{preset} speaker {index} 1ms 之后仍有强反射峰：{tail_peak}"
                    );
                }
            }
        }
    }

    #[test]
    fn stereo_wet_matches_dry_loudness_without_comb_cancellation() {
        let sr = 48_000.0_f64;
        let total = 9_600usize;
        let warmup = 2_400usize;
        let rms_of = |mix: f64, sig: &dyn Fn(f64) -> (f64, f64)| -> (f64, f64) {
            let mut cfg = config("cinema_71");
            cfg.wet_dry = mix;
            let mut virtualizer = SpatialVirtualizer::new(&cfg, sr).expect("预设应能构造");
            let (mut sum_l, mut sum_r) = (0.0_f64, 0.0_f64);
            for i in 0..total {
                let (l, r) = sig(i as f64 / sr);
                let (out_l, out_r) = virtualizer.process_stereo(l, r);
                if i >= warmup {
                    sum_l += out_l * out_l;
                    sum_r += out_r * out_r;
                }
            }
            let count = (total - warmup) as f64;
            ((sum_l / count).sqrt(), (sum_r / count).sqrt())
        };

        let pi2 = 2.0 * std::f64::consts::PI;
        let sig = |t: f64| {
            (
                0.5 * (pi2 * 1_000.0 * t).sin() + 0.3 * (pi2 * 440.0 * t).sin(),
                0.5 * (pi2 * 1_000.0 * t + 0.35).sin() + 0.3 * (pi2 * 440.0 * t + 0.5).sin(),
            )
        };
        let (dry_l, dry_r) = rms_of(0.0, &sig);
        assert!(dry_l > 0.0 && dry_r > 0.0, "干声 RMS 不应为零");
        // 相关立体声内容（1kHz + 440Hz，L/R 仅差一点相位，接近真实音乐/影视
        // 混音）在 wet_dry = 1.0 下的总响度不应偏离干声超过 ±2 dB。
        let dry_total = (dry_l * dry_l + dry_r * dry_r).sqrt();
        let (full_l, full_r) = rms_of(1.0, &sig);
        let full_total = (full_l * full_l + full_r * full_r).sqrt();
        assert!(
            full_total > dry_total * 0.794 && full_total < dry_total * 1.26,
            "wet_dry = 1.0 总响度偏离干声超过 ±2 dB：dry={dry_total} wet={full_total}"
        );
        for mix in [0.5, 1.0] {
            let (wet_l, wet_r) = rms_of(mix, &sig);
            assert!(
                wet_l > dry_l * 0.5 && wet_l < dry_l * 2.0,
                "wet_dry = {mix} 左声道 RMS 偏离干声超过 6 dB：dry={dry_l} wet={wet_l}"
            );
            assert!(
                wet_r > dry_r * 0.5 && wet_r < dry_r * 2.0,
                "wet_dry = {mix} 右声道 RMS 偏离干声超过 6 dB：dry={dry_r} wet={wet_r}"
            );
        }
    }

    #[test]
    fn seven_one_wasapi_channel_order_bl_and_sl_localize_left() {
        assert_eq!(
            SPEAKER_AZIMUTHS,
            [-30.0, 30.0, 0.0, 0.0, -150.0, 150.0, -110.0, 110.0],
            "声道序必须是 WASAPI 的 [FL, FR, FC, LFE, BL, BR, SL, SR]"
        );
        let energy = |values: &[f64]| values.iter().map(|v| v * v).sum::<f64>();
        for (index, label) in [(4usize, "BL"), (6usize, "SL")] {
            let mut virtualizer =
                SpatialVirtualizer::new(&config("cinema_71"), 48_000.0).unwrap();
            let mut left = vec![0.0; 512];
            let mut right = vec![0.0; 512];
            for i in 0..512 {
                let mut input = [0.0; 8];
                if i == 0 {
                    input[index] = 1.0;
                }
                let (l, r) = virtualizer.process_71(&input);
                left[i] = l;
                right[i] = r;
            }
            assert!(
                energy(&left) > energy(&right) * 1.5,
                "{label}（idx {index}）应定位在左耳：L={} R={}",
                energy(&left),
                energy(&right)
            );
        }
    }

    #[test]
    fn wav_hrir_loader_reads_stereo_float_and_builds() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-spatial-hrir-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pair.wav");
        let mut samples = vec![0.0_f64; 64 * 2];
        samples[0] = 0.8; // 左耳首个 tap
        samples[1] = 0.0;
        samples[2] = 0.0;
        samples[3] = 0.6; // 右耳第二个 tap
        let audio = Audio {
            sample_rate: 48_000,
            channels: 2,
            format: SampleFormat::Float32,
            samples,
        };
        wav::write(&path, &audio).unwrap();

        let pairs = load_hrir_pairs(&path, 48_000.0).expect("应能读入外部 HRIR");
        assert_eq!(pairs.len(), 8);
        // 载入后会按峰值归一化到 0.85，所以只检查强弱关系与符号。
        assert!(pairs[0].left[0] > 0.5);
        assert!(pairs[0].left.iter().any(|v| v.abs() > 0.0));
        assert!(pairs[0].right.iter().any(|v| v.abs() > 0.0));

        let mut cfg = config("external");
        cfg.hrir_path = Some(path.to_string_lossy().into_owned());
        let mut virtualizer = SpatialVirtualizer::new(&cfg, 48_000.0).unwrap();
        let (l, r) = virtualizer.process_stereo(0.5, -0.5);
        assert!(l.is_finite() && r.is_finite());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_preset_falls_back_to_studio_near() {
        let mut cfg = config("does-not-exist");
        cfg.wet_dry = 1.0;
        let virtualizer = SpatialVirtualizer::new(&cfg, 48_000.0).unwrap();
        assert_eq!(virtualizer.speakers.len(), 8);
    }

    #[test]
    fn mono_vocal_2khz_has_no_comb_notch_in_spatial_stereo() {
        let sr = 48_000.0_f64;
        let freq = 2_170.0_f64;
        let amplitude = 0.4_f64;
        let total = 24_000usize;
        let warmup = 4_800usize;

        let mut cfg = config("studio_near");
        cfg.wet_dry = 0.85;
        let mut virtualizer =
            SpatialVirtualizer::new(&cfg, sr).expect("studio_near 应能构造");

        let (mut wet_sum, mut dry_sum) = (0.0_f64, 0.0_f64);
        for i in 0..total {
            let phase = 2.0 * std::f64::consts::PI * freq * (i as f64 / sr);
            let sample = amplitude * phase.sin();
            // 人声居中：L == R 的纯单声道正弦波。
            let (out_l, out_r) = virtualizer.process_stereo(sample, sample);
            if i >= warmup {
                wet_sum += out_l * out_l + out_r * out_r;
                dry_sum += sample * sample * 2.0;
            }
        }
        let count = (total - warmup) as f64;
        let wet_rms = (wet_sum / count.max(1.0)).sqrt();
        let dry_rms = (dry_sum / count.max(1.0)).sqrt();
        assert!(dry_rms > 0.0, "干声 RMS 不应为零");
        let delta_db = 20.0 * (wet_rms / dry_rms).log10();
        assert!(
            (-2.5..=2.0).contains(&delta_db),
            "居中 2.17 kHz 人声经空间音效后出现梳状凹陷 / 增益失控：{delta_db:.2} dB"
        );
    }

    #[test]
    fn stereo_spatial_preserves_high_frequency_air() {
        let sr = 48_000.0_f64;
        let rms_at = |freq: f64| -> f64 {
            let mut cfg = config("studio_near");
            cfg.wet_dry = 0.85;
            let mut virtualizer =
                SpatialVirtualizer::new(&cfg, sr).expect("studio_near 应能构造");
            let total = 24_000usize;
            let warmup = 4_800usize;
            let mut sum = 0.0_f64;
            let mut count = 0.0_f64;
            for i in 0..total {
                let t = i as f64 / sr;
                // L/R 正交相位（左右声道去相关），避免单声道同相馈入 ±30° 两个
                // 扬声器时 ITD 造成的梳状陷波干扰频响测量。
                let phase = 2.0 * std::f64::consts::PI * freq * t;
                let left = 0.5 * phase.sin();
                let right = 0.5 * (phase + std::f64::consts::FRAC_PI_2).sin();
                let (out_l, out_r) = virtualizer.process_stereo(left, right);
                if i >= warmup {
                    sum += out_l * out_l + out_r * out_r;
                    count += 1.0;
                }
            }
            (sum / count.max(1.0)).sqrt()
        };
        let low = rms_at(1_000.0);
        let high = rms_at(6_000.0);
        assert!(low > 0.0, "1 kHz 干声 RMS 不应为零");
        let ratio_db = 20.0 * (high / low).log10();
        assert!(
            ratio_db >= -1.8,
            "开启空间音效后 6 kHz 相对 1 kHz 衰减过大（发闷）：{ratio_db:.2} dB"
        );
    }
}
