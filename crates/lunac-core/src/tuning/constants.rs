
/// 校验用的采样率（v1 同口径）。
pub(super) const VALIDATE_RATE: f64 = 44_100.0;
/// 频响曲线采样点数（20Hz–20kHz 对数等分）。
pub(super) const RESPONSE_POINTS: usize = 240;
/// 默认预设键。
pub(super) const DEFAULT_PRESET: &str = "flat";
/// 用户手改过链之后 `preset` 的取值。
pub(super) const CUSTOM_PRESET: &str = "custom";
pub(super) const BASS_SHELF_HZ: f64 = 120.0;
pub(super) const TREBLE_SHELF_HZ: f64 = 9_000.0;
/// 用户预设文件名前缀（躲开 Windows 保留名 `CON` / `NUL` 之类）。
pub(super) const PRESET_FILE_PREFIX: &str = "preset-";
/// Phase 2：交叉馈送的“关”档名（引擎 `CrossfeedMode` 的 serde 名）。
pub(super) const CROSSFEED_OFF: &str = "off";
/// 引擎 `CrossfeedMode` 认的三档（serde 名，小写）。
pub(super) const CROSSFEED_MODES: &[&str] = &["off", "jan_meier", "chu_moy"];
/// Phase 2：交叉馈送强度的缺省值（与引擎 `ChainConfig::default()` 同值）。
pub(super) const DEFAULT_CROSSFEED_STRENGTH: f64 = 0.5;
/// EAPO 文本解析 / 导出的基准采样率（Nyquist 最宽，频率上限不走 44.1k 那道窄闸）。
pub(super) const EAPO_RATE: f64 = 48_000.0;
/// 电平表刷新间隔（帧）：48kHz 下约 42ms。
pub(crate) const METER_FRAME_INTERVAL: u32 = 2_048;

/// 内置预设表（`preamp_db` = 该链最大正向增益的相反数 ⇒ 不削波）。
/// 与 v1 `TUNING_PRESETS` **逐字节一致**。
pub(super) const TUNING_PRESETS: &[(&str, &str)] = &[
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
