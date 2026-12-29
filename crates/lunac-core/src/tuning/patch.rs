use super::*;

/// 把 payload 里出现的 Phase 2 字段盖到 `cfg` 上（camelCase / snake_case 都认，
/// 都没出现就保持原值）。类型不对直接报错，范围校验留给 `build_chain`。
pub(super) fn patch_phase2(cfg: &mut TuningConfig, value: &serde_json::Value) -> Result<(), String> {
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
pub(super) fn key_of<'a>(value: &'a serde_json::Value, keys: &[&str]) -> Option<&'a serde_json::Value> {
    keys.iter().find_map(|key| value.get(*key))
}

pub(super) fn patch_limiter(target: &mut LimiterConfig, raw: &serde_json::Value) -> Result<(), String> {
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

pub(super) fn patch_loudness(target: &mut LoudnessConfig, raw: &serde_json::Value) -> Result<(), String> {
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

pub(super) fn patch_tube_warmth(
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

pub(super) fn patch_sub_bass(target: &mut SubBassConfig, raw: &serde_json::Value) -> Result<(), String> {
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

pub(super) fn parse_virtual_speakers(raw: &serde_json::Value) -> Result<Vec<VirtualSpeaker>, String> {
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
