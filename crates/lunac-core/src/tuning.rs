//! 调音控制面（重建 v1 `app/src-tauri/src/player.rs` 的 tuning 部分 + 预设 / A-B 快照）。
//!
//! **与 v1 的关系**：v1 的调音状态机全部写在 `player.rs` 里（与 rodio 的播放源同文件），
//! 本模块把**控制面**原样搬过来：配置（`<exe 根>\config\tuning.json`）、内置预设、
//! 用户预设（`config\tuning\presets\preset-*.json`）、A/B 盲测快照、频响曲线 DTO。
//! **DSP 内核一行都不重写** —— 直接依赖仓库里那棵 `tuning-engine/`（v1 也是库依赖）。
//!
//! 本模块**不含播放**：出声链路（rodio）是下一步的 `player`；这里只保证「链能编出来、
//! 配置能存、曲线能算」。`build_chain_from` 就是那条唯一的合法性入口
//! （`ChainConfig::from_json` 的 `deny_unknown_fields` + 逐段校验兜底）。
//!
//! 口径与 v1 逐条一致：
//!   · 默认预设 = `flat`（2026-10-03 用户口径：不主动调就什么都不加）；
//!   · 默认**关闭**（DSP 改声音，必须用户主动打开）；
//!   · `on=false` 的段保留在配置里、下发前摘掉（关/开无损往返）；
//!   · 低音 / 高音是**快捷增益**，由 `effective_json` 追加成 low_shelf / high_shelf；
//!   · 校验一律用 **44.1kHz**（Nyquist 最窄的常用档，过了就等于 48k / 96k 都过）；
//!   · 写顺序 = 先校验 → 再落盘 → 最后改内存并自增版本号（失败不会留下「界面已生效、
//!     重启就没了」的分裂状态）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tuning_engine::chain::Chain;
use tuning_engine::config::{
    ChainConfig, LimiterConfig, LoudnessConfig, SubBassConfig, TubeWarmthConfig, VirtualSpeaker,
    MAX_EQ_BANDS,
};

/// 校验用的采样率（v1 同口径）。
const VALIDATE_RATE: f64 = 44_100.0;
/// 频响曲线采样点数（20Hz–20kHz 对数等分）。
const RESPONSE_POINTS: usize = 240;
/// 默认预设键。
const DEFAULT_PRESET: &str = "flat";
/// 用户手改过链之后 `preset` 的取值。
const CUSTOM_PRESET: &str = "custom";
const BASS_SHELF_HZ: f64 = 120.0;
const TREBLE_SHELF_HZ: f64 = 9_000.0;
/// 用户预设文件名前缀（躲开 Windows 保留名 `CON` / `NUL` 之类）。
const PRESET_FILE_PREFIX: &str = "preset-";
/// Phase 2：交叉馈送的“关”档名（引擎 `CrossfeedMode` 的 serde 名）。
const CROSSFEED_OFF: &str = "off";
/// 引擎 `CrossfeedMode` 认的三档（serde 名，小写）。
const CROSSFEED_MODES: &[&str] = &["off", "jan_meier", "chu_moy"];
/// Phase 2：交叉馈送强度的缺省值（与引擎 `ChainConfig::default()` 同值）。
const DEFAULT_CROSSFEED_STRENGTH: f64 = 0.5;
/// EAPO 文本解析 / 导出的基准采样率（Nyquist 最宽，频率上限不走 44.1k 那道窄闸）。
const EAPO_RATE: f64 = 48_000.0;
/// 电平表刷新间隔（帧）：48kHz 下约 42ms。
pub(crate) const METER_FRAME_INTERVAL: u32 = 2_048;

/// 内置预设表（`preamp_db` = 该链最大正向增益的相反数 ⇒ 不削波）。
/// 与 v1 `TUNING_PRESETS` **逐字节一致**。
const TUNING_PRESETS: &[(&str, &str)] = &[
    ("flat", r#"{ "preamp_db": 0 }"#),
    (
        "bass",
        r#"{ "preamp_db": -6, "filters": [
            { "kind": "low_shelf", "freq_hz": 120, "gain_db": 6 },
            { "kind": "high_shelf", "freq_hz": 9000, "gain_db": -2 } ] }"#,
    ),
    (
        "vocal",
        r#"{ "preamp_db": -4, "filters": [
            { "kind": "peaking", "freq_hz": 2200, "gain_db": 4, "q": 1.2 },
            { "kind": "peaking", "freq_hz": 350, "gain_db": -3, "q": 1.4 } ] }"#,
    ),
    (
        "treble",
        r#"{ "preamp_db": -5, "filters": [
            { "kind": "high_shelf", "freq_hz": 9000, "gain_db": 5 } ] }"#,
    ),
    (
        "loudness",
        r#"{ "preamp_db": -6, "filters": [
            { "kind": "low_shelf", "freq_hz": 100, "gain_db": 6 },
            { "kind": "high_shelf", "freq_hz": 10000, "gain_db": 4 } ] }"#,
    ),
];

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// 局部补丁取数：JSON 里是数字就换掉，是 `null` 就保持当前值，其余类型直接报错。
fn number_or(raw: &serde_json::Value, current: f64, label: &str) -> Result<f64, String> {
    match raw {
        serde_json::Value::Null => Ok(current),
        other => other
            .as_f64()
            .ok_or_else(|| format!("{label} 必须是数字")),
    }
}

fn is_one(x: &f64) -> bool {
    *x == 1.0
}

fn is_false(x: &bool) -> bool {
    !*x
}

/// Phase 2 的交叉馈送缺省叫 `off`，但大小写不敏感（面板可能写 `OFF` / `Off`）。
fn is_crossfeed_off(mode: &str) -> bool {
    mode.trim().eq_ignore_ascii_case(CROSSFEED_OFF)
}

/// 强度缺省 0.5：`#[serde(default)]` 给的是 0.0，所以落盘时要把 0.5 收起来。
fn is_default_crossfeed_strength(x: &f64) -> bool {
    *x == DEFAULT_CROSSFEED_STRENGTH
}

fn default_crossfeed_mode() -> String {
    CROSSFEED_OFF.to_string()
}

fn default_crossfeed_strength() -> f64 {
    DEFAULT_CROSSFEED_STRENGTH
}

fn default_stereo_width() -> f64 {
    1.0
}

fn is_default_limiter(x: &LimiterConfig) -> bool {
    *x == LimiterConfig::default()
}

fn is_default_loudness(x: &LoudnessConfig) -> bool {
    *x == LoudnessConfig::default()
}

fn is_default_tube_warmth(x: &TubeWarmthConfig) -> bool {
    *x == TubeWarmthConfig::default()
}

fn is_default_sub_bass(x: &SubBassConfig) -> bool {
    *x == SubBassConfig::default()
}

fn yes() -> bool {
    true
}

fn default_preset() -> String {
    DEFAULT_PRESET.to_string()
}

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
    fn from_panel(value: &serde_json::Value) -> Option<Self> {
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
    fn parametric(enabled: bool, preset: String, preamp_db: f64, filters: Vec<TuningFilter>) -> Self {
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
    fn from_preset(preset: &TuningPreset, enabled: bool) -> Self {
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
struct TuningPreset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    preamp_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    bass_db: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    treble_db: f64,
    #[serde(default)]
    filters: Vec<TuningFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    graphic_eq: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "is_zero")]
    delay_ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    channel_copy: Vec<TuningCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    convolution: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    if_else: Vec<TuningCondBlock>,
}

impl TuningPreset {
    fn snapshot(cfg: &TuningConfig, name: &str) -> Self {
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
    fn apply_to(&self, cfg: &mut TuningConfig) {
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

// ── 路径 ──────────────────────────────────────────────────────────────

fn config_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "tuning.json")
}

fn presets_dir(root: &Path) -> PathBuf {
    crate::paths::config_tuning_dir(root).join("presets")
}

fn ab_slot_path(root: &Path, slot: &str) -> Option<PathBuf> {
    let s = slot.trim().to_ascii_lowercase();
    if s != "a" && s != "b" {
        return None;
    }
    Some(
        root.join("config")
            .join("tuning")
            .join(format!("ab-{s}.json")),
    )
}

// ── 共享状态（版本号 / 最近采样率 / 声道数）─────────────────────────

/// 播放源与命令之间唯一的共享点（v1 `TuningShared` 同形）。
pub struct TuningShared {
    /// 配置版本号：播放源每个样本原子读一次，变了才重建链（音频线程不许拿锁）。
    pub version: AtomicU64,
    cfg: Mutex<TuningConfig>,
    /// 最近一次建链的采样率（Hz，0 = 还没放过东西）。
    pub last_rate: AtomicU32,
    /// 最近一次建链那条流的声道数（0 = 还不知道）。
    pub last_channels: AtomicU32,
    /// 最近一次刷新的电平快照（播放源每 `METER_FRAME_INTERVAL` 帧写一次）。
    meter: Mutex<tuning_engine::chain::MeterSnapshot>,
}

static SHARED: OnceLock<(PathBuf, Arc<TuningShared>)> = OnceLock::new();

impl TuningShared {
    /// 当前配置的快照（拿锁 → clone → 立刻放开；不要在临界区里做别的事）。
    pub fn snapshot(&self) -> TuningConfig {
        match self.cfg.lock() {
            Ok(guard) => guard.clone(),
            Err(_) => TuningConfig::default(),
        }
    }

    /// 记下「这条流的采样率 / 声道数」（播放源在换链那一刻调）。
    pub fn note_stream(&self, rate_hz: u32, channels: u32) {
        self.last_rate.store(rate_hz, Ordering::Relaxed);
        self.last_channels.store(channels, Ordering::Relaxed);
    }

    /// 记下音频线程刚量到的电平（音频线程这里会短暂拿一次锁，但只在每 N 帧一次）。
    pub fn update_meter(&self, snap: tuning_engine::chain::MeterSnapshot) {
        if let Ok(mut guard) = self.meter.lock() {
            *guard = snap;
        }
    }

    /// 当前电平快照（还没放过东西时是全零）。
    pub fn meter_snapshot(&self) -> tuning_engine::chain::MeterSnapshot {
        match self.meter.lock() {
            Ok(guard) => *guard,
            Err(_) => tuning_engine::chain::MeterSnapshot::default(),
        }
    }
}

/// 裁掉**超出这条流的声道数**的通道段与声道复制（v1 `TuningConfig::for_channels`）。
///
/// 越界的段在运行期会被 `ChainRuntime::new` 报错 ⇒ 整条链（含全局 EQ）一起作废，
/// 听起来是「调音突然全没了」。这里按当前流裁一刀，配置本身不动。
pub fn for_channels(cfg: &TuningConfig, channels: usize) -> TuningConfig {
    let bad_cond: Vec<usize> = cfg
        .if_else
        .iter()
        .filter(|block| block.channel >= channels)
        .map(|block| block.channel)
        .collect();
    let bad_copy: Vec<(usize, usize)> = cfg
        .channel_copy
        .iter()
        .filter(|copy| copy.from >= channels || copy.to >= channels)
        .map(|copy| (copy.from, copy.to))
        .collect();
    if bad_cond.is_empty() && bad_copy.is_empty() {
        return cfg.clone();
    }
    eprintln!(
        "[lunac-tuning] 通道段 {bad_cond:?} / 声道复制 {bad_copy:?} 超出这条流的 {channels} 声道，本次渲染跳过它们"
    );
    let mut trimmed = cfg.clone();
    trimmed.if_else.retain(|block| block.channel < channels);
    trimmed
        .channel_copy
        .retain(|copy| copy.from < channels && copy.to < channels);
    trimmed
}

/// 播放源取进程内那份调音状态（含版本号 / 最近采样率）。
pub(crate) fn shared_handle(root: &Path) -> Arc<TuningShared> {
    shared(root)
}

/// 取进程内唯一的那份调音状态（首次访问读盘）。`root` 只在第一次生效。
fn shared(root: &Path) -> Arc<TuningShared> {
    SHARED
        .get_or_init(|| {
            let cfg = load_config(root);
            (
                root.to_path_buf(),
                Arc::new(TuningShared {
                    version: AtomicU64::new(1),
                    cfg: Mutex::new(cfg),
                    last_rate: AtomicU32::new(0),
                    last_channels: AtomicU32::new(0),
                    meter: Mutex::new(tuning_engine::chain::MeterSnapshot::default()),
                }),
            )
        })
        .1
        .clone()
}

/// 共享状态初始化时用的根目录（预设 / A-B 槽按它算路径）。
fn shared_root(root: &Path) -> PathBuf {
    let _ = shared(root);
    SHARED.get().map(|(path, _)| path.clone()).unwrap_or_else(|| root.to_path_buf())
}

fn load_config(root: &Path) -> TuningConfig {
    let Some(text) = crate::hot_config_cache::read_cached_string(&config_path(root)) else {
        return default_tuning_config();
    };
    let cfg: TuningConfig = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .unwrap_or_else(|_| default_tuning_config());
    migrate_tuning(cfg)
}

fn save_config(root: &Path, cfg: &TuningConfig) -> Result<(), String> {
    let path = config_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建 config 目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    crate::hot_config_cache::write_cached_string(&path, &text)
        .map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

fn current(root: &Path) -> Result<TuningConfig, String> {
    let shared = shared(root);
    let cfg = shared.cfg.lock().map_err(|e| e.to_string())?.clone();
    Ok(cfg)
}

/// 「先校验、再落盘、最后改内存与版本号」的唯一落点（v1 `apply_tuning_config`）。
fn apply(root: &Path, cfg: TuningConfig) -> Result<serde_json::Value, String> {
    save_config(root, &cfg)?;
    let shared = shared(root);
    {
        let mut guard = shared.cfg.lock().map_err(|e| e.to_string())?;
        *guard = cfg;
    }
    shared.version.fetch_add(1, Ordering::SeqCst);
    Ok(dto(root))
}

// ── 预设表 / 迁移 / 引擎 JSON ────────────────────────────────────────

fn preset_json(key: &str) -> Option<&'static str> {
    TUNING_PRESETS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, json)| *json)
}

/// 把内置预设展开成可编辑的段。
fn filters_from_preset(key: &str) -> Option<(f64, Vec<TuningFilter>)> {
    let json = preset_json(key)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let preamp_db = value.get("preamp_db").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let mut out = Vec::new();
    for filter in value
        .get("filters")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default()
    {
        out.push(TuningFilter {
            kind: filter.get("kind")?.as_str()?.to_string(),
            freq_hz: filter.get("freq_hz")?.as_f64()?,
            gain_db: filter.get("gain_db").and_then(|x| x.as_f64()),
            q: filter.get("q").and_then(|x| x.as_f64()),
            on: true,
        });
    }
    Some((preamp_db, out))
}

/// 全新安装的配置：`enabled=false` + 默认预设**展开好**的链。
fn default_tuning_config() -> TuningConfig {
    let (preamp_db, filters) = filters_from_preset(DEFAULT_PRESET).unwrap_or((0.0, Vec::new()));
    TuningConfig::parametric(false, DEFAULT_PRESET.to_string(), preamp_db, filters)
}

/// 老配置（只有 `{enabled, preset}`）升级迁移：把预设展开成段。
///
/// 不迁移的话，升级后用户一直在用的那条链会**静默消失**（界面亮着 preset、实际直通）。
///
/// CMD-058：只有「真的什么都没设」的老配置才展开预设。此前的判据只看
/// `filters.is_empty()`，于是用户存下的 `{bass_db: 4.5, delay_ms: 15}`（参数段删光、
/// 只剩五项效果器）会被整份替换成 `default_tuning_config()`，重开就是「设置回默认」。
fn migrate_tuning(mut cfg: TuningConfig) -> TuningConfig {
    // 手改过的 `"OFF"` / `"Off"` 统一成引擎认识的那个名字（读盘后第一件事，省得后面到处比）。
    if is_crossfeed_off(&cfg.crossfeed_mode) {
        cfg.crossfeed_mode = CROSSFEED_OFF.to_string();
    }
    if !cfg.filters.is_empty() {
        return cfg;
    }
    // 还有任何别的设置 ⇒ 这份配置是用户手改的（不是老版 `{enabled, preset}`），原样返回。
    let untouched = cfg.preamp_db == 0.0
        && cfg.bass_db == 0.0
        && cfg.treble_db == 0.0
        && cfg.graphic_eq.is_empty()
        && cfg.delay_ms == 0.0
        && cfg.channel_copy.is_empty()
        && cfg.convolution.is_none()
        && cfg.if_else.is_empty()
        // Phase 2：只调了立体声参数（没有任何滤波器）的配置同样不能被预设展开盖掉。
        && cfg.balance == 0.0
        && cfg.left_damping_db == 0.0
        && cfg.right_damping_db == 0.0
        && cfg.left_delay_us == 0.0
        && cfg.right_delay_us == 0.0
        && is_crossfeed_off(&cfg.crossfeed_mode)
        && cfg.crossfeed_strength == DEFAULT_CROSSFEED_STRENGTH
        && cfg.stereo_width == 1.0
        && !cfg.auto_preamp
        // 新增 4 枚效果器 / 虚拟扬声器阵列同样算「用户手改过的设置」。
        && cfg.limiter == LimiterConfig::default()
        && cfg.loudness == LoudnessConfig::default()
        && cfg.tube_warmth == TubeWarmthConfig::default()
        && cfg.sub_bass == SubBassConfig::default()
        && cfg.virtual_speakers.is_empty();
    if !untouched {
        return cfg;
    }
    match filters_from_preset(&cfg.preset) {
        Some((preamp_db, filters)) if !filters.is_empty() => {
            cfg.preamp_db = preamp_db;
            cfg.filters = filters;
            cfg
        }
        // CMD-060 Item 8：回落也返回 `cfg`（不是 `default_tuning_config()`）。
        // 摊开成默认值会把 `{enabled: true, preset: "flat", filters: []}` 的
        // `enabled: true` 一起抹成默认的 `false` —— 用户重开就被静默关掉。
        // 走到这里说明没有可展开的预设段，那就**原样保留**用户存下的字段。
        _ => cfg,
    }
}

/// 把面板那层滤波器编成引擎认识的那份 JSON（只发 `on` 的段、不替引擎补字段）。
fn engine_filters(filters: &[TuningFilter]) -> Vec<serde_json::Value> {
    filters
        .iter()
        .filter(|f| f.on)
        .map(|f| {
            let mut out = serde_json::Map::new();
            out.insert("kind".into(), serde_json::json!(f.kind));
            out.insert("freq_hz".into(), serde_json::json!(f.freq_hz));
            if let Some(gain) = f.gain_db {
                out.insert("gain_db".into(), serde_json::json!(gain));
            }
            if let Some(q) = f.q {
                out.insert("q".into(), serde_json::json!(q));
            }
            serde_json::Value::Object(out)
        })
        .collect()
}

/// 当前链 → 引擎 JSON（低音 / 高音追加成两条 shelf；相对 IR 路径按根目录展开）。
fn effective_json(root: &Path, cfg: &TuningConfig) -> String {
    let mut filters = engine_filters(&cfg.filters);
    if cfg.bass_db != 0.0 {
        filters.push(serde_json::json!({
            "kind": "low_shelf", "freq_hz": BASS_SHELF_HZ, "gain_db": cfg.bass_db,
        }));
    }
    if cfg.treble_db != 0.0 {
        filters.push(serde_json::json!({
            "kind": "high_shelf", "freq_hz": TREBLE_SHELF_HZ, "gain_db": cfg.treble_db,
        }));
    }
    let mut out = serde_json::Map::new();
    out.insert("preamp_db".into(), serde_json::json!(cfg.preamp_db));
    out.insert("filters".into(), serde_json::Value::Array(filters));
    if !cfg.graphic_eq.is_empty() {
        out.insert(
            "graphic_eq".into(),
            serde_json::Value::Array(cfg.graphic_eq.clone()),
        );
    }
    if cfg.delay_ms != 0.0 {
        out.insert("delay_ms".into(), serde_json::json!(cfg.delay_ms));
    }
    if !cfg.channel_copy.is_empty() {
        out.insert(
            "channel_copy".into(),
            serde_json::json!(cfg.channel_copy),
        );
    }
    if let Some(ir) = &cfg.convolution {
        let path = PathBuf::from(ir);
        let full = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        out.insert(
            "convolution".into(),
            serde_json::json!(full.to_string_lossy()),
        );
    }
    // Phase 2：这 9 个字段**总是**随链一起下发（中性值也发）—— 引擎那边全是
    // `serde(default)`。只发非中性值的话，「把 balance 从 -0.3 拨回 0」就下发不了，
    // 链会一直停在旧值上。
    out.insert("balance".into(), serde_json::json!(cfg.balance));
    out.insert("left_damping_db".into(), serde_json::json!(cfg.left_damping_db));
    out.insert("right_damping_db".into(), serde_json::json!(cfg.right_damping_db));
    out.insert("left_delay_us".into(), serde_json::json!(cfg.left_delay_us));
    out.insert("right_delay_us".into(), serde_json::json!(cfg.right_delay_us));
    out.insert(
        "crossfeed_mode".into(),
        serde_json::json!(cfg.crossfeed_mode.trim().to_ascii_lowercase()),
    );
    out.insert(
        "crossfeed_strength".into(),
        serde_json::json!(cfg.crossfeed_strength),
    );
    out.insert("stereo_width".into(), serde_json::json!(cfg.stereo_width));
    out.insert("auto_preamp".into(), serde_json::json!(cfg.auto_preamp));
    // 新增 4 枚效果器：结构与引擎 `RawConfig` 同形（snake_case，缺字段由 serde default 补）。
    out.insert(
        "limiter".into(),
        serde_json::to_value(&cfg.limiter).unwrap_or(serde_json::Value::Null),
    );
    out.insert(
        "loudness".into(),
        serde_json::to_value(&cfg.loudness).unwrap_or(serde_json::Value::Null),
    );
    out.insert(
        "tube_warmth".into(),
        serde_json::to_value(&cfg.tube_warmth).unwrap_or(serde_json::Value::Null),
    );
    out.insert(
        "sub_bass".into(),
        serde_json::to_value(&cfg.sub_bass).unwrap_or(serde_json::Value::Null),
    );
    if !cfg.virtual_speakers.is_empty() {
        out.insert(
            "virtual_speakers".into(),
            serde_json::to_value(&cfg.virtual_speakers).unwrap_or(serde_json::Value::Null),
        );
    }
    let cond: Vec<serde_json::Value> = cfg
        .if_else
        .iter()
        .filter_map(|block| {
            let then = engine_filters(&block.then);
            let els = engine_filters(&block.else_filters);
            if then.is_empty() && els.is_empty() {
                return None;
            }
            let mut item = serde_json::Map::new();
            item.insert("channel".into(), serde_json::json!(block.channel));
            item.insert("then".into(), serde_json::Value::Array(then));
            if !els.is_empty() {
                item.insert("else".into(), serde_json::Value::Array(els));
            }
            Some(serde_json::Value::Object(item))
        })
        .collect();
    if !cond.is_empty() {
        out.insert("if_else".into(), serde_json::Value::Array(cond));
    }
    serde_json::Value::Object(out).to_string()
}

/// 编译当前配置（**校验的唯一入口**）。
pub fn build_chain(root: &Path, cfg: &TuningConfig, sample_rate: f64) -> Result<Chain, String> {
    let json = effective_json(root, cfg);
    let parsed = ChainConfig::from_json(&json, sample_rate)?;
    Chain::build(&parsed, sample_rate)
}

// ── DTO ───────────────────────────────────────────────────────────────

/// 在**给定频点**上算当前链的合成响应（dB）。
///
/// 实时测量（`tuning_probe.rs`）用它把「实测」与「解析式」画在同一条频点上 ——
/// 两边各算一套频点会看不出该对齐哪儿。建不起链时给平线（与 `response_of` 同口径）。
pub fn reference_db(root: &Path, freqs: &[f64], rate: f64) -> Vec<f64> {
    let cfg = match shared(root).cfg.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => TuningConfig::default(),
    };
    match build_chain(root, &cfg, rate) {
        Ok(chain) => freqs.iter().map(|f| chain.response_db(*f, rate)).collect(),
        Err(_) => vec![0.0; freqs.len()],
    }
}

fn log_spaced_freqs(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    let (l0, l1) = (lo.ln(), hi.ln());
    (0..n)
        .map(|i| (l0 + (l1 - l0) * i as f64 / (n - 1) as f64).exp())
        .collect()
}

/// 一条链的频响（20Hz–20kHz，240 点）。
fn response_of(root: &Path, cfg: &TuningConfig, rate: f64) -> (Vec<f64>, Vec<f64>, Vec<Vec<f64>>) {
    let freqs = log_spaced_freqs(20.0, 20_000.0, RESPONSE_POINTS);
    match build_chain(root, cfg, rate) {
        Ok(chain) => {
            let db = freqs.iter().map(|f| chain.response_db(*f, rate)).collect();
            let cond_db = cfg
                .if_else
                .iter()
                .map(|block| {
                    freqs
                        .iter()
                        .map(|f| chain.response_db_for_channel(*f, rate, block.channel))
                        .collect()
                })
                .collect();
            (freqs, db, cond_db)
        }
        // 建不起链 ⇒ 画一条平线（`set` 那条路已经如实报过错）
        Err(_) => (freqs.clone(), vec![0.0; freqs.len()], Vec::new()),
    }
}

/// 面板可见的调音状态（字段名用 camelCase，与 v2 其它 DTO 一致）。
fn dto(root: &Path) -> serde_json::Value {
    let shared = shared(root);
    let cfg = match shared.cfg.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => TuningConfig::default(),
    };
    let rate = {
        let r = shared.last_rate.load(Ordering::Relaxed);
        if r == 0 {
            48_000.0
        } else {
            r as f64
        }
    };
    let (freqs, db, cond_db) = response_of(root, &cfg, rate);
    let kinds: Vec<serde_json::Value> = tuning_engine::biquad::Kind::ALL
        .iter()
        .map(|kind| {
            serde_json::json!({
                "name": kind.name(),
                "gain": kind.uses_gain(),
                "order": kind.order(),
            })
        })
        .collect();
    serde_json::json!({
        "enabled": cfg.enabled,
        "preset": cfg.preset,
        "presets": TUNING_PRESETS.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        "userPresets": list_user_presets(&presets_dir(root)).into_iter().map(|p| p.name).collect::<Vec<_>>(),
        "kinds": kinds,
        "preampDb": cfg.preamp_db,
        "bassDb": cfg.bass_db,
        "trebleDb": cfg.treble_db,
        "filters": cfg.filters,
        "graphicEq": cfg.graphic_eq,
        "delayMs": cfg.delay_ms,
        "channelCopy": cfg.channel_copy,
        "convolution": cfg.convolution,
        "ifElse": cfg.if_else,
        "balance": cfg.balance,
        "leftDampingDb": cfg.left_damping_db,
        "rightDampingDb": cfg.right_damping_db,
        "leftDelayUs": cfg.left_delay_us,
        "rightDelayUs": cfg.right_delay_us,
        "crossfeedMode": cfg.crossfeed_mode,
        "crossfeedStrength": cfg.crossfeed_strength,
        "stereoWidth": cfg.stereo_width,
        "autoPreamp": cfg.auto_preamp,
        "limiter": {
            "enabled": cfg.limiter.enabled,
            "ceilingDb": cfg.limiter.ceiling_db,
            "thresholdDb": cfg.limiter.threshold_db,
            "ratio": cfg.limiter.ratio,
        },
        "loudness": {
            "enabled": cfg.loudness.enabled,
            "amount": cfg.loudness.amount,
        },
        "tubeWarmth": {
            "enabled": cfg.tube_warmth.enabled,
            "drive": cfg.tube_warmth.drive,
        },
        "subBass": {
            "enabled": cfg.sub_bass.enabled,
            "amount": cfg.sub_bass.amount,
            "cutoffHz": cfg.sub_bass.cutoff_hz,
        },
        "virtualSpeakers": cfg
            .virtual_speakers
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "name": s.name,
                    "role": s.role,
                    "azimuth": s.azimuth,
                    "elevation": s.elevation,
                    "distance": s.distance,
                    "feed": s.feed,
                    "gainDb": s.gain_db,
                    "delayMs": s.delay_ms,
                    "mute": s.mute,
                    "solo": s.solo,
                })
            })
            .collect::<Vec<_>>(),
        "channels": shared.last_channels.load(Ordering::Relaxed) as usize,
        "condDb": cond_db,
        "response": { "sampleRate": rate, "freqs": freqs, "db": db },
    })
}

// ── 用户预设的读写 ────────────────────────────────────────────────────

fn preset_file_name(name: &str) -> Option<String> {
    let mut cleaned = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ' ' | '.' | '(' | ')') {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(format!("{PRESET_FILE_PREFIX}{cleaned}.json"))
    }
}

fn read_preset_file(path: &Path) -> Result<TuningPreset, String> {
    let text = crate::hot_config_cache::read_cached_string(path).ok_or_else(|| "读不了".to_string())?;
    let mut preset: TuningPreset = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("不是合法的预设 JSON：{e}"))?;
    if preset.name.trim().is_empty() {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        preset.name = stem
            .strip_prefix(PRESET_FILE_PREFIX)
            .unwrap_or(stem)
            .to_string();
    }
    if preset.name.trim().is_empty() {
        return Err("预设没有名字".to_string());
    }
    Ok(preset)
}

fn list_user_presets(dir: &Path) -> Vec<TuningPreset> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        match read_preset_file(&path) {
            Ok(preset) => out.push(preset),
            Err(e) => eprintln!("[lunac-tuning] 预设 {} 读不了，已跳过（{e}）", path.display()),
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn find_user_preset_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(preset) = read_preset_file(&path) {
            if preset.name == name {
                return Some(path);
            }
        }
    }
    None
}

fn find_user_preset(dir: &Path, name: &str) -> Option<TuningPreset> {
    find_user_preset_path(dir, name).and_then(|path| read_preset_file(&path).ok())
}

fn save_user_preset(dir: &Path, preset: &TuningPreset, overwrite: bool) -> Result<(), String> {
    if !overwrite && find_user_preset_path(dir, &preset.name).is_some() {
        return Err(format!(
            "ERR_PRESET_EXISTS：已经有一个叫「{}」的预设",
            preset.name
        ));
    }
    // `on` 缺省就是 `true`，平铺写出去只是给文件加噪声（读回来一模一样）。
    let mut preset = preset.clone();
    for filter in preset.filters.iter_mut() {
        if filter.on {
            filter.on = yes();
        }
    }
    let file = preset_file_name(&preset.name)
        .ok_or_else(|| format!("预设名「{}」里没有可用字符", preset.name))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("建预设目录失败：{e}"))?;
    let text = serde_json::to_string_pretty(&preset).map_err(|e| e.to_string())?;
    let path = dir.join(file);
    crate::hot_config_cache::write_cached_string(&path, &text)
        .map_err(|e| format!("写预设失败：{e}"))
}

fn delete_user_preset(dir: &Path, name: &str) -> Result<(), String> {
    let path = find_user_preset_path(dir, name).ok_or_else(|| format!("没有叫「{name}」的预设"))?;
    std::fs::remove_file(&path).map_err(|e| format!("删预设失败：{e}"))?;
    crate::hot_config_cache::invalidate_cached_path(&path);
    Ok(())
}

fn rename_user_preset(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    let old = find_user_preset_path(dir, from).ok_or_else(|| format!("没有叫「{from}」的预设"))?;
    if find_user_preset_path(dir, to).is_some() {
        return Err(format!("ERR_PRESET_EXISTS：已经有一个叫「{to}」的预设"));
    }
    let mut preset = read_preset_file(&old)?;
    preset.name = to.to_string();
    save_user_preset(dir, &preset, true)?;
    if let Some(new_path) = find_user_preset_path(dir, to) {
        if new_path != old {
            let _ = std::fs::remove_file(&old);
            crate::hot_config_cache::invalidate_cached_path(&old);
        }
    }
    Ok(())
}

/// 内置优先，其次用户预设。
fn resolve_preset(root: &Path, name: &str) -> Option<TuningPreset> {
    if let Some((preamp_db, filters)) = filters_from_preset(name) {
        return Some(TuningPreset {
            name: name.to_string(),
            preamp_db,
            filters,
            ..Default::default()
        });
    }
    find_user_preset(&presets_dir(root), name)
}

fn ab_state(root: &Path) -> serde_json::Value {
    serde_json::json!({
        "a": ab_slot_path(root, "a").map(|p| p.is_file()).unwrap_or(false),
        "b": ab_slot_path(root, "b").map(|p| p.is_file()).unwrap_or(false),
    })
}

// ── 对 Dart 的入口（JSON in/out，`{ok, error, data}`）─────────────────

fn ok(data: serde_json::Value) -> String {
    serde_json::json!({ "ok": true, "error": "", "data": data }).to_string()
}

fn fail(error: impl Into<String>) -> String {
    serde_json::json!({ "ok": false, "error": error.into(), "data": null }).to_string()
}

/// 读调音状态（含频响曲线）。
pub fn get_json(root: &Path) -> String {
    ok(dto(root))
}

/// 让**任意音频线程**（全局回环桥 / 播放源）把刚量到的电平写进共享状态。
///
/// 面板的 `meter_json` 只读这份快照；写方不推送、不等待，与播放源同一口径。
pub fn publish_meter(root: &Path, snapshot: tuning_engine::chain::MeterSnapshot) {
    shared(root).update_meter(snapshot);
}

/// 读实时电平表（Peak / RMS，线性与 dB 两种口径 + 削波计数 + 自动预增益的当前衰减）。
///
/// **没有音频线程在跑时是全零**：这份快照由播放源每 `METER_FRAME_INTERVAL` 帧写一次，
/// 面板据此判断「是真 0 还是还没开始放」。
pub fn meter_json(root: &Path) -> String {
    let meter = shared(root).meter_snapshot();
    ok(serde_json::json!({
        "peakL": meter.peak_l,
        "peakR": meter.peak_r,
        "rmsL": meter.rms_l,
        "rmsR": meter.rms_r,
        "peakDbL": meter.peak_db_l,
        "peakDbR": meter.peak_db_r,
        "rmsDbL": meter.rms_db_l,
        "rmsDbR": meter.rms_db_r,
        "clippedSamples": meter.clipped_samples,
        "autoPreampReductionDb": meter.auto_preamp_reduction_db,
    }))
}

/// 导入 Equalizer APO 的 `.txt`（AutoEQ 的产物格式）：**导入即应用**。
///
/// 只覆盖 EAPO 能表达的那几项（`preamp_db` / `filters` / `delay_ms`），并把
/// `graphic_eq` 清空 —— 解析期已经把 `GraphicEQ:` 展开成普通的 peaking 段，
/// 旧的那份图形 EQ 再留着就会**叠加两遍**。
pub fn eapo_import_json(root: &Path, text: &str) -> String {
    let parsed = match tuning_engine::eapo::parse_eapo_txt(text, EAPO_RATE) {
        Ok(parsed) => parsed,
        Err(e) => return fail(format!("EAPO 文本解析失败：{e}")),
    };
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    cfg.preset = CUSTOM_PRESET.to_string();
    cfg.preamp_db = parsed.preamp_db;
    cfg.filters = parsed
        .filters
        .iter()
        .map(|filter| TuningFilter {
            kind: filter.kind.name().to_string(),
            freq_hz: filter.freq_hz,
            gain_db: if filter.kind.uses_gain() {
                Some(filter.gain_db)
            } else {
                None
            },
            q: if filter.kind.order() == 2 {
                Some(filter.q)
            } else {
                None
            },
            on: true,
        })
        .collect();
    cfg.graphic_eq = Vec::new();
    cfg.delay_ms = parsed.delay_ms;
    // 校验走唯一入口（EAPO 那边已经校验过一遍，这里再兜一次落盘前的那道闸）。
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 把当前链导出成 Equalizer APO `.txt`。
///
/// 走的是「配置 → 引擎 JSON → `ChainConfig`」这条与播放**完全相同**的路，
/// 所以导出的就是用户正在听的那条链（`bass_db` / `treble_db` 已展开成 shelf）。
pub fn eapo_export_json(root: &Path) -> String {
    let cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    let parsed = match ChainConfig::from_json(&effective_json(root, &cfg), EAPO_RATE) {
        Ok(parsed) => parsed,
        Err(e) => return fail(e),
    };
    ok(serde_json::json!({
        "text": tuning_engine::eapo::format_eapo_txt(&parsed),
    }))
}

/// 只改总开关（不重置链）。
pub fn set_enabled_json(root: &Path, enabled: bool) -> String {
    match current(root) {
        Ok(mut cfg) => {
            cfg.enabled = enabled;
            match apply(root, cfg) {
                Ok(data) => ok(data),
                Err(e) => fail(e),
            }
        }
        Err(e) => fail(e),
    }
}

/// 整条链重置成某条预设（内置 / 用户预设都认），并设置 `enabled`（v1 `player_tuning_set`）。
pub fn set_preset_json(root: &Path, enabled: bool, preset: &str) -> String {
    let Some(found) = resolve_preset(root, preset) else {
        return fail(format!("ERR_BAD_PRESET：没有这个预设（{preset}）"));
    };
    let cfg = TuningConfig::from_preset(&found, enabled);
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 把一条预设整条展开进来（`enabled` 不动）。
pub fn apply_preset_json(root: &Path, preset: &str) -> String {
    let Some(found) = resolve_preset(root, preset) else {
        return fail(format!("ERR_BAD_PRESET：没有这个预设（{preset}）"));
    };
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    found.apply_to(&mut cfg);
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 覆盖整条链（`enabled` 不动、`preset` 变 `custom`）。
///
/// 入参是 Dart 侧的 camelCase JSON：`{preampDb, bassDb?, trebleDb?, filters, graphicEq?,
/// delayMs?, channelCopy?, convolution?, ifElse?}`。
pub fn set_chain_json(root: &Path, payload: &str) -> String {
    let value: serde_json::Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(e) => return fail(format!("入参不是合法 JSON：{e}")),
    };
    let from_value = |key: &str| value.get(key).cloned().unwrap_or(serde_json::Value::Null);
    // `filters` 是**唯一**允许省略的段：省略 = 保留当前那段（回退优先用面板的 `bands`）。
    // 行为的唯一变化点在这里 —— 缺字段不再等于「把已有滤波器全清掉」。
    // 缺字段的补丁基线必须是**内存里**那份配置：`config/tuning.json` 可能因为中性值
    // 不落盘（如 `crossfeed_strength = 0.5`）而是旧的一份，拿它当基线会把刚设的值冲掉。
    let prev = shared(root).snapshot();
    let mut filters: Vec<TuningFilter> = match value.get("filters").or_else(|| value.get("bands")) {
        None | Some(serde_json::Value::Null) => prev.filters.clone(),
        Some(serde_json::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                match TuningFilter::from_panel(item) {
                    Some(filter) => out.push(filter),
                    None => return fail(format!("filters 第 {index} 段形状不对：{item}")),
                }
            }
            out
        }
        Some(_) => return fail("filters 形状不对：必须是数组"),
    };
    // 段数裁剪安全上限 32 段（兼容旧 16 段配置）：超出的段丢弃并记日志，
    // 绝不把无限长的滤波器串送进实时内环。
    if filters.len() > MAX_EQ_BANDS {
        eprintln!(
            "[lunac-tuning] filters 收到 {} 段，超过安全上限 {MAX_EQ_BANDS} 段，已裁剪",
            filters.len()
        );
        filters.truncate(MAX_EQ_BANDS);
    }
    let graphic_eq = match from_value("graphicEq") {
        serde_json::Value::Null => Vec::new(),
        other => match serde_json::from_value::<Vec<serde_json::Value>>(other) {
            Ok(items) => items,
            Err(e) => return fail(format!("graphicEq 形状不对：{e}")),
        },
    };
    let channel_copy = match from_value("channelCopy") {
        serde_json::Value::Null => Vec::new(),
        other => match serde_json::from_value::<Vec<TuningCopy>>(other) {
            Ok(items) => items,
            Err(e) => return fail(format!("channelCopy 形状不对：{e}")),
        },
    };
    let if_else = match from_value("ifElse") {
        serde_json::Value::Null => Vec::new(),
        other => match serde_json::from_value::<Vec<TuningCondBlock>>(other) {
            Ok(items) => items,
            Err(e) => return fail(format!("ifElse 形状不对：{e}")),
        },
    };
    let mut cfg = prev;
    cfg.preset = CUSTOM_PRESET.to_string();
    cfg.preamp_db = value.get("preampDb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.bass_db = value.get("bassDb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.treble_db = value.get("trebleDb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.filters = filters;
    cfg.graphic_eq = graphic_eq;
    cfg.delay_ms = value.get("delayMs").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.channel_copy = channel_copy;
    cfg.convolution = value
        .get("convolution")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    cfg.if_else = if_else;
    // Phase 2：camelCase 与 snake_case 都认；两个都没给 ⇒ 保留当前值（局部补丁）。
    if let Err(e) = patch_phase2(&mut cfg, &value) {
        return fail(e);
    }
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 把 payload 里出现的 Phase 2 字段盖到 `cfg` 上（camelCase / snake_case 都认，
/// 都没出现就保持原值）。类型不对直接报错，范围校验留给 `build_chain`。
fn patch_phase2(cfg: &mut TuningConfig, value: &serde_json::Value) -> Result<(), String> {
    let pick = |keys: &[&str]| keys.iter().find_map(|key| value.get(*key));
    if let Some(raw) = pick(&["balance"]) {
        cfg.balance = number_or(raw, cfg.balance, "balance")?;
    }
    if let Some(raw) = pick(&["leftDampingDb", "left_damping_db"]) {
        cfg.left_damping_db = number_or(raw, cfg.left_damping_db, "leftDampingDb")?;
    }
    if let Some(raw) = pick(&["rightDampingDb", "right_damping_db"]) {
        cfg.right_damping_db = number_or(raw, cfg.right_damping_db, "rightDampingDb")?;
    }
    if let Some(raw) = pick(&["leftDelayUs", "left_delay_us"]) {
        cfg.left_delay_us = number_or(raw, cfg.left_delay_us, "leftDelayUs")?;
    }
    if let Some(raw) = pick(&["rightDelayUs", "right_delay_us"]) {
        cfg.right_delay_us = number_or(raw, cfg.right_delay_us, "rightDelayUs")?;
    }
    if let Some(raw) = pick(&["crossfeedMode", "crossfeed_mode"]) {
        let Some(mode) = raw.as_str() else {
            return Err("crossfeedMode 必须是字符串".to_string());
        };
        let mode = mode.trim().to_ascii_lowercase();
        if !CROSSFEED_MODES.contains(&mode.as_str()) {
            return Err(format!(
                "crossfeedMode 只能是 off / jan_meier / chu_moy（收到 {mode}）"
            ));
        }
        cfg.crossfeed_mode = mode;
    }
    if let Some(raw) = pick(&["crossfeedStrength", "crossfeed_strength"]) {
        cfg.crossfeed_strength = number_or(raw, cfg.crossfeed_strength, "crossfeedStrength")?;
    }
    if let Some(raw) = pick(&["stereoWidth", "stereo_width"]) {
        cfg.stereo_width = number_or(raw, cfg.stereo_width, "stereoWidth")?;
    }
    if let Some(raw) = pick(&["autoPreamp", "auto_preamp"]) {
        cfg.auto_preamp = raw
            .as_bool()
            .ok_or_else(|| "autoPreamp 必须是布尔值".to_string())?;
    }
    if let Some(raw) = pick(&["limiter"]) {
        patch_limiter(&mut cfg.limiter, raw)?;
    }
    if let Some(raw) = pick(&["loudness"]) {
        patch_loudness(&mut cfg.loudness, raw)?;
    }
    if let Some(raw) = pick(&["tubeWarmth", "tube_warmth"]) {
        patch_tube_warmth(&mut cfg.tube_warmth, raw)?;
    }
    if let Some(raw) = pick(&["subBass", "sub_bass"]) {
        patch_sub_bass(&mut cfg.sub_bass, raw)?;
    }
    if let Some(raw) = pick(&["virtualSpeakers", "virtual_speakers"]) {
        cfg.virtual_speakers = parse_virtual_speakers(raw)?;
    }
    Ok(())
}

/// 取对象里的某个字段（多个候选键名依次尝试：camelCase / snake_case 都认）。
fn key_of<'a>(value: &'a serde_json::Value, keys: &[&str]) -> Option<&'a serde_json::Value> {
    keys.iter().find_map(|key| value.get(*key))
}

fn patch_limiter(target: &mut LimiterConfig, raw: &serde_json::Value) -> Result<(), String> {
    if !raw.is_object() {
        return Err("limiter 必须是对象".to_string());
    }
    if let Some(v) = key_of(raw, &["enabled"]) {
        target.enabled = v
            .as_bool()
            .ok_or_else(|| "limiter.enabled 必须是布尔值".to_string())?;
    }
    if let Some(v) = key_of(raw, &["ceilingDb", "ceiling_db"]) {
        target.ceiling_db = number_or(v, target.ceiling_db, "limiter.ceilingDb")?;
    }
    if let Some(v) = key_of(raw, &["thresholdDb", "threshold_db"]) {
        target.threshold_db = number_or(v, target.threshold_db, "limiter.thresholdDb")?;
    }
    if let Some(v) = key_of(raw, &["ratio"]) {
        target.ratio = number_or(v, target.ratio, "limiter.ratio")?;
    }
    Ok(())
}

fn patch_loudness(target: &mut LoudnessConfig, raw: &serde_json::Value) -> Result<(), String> {
    if !raw.is_object() {
        return Err("loudness 必须是对象".to_string());
    }
    if let Some(v) = key_of(raw, &["enabled"]) {
        target.enabled = v
            .as_bool()
            .ok_or_else(|| "loudness.enabled 必须是布尔值".to_string())?;
    }
    if let Some(v) = key_of(raw, &["amount"]) {
        target.amount = number_or(v, target.amount, "loudness.amount")?;
    }
    Ok(())
}

fn patch_tube_warmth(
    target: &mut TubeWarmthConfig,
    raw: &serde_json::Value,
) -> Result<(), String> {
    if !raw.is_object() {
        return Err("tubeWarmth 必须是对象".to_string());
    }
    if let Some(v) = key_of(raw, &["enabled"]) {
        target.enabled = v
            .as_bool()
            .ok_or_else(|| "tubeWarmth.enabled 必须是布尔值".to_string())?;
    }
    if let Some(v) = key_of(raw, &["drive"]) {
        target.drive = number_or(v, target.drive, "tubeWarmth.drive")?;
    }
    Ok(())
}

fn patch_sub_bass(target: &mut SubBassConfig, raw: &serde_json::Value) -> Result<(), String> {
    if !raw.is_object() {
        return Err("subBass 必须是对象".to_string());
    }
    if let Some(v) = key_of(raw, &["enabled"]) {
        target.enabled = v
            .as_bool()
            .ok_or_else(|| "subBass.enabled 必须是布尔值".to_string())?;
    }
    if let Some(v) = key_of(raw, &["amount"]) {
        target.amount = number_or(v, target.amount, "subBass.amount")?;
    }
    if let Some(v) = key_of(raw, &["cutoffHz", "cutoff_hz"]) {
        target.cutoff_hz = number_or(v, target.cutoff_hz, "subBass.cutoffHz")?;
    }
    Ok(())
}

fn parse_virtual_speakers(raw: &serde_json::Value) -> Result<Vec<VirtualSpeaker>, String> {
    let Some(items) = raw.as_array() else {
        return Err("virtualSpeakers 必须是数组".to_string());
    };
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("virtualSpeakers 第 {i} 项必须是对象"));
        };
        // 前端可能用 camelCase（gainDb / delayMs）：补一份 snake_case 别名再交给 serde。
        let mut map = obj.clone();
        for (camel, snake) in [("gainDb", "gain_db"), ("delayMs", "delay_ms")] {
            if !map.contains_key(snake) {
                if let Some(v) = obj.get(camel).cloned() {
                    map.insert(snake.to_string(), v);
                }
            }
        }
        let speaker: VirtualSpeaker = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| format!("virtualSpeakers 第 {i} 项形状不对：{e}"))?;
        out.push(speaker);
    }
    Ok(out)
}

/// 把当前链存成用户预设。
pub fn preset_save_json(root: &Path, name: &str, overwrite: bool) -> String {
    let name = name.trim();
    if name.is_empty() {
        return fail("预设名不能为空");
    }
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    if let Err(e) = save_user_preset(
        &presets_dir(&shared_root(root)),
        &TuningPreset::snapshot(&cfg, name),
        overwrite,
    ) {
        return fail(e);
    }
    cfg.preset = name.to_string();
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

pub fn preset_delete_json(root: &Path, name: &str) -> String {
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = delete_user_preset(&presets_dir(&shared_root(root)), name) {
        return fail(e);
    }
    if cfg.preset == name {
        cfg.preset = CUSTOM_PRESET.to_string();
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

pub fn preset_rename_json(root: &Path, from: &str, to: &str) -> String {
    let to = to.trim();
    if to.is_empty() {
        return fail("预设名不能为空");
    }
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = rename_user_preset(&presets_dir(&shared_root(root)), from, to) {
        return fail(e);
    }
    if cfg.preset == from {
        cfg.preset = to.to_string();
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 导入预设文件（**导入即应用**；同名覆盖）。
pub fn preset_import_json(root: &Path, path: &str) -> String {
    let preset = match read_preset_file(Path::new(path)) {
        Ok(preset) => preset,
        Err(e) => return fail(format!("导入失败：{e}")),
    };
    let cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    let candidate = TuningConfig::from_preset(&preset, cfg.enabled);
    if let Err(e) = build_chain(root, &candidate, VALIDATE_RATE) {
        return fail(e);
    }
    if let Err(e) = save_user_preset(&presets_dir(&shared_root(root)), &preset, true) {
        return fail(e);
    }
    match apply(root, candidate) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 导出当前链到预设文件。
pub fn preset_export_json(root: &Path, path: &str) -> String {
    let cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    let name = if cfg.preset.is_empty() {
        CUSTOM_PRESET.to_string()
    } else {
        cfg.preset.clone()
    };
    let text = match serde_json::to_string_pretty(&TuningPreset::snapshot(&cfg, &name)) {
        Ok(text) => text,
        Err(e) => return fail(e.to_string()),
    };
    match crate::hot_config_cache::write_cached_string(Path::new(path), &text) {
        Ok(()) => ok(serde_json::json!({})),
        Err(e) => fail(format!("导出失败：{e}")),
    }
}

/// A / B 两槽各自有没有快照。
pub fn ab_state_json(root: &Path) -> String {
    ok(ab_state(&shared_root(root)))
}

/// 把当前链快照进 A / B 槽。
pub fn ab_save_json(root: &Path, slot: &str) -> String {
    let root = shared_root(root);
    let Some(path) = ab_slot_path(&root, slot) else {
        return fail(format!("ERR_BAD_SLOT：槽只能是 a / b（收到 {slot}）"));
    };
    let cfg = match current(&root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = build_chain(&root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            return fail(format!("建 tuning 目录失败：{e}"));
        }
    }
    let text = match serde_json::to_string_pretty(&cfg) {
        Ok(text) => text,
        Err(e) => return fail(e.to_string()),
    };
    if let Err(e) = crate::hot_config_cache::write_cached_string(&path, &text) {
        return fail(format!("写 {} 失败：{e}", path.display()));
    }
    ok(ab_state(&root))
}

/// 应用 A / B 槽的快照（经唯一写点 `apply`）。
pub fn ab_apply_json(root: &Path, slot: &str) -> String {
    let root = shared_root(root);
    let Some(path) = ab_slot_path(&root, slot) else {
        return fail(format!("ERR_BAD_SLOT：槽只能是 a / b（收到 {slot}）"));
    };
    let name = slot.trim().to_ascii_uppercase();
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return fail(format!("ERR_EMPTY_SLOT：{name} 槽还没有快照"));
    };
    let parsed: TuningConfig = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(cfg) => cfg,
        Err(e) => return fail(format!("ERR_BAD_SLOT_FILE：{name} 槽的快照读不出来（{e}）")),
    };
    let cfg = migrate_tuning(parsed);
    if let Err(e) = build_chain(&root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(&root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

// ── 文件对话框（导入 / 导出预设、挑卷积 IR）──────────────────────────
//
// v1 借 Tauri 的 dialog 插件；v2 是纯 C ABI，没有那层 ⇒ 直接调 Win32 的
// `GetOpenFileNameW` / `GetSaveFileNameW`（与 `music.rs::pick_playlist_file` /
// `convert.rs::pick_inputs` 同一条路，不引第三方对话框 crate）。
//
// 三条纪律：
//   ① 取消**不是错误**：返回 `canceled: true`，界面据此什么都不做；
//   ② 只选、不读、不校验 —— 校验一律交给 `preset_import_json` / `set_chain_json`
//      （面板不解析文件，避免把引擎那套判断再写一遍）；
//   ③ 非 Windows 平台返回 `canceled: false` + 一句原因（`flutter` 目前只有 Windows 端）。

#[cfg(windows)]
#[allow(unsafe_code)]
fn pick_open_path(filter: &str, title: &str) -> Option<String> {
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };
        let filter: Vec<u16> = filter.encode_utf16().collect();
        let title: Vec<u16> = title.encode_utf16().collect();
        let mut buffer = vec![0u16; 4096];
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            lpstrTitle: PCWSTR(title.as_ptr()),
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn pick_save_path(file_name: &str, ext: &str, title: &str) -> Option<String> {
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::UI::Controls::Dialogs::{
            GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };
        let mut buffer = vec![0u16; 4096];
        for (slot, unit) in buffer.iter_mut().zip(file_name.encode_utf16()) {
            *slot = unit;
        }
        let title: Vec<u16> = title.encode_utf16().collect();
        let ext: Vec<u16> = ext.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFile: PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            lpstrTitle: PCWSTR(title.as_ptr()),
            lpstrDefExt: PCWSTR(ext.as_ptr()),
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if !GetSaveFileNameW(&mut ofn).as_bool() {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn picked(picked: Option<String>) -> String {
    match picked {
        Some(path) => serde_json::json!({
            "ok": true, "canceled": false, "path": path, "error": "",
        })
        .to_string(),
        None => serde_json::json!({
            "ok": false, "canceled": true, "path": "", "error": "",
        })
        .to_string(),
    }
}

/// 选一个预设文件（导入用）。返回 `{ok,canceled,path,error}`。
pub fn pick_preset_json() -> String {
    #[cfg(windows)]
    {
        picked(pick_open_path(
            "调音预设 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0",
            "导入调音预设",
        ))
    }
    #[cfg(not(windows))]
    {
        fail("ERR_NO_DIALOG：这个平台没有系统文件对话框")
    }
}

/// 选导出的落盘位置（另存为）。返回 `{ok,canceled,path,error}`。
pub fn pick_export_json() -> String {
    #[cfg(windows)]
    {
        picked(pick_save_path("tuning-preset.json", "json", "导出调音预设"))
    }
    #[cfg(not(windows))]
    {
        fail("ERR_NO_DIALOG：这个平台没有系统文件对话框")
    }
}

/// 选一个卷积用的脉冲响应（WAV）。返回 `{ok,canceled,path,error}`。
///
/// 面板**不解析 WAV 头**：单声道 / 采样率一致这两条要拿到流的采样率才判得了，
/// 一并在提交那一次由引擎回错（见 docs/archive/ai-spec.md §4.6 的 P5-4 第 4 条）。
pub fn pick_ir_json() -> String {
    #[cfg(windows)]
    {
        picked(pick_open_path(
            "脉冲响应 (*.wav)\0*.wav\0所有文件 (*.*)\0*.*\0\0",
            "选择脉冲响应",
        ))
    }
    #[cfg(not(windows))]
    {
        fail("ERR_NO_DIALOG：这个平台没有系统文件对话框")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-tuning-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_config_is_flat_and_disabled() {
        let cfg = default_tuning_config();
        assert!(!cfg.enabled, "DSP 默认必须关（opt-in）");
        assert_eq!(cfg.preset, "flat");
        assert_eq!(cfg.preamp_db, 0.0);
        assert!(cfg.filters.is_empty(), "flat 展开就是空链");
    }

    #[test]
    fn legacy_config_is_migrated_to_expanded_filters() {
        // 老配置只有 {enabled, preset}：升级后必须把 bass 那档展开出来
        let legacy: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "bass" }"#).unwrap();
        let cfg = migrate_tuning(legacy);
        assert_eq!(cfg.filters.len(), 2);
        assert_eq!(cfg.preamp_db, -6.0);
        assert_eq!(cfg.filters[0].kind, "low_shelf");
        // 认不出的 preset ⇒ 没有可展开的段，配置原样留着（CMD-060 Item 8：
        // 旧实现回落 `default_tuning_config()`，连 `enabled: true` 都会被抹掉）。
        let broken: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "nope" }"#).unwrap();
        let migrated = migrate_tuning(broken);
        assert_eq!(migrated.preset, "nope", "preset 字符串不该被改写");
        assert!(migrated.enabled, "回落也不能关掉 DSP");
        assert!(migrated.filters.is_empty(), "认不出的预设展不开，保持空链");
    }

    #[test]
    fn empty_filters_do_not_wipe_the_rest_of_the_config() {
        // CMD-058：参数段被删光、只剩五项效果器的配置必须原样存活。
        // 旧实现在这里回落 `default_tuning_config()`，用户看到的就是「设置回默认」。
        let root = temp_root("keep-effects");
        let cfg = TuningConfig {
            enabled: true,
            preset: "custom".into(),
            preamp_db: -2.0,
            bass_db: 4.5,
            treble_db: 2.0,
            filters: Vec::new(),
            graphic_eq: Vec::new(),
            delay_ms: 15.0,
            channel_copy: Vec::new(),
            convolution: None,
            if_else: vec![TuningCondBlock {
                channel: 0,
                then: vec![TuningFilter {
                    kind: "peaking".into(),
                    freq_hz: 220.0,
                    gain_db: Some(-3.0),
                    q: Some(1.2),
                    on: true,
                }],
                else_filters: Vec::new(),
            }],
            ..TuningConfig::default()
        };
        save_config(&root, &cfg).unwrap();
        let loaded = load_config(&root);
        assert!(loaded.enabled, "enabled 必须保住");
        assert_eq!(loaded.preset, "custom");
        assert_eq!(loaded.preamp_db, -2.0);
        assert_eq!(loaded.bass_db, 4.5);
        assert_eq!(loaded.treble_db, 2.0);
        assert_eq!(loaded.delay_ms, 15.0);
        assert!(loaded.filters.is_empty(), "空 filters 不能被预设悄悄填满");
        assert_eq!(loaded.if_else.len(), 1, "if_else 必须保住");
        assert_eq!(loaded.if_else[0].then.len(), 1);
        assert_eq!(loaded.if_else[0].then[0].freq_hz, 220.0);
        // 直接过一遍迁移（不落盘）也要保住
        let migrated = migrate_tuning(serde_json::from_str::<TuningConfig>(
            r#"{ "enabled": true, "preset": "custom", "preamp_db": -2.0,
                 "bass_db": 4.5, "treble_db": 2.0, "filters": [], "delay_ms": 15.0 }"#,
        )
        .unwrap());
        assert_eq!(migrated.preamp_db, -2.0);
        assert_eq!(migrated.bass_db, 4.5);
        assert_eq!(migrated.treble_db, 2.0);
        assert_eq!(migrated.delay_ms, 15.0);
        assert!(migrated.filters.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-060 Item 8：`migrate_tuning` 的回落分支必须返回**原配置**。
    ///
    /// `{enabled: true, preset: "flat"}` 没有可展开的预设段（`filters_from_preset("flat")`
    /// 给的是空链），旧实现直接 `default_tuning_config()` —— 连 `enabled: true` 一起
    /// 抹成 `false`，用户重开就被静默关掉。
    #[test]
    fn migrate_fallback_keeps_the_config_instead_of_resetting_it() {
        // flat 预设：展开是空链 ⇒ 走回落分支。
        let cfg: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "flat" }"#).unwrap();
        let migrated = migrate_tuning(cfg);
        assert!(migrated.enabled, "回落不能把 enabled 抹成 false");
        assert_eq!(migrated.preset, "flat");
        assert!(migrated.filters.is_empty());

        // 认不出的 preset 同样保留其余字段（只丢掉「展开预设」这件事）。
        let unknown: TuningConfig = serde_json::from_str(
            r#"{ "enabled": true, "preset": "nope", "bass_db": 3.0, "delay_ms": 8.0 }"#,
        )
        .unwrap();
        let migrated = migrate_tuning(unknown);
        assert!(migrated.enabled, "未知 preset 也要保住 enabled");
        assert_eq!(migrated.preset, "nope", "preset 字符串原样留着");
        assert_eq!(migrated.bass_db, 3.0);
        assert_eq!(migrated.delay_ms, 8.0);
        // 老版 `{enabled, preset}` 仍然要展开（bass 两段）——回落放宽不等于取消迁移。
        let legacy: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "bass" }"#).unwrap();
        assert_eq!(migrate_tuning(legacy).filters.len(), 2);
    }

    #[test]
    fn effective_json_drops_off_filters_and_appends_shelf_gains() {
        let root = temp_root("effective");
        let cfg = TuningConfig {
            enabled: true,
            preset: "custom".into(),
            preamp_db: -3.0,
            bass_db: 4.0,
            treble_db: -2.0,
            filters: vec![
                TuningFilter {
                    kind: "peaking".into(),
                    freq_hz: 1000.0,
                    gain_db: Some(2.0),
                    q: Some(1.0),
                    on: true,
                },
                TuningFilter {
                    kind: "peaking".into(),
                    freq_hz: 3000.0,
                    gain_db: Some(9.0),
                    q: None,
                    on: false,
                },
            ],
            ..TuningConfig::default()
        };
        let json = effective_json(&root, &cfg);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let filters = value["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 3, "关闭的段必须被摘掉，低/高音各追加一条");
        assert_eq!(filters[0]["freq_hz"], 1000.0);
        assert_eq!(filters[1]["kind"], "low_shelf");
        assert_eq!(filters[1]["freq_hz"], BASS_SHELF_HZ);
        assert_eq!(filters[2]["kind"], "high_shelf");
        assert_eq!(filters[2]["freq_hz"], TREBLE_SHELF_HZ);
        // 引擎必须能认这份 JSON
        build_chain(&root, &cfg, VALIDATE_RATE).expect("引擎应接受这条链");
    }

    #[test]
    fn invalid_chain_is_rejected_with_a_reason() {
        let root = temp_root("invalid");
        // 未知字段：引擎 `deny_unknown_fields` 必定拒绝
        let mut cfg = default_tuning_config();
        cfg.filters = vec![TuningFilter {
            kind: "peaking".into(),
            freq_hz: 1000.0,
            gain_db: Some(1.0),
            q: Some(1.0),
            on: true,
        }];
        cfg.graphic_eq = vec![serde_json::json!({ "bogus": 1 })];
        assert!(build_chain(&root, &cfg, VALIDATE_RATE).is_err(), "未知效果器字段必须报错");
    }

    #[test]
    fn response_curve_shows_the_bass_shelf() {
        let root = temp_root("response");
        let preset = resolve_preset(&root, "bass").unwrap();
        let cfg = TuningConfig::from_preset(&preset, true);
        let (freqs, db, _) = response_of(&root, &cfg, 48_000.0);
        assert_eq!(freqs.len(), RESPONSE_POINTS);
        assert_eq!(db.len(), RESPONSE_POINTS);
        // 120Hz 附近应明显高于 10kHz（低音 +6 / 高音 −2，preamp −6）
        let near = |hz: f64| {
            let index = freqs
                .iter()
                .enumerate()
                .min_by(|a, b| {
                    (a.1 - hz).abs().partial_cmp(&(b.1 - hz).abs()).unwrap()
                })
                .map(|(i, _)| i)
                .unwrap();
            db[index]
        };
        assert!(near(120.0) > near(10_000.0) + 3.0, "低音必须明显高于高音");
    }

    #[test]
    fn user_presets_round_trip_and_require_overwrite() {
        let dir = temp_root("presets").join("presets");
        let cfg = TuningConfig {
            preset: "mine".into(),
            preamp_db: -1.5,
            filters: vec![TuningFilter {
                kind: "low_shelf".into(),
                freq_hz: 120.0,
                gain_db: Some(3.0),
                q: None,
                on: true,
            }],
            ..TuningConfig::default()
        };
        save_user_preset(&dir, &TuningPreset::snapshot(&cfg, "我的链"), false).unwrap();
        assert!(save_user_preset(&dir, &TuningPreset::snapshot(&cfg, "我的链"), false).is_err());
        save_user_preset(&dir, &TuningPreset::snapshot(&cfg, "我的链"), true).unwrap();
        let listed = list_user_presets(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "我的链");
        assert_eq!(listed[0].filters.len(), 1);
        // 重命名后旧文件必须消失、按新名字能找到
        rename_user_preset(&dir, "我的链", "改名后").unwrap();
        assert!(find_user_preset(&dir, "我的链").is_none());
        assert!(find_user_preset(&dir, "改名后").is_some());
        delete_user_preset(&dir, "改名后").unwrap();
        assert!(list_user_presets(&dir).is_empty());
    }

    #[test]
    fn preset_file_names_avoid_windows_reserved_words_and_illegal_chars() {
        assert_eq!(preset_file_name("我的链"), Some("preset-我的链.json".to_string()));
        assert_eq!(preset_file_name("a/b:c"), Some("preset-a_b_c.json".to_string()));
        assert_eq!(preset_file_name("   "), None);
        // 前缀保证 `CON` 这类保留名不会被当成设备名
        assert_eq!(preset_file_name("CON"), Some("preset-CON.json".to_string()));
    }

    // ── Phase 2（Batch 2）───────────────────────────────────────────────

    fn phase2_config() -> TuningConfig {
        let mut cfg = default_tuning_config();
        cfg.enabled = true;
        cfg.preset = CUSTOM_PRESET.to_string();
        cfg.balance = -0.25;
        cfg.left_damping_db = -3.0;
        cfg.right_damping_db = -1.5;
        cfg.left_delay_us = 120.0;
        cfg.right_delay_us = 40.0;
        cfg.crossfeed_mode = "jan_meier".into();
        cfg.crossfeed_strength = 0.8;
        cfg.stereo_width = 1.6;
        cfg.auto_preamp = true;
        cfg
    }

    #[test]
    fn phase2_fields_default_to_neutral_and_stay_out_of_old_configs() {
        let cfg = default_tuning_config();
        assert_eq!(cfg.balance, 0.0);
        assert_eq!(cfg.crossfeed_mode, "off");
        assert_eq!(cfg.crossfeed_strength, DEFAULT_CROSSFEED_STRENGTH);
        assert_eq!(cfg.stereo_width, 1.0);
        assert!(!cfg.auto_preamp);
        // 老配置（只有 enabled / preset）读进来仍然是中性值
        let legacy: TuningConfig = serde_json::from_str(r#"{ "enabled": false }"#).unwrap();
        assert_eq!(legacy.stereo_width, 1.0, "缺省必须是 1.0，不能是 0");
        assert_eq!(legacy.crossfeed_strength, 0.5);
        assert_eq!(legacy.crossfeed_mode, "off");
        // 中性值不落盘：存出来的 JSON 里一个 Phase 2 字段都不该出现
        let text = serde_json::to_string(&default_tuning_config()).unwrap();
        for key in [
            "balance",
            "left_damping_db",
            "right_damping_db",
            "left_delay_us",
            "right_delay_us",
            "crossfeed_mode",
            "crossfeed_strength",
            "stereo_width",
            "auto_preamp",
        ] {
            assert!(!text.contains(key), "中性值不该写进文件：{key} 出现在 {text}");
        }
    }

    #[test]
    fn phase2_fields_round_trip_through_the_config_file() {
        let root = temp_root("phase2-roundtrip");
        let cfg = phase2_config();
        save_config(&root, &cfg).unwrap();
        let loaded = load_config(&root);
        assert_eq!(loaded.balance, -0.25);
        assert_eq!(loaded.left_damping_db, -3.0);
        assert_eq!(loaded.right_damping_db, -1.5);
        assert_eq!(loaded.left_delay_us, 120.0);
        assert_eq!(loaded.right_delay_us, 40.0);
        assert_eq!(loaded.crossfeed_mode, "jan_meier");
        assert_eq!(loaded.crossfeed_strength, 0.8);
        assert_eq!(loaded.stereo_width, 1.6);
        assert!(loaded.auto_preamp, "auto_preamp 必须活着回来");
        // 非中性值必须真的写进文件（否则「重启就没了」）
        let text = std::fs::read_to_string(config_path(&root)).unwrap();
        assert!(text.contains("\"balance\": -0.25"), "{text}");
        assert!(text.contains("\"crossfeed_mode\": \"jan_meier\""), "{text}");
        // 只调立体声、没有任何滤波器的配置不能被预设展开盖掉
        let mut stereo_only = TuningConfig::default();
        stereo_only.preset = "bass".into();
        stereo_only.balance = 0.4;
        let migrated = migrate_tuning(stereo_only);
        assert_eq!(migrated.balance, 0.4);
        assert!(migrated.filters.is_empty(), "手改过的配置不该被预设填满");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn phase2_values_reach_the_engine_and_are_validated() {
        let root = temp_root("phase2-engine");
        let cfg = phase2_config();
        let json = effective_json(&root, &cfg);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["balance"], -0.25);
        assert_eq!(value["crossfeed_mode"], "jan_meier");
        assert_eq!(value["stereo_width"], 1.6);
        assert_eq!(value["auto_preamp"], true);
        let parsed = ChainConfig::from_json(&json, VALIDATE_RATE).expect("引擎应接受这条链");
        assert_eq!(parsed.balance, -0.25);
        assert_eq!(parsed.left_delay_us, 120.0);
        assert_eq!(parsed.crossfeed_strength, 0.8);
        // 中性值同样要下发（否则「拨回 0」到不了引擎）
        let neutral = effective_json(&root, &TuningConfig::default());
        let neutral: serde_json::Value = serde_json::from_str(&neutral).unwrap();
        assert_eq!(neutral["stereo_width"], 1.0);
        assert_eq!(neutral["crossfeed_mode"], "off");
        // 越界值由 `build_chain` 拒绝
        let mut bad = cfg.clone();
        bad.stereo_width = 5.0;
        assert!(build_chain(&root, &bad, VALIDATE_RATE).is_err(), "stereo_width 5.0 必须被拒");
        let mut bad_mode = cfg;
        bad_mode.crossfeed_mode = "nope".into();
        assert!(build_chain(&root, &bad_mode, VALIDATE_RATE).is_err(), "未知 crossfeed 模式必须被拒");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_chain_accepts_camel_and_snake_case_and_keeps_omitted_fields() {
        // 这条用例要动进程内唯一的那份共享状态，和别的用例一起跑会互相踩；
        // 所以它自己的断言全部串成一遍走完。
        let root = temp_root("phase2-set-chain");
        let camel = serde_json::json!({
            "preampDb": 0.0,
            "filters": [],
            "balance": -0.4,
            "leftDampingDb": -2.0,
            "leftDelayUs": 250.0,
            "crossfeedMode": "CHU_MOY",
            "crossfeedStrength": 0.9,
            "stereoWidth": 1.4,
            "autoPreamp": true,
        });
        let first: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &camel.to_string())).unwrap();
        assert_eq!(first["ok"], true, "{}", first);
        let data = &first["data"];
        assert_eq!(data["balance"], -0.4);
        assert_eq!(data["leftDampingDb"], -2.0);
        assert_eq!(data["leftDelayUs"], 250.0);
        assert_eq!(data["crossfeedMode"], "chu_moy", "模式要归一成引擎认的小写名");
        assert_eq!(data["autoPreamp"], true);

        // 只给一个 snake_case 字段：其余八个必须原样保留
        let patch = serde_json::json!({
            "preampDb": 0.0,
            "filters": [],
            "right_delay_us": 75.0,
        });
        let second: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &patch.to_string())).unwrap();
        assert_eq!(second["ok"], true, "{}", second);
        let data = &second["data"];
        assert_eq!(data["rightDelayUs"], 75.0);
        assert_eq!(data["leftDelayUs"], 250.0, "省略的字段必须保持原值");
        assert_eq!(data["balance"], -0.4);
        assert_eq!(data["stereoWidth"], 1.4);
        assert_eq!(data["crossfeedStrength"], 0.9);

        // 非法模式 / 越界值必须被拒（而且不能落盘改变状态）
        let bad_mode = serde_json::json!({ "preampDb": 0.0, "filters": [], "crossfeedMode": "nope" });
        let refused: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &bad_mode.to_string())).unwrap();
        assert_eq!(refused["ok"], false);
        let bad_width = serde_json::json!({ "preampDb": 0.0, "filters": [], "stereoWidth": 3.0 });
        let refused: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &bad_width.to_string())).unwrap();
        assert_eq!(refused["ok"], false);
        let after = current(&root).unwrap();
        assert_eq!(after.stereo_width, 1.4, "被拒的请求不能改动当前配置");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn meter_json_reports_the_latest_snapshot() {
        let root = temp_root("phase2-meter");
        let idle: serde_json::Value = serde_json::from_str(&meter_json(&root)).unwrap();
        assert_eq!(idle["ok"], true);
        assert_eq!(idle["data"]["peakL"], 0.0);
        assert_eq!(idle["data"]["clippedSamples"], 0);

        let snap = tuning_engine::chain::MeterSnapshot {
            peak_l: 0.5,
            peak_r: 0.25,
            rms_l: 0.2,
            rms_r: 0.1,
            peak_db_l: -6.02,
            peak_db_r: -12.04,
            rms_db_l: -13.98,
            rms_db_r: -20.0,
            clipped_samples: 7,
            auto_preamp_reduction_db: 1.5,
        };
        shared(&root).update_meter(snap);
        assert_eq!(shared(&root).meter_snapshot(), snap, "写进去什么就该读回什么");
        let live: serde_json::Value = serde_json::from_str(&meter_json(&root)).unwrap();
        let data = &live["data"];
        assert_eq!(data["peakL"], 0.5);
        assert_eq!(data["peakR"], 0.25);
        assert_eq!(data["rmsR"], 0.1);
        assert!((data["peakDbL"].as_f64().unwrap() - -6.02).abs() < 1e-9);
        assert_eq!(data["clippedSamples"], 7);
        assert_eq!(data["autoPreampReductionDb"], 1.5);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn eapo_import_replaces_the_chain_and_export_round_trips() {
        let root = temp_root("phase2-eapo");
        let text = "\
Preamp: -6.0 dB
Filter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.70
Filter 2: ON LSC Fc 120 Hz Gain 3.0 dB Q 0.71
Filter 3: ON HPQ Fc 30 Hz Q 0.71
Filter 4: OFF PK Fc 3000 Hz Gain -2.0 dB Q 1.0
Delay: 12.5 ms
";
        let imported: serde_json::Value =
            serde_json::from_str(&eapo_import_json(&root, text)).unwrap();
        assert_eq!(imported["ok"], true, "{}", imported);
        let data = &imported["data"];
        assert_eq!(data["preset"], "custom");
        assert_eq!(data["preampDb"], -6.0);
        assert_eq!(data["delayMs"], 12.5);
        let filters = data["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 3, "OFF 的那段解析期就该被丢掉");
        assert_eq!(filters[0]["kind"], "peaking");
        assert_eq!(filters[1]["kind"], "low_shelf");
        assert_eq!(filters[2]["kind"], "high_pass");
        assert_eq!(filters[0]["on"], true);

        let exported: serde_json::Value =
            serde_json::from_str(&eapo_export_json(&root)).unwrap();
        assert_eq!(exported["ok"], true, "{}", exported);
        let out = exported["data"]["text"].as_str().unwrap();
        assert!(out.starts_with("Preamp: -6 dB"), "{out}");
        assert!(out.contains("Filter 1: ON PK Fc 105 Hz"), "{out}");
        assert!(out.contains("Delay: 12.5 ms"), "{out}");
        // 导出的文本读回来必须还是同一条链
        let reparsed = tuning_engine::eapo::parse_eapo_txt(out, EAPO_RATE).unwrap();
        assert_eq!(reparsed.preamp_db, -6.0);
        assert_eq!(reparsed.filters.len(), 3);
        assert_eq!(reparsed.delay_ms, 12.5);

        // 坏文本：报错且不动当前配置
        let broken: serde_json::Value =
            serde_json::from_str(&eapo_import_json(&root, "Filter 1: ON PK Fc 999999 Hz Gain 1 dB Q 1\n"))
                .unwrap();
        assert_eq!(broken["ok"], false, "越过 Nyquist 的频点必须被拒");
        assert_eq!(current(&root).unwrap().delay_ms, 12.5);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ── 32 段 EQ 上限 + 新增 4 枚效果器 + 虚拟扬声器阵列（Slice T1）──

    #[test]
    fn eq_band_cap_is_thirty_two_and_set_chain_trims_the_excess() {
        let root = temp_root("eq-32-cap");
        let bands: Vec<serde_json::Value> = (0..40)
            .map(|i| {
                serde_json::json!({
                    "kind": "peaking",
                    "freq_hz": 40.0 * 1.1_f64.powi(i),
                    "gain_db": 1.0,
                    "q": 2.0,
                    "on": true,
                })
            })
            .collect();
        let payload = serde_json::json!({ "preampDb": 0.0, "filters": bands });
        let response: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &payload.to_string())).unwrap();
        assert_eq!(response["ok"], true, "{}", response);
        let filters = response["data"]["filters"].as_array().unwrap();
        assert_eq!(filters.len(), MAX_EQ_BANDS, "超过 32 段的部分必须被裁剪");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_effects_are_neutral_by_default_and_do_not_touch_old_configs() {
        let cfg = default_tuning_config();
        assert_eq!(cfg.limiter, LimiterConfig::default());
        assert_eq!(cfg.sub_bass.cutoff_hz, 85.0);
        assert!(cfg.virtual_speakers.is_empty());
        // 中性值不落盘：旧配置文件格式一个字节都不多。
        let text = serde_json::to_string(&cfg).unwrap();
        for key in ["limiter", "loudness", "tube_warmth", "sub_bass", "virtual_speakers"] {
            assert!(!text.contains(key), "中性值不该写进文件：{key} 出现在 {text}");
        }
        // 老配置（只有 enabled）读进来落到同样的缺省值。
        let legacy: TuningConfig = serde_json::from_str(r#"{ "enabled": true }"#).unwrap();
        assert_eq!(legacy.limiter.ceiling_db, -0.5);
        assert_eq!(legacy.limiter.threshold_db, -12.0);
        assert_eq!(legacy.limiter.ratio, 4.0);
        assert_eq!(legacy.sub_bass.cutoff_hz, 85.0);
        // 只开了新效果器、没有任何滤波器的配置不能被预设展开盖掉。
        let mut only = default_tuning_config();
        only.preset = "bass".into();
        only.sub_bass.enabled = true;
        only.sub_bass.amount = 0.5;
        let migrated = migrate_tuning(only);
        assert!(migrated.sub_bass.enabled, "手开的效果器不能被预设擦掉");
        assert!(migrated.filters.is_empty(), "没调滤波器就不该展开预设");
    }

    #[test]
    fn new_effects_patch_dto_and_reach_the_engine() {
        let root = temp_root("new-effects-engine");
        let mut cfg = default_tuning_config();
        let payload = serde_json::json!({
            "limiter": { "enabled": true, "ceilingDb": -1.0, "thresholdDb": -10.0, "ratio": 6.0 },
            "loudness": { "enabled": true, "amount": 0.4 },
            "tubeWarmth": { "enabled": true, "drive": 0.3 },
            "subBass": { "enabled": true, "amount": 0.5, "cutoffHz": 90 },
            "virtualSpeakers": [
                { "id": "fl", "name": "Front Left", "role": "front", "azimuth": -30,
                  "elevation": 0, "distance": 1.2, "feed": "FL", "gainDb": -2.0,
                  "delayMs": 0.2, "mute": false, "solo": true }
            ],
        });
        patch_phase2(&mut cfg, &payload).expect("新效果器补丁应被接受");
        assert!(cfg.limiter.enabled);
        assert_eq!(cfg.limiter.ceiling_db, -1.0);
        assert_eq!(cfg.loudness.amount, 0.4);
        assert_eq!(cfg.tube_warmth.drive, 0.3);
        assert_eq!(cfg.sub_bass.cutoff_hz, 90.0);
        assert_eq!(cfg.virtual_speakers.len(), 1);
        assert_eq!(cfg.virtual_speakers[0].gain_db, -2.0);
        assert!(cfg.virtual_speakers[0].solo && !cfg.virtual_speakers[0].mute);

        // 生效到引擎：effective_json 里的蛇形字段被 ChainConfig 接受。
        let json = effective_json(&root, &cfg);
        let parsed = ChainConfig::from_json(&json, VALIDATE_RATE).expect("引擎应接受新效果器字段");
        assert!(parsed.limiter.enabled);
        assert_eq!(parsed.limiter.ratio, 6.0);
        assert_eq!(parsed.loudness.amount, 0.4);
        assert_eq!(parsed.tube_warmth.drive, 0.3);
        assert_eq!(parsed.sub_bass.cutoff_hz, 90.0);
        assert_eq!(parsed.virtual_speakers.len(), 1);
        assert_eq!(parsed.virtual_speakers[0].feed, "FL");
        build_chain(&root, &cfg, VALIDATE_RATE).expect("整条链应能编出来");

        // 越界值必须被拒（由 build_chain 报错，不能静默落到引擎）。
        let mut bad = cfg.clone();
        bad.loudness.amount = 2.0;
        assert!(build_chain(&root, &bad, VALIDATE_RATE).is_err());
        let mut bad_speaker = cfg.clone();
        bad_speaker.virtual_speakers[0].azimuth = 400.0;
        assert!(build_chain(&root, &bad_speaker, VALIDATE_RATE).is_err());

        // DTO 必须暴露 camelCase 结构与虚拟扬声器数组（值取决于进程内共享状态，这里只查形状）。
        let state: serde_json::Value = serde_json::from_str(&get_json(&root)).unwrap();
        let data = &state["data"];
        assert!(data["limiter"].get("ceilingDb").is_some());
        assert!(data["tubeWarmth"].get("drive").is_some());
        assert!(data["subBass"].get("cutoffHz").is_some());
        assert!(data["virtualSpeakers"].is_array());
        let _ = std::fs::remove_dir_all(&root);
    }
}
