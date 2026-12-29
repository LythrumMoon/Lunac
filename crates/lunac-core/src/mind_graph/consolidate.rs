//! 慢循环巩固：episode 落库、节点强化，以及从会话快照里抽事实的 `SessionFacts`。

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use super::*;

// ── 慢循环巩固 + 人类主权闸 ──────────────────────────────────────────

/// 离线巩固一个 episode：落库 episode 节点与边、强化被命中的节点，并按
/// Titans 惊喜阈值生成 `pending` proposal（**绝不**直接改活跃人格 / 技能）。
pub fn consolidate_episode(
    root: &Path,
    episode: &EpisodeInput,
) -> Result<ConsolidationReport, String> {
    consolidate_episode_with_content(root, episode, None)
}

/// `content` 由会话慢循环显式传入结构化审阅内容；`None` 时从 episode 现场推导。
pub(super) fn consolidate_episode_with_content(
    root: &Path,
    episode: &EpisodeInput,
    content: Option<&ProposalContent>,
) -> Result<ConsolidationReport, String> {
    let mut conn = open(root)?;
    let now = episode.now_ms.unwrap_or_else(now_ms);
    let episode_id = if episode.id.trim().is_empty() {
        format!("episode:{}", now)
    } else {
        episode.id.clone()
    };
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开巩固事务失败: {e}"))?;

    let node = NodeInput {
        id: episode_id.clone(),
        kind: "episode".to_string(),
        scope: episode.scope.clone(),
        title: episode.title.clone(),
        body: episode.body.clone(),
        effect_class: "read_only".to_string(),
        tau_hours: DEFAULT_TAU_HOURS,
        surprise: episode.surprise,
        confidence: episode.confidence.clamp(0.0, 1.0),
        promoted: false,
    };
    upsert_node_in(&tx, &node, now)?;

    let mut reinforced: Vec<String> = Vec::new();
    for (index, related) in episode.related.iter().enumerate() {
        let edge = EdgeInput {
            id: format!("{episode_id}:edge{index}"),
            src_id: episode_id.clone(),
            dst_id: related.dst_id.clone(),
            kind: related.kind.clone(),
            scope_boundary: String::new(),
            weight: if related.weight > 0.0 {
                related.weight
            } else {
                1.0
            },
            tau_hours: DEFAULT_TAU_HOURS,
            verified_count: 1,
            promoted: false,
            updated_ms: Some(now),
        };
        upsert_edge_in(&tx, &edge, now)?;
        reinforce_node(&tx, &related.dst_id, now)?;
        reinforced.push(related.dst_id.clone());
    }

    // 没有显式关系时，用标题再召回一次同域节点做强化（LTC 慢变量更新）。
    if episode.related.is_empty() && !episode.title.trim().is_empty() {
        for candidate in seed_nodes(&tx, &episode.title, 5)? {
            if candidate.id == episode_id || !shares_scope(&candidate.scope, &episode.scope) {
                continue;
            }
            reinforce_node(&tx, &candidate.id, now)?;
            reinforced.push(candidate.id);
        }
    }
    reinforced.sort();
    reinforced.dedup();

    // 闸门 = 惊喜度够高 **且** 会话有实质内容：单轮寒暄不该变成待审建议。
    let gated = episode.surprise >= SURPRISE_GATE
        && (content.is_none() || content.is_some_and(|content| content.substantive));
    let mut proposal_id = None;
    if gated {
        let id = format!("prop:{episode_id}");
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM mind_proposals WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("读取认知提案失败: {e}"))?;
        if status.as_deref() != Some("pending") {
            // 结构化提案：建议正文完整入库，原始对话只进 source_excerpt。
            let derived;
            let content = match content {
                Some(content) => content,
                None => {
                    derived = ProposalContent {
                        target_path: proposal_target_path(&episode.scope, "semantic", &episode.title),
                        before_text: find_target_rule(&tx, &episode.scope, &episode.title)?
                            .unwrap_or_default(),
                        after_text: episode.body.trim().to_string(),
                        rationale: format!(
                            "慢循环巩固：惊喜度 {:.2} 超过 {:.2} 闸门，建议沉淀为可复用认知。",
                            episode.surprise, SURPRISE_GATE
                        ),
                        source_excerpt: clip_chars(episode.body.trim(), SOURCE_EXCERPT_CHARS),
                        novelty: episode.surprise,
                        substantive: true,
                    };
                    &derived
                }
            };
            let body = if content.after_text.trim().is_empty() {
                crate::mind_embed::distill_offline_summary(&episode.body)
            } else {
                content.after_text.trim().to_string()
            };
            // 永不复活：用户真删除过的提案（内容指纹已进黑名单）不得被任何入口重新写出。
            let dismissed = fingerprint_dismissed(&tx, &proposal_fingerprint(&episode.title, &body))?;
            if !dismissed {
                tx.execute(
                    "INSERT INTO mind_proposals
                     (id, kind, scope, title, body, source_episode_id, surprise, status, created_ms,
                      target_path, before_text, after_text, rationale, source_excerpt, novelty)
                     VALUES (?1, 'semantic', ?2, ?3, ?4, ?5, ?6, 'pending', ?7,
                             ?8, ?9, ?10, ?11, ?12, ?13)
                     ON CONFLICT(id) DO UPDATE SET
                        scope = excluded.scope,
                        title = excluded.title,
                        body = excluded.body,
                        surprise = excluded.surprise,
                        status = 'pending',
                        created_ms = excluded.created_ms,
                        target_path = excluded.target_path,
                        before_text = excluded.before_text,
                        after_text = excluded.after_text,
                        rationale = excluded.rationale,
                        source_excerpt = excluded.source_excerpt,
                        novelty = excluded.novelty",
                    params![
                        id,
                        episode.scope,
                        episode.title,
                        body,
                        episode_id,
                        episode.surprise,
                        now,
                        content.target_path,
                        content.before_text,
                        content.after_text,
                        content.rationale,
                        content.source_excerpt,
                        content.novelty,
                    ],
                )
                .map_err(|e| format!("写入认知提案失败: {e}"))?;
                proposal_id = Some(id);
            }
        }
    }

    tx.commit().map_err(|e| format!("提交巩固事务失败: {e}"))?;
    Ok(ConsolidationReport {
        episode_id,
        reinforced,
        proposal_id,
        gated,
    })
}

pub(super) fn reinforce_node(conn: &Connection, id: &str, now: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE mind_nodes
            SET tau_hours = MIN(tau_hours * 1.15, 8760.0),
                hit_count = hit_count + 1,
                last_hit_ms = ?2
          WHERE id = ?1",
        params![id, now],
    )
    .map_err(|e| format!("强化认知节点失败: {e}"))?;
    Ok(())
}

/// 提案目标的稳定路径：作用域 + 种类 + 标题哈希。
pub(super) fn proposal_target_path(scope: &str, kind: &str, title: &str) -> String {
    format!(
        "mind://{}/{}/{}",
        scope.trim(),
        kind.trim(),
        short_hash(title.trim())
    )
}

/// 同作用域同标题的既有规则正文；没有就是「新规则」。
pub(super) fn find_target_rule(conn: &Connection, scope: &str, title: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT body FROM mind_nodes
          WHERE scope = ?1 AND title = ?2
          ORDER BY promoted DESC, hit_count DESC LIMIT 1",
        params![scope, title],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| format!("读取目标规则失败: {e}"))
}

// ── 会话快照 -> 慢循环巩固（Stage 3B / CMD-089）─────────────────────

/// 一份会话快照里真正值得进认知库的事实。
#[derive(Clone, Debug, Default)]
pub(super) struct SessionFacts {
    pub(super) user_prompts: Vec<String>,
    pub(super) final_summary: String,
    /// 上游记忆候选蒸馏出的持久事实（`session.distilledFacts` / `facts` 数组）。
    pub(super) distilled_facts: Vec<String>,
    pub(super) used_tools: Vec<String>,
    pub(super) applied_skills: Vec<String>,
    pub(super) failed_and_recovered: bool,
    pub(super) user_correction: bool,
}

impl SessionFacts {
    /// 从 `ChatSession` 的落盘形状（`messages` + `steps`）里抽事实。
    pub(super) fn collect(session: &Value) -> Self {
        let steps = session_steps(session);
        let messages = session_messages(session);
        let mut facts = Self::default();

        for step in &steps {
            if step_kind(step) == "user" {
                let text = step_text(step);
                if !text.trim().is_empty() {
                    facts.user_prompts.push(text);
                }
            }
        }
        if facts.user_prompts.is_empty() {
            for message in &messages {
                if message.get("role").and_then(Value::as_str) == Some("user") {
                    let text = message
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        facts.user_prompts.push(text);
                    }
                }
            }
        }

        for step in &steps {
            if step_kind(step) == "assistant" {
                let text = step_text(step);
                if !text.trim().is_empty() {
                    facts.final_summary = text;
                }
            }
        }
        if facts.final_summary.is_empty() {
            for message in messages.iter().rev() {
                if message.get("role").and_then(Value::as_str) == Some("assistant") {
                    let text = message
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        facts.final_summary = text;
                        break;
                    }
                }
            }
        }

        facts.distilled_facts = session_distilled_facts(session);

        let mut tools: BTreeSet<String> = BTreeSet::new();
        let mut skills: BTreeSet<String> = BTreeSet::new();
        for step in &steps {
            if step_kind(step) != "toolUse" && step_kind(step) != "tool_use" {
                continue;
            }
            let name = step
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("Skill") {
                if let Some(skill) = skill_key_of(step) {
                    skills.insert(skill);
                }
                continue;
            }
            tools.insert(name.to_string());
        }
        facts.used_tools = tools.into_iter().collect();
        facts.applied_skills = skills.into_iter().collect();
        facts.failed_and_recovered = detect_failure_recovery(&steps);
        facts.user_correction = detect_user_correction(&steps);
        facts
    }

    /// Titans 连续惊喜分数：语义新颖度 + 纠正/恢复权重 + 工具/技能多样性。
    ///
    /// 刻意**不再**是 4 档离散加分（旧的 `0.70/0.85` 锁死）：三项都是连续量，
    /// 同样的会话形状在不同语义新颖度下会得到不同分数。
    pub(super) fn surprise(&self, semantic_novelty: f64) -> f64 {
        let novelty = semantic_novelty.clamp(0.0, 1.0);
        let correction = if self.user_correction {
            1.0
        } else if self.failed_and_recovered {
            0.6
        } else {
            0.0
        };
        let signals = (self.used_tools.len() + self.applied_skills.len()) as f64;
        // 饱和曲线：0 个信号 = 0，1 个 = 0.28，3 个 = 0.63，6 个 = 0.86。
        let diversity = 1.0 - (-signals / 3.0).exp();
        // 多轮交互本身也是信号：1 轮 = 0.39，2 轮 = 0.63，3 轮 = 0.78，4 轮 = 0.86。
        let turns = self.user_prompts.len() as f64;
        let engagement = 1.0 - (-turns / 2.0).exp();
        // 2026-12-20: 下调新颖度权重（避免普通新话题越线刷屏），提高用户纠错权重。
        (0.22 * novelty + 0.48 * correction + 0.16 * diversity + 0.14 * engagement)
            .clamp(0.0, 1.0)
    }

    /// 会话是否有实质内容：多轮交互、工具 / 技能调用、纠错或失败恢复、上游蒸馏事实。
    ///
    /// 单轮寒暄不值得变成待审建议。`substantive` 为 false 时，即使惊喜度越过
    /// `SURPRISE_GATE` 也不会写提案（闸门的一半是「值不值得」，不只是「有没有新意」）。
    pub(super) fn substantive(&self) -> bool {
        if self.user_correction
            || self.failed_and_recovered
            || !self.used_tools.is_empty()
            || !self.applied_skills.is_empty()
            || !self.distilled_facts.is_empty()
        {
            return true;
        }
        let meaningful = self
            .user_prompts
            .iter()
            .filter(|prompt| normalize_text(prompt).chars().count() >= 8)
            .count();
        meaningful >= 2
    }

    /// 用户纠正时抽取的简洁反模式规则（只描述模式，不复述原始提示词）。
    fn anti_pattern_rules(&self) -> Vec<String> {
        if !self.user_correction {
            return Vec::new();
        }
        let lower = self
            .user_prompts
            .iter()
            .map(|prompt| prompt.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let mut rules: Vec<String> = Vec::new();
        if ["重来", "失败", "retry", "again"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            rules.push("反模式：失败后原样重试。".to_string());
        }
        if ["不对", "错了", "wrong", "incorrect"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            rules.push("反模式：事实未核对就下结论。".to_string());
        }
        if ["改成", "应该", "instead", "actually"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            rules.push("反模式：沿用旧方案不做替换。".to_string());
        }
        if rules.is_empty() {
            rules.push("反模式：重复已被用户纠正的做法。".to_string());
        }
        if !self.used_tools.is_empty() {
            rules.push(format!("复核：{}。", self.used_tools.join(" / ")));
        }
        rules
    }

    /// 完整建议正文：反模式规则 + 蒸馏事实（优先）或助手最终结论。**不**做 320 字符截断。
    ///
    /// 有 `distilledFacts` 时只输出短 bullet，**不再**把整段 `final_summary` 倒进提案；
    /// 没有事实时才退回摘要，最后才走离线摘取的**短规则 bullet** 兜底。
    pub(super) fn proposal_after_text(&self) -> String {
        let mut lines = self.anti_pattern_rules();
        if !self.distilled_facts.is_empty() {
            for fact in &self.distilled_facts {
                lines.push(format!("- {}", normalize_text(fact)));
            }
        } else {
            let summary = normalize_text(&self.final_summary);
            if !summary.is_empty() {
                lines.push(format!("规则：{summary}"));
            }
        }
        if lines.is_empty() {
            for bullet in concise_rule_bullets(&self.body()) {
                lines.push(format!("- {bullet}"));
            }
        }
        lines.join("\n")
    }

    /// 触发提案的原始对话摘录：唯一允许出现原始用户提示词的地方。
    pub(super) fn source_excerpt(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(prompt) = self.user_prompts.last() {
            let prompt = normalize_text(prompt);
            if !prompt.is_empty() {
                parts.push(format!("用户：{prompt}"));
            }
        }
        let summary = normalize_text(&self.final_summary);
        if !summary.is_empty() {
            parts.push(format!("助手：{summary}"));
        }
        clip_chars(&parts.join("\n"), SOURCE_EXCERPT_CHARS)
    }

    pub(super) fn rationale(&self, novelty: f64, surprise: f64) -> String {
        let mut reasons = vec![format!("语义新颖度 {novelty:.2}")];
        if self.user_correction {
            reasons.push("用户纠正".to_string());
        }
        if self.failed_and_recovered {
            reasons.push("失败后恢复".to_string());
        }
        if !self.used_tools.is_empty() {
            reasons.push(format!("{} 个工具", self.used_tools.len()));
        }
        if !self.applied_skills.is_empty() {
            reasons.push(format!("{} 个技能", self.applied_skills.len()));
        }
        format!(
            "惊喜度 {surprise:.2}（{}），超过 {SURPRISE_GATE:.2} 闸门，建议沉淀为可复用规则。",
            reasons.join("，")
        )
    }

    pub(super) fn body(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.user_prompts.is_empty() {
            parts.push(format!("用户：{}", self.user_prompts.join(" / ")));
        }
        if !self.final_summary.is_empty() {
            parts.push(format!("助手：{}", self.final_summary));
        }
        if !self.used_tools.is_empty() {
            parts.push(format!("工具：{}", self.used_tools.join(", ")));
        }
        if !self.applied_skills.is_empty() {
            parts.push(format!("技能：{}", self.applied_skills.join(", ")));
        }
        clip_chars(&parts.join("\n"), SESSION_BODY_CHARS)
    }

    pub(super) fn title(&self, session: &Value, id: &str) -> String {
        let explicit = session
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty());
        if let Some(title) = explicit {
            return clip_chars(title, SESSION_TITLE_CHARS);
        }
        if let Some(prompt) = self.user_prompts.first() {
            let line = prompt
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("");
            if !line.is_empty() {
                return clip_chars(line, SESSION_TITLE_CHARS);
            }
        }
        clip_chars(&format!("会话 {id}"), SESSION_TITLE_CHARS)
    }
}
