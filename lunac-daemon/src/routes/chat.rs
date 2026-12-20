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

const TITLE_SYSTEM_PROMPT: &str = "你是会话标题生成器。只输出一段 10 到 16 字的会话标题，中英文可混排；不要标点、引号、序号，不要解释，不要复述提示词。";

/// 只接这一条轻量端点，其余 `/api/chat/*` 仍然交给 `agent` 路由。
pub fn dispatch(root: &Path, method: &str, rest: &str, body: &[u8]) -> Option<Response> {
    match (method, rest.trim_end_matches('/')) {
        ("POST", "summarize-title") => Some(summarize_title(root, body)),
        _ => None,
    }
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
        64,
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
    clip(cleaned.trim(), TITLE_MAX_CHARS)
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