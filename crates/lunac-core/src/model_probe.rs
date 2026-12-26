//! Lightweight model connectivity probe used by the AI settings modal.
//!
//! The settings window calls `POST /api/ai/models/test` with the draft model
//! fields. This module validates the base URL, sends a short `GET {base}/models`
//! request (falling back to a one-token chat completion when the provider does
//! not expose `/models`) and maps the outcome to a stable, human-readable
//! category so the UI never has to interpret raw HTTP errors.
//!
//! No credential is ever echoed back. The probe is deliberately cheap: an 8s
//! timeout and at most one fallback request.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub const PROBE_TIMEOUT_MS: u64 = 8_000;

/// Stable categories consumed by the renderer.
pub const CATEGORY_OK: &str = "ok";
pub const CATEGORY_INVALID_URL: &str = "invalid_url";
pub const CATEGORY_AUTH_FAILED: &str = "auth_failed";
pub const CATEGORY_UNREACHABLE: &str = "unreachable";
pub const CATEGORY_TIMEOUT: &str = "timeout";
pub const CATEGORY_INVALID_MODEL: &str = "invalid_model";
pub const CATEGORY_RATE_LIMITED: &str = "rate_limited";
pub const CATEGORY_SERVER_ERROR: &str = "server_error";
pub const CATEGORY_REQUEST_FAILED: &str = "request_failed";

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn normalize_base(raw: &str) -> String {
    let mut base = raw.trim().trim_end_matches('/').to_string();
    // Anthropic's REST API lives under `/v1`; the preset stores the bare host.
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("api.anthropic.com") {
        base.push_str("/v1");
    }
    base
}

fn models_endpoint(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.to_ascii_lowercase().ends_with("/models") {
        base.to_string()
    } else {
        format!("{base}/models")
    }
}

fn chat_endpoint(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.to_ascii_lowercase().ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

/// Anthropic 的补全端点：`{base}/v1/messages`（`base` 可能已带 `/v1`）。
fn messages_endpoint(base: &str) -> String {
    let base = base.trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/messages") {
        base.to_string()
    } else if lower.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

/// 最后一个路径段是不是版本号（`v1` / `v4` / `v1beta` 之类）。
fn ends_with_version_segment(base: &str) -> bool {
    let last = base.rsplit('/').next().unwrap_or("");
    let lower = last.to_ascii_lowercase();
    let mut chars = lower.chars();
    matches!(chars.next(), Some('v')) && chars.next().is_some_and(|c| c.is_ascii_digit())
}

/// 规范化 Anthropic 的 `/v1/messages` 端点（价格表更新等内部请求共用）。
///
/// 先剥掉末尾已存在的 `/messages` 再拼一次 —— 裸拼 `{base}/v1/messages` 遇到
/// `.../v1/messages` 这类 base 会拼出 `.../v1/messages/v1/messages`（上游一律 400/404）。
pub(crate) fn anthropic_messages_endpoint(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    let stripped = match trimmed.to_ascii_lowercase().strip_suffix("/messages") {
        Some(_) => &trimmed[..trimmed.len() - "/messages".len()],
        None => trimmed,
    };
    let stripped = stripped.trim_end_matches('/');
    if stripped.to_ascii_lowercase().ends_with("/v1") {
        format!("{stripped}/messages")
    } else {
        format!("{stripped}/v1/messages")
    }
}

/// 规范化 OpenAI 兼容的 `/v1/chat/completions` 端点。
///
/// 已带 `/chat/completions` ⇒ 原样；已带版本段（`/v1`、`/api/paas/v4` 之类）
/// ⇒ 只补 `/chat/completions`；裸 host ⇒ 补 `/v1/chat/completions`。
pub(crate) fn openai_chat_endpoint(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with("/chat/completions") {
        return trimmed.to_string();
    }
    let versioned =
        ends_with_version_segment(trimmed) || lower.ends_with("/v1") || lower.contains("/v1/");
    if versioned {
        format!("{trimmed}/chat/completions")
    } else {
        format!("{trimmed}/v1/chat/completions")
    }
}

/// 内部请求（价格表更新等）用的端点 + 协议判定：`(endpoint, is_anthropic)`。
///
/// 协议以**当前激活模型**的 `provider` / `url` 为准，`explicit_protocol` 是
/// `ai.json` 里显式写的 `protocol`（可空）。口径与 `routes/chat.rs` 的双协议一致：
/// `protocol == "anthropic"`、`provider` 含 `anthropic`/`claude`，或 url 含
/// `anthropic` / `/messages`。
pub(crate) fn pricing_endpoint(
    config: &crate::agent::AiConfig,
    explicit_protocol: &str,
) -> (String, bool) {
    let active = config
        .saved_models
        .iter()
        .find(|m| !config.active_model_id.is_empty() && m.id == config.active_model_id)
        .or_else(|| config.saved_models.first());
    let pick = |value: &str, fallback: &str| {
        let value = value.trim();
        if value.is_empty() {
            fallback.trim().to_string()
        } else {
            value.to_string()
        }
    };
    let provider = active
        .map(|m| pick(&m.provider, &config.provider))
        .unwrap_or_else(|| config.provider.trim().to_string());
    let url = active
        .map(|m| pick(&m.url, &config.url))
        .unwrap_or_else(|| config.url.trim().to_string());
    let lower_url = url.to_ascii_lowercase();
    let probe = json!({
        "provider": provider,
        "url": url,
        "protocol": explicit_protocol.trim().to_ascii_lowercase(),
    });
    let anthropic = is_anthropic_protocol(&probe) || lower_url.contains("/messages");
    let base = if url.is_empty() {
        config.url.trim().to_string()
    } else {
        url
    };
    let base = base.trim();
    if base.is_empty() {
        return (String::new(), anthropic);
    }
    if anthropic {
        (anthropic_messages_endpoint(base), true)
    } else {
        (openai_chat_endpoint(base), false)
    }
}

/// 两种响应形状统一取文本：OpenAI `choices[0].message.content` 与 Anthropic `content[].text`。
pub(crate) fn reply_text(payload: &Value) -> Option<String> {
    extract_completion_text(payload)
}

/// 判定这只模型是否走 Anthropic `/v1/messages` 协议：`provider` 含
/// `anthropic` / `claude`、显式 `protocol == "anthropic"`，或 `url` 含 `anthropic`。
pub fn is_anthropic_protocol(input: &Value) -> bool {
    let provider = text(input, "provider").to_ascii_lowercase();
    let protocol = text(input, "protocol").to_ascii_lowercase();
    let url = text(input, "url").to_ascii_lowercase();
    provider.contains("anthropic")
        || provider.contains("claude")
        || protocol == "anthropic"
        || url.contains("anthropic")
}

/// 从 `/v1/models`（或本地引擎 `/props`、`/api/show`）响应 JSON 中提取指定模型的上下文上限。
pub fn extract_context_window(body: &Value, target_model: &str) -> Option<u64> {
    let pick_limit = |obj: &Value| -> Option<u64> {
        for key in [
            "context_length",
            "max_context_length",
            "max_model_len",
            "context_window",
            "contextWindow",
            "input_token_limit",
            "inputTokenLimit",
            "n_ctx",
        ] {
            if let Some(n) = obj.get(key).and_then(Value::as_u64).filter(|&v| v >= 4_096) {
                return Some(n);
            }
        }
        if let Some(n) = obj
            .get("limit")
            .and_then(|l| l.get("context"))
            .and_then(Value::as_u64)
            .filter(|&v| v >= 4_096)
        {
            return Some(n);
        }
        None
    };

    if let Some(n) = pick_limit(body) {
        return Some(n);
    }
    let items = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.get("models").and_then(Value::as_array))?;
    let target = target_model.trim().to_ascii_lowercase();
    for item in items {
        let id = item
            .get("id")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !target.is_empty() && (id == target || id.ends_with(&format!("/{target}"))) {
            if let Some(n) = pick_limit(item) {
                return Some(n);
            }
        }
    }
    None
}

fn result_with_context(
    ok: bool,
    latency: Duration,
    category: &str,
    message: impl Into<String>,
    context_window: Option<u64>,
) -> Value {
    let mut out = result(ok, latency, category, message);
    if let Some(n) = context_window {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("contextWindow".to_string(), json!(n));
        }
    }
    out
}

fn result(ok: bool, latency: Duration, category: &str, message: impl Into<String>) -> Value {
    json!({
        "ok": ok,
        "latencyMs": latency.as_millis() as u64,
        "category": category,
        "message": message.into(),
    })
}

fn validate_url(raw: &str) -> Result<String, Value> {
    if raw.trim().is_empty() {
        return Err(result(
            false,
            Duration::ZERO,
            CATEGORY_INVALID_URL,
            "接口地址为空",
        ));
    }
    let parsed = match reqwest::Url::parse(raw.trim()) {
        Ok(url) => url,
        Err(_) => {
            return Err(result(
                false,
                Duration::ZERO,
                CATEGORY_INVALID_URL,
                "接口地址格式不正确",
            ))
        }
    };
    match parsed.scheme() {
        "http" | "https" => {}
        _ => {
            return Err(result(
                false,
                Duration::ZERO,
                CATEGORY_INVALID_URL,
                "接口地址必须是 http 或 https",
            ))
        }
    }
    if parsed.host_str().map(str::is_empty).unwrap_or(true) {
        return Err(result(
            false,
            Duration::ZERO,
            CATEGORY_INVALID_URL,
            "接口地址缺少主机名",
        ));
    }
    Ok(normalize_base(raw))
}

fn client() -> Result<reqwest::blocking::Client, Value> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(PROBE_TIMEOUT_MS))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .map_err(|error| {
            result(
                false,
                Duration::ZERO,
                CATEGORY_REQUEST_FAILED,
                format!("无法创建网络客户端：{error}"),
            )
        })
}

fn categorize_status(status: reqwest::StatusCode) -> (&'static str, String) {
    let code = status.as_u16();
    if status.is_success() {
        (CATEGORY_OK, "成功".to_string())
    } else if status == reqwest::StatusCode::UNAUTHORIZED
        || status == reqwest::StatusCode::FORBIDDEN
    {
        (CATEGORY_AUTH_FAILED, "认证失败，请检查 API Key".to_string())
    } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        (CATEGORY_RATE_LIMITED, "请求过于频繁，稍后再试".to_string())
    } else if status == reqwest::StatusCode::NOT_FOUND
        || status == reqwest::StatusCode::METHOD_NOT_ALLOWED
    {
        (CATEGORY_REQUEST_FAILED, "服务可达，但该地址不支持模型探测".to_string())
    } else if code >= 500 {
        (CATEGORY_SERVER_ERROR, format!("服务端错误（HTTP {code}）"))
    } else if code == 400 || code == 422 {
        (CATEGORY_INVALID_MODEL, format!("模型或请求参数不被接受（HTTP {code}）"))
    } else {
        (CATEGORY_REQUEST_FAILED, format!("请求失败（HTTP {code}）"))
    }
}

fn categorize_error(error: &reqwest::Error) -> (&'static str, String) {
    if error.is_timeout() {
        (CATEGORY_TIMEOUT, "连接超时（8 秒）".to_string())
    } else if error.is_connect() {
        (CATEGORY_UNREACHABLE, "无法连接服务，请检查地址与网络".to_string())
    } else {
        (CATEGORY_REQUEST_FAILED, format!("请求失败：{error}"))
    }
}

fn send_headers(
    request: reqwest::blocking::RequestBuilder,
    key: &str,
    provider: &str,
) -> reqwest::blocking::RequestBuilder {
    let mut request = request;
    if !key.is_empty() {
        request = request
            .header("Authorization", format!("Bearer {key}"))
            .header("x-api-key", key);
    }
    if provider.to_ascii_lowercase().contains("anthropic") {
        request = request.header("anthropic-version", "2023-06-01");
    }
    request
}

/// Probe one model config. Accepts either the raw ai.json model object or a
/// `{ url, key, model, provider }` draft from the settings modal.
pub fn probe_json(input: &Value) -> Value {
    let started = Instant::now();
    let base = match validate_url(&text(input, "url")) {
        Ok(base) => base,
        Err(error) => return error,
    };
    let key = text(input, "key");
    let provider = text(input, "provider");
    let model_name = text(input, "model");
    let client = match client() {
        Ok(client) => client,
        Err(error) => return error,
    };

    let models_url = models_endpoint(&base);
    let request = send_headers(client.get(&models_url), &key, &provider);
    match request.send() {
        Ok(response) => {
            let status = response.status();
            if status.is_success() {
                let probed_ctx = response
                    .json::<Value>()
                    .ok()
                    .and_then(|body| extract_context_window(&body, &model_name))
                    .or_else(|| {
                        (!model_name.is_empty())
                            .then(|| crate::agent::AiConfig::infer_model_context_window(&model_name))
                    });
                return result_with_context(
                    true,
                    started.elapsed(),
                    CATEGORY_OK,
                    "成功",
                    probed_ctx,
                );
            }
            if status != reqwest::StatusCode::NOT_FOUND
                && status != reqwest::StatusCode::METHOD_NOT_ALLOWED
                && status != reqwest::StatusCode::BAD_REQUEST
            {
                let (category, message) = categorize_status(status);
                return result(false, started.elapsed(), category, message);
            }
            // Some OpenAI-compatible gateways do not expose `/models`; a
            // minimal chat probe is the fallback.
            chat_fallback(&client, &base, &key, &provider, &model_name, started)
        }
        Err(error) => {
            let (category, message) = categorize_error(&error);
            result(false, started.elapsed(), category, message)
        }
    }
}

fn chat_fallback(
    client: &reqwest::blocking::Client,
    base: &str,
    key: &str,
    provider: &str,
    model_name: &str,
    started: Instant,
) -> Value {
    let model = if model_name.is_empty() {
        "test"
    } else {
        model_name
    };
    let body = json!({
        "model": model,
        "messages": [{ "role": "user", "content": "ping" }],
        "max_tokens": 1,
        "stream": false,
    });
    let request = send_headers(client.post(chat_endpoint(base)).json(&body), key, provider);
    match request.send() {
        Ok(response) => {
            let status = response.status();
            if status.is_success() {
                result(true, started.elapsed(), CATEGORY_OK, "成功")
            } else {
                let (category, message) = categorize_status(status);
                result(false, started.elapsed(), category, message)
            }
        }
        Err(error) => {
            let (category, message) = categorize_error(&error);
            result(false, started.elapsed(), category, message)
        }
    }
}

/// 会话标题总结这类「极短补全」的超时上限：比探测宽松，但绝不长时间挂着。
const COMPLETION_TIMEOUT_MS: u64 = 15_000;

/// 轻量文本补全：给一段 system + user 提示，返回模型的纯文本输出。
///
/// 入参与 [`probe_json`] 同形（`{ url, key, model, provider }`）。任何失败都
/// 以 `Err` 返回，调用方据此无感降级到本地规则，绝不把原始错误贴到界面。
pub fn complete_text(
    input: &Value,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<String, String> {
    let base = validate_url(&text(input, "url")).map_err(|error| {
        error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("模型地址不可用")
            .to_string()
    })?;
    let model = text(input, "model");
    if model.is_empty() {
        return Err("未配置模型".to_string());
    }
    let key = text(input, "key");
    let provider = text(input, "provider");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(COMPLETION_TIMEOUT_MS))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .map_err(|error| error.to_string())?;
    let anthropic = is_anthropic_protocol(input);
    let (url, body) = if anthropic {
        (
            messages_endpoint(&base),
            json!({
                "model": model,
                "system": system,
                "messages": [{ "role": "user", "content": user }],
                "max_tokens": max_tokens,
            }),
        )
    } else {
        (
            chat_endpoint(&base),
            json!({
                "model": model,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user },
                ],
                "max_tokens": max_tokens,
                "stream": false,
            }),
        )
    };
    // Anthropic 只认 `x-api-key`，也不该混进 Bearer 头。
    let request = if anthropic {
        let mut request = client.post(&url).json(&body);
        if !key.is_empty() {
            request = request.header("x-api-key", &key);
        }
        request.header("anthropic-version", "2023-06-01")
    } else {
        send_headers(client.post(&url).json(&body), &key, &provider)
    };
    let response = request.send().map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let payload: Value = response.json().map_err(|error| error.to_string())?;
    let extracted = if anthropic {
        extract_anthropic_text(&payload)
    } else {
        extract_completion_text(&payload).or_else(|| extract_anthropic_text(&payload))
    };
    extracted.ok_or_else(|| "模型没有返回文本".to_string())
}

/// Anthropic `/v1/messages` 的响应：`{ content: [{ type: "text", text }] }`，
/// 只取 `type == "text"` 的块（`thinking` 块不算回复文本）。
fn extract_anthropic_text(payload: &Value) -> Option<String> {
    let blocks = payload.get("content").and_then(Value::as_array)?;
    let joined: String = blocks
        .iter()
        .filter(|block| {
            block
                .get("type")
                .and_then(Value::as_str)
                .map(|kind| kind == "text")
                .unwrap_or(true)
        })
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// OpenAI 兼容（`choices[0].message.content`）与 Anthropic（`content[].text`）
/// 两种响应形状都取一次。
fn extract_completion_text(payload: &Value) -> Option<String> {
    if let Some(first) = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
    {
        for candidate in [
            first
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(Value::as_str),
            first.get("text").and_then(Value::as_str),
        ] {
            if let Some(content) = candidate.map(str::trim).filter(|value| !value.is_empty()) {
                return Some(content.to_string());
            }
        }
    }
    extract_anthropic_text(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_and_malformed_urls_without_network() {
        for url in ["", "not a url", "ftp://example.com/v1", "https://"] {
            let value = probe_json(&json!({ "url": url, "key": "sk-test" }));
            assert_eq!(value["ok"], false, "url={url}");
            assert_eq!(value["category"], CATEGORY_INVALID_URL, "url={url}");
            assert!(value["message"].as_str().unwrap_or("").len() > 0);
        }
    }

    #[test]
    fn normalizes_anthropic_and_endpoint_paths() {
        assert_eq!(
            normalize_base("https://api.anthropic.com/"),
            "https://api.anthropic.com/v1"
        );
        assert_eq!(
            normalize_base("https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            models_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_endpoint("https://example.com/models"),
            "https://example.com/models"
        );
        assert_eq!(
            chat_endpoint("https://example.com/v1"),
            "https://example.com/v1/chat/completions"
        );
    }

    #[test]
    fn routes_anthropic_models_to_v1_messages() {
        assert!(is_anthropic_protocol(
            &json!({ "provider": "Anthropic", "url": "https://api.anthropic.com" })
        ));
        assert!(is_anthropic_protocol(
            &json!({ "provider": "claude", "url": "https://gateway.example.com" })
        ));
        assert!(is_anthropic_protocol(
            &json!({ "protocol": "anthropic", "provider": "custom", "url": "https://x.test" })
        ));
        assert!(is_anthropic_protocol(
            &json!({ "url": "https://api.anthropic.com/v1" })
        ));
        assert!(!is_anthropic_protocol(&json!({
            "provider": "deepseek",
            "url": "https://api.deepseek.com/v1"
        })));

        assert_eq!(
            messages_endpoint("https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            messages_endpoint("https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
    }

    #[test]
    fn extracts_anthropic_response_text() {
        let payload = json!({
            "id": "msg_1",
            "type": "message",
            "content": [
                { "type": "thinking", "thinking": "内部推理不该当标题" },
                { "type": "text", "text": "修复卡片布局" },
            ],
        });
        assert_eq!(
            extract_anthropic_text(&payload).as_deref(),
            Some("修复卡片布局")
        );
        assert_eq!(extract_anthropic_text(&json!({ "content": [] })), None);
        assert_eq!(
            extract_anthropic_text(&json!({
                "content": [{ "type": "thinking", "text": "x" }]
            })),
            None
        );
    }
}
