//! 滤波器链归一化：把面板的 camelCase/snake_case JSON 收敛成核心认识的滤波器数组
//! （含图形 EQ、声道复制、if/else 条件块）。

use super::*;

// ---------------------------------------------------------------------------
// Filter normalization
// ---------------------------------------------------------------------------

pub(super) fn is_gain_kind(kind: &str) -> bool {
    GAIN_KINDS.contains(&kind)
}

pub(super) fn is_first_order(kind: &str) -> bool {
    FIRST_ORDER_KINDS.contains(&kind)
}

pub(super) fn filter_id(value: &Value, index: usize) -> String {
    string_at(value, &["id"])
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| format!("band-{index}"))
}

pub(super) fn normalize_filter(value: &Value, index: usize) -> Result<Value, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("filter {index} must be a JSON object"));
    };
    let kind = string_at(value, &["kind"])
        .unwrap_or_else(|| "peaking".to_string())
        .to_ascii_lowercase();
    if !ALL_KINDS.contains(&kind.as_str()) {
        return Err(format!("unknown filter kind {kind:?}"));
    }
    let freq_hz = number_at(value, &["freqHz", "freq_hz", "freq"])
        .ok_or_else(|| format!("filter {index} is missing freqHz"))?;
    if !freq_hz.is_finite() || freq_hz <= 0.0 || freq_hz >= 22_050.0 {
        return Err(format!("filter {index} freqHz must be within (0, 22050)"));
    }
    let gain_db = number_at(value, &["gainDb", "gain_db", "gain"]).unwrap_or(0.0);
    if is_gain_kind(&kind) && (!gain_db.is_finite() || gain_db.abs() > 30.0) {
        return Err(format!("filter {index} gainDb must be within -30..30"));
    }
    let q = number_at(value, &["q"]).unwrap_or(DEFAULT_Q);
    if !is_first_order(&kind) && (!q.is_finite() || q <= 0.0) {
        return Err(format!("filter {index} q must be positive"));
    }

    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    out.insert("freq_hz".into(), json!(freq_hz));
    out.insert("on".into(), json!(bool_at(value, &["on"]).unwrap_or(true)));
    if is_gain_kind(&kind) {
        out.insert("gain_db".into(), json!(gain_db));
    }
    if !is_first_order(&kind) {
        out.insert("q".into(), json!(q));
    }
    let _ = object;
    Ok(Value::Object(out))
}

pub(super) fn normalize_filters(value: Option<&Value>, label: &str) -> Result<Vec<Value>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| normalize_filter(item, index))
            .collect(),
        Some(_) => Err(format!("{label} must be an array")),
    }
}

pub(super) fn normalize_graphic_eq(value: Option<&Value>) -> Result<Vec<Value>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err("graphicEq must be an array".to_string());
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        if let Some(gain) = item.as_f64() {
            let freq = 31.25 * 2f64.powi(index as i32);
            out.push(json!({ "freq_hz": freq.min(20_000.0), "gain_db": gain }));
            continue;
        }
        let freq_hz = number_at(item, &["freqHz", "freq_hz", "freq"])
            .ok_or_else(|| format!("graphicEq band {index} is missing freqHz"))?;
        let gain_db = number_at(item, &["gainDb", "gain_db", "gain"])
            .ok_or_else(|| format!("graphicEq band {index} is missing gainDb"))?;
        out.push(json!({ "freq_hz": freq_hz, "gain_db": gain_db }));
    }
    Ok(out)
}

pub(super) fn normalize_channel_copy(value: Option<&Value>) -> Result<Vec<Value>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err("channelCopy must be an array".to_string());
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let from = item
            .get("from")
            .and_then(channel_index)
            .ok_or_else(|| format!("channelCopy entry {index} is missing from"))?;
        let to = item
            .get("to")
            .and_then(channel_index)
            .ok_or_else(|| format!("channelCopy entry {index} is missing to"))?;
        out.push(json!({ "from": clamp_channel(from), "to": clamp_channel(to) }));
    }
    Ok(out)
}

pub(super) fn normalize_if_else(value: Option<&Value>) -> Result<Vec<Value>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err("ifElse must be an array".to_string());
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let channel = item
            .get("channel")
            .and_then(channel_index)
            .ok_or_else(|| format!("ifElse block {index} is missing channel"))?;
        let then = normalize_filters(item.get("then"), "ifElse.then")?;
        let else_filters = normalize_filters(item.get("else"), "ifElse.else")?;
        if then.is_empty() && else_filters.is_empty() {
            continue;
        }
        out.push(json!({
            "channel": clamp_channel(channel),
            "then": then,
            "else": else_filters,
        }));
    }
    Ok(out)
}
