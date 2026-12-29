//! 检索质量评测：内置语料、召回率与脚手架自命中过滤。

use super::*;

/// 实机门禁用的评测集：真实高频、口语化、不含精确函数名的查询。
pub(super) const EVAL_CASES: &[(&str, &str)] = &[
    ("之前怎么修虚拟声卡提权报错的", "audio"),
    ("音频防爆音平滑是在哪做的", "audio"),
    ("混合检索的向量召回怎么实现", "semantic"),
    ("子代理并发派发上限", "subagent"),
    ("长期记忆检索的入口", "mind"),
    ("安装包自动发现工作区", "install"),
];

/// 一条评测用例：`source` 为空时同时检索代码与记忆。
#[derive(Clone, Debug, PartialEq)]
pub struct EvalCase {
    pub query: String,
    pub expected: String,
    pub source: Option<String>,
}

impl EvalCase {
    /// `(query, expected)` 的默认形态（来源不限）。
    pub fn pair(query: impl Into<String>, expected: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            expected: expected.into(),
            source: None,
        }
    }

    pub(super) fn normalized_source(&self) -> Option<&str> {
        match self.source.as_deref() {
            Some(value) if value.eq_ignore_ascii_case("memory") => Some("memory"),
            Some(value) if value.eq_ignore_ascii_case("code") => Some("code"),
            Some(value) if value.eq_ignore_ascii_case(SOURCE_KIND_IMAGE) => Some("image"),
            _ => None,
        }
    }
}

/// 一键评测：先重建索引，再对比纯关键词 vs Hybrid 的 Top-5 召回与 P95 延迟。
///
/// 返回结构化 JSON，直接作为 `D:\Lunac-2` 实机门禁报告；不写任何用户数据。
pub fn run_eval_benchmark(root: &Path, workspace: &Path) -> Result<Value, String> {
    run_eval_benchmark_with_cases(root, workspace, None)
}

/// 用外部评测集跑门禁（实机脚本传入 15 条完全独立的口语化查询）。
///
/// `custom_cases` 为 `None` / 空时回退到内置 [`EVAL_CASES`]。
pub fn run_eval_benchmark_with_cases(
    root: &Path,
    workspace: &Path,
    custom_cases: Option<&[(String, String)]>,
) -> Result<Value, String> {
    match custom_cases {
        Some(cases) if !cases.is_empty() => {
            let cases: Vec<EvalCase> = cases
                .iter()
                .map(|(query, expected)| EvalCase::pair(query.clone(), expected.clone()))
                .collect();
            run_eval_benchmark_cases(root, workspace, &cases)
        }
        _ => {
            let cases: Vec<EvalCase> = EVAL_CASES
                .iter()
                .map(|(query, expected)| EvalCase::pair(*query, *expected))
                .collect();
            run_eval_benchmark_cases(root, workspace, &cases)
        }
    }
}

/// 带来源过滤的评测入口（daemon 的 `POST /api/core/semantic/benchmark`
/// 用它透传 `cases: [{ query, expected, source }]`）。
pub fn run_eval_benchmark_with_eval_cases(
    root: &Path,
    workspace: &Path,
    cases: &[EvalCase],
) -> Result<Value, String> {
    if cases.is_empty() {
        return run_eval_benchmark_with_cases(root, workspace, None);
    }
    run_eval_benchmark_cases(root, workspace, cases)
}

pub(super) fn run_eval_benchmark_cases(
    root: &Path,
    workspace: &Path,
    cases: &[EvalCase],
) -> Result<Value, String> {
    let report = reindex(root, workspace)?;
    let embedder = HybridEmbedder::from_root(root);
    let probe = probe_core_with(root, &embedder);
    let mut keyword_hits = 0usize;
    let mut hybrid_hits = 0usize;
    let mut latencies: Vec<f64> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    for case in cases {
        let source = case.normalized_source();
        let keyword = keyword_search(root, &case.query, 5, source)?;
        let keyword_hit = keyword.iter().any(|hit| hit_matches(hit, &case.expected));
        if keyword_hit {
            keyword_hits += 1;
        }
        let started = Instant::now();
        let hybrid = hybrid_search(root, &case.query, 5, source)?;
        let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
        latencies.push(latency_ms);
        let hybrid_hit = hybrid.iter().any(|hit| hit_matches(hit, &case.expected));
        if hybrid_hit {
            hybrid_hits += 1;
        }
        rows.push(json!({
            "query": case.query,
            "expected": case.expected,
            "source": case.source,
            "keyword_hit": keyword_hit,
            "hybrid_hit": hybrid_hit,
            "latency_ms": (latency_ms * 100.0).round() / 100.0,
            "top_path": hybrid.first().map(|hit| hit.path.clone()),
            "top_symbol": hybrid.first().map(|hit| hit.symbol.clone()),
        }));
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let total = cases.len().max(1) as f64;
    let keyword_recall = keyword_hits as f64 / total;
    let hybrid_recall = hybrid_hits as f64 / total;
    Ok(json!({
        "ok": true,
        "workspace": workspace.to_string_lossy(),
        "chunks_indexed": report.chunks_indexed,
        "total_chunks": metrics(root).chunks_indexed,
        "model_loaded": probe.model_loaded,
        "model_cache_hit": probe.model_cache_hit,
        "model_id": probe.model_id,
        "fallback_to_bm25_count": current_fallback_count(),
        "active_backends": embedder.active_backends(),
        "onnx_available": embedder.onnx_available(),
        "llama_cpp_available": embedder.llama_cpp_available(),
        "cases_evaluated": cases.len(),
        "keyword_top5_recall": keyword_recall,
        "hybrid_top5_recall": hybrid_recall,
        "recall_gain_pct": if keyword_recall > 0.0 {
            (hybrid_recall - keyword_recall) / keyword_recall * 100.0
        } else if hybrid_recall > 0.0 { 100.0 } else { 0.0 },
        "query_latency_p50_ms": percentile_sorted(&latencies, 0.50),
        "query_latency_p95_ms": percentile_sorted(&latencies, 0.95),
        "cases": rows,
    }))
}

/// 评测命中判定：先排除「评测脚手架自我污染」，再做路径 / 符号 / 片段匹配。
///
/// `semantic_index.rs` 里硬编码的 `SYNONYM_GROUPS` / `EVAL_CASES` 字面量、以及
/// `embed_backends.rs` 里的后端标签，会让每一条查询都「命中」它们自己。除非
/// `expected` 明确要这两个文件（`semantic_index` / `embed_backends`），否则
/// 这些脚手架块一律不算召回。
pub(super) fn eval_scaffolding_of(path: &str) -> Option<&'static str> {
    let lower = path.replace('\\', "/").to_lowercase();
    if lower.ends_with("semantic_index.rs") {
        Some("semantic_index")
    } else if lower.ends_with("embed_backends.rs") {
        Some("embed_backends")
    } else {
        None
    }
}

pub(super) fn hit_matches(hit: &SearchHit, expected: &str) -> bool {
    let needle = expected.to_lowercase();
    if let Some(marker) = eval_scaffolding_of(&hit.path) {
        if !needle.contains(marker) {
            return false;
        }
    }
    hit.path.to_lowercase().contains(&needle)
        || hit.symbol.to_lowercase().contains(&needle)
        || hit.snippet.to_lowercase().contains(&needle)
}
