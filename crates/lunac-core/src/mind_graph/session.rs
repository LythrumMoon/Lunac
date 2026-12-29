//! 会话快照侧：事实抽取、巩固成 episode、以及从近期会话一键提炼建议。

use std::path::Path;

use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::Value;

use super::*;

pub(super) fn session_id_of(session: &Value) -> Result<&str, String> {
    session
        .get("id")
        .or_else(|| session.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "会话缺少 id".to_string())
}

pub(super) fn session_steps(session: &Value) -> Vec<&Value> {
    session
        .get("steps")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

pub(super) fn session_messages(session: &Value) -> Vec<&Value> {
    session
        .get("messages")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

/// 从会话快照里读上游蒸馏事实：`distilledFacts` / `distilled_facts` / `facts` 数组。
///
/// 元素可以是字符串，也可以是带 `text` / `fact` / `content` / `value` 字段的对象
/// （不同写入端的历史形状都兼容）。去重、限长、最多 12 条。
pub(super) fn session_distilled_facts(session: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in ["distilledFacts", "distilled_facts", "facts"] {
        let Some(items) = session.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let raw = match item {
                Value::String(text) => Some(text.as_str()),
                Value::Object(map) => ["text", "fact", "content", "value"]
                    .iter()
                    .find_map(|field| map.get(*field).and_then(Value::as_str)),
                _ => None,
            };
            let Some(raw) = raw else {
                continue;
            };
            let text = clip_chars(&normalize_text(raw), 300);
            if text.chars().count() < 4 || out.contains(&text) {
                continue;
            }
            out.push(text);
            if out.len() >= 12 {
                return out;
            }
        }
    }
    out
}

pub(super) fn step_kind(step: &Value) -> &str {
    step.get("kind").and_then(Value::as_str).unwrap_or("")
}

pub(super) fn step_text(step: &Value) -> String {
    if let Some(text) = step.get("text").and_then(Value::as_str) {
        if !text.trim().is_empty() {
            return text.to_string();
        }
    }
    if let Some(detail) = step.get("detail").and_then(Value::as_str) {
        if !detail.trim().is_empty() {
            return detail.to_string();
        }
    }
    step.get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// `Skill` 工具卡里的技能 key：`detail` 是前端压平的 JSON（`{"skill":"release"}`）。
pub(super) fn skill_key_of(step: &Value) -> Option<String> {
    if let Some(skill) = step
        .get("skill")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|skill| !skill.is_empty())
    {
        return Some(skill.to_string());
    }
    let detail = step.get("detail").and_then(Value::as_str)?.trim();
    if detail.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(detail) {
        for key in ["skill", "name", "key"] {
            if let Some(skill) = value
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|skill| !skill.is_empty())
            {
                return Some(skill.to_string());
            }
        }
    }
    Some(clip_chars(detail, 64))
}

pub(super) fn looks_like_failure(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "error",
        "failed",
        "failure",
        "denied",
        "not found",
        "失败",
        "错误",
        "异常",
        "拒绝",
        "不存在",
        "超时",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// 先失败、随后又拿到一次非失败结果 = 恢复（确定性单遍扫描）。
pub(super) fn detect_failure_recovery(steps: &[&Value]) -> bool {
    let mut failed = false;
    for step in steps {
        if step_kind(step) != "toolResult" && step_kind(step) != "tool_result" {
            continue;
        }
        let text = step_text(step);
        if looks_like_failure(&text) {
            failed = true;
        } else if failed && !text.trim().is_empty() {
            return true;
        }
    }
    false
}

pub(super) fn detect_user_correction(steps: &[&Value]) -> bool {
    const MARKERS: &[&str] = &[
        "不对",
        "错了",
        "不是这样",
        "重来",
        "改成",
        "其实",
        "应该是",
        "纠正",
        "wrong",
        "incorrect",
        "actually",
        "instead",
    ];
    steps
        .iter()
        .filter(|step| step_kind(step) == "user")
        .any(|step| {
            let text = step_text(step).to_ascii_lowercase();
            MARKERS.iter().any(|marker| text.contains(marker))
        })
}

/// 工作区非空 -> `project:<short_hash>`；否则 `ai`（与 `validate_scope` 完全兼容）。
pub(super) fn session_scope(session: &Value) -> String {
    let workspace = session
        .get("workspace")
        .or_else(|| session.get("workspacePath"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|workspace| !workspace.is_empty());
    match workspace {
        Some(path) => format!("project:{}", short_hash(path)),
        None => "ai".to_string(),
    }
}

/// 提案目标：优先落在本次用到的技能节点上，否则用同标题规则 / 新语义路径。
pub(super) fn session_proposal_target(
    facts: &SessionFacts,
    conn: &Connection,
    scope: &str,
    title: &str,
) -> Result<(String, String), String> {
    if let Some(skill) = facts.applied_skills.first() {
        let node_id = format!("skill:{skill}");
        let before = load_node(conn, &node_id)?
            .map(|node| node.body)
            .unwrap_or_default();
        return Ok((format!("mind://global/procedure/{node_id}"), before));
    }
    let target_path = proposal_target_path(scope, "semantic", title);
    let before = find_target_rule(conn, scope, title)?.unwrap_or_default();
    Ok((target_path, before))
}

/// 工具 / 技能节点放在 `global`：它们不是敏感人格，任何作用域都能通过边引用。
pub(super) fn ensure_related_nodes(
    conn: &Connection,
    used_tools: &[String],
    applied_skills: &[String],
    now: i64,
) -> Result<(), String> {
    for tool in used_tools {
        let id = format!("tool:{tool}");
        // 已存在的节点一律不重写：慢循环只允许「新增缺失节点 + 强化」，绝不改活跃正文。
        if node_scope_kind(conn, &id)?.is_some() {
            continue;
        }
        let node = NodeInput::new(
            id,
            "capability",
            "global",
            tool.clone(),
            format!("工具能力：{tool}"),
        );
        upsert_node_in(conn, &node, now)?;
    }
    for skill in applied_skills {
        let id = format!("skill:{skill}");
        if node_scope_kind(conn, &id)?.is_some() {
            continue;
        }
        let node = NodeInput::new(
            id,
            "procedure",
            "global",
            skill.clone(),
            format!("技能流程：{skill}"),
        );
        upsert_node_in(conn, &node, now)?;
    }
    Ok(())
}

pub(super) fn clear_episode_edges(conn: &Connection, episode_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM mind_edges WHERE src_id = ?1",
        params![episode_id],
    )
    .map_err(|e| format!("清理旧 episode 边失败: {e}"))?;
    Ok(())
}

/// 把一份已落盘的会话快照巩固成 `ep:<session_id>`：episode 节点 + `used_tool` /
/// `applied_skill` 边 + 同域节点强化；只有 `surprise >= SURPRISE_GATE` 且会话有
/// 实质内容时才写 `pending` 提案。
///
/// 这是**慢循环**入口：不阻塞、不触碰活跃 `Persona` / `Procedure`（技能节点只在
/// 缺失时创建，已有节点只强化，从不改正文 / 作用域）。
pub fn consolidate_session_snapshot(
    root: &Path,
    session: &Value,
) -> Result<ConsolidationReport, String> {
    let id = session_id_of(session)?;
    let facts = SessionFacts::collect(session);
    let scope = session_scope(session);
    let title = facts.title(session, id);
    let episode_id = format!("ep:{id}");
    let now = now_ms();

    // 先保证边两端都存在，再清掉本 episode 的旧边（工具集合可能变少）。
    let conn = open(root)?;
    ensure_related_nodes(&conn, &facts.used_tools, &facts.applied_skills, now)?;
    let novelty = semantic_novelty(
        &conn,
        &format!("{title} {}", facts.body()),
        &episode_id,
    )?;
    let surprise = facts.surprise(novelty);
    let (target_path, before_text) = session_proposal_target(&facts, &conn, &scope, &title)?;
    clear_episode_edges(&conn, &episode_id)?;
    drop(conn);

    let mut related: Vec<RelatedEdge> = Vec::new();
    for tool in &facts.used_tools {
        related.push(RelatedEdge {
            dst_id: format!("tool:{tool}"),
            kind: "used_tool".to_string(),
            weight: 1.0,
        });
    }
    for skill in &facts.applied_skills {
        related.push(RelatedEdge {
            dst_id: format!("skill:{skill}"),
            kind: "applied_skill".to_string(),
            weight: 1.0,
        });
    }

    let body = facts.body();
    let content = ProposalContent {
        target_path,
        before_text,
        after_text: facts.proposal_after_text(),
        rationale: facts.rationale(novelty, surprise),
        source_excerpt: facts.source_excerpt(),
        novelty,
        substantive: facts.substantive(),
    };
    let episode = EpisodeInput {
        id: episode_id.clone(),
        scope,
        title,
        body,
        surprise,
        confidence: 0.7,
        related,
        now_ms: Some(now),
    };
    let report = consolidate_episode_with_content(root, &episode, Some(&content))?;

    // 会话被编辑到低惊喜后，旧的 pending 提案不能继续悬着。
    if !report.gated {
        let conn = open(root)?;
        conn.execute(
            "DELETE FROM mind_proposals WHERE id = ?1 AND status = 'pending'",
            params![format!("prop:{episode_id}")],
        )
        .map_err(|e| format!("清理过期认知提案失败: {e}"))?;
    }
    Ok(report)
}

/// 一次「从近期会话提炼建议」的结果。
#[derive(Clone, Debug, Default, Serialize)]
pub struct DistillReport {
    pub sessions_scanned: usize,
    pub proposals_created: usize,
    pub pending_total: usize,
}

/// 一键提炼：把 `chat.db` 里最近的 `max_sessions` 条有效会话重新过一遗慢循环。
///
/// 与 `chat_history` 自动巩固调的是同一个 `consolidate_session_snapshot`，因此：
///   · 只写 `mind_proposals`（`pending`），**绝不**自动修改活跃人格 / 技能；
///   · 提案 id 是 `prop:ep:<session_id>`，重复点击只会刷新同一条，不会生成重复条目；
///   · 已批准 / 已拒绝的提案不会被重新翻成 `pending`。
///   · 去噪：一次性查询 / 测试 / 评分指令（无持久偏好信号）整条跳过；
///   · 用户真删除过的提案（指纹在黑名单里）永不复活。
///
/// `max_sessions == 0` 时用默认的 10 条。会话为空库时安静返回零计数。
pub fn distill_recent_sessions(
    root: &Path,
    max_sessions: usize,
) -> Result<DistillReport, String> {
    let limit = if max_sessions == 0 {
        DEFAULT_DISTILL_SESSIONS
    } else {
        max_sessions
    };
    let sessions = crate::chat_history::recent_sessions(root, limit);
    let mut report = DistillReport {
        sessions_scanned: sessions.len(),
        ..DistillReport::default()
    };
    for session in &sessions {
        // 去噪：一次性查询 / 测试 / 评分指令不进待审提案（含持久偏好信号的才保留）。
        if distill_candidate_is_noise(&SessionFacts::collect(session)) {
            continue;
        }
        // 已被真删除的提案在 `consolidate_episode_with_content` 里按指纹跳过，永不复活。
        let outcome = consolidate_session_snapshot(root, session)?;
        if outcome.proposal_id.is_some() {
            report.proposals_created += 1;
        }
    }
    report.pending_total = pending_proposal_count(root)?;
    Ok(report)
}

/// 持久偏好 / 纠正 / 规范信号词：命中才算值得沉淀进认知库的候选。
pub(super) const PERSISTENT_SIGNALS: &[&str] = &[
    "以后", "不要", "禁止", "必须", "一律", "偏好", "记住", "默认", "规范", "风格", "称呼",
];

/// 一次性查询 / 测试 / 评分指令的开头词：不含持久信号的这类句子只配当一次性请求。
pub(super) const ONE_OFF_QUERY_PREFIXES: &[&str] = &[
    "看一下", "查看", "帮我", "评分", "测试", "修改一个", "怎么", "为什么", "是什么",
];

pub(super) fn has_persistent_signal(text: &str) -> bool {
    PERSISTENT_SIGNALS
        .iter()
        .any(|marker| text.contains(marker))
}

/// 一次性查询句：以查询 / 测试 / 评分指令开头，且完全不含持久偏好信号词。
pub(super) fn is_one_off_query(text: &str) -> bool {
    let trimmed = text.trim_start_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, '-' | '*' | '+' | '>' | '·' | '。' | '，' | ',')
    });
    if trimmed.is_empty() || has_persistent_signal(trimmed) {
        return false;
    }
    ONE_OFF_QUERY_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// 提炼去噪：跳过纯一次性问答 / 测试 / 评分会话，只保留有持久价值的高质量提案。
///
/// 会话含用户纠正、失败后恢复、上游蒸馏事实，或提案正文里出现明确持久偏好信号
/// （「以后 / 不要 / 禁止 / 必须 / 一律 / 偏好 / 记住 / 默认 / 规范 / 风格 / 称呼」）时保留；
/// 否则当且仅当每一轮用户输入都是一次性查询指令时整条跳过。
pub(super) fn distill_candidate_is_noise(facts: &SessionFacts) -> bool {
    if facts.user_correction || facts.failed_and_recovered || !facts.distilled_facts.is_empty() {
        return false;
    }
    if has_persistent_signal(&facts.proposal_after_text()) {
        return false;
    }
    let prompts: Vec<&str> = facts
        .user_prompts
        .iter()
        .map(|prompt| prompt.trim())
        .filter(|prompt| !prompt.is_empty())
        .collect();
    if prompts.is_empty() {
        return false;
    }
    prompts.iter().all(|prompt| is_one_off_query(prompt))
}

pub(super) fn pending_proposal_count(root: &Path) -> Result<usize, String> {
    let conn = open(root)?;
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_proposals WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计待审提案失败: {e}"))?;
    Ok(count.max(0) as usize)
}
