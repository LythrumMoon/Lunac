//! 文本 / 语义工具：句子与要点切分、分词、Jaccard 新颖度、稳定短哈希。

use std::collections::HashSet;

use rusqlite::{params, Connection};

use super::*;

/// 把一段离线摘要拆成句子（中英文标点 + 换行都算边界）。
pub(super) fn split_rule_sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut buffer = String::new();
    for ch in text.chars() {
        buffer.push(ch);
        if matches!(ch, '。' | '！' | '？' | '；' | '!' | '?' | ';' | '\n' | '.') {
            let sentence = buffer.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_string());
            }
            buffer.clear();
        }
    }
    let tail = buffer.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// 离线兜底的**短规则 bullet**：最多 3 条、每条 <= 120 字符，绝不返回多段散文。
pub(super) fn concise_rule_bullets(text: &str) -> Vec<String> {
    let summary = crate::mind_embed::distill_offline_summary(text);
    let mut out: Vec<String> = Vec::new();
    for sentence in split_rule_sentences(&summary) {
        let sentence = normalize_text(&sentence);
        if sentence.chars().count() < 4 {
            continue;
        }
        let bullet = clip_chars(&sentence, 120);
        if !out.contains(&bullet) {
            out.push(bullet);
        }
        if out.len() >= 3 {
            break;
        }
    }
    out
}

pub(super) fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// 折叠空白并去首尾，保证同一段文字永远同一形状。
pub(super) fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// 语义对比用的 token 集合：ASCII / 其它字母数字按词，CJK 按单字 + 相邻双字。
pub(super) fn semantic_tokens(text: &str) -> HashSet<String> {
    let mut tokens: HashSet<String> = HashSet::new();
    let mut word = String::new();
    let mut previous_cjk: Option<char> = None;
    let flush_word = |word: &mut String, tokens: &mut HashSet<String>| {
        if !word.is_empty() {
            tokens.insert(std::mem::take(word));
        }
    };
    for ch in text.to_lowercase().chars() {
        if is_cjk(ch) {
            flush_word(&mut word, &mut tokens);
            tokens.insert(ch.to_string());
            if let Some(previous) = previous_cjk {
                tokens.insert(format!("{previous}{ch}"));
            }
            previous_cjk = Some(ch);
        } else if ch.is_alphanumeric() {
            previous_cjk = None;
            word.push(ch);
        } else {
            flush_word(&mut word, &mut tokens);
            previous_cjk = None;
        }
    }
    flush_word(&mut word, &mut tokens);
    tokens
}

pub(super) fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union <= 0.0 {
        0.0
    } else {
        intersection / union
    }
}

/// 语义新颖度 = `1 - max Jaccard(候选, 既有节点)`，天然落在 `0.0..=1.0`。
///
/// `exclude_id` 用于跳过同一会话上一轮写下的 episode 节点，避免重复保存时
/// 「自己和自己 100% 相似」把惊喜度打到 0。
pub(super) fn semantic_novelty(conn: &Connection, text: &str, exclude_id: &str) -> Result<f64, String> {
    let target = semantic_tokens(text);
    if target.is_empty() {
        return Ok(1.0);
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, title, body FROM mind_nodes
              ORDER BY created_ms DESC LIMIT ?1",
        )
        .map_err(|e| format!("准备语义新颖度查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![NOVELTY_SCAN_LIMIT as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| format!("读取语义新颖度候选失败: {e}"))?;
    let mut max_similarity: f64 = 0.0;
    for row in rows {
        let (id, title, body) = row.map_err(|e| format!("读取语义新颖度候选失败: {e}"))?;
        if id == exclude_id {
            continue;
        }
        let candidate = semantic_tokens(&format!("{title} {body}"));
        max_similarity = max_similarity.max(jaccard(&target, &candidate));
    }
    Ok((1.0 - max_similarity).clamp(0.0, 1.0))
}

/// 稳定的 32-bit FNV-1a 短哈希（8 位十六进制）：同一个工作区路径永远同一个 project 作用域。
pub(super) fn short_hash(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}
