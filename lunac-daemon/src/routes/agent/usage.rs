//! Per-turn usage accounting from agent `result` frames.

use super::*;

/// 从 `usage` 对象里按候选键名取计数（缺键 / 非数字都当没有）。
pub(super) fn usage_count(usage: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| {
        let value = usage.get(*key)?;
        value
            .as_u64()
            .or_else(|| value.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64))
    })
}

/// 嵌套用量明细（OpenAI 的 `prompt_tokens_details.cached_tokens` /
/// `completion_tokens_details.reasoning_tokens`）。
pub(super) fn usage_count_nested(usage: &Value, group: &str, key: &str) -> Option<u64> {
    usage.get(group)?.get(key)?.as_u64()
}

/// 当前激活模型的模型名（`ai.json` → `savedModels[activeModelId].model`）。
pub(super) fn active_model_name(root: &Path) -> String {
    let snapshot = agent::models_snapshot(root);
    let active_id = snapshot
        .get("activeModelId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let from_list = snapshot
        .get("savedModels")
        .and_then(Value::as_array)
        .and_then(|models| {
            models
                .iter()
                .find(|model| {
                    model.get("id").and_then(Value::as_str).unwrap_or("") == active_id
                })
                .and_then(|model| model.get("model").and_then(Value::as_str))
                .map(str::to_string)
        })
        .unwrap_or_default();
    if !from_list.trim().is_empty() {
        return from_list;
    }
    snapshot
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Batch 2 / 用量：把一帧 `result` 折成 `usage::UsageRecord` 的 JSON 形状。
///
/// 字段名必须与 `lunac_core::usage::UsageRecord`（`rename_all = "camelCase"`）
/// 逐字一致：`ts` / `model` / `sessionId` / `source` / `input` / `output` /
/// `cacheRead` / `cacheCreate` / `requests[{in,read,create,out}]`。
///
/// 三种 `usage` 口径都要认：
/// - Anthropic：`input_tokens` **不含**缓存（`cache_read_input_tokens` /
///   `cache_creation_input_tokens` 单列）；
/// - OpenAI：`prompt_tokens` **含**缓存（要从 `prompt_tokens_details.cached_tokens`
///   里减出来），输出走 `completion_tokens`；
/// - 一切都没有：返回 `None`，压根不写账本行。
pub(super) fn usage_record_from_result(root: &Path, slot: &str, value: &Value) -> Option<Value> {
    let usage = value.get("usage")?;
    if !usage.is_object() {
        return None;
    }
    let cache_read = usage_count(
        usage,
        &[
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cache_read_tokens",
            "cacheRead",
        ],
    )
    .or_else(|| usage_count_nested(usage, "prompt_tokens_details", "cached_tokens"))
    .or_else(|| usage_count_nested(usage, "input_tokens_details", "cached_tokens"))
    .unwrap_or(0);
    let cache_create = usage_count(
        usage,
        &[
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_write_tokens",
            "cacheCreate",
        ],
    )
    .unwrap_or(0);
    let explicit_input = usage_count(usage, &["input_tokens", "inputTokens"]);
    let prompt = usage_count(usage, &["prompt_tokens", "promptTokens"]);
    // Anthropic 的 `input_tokens` 已经是「未命中缓存的输入」；OpenAI 的
    // `prompt_tokens` 把缓存命中的也算在内，必须减掉，否则输入与缓存会双计。
    let input = match (explicit_input, prompt) {
        (Some(value), _) => value,
        (None, Some(value)) => value.saturating_sub(cache_read + cache_create),
        (None, None) => 0,
    };
    let reasoning = usage_count(usage, &["reasoning_tokens", "reasoningTokens"])
        .or_else(|| usage_count_nested(usage, "completion_tokens_details", "reasoning_tokens"))
        .unwrap_or(0);
    let output = usage_count(
        usage,
        &[
            "output_tokens",
            "outputTokens",
            "completion_tokens",
            "completionTokens",
        ],
    )
    .unwrap_or_else(|| reasoning);
    if input + output + cache_read + cache_create == 0 {
        return None;
    }
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| {
            value
                .get("message")
                .and_then(|message| message.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| active_model_name(root));
    let session_id = value
        .get("session_id")
        .or_else(|| value.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| bound_session_id(slot))
        .unwrap_or_default();
    let source = if slot == agent::SLOT_PET { "pet" } else { "" };
    Some(json!({
        "ts": now_millis(),
        "model": model,
        "sessionId": session_id,
        "source": source,
        "input": input,
        "output": output,
        "cacheRead": cache_read,
        "cacheCreate": cache_create,
        "requests": [{ "in": input, "read": cache_read, "create": cache_create, "out": output }],
    }))
}

/// 把一帧 `result` 的用量追加进当日账本（`usage-<YYYY-MM-DD>.jsonl`）。
pub(super) fn record_turn_usage(root: &Path, slot: &str, value: &Value) {
    let Some(record) = usage_record_from_result(root, slot, value) else {
        return;
    };
    if let Err(error) = lunac_core::usage::append(root, &local_today(), &record) {
        eprintln!("[lunac-daemon] usage append failed ({slot}): {error}");
    }
}
