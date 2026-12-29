use super::*;

pub(super) fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// 局部补丁取数：JSON 里是数字就换掉，是 `null` 就保持当前值，其余类型直接报错。
pub(super) fn number_or(raw: &serde_json::Value, current: f64, label: &str) -> Result<f64, String> {
    match raw {
        serde_json::Value::Null => Ok(current),
        other => other
            .as_f64()
            .ok_or_else(|| format!("{label} 必须是数字")),
    }
}

pub(super) fn is_one(x: &f64) -> bool {
    *x == 1.0
}

pub(super) fn is_false(x: &bool) -> bool {
    !*x
}

/// Phase 2 的交叉馈送缺省叫 `off`，但大小写不敏感（面板可能写 `OFF` / `Off`）。
pub(super) fn is_crossfeed_off(mode: &str) -> bool {
    mode.trim().eq_ignore_ascii_case(CROSSFEED_OFF)
}

/// 强度缺省 0.5：`#[serde(default)]` 给的是 0.0，所以落盘时要把 0.5 收起来。
pub(super) fn is_default_crossfeed_strength(x: &f64) -> bool {
    *x == DEFAULT_CROSSFEED_STRENGTH
}

pub(super) fn default_crossfeed_mode() -> String {
    CROSSFEED_OFF.to_string()
}

pub(super) fn default_crossfeed_strength() -> f64 {
    DEFAULT_CROSSFEED_STRENGTH
}

pub(super) fn default_stereo_width() -> f64 {
    1.0
}

pub(super) fn is_default_limiter(x: &LimiterConfig) -> bool {
    *x == LimiterConfig::default()
}

pub(super) fn is_default_loudness(x: &LoudnessConfig) -> bool {
    *x == LoudnessConfig::default()
}

pub(super) fn is_default_tube_warmth(x: &TubeWarmthConfig) -> bool {
    *x == TubeWarmthConfig::default()
}

pub(super) fn is_default_sub_bass(x: &SubBassConfig) -> bool {
    *x == SubBassConfig::default()
}

pub(super) fn yes() -> bool {
    true
}

pub(super) fn default_preset() -> String {
    DEFAULT_PRESET.to_string()
}
