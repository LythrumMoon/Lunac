//! 读视图：状态、响应曲线、探针与电平表，把核心数据归一成面板 JSON。

use super::*;

// ---------------------------------------------------------------------------
// State view
// ---------------------------------------------------------------------------

pub(super) fn filter_view(value: &Value, index: usize) -> Value {
    let kind = string_at(value, &["kind"]).unwrap_or_else(|| "peaking".to_string());
    let freq_hz = number_at(value, &["freqHz", "freq_hz", "freq"]).unwrap_or(1_000.0);
    let gain_db = number_at(value, &["gainDb", "gain_db", "gain"]).unwrap_or(0.0);
    let q = number_at(value, &["q"]).unwrap_or(DEFAULT_Q);
    json!({
        "id": filter_id(value, index),
        "kind": kind,
        "freqHz": freq_hz,
        "gainDb": gain_db,
        "q": q,
        "on": bool_at(value, &["on"]).unwrap_or(true),
    })
}

pub(super) fn filters_view(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .enumerate()
                .map(|(index, item)| filter_view(item, index))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn channel_copy_view(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(json!({
                        "from": item.get("from").and_then(channel_index)?,
                        "to": item.get("to").and_then(channel_index)?,
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn if_else_view(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let channel = item.get("channel").and_then(channel_index)?;
                    Some(json!({
                        "channel": channel,
                        "then": filters_view(item.get("then")),
                        "else": filters_view(item.get("else")),
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn state_view(root: &Path) -> Result<Value, String> {
    let data = core_data(root)?;
    let presets = data
        .get("presets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| BUILTIN_PRESETS.iter().map(|name| json!(name)).collect());
    let user_presets = data
        .get("userPresets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let channels = data
        .get("channels")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .max(DEFAULT_CHANNELS as u64) as usize;
    Ok(json!({
        "enabled": data.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        "preset": data.get("preset").and_then(Value::as_str).unwrap_or("flat"),
        "preampDb": data.get("preampDb").and_then(Value::as_f64).unwrap_or(0.0),
        "bassDb": data.get("bassDb").and_then(Value::as_f64).unwrap_or(0.0),
        "trebleDb": data.get("trebleDb").and_then(Value::as_f64).unwrap_or(0.0),
        "filters": filters_view(data.get("filters")),
        "graphicEq": data.get("graphicEq").cloned().unwrap_or_else(|| json!([])),
        "delayMs": data.get("delayMs").and_then(Value::as_f64).unwrap_or(0.0),
        "channelCopy": channel_copy_view(data.get("channelCopy")),
        "convolution": data.get("convolution").and_then(Value::as_str),
        "ifElse": if_else_view(data.get("ifElse")),
        "balance": data.get("balance").and_then(Value::as_f64).unwrap_or(0.0),
        "leftDampingDb": data.get("leftDampingDb").and_then(Value::as_f64).unwrap_or(0.0),
        "rightDampingDb": data.get("rightDampingDb").and_then(Value::as_f64).unwrap_or(0.0),
        "leftDelayUs": data.get("leftDelayUs").and_then(Value::as_f64).unwrap_or(0.0),
        "rightDelayUs": data.get("rightDelayUs").and_then(Value::as_f64).unwrap_or(0.0),
        "crossfeedMode": data.get("crossfeedMode").and_then(Value::as_str).unwrap_or("off"),
        "crossfeedStrength": data.get("crossfeedStrength").and_then(Value::as_f64).unwrap_or(0.5),
        "stereoWidth": data.get("stereoWidth").and_then(Value::as_f64).unwrap_or(1.0),
        "autoPreamp": data.get("autoPreamp").and_then(Value::as_bool).unwrap_or(false),
        "channels": channels,
        "presets": presets,
        "userPresets": user_presets,
        "kinds": ALL_KINDS,
    }))
}

pub(super) fn response_view(root: &Path) -> Result<Value, String> {
    let data = core_data(root)?;
    let response = data
        .get("response")
        .cloned()
        .ok_or_else(|| "tuning core did not return a response curve".to_string())?;
    let freqs = response
        .get("freqs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let db = response
        .get("db")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let points: Vec<Value> = freqs
        .iter()
        .zip(db.iter())
        .filter_map(|(freq, value)| {
            Some(json!({
                "freqHz": freq.as_f64()?,
                "db": value.as_f64()?,
            }))
        })
        .collect();
    let peak_db = points
        .iter()
        .filter_map(|point| point.get("db").and_then(Value::as_f64))
        .fold(f64::NEG_INFINITY, f64::max);
    let sample_rate = response
        .get("sampleRate")
        .and_then(Value::as_f64)
        .filter(|rate| *rate > 0.0)
        .unwrap_or(DEFAULT_SAMPLE_RATE);
    let channels = data
        .get("channels")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .max(DEFAULT_CHANNELS as u64);
    Ok(json!({
        "points": points,
        "peakDb": if peak_db.is_finite() { peak_db } else { 0.0 },
        "sampleRate": sample_rate,
        "channels": channels,
    }))
}

pub(super) fn probe_view(root: &Path) -> Result<Value, String> {
    let data = core_data(root)?;
    let sample_rate = data
        .get("response")
        .and_then(|value| value.get("sampleRate"))
        .and_then(Value::as_f64)
        .filter(|rate| *rate > 0.0)
        .unwrap_or(DEFAULT_SAMPLE_RATE);
    let channels = data
        .get("channels")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .max(DEFAULT_CHANNELS as u64);
    Ok(json!({
        "sampleRate": sample_rate,
        "channels": channels,
        "latencyMs": 0,
        "engine": "tuning-engine",
    }))
}

pub(super) fn meter_view(root: &Path) -> Response {
    match core_data_of(&core_tuning::meter_json(root)) {
        Ok(meter) => Response::ok(json!({ "ok": true, "meter": meter })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}
