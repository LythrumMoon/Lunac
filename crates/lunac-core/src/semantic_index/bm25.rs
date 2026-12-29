//! 轻量双语 + 代码标识符分词（内存 BM25 的倒排基础）。

use super::*;

// ── 轻量双语 + 代码标识符分词（内存 BM25 的基础）────────────────────

/// 把 ASCII 标识符按 `snake_case` / `camelCase` 拆成子词（保留原始大小写信息）。
///
/// 例：`createLogonTask` → `["create", "logon", "task"]`；
/// `auto_start` → `["auto", "start"]`；`HTTPServer` → `["http", "server"]`。
pub(super) fn split_code_identifier(run: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for segment in run.split(|ch: char| !ch.is_alphanumeric()) {
        let chars: Vec<char> = segment.chars().collect();
        let mut start = 0usize;
        for index in 1..chars.len() {
            let prev = chars[index - 1];
            let current = chars[index];
            let next_is_lower = chars
                .get(index + 1)
                .map(|next| next.is_lowercase())
                .unwrap_or(false);
            let boundary = (prev.is_lowercase() && current.is_uppercase())
                || (prev.is_uppercase() && current.is_uppercase() && next_is_lower)
                || (prev.is_alphabetic() && current.is_numeric())
                || (prev.is_numeric() && current.is_alphabetic());
            if boundary {
                if index > start {
                    parts.push(chars[start..index].iter().collect::<String>().to_lowercase());
                }
                start = index;
            }
        }
        if start < chars.len() {
            parts.push(chars[start..].iter().collect::<String>().to_lowercase());
        }
    }
    parts
}

pub(super) fn bm25_push_ascii(run: &str, out: &mut Vec<u64>) {
    if run.is_empty() {
        return;
    }
    // 完整 token（保留 `auto_start` / `createLogonTask` 这种整词信号）。
    let lower = run.to_lowercase();
    if lower.chars().count() >= 2 {
        out.push(fnv1a_64(lower.as_bytes()));
    }
    // camelCase / snake_case / 数字边界的子词（与整词相同的简单词不重复计数）。
    for part in split_code_identifier(run) {
        if part.chars().count() >= 2 && part != lower {
            out.push(fnv1a_64(part.as_bytes()));
        }
    }
}

pub(super) fn bm25_push_cjk(run: &[char], out: &mut Vec<u64>) {
    match run.len() {
        0 => {}
        1 => out.push(fnv1a_64(run[0].to_string().as_bytes())),
        _ => {
            for window in run.windows(2) {
                let bigram: String = window.iter().collect();
                out.push(fnv1a_64(bigram.as_bytes()));
            }
        }
    }
}

/// 轻量双语 + 代码分词：ASCII 全词 + camel/snake 子词，CJK 连续段输出 bigram。
///
/// 结果是确定性 64-bit FNV-1a 哈希，可直接做倒排表的 key；不需要词典。
pub(super) fn bm25_tokenize(text: &str) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let mut ascii = String::new();
    let mut cjk: Vec<char> = Vec::new();
    for ch in text.chars() {
        if is_cjk(ch) {
            bm25_push_ascii(&std::mem::take(&mut ascii), &mut out);
            cjk.push(ch);
        } else if ch.is_alphanumeric() || ch == '_' {
            bm25_push_cjk(&std::mem::take(&mut cjk), &mut out);
            ascii.push(ch);
        } else {
            bm25_push_ascii(&std::mem::take(&mut ascii), &mut out);
            bm25_push_cjk(&std::mem::take(&mut cjk), &mut out);
        }
    }
    bm25_push_ascii(&ascii, &mut out);
    bm25_push_cjk(&cjk, &mut out);
    out
}

/// 把一段文本按权重累加到当前文档的 TF 表；`doc_len` 只记原始 token 数。
///
/// 同一文档的 `path` / `symbol` / `content` 必须共用一张 `tf` 表，最后统一写
/// 倒排表 —— 否则同一 term 会在 postings 里出现多条，`df` 虚高、IDF 变负。
pub(super) fn bm25_collect_doc(
    tf: &mut HashMap<u64, u16>,
    doc_len: &mut u32,
    text: &str,
    weight: u16,
) {
    for token in bm25_tokenize(text) {
        *doc_len = doc_len.saturating_add(1);
        let entry = tf.entry(token).or_insert(0);
        *entry = entry.saturating_add(weight);
    }
}

pub(super) fn bm25_flush_doc(postings: &mut HashMap<u64, Vec<(u32, u16)>>, doc_idx: u32, tf: HashMap<u64, u16>) {
    for (hash, count) in tf {
        postings.entry(hash).or_default().push((doc_idx, count));
    }
}
