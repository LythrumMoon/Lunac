// core-agent/src/protocol.rs
// OpenAI / Anthropic 双协议适配（Plan A · P1-A）
//
// 为什么要有这一层：主循环的流式解析、工具调用拼装、用量对账全部按 **Anthropic
// `/v1/messages` 的 SSE 事件序列**写的（`message_start` / `content_block_*` /
// `message_delta` / `message_stop`）。要让 DeepSeek / OpenRouter / OpenAI 这些
// **OpenAI `/v1/chat/completions`** 端点进来，最省事也最不容易出错的做法不是把解析
// 逻辑写第二遍，而是：
//
//   请求侧  `anthropic_body_to_openai`：内部 Anthropic 请求体 → 标准 OpenAI 请求体
//   响应侧  `OpenAiStreamAdapter`    ：OpenAI SSE 增量帧 → 内部 Anthropic 事件序列
//
// 这样下游（lib.rs 的主循环）**一行都不用改**，两条协议在 `content_block_delta` 之后
// 合流；默认的 Anthropic 路径完全不经过这里的任何函数 ⇒ 逐字节兼容、零破坏。
//
// 纪律：本文件是**纯函数 + 纯状态机**（不碰 env、不碰网络、不碰文件），单测直接覆盖。

use serde_json::{json, Value};

/// 端点对话的协议形态。
///
/// 只有两种：内部原生协议的 `AnthropicMessages`（默认，向后 100% 兼容）与
/// OpenAI 兼容端点用的 `OpenAiChat`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiProtocol {
    /// Anthropic `/v1/messages`（内部原生协议，默认路径）。
    AnthropicMessages,
    /// OpenAI `/v1/chat/completions`（DeepSeek / OpenRouter / OpenAI 等）。
    OpenAiChat,
}

/// 判定应当走哪条协议。
///
/// 优先级（从左到右，先命中先生效）：
///   1. `LUNAC_AGENT_PROVIDER` 显式声明 —— `openai` / `openai_compat` /
///      `openai-compat`（忽略大小写）⇒ `OpenAiChat`；`anthropic` ⇒ `AnthropicMessages`。
///   2. 未声明（或声明了认不出的值）时**看 base_url**：
///      - 末尾是 `/anthropic` ⇒ `AnthropicMessages`（DeepSeek 的 Anthropic 兼容口）
///      - 含 `api.openai.com` / `openrouter.ai` / `/v1/chat/completions` ⇒ `OpenAiChat`
///      - 其余 ⇒ `AnthropicMessages`（**默认**，保证老配置 100% 不变）
pub fn resolve_protocol(provider_env: Option<&str>, base_url: &str) -> ApiProtocol {
    if let Some(raw) = provider_env {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai_compat" | "openai-compat" => return ApiProtocol::OpenAiChat,
            "anthropic" => return ApiProtocol::AnthropicMessages,
            // 认不出的值不猜：落到下面按 base_url 判定（老配置写了个别的名字也能跑）。
            _ => {}
        }
    }
    let base = base_url.trim().trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/anthropic") {
        return ApiProtocol::AnthropicMessages;
    }
    if lower.contains("api.openai.com")
        || lower.contains("openrouter.ai")
        || lower.contains("/v1/chat/completions")
    {
        return ApiProtocol::OpenAiChat;
    }
    ApiProtocol::AnthropicMessages
}

/// 由 base_url 拼出最终端点。
///
/// Anthropic 侧与改造前**逐字节一致**：`format!("{}/v1/messages", base.trim_end_matches('/'))`
/// —— 唯一新增的兜底是「base 已经以 `/v1/messages` 结尾时不再拼第二遍」（旧实现会把
/// 直接配置的完整端点拼成 `.../v1/messages/v1/messages`，那是个 bug 而不是兼容性）。
///
/// OpenAI 侧：已以 `/chat/completions` 结尾 ⇒ 原样；以 `/v1` 结尾 ⇒ 拼
/// `/chat/completions`；否则拼 `/v1/chat/completions`。
pub fn build_endpoint(protocol: ApiProtocol, base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    match protocol {
        ApiProtocol::AnthropicMessages => {
            if base.ends_with("/v1/messages") {
                base.to_string()
            } else {
                format!("{base}/v1/messages")
            }
        }
        ApiProtocol::OpenAiChat => {
            if base.ends_with("/chat/completions") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            }
        }
    }
}

/// 把系统提示词（可能是字符串，也可能是 Anthropic 的 text 块数组）拍平成一段文本。
fn system_text(system: &Value) -> Option<String> {
    match system {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => {
            let parts: Vec<&str> = blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n\n"))
            }
        }
        _ => None,
    }
}

/// Anthropic `image` 块 → OpenAI `image_url` 的 url（data URL 或远端 url）。
///
/// `type: "file"` 这一形态到不了这里：lib.rs 在发请求前就按路径读字节转成了 base64。
fn image_url(block: &Value) -> Option<String> {
    let source = block.get("source")?;
    match source.get("type").and_then(Value::as_str).unwrap_or("") {
        "base64" => {
            let media = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            let data = source.get("data").and_then(Value::as_str)?;
            Some(format!("data:{media};base64,{data}"))
        }
        "url" => source
            .get("url")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
        _ => None,
    }
}

/// `tool_result` 的 content（字符串 / 块数组）→ OpenAI `tool` 消息的 content。
///
/// 纯文本块拍平成一段字符串（所有端点都认）；里面混了图片 ⇒ 退回 `[text, image_url]`
/// 块数组（多模态端点认，纯文本端点会 400 —— 但那两种形态本来也没法在 `tool` 消息里
/// 表达，给一块 `[image]` 占位只会让模型以为图片内容是空白）。
fn tool_result_content(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => Value::String(String::new()),
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(Value::Array(blocks)) => {
            let mut texts: Vec<String> = Vec::new();
            let mut parts: Vec<Value> = Vec::new();
            let mut has_image = false;
            for b in blocks {
                match b.get("type").and_then(Value::as_str).unwrap_or("text") {
                    "text" => {
                        let t = b.get("text").and_then(Value::as_str).unwrap_or("");
                        texts.push(t.to_string());
                        parts.push(json!({ "type": "text", "text": t }));
                    }
                    "image" => {
                        has_image = true;
                        if let Some(url) = image_url(b) {
                            parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                        }
                    }
                    _ => {}
                }
            }
            if has_image {
                Value::Array(parts)
            } else {
                Value::String(texts.join("\n"))
            }
        }
        Some(other) => Value::String(other.to_string()),
    }
}

/// 把一条内部 Anthropic 消息转换成一到多条 OpenAI 消息（`tool_result` 要拆成 `role: tool`）。
fn push_openai_message(msg: &Value, out: &mut Vec<Value>) {
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
    match msg.get("content") {
        Some(Value::String(s)) => {
            let mut m = json!({ "role": role, "content": s });
            if role == "assistant" {
                if let Some(rc) = msg.get("reasoning_content").and_then(Value::as_str) {
                    if !rc.is_empty() {
                        m["reasoning_content"] = Value::String(rc.to_string());
                    }
                }
            }
            out.push(m);
        }
        Some(Value::Array(blocks)) => {
            if role == "assistant" {
                let mut texts: Vec<String> = Vec::new();
                let mut tool_calls: Vec<Value> = Vec::new();
                let mut reasoning: Vec<String> = Vec::new();
                if let Some(rc) = msg.get("reasoning_content").and_then(Value::as_str) {
                    if !rc.is_empty() {
                        reasoning.push(rc.to_string());
                    }
                }
                for b in blocks {
                    match b.get("type").and_then(Value::as_str).unwrap_or("") {
                        "thinking" | "redacted_thinking" => {
                            if let Some(t) = b
                                .get("thinking")
                                .or_else(|| b.get("reasoning_content"))
                                .and_then(Value::as_str)
                            {
                                if !t.is_empty() {
                                    reasoning.push(t.to_string());
                                }
                            }
                        }
                        "text" => texts.push(
                            b.get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        ),
                        "tool_use" => {
                            let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
                            // OpenAI 的 arguments 是**字符串**（JSON 文本），不是对象。
                            let arguments = serde_json::to_string(&input)
                                .unwrap_or_else(|_| "{}".to_string());
                            tool_calls.push(json!({
                                "id": b.get("id").cloned().unwrap_or(Value::Null),
                                "type": "function",
                                "function": {
                                    "name": b.get("name").cloned().unwrap_or(Value::Null),
                                    "arguments": arguments,
                                },
                            }));
                        }
                        _ => {}
                    }
                }
                let text = texts.join("\n");
                let mut m = json!({
                    "role": "assistant",
                    // 只有 tool_calls 没有文本时，content 必须是 null 而不是空串
                    // —— 空串会让部分端点把这一轮当成「模型说了空话」。
                    "content": if text.is_empty() { Value::Null } else { Value::String(text) },
                });
                if !reasoning.is_empty() {
                    // DeepSeek V3.2/V4 & OpenAI-compat: replay reasoning_content in-turn.
                    m["reasoning_content"] = Value::String(reasoning.join("\n"));
                }
                if !tool_calls.is_empty() {
                    m["tool_calls"] = Value::Array(tool_calls);
                }
                out.push(m);
            } else {
                let mut parts: Vec<Value> = Vec::new();
                let mut tools: Vec<Value> = Vec::new();
                for b in blocks {
                    match b.get("type").and_then(Value::as_str).unwrap_or("") {
                        "tool_result" => tools.push(json!({
                            "role": "tool",
                            "tool_call_id": b.get("tool_use_id").cloned().unwrap_or(Value::Null),
                            "content": tool_result_content(b.get("content")),
                        })),
                        "text" => parts.push(json!({
                            "type": "text",
                            "text": b.get("text").and_then(Value::as_str).unwrap_or(""),
                        })),
                        "image" => {
                            if let Some(url) = image_url(b) {
                                parts.push(json!({
                                    "type": "image_url",
                                    "image_url": { "url": url },
                                }));
                            }
                        }
                        _ => {}
                    }
                }
                // 顺序要紧：`tool` 消息必须紧跟在触发它的 assistant 消息之后。
                out.extend(tools);
                if parts.len() == 1 && parts[0]["type"] == "text" {
                    // 只有一个文本块 ⇒ 用纯字符串（最保守、所有端点都认）。
                    out.push(json!({ "role": "user", "content": parts[0]["text"] }));
                } else if !parts.is_empty() {
                    out.push(json!({ "role": "user", "content": Value::Array(parts) }));
                }
            }
        }
        // content 缺失 / null：一条空 user 消息（保持轮次结构，而不是悄悄丢一轮）。
        _ => out.push(json!({ "role": role, "content": "" })),
    }
}

/// 内部 Anthropic 请求体 → 标准 OpenAI `/v1/chat/completions` 请求体。
///
/// 覆盖：`model` / `system`（字符串或 text 块数组）/ `messages`（`text` / `tool_use` /
/// `tool_result` / `image`）/ `tools`（`input_schema` → `parameters`）/ `max_tokens` /
/// `temperature` / `stop_sequences` → `stop` / `stream` + `stream_options.include_usage`。
///
/// 刻意**不转发**的字段：`thinking`（Anthropic 专有）、`cache_control` 标记（Anthropic
/// 缓存协议，OpenAI 侧会因为未知字段 400）。它们的语义在 OpenAI 侧不存在，丢掉是对的。
pub fn anthropic_body_to_openai(anthropic_body: &Value) -> Value {
    let mut out = serde_json::Map::new();

    if let Some(model) = anthropic_body.get("model") {
        out.insert("model".to_string(), model.clone());
    }
    if let Some(max_tokens) = anthropic_body.get("max_tokens") {
        out.insert("max_tokens".to_string(), max_tokens.clone());
    }
    let stream = anthropic_body
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    out.insert("stream".to_string(), Value::Bool(stream));
    if stream {
        // 不显式要 usage，OpenAI 兼容端点流的最后一个 chunk 里就没有 token 数，
        // 本地的用量对账会整列变 0。
        out.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }

    let mut messages: Vec<Value> = Vec::new();
    if let Some(system) = anthropic_body.get("system") {
        if let Some(text) = system_text(system) {
            if !text.is_empty() {
                messages.push(json!({ "role": "system", "content": text }));
            }
        }
    }
    if let Some(list) = anthropic_body.get("messages").and_then(Value::as_array) {
        for m in list {
            push_openai_message(m, &mut messages);
        }
    }
    out.insert("messages".to_string(), Value::Array(messages));

    if let Some(tools) = anthropic_body.get("tools").and_then(Value::as_array) {
        let mapped: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.get("name").cloned().unwrap_or(Value::Null),
                        "description": t.get("description").cloned().unwrap_or(json!("")),
                        "parameters": t
                            .get("input_schema")
                            .cloned()
                            .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                    },
                })
            })
            .collect();
        if !mapped.is_empty() {
            out.insert("tools".to_string(), Value::Array(mapped));
        }
    }

    if let Some(t) = anthropic_body.get("temperature") {
        out.insert("temperature".to_string(), t.clone());
    }
    if let Some(p) = anthropic_body.get("top_p") {
        out.insert("top_p".to_string(), p.clone());
    }
    if let Some(stop) = anthropic_body.get("stop_sequences") {
        out.insert("stop".to_string(), stop.clone());
    }

    Value::Object(out)
}

/// OpenAI `finish_reason` → Anthropic `stop_reason`。
fn map_stop_reason(finish_reason: &str) -> String {
    match finish_reason {
        "length" => "max_tokens",
        "tool_calls" | "function_call" => "tool_use",
        "content_filter" => "end_turn",
        "stop" | "" => "end_turn",
        _ => "end_turn",
    }
    .to_string()
}

/// 当前张开的「文本类」块（一个时刻只可能有一个）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Text,
    Thinking,
}

/// OpenAI SSE 增量帧 → 内部 Anthropic 事件序列的**有状态**翻译器。
///
/// 状态只跟一条流有关（每次请求 `new()` 一个），放在读线程里最自然：
/// `feed_sse_data` 逐帧吃 `data:` 载荷，吐出该帧该发的 Anthropic 事件。主循环看到的是
/// 与原生的 `/v1/messages` 流**一模一样**的事件序列，因此解析逻辑零重复。
///
/// 收口时机（这是最容易做错的地方）：OpenAI 的 `finish_reason` 出现在倒数第二帧，
/// usage 在最后一帧，`[DONE]` 在最后。所以 `finish_reason` 一到只关掉张开的块，
/// `message_delta` + `message_stop` 要等 **拿到 usage 或 `[DONE]`** 才发 —— 否则
/// 用量对账会在 `message_stop` 那一刻定格，把真实 token 数丢掉。
#[derive(Debug)]
pub struct OpenAiStreamAdapter {
    /// 是否已经发过 `message_start`。
    started: bool,
    /// 下一个可分配的 Anthropic content block index。
    next_index: usize,
    /// 当前张开的文本类块（index + 类别）。
    open_text: Option<(usize, TextKind)>,
    /// OpenAI 的 `tool_calls[].index` → 已分配的 Anthropic 块 index。
    tool_blocks: Vec<(u64, usize)>,
    /// 端点回报的 Anthropic 风格停止原因（`finish_reason` 转发而来）。
    stop_reason: Option<String>,
    /// 本次流的输入 / 输出 token（来自最后一个 chunk 的 `usage`）。
    prompt_tokens: u64,
    completion_tokens: u64,
    /// 提示词缓存**命中**的输入 token（OpenAI `prompt_tokens_details.cached_tokens`
    /// / DeepSeek `prompt_cache_hit_tokens`）。收口时以 Anthropic 的
    /// `cache_read_input_tokens` 带出去，下游据此算真实缓存命中率。
    cached_tokens: u64,
    /// 是否已经发过 `message_delta` + `message_stop`。
    finished: bool,
}

impl Default for OpenAiStreamAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenAiStreamAdapter {
    pub fn new() -> Self {
        Self {
            started: false,
            next_index: 0,
            open_text: None,
            tool_blocks: Vec::new(),
            stop_reason: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: 0,
            finished: false,
        }
    }

    fn alloc_index(&mut self) -> usize {
        let i = self.next_index;
        self.next_index += 1;
        i
    }

    /// 关掉所有还张着的块（`content_block_stop`）—— 幂等。
    fn close_blocks(&mut self, out: &mut Vec<Value>) {
        if let Some((i, _)) = self.open_text.take() {
            out.push(json!({ "type": "content_block_stop", "index": i }));
        }
        for (_, i) in self.tool_blocks.drain(..) {
            out.push(json!({ "type": "content_block_stop", "index": i }));
        }
        // 重新打开时用下标 0 起点还是接着分配？Anthropic 的块 index 单调递增，
        // 这里也保持单调：`next_index` 只增不减。
    }

    fn emit_text(&mut self, out: &mut Vec<Value>, kind: TextKind, text: &str) {
        if text.is_empty() {
            return;
        }
        let same = matches!(self.open_text, Some((_, k)) if k == kind);
        if !same {
            self.close_blocks(out);
            let i = self.alloc_index();
            self.open_text = Some((i, kind));
            let block = match kind {
                TextKind::Text => json!({ "type": "text", "text": "" }),
                TextKind::Thinking => json!({ "type": "thinking", "thinking": "" }),
            };
            out.push(json!({
                "type": "content_block_start",
                "index": i,
                "content_block": block,
            }));
        }
        let i = self.open_text.map(|(i, _)| i).unwrap_or(0);
        out.push(match kind {
            TextKind::Text => json!({
                "type": "content_block_delta",
                "index": i,
                "delta": { "type": "text_delta", "text": text },
            }),
            TextKind::Thinking => json!({
                "type": "content_block_delta",
                "index": i,
                "delta": { "type": "thinking_delta", "thinking": text },
            }),
        });
    }

    fn emit_tool_call(&mut self, out: &mut Vec<Value>, tc: &Value) {
        let openai_index = tc.get("index").and_then(Value::as_u64).unwrap_or(0);
        let existing = self
            .tool_blocks
            .iter()
            .find(|(k, _)| *k == openai_index)
            .map(|(_, i)| *i);
        let idx = match existing {
            Some(i) => i,
            None => {
                // 新的工具调用：先关掉其它张开的块（Anthropic 的块是顺序的）。
                self.close_blocks(out);
                let i = self.alloc_index();
                self.tool_blocks.push((openai_index, i));
                out.push(json!({
                    "type": "content_block_start",
                    "index": i,
                    "content_block": {
                        "type": "tool_use",
                        "id": tc.get("id").and_then(Value::as_str).unwrap_or(""),
                        "name": tc
                            .pointer("/function/name")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    },
                }));
                i
            }
        };
        let args = tc
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !args.is_empty() {
            out.push(json!({
                "type": "content_block_delta",
                "index": idx,
                "delta": { "type": "input_json_delta", "partial_json": args },
            }));
        }
    }

    /// 发 `message_delta` + `message_stop`（幂等）。
    fn finish(&mut self, out: &mut Vec<Value>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.close_blocks(out);
        let stop_reason = self
            .stop_reason
            .clone()
            .unwrap_or_else(|| "end_turn".to_string());
        let mut usage = json!({
            "input_tokens": self.prompt_tokens,
            "output_tokens": self.completion_tokens,
        });
        // 只在真有命中时才带这个键：下游把它当 Anthropic 的缓存读字段，
        // 没有命中就没有这一项（与原生 `/v1/messages` 的形态一致）。
        if self.cached_tokens > 0 {
            usage["cache_read_input_tokens"] = json!(self.cached_tokens);
        }
        out.push(json!({
            "type": "message_delta",
            "delta": { "stop_reason": stop_reason, "stop_sequence": null },
            "usage": usage,
        }));
        out.push(json!({ "type": "message_stop" }));
    }

    /// 吃一帧 `data:` 载荷（**不含** `data:` 前缀），吐出该发的 Anthropic 事件。
    ///
    /// `data` 是 `[DONE]` 时收口；是合法 JSON 但认不出形态（心跳 / 注释）时返回空。
    pub fn feed_sse_data(&mut self, data: &str) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return out;
        }
        if trimmed == "[DONE]" {
            self.close_blocks(&mut out);
            self.finish(&mut out);
            return out;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(trimmed) else {
            return out;
        };
        if !self.started {
            self.started = true;
            // `message_start` 的 usage 故意填 0：OpenAI 只把真值放在最后一个 chunk，
            // 主循环的 `merge_input_usage` 会在 `message_delta` 上补采（中转端点同款形态）。
            out.push(json!({
                "type": "message_start",
                "message": {
                    "role": "assistant",
                    "usage": { "input_tokens": 0, "output_tokens": 0 },
                },
            }));
        }

        let has_usage = chunk.get("usage").map(|u| u.is_object()).unwrap_or(false);
        if has_usage {
            let u = &chunk["usage"];
            if let Some(n) = u.get("prompt_tokens").and_then(Value::as_u64) {
                self.prompt_tokens = n;
            }
            if let Some(n) = u.get("completion_tokens").and_then(Value::as_u64) {
                self.completion_tokens = n;
            }
            // 缓存命中：OpenAI / OpenRouter 走 `prompt_tokens_details.cached_tokens`，
            // DeepSeek 官方 `/v1` 走 `prompt_cache_hit_tokens`，两者都收。
            if let Some(n) = u
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
                .or_else(|| u.get("prompt_cache_hit_tokens").and_then(Value::as_u64))
            {
                self.cached_tokens = n;
            }
        }

        if let Some(choice) = chunk.pointer("/choices/0") {
            let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
            // 思考增量：DeepSeek 用 `reasoning_content`，OpenRouter 用 `reasoning`。
            let reasoning = delta
                .get("reasoning_content")
                .and_then(Value::as_str)
                .or_else(|| delta.get("reasoning").and_then(Value::as_str))
                .unwrap_or("");
            self.emit_text(&mut out, TextKind::Thinking, reasoning);
            let content = delta.get("content").and_then(Value::as_str).unwrap_or("");
            self.emit_text(&mut out, TextKind::Text, content);
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for tc in calls {
                    self.emit_tool_call(&mut out, tc);
                }
            }
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                // 空串在某些端点是「还没结束」的占位，不能当停止信号。
                if !fr.is_empty() {
                    self.stop_reason = Some(map_stop_reason(fr));
                    self.close_blocks(&mut out);
                }
            }
        }

        // 拿到 usage（且已经知道停止原因）⇒ 这一条流可以收口了。
        if has_usage && self.stop_reason.is_some() {
            self.finish(&mut out);
        }
        out
    }

    /// 流在 EOF 时（对端没发 `[DONE]`）补一次收口。
    ///
    /// 只有**已经拿到 `finish_reason`** 的流才收口：半截流被掐断时假装 `end_turn`
    /// 会让主循环把残缺回复当成完整回复（截断检测失效），那比缺一个 `message_stop` 更糟。
    pub fn finish_at_eof(&mut self) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        if self.stop_reason.is_none() {
            return out;
        }
        self.close_blocks(&mut out);
        self.finish(&mut out);
        out
    }

    /// 这条流是否已经正常收过口（单测 / 诊断用）。
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── ① 协议路由判定 ───────────────────────────────────────────────

    #[test]
    fn provider_env_wins_over_base_url() {
        assert_eq!(
            resolve_protocol(Some("openai"), "https://api.deepseek.com/anthropic"),
            ApiProtocol::OpenAiChat
        );
        assert_eq!(
            resolve_protocol(Some("OpenAI_Compat"), "https://api.openai.com/v1"),
            ApiProtocol::OpenAiChat
        );
        assert_eq!(
            resolve_protocol(Some("openai-compat"), "https://x.example.com"),
            ApiProtocol::OpenAiChat
        );
        assert_eq!(
            resolve_protocol(Some("anthropic"), "https://api.openai.com/v1"),
            ApiProtocol::AnthropicMessages
        );
        // 认不出的 provider 值不猜，回落到 base_url 判定
        assert_eq!(
            resolve_protocol(Some("whatever"), "https://openrouter.ai/api/v1"),
            ApiProtocol::OpenAiChat
        );
    }

    #[test]
    fn unset_provider_falls_back_to_base_url_with_anthropic_default() {
        // 未设 provider：老配置必须 100% 走 Anthropic
        assert_eq!(
            resolve_protocol(None, "https://api.anthropic.com"),
            ApiProtocol::AnthropicMessages
        );
        assert_eq!(
            resolve_protocol(None, "https://relay.example.com/some/path/"),
            ApiProtocol::AnthropicMessages
        );
        // DeepSeek 的 Anthropic 兼容口：末尾 `/anthropic` ⇒ Anthropic
        assert_eq!(
            resolve_protocol(None, "https://api.deepseek.com/anthropic"),
            ApiProtocol::AnthropicMessages
        );
        // OpenAI 系 ⇒ OpenAiChat
        assert_eq!(
            resolve_protocol(None, "https://api.openai.com/v1"),
            ApiProtocol::OpenAiChat
        );
        assert_eq!(
            resolve_protocol(None, "https://openrouter.ai/api/v1"),
            ApiProtocol::OpenAiChat
        );
        assert_eq!(
            resolve_protocol(None, "https://x.example.com/v1/chat/completions"),
            ApiProtocol::OpenAiChat
        );
    }

    // ── ② endpoint 拼接 ──────────────────────────────────────────────

    #[test]
    fn anthropic_endpoint_is_byte_identical_to_legacy_format() {
        // 与改造前 `format!("{}/v1/messages", base.trim_end_matches('/'))` 逐字节一致
        for base in [
            "https://api.anthropic.com",
            "https://api.anthropic.com/",
            "https://api.deepseek.com/anthropic",
            "https://api.deepseek.com/anthropic/",
        ] {
            assert_eq!(
                build_endpoint(ApiProtocol::AnthropicMessages, base),
                format!("{}/v1/messages", base.trim_end_matches('/'))
            );
        }
        // 已经是完整端点 ⇒ 不重复拼
        assert_eq!(
            build_endpoint(ApiProtocol::AnthropicMessages, "https://x.example.com/v1/messages"),
            "https://x.example.com/v1/messages"
        );
    }

    #[test]
    fn openai_endpoint_appends_v1_chat_completions_exactly_once() {
        assert_eq!(
            build_endpoint(ApiProtocol::OpenAiChat, "https://api.openai.com"),
            "https://api.openai.com/v1/chat/completions"
        );
        // DeepSeek 的 OpenAI 口：base 已经带 /v1
        assert_eq!(
            build_endpoint(ApiProtocol::OpenAiChat, "https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            build_endpoint(ApiProtocol::OpenAiChat, "https://api.deepseek.com/v1/"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        // 已经给了完整端点 ⇒ 原样
        assert_eq!(
            build_endpoint(ApiProtocol::OpenAiChat, "https://x.example.com/v1/chat/completions"),
            "https://x.example.com/v1/chat/completions"
        );
        // 同一个 base_url 走两条协议 ⇒ 两个不同端点
        let base = "https://api.deepseek.com";
        assert_eq!(
            build_endpoint(ApiProtocol::AnthropicMessages, base),
            "https://api.deepseek.com/v1/messages"
        );
        assert_eq!(
            build_endpoint(ApiProtocol::OpenAiChat, base),
            "https://api.deepseek.com/v1/chat/completions"
        );
    }

    // ── ③ 请求体转换 ────────────────────────────────────────────────

    #[test]
    fn body_conversion_keeps_system_multi_turn_and_tools() {
        let anthropic = json!({
            "model": "deepseek-chat",
            "max_tokens": 4096,
            "stream": true,
            "system": [
                { "type": "text", "text": "你是 A", "cache_control": { "type": "ephemeral" } },
                { "type": "text", "text": "你是 B" }
            ],
            "messages": [
                { "role": "user", "content": [
                    { "type": "text", "text": "看这张图", "cache_control": { "type": "ephemeral" } },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "QUJD" } }
                ] },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "嗯……" },
                    { "type": "text", "text": "我读一下" },
                    { "type": "tool_use", "id": "toolu_1", "name": "Read", "input": { "path": "a.txt" } }
                ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "toolu_1", "content": [
                        { "type": "text", "text": "文件内容" }
                    ] },
                    { "type": "text", "text": "继续" }
                ] }
            ],
            "tools": [
                {
                    "name": "Read",
                    "description": "读文件",
                    "input_schema": { "type": "object", "properties": { "path": { "type": "string" } } },
                    "cache_control": { "type": "ephemeral" }
                }
            ],
            "thinking": { "type": "enabled", "budget_tokens": 1024 }
        });

        let openai = anthropic_body_to_openai(&anthropic);
        assert_eq!(openai["model"], json!("deepseek-chat"));
        assert_eq!(openai["max_tokens"], json!(4096));
        assert_eq!(openai["stream"], json!(true));
        assert_eq!(openai["stream_options"]["include_usage"], json!(true));
        // Anthropic 专有字段不得外泄（OpenAI 侧会 400）
        assert!(openai.get("thinking").is_none());
        assert!(openai.get("system").is_none());

        let msgs = openai["messages"].as_array().expect("messages");
        assert_eq!(msgs.len(), 5, "system + user + assistant + tool + user: {msgs:?}");
        assert_eq!(msgs[0]["role"], json!("system"));
        assert_eq!(msgs[0]["content"], json!("你是 A\n\n你是 B"));
        // 多模态 user：文本 + image_url(data URL)，cache_control 被丢掉
        assert_eq!(msgs[1]["role"], json!("user"));
        assert_eq!(msgs[1]["content"][0], json!({ "type": "text", "text": "看这张图" }));
        assert_eq!(
            msgs[1]["content"][1]["image_url"]["url"],
            json!("data:image/png;base64,QUJD")
        );
        // assistant：thinking 丢弃，文本保留，tool_use → tool_calls（arguments 是字符串）
        assert_eq!(msgs[2]["role"], json!("assistant"));
        assert_eq!(msgs[2]["content"], json!("我读一下"));
        assert_eq!(msgs[2]["reasoning_content"], json!("嗯……"));
        assert_eq!(msgs[2]["tool_calls"][0]["id"], json!("toolu_1"));
        assert_eq!(msgs[2]["tool_calls"][0]["type"], json!("function"));
        assert_eq!(msgs[2]["tool_calls"][0]["function"]["name"], json!("Read"));
        let args = msgs[2]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("arguments 必须是 JSON 字符串");
        assert_eq!(
            serde_json::from_str::<Value>(args).unwrap(),
            json!({ "path": "a.txt" })
        );
        // tool_result → role: tool，随后才是用户文本
        assert_eq!(msgs[3]["role"], json!("tool"));
        assert_eq!(msgs[3]["tool_call_id"], json!("toolu_1"));
        assert_eq!(msgs[3]["content"], json!("文件内容"));
        assert_eq!(msgs[4]["role"], json!("user"));
        assert_eq!(msgs[4]["content"], json!("继续"));
        // tools：input_schema → parameters，cache_control 丢掉
        assert_eq!(openai["tools"][0]["type"], json!("function"));
        assert_eq!(openai["tools"][0]["function"]["name"], json!("Read"));
        assert_eq!(
            openai["tools"][0]["function"]["parameters"]["properties"]["path"]["type"],
            json!("string")
        );
        assert!(openai["tools"][0].get("cache_control").is_none());
    }

    #[test]
    fn body_conversion_handles_plain_string_system_and_no_tools() {
        let anthropic = json!({
            "model": "gpt-4o-mini",
            "max_tokens": 128,
            "stream": false,
            "system": "纯字符串系统提示",
            "messages": [{ "role": "user", "content": "你好" }]
        });
        let openai = anthropic_body_to_openai(&anthropic);
        assert_eq!(openai["messages"][0]["content"], json!("纯字符串系统提示"));
        assert_eq!(openai["messages"][1], json!({ "role": "user", "content": "你好" }));
        assert!(openai.get("tools").is_none(), "没有工具就不许发 tools 字段");
        assert_eq!(openai["stream"], json!(false));
        assert!(openai.get("stream_options").is_none(), "非流式不要 stream_options");
    }

    // ── ④ SSE 流式翻译 ──────────────────────────────────────────────

    /// 从事件序列里挑出某类事件。
    fn of_type<'a>(events: &'a [Value], ty: &str) -> Vec<&'a Value> {
        events
            .iter()
            .filter(|e| e.get("type").and_then(Value::as_str) == Some(ty))
            .collect()
    }

    #[test]
    fn stream_translates_content_and_reasoning_into_text_and_thinking_blocks() {
        let mut a = OpenAiStreamAdapter::new();
        let mut all: Vec<Value> = Vec::new();
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"role":"assistant","content":""},"finish_reason":null}]}"#,
        ));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"reasoning_content":"先想"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"reasoning_content":"一想"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"content":"你好"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"content":"，世界"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#));
        all.extend(a.feed_sse_data(
            r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#,
        ));
        all.extend(a.feed_sse_data("[DONE]"));

        assert_eq!(of_type(&all, "message_start").len(), 1, "message_start 只能一次");
        assert_eq!(of_type(&all, "message_stop").len(), 1, "message_stop 只能一次");
        assert!(a.is_finished());

        // thinking 块 = index 0，text 块 = index 1（顺序开块）
        let starts = of_type(&all, "content_block_start");
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0]["index"], json!(0));
        assert_eq!(starts[0]["content_block"]["type"], json!("thinking"));
        assert_eq!(starts[1]["index"], json!(1));
        assert_eq!(starts[1]["content_block"]["type"], json!("text"));

        // 文本增量逐字保留
        let text: String = of_type(&all, "content_block_delta")
            .iter()
            .filter(|e| e["delta"]["type"] == json!("text_delta"))
            .map(|e| e["delta"]["text"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(text, "你好，世界");
        let thinking: String = of_type(&all, "content_block_delta")
            .iter()
            .filter(|e| e["delta"]["type"] == json!("thinking_delta"))
            .map(|e| e["delta"]["thinking"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(thinking, "先想一想");

        // 两个块都被关掉
        assert_eq!(of_type(&all, "content_block_stop").len(), 2);

        // usage 从 message_delta 带出去（主循环的 merge_input_usage 在这里补采）
        let md = of_type(&all, "message_delta");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0]["delta"]["stop_reason"], json!("end_turn"));
        assert_eq!(md[0]["usage"]["input_tokens"], json!(11));
        assert_eq!(md[0]["usage"]["output_tokens"], json!(7));

        // 收口之后再来 [DONE] 不得重复发 message_stop
        let again = a.feed_sse_data("[DONE]");
        assert!(of_type(&again, "message_stop").is_empty());
    }

    #[test]
    fn stream_reassembles_fragmented_tool_calls_into_input_json_deltas() {
        let mut a = OpenAiStreamAdapter::new();
        let mut all: Vec<Value> = Vec::new();
        // 分片：id/name 先到，arguments 分三帧拼出完整 JSON
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"Read","arguments":""}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":"}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#));
        all.extend(a.feed_sse_data("[DONE]"));

        let starts = of_type(&all, "content_block_start");
        assert_eq!(starts.len(), 1, "分片只开一个块: {starts:?}");
        assert_eq!(starts[0]["content_block"]["type"], json!("tool_use"));
        assert_eq!(starts[0]["content_block"]["id"], json!("call_a"));
        assert_eq!(starts[0]["content_block"]["name"], json!("Read"));

        let partial: String = of_type(&all, "content_block_delta")
            .iter()
            .filter(|e| e["delta"]["type"] == json!("input_json_delta"))
            .map(|e| e["delta"]["partial_json"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            serde_json::from_str::<Value>(&partial).unwrap(),
            json!({ "path": "a.txt" })
        );

        // tool_calls 停止原因 ⇒ Anthropic 的 tool_use
        let md = of_type(&all, "message_delta");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0]["delta"]["stop_reason"], json!("tool_use"));
    }

    #[test]
    fn stream_emits_parallel_tool_calls_on_distinct_block_indexes() {
        let mut a = OpenAiStreamAdapter::new();
        let mut all: Vec<Value> = Vec::new();
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"Read","arguments":"{}"}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","function":{"name":"Glob","arguments":"{}"}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#));
        all.extend(a.feed_sse_data("[DONE]"));

        let starts = of_type(&all, "content_block_start");
        assert_eq!(starts.len(), 2);
        assert_ne!(starts[0]["index"], starts[1]["index"], "两个调用必须在不同块");
        assert_eq!(starts[0]["content_block"]["name"], json!("Read"));
        assert_eq!(starts[1]["content_block"]["name"], json!("Glob"));
        assert_eq!(of_type(&all, "content_block_stop").len(), 2);
    }

    #[test]
    fn stream_finishes_on_done_without_usage_and_keeps_defaults_sane() {
        let mut a = OpenAiStreamAdapter::new();
        let mut all: Vec<Value> = Vec::new();
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"content":"只收 [DONE]"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#));
        // 没有 usage 帧，直接 [DONE]
        all.extend(a.feed_sse_data("[DONE]"));

        let md = of_type(&all, "message_delta");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0]["delta"]["stop_reason"], json!("max_tokens"));
        assert_eq!(md[0]["usage"]["input_tokens"], json!(0));
        assert_eq!(md[0]["usage"]["output_tokens"], json!(0));
        assert_eq!(of_type(&all, "message_stop").len(), 1);
        assert!(a.is_finished());
    }

    #[test]
    fn stream_reports_openai_prompt_cache_hits_as_cache_read_input_tokens() {
        let mut a = OpenAiStreamAdapter::new();
        let mut all: Vec<Value> = Vec::new();
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"content":"命中缓存"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#));
        all.extend(a.feed_sse_data(
            r#"{"choices":[],"usage":{"prompt_tokens":1200,"completion_tokens":42,"prompt_tokens_details":{"cached_tokens":900}}}"#,
        ));

        let md = of_type(&all, "message_delta");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0]["usage"]["input_tokens"], json!(1200));
        assert_eq!(md[0]["usage"]["output_tokens"], json!(42));
        assert_eq!(md[0]["usage"]["cache_read_input_tokens"], json!(900));
    }

    #[test]
    fn stream_reports_deepseek_prompt_cache_hit_tokens_as_cache_read_input_tokens() {
        let mut a = OpenAiStreamAdapter::new();
        let mut all: Vec<Value> = Vec::new();
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{"content":"DeepSeek 命中"}}]}"#));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#));
        all.extend(a.feed_sse_data(
            r#"{"choices":[],"usage":{"prompt_tokens":800,"completion_tokens":17,"prompt_cache_hit_tokens":640,"prompt_cache_miss_tokens":160}}"#,
        ));

        let md = of_type(&all, "message_delta");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0]["usage"]["input_tokens"], json!(800));
        assert_eq!(md[0]["usage"]["output_tokens"], json!(17));
        assert_eq!(md[0]["usage"]["cache_read_input_tokens"], json!(640));
    }

    #[test]
    fn stream_eof_flush_only_closes_streams_that_saw_finish_reason() {
        // 正常流：finish_reason 到了但端点没发 [DONE] 也没发 usage ⇒ EOF 补收口
        let mut ok = OpenAiStreamAdapter::new();
        let _ = ok.feed_sse_data(r#"{"choices":[{"delta":{"content":"半"}}]}"#);
        let _ = ok.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#);
        let tail = ok.finish_at_eof();
        assert_eq!(of_type(&tail, "message_stop").len(), 1);
        assert!(ok.is_finished());

        // 半截流：没见到 finish_reason ⇒ 绝不自作主张补 message_stop
        let mut broken = OpenAiStreamAdapter::new();
        let _ = broken.feed_sse_data(r#"{"choices":[{"delta":{"content":"被掐断"}}]}"#);
        let tail = broken.finish_at_eof();
        assert!(tail.is_empty(), "半截流不得假装正常收口: {tail:?}");
        assert!(!broken.is_finished());
    }

    #[test]
    fn stream_ignores_garbage_and_tool_index_mapping_is_stable() {
        let mut a = OpenAiStreamAdapter::new();
        // 非 JSON / 空帧 / 心跳一律不产事件（也不炸）
        assert!(a.feed_sse_data("").is_empty());
        assert!(a.feed_sse_data(": keep-alive").is_empty());
        assert!(a.feed_sse_data("{not json").is_empty());

        let mut all: Vec<Value> = Vec::new();
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":7,"id":"call_z","function":{"name":"Write","arguments":"{\"a\":1}"}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":7,"function":{"arguments":""}}]}}]}"#,
        ));
        all.extend(a.feed_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#));
        all.extend(a.feed_sse_data("[DONE]"));

        // 同一个 OpenAI index 复用同一个 Anthropic 块，只开一次
        assert_eq!(of_type(&all, "content_block_start").len(), 1);
        // 空的 arguments 帧不产生空 delta
        assert!(!of_type(&all, "content_block_delta")
            .iter()
            .any(|e| e["delta"]["partial_json"] == json!("")));
    }
}
