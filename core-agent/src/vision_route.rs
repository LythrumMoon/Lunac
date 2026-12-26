// core-agent/src/vision_route.rs
//
// U2-A：视觉模型槽位（`LUNAC_VISION_*`）。
//
// 为什么单独一个模块：额外观测/路由规则只此一处，主链路（`lib.rs`）只负责「本轮
// 带不带图」这一个事实。纯文本 / UIA / CDP 抓文本的轮次**一律留在主模型**上（快、便宜），
// 只有请求里真的出现 `{"type":"image"}` 块时才切到视觉槽位。
//
// 槽位缺失（宿主没配 `visionModelId`）⇒ 一个变量都不注入 ⇒ 全函数返回主模型，
// 行为与改造前逐字节一致。

use super::*;

/// 视觉槽位的一份凭据（宿主用 `LUNAC_VISION_*` 四个变量注入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionSlot {
    pub base_url: String,
    pub model: String,
    pub token: String,
    pub provider: String,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 从环境读视觉槽位。三个必填项（端点 / 模型 / 凭据）缺任何一个 ⇒ `None`：
/// 半个坏槽位会让请求打到错端点，宁可回落主模型。
pub fn vision_slot_from_env() -> Option<VisionSlot> {
    Some(VisionSlot {
        base_url: env_nonempty("LUNAC_VISION_BASE_URL")?,
        model: env_nonempty("LUNAC_VISION_MODEL")?,
        token: env_nonempty("LUNAC_VISION_TOKEN")?,
        provider: env_nonempty("LUNAC_VISION_PROVIDER").unwrap_or_default(),
    })
}

/// 本轮该不该切到视觉槽位。
///
/// · 不带图（纯文本 / UIA / CDP 文本）⇒ 永远是 `false`：这些轮次留在主模型零额外成本；
/// · 没配槽位 ⇒ `false`（回落主模型，与改造前一致）；
/// · 带图且配了槽位 ⇒ `true`（主模型是纯文本模型如 `deepseek-chat` 时必须走这条）。
pub fn should_route_to_vision(
    has_image_payload: bool,
    main_model: &str,
    slot: Option<&VisionSlot>,
) -> bool {
    // 主模型名当前只用于将来按「主模型本身能不能看图」再收紧策略。
    let _ = main_model;
    has_image_payload && slot.is_some()
}

/// 本轮的（端点, 模型, 凭据, 供应商）四元组：带图且配了视觉槽位 ⇒ 视觉槽位，否则主模型。
pub fn resolve_endpoint_for_turn<'a>(
    has_image_payload: bool,
    main_url: &'a str,
    main_model: &'a str,
    main_token: &'a str,
    main_provider: &'a str,
    slot: Option<&'a VisionSlot>,
) -> (&'a str, &'a str, &'a str, &'a str) {
    match slot {
        Some(slot) if should_route_to_vision(has_image_payload, main_model, Some(slot)) => {
            (
                slot.base_url.as_str(),
                slot.model.as_str(),
                slot.token.as_str(),
                slot.provider.as_str(),
            )
        }
        _ => (main_url, main_model, main_token, main_provider),
    }
}

/// 请求消息里是否含图片内容块（`{"type":"image", …}`）。
///
/// 递归扫（`content` 数组 / 嵌套对象）：截图结果的工具返回值也是这个形状。
pub fn messages_contain_image(messages: &[Value]) -> bool {
    messages.iter().any(value_contains_image)
}

fn value_contains_image(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("image") {
                return true;
            }
            map.values().any(value_contains_image)
        }
        Value::Array(items) => items.iter().any(value_contains_image),
        _ => false,
    }
}

/// 本轮带图时构造一份**视觉槽位专用**的 [`Cfg`]（自带客户端 / 端点 / 协议 / 凭据）。
///
/// 不带图、没配槽位、或客户端建不起来 ⇒ `None`（调用方继续用主 `cfg`）。
pub(crate) fn vision_turn_cfg(cfg: &Cfg, messages: &[Value]) -> Option<Cfg> {
    let has_image = messages_contain_image(messages);
    if !has_image {
        return None;
    }
    let slot = vision_slot_from_env()?;
    let (base_url, model, token, provider) = resolve_endpoint_for_turn(
        has_image,
        &cfg.endpoint,
        &cfg.model,
        &cfg.token,
        "",
        Some(&slot),
    );
    if base_url == cfg.endpoint && model == cfg.model {
        // 槽位与主模型完全一致：不重建客户端，零额外开销。
        return None;
    }
    let protocol_kind = protocol::resolve_protocol(
        (!provider.is_empty()).then_some(provider),
        base_url,
    );
    let endpoint = protocol::build_endpoint(protocol_kind, base_url);
    let client = build_http_client(&endpoint, CONNECT_TIMEOUT_SECS, REQUEST_TIMEOUT_SECS).ok()?;
    let extra_headers = resolve_extra_headers(model, base_url, token);
    log::info(format!(
        "[vision-route] 本轮带图 ⇒ 视觉槽位：model={model} endpoint={}",
        log::mask_secrets(&endpoint)
    ));
    Some(Cfg {
        client,
        endpoint,
        protocol: protocol_kind,
        token: token.to_string(),
        extra_headers,
        model: model.to_string(),
        thinking: Cell::new(cfg.thinking.get()),
        last_input: Cell::new(0),
        last_compact: Cell::new(0),
        sub: Arc::clone(&cfg.sub),
        review: Arc::clone(&cfg.review),
    })
}

#[cfg(test)]
mod vision_route_tests {
    use super::*;

    fn slot() -> VisionSlot {
        VisionSlot {
            base_url: "https://vision.test/anthropic".to_string(),
            model: "gpt-5-vision".to_string(),
            token: "sk-vision".to_string(),
            provider: "openai".to_string(),
        }
    }

    #[test]
    fn text_only_turn_never_routes_even_with_slot() {
        let slot = slot();
        assert!(!should_route_to_vision(false, "deepseek-chat", Some(&slot)));
        assert!(!should_route_to_vision(false, "gpt-5", Some(&slot)));
    }

    #[test]
    fn image_turn_routes_only_when_slot_is_configured() {
        let slot = slot();
        assert!(should_route_to_vision(true, "deepseek-chat", Some(&slot)));
        assert!(!should_route_to_vision(true, "deepseek-chat", None));
        assert!(!should_route_to_vision(false, "deepseek-chat", None));
    }

    #[test]
    fn resolve_endpoint_returns_vision_credentials_for_image_turns() {
        let slot = slot();
        let vision = resolve_endpoint_for_turn(
            true,
            "https://main.test/anthropic",
            "deepseek-chat",
            "sk-main",
            "deepseek",
            Some(&slot),
        );
        assert_eq!(vision.0, "https://vision.test/anthropic");
        assert_eq!(vision.1, "gpt-5-vision");
        assert_eq!(vision.2, "sk-vision");
        assert_eq!(vision.3, "openai");

        // 纯文本轮次留在主模型（快、便宜）。
        let main = resolve_endpoint_for_turn(
            false,
            "https://main.test/anthropic",
            "deepseek-chat",
            "sk-main",
            "deepseek",
            Some(&slot),
        );
        assert_eq!(
            main,
            (
                "https://main.test/anthropic",
                "deepseek-chat",
                "sk-main",
                "deepseek"
            )
        );

        // 没配槽位 ⇒ 带图也回落主模型。
        let fallback = resolve_endpoint_for_turn(
            true,
            "https://main.test/anthropic",
            "deepseek-chat",
            "sk-main",
            "deepseek",
            None,
        );
        assert_eq!(fallback.2, "sk-main");
    }

    #[test]
    fn image_blocks_are_detected_recursively() {
        let text = vec![json!({ "role": "user", "content": [{ "type": "text", "text": "hi" }] })];
        assert!(!messages_contain_image(&text));

        let shot = vec![json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "看图" },
                { "type": "image", "source": { "type": "base64", "data": "QUJD" } }
            ]
        })];
        assert!(messages_contain_image(&shot));

        // 截图结果的工具返回值里也能扫到。
        let tool_result = vec![json!({
            "role": "user",
            "content": [
                { "type": "tool_result", "content": [{ "type": "image", "source": { "type": "file", "path": "a.png" } }] }
            ]
        })];
        assert!(messages_contain_image(&tool_result));
    }
}
