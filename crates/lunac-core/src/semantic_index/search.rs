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
    // 查询形态自适应：代码符号查询加重 BM25、自然语言加重向量。
    let shape = classify_query_shape(query);
    let cache = vector_cache(root)?;
    // 词法路：纯内存 BM25，不再逐查询扫 SQLite FTS5 trigram。
    let lexical = bm25_search_ram(&cache, &expanded, source, limit);

    let mut rankings: Vec<(f32, Vec<(i64, f32)>)> = Vec::new();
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
        rankings.push((shape.vec_weight(), ranking));
    }
    let lexical_ranking: Vec<(i64, f32)> = lexical
        .iter()
        .enumerate()
        .map(|(index, chunk_id)| (*chunk_id, 1.0 / (index as f32 + 1.0)))
        .collect();
    rankings.push((shape.bm25_weight(), lexical_ranking));

    // 种子能量 E^(0)：int8 点积 + 内存 Okapi BM25 经带权 RRF 融合后的排名。
    let fused = rrf_fuse_weighted(&rankings, RRF_K);
    let bm25_rank = rank_map(lexical.iter().copied());
    // 墨滴扩散：跳数按查询形态自适应（精确代码查询只扩散 1 跳）。
    // `LUNAC_SEMANTIC_DIFFUSION_HOPS=0` 时整段跳过，纯走 BM25 + 向量 RRF（A/B 对照用）。
    let anchors = collect_anchors(&cache, &query_vectors);
    let hops = effective_diffusion_hops(shape);
    let (diffused, diffusion_latency_ms) = if hops == 0 {
        (Vec::new(), 0.0)
    } else {
        spread_activation(&cache, &fused, &anchors, hops)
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

// ── 查询形态自适应权重 ──────────────────────────────────────────────

/// 查询形态：决定 BM25 / 向量两路的 RRF 融合权重与墨滴扩散跳数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueryShape {
    /// 精确代码查询：`snake_case` / `camelCase` / `::` / 路径 / `xxx.rs` 这类符号或路径片段。
    Code,
    /// 纯自然语言描述查询（中文句子 / 普通英文短语）。
    Natural,
    /// 代码符号与自然语言混写。
    Mixed,
}

/// 精确代码查询的 BM25 融合权重：符号 / 路径查询靠字面命中，向量路只能稀释它。
const CODE_QUERY_BM25_WEIGHT: f32 = 1.35;
/// 精确代码查询的向量融合权重。
const CODE_QUERY_VEC_WEIGHT: f32 = 0.75;
/// 自然语言查询的 BM25 融合权重：词面往往不重合，主要靠向量语义。
const NATURAL_QUERY_BM25_WEIGHT: f32 = 0.85;
/// 自然语言查询的向量融合权重。
const NATURAL_QUERY_VEC_WEIGHT: f32 = 1.25;
/// 混合查询保持两路均衡。
const BALANCED_QUERY_WEIGHT: f32 = 1.0;
/// 精确代码查询只扩散 1 跳：字面命中的种子已经够准，2 跳只会带进噪声。
const CODE_QUERY_DIFFUSION_HOPS: usize = 1;

impl QueryShape {
    /// BM25 路的 RRF 融合权重。
    pub(super) fn bm25_weight(self) -> f32 {
        match self {
            QueryShape::Code => CODE_QUERY_BM25_WEIGHT,
            QueryShape::Natural => NATURAL_QUERY_BM25_WEIGHT,
            QueryShape::Mixed => BALANCED_QUERY_WEIGHT,
        }
    }

    /// 向量路的 RRF 融合权重。
    pub(super) fn vec_weight(self) -> f32 {
        match self {
            QueryShape::Code => CODE_QUERY_VEC_WEIGHT,
            QueryShape::Natural => NATURAL_QUERY_VEC_WEIGHT,
            QueryShape::Mixed => BALANCED_QUERY_WEIGHT,
        }
    }

    /// 该形态下的墨滴扩散跳数（0 = 关闭扩散）。
    pub(super) fn diffusion_hops(self) -> usize {
        match self {
            QueryShape::Code => CODE_QUERY_DIFFUSION_HOPS,
            QueryShape::Natural | QueryShape::Mixed => DIFFUSION_DEFAULT_HOPS,
        }
    }
}

/// 纯函数：把一个查询分成「精确代码 / 自然语言 / 混合」三种形态。
///
/// 只看**词形**，不看语义：
///   · 代码词：`::`、`/`、`\`、`()`、`->`、`=>`、路径式 `.ext`、`snake_case`、`camelCase`；
///   · 自然语言词：含 CJK 字符，或全小写纯字母词（`audio` / `clipping`）。
/// 一个代码词都没有 → 自然语言；只有代码词 → 精确代码；两者都有 → 混合。
pub(super) fn classify_query_shape(query: &str) -> QueryShape {
    let mut code_words = 0usize;
    let mut natural_words = 0usize;
    for word in query.split_whitespace() {
        if is_code_word(word) {
            code_words += 1;
        } else if word.chars().any(is_cjk) || is_natural_word(word) {
            natural_words += 1;
        }
    }
    if code_words == 0 {
        QueryShape::Natural
    } else if natural_words == 0 {
        QueryShape::Code
    } else {
        QueryShape::Mixed
    }
}

/// 单词是否像代码符号 / 路径片段。
fn is_code_word(word: &str) -> bool {
    if word.contains("::")
        || word.contains('/')
        || word.contains('\\')
        || word.contains('(')
        || word.contains(')')
        || word.contains("->")
        || word.contains("=>")
    {
        return true;
    }
    // 路径式扩展名（`search.rs` / `types.ts`）：点后面必须是纯字母，避开 `0.75`。
    if let Some((head, ext)) = word.trim_end_matches('.').rsplit_once('.') {
        if !head.is_empty() && !ext.is_empty() && ext.chars().all(|ch| ch.is_ascii_alphabetic()) {
            return true;
        }
    }
    // `snake_case`。
    if word.len() >= 3 && word.contains('_') && word.chars().any(|ch| ch.is_ascii_alphabetic()) {
        return true;
    }
    // `camelCase` / `PascalCase`：小写字母后紧跟大写字母。
    word.as_bytes()
        .windows(2)
        .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase())
}

/// 单词是否是普通自然语言词（全小写纯字母、至少两个字符）。
fn is_natural_word(word: &str) -> bool {
    word.len() >= 2 && word.chars().all(|ch| ch.is_ascii_lowercase())
}

/// 本次查询实际使用的扩散跳数。
///
/// `LUNAC_SEMANTIC_DIFFUSION_HOPS` 有合法取值时以它为准（A/B 对照），否则按查询形态：
/// 精确代码查询 1 跳，自然语言 / 混合 2 跳。
pub(super) fn effective_diffusion_hops(shape: QueryShape) -> usize {
    let override_value = std::env::var("LUNAC_SEMANTIC_DIFFUSION_HOPS").ok();
    match override_value
        .as_deref()
        .map(|value| value.trim().parse::<usize>())
    {
        Some(Ok(_)) => diffusion_hops(),
        _ => shape.diffusion_hops(),
    }
}

/// 带权 RRF 融合：`score = Σ weight_i / (k + rank_i)`（`rank` 从 1 开始）。
///
/// 与 [`embed_backends::rrf_fuse_many`] 逐位同口径（每路权重都是 1.0 时结果完全一致），
/// 只是多了一层「按查询形形态给 BM25 / 向量两路不同权重」。
pub(super) fn rrf_fuse_weighted(rankings: &[(f32, Vec<(i64, f32)>)], k: f32) -> Vec<(i64, f32)> {
    let k = if k.is_finite() && k > 0.0 { k } else { 60.0 };
    let mut scores: HashMap<i64, f64> = HashMap::new();
    for (weight, ranking) in rankings {
        let weight = f64::from(*weight);
        let mut ordered: Vec<&(i64, f32)> = ranking.iter().collect();
        ordered.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        for (index, (key, _score)) in ordered.iter().enumerate() {
            *scores.entry(*key).or_insert(0.0) += weight / (f64::from(k) + index as f64 + 1.0);
        }
    }
    let mut fused: Vec<(i64, f32)> = scores
        .into_iter()
        .map(|(key, score)| (key, score as f32))
        .collect();
    fused.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    fused
}

// ── 单文件级增量更新 ────────────────────────────────────────────────

/// 单文件级增量更新：只重算 `rel_path` 这一个文件的 chunk、向量与邻接边。
///
/// 门禁顺序（沿用 `index_workspace` 的 mtime 口径，再补一层内容哈希）：
///   1. `mtime` 与 `semantic_files` 记录一致 → 直接复用，连切块都不做；
///   2. `mtime` 变了但 chunk 正文的 SHA-256 与库里一致（格式化 / 重新保存）→ 只刷新
///      mtime，不重新嵌入；
///   3. 内容真的变了 → 只删这一个文件的旧块、只嵌入它的新块；它的邻接边由
///      [`add_file_edges`] 按文件局部重建，未变更文件一个字节都不动（无需全量 reindex）。
///
/// 返回的 [`IndexReport`] 里 `files_skipped == 1` 表示命中复用。
#[allow(dead_code)]
pub fn update_file_incremental(
    root: &Path,
    workspace: &Path,
    rel_path: &str,
) -> Result<IndexReport, String> {
    let started = Instant::now();
    let rel = rel_path.replace('\\', "/");
    let path = workspace.join(&rel);
    let mut report = IndexReport::default();
    let meta = fs::metadata(&path).map_err(|error| format!("读取待更新文件失败: {error}"))?;
    let mtime = mtime_secs(&meta);
    let mut conn = open_store(root)?;
    if indexed_mtime(&conn, "code", &rel) == Some(mtime) {
        report.files_skipped = 1;
        report.finish(started);
        return Ok(report);
    }
    let chunks = chunk_source_file(&path, &rel)?;
    if stored_file_content_hash(&conn, "code", &rel)? == Some(chunks_content_hash(&chunks)) {
        // 内容哈希未变：只把 mtime 对齐，块与向量继续复用库里 / 缓存里的那一份。
        conn.execute(
            "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
             VALUES(?1, 'code', ?2)",
            params![rel, mtime],
        )
        .map_err(|error| format!("更新语义索引进度失败: {error}"))?;
        report.files_skipped = 1;
        report.finish(started);
        return Ok(report);
    }
    let embedder = HybridEmbedder::from_root(root);
    let tx = conn
        .transaction()
        .map_err(|error| format!("开始增量更新事务失败: {error}"))?;
    tx.execute(
        "DELETE FROM semantic_chunks WHERE source_kind = 'code' AND path = ?1",
        params![rel],
    )
    .map_err(|error| format!("清理旧语义分块失败: {error}"))?;
    for chunk in &chunks {
        insert_chunk(&tx, "code", chunk, mtime, &embedder)?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) VALUES(?1, 'code', ?2)",
        params![rel, mtime],
    )
    .map_err(|error| format!("更新语义索引进度失败: {error}"))?;
    tx.commit()
        .map_err(|error| format!("提交增量更新事务失败: {error}"))?;
    report.chunks_indexed = chunks.len();
    report.files_indexed = 1;
    report.finish(started);
    // 只作废常驻缓存（下次查询从库里重载，未变更文件的向量直接复用）；
    // 不做任何全量 reindex。
    invalidate_vector_cache(root);
    Ok(report)
}

/// 一组 chunk 的内容哈希（SHA-256 十六进制）：`symbol` + 正文全部参与。
pub(super) fn chunks_content_hash(chunks: &[CodeChunk]) -> String {
    let mut hasher = Sha256::new();
    for chunk in chunks {
        hasher.update(chunk.symbol.as_bytes());
        hasher.update([0u8]);
        hasher.update(chunk.content.as_bytes());
        hasher.update([0u8]);
    }
    hex_digest(&hasher.finalize())
}

/// 库里某个 `source_kind` + `path` 现有块的内容哈希；一行都没有时返回 `None`。
pub(super) fn stored_file_content_hash(
    conn: &Connection,
    source_kind: &str,
    path: &str,
) -> Result<Option<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT symbol, content FROM semantic_chunks \
             WHERE source_kind = ?1 AND path = ?2 ORDER BY start_line, symbol",
        )
        .map_err(|error| format!("准备内容哈希回查失败: {error}"))?;
    let rows = stmt
        .query_map(params![source_kind, path], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| format!("执行内容哈希回查失败: {error}"))?;
    let mut hasher = Sha256::new();
    let mut found = false;
    for row in rows {
        let (symbol, content) = row.map_err(|error| format!("读取内容哈希失败: {error}"))?;
        found = true;
        hasher.update(symbol.as_bytes());
        hasher.update([0u8]);
        hasher.update(content.as_bytes());
        hasher.update([0u8]);
    }
    if !found {
        return Ok(None);
    }
    Ok(Some(hex_digest(&hasher.finalize())))
}

/// 字节摘要 → 小写十六进制。
fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
