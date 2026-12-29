use super::*;

/// 面板可编辑的一段滤波器（`on=false` 的段留着、不参与建链）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningFilter {
    pub kind: String,
    pub freq_hz: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<f64>,
    #[serde(default = "yes")]
    pub on: bool,
}

impl TuningFilter {
    /// 面板形态 → 落盘形态：`on` 缺省就是 `true`，写出去反而让文件多一列噪声。
    pub(super) fn from_panel(value: &serde_json::Value) -> Option<Self> {
        let mut filter: TuningFilter = serde_json::from_value(value.clone()).ok()?;
        if filter.on {
            filter.on = yes();
        }
        Some(filter)
    }
}

/// 一条通道段（引擎 `if_else`）：`channel` 命中跑 `then`，否则跑 `else`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningCondBlock {
    pub channel: usize,
    #[serde(default)]
    pub then: Vec<TuningFilter>,
    #[serde(default, rename = "else")]
    pub else_filters: Vec<TuningFilter>,
}

/// 一条声道复制（引擎 `channel_copy`）：处理后把 `from` 的快照抄进 `to`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningCopy {
    pub from: usize,
    pub to: usize,
}

/// 落盘形态（`<exe 根>\config\tuning.json`，与 v1 **同字段名**，换回 v1 不丢设置）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuningConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default)]
    pub preamp_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bass_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub treble_db: f64,
    #[serde(default)]
    pub filters: Vec<TuningFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graphic_eq: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_copy: Vec<TuningCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convolution: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub if_else: Vec<TuningCondBlock>,
    // ── Phase 2（Batch 2）：立体声微调 / 交叉馈送 / 自动预增益 ──
    // 全部中性值都**不写进文件**：老配置读进来走到了同样的缺省，存回去也不会多出字段。
    /// 左右平衡：-1.0 全左，0.0 居中，+1.0 全右。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub balance: f64,
    /// 左声道衰减（dB，-30..=0）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub left_damping_db: f64,
    /// 右声道衰减（dB，-30..=0）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub right_damping_db: f64,
    /// 左声道延迟（微秒，0..=50000）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub left_delay_us: f64,
    /// 右声道延迟（微秒，0..=50000）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub right_delay_us: f64,
    /// 交叉馈送模式：`off` / `jan_meier` / `chu_moy`。
    #[serde(default = "default_crossfeed_mode", skip_serializing_if = "is_crossfeed_off")]
    pub crossfeed_mode: String,
    /// 交叉馈送强度（0..=1）。缺省 0.5 也不落盘。
    #[serde(
        default = "default_crossfeed_strength",
        skip_serializing_if = "is_default_crossfeed_strength"
    )]
    pub crossfeed_strength: f64,
    /// 立体声宽度（0..=2）。缺省 1.0 不落盘。
    #[serde(default = "default_stereo_width", skip_serializing_if = "is_one")]
    pub stereo_width: f64,
    /// 自动预增益（按滤波器组正向最大增益反推 preamp）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_preamp: bool,
    // ── 新增 4 枚效果器 + 虚拟扬声器阵列（缺省中性不落盘，旧配置不受影响）──
    /// 限幅与动态压缩。
    #[serde(default, skip_serializing_if = "is_default_limiter")]
    pub limiter: LimiterConfig,
    /// 等响度补偿。
    #[serde(default, skip_serializing_if = "is_default_loudness")]
    pub loudness: LoudnessConfig,
    /// 电子管温潦染色。
    #[serde(default, skip_serializing_if = "is_default_tube_warmth")]
    pub tube_warmth: TubeWarmthConfig,
    /// 超低频激励。
    #[serde(default, skip_serializing_if = "is_default_sub_bass")]
    pub sub_bass: SubBassConfig,
    /// 虚拟扬声器阵列（供空间引擎与前端雷达图读写）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub virtual_speakers: Vec<VirtualSpeaker>,
}

impl TuningConfig {
    /// 只有参数段（preamp + filters）的配置，五项新效果器留空。
    pub(super) fn parametric(enabled: bool, preset: String, preamp_db: f64, filters: Vec<TuningFilter>) -> Self {
        Self {
            enabled,
            preset,
            preamp_db,
            bass_db: 0.0,
            treble_db: 0.0,
            filters,
            graphic_eq: Vec::new(),
            delay_ms: 0.0,
            channel_copy: Vec::new(),
            convolution: None,
            if_else: Vec::new(),
            // Phase 2 全中性：预设表只管参数段，立体声微调与预设无关。
            balance: 0.0,
            left_damping_db: 0.0,
            right_damping_db: 0.0,
            left_delay_us: 0.0,
            right_delay_us: 0.0,
            crossfeed_mode: default_crossfeed_mode(),
            crossfeed_strength: DEFAULT_CROSSFEED_STRENGTH,
            stereo_width: 1.0,
            auto_preamp: false,
            limiter: LimiterConfig::default(),
            loudness: LoudnessConfig::default(),
            tube_warmth: TubeWarmthConfig::default(),
            sub_bass: SubBassConfig::default(),
            virtual_speakers: Vec::new(),
        }
    }

    /// 用一条预设**整条**造配置。
    pub(super) fn from_preset(preset: &TuningPreset, enabled: bool) -> Self {
        let mut cfg = Self::parametric(enabled, String::new(), 0.0, Vec::new());
        preset.apply_to(&mut cfg);
        cfg
    }
}

impl Default for TuningConfig {
    fn default() -> Self {
        default_tuning_config()
    }
}

/// 一条预设（= 一整条链的快照）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct TuningPreset {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) preamp_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) bass_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) treble_db: f64,
    #[serde(default)]
    pub(super) filters: Vec<TuningFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) graphic_eq: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) delay_ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) channel_copy: Vec<TuningCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) convolution: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) if_else: Vec<TuningCondBlock>,
}

impl TuningPreset {
    pub(super) fn snapshot(cfg: &TuningConfig, name: &str) -> Self {
        Self {
            name: name.to_string(),
            preamp_db: cfg.preamp_db,
            bass_db: cfg.bass_db,
            treble_db: cfg.treble_db,
            filters: cfg.filters.clone(),
            graphic_eq: cfg.graphic_eq.clone(),
            delay_ms: cfg.delay_ms,
            channel_copy: cfg.channel_copy.clone(),
            convolution: cfg.convolution.clone(),
            if_else: cfg.if_else.clone(),
        }
    }

    /// 整条盖到配置上（`enabled` 不动）。
    pub(super) fn apply_to(&self, cfg: &mut TuningConfig) {
        cfg.preset = self.name.clone();
        cfg.preamp_db = self.preamp_db;
        cfg.bass_db = self.bass_db;
        cfg.treble_db = self.treble_db;
        cfg.filters = self.filters.clone();
        cfg.graphic_eq = self.graphic_eq.clone();
        cfg.delay_ms = self.delay_ms;
        cfg.channel_copy = self.channel_copy.clone();
        cfg.convolution = self.convolution.clone();
        cfg.if_else = self.if_else.clone();
    }
}
