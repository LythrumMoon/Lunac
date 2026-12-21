//! Audio tuning endpoints backed by the real `lunac_core::tuning` engine.
//!
//! The daemon is intentionally thin here: every validation, persistence and
//! version bump happens inside `lunac_core::tuning` (`set_chain_json`,
//! `set_preset_json`, `set_enabled_json`, `build_chain`). This module only
//! translates the renderer's camelCase/snake_case JSON into the core's wire
//! shape and exposes the resulting `TuningConfig` plus the real 240-point
//! frequency response.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use super::{body_json, query_param, Response};
use lunac_core::global_audio as core_global;
use lunac_core::mic_pipeline as core_mic;
use lunac_core::tuning as core_tuning;

const DEFAULT_SAMPLE_RATE: f64 = 48_000.0;
const DEFAULT_CHANNELS: usize = 2;
const DEFAULT_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

const BUILTIN_PRESETS: [&str; 5] = ["flat", "bass", "vocal", "treble", "loudness"];

const GAIN_KINDS: [&str; 3] = ["peaking", "low_shelf", "high_shelf"];
const FIRST_ORDER_KINDS: [&str; 2] = ["low_pass_1", "high_pass_1"];
const ALL_KINDS: [&str; 10] = [
    "peaking",
    "low_shelf",
    "high_shelf",
    "low_pass",
    "high_pass",
    "band_pass",
    "notch",
    "all_pass",
    "low_pass_1",
    "high_pass_1",
];

#[cfg(test)]
fn temporary_root(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lunac-daemon-tuning-{name}-{}", std::process::id()))
}

// ---------------------------------------------------------------------------
// Core bridge
// ---------------------------------------------------------------------------

fn core_data(root: &Path) -> Result<Value, String> {
    core_data_of(&core_tuning::get_json(root))
}

fn core_data_of(raw: &str) -> Result<Value, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|error| format!("bad core JSON: {error}"))?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("tuning core rejected the request")
            .to_string());
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

fn core_result(raw: &str) -> Result<Value, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|error| format!("bad core JSON: {error}"))?;
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(value.get("data").cloned().unwrap_or(Value::Null))
    } else {
        Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("tuning core rejected the request")
            .to_string())
    }
}

fn number_at(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_f64))
}

fn bool_at(value: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_bool))
}

fn string_at(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(|text| text.to_string())
}

fn channel_index(value: &Value) -> Option<usize> {
    match value {
        Value::Number(number) => number.as_u64().map(|value| value as usize),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "l" | "left" | "0" => Some(0),
            "r" | "right" | "1" => Some(1),
            other => other.parse::<usize>().ok(),
        },
        _ => None,
    }
}

fn clamp_channel(value: usize) -> usize {
    value.min(31)
}

// ---------------------------------------------------------------------------
// Filter normalization
// ---------------------------------------------------------------------------

fn is_gain_kind(kind: &str) -> bool {
    GAIN_KINDS.contains(&kind)
}

fn is_first_order(kind: &str) -> bool {
    FIRST_ORDER_KINDS.contains(&kind)
}

fn filter_id(value: &Value, index: usize) -> String {
    string_at(value, &["id"])
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| format!("band-{index}"))
}

fn normalize_filter(value: &Value, index: usize) -> Result<Value, String> {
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

fn normalize_filters(value: Option<&Value>, label: &str) -> Result<Vec<Value>, String> {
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

fn normalize_graphic_eq(value: Option<&Value>) -> Result<Vec<Value>, String> {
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

fn normalize_channel_copy(value: Option<&Value>) -> Result<Vec<Value>, String> {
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

fn normalize_if_else(value: Option<&Value>) -> Result<Vec<Value>, String> {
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

// ---------------------------------------------------------------------------
// State view
// ---------------------------------------------------------------------------

fn filter_view(value: &Value, index: usize) -> Value {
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

fn filters_view(value: Option<&Value>) -> Vec<Value> {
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

fn channel_copy_view(value: Option<&Value>) -> Vec<Value> {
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

fn if_else_view(value: Option<&Value>) -> Vec<Value> {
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

fn state_view(root: &Path) -> Result<Value, String> {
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

fn response_view(root: &Path) -> Result<Value, String> {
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

fn probe_view(root: &Path) -> Result<Value, String> {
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

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

fn merged_number(map: &Map<String, Value>, keys: &[&str], fallback: f64) -> Result<f64, String> {
    match keys.iter().find_map(|key| map.get(*key)) {
        None | Some(Value::Null) => Ok(fallback),
        Some(value) => value
            .as_f64()
            .ok_or_else(|| format!("{} must be a number", keys[0])),
    }
}

/// 这一组键里有没有任何一个真的出现在 patch 里（`null` 不算：那是「保持原值」）。
fn provided(map: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| matches!(map.get(*key), Some(value) if !value.is_null()))
}

/// Phase 2 的数值字段：取当前状态里的值作缺省，于是一个只带 `balance` 的补丁
/// 不会把 crossfeed / width 一起拨回中性。
fn patch_number(
    map: &Map<String, Value>,
    keys: &[&str],
    current: &Value,
    view_key: &str,
    min: f64,
    max: f64,
) -> Result<f64, String> {
    let fallback = current.get(view_key).and_then(Value::as_f64).unwrap_or(0.0);
    let value = merged_number(map, keys, fallback)?;
    if !value.is_finite() || !(min..=max).contains(&value) {
        return Err(format!(
            "{} must be within {min}..{max}",
            keys[0]
        ));
    }
    Ok(value)
}

const CROSSFEED_MODES: [&str; 3] = ["off", "jan_meier", "chu_moy"];

fn patch_crossfeed_mode(
    map: &Map<String, Value>,
    current: &Value,
) -> Result<String, String> {
    let keys = ["crossfeedMode", "crossfeed_mode"];
    let fallback = current
        .get("crossfeedMode")
        .and_then(Value::as_str)
        .unwrap_or("off")
        .to_string();
    let mode = match keys.iter().find_map(|key| map.get(*key)) {
        None | Some(Value::Null) => fallback,
        Some(value) => value
            .as_str()
            .ok_or_else(|| "crossfeedMode must be a string".to_string())?
            .trim()
            .to_ascii_lowercase(),
    };
    if !CROSSFEED_MODES.contains(&mode.as_str()) {
        return Err(format!(
            "crossfeedMode must be one of off / jan_meier / chu_moy (got {mode})"
        ));
    }
    Ok(mode)
}

fn patch_bool(map: &Map<String, Value>, keys: &[&str], current: &Value, view_key: &str) -> Result<bool, String> {
    let fallback = current
        .get(view_key)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match keys.iter().find_map(|key| map.get(*key)) {
        None | Some(Value::Null) => Ok(fallback),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("{} must be a boolean", keys[0])),
    }
}

fn set_state(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(map) = value.as_object() else {
        return Response::error("400 Bad Request", "body must be a JSON object");
    };
    let current = match state_view(root) {
        Ok(state) => state,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };

    let preamp_db = match merged_number(
        map,
        &["preampDb", "preamp_db"],
        current["preampDb"].as_f64().unwrap_or(0.0),
    ) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let bass_db = match merged_number(
        map,
        &["bassDb", "bass_db"],
        current["bassDb"].as_f64().unwrap_or(0.0),
    ) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let treble_db = match merged_number(
        map,
        &["trebleDb", "treble_db"],
        current["trebleDb"].as_f64().unwrap_or(0.0),
    ) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let delay_ms = match merged_number(
        map,
        &["delayMs", "delay_ms"],
        current["delayMs"].as_f64().unwrap_or(0.0),
    ) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };

    if provided(map, &["preampDb", "preamp_db"]) && !(-30.0..=30.0).contains(&preamp_db) {
        return Response::error("400 Bad Request", "preampDb must be within -30..30");
    }
    if provided(map, &["bassDb", "bass_db"]) && !(-20.0..=20.0).contains(&bass_db) {
        return Response::error("400 Bad Request", "bassDb must be within -20..20");
    }
    if provided(map, &["trebleDb", "treble_db"]) && !(-20.0..=20.0).contains(&treble_db) {
        return Response::error("400 Bad Request", "trebleDb must be within -20..20");
    }
    if provided(map, &["delayMs", "delay_ms"]) && !(0.0..=5_000.0).contains(&delay_ms) {
        return Response::error("400 Bad Request", "delayMs must be within 0..5000");
    }

    // Phase 2：九个字段都按局部补丁处理（camelCase / snake_case 都认，省略 = 保持原值）。
    let phase2 = (|| -> Result<_, String> {
        let balance = patch_number(map, &["balance"], &current, "balance", -1.0, 1.0)?;
        let left_damping_db = patch_number(
            map,
            &["leftDampingDb", "left_damping_db"],
            &current,
            "leftDampingDb",
            -30.0,
            0.0,
        )?;
        let right_damping_db = patch_number(
            map,
            &["rightDampingDb", "right_damping_db"],
            &current,
            "rightDampingDb",
            -30.0,
            0.0,
        )?;
        let left_delay_us = patch_number(
            map,
            &["leftDelayUs", "left_delay_us"],
            &current,
            "leftDelayUs",
            0.0,
            50_000.0,
        )?;
        let right_delay_us = patch_number(
            map,
            &["rightDelayUs", "right_delay_us"],
            &current,
            "rightDelayUs",
            0.0,
            50_000.0,
        )?;
        let crossfeed_mode = patch_crossfeed_mode(map, &current)?;
        let crossfeed_strength = patch_number(
            map,
            &["crossfeedStrength", "crossfeed_strength"],
            &current,
            "crossfeedStrength",
            0.0,
            1.0,
        )?;
        let stereo_width = patch_number(
            map,
            &["stereoWidth", "stereo_width"],
            &current,
            "stereoWidth",
            0.0,
            2.0,
        )?;
        let auto_preamp = patch_bool(map, &["autoPreamp", "auto_preamp"], &current, "autoPreamp")?;
        Ok((
            balance,
            left_damping_db,
            right_damping_db,
            left_delay_us,
            right_delay_us,
            crossfeed_mode,
            crossfeed_strength,
            stereo_width,
            auto_preamp,
        ))
    })();
    let (
        balance,
        left_damping_db,
        right_damping_db,
        left_delay_us,
        right_delay_us,
        crossfeed_mode,
        crossfeed_strength,
        stereo_width,
        auto_preamp,
    ) = match phase2 {
        Ok(values) => values,
        Err(error) => return Response::error("400 Bad Request", error),
    };

    let filters_value = map.get("filters").or_else(|| map.get("bands"));
    let filters = match normalize_filters(filters_value, "filters") {
        Ok(filters) if filters_value.is_some() => filters,
        // No filters key means "keep the current bands" for a partial patch.
        Ok(_) => current["filters"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| normalize_filter(item, index).ok())
                    .collect()
            })
            .unwrap_or_default(),
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let graphic_eq = match map.get("graphicEq").or_else(|| map.get("graphic_eq")) {
        Some(value) => match normalize_graphic_eq(Some(value)) {
            Ok(items) => items,
            Err(error) => return Response::error("400 Bad Request", error),
        },
        None => current["graphicEq"].as_array().cloned().unwrap_or_default(),
    };
    let channel_copy = match map.get("channelCopy").or_else(|| map.get("channel_copy")) {
        Some(value) => match normalize_channel_copy(Some(value)) {
            Ok(items) => items,
            Err(error) => return Response::error("400 Bad Request", error),
        },
        None => current["channelCopy"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    };
    let if_else = match map.get("ifElse").or_else(|| map.get("if_else")) {
        Some(value) => match normalize_if_else(Some(value)) {
            Ok(items) => items,
            Err(error) => return Response::error("400 Bad Request", error),
        },
        None => current["ifElse"].as_array().cloned().unwrap_or_default(),
    };
    let convolution = match map.get("convolution") {
        None => current
            .get("convolution")
            .and_then(Value::as_str)
            .map(|value| Value::String(value.to_string()))
            .unwrap_or(Value::Null),
        Some(Value::Null) => Value::Null,
        Some(Value::String(path)) if path.trim().is_empty() => Value::Null,
        Some(Value::String(path)) => Value::String(path.trim().to_string()),
        Some(_) => return Response::error("400 Bad Request", "convolution must be a path string"),
    };

    let payload = json!({
        "preampDb": preamp_db,
        "bassDb": bass_db,
        "trebleDb": treble_db,
        "filters": filters,
        "graphicEq": graphic_eq,
        "delayMs": delay_ms,
        "channelCopy": channel_copy,
        "convolution": convolution,
        "ifElse": if_else,
        "balance": balance,
        "leftDampingDb": left_damping_db,
        "rightDampingDb": right_damping_db,
        "leftDelayUs": left_delay_us,
        "rightDelayUs": right_delay_us,
        "crossfeedMode": crossfeed_mode,
        "crossfeedStrength": crossfeed_strength,
        "stereoWidth": stereo_width,
        "autoPreamp": auto_preamp,
    });

    // The core validates before it writes, so a rejected chain never touches disk.
    if let Err(error) = core_result(&core_tuning::set_chain_json(root, &payload.to_string())) {
        return Response::error("400 Bad Request", error);
    }
    if let Some(enabled) = bool_at(&value, &["enabled"]) {
        if let Err(error) = core_result(&core_tuning::set_enabled_json(root, enabled)) {
            return Response::error("500 Internal Server Error", error);
        }
    }

    match (state_view(root), response_view(root)) {
        (Ok(state), Ok(response)) => Response::ok(json!({
            "ok": true,
            "state": state,
            "response": response,
        })),
        (Err(error), _) | (_, Err(error)) => Response::error("500 Internal Server Error", error),
    }
}

fn set_enabled(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let enabled = match bool_at(&value, &["enabled"]) {
        Some(enabled) => enabled,
        None => match state_view(root) {
            Ok(state) => !state
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            Err(error) => return Response::error("500 Internal Server Error", error),
        },
    };
    if let Err(error) = core_result(&core_tuning::set_enabled_json(root, enabled)) {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({ "ok": true, "state": state })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn reset(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let enabled = match bool_at(&value, &["enabled"]) {
        Some(enabled) => enabled,
        None => match state_view(root) {
            Ok(state) => state
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            Err(error) => return Response::error("500 Internal Server Error", error),
        },
    };
    if let Err(error) = core_result(&core_tuning::set_preset_json(root, enabled, "flat")) {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({ "ok": true, "state": state })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn list_presets(root: &Path) -> Response {
    let data = match core_data(root) {
        Ok(data) => data,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };
    let builtin: Vec<&str> = BUILTIN_PRESETS.to_vec();
    let user: Vec<String> = data
        .get("userPresets")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|name| name.to_string())
                .collect()
        })
        .unwrap_or_default();
    let items: Vec<Value> = builtin
        .iter()
        .map(|name| json!({ "name": name, "builtin": true }))
        .chain(
            user.iter()
                .map(|name| json!({ "name": name, "builtin": false })),
        )
        .collect();
    let all_names: Vec<String> = builtin
        .iter()
        .map(|name| name.to_string())
        .chain(user.iter().cloned())
        .collect();
    Response::ok(json!({
        "ok": true,
        "presets": all_names,
        "builtinPresets": builtin,
        "userPresets": user,
        "items": items,
    }))
}

fn save_or_apply_preset(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let name = string_at(&value, &["name", "preset"])
        .map(|name| name.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        return Response::error("400 Bad Request", "preset name is required");
    }
    let action = string_at(&value, &["action"])
        .unwrap_or_else(|| "save".to_string())
        .to_ascii_lowercase();
    let result = if action == "apply" {
        core_result(&core_tuning::apply_preset_json(root, &name))
    } else {
        let overwrite = bool_at(&value, &["overwrite"]).unwrap_or(false);
        core_result(&core_tuning::preset_save_json(root, &name, overwrite))
    };
    if let Err(error) = result {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({
            "ok": true,
            "state": state,
            "presets": list_presets_value(root),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn list_presets_value(root: &Path) -> Value {
    let response = list_presets(root);
    serde_json::from_str::<Value>(&response.body).unwrap_or(Value::Null)
}

fn meter_view(root: &Path) -> Response {
    match core_data_of(&core_tuning::meter_json(root)) {
        Ok(meter) => Response::ok(json!({ "ok": true, "meter": meter })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

// ---------------------------------------------------------------------------
// Global / Internal audio (VB-Cable loopback)
// ---------------------------------------------------------------------------

fn global_status(root: &Path) -> Response {
    match serde_json::to_value(core_global::status(root)) {
        Ok(mut value) => {
            value["ok"] = json!(true);
            Response::ok(value)
        }
        Err(error) => Response::error("500 Internal Server Error", error.to_string()),
    }
}

/// 退出应用 / 关闭全局模式的保险丝：停桥并把 Windows 默认播放设备切回物理扬声器。
///
/// 纯 quit 路径不经过调音窗口，所以 `app-electron` 的 `before-quit` 会以短超时
/// fire-and-forget 调一次这里；daemon 自己的优雅退出也走同一个函数。
fn global_restore(root: &Path) -> Response {
    match core_global::restore_default_output(root) {
        Ok(restored) => Response::ok(json!({ "ok": true, "restored": restored })),
        Err(error) => Response::json(
            "500 Internal Server Error",
            json!({ "ok": false, "code": "RESTORE_FAILED", "error": error }),
        ),
    }
}

fn global_mode(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let mode = string_at(&value, &["mode"])
        .map(|mode| mode.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let global = match mode.as_str() {
        "global" => true,
        "internal" => false,
        _ => {
            return Response::error("400 Bad Request", "mode must be internal or global")
        }
    };
    let output = string_at(&value, &["outputDevice", "output_device"])
        .filter(|output| !output.trim().is_empty());
    let buffer_profile = string_at(&value, &["bufferProfile", "buffer_profile"])
        .filter(|profile| !profile.trim().is_empty());
    if global {
        if let Some(reason) = core_mic::global_activation_conflict(root) {
            return Response::json(
                "409 Conflict",
                json!({
                    "ok": false,
                    "code": "CHANNEL_CONFLICT",
                    "channelConflict": true,
                    "channel_conflict": true,
                    "conflictReason": reason,
                    "conflict_reason": reason,
                }),
            );
        }
    }
    match core_global::set_mode(
        root,
        global,
        output.as_deref(),
        buffer_profile.as_deref(),
    ) {
        Ok(status) => match serde_json::to_value(status) {
            Ok(mut value) => {
                value["ok"] = json!(true);
                Response::ok(value)
            }
            Err(error) => Response::error("500 Internal Server Error", error.to_string()),
        },
        Err(error) => Response::json(
            if error.code == "VBCABLE_NOT_INSTALLED" {
                "409 Conflict"
            } else {
                "500 Internal Server Error"
            },
            json!({ "ok": false, "code": error.code, "error": error.error }),
        ),
    }
}

/// 把调音链当前状态里的滤波器压成引擎认识的 JSON（去掉 `on=false` 与面板专有字段）。
fn chain_filters(data: &Value) -> Vec<Value> {
    let Some(items) = data.get("filters").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !bool_at(item, &["on"]).unwrap_or(true) {
            continue;
        }
        let Some(kind) = string_at(item, &["kind"]) else {
            continue;
        };
        let Some(freq_hz) = number_at(item, &["freq_hz", "freqHz", "freq"]) else {
            continue;
        };
        let mut filter = Map::new();
        filter.insert("kind".into(), json!(kind));
        filter.insert("freq_hz".into(), json!(freq_hz));
        if let Some(gain_db) = number_at(item, &["gain_db", "gainDb", "gain"]) {
            filter.insert("gain_db".into(), json!(gain_db));
        }
        if let Some(q) = number_at(item, &["q"]) {
            filter.insert("q".into(), json!(q));
        }
        out.push(Value::Object(filter));
    }
    out
}

/// `POST /api/tuning/fr-predict`：耳机频响文件 + 当前 EQ 链 → 预测听到的偏差。
///
/// `eqDb` 是 DSP 链（可选带 preamp / bass / treble shelf）的合成响应，`headphoneDb`
/// 是耳机曲线在同一个 240 点对数频率轴上的插值，`predictedDb = headphoneDb + eqDb`。
fn fr_predict(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let text = match string_at(&value, &["frText", "fr_text", "text", "content"]) {
        Some(text) if !text.trim().is_empty() => text,
        _ => {
            return Response::error(
                "400 Bad Request",
                "frText is required (raw AutoEQ / REW frequency-response text)",
            )
        }
    };
    let include_preamp =
        bool_at(&value, &["includePreamp", "include_preamp"]).unwrap_or(true);
    let include_shelves =
        bool_at(&value, &["includeShelves", "include_shelves"]).unwrap_or(true);

    let headphone = tuning_engine::measure::parse_headphone_fr_txt(&text);
    if headphone.is_empty() {
        return Response::error(
            "400 Bad Request",
            "frText contains no usable frequency-response rows",
        );
    }

    let data = match core_data(root) {
        Ok(data) => data,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };
    let rate = data
        .get("response")
        .and_then(|response| response.get("sampleRate"))
        .and_then(Value::as_f64)
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .unwrap_or(DEFAULT_SAMPLE_RATE);

    let mut filters = chain_filters(&data);
    if include_shelves {
        let bass_db = data.get("bassDb").and_then(Value::as_f64).unwrap_or(0.0);
        if bass_db != 0.0 {
            filters.push(json!({ "kind": "low_shelf", "freq_hz": 120.0, "gain_db": bass_db }));
        }
        let treble_db = data.get("trebleDb").and_then(Value::as_f64).unwrap_or(0.0);
        if treble_db != 0.0 {
            filters.push(json!({
                "kind": "high_shelf", "freq_hz": 9_000.0, "gain_db": treble_db
            }));
        }
    }
    let preamp_db = if include_preamp {
        data.get("preampDb").and_then(Value::as_f64).unwrap_or(0.0)
    } else {
        0.0
    };
    let mut chain_config = Map::new();
    chain_config.insert("preamp_db".into(), json!(preamp_db));
    chain_config.insert("filters".into(), Value::Array(filters));
    if let Some(graphic_eq) = data
        .get("graphicEq")
        .and_then(Value::as_array)
        .filter(|bands| !bands.is_empty())
    {
        chain_config.insert("graphic_eq".into(), Value::Array(graphic_eq.clone()));
    }
    let chain_json = Value::Object(chain_config);
    let chain = match tuning_engine::config::ChainConfig::from_json(
        &chain_json.to_string(),
        rate,
    )
    .and_then(|config| tuning_engine::chain::Chain::build(&config, rate))
    {
        Ok(chain) => chain,
        Err(error) => {
            return Response::error(
                "500 Internal Server Error",
                format!("tuning chain is not buildable: {error}"),
            )
        }
    };

    let points_in = 240usize;
    let dsp_curve: Vec<(f32, f32)> = (0..points_in)
        .map(|index| {
            let freq = 20.0 * 1_000f64.powf(index as f64 / (points_in - 1) as f64);
            (freq as f32, chain.response_db(freq, rate) as f32)
        })
        .collect();
    let points: Vec<Value> = tuning_engine::measure::compute_predicted_curve(
        &dsp_curve,
        &headphone,
    )
    .into_iter()
    .map(|point| {
        json!({
            "freqHz": point.freq_hz,
            "headphoneDb": point.headphone_db,
            "eqDb": point.dsp_db,
            "predictedDb": point.combined_db,
        })
    })
    .collect();
    Response::ok(json!({ "ok": true, "points": points }))
}


fn vbcable_download(root: &Path) -> Response {
    let started = core_global::start_vbcable_download(root);
    Response::ok(json!({ "ok": true, "started": started }))
}

fn vbcable_progress(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "progress": core_global::download_progress(root) }))
}

fn vbcable_cancel() -> Response {
    let _ = core_global::cancel_vbcable_download();
    Response::ok(json!({ "ok": true, "cancelled": true }))
}

fn eapo_import(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let text = match string_at(&value, &["text"]) {
        Some(text) => text,
        None => return Response::error("400 Bad Request", "text is required"),
    };
    if let Err(error) = core_result(&core_tuning::eapo_import_json(root, &text)) {
        return Response::error("400 Bad Request", error);
    }
    match (state_view(root), response_view(root)) {
        (Ok(state), Ok(response)) => Response::ok(json!({
            "ok": true,
            "state": state,
            "response": response,
        })),
        (Err(error), _) | (_, Err(error)) => Response::error("500 Internal Server Error", error),
    }
}

fn eapo_export(root: &Path) -> Response {
    match core_data_of(&core_tuning::eapo_export_json(root)) {
        Ok(data) => Response::ok(json!({
            "ok": true,
            "text": data.get("text").and_then(Value::as_str).unwrap_or(""),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn apply_preset(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let name = match string_at(&value, &["name", "preset"]) {
        Some(name) if !name.trim().is_empty() => name,
        _ => return Response::error("400 Bad Request", "preset name is required"),
    };
    if let Err(error) = core_result(&core_tuning::apply_preset_json(root, name.trim())) {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({
            "ok": true,
            "state": state,
            "presets": list_presets_value(root),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn delete_preset(root: &Path, name: &str) -> Response {
    let name = name.trim();
    if name.is_empty() {
        return Response::error("400 Bad Request", "preset name is required");
    }
    if BUILTIN_PRESETS
        .iter()
        .any(|builtin| builtin.eq_ignore_ascii_case(name))
    {
        return Response::error("400 Bad Request", "built-in presets cannot be deleted");
    }
    if let Err(error) = core_result(&core_tuning::preset_delete_json(root, name)) {
        return Response::error("400 Bad Request", error);
    }
    match state_view(root) {
        Ok(state) => Response::ok(json!({
            "ok": true,
            "state": state,
            "presets": list_presets_value(root),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = &input[index + 1..index + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(value) => {
                        out.push(value);
                        index += 3;
                        continue;
                    }
                    Err(_) => out.push(bytes[index]),
                }
            }
            b'+' => out.push(b' '),
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// A1–A4：空间音效 / 麦克风 / 音效板 / 声纹 / 变声
// ---------------------------------------------------------------------------

fn value_or_bad_request(result: Result<Value, String>) -> Response {
    match result {
        Ok(value) => Response::ok(value),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

fn mic_config_route(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match core_mic::set_mic_config(root, &value) {
        core_mic::MicConfigOutcome::Applied(value) => Response::ok(value),
        core_mic::MicConfigOutcome::ChannelConflict(value) => Response::json("409 Conflict", value),
        core_mic::MicConfigOutcome::Invalid(error) => {
            Response::error("400 Bad Request", error)
        }
    }
}

fn soundboard_delete(root: &Path, sub: &str, target: &str, body: &[u8]) -> Response {
    let id = if let Some(rest) = sub.strip_prefix("clips/") {
        percent_decode(rest)
    } else if let Some(id) = query_param(target, "clipId")
        .or_else(|| query_param(target, "clip_id"))
        .or_else(|| query_param(target, "id"))
    {
        id
    } else {
        match body_json(body) {
            Ok(value) => value
                .get("clipId")
                .or_else(|| value.get("clip_id"))
                .or_else(|| value.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            Err(_) => String::new(),
        }
    };
    match core_mic::delete_soundboard_clip(root, &id) {
        Ok(value) => Response::ok(value),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    let mut parts = rest.splitn(2, '/');
    let action = parts.next().unwrap_or("");
    let sub = parts.next().unwrap_or("");
    match (method, action) {
        ("GET", "state") => match state_view(root) {
            Ok(state) => Response::ok(json!({ "ok": true, "state": state })),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ("POST", "state") => set_state(root, body),
        ("POST", "enabled") => set_enabled(root, body),
        ("POST", "reset") => reset(root, body),
        ("GET", "response") => {
            let _ = query_param(target, "channel");
            match response_view(root) {
                Ok(response) => {
                    let mut body = response;
                    body["ok"] = json!(true);
                    Response::ok(body)
                }
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ("GET", "meter") => meter_view(root),
        ("POST", "eapo") if sub == "import" => eapo_import(root, body),
        ("GET", "eapo") if sub == "export" => eapo_export(root),
        ("GET", "presets") => list_presets(root),
        ("POST", "presets") if sub == "apply" => apply_preset(root, body),
        ("POST", "presets") => save_or_apply_preset(root, body),
        ("DELETE", "presets") => delete_preset(root, &percent_decode(sub)),
        ("GET", "probe") => match probe_view(root) {
            Ok(probe) => {
                let mut body = probe.clone();
                body["ok"] = json!(true);
                body["probe"] = probe;
                Response::ok(body)
            }
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ("GET", "global") if sub == "status" => global_status(root),
        ("POST", "global") if sub == "mode" => global_mode(root, body),
        ("POST", "global") if sub == "restore" => global_restore(root),
        ("POST", "fr-predict") => fr_predict(root, body),
        ("POST", "vbcable") if sub == "download" => vbcable_download(root),
        ("GET", "vbcable") if sub == "progress" => vbcable_progress(root),
        ("POST", "vbcable") if sub == "cancel" => vbcable_cancel(),

        // ── A1 空间音效 ───────────────────────────────────────────────
        ("GET", "spatial") if sub == "presets" => Response::ok(core_mic::spatial_presets(root)),
        ("POST", "spatial") if sub == "config" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::set_spatial_config(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },

        // ── A2 麦克风链 + 音效板 ──────────────────────────────────────
        ("GET", "mic") if sub == "status" => Response::ok(core_mic::mic_status(root)),
        ("POST", "mic") if sub == "config" => mic_config_route(root, body),
        ("GET", "soundboard") if sub == "clips" => Response::ok(core_mic::soundboard_clips(root)),
        ("POST", "soundboard") if sub == "clips" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::add_soundboard_clip(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("DELETE", "soundboard") if sub == "clips" || sub.starts_with("clips/") => {
            soundboard_delete(root, sub, target, body)
        }
        ("POST", "soundboard") if sub == "play" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::play_soundboard_clip(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("POST", "soundboard") if sub == "stop" => Response::ok(core_mic::stop_soundboard(root)),

        // ── A3 主人物声纹 ─────────────────────────────────────────────
        ("GET", "voiceprint") if sub == "prompt" => Response::ok(core_mic::voiceprint_prompt()),
        ("POST", "voiceprint") if sub == "enroll/start" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::start_enroll(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("POST", "voiceprint") if sub == "enroll/finish" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::finish_enroll(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("DELETE", "voiceprint") if sub.is_empty() => {
            Response::ok(core_mic::delete_voiceprint(root))
        }
        ("GET", "voiceprint") if sub == "status" => Response::ok(core_mic::voiceprint_status(root)),
        ("POST", "voiceprint") if sub == "config" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::set_voiceprint_config(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },

        // ── A4 实时变声器 ─────────────────────────────────────────────
        ("GET", "voice-fx") if sub == "presets" => {
            Response::ok(core_mic::voice_fx_presets(root))
        }
        ("POST", "voice-fx") if sub == "config" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::set_voice_fx_config(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },

        _ => Response::error("404 Not Found", "unknown tuning action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    static TEST_ROOT: OnceLock<PathBuf> = OnceLock::new();
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn root() -> &'static Path {
        let path = TEST_ROOT.get_or_init(|| {
            let root = temporary_root("suite");
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            root
        });
        path.as_path()
    }

    fn locked_root() -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = dispatch(root(), "POST", "reset", "", b"{}");
        guard
    }

    fn body(response: &Response) -> Value {
        serde_json::from_str(&response.body).unwrap()
    }

    fn sample_filters() -> Value {
        json!([
            { "id": "b1", "kind": "peaking", "freqHz": 1000, "gainDb": 3, "q": 1, "on": true },
            { "id": "b2", "kind": "low_shelf", "freqHz": 120, "gainDb": 4, "q": 0.707, "on": true },
            { "id": "b3", "kind": "high_shelf", "freqHz": 9000, "gainDb": -2, "q": 0.707, "on": true }
        ])
    }

    #[test]
    fn state_round_trip_accepts_camel_and_snake_case() {
        let _guard = locked_root();
        let response = dispatch(
            root(),
            "POST",
            "state",
            "",
            br#"{
                "enabled": true,
                "preampDb": -2.5,
                "bass_db": 3.5,
                "trebleDb": 1.5,
                "delayMs": 25,
                "filters": [
                    { "id": "f1", "kind": "peaking", "freqHz": 250, "gainDb": 4, "q": 1.2, "on": true }
                ],
                "channelCopy": [{ "from": 0, "to": 1 }]
            }"#,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["state"]["enabled"], true);
        assert_eq!(payload["state"]["preampDb"], -2.5);
        assert_eq!(payload["state"]["bassDb"], 3.5);
        assert_eq!(payload["state"]["filters"][0]["kind"], "peaking");
        assert_eq!(payload["state"]["filters"][0]["freqHz"], 250.0);
        assert_eq!(payload["state"]["channelCopy"][0]["to"], 1);
        assert_eq!(payload["response"]["points"].as_array().unwrap().len(), 240);

        let fetched = body(&dispatch(root(), "GET", "state", "", b""));
        assert_eq!(fetched["state"]["preampDb"], -2.5);
        assert_eq!(fetched["state"]["trebleDb"], 1.5);
    }

    #[test]
    fn accepts_all_ten_engine_filter_kinds() {
        let _guard = locked_root();
        let filters = json!([
            { "id": "k1", "kind": "peaking", "freqHz": 1000, "gainDb": 3, "q": 1, "on": true },
            { "id": "k2", "kind": "low_shelf", "freqHz": 120, "gainDb": 3, "q": 0.707, "on": true },
            { "id": "k3", "kind": "high_shelf", "freqHz": 9000, "gainDb": -3, "q": 0.707, "on": true },
            { "id": "k4", "kind": "low_pass", "freqHz": 800, "q": 0.707, "on": true },
            { "id": "k5", "kind": "high_pass", "freqHz": 120, "q": 0.707, "on": true },
            { "id": "k6", "kind": "band_pass", "freqHz": 1500, "q": 1.4, "on": true },
            { "id": "k7", "kind": "notch", "freqHz": 60, "q": 8, "on": true },
            { "id": "k8", "kind": "all_pass", "freqHz": 500, "q": 0.8, "on": true },
            { "id": "k9", "kind": "low_pass_1", "freqHz": 4000, "on": true },
            { "id": "k10", "kind": "high_pass_1", "freqHz": 80, "on": true }
        ]);
        let response = dispatch(
            root(),
            "POST",
            "state",
            "",
            json!({ "filters": filters }).to_string().as_bytes(),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let state = body(&dispatch(root(), "GET", "state", "", b""));
        let kinds: Vec<String> = state["state"]["filters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|filter| filter["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ALL_KINDS.to_vec());
    }

    #[test]
    fn response_curve_is_240_log_points_with_peak() {
        let _guard = locked_root();
        let response = dispatch(
            root(),
            "POST",
            "state",
            "",
            json!({ "preampDb": -1.0, "filters": sample_filters() })
                .to_string()
                .as_bytes(),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let curve = body(&dispatch(root(), "GET", "response", "", b""));
        let points = curve["points"].as_array().unwrap();
        assert_eq!(points.len(), 240);
        let first = points.first().unwrap()["freqHz"].as_f64().unwrap();
        let last = points.last().unwrap()["freqHz"].as_f64().unwrap();
        assert!((first - 20.0).abs() < 0.1);
        assert!((last - 20_000.0).abs() < 1.0);
        assert!(curve["peakDb"].as_f64().unwrap().is_finite());
        assert_eq!(curve["sampleRate"], 48_000.0);
        assert_eq!(curve["channels"], 2);
    }

    #[test]
    fn preset_crud_lists_saves_applies_and_protects_builtins() {
        let _guard = locked_root();
        let saved = dispatch(
            root(),
            "POST",
            "presets",
            "",
            br#"{ "name": "Test Chain", "overwrite": true }"#,
        );
        assert_eq!(saved.status, "200 OK", "{}", saved.body);
        let listed = body(&dispatch(root(), "GET", "presets", "", b""));
        assert!(listed["presets"]
            .as_array()
            .unwrap()
            .contains(&json!("flat")));
        assert!(listed["userPresets"]
            .as_array()
            .unwrap()
            .contains(&json!("Test Chain")));

        let applied = dispatch(
            root(),
            "POST",
            "presets/apply",
            "",
            br#"{ "name": "Test Chain" }"#,
        );
        assert_eq!(applied.status, "200 OK", "{}", applied.body);
        assert_eq!(body(&applied)["state"]["preset"], "Test Chain");

        let deleted = dispatch(root(), "DELETE", "presets/Test%20Chain", "", b"");
        assert_eq!(deleted.status, "200 OK", "{}", deleted.body);
        let listed = body(&dispatch(root(), "GET", "presets", "", b""));
        assert!(!listed["userPresets"]
            .as_array()
            .unwrap()
            .contains(&json!("Test Chain")));

        let protected = dispatch(root(), "DELETE", "presets/flat", "", b"");
        assert_eq!(protected.status, "400 Bad Request");
    }

    #[test]
    fn invalid_ranges_are_rejected_with_a_reason() {
        let _guard = locked_root();
        let preamp = dispatch(root(), "POST", "state", "", br#"{ "preampDb": 100 }"#);
        assert_eq!(preamp.status, "400 Bad Request");
        let frequency = dispatch(
            root(),
            "POST",
            "state",
            "",
            br#"{ "filters": [{ "kind": "peaking", "freqHz": 25000, "gainDb": 2, "q": 1 }] }"#,
        );
        assert_eq!(frequency.status, "400 Bad Request");
        let gain = dispatch(
            root(),
            "POST",
            "state",
            "",
            br#"{ "filters": [{ "kind": "peaking", "freqHz": 1000, "gainDb": 31, "q": 1 }] }"#,
        );
        assert_eq!(gain.status, "400 Bad Request");
        let delay = dispatch(root(), "POST", "state", "", br#"{ "delayMs": 6000 }"#);
        assert_eq!(delay.status, "400 Bad Request");
        assert!(!body(&delay)["error"].as_str().unwrap().is_empty());
    }

    #[test]
    fn enabled_and_reset_keep_the_master_switch_clean() {
        let _guard = locked_root();
        let enabled = dispatch(root(), "POST", "enabled", "", br#"{ "enabled": true }"#);
        assert_eq!(enabled.status, "200 OK", "{}", enabled.body);
        assert_eq!(body(&enabled)["state"]["enabled"], true);

        let reset_response = dispatch(root(), "POST", "reset", "", br#"{ "enabled": true }"#);
        assert_eq!(reset_response.status, "200 OK", "{}", reset_response.body);
        let state = body(&reset_response);
        assert_eq!(state["state"]["enabled"], true);
        assert_eq!(state["state"]["preset"], "flat");

        let disabled = dispatch(root(), "POST", "enabled", "", br#"{ "enabled": false }"#);
        assert_eq!(body(&disabled)["state"]["enabled"], false);
    }

    #[test]
    fn probe_reports_engine_and_idle_fallback() {
        let _guard = locked_root();
        let probe = dispatch(root(), "GET", "probe", "", b"");
        assert_eq!(probe.status, "200 OK");
        let payload = body(&probe);
        assert_eq!(payload["engine"], "tuning-engine");
        assert_eq!(payload["sampleRate"], 48_000.0);
        assert_eq!(payload["channels"], 2);
        assert_eq!(payload["probe"]["engine"], "tuning-engine");
    }

    #[test]
    fn phase2_chain_fields_round_trip_and_validate() {
        let _guard = locked_root();
        let updated = dispatch(
            root(),
            "POST",
            "state",
            "",
            json!({
                "balance": -0.3,
                "leftDampingDb": -2.5,
                "right_damping_db": -1.0,
                "leftDelayUs": 200,
                "rightDelayUs": 60,
                "crossfeedMode": "jan_meier",
                "crossfeedStrength": 0.7,
                "stereoWidth": 1.35,
                "autoPreamp": true
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(updated.status, "200 OK", "{}", updated.body);
        let state = body(&updated);
        assert_eq!(state["state"]["balance"], -0.3);
        assert_eq!(state["state"]["leftDampingDb"], -2.5);
        assert_eq!(state["state"]["rightDampingDb"], -1.0);
        assert_eq!(state["state"]["leftDelayUs"], 200.0);
        assert_eq!(state["state"]["rightDelayUs"], 60.0);
        assert_eq!(state["state"]["crossfeedMode"], "jan_meier");
        assert_eq!(state["state"]["crossfeedStrength"], 0.7);
        assert_eq!(state["state"]["stereoWidth"], 1.35);
        assert_eq!(state["state"]["autoPreamp"], true);

        // 只带一个字段的补丁：其余八个保持原值
        let partial = dispatch(root(), "POST", "state", "", br#"{ "stereo_width": 0.8 }"#);
        assert_eq!(partial.status, "200 OK", "{}", partial.body);
        let state = body(&partial);
        assert_eq!(state["state"]["stereoWidth"], 0.8);
        assert_eq!(state["state"]["balance"], -0.3);
        assert_eq!(state["state"]["crossfeedMode"], "jan_meier");
        assert_eq!(state["state"]["autoPreamp"], true);

        // 越界 / 未知模式一律 400
        for bad in [
            r#"{ "balance": 1.5 }"#,
            r#"{ "leftDampingDb": 2.0 }"#,
            r#"{ "leftDelayUs": -1 }"#,
            r#"{ "crossfeedStrength": 1.5 }"#,
            r#"{ "stereoWidth": 2.5 }"#,
            r#"{ "crossfeedMode": "meier" }"#,
        ] {
            let rejected = dispatch(root(), "POST", "state", "", bad.as_bytes());
            assert_eq!(rejected.status, "400 Bad Request", "{bad} -> {}", rejected.body);
        }
        let after = body(&dispatch(root(), "GET", "state", "", b""));
        assert_eq!(after["state"]["stereoWidth"], 0.8, "被拒的补丁不能改动状态");
    }

    #[test]
    fn meter_route_returns_the_live_snapshot() {
        let _guard = locked_root();
        let meter = dispatch(root(), "GET", "meter", "", b"");
        assert_eq!(meter.status, "200 OK", "{}", meter.body);
        let payload = body(&meter);
        assert_eq!(payload["ok"], true);
        for key in [
            "peakL",
            "peakR",
            "rmsL",
            "rmsR",
            "peakDbL",
            "peakDbR",
            "rmsDbL",
            "rmsDbR",
            "clippedSamples",
            "autoPreampReductionDb",
        ] {
            assert!(payload["meter"].get(key).is_some(), "meter 缺字段 {key}");
        }
        assert!(payload["meter"]["peakL"].as_f64().is_some());
    }

    #[test]
    fn eapo_import_and_export_round_trip_through_the_routes() {
        let _guard = locked_root();
        let text = "Preamp: -5.5 dB\nFilter 1: ON PK Fc 1000 Hz Gain 2.5 dB Q 1.41\nFilter 2: ON HSC Fc 9000 Hz Gain -3.0 dB Q 0.71\nDelay: 4 ms\n";
        let imported = dispatch(
            root(),
            "POST",
            "eapo/import",
            "",
            json!({ "text": text }).to_string().as_bytes(),
        );
        assert_eq!(imported.status, "200 OK", "{}", imported.body);
        let payload = body(&imported);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["state"]["preset"], "custom");
        assert_eq!(payload["state"]["preampDb"], -5.5);
        assert_eq!(payload["state"]["filters"].as_array().unwrap().len(), 2);
        assert_eq!(payload["state"]["filters"][1]["kind"], "high_shelf");
        assert_eq!(payload["state"]["delayMs"], 4.0);
        assert_eq!(payload["response"]["points"].as_array().unwrap().len(), 240);

        let exported = dispatch(root(), "GET", "eapo/export", "", b"");
        assert_eq!(exported.status, "200 OK", "{}", exported.body);
        let payload = body(&exported);
        assert_eq!(payload["ok"], true);
        let out = payload["text"].as_str().unwrap();
        assert!(out.starts_with("Preamp: -5.5 dB"), "{out}");
        assert!(out.contains("Filter 1: ON PK Fc 1000 Hz"), "{out}");
        assert!(out.contains("Delay: 4 ms"), "{out}");

        // 缺 text / 解析失败都要 400
        let missing = dispatch(root(), "POST", "eapo/import", "", br#"{}"#);
        assert_eq!(missing.status, "400 Bad Request");
        let broken = dispatch(
            root(),
            "POST",
            "eapo/import",
            "",
            json!({ "text": "Bogus: 1\n" }).to_string().as_bytes(),
        );
        assert_eq!(broken.status, "400 Bad Request", "{}", broken.body);
        let state = body(&dispatch(root(), "GET", "state", "", b""));
        assert_eq!(state["state"]["preampDb"], -5.5, "失败的导入不能改动状态");
    }

    #[test]
    fn global_restore_route_is_idempotent_and_reports_restored_flag() {
        let _guard = locked_root();
        // 没有接管记录时 restore 是 200 + restored=false（不是错误）。
        let response = dispatch(root(), "POST", "global/restore", "", b"");
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["restored"], false);

        // 再调一次：幂等，仍然 200 且 restored 仍为 false。
        let again = dispatch(root(), "POST", "global/restore", "", b"");
        assert_eq!(again.status, "200 OK", "{}", again.body);
        assert_eq!(body(&again)["restored"], false);
    }

    #[test]
    fn startup_recovery_is_skipped_when_global_mode_is_still_active() {
        let _guard = locked_root();
        // 音频模式是 internal 且没有接管记录：启动自愈什么都不做。
        let _ = dispatch(root(), "POST", "global/mode", "", br#"{ "mode": "internal" }"#);
        assert!(!lunac_core::global_audio::recover_default_output_on_startup(root()));
    }

    #[test]
    fn global_status_reports_mode_devices_and_cable_flags() {
        let _guard = locked_root();
        let response = dispatch(root(), "GET", "global/status", "", b"");
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["mode"], "internal");
        assert_eq!(payload["running"], false);
        assert!(payload["outputDevices"].is_array(), "{}", response.body);
        assert!(payload.get("vbcableInstalled").is_some());
        assert!(payload.get("cableInputName").is_some());
        assert!(payload.get("cableOutputName").is_some());
        assert!(payload.get("selectedOutput").is_some());
        assert!(payload.get("error").is_some());
        // 输出列表里绝不能出现会形成回环的 VB-Audio 播放端点。
        for device in payload["outputDevices"].as_array().unwrap() {
            let name = device["name"].as_str().unwrap_or("");
            assert!(
                !lunac_core::global_audio::is_vbcable_output(name),
                "CABLE Input 不能出现在可选输出里：{name}"
            );
            assert!(device.get("id").is_some());
            assert!(device.get("isDefault").is_some());
        }
    }

    #[test]
    fn global_mode_without_vbcable_returns_409() {
        let _guard = locked_root();
        // 强制「没装」：无论测试机是否真的装了 VB-Cable，这条分支都必须确定性地跑到。
        std::env::set_var("LUNAC_VBCABLE_FORCE_ABSENT", "1");
        let status = body(&dispatch(root(), "GET", "global/status", "", b""));
        let response = dispatch(
            root(),
            "POST",
            "global/mode",
            "",
            br#"{ "mode": "global", "outputDevice": "Speakers" }"#,
        );
        std::env::remove_var("LUNAC_VBCABLE_FORCE_ABSENT");
        assert_eq!(status["vbcableInstalled"], false);
        assert_eq!(response.status, "409 Conflict", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], false);
        assert_eq!(payload["code"], "VBCABLE_NOT_INSTALLED");
        assert!(!payload["error"].as_str().unwrap_or("").is_empty());
    }

    #[test]
    fn global_mode_switches_back_to_internal() {
        let _guard = locked_root();
        let response = dispatch(
            root(),
            "POST",
            "global/mode",
            "",
            br#"{ "mode": "internal" }"#,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["mode"], "internal");
        assert_eq!(payload["running"], false);
        // 非法的 mode 必须 400，且不能改状态。
        let bad = dispatch(root(), "POST", "global/mode", "", br#"{ "mode": "nope" }"#);
        assert_eq!(bad.status, "400 Bad Request", "{}", bad.body);
        let after = body(&dispatch(root(), "GET", "global/status", "", b""));
        assert_eq!(after["mode"], "internal");
    }

    #[test]
    fn global_mode_forwards_buffer_profile_and_status_telemetry_fields() {
        let _guard = locked_root();
        let response = dispatch(
            root(),
            "POST",
            "global/mode",
            "",
            br#"{ "mode": "internal", "bufferProfile": "low-latency" }"#,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["bufferProfile"], "low_latency");
        for key in [
            "latencyMs",
            "underrunCount",
            "inputSampleRate",
            "outputSampleRate",
        ] {
            assert!(payload.get(key).is_some(), "global status 缺字段 {key}");
        }

        // 档位必须持久化：下一次 GET 仍然看得到。
        let fetched = body(&dispatch(root(), "GET", "global/status", "", b""));
        assert_eq!(fetched["bufferProfile"], "low_latency");

        // 未知档位规范化成 standard（snake_case 入参同样认）。
        let normalized = dispatch(
            root(),
            "POST",
            "global/mode",
            "",
            br#"{ "mode": "internal", "buffer_profile": "turbo" }"#,
        );
        assert_eq!(normalized.status, "200 OK", "{}", normalized.body);
        assert_eq!(body(&normalized)["bufferProfile"], "standard");

        // 收尾：恢复默认档位，避免影响共享状态上的其它用例。
        let _ = dispatch(
            root(),
            "POST",
            "global/mode",
            "",
            br#"{ "mode": "internal", "bufferProfile": "standard" }"#,
        );
    }

    #[test]
    fn fr_predict_returns_headphone_eq_and_predicted_columns() {
        let _guard = locked_root();
        let chain = dispatch(
            root(),
            "POST",
            "state",
            "",
            json!({
                "preampDb": -3.0,
                "filters": [
                    { "kind": "peaking", "freqHz": 1000, "gainDb": 6, "q": 1.0, "on": true }
                ]
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(chain.status, "200 OK", "{}", chain.body);

        let fr_text = "# AutoEQ style\n20 0\n1000 3\n20000 -2\n";
        let response = dispatch(
            root(),
            "POST",
            "fr-predict",
            "",
            json!({ "frText": fr_text, "includePreamp": true, "includeShelves": true })
                .to_string()
                .as_bytes(),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let payload = body(&response);
        assert_eq!(payload["ok"], true);
        let points = payload["points"].as_array().unwrap();
        assert_eq!(points.len(), 240);
        assert!((points[0]["freqHz"].as_f64().unwrap() - 20.0).abs() < 0.01);
        assert!((points[239]["freqHz"].as_f64().unwrap() - 20_000.0).abs() < 1.0);

        let at_1k = points
            .iter()
            .min_by(|a, b| {
                let da = (a["freqHz"].as_f64().unwrap() - 1000.0).abs();
                let db = (b["freqHz"].as_f64().unwrap() - 1000.0).abs();
                da.partial_cmp(&db).unwrap()
            })
            .unwrap();
        let headphone = at_1k["headphoneDb"].as_f64().unwrap();
        let eq = at_1k["eqDb"].as_f64().unwrap();
        let predicted = at_1k["predictedDb"].as_f64().unwrap();
        assert!((headphone - 3.0).abs() < 0.01, "headphoneDb={headphone}");
        assert!((eq - 3.0).abs() < 0.25, "eqDb={eq}");
        assert!((predicted - (headphone + eq)).abs() < 1e-4);

        // 省略 preamp：整条 EQ 曲线整体下移约 3dB；snake_case 入参也认。
        let no_preamp = dispatch(
            root(),
            "POST",
            "fr-predict",
            "",
            json!({
                "fr_text": fr_text,
                "include_preamp": false,
                "include_shelves": false
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(no_preamp.status, "200 OK", "{}", no_preamp.body);
        let payload = body(&no_preamp);
        let points = payload["points"].as_array().unwrap();
        assert_eq!(points.len(), 240);
        let first_eq = points[0]["eqDb"].as_f64().unwrap();
        assert!(first_eq.abs() < 0.1, "20Hz 无 preamp 应接近 0dB：{first_eq}");

        // 空 / 全是注释的文件没有可用行 ⇒ 400。
        let empty = dispatch(
            root(),
            "POST",
            "fr-predict",
            "",
            json!({ "frText": "# only comments\n" }).to_string().as_bytes(),
        );
        assert_eq!(empty.status, "400 Bad Request", "{}", empty.body);
    }

    #[test]
    fn vbcable_progress_and_cancel_routes_are_available() {
        let _guard = locked_root();
        let progress = body(&dispatch(root(), "GET", "vbcable/progress", "", b""));
        assert_eq!(progress["ok"], true);
        let snapshot = &progress["progress"];
        for key in [
            "active",
            "stage",
            "fileName",
            "downloadedBytes",
            "totalBytes",
            "percent",
            "speedBytesPerSec",
            "vbcableInstalled",
            "error",
        ] {
            assert!(snapshot.get(key).is_some(), "progress missing field {key}");
        }
        assert!(snapshot["stage"].as_str().is_some());
        assert!(snapshot["fileName"].as_str().is_some());

        let cancelled = body(&dispatch(root(), "POST", "vbcable/cancel", "", b""));
        assert_eq!(cancelled["ok"], true);
        assert_eq!(cancelled["cancelled"], true);
    }

    #[test]
    fn vbcable_name_matching_is_case_insensitive() {
        use lunac_core::global_audio::{is_vbcable_input, is_vbcable_output};
        assert!(is_vbcable_output("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_vbcable_output("cable input"));
        assert!(is_vbcable_output("VB-AUDIO Virtual Cable"));
        assert!(!is_vbcable_output("Speakers (Realtek High Definition Audio)"));

        assert!(is_vbcable_input("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(is_vbcable_input("cable OUTPUT"));
        assert!(is_vbcable_input("VB-Audio Virtual Cable"));
        assert!(!is_vbcable_input("Microphone (Realtek High Definition Audio)"));
    }

    #[test]
    fn phase4_spatial_mic_soundboard_voiceprint_and_voice_fx_routes_are_wired() {
        let _guard = locked_root();

        let presets = dispatch(root(), "GET", "spatial/presets", "", b"");
        assert_eq!(presets.status, "200 OK", "{}", presets.body);
        assert!(body(&presets)["presets"].as_array().unwrap().len() >= 3);

        let spatial = dispatch(
            root(),
            "POST",
            "spatial/config",
            "",
            br#"{ "enabled": true, "mode": "native_71", "presetId": "cinema_71", "wetDry": 0.7 }"#,
        );
        assert_eq!(spatial.status, "200 OK", "{}", spatial.body);

        let mic = dispatch(root(), "GET", "mic/status", "", b"");
        assert_eq!(mic.status, "200 OK", "{}", mic.body);
        assert!(body(&mic).get("channelConflict").is_some());

        let mic_config = dispatch(
            root(),
            "POST",
            "mic/config",
            "",
            br#"{ "enabled": false, "denoiseLevel": "rnnoise", "noiseGateDb": -42, "gainDb": 2 }"#,
        );
        assert_eq!(mic_config.status, "200 OK", "{}", mic_config.body);

        let clip_file = root().join("phase4-sfx.wav");
        std::fs::write(&clip_file, b"RIFF").unwrap();
        let clip_body = json!({
            "name": "测试音效",
            "path": clip_file.to_string_lossy(),
            "monitorLocal": false,
            "sendToMic": false,
        })
        .to_string();
        let added = dispatch(
            root(),
            "POST",
            "soundboard/clips",
            "",
            clip_body.as_bytes(),
        );
        assert_eq!(added.status, "200 OK", "{}", added.body);
        let clip_id = body(&added)["clip"]["id"].as_str().unwrap().to_string();

        let play_body = json!({
            "clipId": clip_id,
            "monitorLocal": false,
            "sendToMic": false,
        })
        .to_string();
        let played = dispatch(
            root(),
            "POST",
            "soundboard/play",
            "",
            play_body.as_bytes(),
        );
        assert_eq!(played.status, "200 OK", "{}", played.body);
        let stopped = dispatch(root(), "POST", "soundboard/stop", "", b"{}");
        assert_eq!(stopped.status, "200 OK", "{}", stopped.body);

        let delete_path = format!("soundboard/clips/{clip_id}");
        let deleted = dispatch(root(), "DELETE", &delete_path, "", b"");
        assert_eq!(deleted.status, "200 OK", "{}", deleted.body);

        let prompt = dispatch(root(), "GET", "voiceprint/prompt", "", b"");
        assert_eq!(prompt.status, "200 OK", "{}", prompt.body);
        assert_eq!(body(&prompt)["sentences"].as_array().unwrap().len(), 3);

        let started = dispatch(
            root(),
            "POST",
            "voiceprint/enroll/start",
            "",
            br#"{ "simulated": true }"#,
        );
        assert_eq!(started.status, "200 OK", "{}", started.body);
        let finished = dispatch(
            root(),
            "POST",
            "voiceprint/enroll/finish",
            "",
            b"{}",
        );
        assert_eq!(finished.status, "200 OK", "{}", finished.body);
        assert_eq!(body(&finished)["enrolled"], true);

        let status = dispatch(root(), "GET", "voiceprint/status", "", b"");
        assert_eq!(status.status, "200 OK", "{}", status.body);
        assert_eq!(body(&status)["enrolled"], true);

        let vp_config = dispatch(
            root(),
            "POST",
            "voiceprint/config",
            "",
            br#"{ "enabled": true, "mode": "tse", "threshold": 0.6 }"#,
        );
        assert_eq!(vp_config.status, "200 OK", "{}", vp_config.body);

        let cleared = dispatch(root(), "DELETE", "voiceprint", "", b"");
        assert_eq!(cleared.status, "200 OK", "{}", cleared.body);
        assert_eq!(body(&cleared)["enrolled"], false);

        let fx_presets = dispatch(root(), "GET", "voice-fx/presets", "", b"");
        assert_eq!(fx_presets.status, "200 OK", "{}", fx_presets.body);
        assert!(body(&fx_presets)["presets"].as_array().unwrap().len() >= 7);

        let fx_config = dispatch(
            root(),
            "POST",
            "voice-fx/config",
            "",
            br#"{ "enabled": true, "preset": "robot", "pitchSemitones": 0, "formantShift": 0, "mix": 0.8, "monitorLocal": false }"#,
        );
        assert_eq!(fx_config.status, "200 OK", "{}", fx_config.body);
    }
}
