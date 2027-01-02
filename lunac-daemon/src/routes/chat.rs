//! 批次 3 / 2.4-A：会话标题的「真语义」总结端点。
//!
//! `POST /api/chat/summarize-title` 接收 `{ sessionId, turns: [{ user, answer }] }`，
//! 用极短提示词让轻量模型给出一个 10–16 字的会话标题并回写 `chat.db`。
//! 手动改过名的会话（`titleLocked`）直接跳过；网络 / 模型不可用时返回
//! `{ ok: false }`，由前端无感降级到本地规则，绝不把原始错误贴到界面。

use std::path::Path;

use serde_json::{json, Value};

use super::Response;

/// 标题最长 16 字（提示词要 10–16 字，超出就掐断）。
const TITLE_MAX_CHARS: usize = 16;
/// 送进模型的历史总长上限，避免把整段会话读进去。
const TRANSCRIPT_MAX_CHARS: usize = 1_200;
/// 单条消息截断长度。
const MESSAGE_MAX_CHARS: usize = 240;

/// Batch 2：模型必须给出一句**自然中文短语**，并且明确禁止旧的关键词拼接
/// （「测试 · 修复」这类机械前缀）—— 这是侧栏满屏僵硬标题的直接来源。
const TITLE_SYSTEM_PROMPT: &str = "你是会话标题生成器。读下面这段对话，用一句 6 到 14 字的中文自然短语概括用户在做什么，像人随手起的标题。禁止把「测试」「界面」「修复」「样式」这类关键词用「·」「/」「-」拼在一起，禁止引号、书名号、序号、句末标点，不要解释，不要复述提示词。";

/// 总结请求的 token 上限：`256` 避免带推理/思考过程的模型把预算吃光返回空文本。
const TITLE_MAX_TOKENS: u32 = 256;

/// `normalize_title` 认定的「纯意图关键词」段：出现在 `·` 拼接里就整段丢掉。
const KEYWORD_SEGMENTS: [&str; 12] = [
    "测试", "界面", "修复", "样式", "重构", "调试", "排查", "优化", "实现", "开发", "部署", "联调",
];

/// 只接这一条轻量端点，其余 `/api/chat/*` 仍然交给 `agent` 路由。
pub fn dispatch(root: &Path, method: &str, rest: &str, body: &[u8]) -> Option<Response> {
    match (method, rest.trim_end_matches('/')) {
        ("POST", "summarize-title") => Some(summarize_title(root, body)),
        _ => None,
    }
}

/// daemon 侧自动异步总结标题：在会话第 1 轮或第 3 轮 `result` 落盘后触发，
/// 即使用户切去别的会话，后台也能生成自然中文短标题并落库。
pub fn maybe_auto_summarize_title(root: &Path, session_id: &str) {
    let sid = session_id.trim();
    if sid.is_empty() || title_locked(root, sid) {
        return;
    }
    let raw = lunac_core::chat_history::session_json(root, sid);
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let current_title = doc.get("title").and_then(Value::as_str).unwrap_or("").trim();
    let msgs = doc
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let user_turns: Vec<String> = msgs
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::trim))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let assistant_turns: Vec<String> = msgs
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::trim))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if user_turns.is_empty() {
        return;
    }
    let needs_title = current_title.is_empty()
        || current_title == "新对话"
        || current_title == "未命名对话"
        || current_title.chars().count() > 18
        || user_turns.len() == 1
        || user_turns.len() == 3;
    if !needs_title {
        return;
    }
    let mut turns = Vec::new();
    for (idx, u) in user_turns.iter().take(4).enumerate() {
        let a = assistant_turns.get(idx).cloned().unwrap_or_default();
        turns.push(json!({ "user": u, "answer": a }));
    }
    let body = json!({ "sessionId": sid, "turns": turns }).to_string();
    let root_owned = root.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("lunac-title-summary".to_string())
        .spawn(move || {
            let _ = summarize_title(&root_owned, body.as_bytes());
        });
}

fn summarize_title(root: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return Response::error("400 Bad Request", "请求体必须是 JSON"),
    };
    let session_id = payload
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if session_id.is_empty() {
        return Response::error("400 Bad Request", "缺少 sessionId");
    }
    // 手动重命名过的会话一律不覆盖，直接跳过。
    if title_locked(root, &session_id) {
        return Response::ok(json!({ "ok": true, "skipped": "locked" }));
    }
    let transcript = transcript_text(&payload);
    if transcript.is_empty() {
        return Response::ok(json!({ "ok": false }));
    }
    let Some(model) = utility_model(root) else {
        return Response::ok(json!({ "ok": false }));
    };
    let Ok(raw) = lunac_core::model_probe::complete_text(
        &model,
        TITLE_SYSTEM_PROMPT,
        &transcript,
        TITLE_MAX_TOKENS,
    ) else {
        return Response::ok(json!({ "ok": false }));
    };
    let title = normalize_title(&raw);
    if title.is_empty() {
        return Response::ok(json!({ "ok": false }));
    }
    let written = lunac_core::chat_history::update(root, &session_id, |session| {
        if session
            .get("titleLocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return;
        }
        session["title"] = json!(title);
    })
    .is_ok();
    Response::ok(json!({ "ok": written, "title": title }))
}

fn title_locked(root: &Path, session_id: &str) -> bool {
    let raw = lunac_core::chat_history::session_json(root, session_id);
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|session| session.get("titleLocked").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// 分级路由里没有独立的 Utility 档：轻量总结走 `fast` 档（最短最快的那只），
/// 没配就回落当前活跃模型，再退到列表第一只。
fn utility_model(root: &Path) -> Option<Value> {
    let snapshot = lunac_core::agent::models_snapshot(root);
    let models = snapshot.get("savedModels").and_then(Value::as_array)?;
    if models.is_empty() {
        return None;
    }
    let pick = |id: &str| {
        models
            .iter()
            .find(|model| model.get("id").and_then(Value::as_str) == Some(id))
    };
    let fast = lunac_core::agent::load_routing_config(root).and_then(|config| config.tiers.fast);
    let active = snapshot
        .get("activeModelId")
        .and_then(Value::as_str)
        .unwrap_or("");
    fast.as_deref()
        .and_then(pick)
        .or_else(|| pick(active))
        .or_else(|| models.first())
        .cloned()
        .map(normalize_model_endpoint)
}

/// Batch 2：`complete_text` 会无条件拼 `{base}/chat/completions`，所以存成
/// `.../v1/chat/completions` 的 base_url 会被拼成 `.../chat/completions/chat/completions`
/// 并 404 —— 前端只看到 `{ ok: false }`，表现为「语义标题经常没生效」。这里先
/// 把已知的对话端点后缀剥回 base，再交给 `complete_text` 拼一次。
fn normalize_model_endpoint(mut model: Value) -> Value {
    let Some(url) = model.get("url").and_then(Value::as_str) else {
        return model;
    };
    let mut base = url.trim().trim_end_matches('/').to_string();
    let lower = base.to_ascii_lowercase();
    for suffix in ["/chat/completions", "/messages", "/completions"] {
        if lower.ends_with(suffix) {
            base.truncate(base.len() - suffix.len());
            break;
        }
    }
    let base = base.trim_end_matches('/').to_string();
    if !base.is_empty() && base != url {
        model["url"] = json!(base);
    }
    model
}

fn transcript_text(payload: &Value) -> String {
    let mut out = String::new();
    let Some(turns) = payload.get("turns").and_then(Value::as_array) else {
        return out;
    };
    for turn in turns {
        let user = turn.get("user").and_then(Value::as_str).unwrap_or("").trim();
        let answer = turn
            .get("answer")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !user.is_empty() {
            out.push_str("用户：");
            out.push_str(&clip(user, MESSAGE_MAX_CHARS));
            out.push('\n');
        }
        if !answer.is_empty() {
            out.push_str("助手：");
            out.push_str(&clip(answer, MESSAGE_MAX_CHARS));
            out.push('\n');
        }
        if out.chars().count() >= TRANSCRIPT_MAX_CHARS {
            break;
        }
    }
    clip(out.trim(), TRANSCRIPT_MAX_CHARS)
}

/// 模型偶尔还是会带引号、书名号、序号或「标题：」的壳，统一剥掉再掐到 16 字。
fn normalize_title(raw: &str) -> String {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let line = strip_title_prefix(line).trim();
    let cleaned: String = line
        .chars()
        .filter(|c| !is_wrapping(*c) && *c != '\n' && *c != '\r')
        .collect();
    let cleaned = cleaned
        .trim()
        .trim_end_matches(|c: char| is_trailing(c))
        .trim_start_matches(|c: char| is_trailing(c) || c.is_ascii_digit());
    clip(drop_keyword_prefixes(cleaned.trim()), TITLE_MAX_CHARS)
}

/// 剥掉模型爱加的「标题：」一类的前缀壳。
///
/// **只在冒号前确实是一个已知标签时才剥** —— 以前用 `rsplit(|c| c == '：' || c == ':')`
/// 取最后一段，会把正文里自带冒号的标题（`修复 HTTP 429: 配额上限`）砍成 `配额上限`，
/// 前半句直接丢掉。冒号前的部分去掉空白与标点后不匹配标签时，原样返回整行。
fn strip_title_prefix(line: &str) -> &str {
    // 模型常用的标题壳标签（比较时忽略大小写 / 空白 / 标点）。
    const LABELS: [&str; 4] = ["标题", "会话标题", "title", "summary"];
    let Some(idx) = line.find(|c| c == '：' || c == ':') else {
        return line;
    };
    // 只留字母数字（`is_alphanumeric` 对 CJK 也是 true），空白与标点一并去掉。
    let label: String = line[..idx]
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if !LABELS.contains(&label.as_str()) {
        return line;
    }
    line[idx..]
        .trim_start_matches(|c| c == '：' || c == ':')
        .trim()
}

/// 丢掉模型偶尔仍会输出的「测试 · 修复 · …」机械关键词前缀。
///
/// 只剥**整段恰好是意图关键词**的前导段；`抢救测试数据` 这类真标题整段不匹配，
/// 原样保留。剥完为空则退回原串，宁可用旧标题也不要空标题。
fn drop_keyword_prefixes(title: &str) -> &str {
    let rest = title.trim();
    let mut cursor = rest;
    loop {
        let trimmed = cursor.trim_start_matches(|c: char| is_trailing(c));
        let Some(idx) = trimmed.find(['·', '/', '|']) else {
            break;
        };
        let head = trimmed[..idx].trim();
        if !KEYWORD_SEGMENTS.contains(&head) {
            break;
        }
        let tail = trimmed[idx..].trim_start_matches(|c: char| is_trailing(c));
        if tail.is_empty() {
            break;
        }
        cursor = tail;
    }
    let kept = cursor.trim();
    if kept.is_empty() || kept == rest {
        rest
    } else {
        kept
    }
}

fn is_wrapping(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | '《' | '》' | '「' | '」' | '【' | '】'
    )
}

fn is_trailing(c: char) -> bool {
    matches!(
        c,
        '.' | '。' | '，' | ',' | '、' | '；' | ';' | '：' | ':' | '!' | '！' | '?' | '？'
            | '—' | '-' | '·' | ' ' | '\t' | '#' | '*'
    )
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_quotes_and_clamps_to_sixteen_chars() {
        assert_eq!(normalize_title("《重构审批卡的三个边界问题》"), "重构审批卡的三个边界问题");
        assert_eq!(
            normalize_title("标题：\"Antigravity 内联引用芯片设计\""),
            "Antigravity 内联引用"
        );
        assert_eq!(normalize_title("  1. 会话标题  "), "会话标题");
        assert_eq!(normalize_title(""), "");
    }

    #[test]
    fn drops_mechanical_keyword_prefixes_and_clamps() {
        // Batch 2：模型偶尔仍会吐回旧的「测试 · 修复」机械拼接 —— 前导关键词段整段丢掉。
        assert_eq!(normalize_title("测试 · 修复"), "修复");
        assert_eq!(normalize_title("测试 · 界面 · 11"), "11");
        assert_eq!(
            normalize_title("修复 · 帮我清理一下 c d盘"),
            "帮我清理一下 c d盘"
        );
        // 只剥「整段恰好是关键词」的前导段：真标题不能被误伤。
        assert_eq!(
            normalize_title("抢救测试数据"),
            "抢救测试数据"
        );
        // 关键词不在开头时不动它。
        assert_eq!(
            normalize_title("侧栏标题测试"),
            "侧栏标题测试"
        );
        // 提示词要求 6–14 字；超长仍按 TITLE_MAX_CHARS 掐断。
        assert_eq!(normalize_title(&"标".repeat(40)), "标".repeat(TITLE_MAX_CHARS));
        // 全是关键词的拼接不能被清成空标题。
        assert_eq!(normalize_title("测试 ·"), "测试");
    }

    #[test]
    fn title_prompt_bans_keyword_glue_and_asks_six_to_fourteen_chars() {
        assert!(TITLE_SYSTEM_PROMPT.contains("6 到 14 字"));
        assert!(TITLE_SYSTEM_PROMPT.contains("禁止"));
        assert!(TITLE_SYSTEM_PROMPT.contains('·'));
        // 64 token 会被带推理的模型吃光 ⇒ 空返回 ⇒ 前端静默降级。
        assert!(TITLE_MAX_TOKENS >= 128);
    }

    #[test]
    fn strips_a_stored_chat_endpoint_back_to_its_base() {
        // `complete_text` 自己会拼 `/chat/completions`；存成完整端点就会 404。
        let model = json!({ "url": "https://api.x.com/v1/chat/completions/", "model": "m" });
        assert_eq!(
            normalize_model_endpoint(model)["url"],
            json!("https://api.x.com/v1")
        );
        let anthropic = json!({ "url": "https://api.anthropic.com/v1/messages", "model": "m" });
        assert_eq!(
            normalize_model_endpoint(anthropic)["url"],
            json!("https://api.anthropic.com/v1")
        );
        // 已经是 base 的不动它。
        let base = json!({ "url": "https://api.x.com/v1", "model": "m" });
        assert_eq!(normalize_model_endpoint(base)["url"], json!("https://api.x.com/v1"));
    }

    /// Batch 2：标题总结走 `complete_text`；Anthropic 模型（provider 含
    /// anthropic / claude，或 url 含 anthropic）必须被认成 `/v1/messages` 协议，
    /// 否则会去 POST `/chat/completions` 吃 404。
    #[test]
    fn recognizes_anthropic_models_for_title_summary() {
        let anthropic = normalize_model_endpoint(json!({
            "url": "https://api.anthropic.com/v1/messages",
            "provider": "anthropic",
            "model": "claude-sonnet-4-5",
        }));
        assert_eq!(
            anthropic["url"],
            json!("https://api.anthropic.com/v1"),
            "端点后缀要剥回 base"
        );
        assert!(lunac_core::model_probe::is_anthropic_protocol(&anthropic));

        // 只靠 url 含 anthropic 也能判出来。
        assert!(lunac_core::model_probe::is_anthropic_protocol(&json!({
            "url": "https://api.anthropic.com/v1",
            "model": "m",
        })));
        // provider 写 friend 名 claude 也算。
        assert!(lunac_core::model_probe::is_anthropic_protocol(&json!({
            "url": "https://gateway.x.test/v1",
            "provider": "Claude",
            "model": "m",
        })));
        // OpenAI 兼容厂商不能被误判。
        assert!(!lunac_core::model_probe::is_anthropic_protocol(&json!({
            "url": "https://api.deepseek.com/v1",
            "provider": "deepseek",
            "model": "deepseek-v4.1-flash",
        })));
    }

    #[test]
    fn keeps_colons_that_are_not_a_title_prefix() {
        // 冒号前的不是「标题 / title」这类标签 ⇒ 整行保留，不能砍掉前半句。
        assert_eq!(
            strip_title_prefix("修复 HTTP 429: 配额上限"),
            "修复 HTTP 429: 配额上限"
        );
        assert_eq!(
            strip_title_prefix("标题：修复 HTTP 429: 配额上限"),
            "修复 HTTP 429: 配额上限"
        );
        assert_eq!(strip_title_prefix("Session：不剥"), "Session：不剥");
        assert_eq!(strip_title_prefix("summary: rollout plan"), "rollout plan");

        // 正文里的冒号不能再吃掉前半句（超长时只按长度截断）。
        let title = normalize_title("标题：修复 HTTP 429: 配额上限");
        assert!(
            title.starts_with("修复 HTTP 429"),
            "冒号后的正文不该吃掉前半句: {title}"
        );
        assert_eq!(normalize_title("修复 HTTP 429: 配额上限"), title);
    }

    #[test]
    fn transcript_keeps_roles_and_skips_empty_sides() {
        let payload = json!({
            "turns": [
                { "user": "帮我重构审批卡", "answer": "我先看一下现有实现" },
                { "user": "再补测试", "answer": "" },
            ]
        });
        let text = transcript_text(&payload);
        assert!(text.contains("用户：帮我重构审批卡"));
        assert!(text.contains("助手：我先看一下现有实现"));
        assert!(text.contains("用户：再补测试"));
        assert!(!text.contains("助手：\n"));
    }
}