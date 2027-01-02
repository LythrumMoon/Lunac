//! 出站敏感凭据守卫（Wave 5.1）：
//! 在消息载荷发往外部云端模型端点前（排除 localhost / 127.0.0.1 本地模型），
//! 扫描高置信度密钥格式（OpenAI/DeepSeek `sk-...`、GitHub `ghp_...`、AWS `AKIA...`、PEM 私钥块），
//! 自动替换为 `[REDACTED_SECRET]`，防止 API Key / 私钥意外泄露给外部云端。

use serde_json::Value;

const PLACEHOLDER: &str = "[REDACTED_SECRET]";

fn is_loopback_endpoint(endpoint: &str) -> bool {
    let lower = endpoint.to_ascii_lowercase();
    lower.contains("://127.0.0.1") || lower.contains("://localhost") || lower.contains("://[::1]")
}

fn redact_prefixed_token(input: &str, prefix: &str, min_tail_len: usize) -> (String, usize) {
    if !input.contains(prefix) {
        return (input.to_string(), 0);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut count = 0usize;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let tail_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        if tail_len >= min_tail_len {
            out.push_str(PLACEHOLDER);
            rest = &after[tail_len..];
            count += 1;
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    (out, count)
}

fn redact_pem_blocks(input: &str) -> (String, usize) {
    const BEGIN: &str = "-----BEGIN ";
    const END_MARKER: &str = "PRIVATE KEY-----";
    if !input.contains(BEGIN) || !input.contains(END_MARKER) {
        return (input.to_string(), 0);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut count = 0usize;
    while let Some(start) = rest.find(BEGIN) {
        out.push_str(&rest[..start]);
        let slice = &rest[start..];
        let Some(first_nl) = slice.find('\n') else {
            out.push_str(slice);
            return (out, count);
        };
        if !slice[..first_nl].contains(END_MARKER) {
            out.push_str(&slice[..first_nl + 1]);
            rest = &slice[first_nl + 1..];
            continue;
        }
        let body = &slice[first_nl + 1..];
        if let Some(end_pos) = body.find(END_MARKER) {
            out.push_str("[REDACTED_PRIVATE_KEY]");
            rest = &body[end_pos + END_MARKER.len()..];
            count += 1;
        } else {
            out.push_str("[REDACTED_PRIVATE_KEY]");
            return (out, count + 1);
        }
    }
    out.push_str(rest);
    (out, count)
}

/// 扫描并脱敏单段文本中的高置信度凭据，返回 `(脱敏后文本, 命中次数)`。
pub(crate) fn redact_secret_text(text: &str) -> (String, usize) {
    let mut total = 0usize;
    let (s, c1) = redact_pem_blocks(text);
    total += c1;
    let (s, c2) = redact_prefixed_token(&s, "sk-", 20);
    total += c2;
    let (s, c3) = redact_prefixed_token(&s, "ghp_", 24);
    total += c3;
    let (s, c4) = redact_prefixed_token(&s, "github_pat_", 24);
    total += c4;
    let (s, c5) = redact_prefixed_token(&s, "AKIA", 16);
    total += c5;
    (s, total)
}

fn redact_value_in_place(val: &mut Value) -> usize {
    match val {
        Value::String(s) => {
            let (next, hits) = redact_secret_text(s);
            if hits > 0 {
                *s = next;
            }
            hits
        }
        Value::Array(arr) => arr.iter_mut().map(redact_value_in_place).sum(),
        Value::Object(map) => map.values_mut().map(redact_value_in_place).sum(),
        _ => 0,
    }
}

/// 对即将发往云端 API 的消息切片做就地脱敏（仅限非回环外部端点），返回脱敏条数。
pub(crate) fn sanitize_outbound_messages(endpoint: &str, messages: &mut [Value]) -> usize {
    if is_loopback_endpoint(endpoint) {
        return 0;
    }
    messages.iter_mut().map(redact_value_in_place).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_cloud_keys_and_private_keys_but_skips_loopback() {
        let sample = "key=sk-1234567890abcdefghijklmnop and ghp_abcdefghijklmnopqrstuvwxyz123456";
        let (clean, hits) = redact_secret_text(sample);
        assert_eq!(hits, 2);
        assert!(!clean.contains("sk-123456"));
        assert!(!clean.contains("ghp_abcdef"));

        let mut msgs = vec![serde_json::json!({ "role": "user", "content": sample })];
        assert_eq!(sanitize_outbound_messages("http://127.0.0.1:11434/v1", &mut msgs), 0);
        assert_eq!(sanitize_outbound_messages("https://api.deepseek.com/anthropic", &mut msgs), 2);
    }
}
