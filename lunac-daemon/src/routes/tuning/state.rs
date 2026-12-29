//! 状态变更：`POST state` / `enabled` / `reset` 的补丁合并与校验。

use super::*;

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

pub(super) fn merged_number(
    map: &Map<String, Value>,
    keys: &[&str],
    fallback: f64,
) -> Result<f64, String> {
    match keys.iter().find_map(|key| map.get(*key)) {
        None | Some(Value::Null) => Ok(fallback),
        Some(value) => value
            .as_f64()
            .ok_or_else(|| format!("{} must be a number", keys[0])),
    }
}

/// 这一组键里有没有任何一个真的出现在 patch 里（`null` 不算：那是「保持原值」）。
pub(super) fn provided(map: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| matches!(map.get(*key), Some(value) if !value.is_null()))
}

/// Phase 2 的数值字段：取当前状态里的值作缺省，于是一个只带 `balance` 的补丁
/// 不会把 crossfeed / width 一起拨回中性。
pub(super) fn patch_number(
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

pub(super) fn patch_crossfeed_mode(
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

pub(super) fn patch_bool(
    map: &Map<String, Value>,
    keys: &[&str],
    current: &Value,
    view_key: &str,
) -> Result<bool, String> {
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

pub(super) fn set_state(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn set_enabled(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn reset(root: &Path, body: &[u8]) -> Response {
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
