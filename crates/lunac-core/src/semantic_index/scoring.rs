//! 内存打分：int8 余弦相似度、向量召回缓存打分与 Okapi BM25 部分排序。

use super::*;

/// 纯整数点积的 int8 余弦相似度（两侧范数由调用方预计算）。
pub(super) fn cosine_i8_slice(query: &[i8], query_norm_sq: u32, vector: &[i8], vector_norm_sq: u32) -> f32 {
    if query.len() != vector.len() || query.is_empty() || query_norm_sq == 0 || vector_norm_sq == 0
    {
        return 0.0;
    }
    let mut dot: i32 = 0;
    for (left, right) in query.iter().zip(vector.iter()) {
        dot += i32::from(*left) * i32::from(*right);
    }
    let denominator = (f64::from(query_norm_sq)).sqrt() * (f64::from(vector_norm_sq)).sqrt();
    if denominator <= 0.0 {
        0.0
    } else {
        ((f64::from(dot) / denominator).clamp(-1.0, 1.0)) as f32
    }
}

/// 在 RAM 里给 **所有** 缓存向量打分，`select_nth` 保留 top-K。
pub(super) fn score_cached(
    cache: &VecIndexCache,
    query: &QuantizedVec,
    model: &str,
    source: Option<&str>,
    limit: usize,
) -> Vec<(i64, f32)> {
    if query.dim == 0
        || query.data.len() != query.dim
        || !query.scale.is_finite()
        || query.scale <= 0.0
    {
        return Vec::new();
    }
    let Some(slot) = cache.models.iter().position(|candidate| candidate == model) else {
        return Vec::new();
    };
    let query_norm_sq: i64 = query
        .data
        .iter()
        .map(|value| i64::from(*value) * i64::from(*value))
        .sum();
    if query_norm_sq <= 0 {
        return Vec::new();
    }
    let filter = source_kind_byte(source);
    let mut scored: Vec<(f32, usize)> = Vec::with_capacity(cache.entries.len());
    for (index, row) in cache.entries.iter().enumerate() {
        if usize::from(row.model_slot) != slot || usize::from(row.dim) != query.dim {
            continue;
        }
        if !row.scale.is_finite() || row.scale <= 0.0 {
            continue;
        }
        if let Some(filter) = filter {
            if row.source_kind != filter {
                continue;
            }
        }
        let similarity = cosine_i8_slice(
            &query.data,
            query_norm_sq.clamp(0, i64::from(u32::MAX)) as u32,
            &row.data,
            row.norm_sq,
        );
        if similarity >= VECTOR_SIM_FLOOR {
            scored.push((similarity, index));
        }
    }
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit, |left, right| {
            right
                .0
                .partial_cmp(&left.0)
                .unwrap_or(Ordering::Equal)
                .then_with(|| {
                    cache.entries[left.1]
                        .path_lower
                        .cmp(&cache.entries[right.1].path_lower)
                })
                .then_with(|| {
                    cache.entries[left.1]
                        .chunk_id
                        .cmp(&cache.entries[right.1].chunk_id)
                })
        });
        scored.truncate(limit);
    }
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                cache.entries[left.1]
                    .path_lower
                    .cmp(&cache.entries[right.1].path_lower)
            })
            .then_with(|| {
                cache.entries[left.1]
                    .chunk_id
                    .cmp(&cache.entries[right.1].chunk_id)
            })
    });
    scored
        .into_iter()
        .map(|(score, index)| (cache.entries[index].chunk_id, score))
        .collect()
}

// ── 内存 Okapi BM25 ─────────────────────────────────────────────────

/// 同分稳定排序口径：分数降序 → 小写路径升序 → `chunk_id` 升序。
pub(super) fn bm25_cmp(cache: &VecIndexCache, left: &(usize, f32), right: &(usize, f32)) -> Ordering {
    right
        .1
        .partial_cmp(&left.1)
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            cache.entries[left.0]
                .path_lower
                .cmp(&cache.entries[right.0].path_lower)
        })
        .then_with(|| {
            cache.entries[left.0]
                .chunk_id
                .cmp(&cache.entries[right.0].chunk_id)
        })
}

/// 纯内存 Okapi BM25：`scores` 只占 `entries.len() * 4` 字节（28k ≈ 112 KB），
/// 每个查询词只遍历自己的 postings，最后 `select_nth` 取 top-K。
///
/// 返回按分数降序的 `chunk_id`（SQLite `rowid`）列表，调用方只对最终 top-N 回查
/// 元数据，热路径完全不碰 SQLite / FTS5。
pub(super) fn bm25_search_ram(
    cache: &VecIndexCache,
    query: &str,
    source: Option<&str>,
    limit: usize,
) -> Vec<i64> {
    if limit == 0 || cache.entries.is_empty() {
        return Vec::new();
    }
    // 保序去重：原始查询词排在前面，同义词扩展只补空位，最多 16 个。
    let mut terms: Vec<u64> = Vec::new();
    for term in bm25_tokenize(query) {
        if !terms.contains(&term) {
            terms.push(term);
            if terms.len() >= BM25_MAX_QUERY_TERMS {
                break;
            }
        }
    }
    if terms.is_empty() {
        return Vec::new();
    }
    let n = cache.entries.len() as f32;
    let avg_dl = if cache.avg_dl > 0.0 { cache.avg_dl } else { 1.0 };
    let filter = source_kind_byte(source);
    let mut scores = vec![0.0f32; cache.entries.len()];
    for term in &terms {
        let Some(list) = cache.postings.get(term) else {
            continue;
        };
        let df = list.len() as f32;
        let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
        if !idf.is_finite() || idf <= 0.0 {
            continue;
        }
        for &(doc_idx, tf) in list {
            let index = doc_idx as usize;
            let Some(row) = cache.entries.get(index) else {
                continue;
            };
            if let Some(filter) = filter {
                if row.source_kind != filter {
                    continue;
                }
            }
            let tf = f32::from(tf);
            let dl = f32::from(cache.doc_len.get(index).copied().unwrap_or(0));
            let denominator = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avg_dl);
            if denominator > 0.0 {
                scores[index] += idf * (tf * (BM25_K1 + 1.0)) / denominator;
            }
        }
    }
    let mut hits: Vec<(usize, f32)> = scores
        .iter()
        .enumerate()
        .filter(|(_, score)| **score > 0.0)
        .map(|(index, score)| (index, *score))
        .collect();
    if hits.is_empty() {
        return Vec::new();
    }
    let top_k = limit.saturating_mul(CANDIDATE_MULTIPLIER).max(MIN_CANDIDATES);
    if hits.len() > top_k {
        hits.select_nth_unstable_by(top_k, |left, right| bm25_cmp(cache, left, right));
        hits.truncate(top_k);
    }
    hits.sort_by(|left, right| bm25_cmp(cache, left, right));
    hits.into_iter()
        .map(|(index, _)| cache.entries[index].chunk_id)
        .collect()
}
