use super::*;

// ── 预设表 / 迁移 / 引擎 JSON ────────────────────────────────────────

pub(super) fn preset_json(key: &str) -> Option<&'static str> {
    TUNING_PRESETS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, json)| *json)
}

/// 把内置预设展开成可编辑的段。
pub(super) fn filters_from_preset(key: &str) -> Option<(f64, Vec<TuningFilter>)> {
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
pub(super) fn default_tuning_config() -> TuningConfig {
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
pub(super) fn migrate_tuning(mut cfg: TuningConfig) -> TuningConfig {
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
pub(super) fn engine_filters(filters: &[TuningFilter]) -> Vec<serde_json::Value> {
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
pub(super) fn effective_json(root: &Path, cfg: &TuningConfig) -> String {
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
