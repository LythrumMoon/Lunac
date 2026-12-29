//! 混合检索入口：RRF 融合、SQLite 元数据回查、片段与查询扩展。

use super::*;

// ── 混合检索 ────────────────────────────────────────────────────────

/// Hybrid 检索：内存 Okapi BM25 + 全部可用向量后端（ONNX / llama.cpp / 内置），RRF 融合。
///
/// 流程严格按 M4.1 门禁实现：
///   1. 向量与 BM25 倒排都只从进程内缓存读取（首次查询从 SQLite 加载一次）；
///   2. 在 RAM 里对**全部**向量做整数点积，`select_nth` 取 top-K；
///   3. 在 RAM 里跑 BM25（[`bm25_search_ram`]）取 top-K，热路径完全不碰 FTS5；
///   4. RRF（`1 / (60 + rank)`）融合所有路排名；
///   5. 只对最终 top-N 用 `WHERE rowid IN (...)` 回查一次元数据。
///
/// `source` 只接受 `Some("code")` / `Some("memory")`；传 `None` 检索全部。
pub fn hybrid_search(
    root: &Path,
    query: &str,
    limit: usize,
    source: Option<&str>,
) -> Result<Vec<SearchHit>, String> {
    let started = Instant::now();
    let query = query.trim();
    if query.is_empty() {
        record_query_latency(started);
        return Ok(Vec::new());
    }
    let limit = limit.clamp(1, 100);
    let embedder = HybridEmbedder::from_root(root);
    let probe = probe_core_with(root, &embedder);
    if !probe.model_loaded {
        // 没有任何外部向量后端：这一轮走内置后端 + BM25，记录一次平滑降级。
        bump_fallback();
    }
    let expanded = expand_query(query);
    let candidates = (limit * CANDIDATE_MULTIPLIER).max(MIN_CANDIDATES);
    let cache = vector_cache(root)?;
    // 词法路：纯内存 BM25，不再逐查询扫 SQLite FTS5 trigram。
    let lexical = bm25_search_ram(&cache, &expanded, source, limit);

    let mut rankings: Vec<Vec<(i64, f32)>> = Vec::new();
    let mut vec_rank_map: HashMap<i64, usize> = HashMap::new();
    let query_vectors = embedder.query_vectors(&expanded);
    for (model, vector) in &query_vectors {
        let ranking = score_cached(&cache, vector, model, source, candidates);
        if ranking.is_empty() {
            continue;
        }
        for (index, (chunk_id, _score)) in ranking.iter().enumerate() {
            vec_rank_map.entry(*chunk_id).or_insert(index + 1);
        }
        rankings.push(ranking);
    }
    let lexical_ranking: Vec<(i64, f32)> = lexical
        .iter()
        .enumerate()
        .map(|(index, chunk_id)| (*chunk_id, 1.0 / (index as f32 + 1.0)))
        .collect();
    rankings.push(lexical_ranking);

    // 种子能量 E^(0)：int8 点积 + 内存 Okapi BM25 经 RRF 融合后的排名。
    let fused = embed_backends::rrf_fuse_many(&rankings, RRF_K);
    let bm25_rank = rank_map(lexical.iter().copied());
    // 墨滴扩散：从 top-N 种子沿类型门控稀疏图播撒默认 2 跳能量（可调 0~3）。
    // `LUNAC_SEMANTIC_DIFFUSION_HOPS=0` 时整段跳过，纯走 BM25 + 向量 RRF（A/B 对照用）。
    let anchors = collect_anchors(&cache, &query_vectors);
    let (diffused, diffusion_latency_ms) = if diffusion_hops() == 0 {
        (Vec::new(), 0.0)
    } else {
        spread_activation(&cache, &fused, &anchors)
    };
    record_diffusion_latency(diffusion_latency_ms);
    let ranked = combine_seed_and_diffusion(&cache, &fused, &diffused, source, limit);
    // 最终 top-N 元数据回查也走只读连接：读查询永不触发 DDL / WAL 写入。
    let conn = open_store_readonly(root)?;
    let results = load_hits(&conn, &ranked, &bm25_rank, &vec_rank_map)?;
    record_query_latency(started);
    Ok(results)
}

/// 纯关键词检索（不做同义词扩展 / 向量），用作业界对比与回归基准。
pub fn keyword_search(
    root: &Path,
    query: &str,
    limit: usize,
    source: Option<&str>,
) -> Result<Vec<SearchHit>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.clamp(1, 100);
    let cache = vector_cache(root)?;
    let ids: Vec<i64> = bm25_search_ram(&cache, query, source, limit)
        .into_iter()
        .take(limit)
        .collect();
    let bm25_rank = rank_map(ids.iter().copied());
    let ranked: Vec<(i64, f32)> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, 1.0 / (RRF_K + index as f32 + 1.0)))
        .collect();
    // 只读回查元数据，绝不调用 open_store / DDL。
    let conn = open_store_readonly(root)?;
    load_hits(&conn, &ranked, &bm25_rank, &HashMap::new())
}

pub(super) fn rank_map<I: Iterator<Item = i64>>(ids: I) -> HashMap<i64, usize> {
    let mut map: HashMap<i64, usize> = HashMap::new();
    for (index, id) in ids.enumerate() {
        map.entry(id).or_insert(index + 1);
    }
    map
}

/// 只回查最终 top-N 的元数据：`WHERE rowid IN (?, ?, ...)`。
pub(super) fn load_hits(
    conn: &Connection,
    ranked: &[(i64, f32)],
    bm25_rank: &HashMap<i64, usize>,
    vec_rank: &HashMap<i64, usize>,
) -> Result<Vec<SearchHit>, String> {
    if ranked.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; ranked.len()].join(",");
    let sql = format!(
        "SELECT rowid, source_kind, path, symbol, start_line, end_line, content \
         FROM semantic_chunks WHERE rowid IN ({placeholders})"
    );
    let ids: Vec<i64> = ranked.iter().map(|(chunk_id, _)| *chunk_id).collect();
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| format!("准备命中回查失败: {error}"))?;
    let rows = stmt
        .query_map(params_from_iter(ids.iter()), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(|error| format!("执行命中回查失败: {error}"))?;
    let mut details: HashMap<i64, (String, String, String, i64, i64, String)> = HashMap::new();
    for row in rows {
        let (rowid, source_kind, path, symbol, start_line, end_line, content) =
            row.map_err(|error| format!("读取命中详情失败: {error}"))?;
        details.insert(
            rowid,
            (source_kind, path, symbol, start_line, end_line, content),
        );
    }
    let mut out = Vec::with_capacity(ranked.len());
    for (chunk_id, rrf_score) in ranked {
        let Some((source_kind, path, symbol, start_line, end_line, content)) =
            details.get(chunk_id)
        else {
            continue;
        };
        out.push(SearchHit {
            path: path.clone(),
            symbol: symbol.clone(),
            start_line: (*start_line).max(0) as usize,
            end_line: (*end_line).max(0) as usize,
            source_kind: source_kind.clone(),
            snippet: snippet(content),
            bm25_rank: bm25_rank.get(chunk_id).copied(),
            vec_rank: vec_rank.get(chunk_id).copied(),
            rrf_score: *rrf_score,
        });
    }
    Ok(out)
}

pub(super) fn snippet(text: &str) -> String {
    let mut out = String::with_capacity(SNIPPET_CHARS + 8);
    let mut count = 0usize;
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
        if count >= SNIPPET_CHARS {
            break;
        }
    }
    out.trim().to_string()
}

// ── 查询扩展 / CJK 分词 ─────────────────────────────────────────────

/// 命中同义词组后把整组词追加到查询尾部；纯函数、确定性。
pub(super) fn expand_query(query: &str) -> String {
    let lower = query.to_lowercase();
    let mut extra: Vec<&str> = Vec::new();
    for group in SYNONYM_GROUPS {
        if group.iter().any(|term| lower.contains(*term)) {
            for &term in *group {
                if !lower.contains(term) {
                    extra.push(term);
                }
            }
        }
    }
    if extra.is_empty() {
        return query.to_string();
    }
    let mut expanded = String::with_capacity(query.len() + 96);
    expanded.push_str(query);
    for term in extra {
        expanded.push(' ');
        expanded.push_str(term);
    }
    expanded
}

pub(super) fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}
