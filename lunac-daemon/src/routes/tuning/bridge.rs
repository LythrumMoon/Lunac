//! 核心桥接与共享小工具：`lunac_core::tuning` 的 JSON 信封解包、容错字段读取、
//! 通道名解析、URL 解码与「校验失败即 400」助手。

use super::*;

// ---------------------------------------------------------------------------
// Core bridge
// ---------------------------------------------------------------------------

pub(super) fn core_data(root: &Path) -> Result<Value, String> {
    core_data_of(&core_tuning::get_json(root))
}

pub(super) fn core_data_of(raw: &str) -> Result<Value, String> {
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

pub(super) fn core_result(raw: &str) -> Result<Value, String> {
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

pub(super) fn number_at(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_f64))
}

pub(super) fn bool_at(value: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_bool))
}

pub(super) fn string_at(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(|text| text.to_string())
}

pub(super) fn channel_index(value: &Value) -> Option<usize> {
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

pub(super) fn clamp_channel(value: usize) -> usize {
    value.min(31)
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

pub(super) fn percent_decode(input: &str) -> String {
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

pub(super) fn value_or_bad_request(result: Result<Value, String>) -> Response {
    match result {
        Ok(value) => Response::ok(value),
        Err(error) => Response::error("400 Bad Request", error),
    }
}
