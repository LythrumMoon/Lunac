//! 进程内可观测指标：探针状态、查询延迟分位、常驻内存与建库吞吐量。

use super::*;

// ── 进程内指标状态（探针）───────────────────────────────────────────

#[derive(Debug)]
pub(super) struct MetricsState {
    pub(super) chunks_indexed: u64,
    pub(super) index_build_chunks_per_sec: f64,
    pub(super) fallback_to_bm25_count: u64,
    pub(super) latencies_ms: Vec<f64>,
    /// 最近 256 次 spreading activation 的额外耗时（毫秒）。
    pub(super) diffusion_latencies_ms: Vec<f64>,
    /// 最近一次查询的扩散耗时；daemon search 元数据直接读它。
    pub(super) last_diffusion_ms: f64,
}

impl Default for MetricsState {
    fn default() -> Self {
        Self {
            chunks_indexed: 0,
            index_build_chunks_per_sec: 0.0,
            fallback_to_bm25_count: 0,
            latencies_ms: Vec::new(),
            diffusion_latencies_ms: Vec::new(),
            last_diffusion_ms: 0.0,
        }
    }
}

pub(super) fn metrics_state() -> &'static Mutex<MetricsState> {
    static STATE: OnceLock<Mutex<MetricsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MetricsState::default()))
}

pub(super) fn current_fallback_count() -> u64 {
    metrics_state()
        .lock()
        .map(|guard| guard.fallback_to_bm25_count)
        .unwrap_or(0)
}

pub(super) fn bump_fallback() {
    if let Ok(mut guard) = metrics_state().lock() {
        guard.fallback_to_bm25_count = guard.fallback_to_bm25_count.saturating_add(1);
    }
}

pub(super) fn record_query_latency(started: Instant) {
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    if let Ok(mut guard) = metrics_state().lock() {
        guard.latencies_ms.push(elapsed_ms);
        if guard.latencies_ms.len() > MAX_QUERY_LATENCIES {
            let overflow = guard.latencies_ms.len() - MAX_QUERY_LATENCIES;
            guard.latencies_ms.drain(0..overflow);
        }
    }
}

/// 记录一次扩散耗时（毫秒），只保留最近 256 次，供指标探针算 P95。
pub(super) fn record_diffusion_latency(latency_ms: f64) {
    if let Ok(mut guard) = metrics_state().lock() {
        guard.last_diffusion_ms = latency_ms;
        guard.diffusion_latencies_ms.push(latency_ms);
        if guard.diffusion_latencies_ms.len() > MAX_QUERY_LATENCIES {
            let overflow = guard.diffusion_latencies_ms.len() - MAX_QUERY_LATENCIES;
            guard.diffusion_latencies_ms.drain(0..overflow);
        }
    }
}

/// 最近一次查询的扩散额外耗时（毫秒）。daemon `/semantic/search` 元数据用。
pub fn last_diffusion_latency_ms() -> f64 {
    metrics_state()
        .lock()
        .map(|guard| guard.last_diffusion_ms)
        .unwrap_or(0.0)
}

pub(super) fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

#[cfg(unix)]
pub(super) fn rss_memory_mb() -> f64 {
    // statm: 第二列是 resident pages（Linux 口径，页大小 4096）。
    fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|text| {
            text.split_whitespace()
                .nth(1)
                .and_then(|pages| pages.parse::<f64>().ok())
        })
        .map(|pages| pages * 4096.0 / (1024.0 * 1024.0))
        .unwrap_or(0.0)
}

#[cfg(windows)]
pub(super) fn rss_memory_mb() -> f64 {
    // `PROCESS_MEMORY_COUNTERS` 的前 4 个字段就够读 WorkingSetSize；直接走
    // kernel32 的 `K32GetProcessMemoryInfo`（`psapi` 的转发导出），不额外开
    // windows crate 的 ProcessStatus feature，也不引入任何新依赖。
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }

    let size = std::mem::size_of::<ProcessMemoryCounters>() as u32;
    let mut counters = ProcessMemoryCounters {
        cb: size,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    // SAFETY：`counters` 是栈上 POD，`cb` 已按 API 要求填好；进程句柄来自
    // GetCurrentProcess（伪句柄，无需关闭）。
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess() as *mut std::ffi::c_void,
            &mut counters,
            size,
        )
    };
    if ok == 0 || counters.working_set_size == 0 {
        0.0
    } else {
        counters.working_set_size as f64 / (1024.0 * 1024.0)
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn rss_memory_mb() -> f64 {
    0.0
}

pub(super) fn last_build_throughput() -> f64 {
    metrics_state()
        .lock()
        .map(|guard| guard.index_build_chunks_per_sec)
        .unwrap_or(0.0)
}

pub(super) fn update_build_metrics(total_chunks: u64, chunks_per_sec: f64) {
    if let Ok(mut guard) = metrics_state().lock() {
        guard.chunks_indexed = total_chunks;
        // 只有真实产出新块的建库才更新吞吐；增量全跳过时保留上一次非零值。
        if chunks_per_sec.is_finite() && chunks_per_sec > 0.0 {
            guard.index_build_chunks_per_sec = chunks_per_sec;
        }
    }
}

// ── 探针 / 评测 ─────────────────────────────────────────────────────

/// 读取完整 `SemanticMetrics`（供 `GET /api/core/semantic/metrics` 使用）。
pub fn metrics(root: &Path) -> SemanticMetrics {
    let embedder = HybridEmbedder::from_root(root);
    let probe = probe_core_with(root, &embedder);
    let mut out = SemanticMetrics {
        model_loaded: probe.model_loaded,
        model_cache_hit: probe.model_cache_hit,
        model_id: probe.model_id,
        active_backends: embedder.active_backends(),
        onnx_available: embedder.onnx_available(),
        llama_cpp_available: embedder.llama_cpp_available(),
        last_onnx_error: embed_backends::last_onnx_error(),
        ..SemanticMetrics::default()
    };
    if let Ok(guard) = metrics_state().lock() {
        out.chunks_indexed = guard.chunks_indexed;
        out.index_build_chunks_per_sec = guard.index_build_chunks_per_sec;
        out.fallback_to_bm25_count = guard.fallback_to_bm25_count;
        let mut latencies = guard.latencies_ms.clone();
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        out.query_latency_p50_ms = percentile_sorted(&latencies, 0.50);
        out.query_latency_p95_ms = percentile_sorted(&latencies, 0.95);
        let mut diffusion = guard.diffusion_latencies_ms.clone();
        diffusion.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        out.diffusion_latency_ms = percentile_sorted(&diffusion, 0.95);
    }
    // 进程重启后内存状态归零：以磁盘库里的真实块数为准。
    if out.chunks_indexed == 0 && semantic_index_path(root).is_file() {
        if let Ok(conn) = open_store(root) {
            if let Ok(total) = count_chunks(&conn) {
                out.chunks_indexed = total;
            }
        }
    }
    out.rss_memory_mb = rss_memory_mb();
    out
}
