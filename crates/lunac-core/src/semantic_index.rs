//! M4（2026-12-09）：本地语义检索与 `mind.db` 长期记忆向量化。
//!
//! 严格遵循 `docs/BACKEND-EVOLUTION-ROADMAP.md` §M4 的 Probe-First / Cache-First /
//! 零回归纪律。推理侧有三级后端（见 [`crate::embed_backends`]）：
//!
//!   · 内置 `builtin-ngram-i8-v1`（[`crate::mind_embed`]）永远在 `.exe` 里，零依赖；
//!   · 可选 ONNX Runtime（`.onnx` + `tokenizer.json` + `onnxruntime.dll`）与
//!     llama.cpp（`.gguf` + `llama-server` / `llama-embedding`），统一放在
//!     `<root>/extensions/market/ai/models/embedding/`（旧安装回退
//!     `<root>/Modules/ai/models/embedding/`）；
//!   · 两者都不可用时无缝降级为内置 n-gram 向量 + SQLite FTS5 BM25，并累加
//!     `fallback_to_bm25_count`，绝不报错、绝不阻塞。
//!
//! 存储口径：所有数据都在 `<root>/cache/index/semantic-index.db`（WAL），属于
//! **可重建缓存**，删掉后下一次 `reindex` 自动重算，绝不与用户不可再生数据混存。
//!
//! 检索口径：内存 Okapi BM25 + 多路 int8 向量排名，用 RRF
//! (`1 / (60 + rank)`) 融合；中文查询会先做跨语言同义词扩展，BM25 侧用
//! CJK bigram + 代码标识符（camelCase / snake_case）分词，
//! 所以「声音设备权限失败」能召回「虚拟声卡提权报错修复」这类字面不重合的记忆。
//!
//! 性能口径（M4.1）：28k–50k chunk 的向量与倒排索引全部常驻进程内紧凑缓存
//! （`i8` 数据 + 预计算范数 + `term -> postings`），查询时只在 RAM 里做整数
//! 点积 + BM25 累加 + 部分排序，SQLite 只回查最终 top-N 的元数据；28,124 chunk
//! 实测 P50 从 142.9 ms 降到个位数毫秒。磁盘上的 `semantic_chunks` 仍是唯一
//! 真源，`semantic_chunks_fts` 继续由触发器保持同步（但查询热路径不再碰它）。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rusqlite::{params, params_from_iter, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::embed_backends::{self, EmbeddingManifest, EmbeddingModelEntry, HybridEmbedder};
use crate::mind_embed::{self, QuantizedVec};

/// 语义索引库文件名（位于 `<root>/cache/index/`）。
pub const DB_FILE_NAME: &str = "semantic-index.db";
/// 单文件 AST / 文本切片上限：与 M2 的 `> 1 MB` 跳过口径一致。
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// 目录遍历深度上限（工作区根 = 0）。
const MAX_SCAN_DEPTH: usize = 12;
/// 单次索引扫描的文件上限，避免第一次跑大仓库把 CPU 打满。
const MAX_INDEX_FILES: usize = 4_000;
/// 单个 AST 符号超过这个行数就按窗口切开（`impl` / 组件函数常常上千行）。
const MAX_CHUNK_LINES: usize = 200;
const CHUNK_WINDOW_LINES: usize = 180;
const CHUNK_OVERLAP_LINES: usize = 20;
/// 非 AST 文件的回退行窗口。
const FALLBACK_WINDOW_LINES: usize = 80;
const FALLBACK_OVERLAP_LINES: usize = 20;
/// 单块正文最大字符数；超出部分对检索没有额外收益，直接截断。
const MAX_CHUNK_CHARS: usize = 12_000;
/// 单文件最多产生多少块（生成物 / minified 文件兜底）。
const MAX_CHUNKS_PER_FILE: usize = 400;
/// `mind.db` 一次最多导入多少认知节点。
const MAX_MEMORY_NODES: usize = 20_000;
/// 混合检索的候选放大倍数（`K = max(limit * 8, 64)`）。
const CANDIDATE_MULTIPLIER: usize = 8;
/// 候选下界：28k chunk 时 top-64 已足够让 RRF 稳定。
const MIN_CANDIDATES: usize = 64;
/// 内存 Okapi BM25 参数（`k1` / `b` 与 FTS5 默认口径一致）。
const BM25_K1: f32 = 1.2;
const BM25_B: f32 = 0.75;
/// 单次查询参与打分的唯一词上限（原始查询优先，同义词只补前几个）。
const BM25_MAX_QUERY_TERMS: usize = 16;
/// 正文参与倒排索引的最大字符数（SQLite `substr` 按字符切，天然 UTF-8 安全）。
const BM25_CONTENT_CHARS: usize = 1024;
/// `path` / `symbol` 的 TF 权重：符号命中必须压过正文里的一次提及。
const BM25_META_TF_BOOST: u16 = 3;
/// 向量召回的最低余弦相似度；低于它的块只可能来自完全不同的话题。
const VECTOR_SIM_FLOOR: f32 = 0.08;
/// RRF 平滑常数（与 `mind_embed::rrf_fuse` 的默认口径一致）。
const RRF_K: f32 = 60.0;
/// 返回给调用方的片段长度（字符）。
const SNIPPET_CHARS: usize = 240;
/// 进程内只保留最近 256 次查询延迟，避免探针无限增长。
const MAX_QUERY_LATENCIES: usize = 256;
/// 生产环境最多缓存多少个不同根（工作区 / 安装根）的 RAM 向量索引。
///
/// 4 个足够覆盖「主工作区 + 一两个临时 worktree + 预览沙箱」；再多就是纯内存
/// 浪费（28k chunk ≈ 9 MB i8 数据 + 倒排表 + 稀疏图）。LRU 按最后一次访问时间淘汰。
///
/// 单测里放宽到 64：并行测试会同时创建十几个临时根，若仍按 4 淘汰，
/// 用例之间会互相把对方的缓存挤掉，`cache_loads == 1` 这类断言就会假失败。
/// 真正的 4 上限由 `evict_lru` 的独立单测覆盖（见 `lru_cache_evicts_*`）。
#[cfg(not(test))]
const MAX_CACHED_ROOTS: usize = 4;
#[cfg(test)]
const MAX_CACHED_ROOTS: usize = 64;
/// 生产 LRU 上限（单测直接拿它验证淘汰算法，不受 `cfg(test)` 放宽影响）。
#[cfg(test)]
const MAX_CACHED_ROOTS_LIMIT: usize = 4;

/// Typed spreading activation：参与扩散的种子节点数（RRF 融合后的 top-N）。
const DIFFUSION_SEED_COUNT: usize = 16;
/// 每跳能量指数衰减系数 α。
const DIFFUSION_ALPHA: f32 = 0.55;
/// 能量剪枝阈值 ε：低于它的邻居贡献直接丢弃。
///
/// E10 实机 A/B 结论：`0.02` 太松，2 跳扩散会把大量弱相关邻居带进 top-10；
/// 收紧到 `0.06` 后只保留真正的强传播。
const DIFFUSION_EPSILON: f32 = 0.06;
/// 扩散融合阻尼系数 β：扩散能量写进最终分数前先乘它。
///
/// 种子分数与扩散能量按 1:1 裸加（β=1.0）时，2 跳邻居常把原本精确命中的
/// Top-1 种子挤下去（E10 实测 MRR 0.4122 → 0.3766）；β=0.35 让扩散只做
/// 「补充召回」而不改写精确命中。
const DIFFUSION_FUSION_BETA: f32 = 0.35;
/// 默认扩散跳数（可经 `LUNAC_SEMANTIC_DIFFUSION_HOPS` 调到 0~3；0 = 关闭扩散）。
const DIFFUSION_DEFAULT_HOPS: usize = 2;
/// 扩散跳数上限。
const DIFFUSION_MAX_HOPS: usize = 3;
/// 方向对齐门控里「原始查询锚点」的权重 λ（剩下 `1-λ` 给源节点向量）。
///
/// E10 实测：λ 偏小时扩散方向会被源节点向量带偏，2 跳后谝离查询主题；
/// 调到 0.72 后方向门控明显更贴查询，噪声下降。
const DIFFUSION_QUERY_WEIGHT: f32 = 0.72;
/// 单个节点最多保留多少条稀疏边；超出按类型亲和度截断。
const GRAPH_MAX_EDGES_PER_NODE: usize = 16;
/// 构造图时单节点允许临时堆积的边上界（高亲和边仍可继续加入）。
const GRAPH_BUILD_EDGE_CAP: usize = GRAPH_MAX_EDGES_PER_NODE * 4;
/// `memory` 块做语义近邻时最多扫描多少个候选（确定性等距采样）。
const MEMORY_NN_WINDOW: usize = 256;
/// `memory` 块保留多少个语义近邻。
const MEMORY_NN_M: usize = 4;
/// 单个块参与 identifier 图匹配的最大唯一标识符数（防止超大块拖慢建图）。
const GRAPH_MAX_IDENTIFIERS: usize = 128;
/// 同一符号最多连接多少个定义块（避免 `new` / `run` 这类泛名产生稠密图）。
const GRAPH_MAX_DEFS_PER_SYMBOL: usize = 8;
/// 与 M2 一致的「重目录」清单（indexer 的 `SKIP_DIRS` 是 crate-private，
/// 这里显式维护同一份语义，并额外跳过 `.` 开头的隐藏目录）。
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    ".git",
    "build",
    "out",
    "obj",
    "vendor",
    "third_party",
    "third-party",
    "3rdparty",
    "external",
    "coverage",
    ".next",
    ".nuxt",
    ".svelte-kit",
    "bower_components",
    ".yarn",
    ".pnpm-store",
    "__pycache__",
    ".venv",
    "venv",
    "release",
    "archive",
    "mingw64",
    "local-models",
    "_reference",
    "dist-test",
    "backups",
    "_attic",
    "toolchains",
];
/// 参与索引的扩展名（AST 语言在前，其余走行窗口回退）。
const INDEXABLE_EXTS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "c", "h", "cc", "cpp", "hpp", "cs",
    "java", "kt", "kts", "swift", "rb", "php", "scala", "lua", "sh", "bash", "ps1", "sql", "vue",
    "svelte", "dart", "md", "mdx", "txt", "toml", "yaml", "yml", "json", "ini", "cfg", "css",
    "scss", "html", "htm", "xml", "gradle",
];
/// 参与索引的**图像**扩展名（只取轻量元信息，绝不引入多模态大模型）。
const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif", "svg", "ico"];
/// 图像块的来源标记（与 `code` / `memory` 并列）。
const SOURCE_KIND_IMAGE: &str = "image";
/// 单张图像最多读多少字节做文件头解析（只读前 64 KB，不把大图读进内存）。
const MAX_IMAGE_HEADER_BYTES: u64 = 64 * 1024;
/// 单张图像最多读多少字节做文件头解析（只读文件头，不把大图读进内存）。
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// 图像 sidecar 文本的最大字符数（`.ocr.txt` / 同名 `.txt`）。
const MAX_IMAGE_SIDECAR_CHARS: usize = 4_000;

/// 跨语言同义词组：命中任意一个词就把整组词加入查询扩展。
///
/// 这不是「模型自我扩写」，而是一张确定性、可测试的小词表 —— 保证离线、
/// 零依赖、可解释。分组刻意按「主题」聚合，避免把无关语义硬拉在一起。
const SYNONYM_GROUPS: &[&[&str]] = &[
    &[
        "虚拟声卡",
        "虚拟音频设备",
        "声卡",
        "声音设备",
        "音频设备",
        "audio device",
        "sound card",
        "vb-audio",
        "voicemeeter",
        "audiodg",
    ],
    &[
        "提权",
        "权限",
        "管理员",
        "管理员权限",
        "权限不足",
        "提权报错",
        "elevation",
        "admin",
        "privilege",
        "permission",
    ],
    &[
        "音频", "声音", "音乐", "爆音", "杂音", "破音", "削波", "audio", "sound", "music",
        "clipping", "xrun", "glitch",
    ],
    &[
        "修复",
        "报错",
        "错误",
        "失败",
        "怎么修",
        "bug",
        "error",
        "failed",
        "failure",
        "fix",
        "repair",
    ],
    &[
        "之前",
        "上次",
        "以前",
        "回忆",
        "记忆",
        "长期记忆",
        "memory",
        "recall",
        "remember",
    ],
    &[
        "语义检索",
        "向量检索",
        "混合检索",
        "搜索",
        "检索",
        "查找",
        "semantic",
        "vector",
        "hybrid",
        "embedding",
        "search",
        "retrieval",
    ],
    &["子代理", "subagent", "agent", "并发", "派发"],
    &["索引", "建库", "index", "indexing", "reindex"],
    &[
        "函数", "方法", "实现", "代码", "function", "method", "impl", "code",
    ],
    &[
        "安装", "部署", "install", "deploy", "配置", "设置", "config", "setting",
    ],
];

// ── 公共数据结构 ─────────────────────────────────────────────────────

/// 一个可检索的文本块。`source_kind` 不在结构里，由调用方决定写 `code` / `memory`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeChunk {
    pub path: String,
    pub symbol: String,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
}

/// `hybrid_search` / `keyword_search` 的一条命中。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub symbol: String,
    pub start_line: usize,
    pub end_line: usize,
    pub source_kind: String,
    pub snippet: String,
    pub bm25_rank: Option<usize>,
    pub vec_rank: Option<usize>,
    pub rrf_score: f32,
}

/// 一次建库的可观测数据（daemon 直接映射成 `chunksIndexed/elapsedMs/chunksPerSec`）。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct IndexReport {
    pub chunks_indexed: usize,
    pub files_indexed: usize,
    pub files_skipped: usize,
    pub elapsed_ms: u64,
    pub chunks_per_sec: f64,
}

/// Cache-First 模型探针：只报告事实，不触发任何下载 / 推理。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EmbeddingProbe {
    pub model_loaded: bool,
    pub model_cache_hit: bool,
    pub model_id: String,
    pub fallback_to_bm25_count: u64,
    /// 最近一次 ONNX 失败（tract-onnx 加载 / 推理或 ORT 会话创建）。
    /// `None` = 当前进程尚未记录到 ONNX 错误；有值即永久保留到进程重启，
    /// 供 `/api/core/semantic/metrics` 与实机排障直接查看。
    pub last_onnx_error: Option<String>,
}

/// `GET /api/core/semantic/metrics` 的完整指标。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SemanticMetrics {
    pub model_loaded: bool,
    pub model_cache_hit: bool,
    pub model_id: String,
    pub chunks_indexed: u64,
    pub index_build_chunks_per_sec: f64,
    pub query_latency_p50_ms: f64,
    pub query_latency_p95_ms: f64,
    pub fallback_to_bm25_count: u64,
    /// 当前真正参与融合的后端，例如
    /// `["onnx", "llama_cpp", "builtin-ngram-i8-v1", "bm25-ram"]`。
    pub active_backends: Vec<String>,
    /// ONNX Runtime + `.onnx` + `tokenizer.json` 是否已就绪。
    pub onnx_available: bool,
    /// llama.cpp（HTTP 端点或本地二进制 + `.gguf`）是否已就绪。
    pub llama_cpp_available: bool,
    /// 最近一次扩散查询的 P95 额外耗时（毫秒）。
    pub diffusion_latency_ms: f64,
    /// 最近一次 ONNX 失败诊断；`None` = 尚未出现 ONNX 错误。
    pub last_onnx_error: Option<String>,
    /// 真实进程常驻内存（Windows `K32GetProcessMemoryInfo` / Unix `/proc/self/statm`）。
    pub rss_memory_mb: f64,
}

impl IndexReport {
    fn finish(&mut self, started: Instant) {
        let elapsed = started.elapsed();
        self.elapsed_ms = elapsed.as_millis() as u64;
        let secs = elapsed.as_secs_f64();
        self.chunks_per_sec = if secs > 0.0 {
            self.chunks_indexed as f64 / secs
        } else {
            0.0
        };
    }
}

// ── 进程内指标状态（探针）───────────────────────────────────────────

#[derive(Debug)]
struct MetricsState {
    chunks_indexed: u64,
    index_build_chunks_per_sec: f64,
    fallback_to_bm25_count: u64,
    latencies_ms: Vec<f64>,
    /// 最近 256 次 spreading activation 的额外耗时（毫秒）。
    diffusion_latencies_ms: Vec<f64>,
    /// 最近一次查询的扩散耗时；daemon search 元数据直接读它。
    last_diffusion_ms: f64,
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

fn metrics_state() -> &'static Mutex<MetricsState> {
    static STATE: OnceLock<Mutex<MetricsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MetricsState::default()))
}

fn current_fallback_count() -> u64 {
    metrics_state()
        .lock()
        .map(|guard| guard.fallback_to_bm25_count)
        .unwrap_or(0)
}

fn bump_fallback() {
    if let Ok(mut guard) = metrics_state().lock() {
        guard.fallback_to_bm25_count = guard.fallback_to_bm25_count.saturating_add(1);
    }
}

fn record_query_latency(started: Instant) {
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
fn record_diffusion_latency(latency_ms: f64) {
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

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

#[cfg(unix)]
fn rss_memory_mb() -> f64 {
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
fn rss_memory_mb() -> f64 {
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
fn rss_memory_mb() -> f64 {
    0.0
}

// ── 库路径 / Schema ─────────────────────────────────────────────────

/// `<root>/cache/index/semantic-index.db`。
pub fn semantic_index_path(root: &Path) -> PathBuf {
    crate::paths::index_cache_dir(root).join(DB_FILE_NAME)
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS semantic_chunks (
    chunk_id    TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL,
    path        TEXT NOT NULL,
    symbol      TEXT NOT NULL DEFAULT '',
    start_line  INTEGER NOT NULL,
    end_line    INTEGER NOT NULL,
    mtime_secs  INTEGER NOT NULL,
    content     TEXT NOT NULL,
    model       TEXT NOT NULL,
    dim         INTEGER NOT NULL,
    scale       REAL NOT NULL,
    vec_blob    BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS semantic_chunks_kind ON semantic_chunks(source_kind);
CREATE INDEX IF NOT EXISTS semantic_chunks_path ON semantic_chunks(path);

-- 增量索引的 mtime 账本：文件内容没变时连读盘都省掉。
CREATE TABLE IF NOT EXISTS semantic_files (
    path        TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL,
    mtime_secs  INTEGER NOT NULL
);

-- 与 mind_graph 的 mind_nodes_fts 同款：CJK 必须 trigram，unicode61 会把整段
-- 中文当成一个 token，自然语言查询直接漏召回。外部内容表 + 触发器自动同步。
CREATE VIRTUAL TABLE IF NOT EXISTS semantic_chunks_fts USING fts5(
    path, symbol, body,
    content='semantic_chunks', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER IF NOT EXISTS semantic_chunks_fts_ai AFTER INSERT ON semantic_chunks BEGIN
    INSERT INTO semantic_chunks_fts(rowid, path, symbol, body)
    VALUES (new.rowid, new.path, new.symbol, new.content);
END;
CREATE TRIGGER IF NOT EXISTS semantic_chunks_fts_ad AFTER DELETE ON semantic_chunks BEGIN
    INSERT INTO semantic_chunks_fts(semantic_chunks_fts, rowid, path, symbol, body)
    VALUES ('delete', old.rowid, old.path, old.symbol, old.content);
END;
CREATE TRIGGER IF NOT EXISTS semantic_chunks_fts_au AFTER UPDATE ON semantic_chunks BEGIN
    INSERT INTO semantic_chunks_fts(semantic_chunks_fts, rowid, path, symbol, body)
    VALUES ('delete', old.rowid, old.path, old.symbol, old.content);
    INSERT INTO semantic_chunks_fts(rowid, path, symbol, body)
    VALUES (new.rowid, new.path, new.symbol, new.content);
END;
"#;

fn open_store(root: &Path) -> Result<Connection, String> {
    let path = semantic_index_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("创建语义索引目录失败: {error}"))?;
    }
    let conn = Connection::open(&path).map_err(|error| format!("打开语义索引失败: {error}"))?;
    let _ = conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY;",
    );
    let _ = conn.busy_timeout(Duration::from_millis(3_000));
    init_schema(&conn)?;
    Ok(conn)
}

/// 只读打开语义索引：**绝不**执行 `PRAGMA journal_mode=WAL` / `CREATE TABLE`。
///
/// 写连接（[`open_store`]）的 DDL 与 WAL pragma 会改写 `-wal` 的 mtime / len，
/// 关闭时还会 checkpoint 并删除 `-wal`；如果读查询也走它，[`db_version`] 每次
/// 都会变化，向量缓存 100% 失效。这里用只读连接，保证热路径完全不动 `-wal`。
/// 库文件尚不存在时才回落到写连接（首次建库）。
fn open_store_readonly(root: &Path) -> Result<Connection, String> {
    let path = semantic_index_path(root);
    if !path.is_file() {
        return open_store(root);
    }
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("只读打开语义索引失败: {error}"))?;
    let _ = conn.busy_timeout(Duration::from_millis(3_000));
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA)
        .map_err(|error| format!("初始化语义索引失败: {error}"))
}

fn count_chunks(conn: &Connection) -> Result<u64, String> {
    conn.query_row("SELECT COUNT(*) FROM semantic_chunks", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|count| count.max(0) as u64)
    .map_err(|error| format!("统计语义分块失败: {error}"))
}

fn indexed_mtime(conn: &Connection, source_kind: &str, path: &str) -> Option<i64> {
    conn.query_row(
        "SELECT mtime_secs FROM semantic_files WHERE source_kind = ?1 AND path = ?2",
        params![source_kind, path],
        |row| row.get::<_, i64>(0),
    )
    .ok()
}

// ── Cache-First Embedding 模型探测 ─────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
struct ProbeCore {
    model_loaded: bool,
    model_cache_hit: bool,
    model_id: String,
}

fn builtin_core() -> ProbeCore {
    ProbeCore {
        model_loaded: false,
        model_cache_hit: false,
        model_id: mind_embed::BUILTIN_MODEL.to_string(),
    }
}

/// 进程内按 `manifest.json` + 权重文件的 (mtime, len) 缓存 SHA-256 校验结果。
/// 模型权重通常 30–60 MB，绝不能每次 `/metrics` 都完整重算哈希；但权重被改写 /
/// 截断时版本会变，缓存立刻失效并重新校验。
fn probe_cache() -> &'static Mutex<HashMap<PathBuf, ((u64, u64), (u64, u64), ProbeCore)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ((u64, u64), (u64, u64), ProbeCore)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_version(path: &Path) -> (u64, u64) {
    embed_backends::file_version(path)
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

fn parse_manifest(model_dir: &Path) -> Option<EmbeddingManifest> {
    embed_backends::load_manifest(model_dir)
}

fn weight_path(model_dir: &Path, manifest: &EmbeddingManifest) -> Option<PathBuf> {
    let relative = embed_backends::safe_relative(&manifest.file)?;
    Some(model_dir.join(relative))
}

/// 只在「legacy `.bin` + SHA-256」形态上生效；ONNX / llama.cpp 条目的可用性由
/// [`HybridEmbedder`] 实际探测（DLL / 端点 / 二进制），这里不重复判断。
fn entry_probe(model_dir: &Path, entry: &EmbeddingModelEntry) -> Option<ProbeCore> {
    let model_id = entry.model_id.trim();
    let expected = entry.sha256.trim().to_ascii_lowercase();
    if model_id.is_empty() || expected.len() != 64 || entry.dim == Some(0) {
        return None;
    }
    let relative = embed_backends::safe_relative(&entry.file)?;
    let weight = model_dir.join(relative);
    if !weight.is_file() {
        return None;
    }
    match sha256_file(&weight) {
        Some(actual) if actual == expected => Some(ProbeCore {
            model_loaded: true,
            model_cache_hit: true,
            model_id: model_id.to_string(),
        }),
        _ => None,
    }
}

fn compute_probe(model_dir: &Path, manifest: &EmbeddingManifest) -> ProbeCore {
    for entry in manifest.entries() {
        if embed_backends::normalize_backend(entry.backend.as_deref()).is_some() {
            continue;
        }
        if let Some(core) = entry_probe(model_dir, &entry) {
            return core;
        }
    }
    builtin_core()
}

fn probe_core(model_dir: &Path) -> ProbeCore {
    let manifest_path = model_dir.join("manifest.json");
    let manifest_version = file_version(&manifest_path);
    let manifest = parse_manifest(model_dir);
    let weight_version = manifest
        .as_ref()
        .and_then(|manifest| weight_path(model_dir, manifest))
        .map(|weight| file_version(&weight))
        .unwrap_or((0, 0));
    if let Ok(cache) = probe_cache().lock() {
        if let Some((cached_manifest, cached_weight, core)) = cache.get(&manifest_path) {
            if *cached_manifest == manifest_version && *cached_weight == weight_version {
                return core.clone();
            }
        }
    }
    let core = match manifest.as_ref() {
        Some(manifest) => compute_probe(model_dir, manifest),
        None => builtin_core(),
    };
    if let Ok(mut cache) = probe_cache().lock() {
        cache.insert(
            manifest_path,
            (manifest_version, weight_version, core.clone()),
        );
    }
    core
}

/// 把「外部运行时后端」与「manifest + SHA-256」两个信号合并成一份探针。
fn probe_core_with(root: &Path, embedder: &HybridEmbedder) -> ProbeCore {
    if embedder.has_external() {
        return ProbeCore {
            model_loaded: true,
            model_cache_hit: true,
            model_id: embedder.model_id(),
        };
    }
    probe_core(&crate::paths::embedding_models_dir(root))
}

/// 检查 `<root>/extensions/market/ai/models/embedding/`（manifest + SHA-256 /
/// ONNX Runtime / llama.cpp）。
///
/// 只读缓存，**绝不下载**：未安装时返回内置模型并保持 `model_loaded = false`，
/// 调用方据此走 BM25 降级并累加 `fallback_to_bm25_count`。
pub fn probe_embedding_model(root: &Path) -> EmbeddingProbe {
    let embedder = HybridEmbedder::from_root(root);
    let core = probe_core_with(root, &embedder);
    EmbeddingProbe {
        model_loaded: core.model_loaded,
        model_cache_hit: core.model_cache_hit,
        model_id: core.model_id,
        fallback_to_bm25_count: current_fallback_count(),
        last_onnx_error: embed_backends::last_onnx_error(),
    }
}

// ── AST 感知切片 ─────────────────────────────────────────────────────

/// 解析单个文件并按 AST 符号边界切片；不支持的扩展名 / 解析失败时回退行窗口。
///
/// 超过 1 MB、不可读、是目录都返回可读错误（索引循环把它记为 skip，不中断整库）。
pub fn chunk_source_file(path: &Path, display_path: &str) -> Result<Vec<CodeChunk>, String> {
    let meta = fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} is larger than {MAX_FILE_BYTES} bytes; semantic indexing is skipped",
            path.display()
        ));
    }
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(symbols) = lunac_indexer::code_index::extract_file_symbols(path) {
        if !symbols.is_empty() {
            return Ok(symbol_chunks(display_path, &lines, &symbols));
        }
    }
    Ok(line_window_chunks(display_path, &lines))
}

fn symbol_chunks(
    display_path: &str,
    lines: &[&str],
    symbols: &[lunac_indexer::code_index::CodeSymbol],
) -> Vec<CodeChunk> {
    let mut out: Vec<CodeChunk> = Vec::new();
    let mut seen: HashSet<(usize, usize, String)> = HashSet::new();
    for symbol in symbols {
        if symbol.start_line == 0 || symbol.end_line < symbol.start_line {
            continue;
        }
        let start = symbol.start_line.max(1);
        if start > lines.len() {
            continue;
        }
        let end = symbol.end_line.min(lines.len());
        if end < start {
            continue;
        }
        if !seen.insert((start, end, symbol.name.clone())) {
            continue;
        }
        let span = end - start + 1;
        if span > MAX_CHUNK_LINES {
            let mut window_start = start;
            let mut part = 0usize;
            while window_start <= end && out.len() < MAX_CHUNKS_PER_FILE {
                let window_end = (window_start + CHUNK_WINDOW_LINES - 1).min(end);
                part += 1;
                push_chunk(
                    &mut out,
                    display_path,
                    &format!("{}#{part}", symbol.name),
                    lines,
                    window_start,
                    window_end,
                );
                if window_end >= end {
                    break;
                }
                window_start = window_end.saturating_sub(CHUNK_OVERLAP_LINES) + 1;
            }
        } else {
            push_chunk(&mut out, display_path, &symbol.name, lines, start, end);
        }
        if out.len() >= MAX_CHUNKS_PER_FILE {
            break;
        }
    }
    out
}

fn line_window_chunks(display_path: &str, lines: &[&str]) -> Vec<CodeChunk> {
    let mut out: Vec<CodeChunk> = Vec::new();
    if lines.is_empty() {
        return out;
    }
    let step = FALLBACK_WINDOW_LINES
        .saturating_sub(FALLBACK_OVERLAP_LINES)
        .max(1);
    let mut start = 1usize;
    loop {
        let end = (start + FALLBACK_WINDOW_LINES - 1).min(lines.len());
        push_chunk(
            &mut out,
            display_path,
            &format!("lines:{start}-{end}"),
            lines,
            start,
            end,
        );
        if end >= lines.len() || out.len() >= MAX_CHUNKS_PER_FILE {
            break;
        }
        start += step;
    }
    out
}

fn push_chunk(
    out: &mut Vec<CodeChunk>,
    display_path: &str,
    symbol: &str,
    lines: &[&str],
    start: usize,
    end: usize,
) {
    let content = clip_chars(&lines_slice(lines, start, end), MAX_CHUNK_CHARS);
    if content.trim().is_empty() {
        return;
    }
    out.push(CodeChunk {
        path: display_path.to_string(),
        symbol: symbol.to_string(),
        start_line: start,
        end_line: end,
        content,
    });
}

fn lines_slice(lines: &[&str], start: usize, end: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let start = start.max(1).min(lines.len());
    let end = end.max(start).min(lines.len());
    lines[start - 1..end].join("\n")
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// 单遍扫描工作区，跳过重目录 / 隐藏目录 / 符号链接 / 超 1 MB 文件。
fn collect_source_files(workspace: &Path) -> Vec<PathBuf> {
    collect_workspace_files(workspace, &is_indexable_extension, MAX_FILE_BYTES)
}

/// 工作区里的图像文件（按 [`IMAGE_EXTS`]）：同样跳过噪声目录 / 隐藏目录 /
/// 符号链接 / 0 字节文件，但体积上限放宽到 [`MAX_IMAGE_BYTES`]（大图只读文件头）。
fn collect_image_files(workspace: &Path) -> Vec<PathBuf> {
    collect_workspace_files(workspace, &is_image_extension, MAX_IMAGE_BYTES)
}

fn collect_workspace_files(
    workspace: &Path,
    accept: &dyn Fn(&Path) -> bool,
    max_bytes: u64,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(workspace.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= MAX_INDEX_FILES {
            break;
        }
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<fs::DirEntry> = read.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if out.len() >= MAX_INDEX_FILES {
                break;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if file_type.is_dir() {
                let skip = name.starts_with('.')
                    || SKIP_DIRS
                        .iter()
                        .any(|item| item.eq_ignore_ascii_case(name.as_str()));
                if !skip && depth + 1 <= MAX_SCAN_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() == 0 || meta.len() > max_bytes {
                continue;
            }
            if accept(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn is_indexable_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            INDEXABLE_EXTS
                .iter()
                .any(|item| item.eq_ignore_ascii_case(ext))
        })
        .unwrap_or(false)
}

fn is_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            IMAGE_EXTS
                .iter()
                .any(|item| item.eq_ignore_ascii_case(ext))
        })
        .unwrap_or(false)
}

fn relative_display(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn mtime_secs(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

// ── 建库（code + memory）─────────────────────────────────────────────

/// 增量索引工作区：`mtime_secs` 未变的文件直接跳过，单文件改动只重建它自己的块。
pub fn index_workspace(root: &Path, workspace: &Path) -> Result<IndexReport, String> {
    let started = Instant::now();
    let mut conn = open_store(root)?;
    let embedder = HybridEmbedder::from_root(root);
    let files = collect_source_files(workspace);
    let mut report = IndexReport::default();
    for path in files {
        let rel = relative_display(workspace, &path);
        let Ok(meta) = fs::metadata(&path) else {
            report.files_skipped += 1;
            continue;
        };
        let mtime = mtime_secs(&meta);
        if indexed_mtime(&conn, "code", &rel) == Some(mtime) {
            report.files_skipped += 1;
            continue;
        }
        let chunks = match chunk_source_file(&path, &rel) {
            Ok(chunks) => chunks,
            Err(_) => {
                report.files_skipped += 1;
                continue;
            }
        };
        let tx = conn
            .transaction()
            .map_err(|error| format!("开始语义索引事务失败: {error}"))?;
        tx.execute(
            "DELETE FROM semantic_chunks WHERE source_kind = 'code' AND path = ?1",
            params![rel],
        )
        .map_err(|error| format!("清理旧语义分块失败: {error}"))?;
        for chunk in &chunks {
            insert_chunk(&tx, "code", chunk, mtime, &embedder)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
             VALUES(?1, 'code', ?2)",
            params![rel, mtime],
        )
        .map_err(|error| format!("更新语义索引进度失败: {error}"))?;
        tx.commit()
            .map_err(|error| format!("提交语义索引事务失败: {error}"))?;
        report.chunks_indexed += chunks.len();
        report.files_indexed += 1;
    }
    index_workspace_images(workspace, &mut conn, &embedder, &mut report);
    let total = count_chunks(&conn)?;
    report.finish(started);
    if report.chunks_indexed == 0 {
        // 全量走增量跳过时不能把吞吐探针清零：保留上一次真实建库速度。
        report.chunks_per_sec = last_build_throughput();
    }
    invalidate_vector_cache(root);
    update_build_metrics(total, report.chunks_per_sec);
    Ok(report)
}

/// 索引工作区内的图像文件：只落轻量元信息 + sidecar 文本，绝不加载多模态大模型。
///
/// 单个图像文件的失败（读不到 / 坏数据）只计为 skip，不中断整库。
fn index_workspace_images(
    workspace: &Path,
    conn: &mut Connection,
    embedder: &HybridEmbedder,
    report: &mut IndexReport,
) {
    for path in collect_image_files(workspace) {
        let rel = relative_display(workspace, &path);
        let Ok(meta) = fs::metadata(&path) else {
            report.files_skipped += 1;
            continue;
        };
        let mtime = mtime_secs(&meta);
        if indexed_mtime(conn, SOURCE_KIND_IMAGE, &rel) == Some(mtime) {
            report.files_skipped += 1;
            continue;
        }
        let Some(chunk) = image_chunk(&path, &rel) else {
            report.files_skipped += 1;
            continue;
        };
        let Ok(tx) = conn.transaction() else {
            report.files_skipped += 1;
            continue;
        };
        let cleaned = tx.execute(
            "DELETE FROM semantic_chunks WHERE source_kind = ?1 AND path = ?2",
            params![SOURCE_KIND_IMAGE, rel],
        );
        if cleaned.is_err() {
            report.files_skipped += 1;
            continue;
        }
        if insert_chunk(&tx, SOURCE_KIND_IMAGE, &chunk, mtime, embedder).is_err() {
            report.files_skipped += 1;
            continue;
        }
        let recorded = tx
            .execute(
                "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
                 VALUES(?1, ?2, ?3)",
                params![rel, SOURCE_KIND_IMAGE, mtime],
            )
            .is_ok()
            && tx.commit().is_ok();
        if !recorded {
            report.files_skipped += 1;
            continue;
        }
        report.chunks_indexed += 1;
        report.files_indexed += 1;
    }
}

/// 把一张图像结构化成一个可检索的 `image` 块（纯本地轻量元信息）。
///
/// 正文 = 相对路径 + 文件名分词 + 扩展名 + 宽高（能从文件头读到的话）+ sidecar
/// 文本（同目录 `<name>.ocr.txt` / `<name>.txt`）。不读像素、不调模型。
fn image_chunk(path: &Path, display_path: &str) -> Option<CodeChunk> {
    let size = fs::metadata(path).ok()?.len();
    let file_name = path.file_name()?.to_string_lossy().to_string();
    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let ext = path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let words = split_code_identifier(&stem)
        .into_iter()
        .filter(|word| !word.is_empty())
        .collect::<Vec<String>>()
        .join(" ");

    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("image file: {file_name}"));
    lines.push(format!("path: {display_path}"));
    lines.push(format!("format: {ext}"));
    lines.push(format!("bytes: {size}"));
    if !words.is_empty() {
        lines.push(format!("name words: {words}"));
    }
    if let Some((width, height)) = image_dimensions(path, &ext, size) {
        lines.push(format!("dimensions: {width}x{height}"));
    }
    if let Some(directory) = path.parent() {
        for candidate in [
            format!("{file_name}.ocr.txt"),
            format!("{stem}.ocr.txt"),
            format!("{file_name}.txt"),
            format!("{stem}.txt"),
        ] {
            let sidecar = directory.join(&candidate);
            if !sidecar.is_file() {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&sidecar) {
                let text = text.trim();
                if !text.is_empty() {
                    lines.push(format!("ocr text: {}", clip_chars(text, MAX_IMAGE_SIDECAR_CHARS)));
                    break;
                }
            }
        }
    }
    let content = clip_chars(&lines.join("\n"), MAX_CHUNK_CHARS);
    if content.trim().is_empty() {
        return None;
    }
    Some(CodeChunk {
        path: display_path.to_string(),
        symbol: file_name,
        start_line: 1,
        end_line: 1,
        content,
    })
}

/// 从图像文件头读宽高（PNG / JPEG / BMP / GIF，均为纯字节解析）。
///
/// 读不到（webp / svg / ico 或文件头异常）返回 None：属于正常的降级，不报错。
fn image_dimensions(path: &Path, ext: &str, size: u64) -> Option<(u32, u32)> {
    match ext {
        "png" | "bmp" | "gif" | "jpg" | "jpeg" => {}
        _ => return None,
    }
    let limit = size.min(MAX_IMAGE_HEADER_BYTES) as usize;
    let mut bytes = vec![0u8; limit];
    let mut file = fs::File::open(path).ok()?;
    let read = file.read(&mut bytes).ok()?;
    bytes.truncate(read);
    header_dimensions(&bytes)
}

/// 纯字节解析文件头宽高。
fn header_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG：8 字节签名 + IHDR，宽高在 16..24。
    if bytes.len() >= 24 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    // GIF：`GIF87a` / `GIF89a`，宽高是小端 u16。
    if bytes.len() >= 10 && (bytes[..6] == *b"GIF87a" || bytes[..6] == *b"GIF89a") {
        let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    // BMP：`BM`，BITMAPINFOHEADER 的宽高是小端 i32（高可能为负 = 自上而下）。
    if bytes.len() >= 26 && bytes[..2] == *b"BM" {
        let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        let width = width.unsigned_abs();
        let height = height.unsigned_abs();
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    // JPEG：逐段扫描 SOF0/SOF1/SOF2 … 拿宽高。
    if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        return jpeg_dimensions(bytes);
    }
    None
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut index = 2usize;
    while index + 3 < bytes.len() {
        if bytes[index] != 0xff {
            index += 1;
            continue;
        }
        let marker = bytes[index + 1];
        index += 2;
        // 填充字节（连续的 0xff）或 standalone 标记（无长度字段）。
        if marker == 0xff {
            index -= 1;
            continue;
        }
        if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if index + 1 >= bytes.len() {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([bytes[index], bytes[index + 1]]));
        if length < 2 {
            return None;
        }
        let is_sof = matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf);
        if is_sof {
            if index + 6 >= bytes.len() {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]));
            if width > 0 && height > 0 {
                return Some((width, height));
            }
            return None;
        }
        if marker == 0xda {
            // SOS：后面的就是熵编码数据，没有宽高字段了。
            return None;
        }
        index += length;
    }
    None
}

/// 把 `mind.db` 的认知节点（`mind_nodes`）索引成 `source_kind = memory` 的块。
///
/// `mind.db` 不存在 / 没有 `mind_nodes` 表时安静返回空报告（零报错）。
pub fn index_mind_memories(root: &Path) -> Result<IndexReport, String> {
    let started = Instant::now();
    let mut report = IndexReport::default();
    let mind_path = crate::library::db_path(root);
    if !mind_path.is_file() {
        report.finish(started);
        return Ok(report);
    }
    let mind = Connection::open_with_flags(&mind_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("打开认知库失败: {error}"))?;
    let _ = mind.busy_timeout(Duration::from_millis(2_000));
    let has_table: Option<String> = mind
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'mind_nodes'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| format!("检查认知库结构失败: {error}"))?;
    if has_table.is_none() {
        report.finish(started);
        return Ok(report);
    }
    let rows: Vec<(String, String, String, String, i64, i64)> = {
        let mut stmt = mind
            .prepare(
                "SELECT id, kind, title, body, created_ms, last_hit_ms FROM mind_nodes LIMIT ?1",
            )
            .map_err(|error| format!("读取认知节点失败: {error}"))?;
        let mapped = stmt
            .query_map(params![MAX_MEMORY_NODES as i64], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })
            .map_err(|error| format!("读取认知节点失败: {error}"))?;
        mapped
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("读取认知节点失败: {error}"))?
    };
    drop(mind);

    let mut conn = open_store(root)?;
    let embedder = HybridEmbedder::from_root(root);
    for (id, kind, title, body, created_ms, last_hit_ms) in rows {
        let path = format!("mind://{id}");
        let mtime = created_ms.max(last_hit_ms).max(0) / 1000;
        if indexed_mtime(&conn, "memory", &path) == Some(mtime) {
            report.files_skipped += 1;
            continue;
        }
        let content = clip_chars(
            &format!("{}\n{}", title.trim(), body.trim()),
            MAX_CHUNK_CHARS,
        );
        if content.trim().is_empty() {
            continue;
        }
        let symbol = if kind.trim().is_empty() {
            "memory".to_string()
        } else {
            kind
        };
        let chunk = CodeChunk {
            path: path.clone(),
            symbol,
            start_line: 0,
            end_line: 0,
            content,
        };
        let tx = conn
            .transaction()
            .map_err(|error| format!("开始记忆索引事务失败: {error}"))?;
        tx.execute(
            "DELETE FROM semantic_chunks WHERE source_kind = 'memory' AND path = ?1",
            params![path],
        )
        .map_err(|error| format!("清理旧记忆分块失败: {error}"))?;
        insert_chunk(&tx, "memory", &chunk, mtime, &embedder)?;
        tx.execute(
            "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
             VALUES(?1, 'memory', ?2)",
            params![path, mtime],
        )
        .map_err(|error| format!("更新记忆索引进度失败: {error}"))?;
        tx.commit()
            .map_err(|error| format!("提交记忆索引事务失败: {error}"))?;
        report.chunks_indexed += 1;
        report.files_indexed += 1;
    }
    let total = count_chunks(&conn)?;
    report.finish(started);
    if report.chunks_indexed == 0 {
        report.chunks_per_sec = last_build_throughput();
    }
    invalidate_vector_cache(root);
    update_build_metrics(total, report.chunks_per_sec);
    Ok(report)
}

/// 一次完整重建：工作区代码块 + `mind.db` 记忆块。
pub fn reindex(root: &Path, workspace: &Path) -> Result<IndexReport, String> {
    let started = Instant::now();
    let mut report = index_workspace(root, workspace)?;
    let memories = index_mind_memories(root)?;
    report.files_indexed += memories.files_indexed;
    report.files_skipped += memories.files_skipped;
    report.chunks_indexed += memories.chunks_indexed;
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    let secs = started.elapsed().as_secs_f64();
    report.chunks_per_sec = if report.chunks_indexed > 0 && secs > 0.0 {
        report.chunks_indexed as f64 / secs
    } else {
        // 增量重索引全部命中 mtime 跳过：沿用上一次真实建库吞吐，探针不清零。
        last_build_throughput()
    };
    if let Ok(conn) = open_store(root) {
        if let Ok(total) = count_chunks(&conn) {
            update_build_metrics(total, report.chunks_per_sec);
        }
    }
    invalidate_vector_cache(root);
    Ok(report)
}

fn last_build_throughput() -> f64 {
    metrics_state()
        .lock()
        .map(|guard| guard.index_build_chunks_per_sec)
        .unwrap_or(0.0)
}

fn update_build_metrics(total_chunks: u64, chunks_per_sec: f64) {
    if let Ok(mut guard) = metrics_state().lock() {
        guard.chunks_indexed = total_chunks;
        // 只有真实产出新块的建库才更新吞吐；增量全跳过时保留上一次非零值。
        if chunks_per_sec.is_finite() && chunks_per_sec > 0.0 {
            guard.index_build_chunks_per_sec = chunks_per_sec;
        }
    }
}

fn chunk_id_for(source_kind: &str, chunk: &CodeChunk) -> String {
    let key = format!(
        "{source_kind}|{}|{}|{}|{}",
        chunk.path, chunk.symbol, chunk.start_line, chunk.end_line
    );
    format!("ck_{:016x}", fnv1a_64(key.as_bytes()))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

// ── 轻量双语 + 代码标识符分词（内存 BM25 的基础）────────────────────

/// 把 ASCII 标识符按 `snake_case` / `camelCase` 拆成子词（保留原始大小写信息）。
///
/// 例：`createLogonTask` → `["create", "logon", "task"]`；
/// `auto_start` → `["auto", "start"]`；`HTTPServer` → `["http", "server"]`。
fn split_code_identifier(run: &str) -> Vec<String> {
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

fn bm25_push_ascii(run: &str, out: &mut Vec<u64>) {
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

fn bm25_push_cjk(run: &[char], out: &mut Vec<u64>) {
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
fn bm25_tokenize(text: &str) -> Vec<u64> {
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
fn bm25_collect_doc(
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

fn bm25_flush_doc(postings: &mut HashMap<u64, Vec<(u32, u16)>>, doc_idx: u32, tf: HashMap<u64, u16>) {
    for (hash, count) in tf {
        postings.entry(hash).or_default().push((doc_idx, count));
    }
}

fn insert_chunk(
    conn: &Connection,
    source_kind: &str,
    chunk: &CodeChunk,
    mtime: i64,
    embedder: &HybridEmbedder,
) -> Result<(), String> {
    let vector = embedder.embed_for_index(&chunk.content);
    let chunk_id = chunk_id_for(source_kind, chunk);
    conn.execute(
        "INSERT INTO semantic_chunks \
         (chunk_id, source_kind, path, symbol, start_line, end_line, mtime_secs, content, model, dim, scale, vec_blob) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            chunk_id,
            source_kind,
            chunk.path,
            chunk.symbol,
            chunk.start_line as i64,
            chunk.end_line as i64,
            mtime,
            chunk.content,
            vector.model,
            vector.dim as i64,
            f64::from(vector.scale),
            vector.to_bytes(),
        ],
    )
    .map_err(|error| format!("写入语义分块失败: {error}"))?;
    Ok(())
}

// ── 进程内紧凑向量缓存（P95 优化的核心）─────────────────────────────

/// 数据库 + WAL 的 `(mtime, len)` 版本号；任一变化都视为缓存失效。
type DbVersion = (u64, u64, u64, u64);

/// 一条常驻内存的紧凑向量（28k chunk ≈ 9 MB）。
#[derive(Clone, Debug)]
struct CachedChunkVec {
    /// SQLite 隐式 `rowid`（`chunk_id` 是 TEXT 主键，`rowid` 才是稳定的 i64 键）。
    chunk_id: i64,
    /// 0 = code，1 = memory（其它值保留给未来来源）。
    source_kind: u8,
    /// `VecIndexCache::models` 里的下标；同库可能混有内置 / ONNX / llama.cpp 向量。
    model_slot: u8,
    scale: f32,
    dim: u16,
    /// `Σ data[i]²`，加载时算一次，查询时只需要 sqrt。
    norm_sq: u32,
    /// 小写路径，参与同分稳定排序（也是「确定性」的一部分）。
    path_lower: String,
    data: Vec<i8>,
}

struct VecIndexCache {
    version: DbVersion,
    models: Vec<String>,
    entries: Vec<CachedChunkVec>,
    /// 内存倒排表：term hash -> `(entry 下标, 加权 tf)`，只读、常驻。
    postings: HashMap<u64, Vec<(u32, u16)>>,
    /// 每个 entry 的原始 token 数（BM25 长度归一），与 `entries` 等长。
    doc_len: Vec<u16>,
    /// 全库平均文档长度；空库 / 全空块时为 0。
    avg_dl: f32,
    /// `rowid -> entries 下标`：扩散时把 RRF 的 `chunk_id` 快速映射回常驻向量。
    chunk_index: HashMap<i64, u32>,
    /// Typed Spreading Activation 的轻量稀疏邻接图（与 `entries` 等长）。
    graph: AdjacencyGraph,
}

/// 代码 / 记忆图的边类型。亲和度严格满足
/// `Calls / Defines > SameFile > MemoryLink > SemanticNN`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EdgeKind {
    Calls,
    Defines,
    Imports,
    SameFile,
    MemoryLink,
    SemanticNN,
    /// 代码块正文引用了某张已索引图像（或反向）——`code <-> image` 双向边。
    ImageRef,
}

impl EdgeKind {
    fn affinity(self) -> f32 {
        match self {
            EdgeKind::Calls => 1.0,
            EdgeKind::Defines => 0.95,
            EdgeKind::Imports => 0.85,
            EdgeKind::ImageRef => 0.75,
            EdgeKind::SameFile => 0.70,
            EdgeKind::MemoryLink => 0.55,
            EdgeKind::SemanticNN => 0.45,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GraphEdge {
    to: u32,
    kind: EdgeKind,
}

/// `edges[i]` = 节点 i 的出边；建图完成后每条边列表按亲和度降序、去重并截断。
struct AdjacencyGraph {
    edges: Vec<Vec<GraphEdge>>,
}

impl AdjacencyGraph {
    fn new(len: usize) -> Self {
        Self {
            edges: vec![Vec::new(); len],
        }
    }

    fn push(&mut self, from: usize, to: usize, kind: EdgeKind) {
        if from == to {
            return;
        }
        let Some(list) = self.edges.get_mut(from) else {
            return;
        };
        if list.len() >= GRAPH_BUILD_EDGE_CAP
            && kind.affinity() < EdgeKind::ImageRef.affinity()
        {
            return;
        }
        if list
            .iter()
            .any(|edge| edge.to as usize == to && edge.kind == kind)
        {
            return;
        }
        list.push(GraphEdge {
            to: to as u32,
            kind,
        });
    }

    /// 排序 → 同目标去重（保留亲和度最高的边）→ 截断到每节点上限。
    fn finalize(&mut self) {
        for list in &mut self.edges {
            list.sort_by(|left, right| {
                right
                    .kind
                    .affinity()
                    .partial_cmp(&left.kind.affinity())
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| left.to.cmp(&right.to))
            });
            list.dedup_by(|later, earlier| later.to == earlier.to);
            list.truncate(GRAPH_MAX_EDGES_PER_NODE);
        }
    }
}

/// 缓存里的一条 LRU 记录：`(Arc<VecIndexCache>, 最后一次访问时刻)`。
type CacheSlot = (Arc<VecIndexCache>, Instant);

fn vector_cache_map() -> &'static Mutex<HashMap<PathBuf, CacheSlot>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheSlot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 每个根一把「加载锁」：缓存 miss 时只允许一个线程去 SQLite 加载，
/// 其余线程在同一把锁上等待，醒来后 double-check 缓存直接命中。
fn vector_cache_locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn root_load_lock(path: &Path) -> Arc<Mutex<()>> {
    let mut locks = match vector_cache_locks().lock() {
        Ok(locks) => locks,
        Err(poisoned) => poisoned.into_inner(),
    };
    Arc::clone(
        locks
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// LRU 淘汰：把 map 收缩到最多 `limit` 条，优先删除 `last_access` 最旧的条目。
///
/// 泛型化是为了单测能直接用 `HashMap<u32, (u32, Instant)>` 验证算法本身，
/// 不必构造完整的 `VecIndexCache`；生产路径用 `CacheSlot` 实例化。
fn evict_lru<K, V>(entries: &mut HashMap<K, (V, Instant)>, limit: usize)
where
    K: Clone + Eq + std::hash::Hash,
{
    while entries.len() > limit {
        let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, (_, last_access))| *last_access)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        entries.remove(&oldest);
    }
}

/// 显式作废某个根的向量缓存（`reindex` / 删除索引后调用）。
pub fn invalidate_vector_cache(root: &Path) {
    let path = semantic_index_path(root);
    if let Ok(mut cache) = vector_cache_map().lock() {
        cache.remove(&path);
    }
}

/// 测试用：按根统计真正发生过的「从 SQLite 重新加载向量缓存」次数。
/// 按根分开，避免并行测试互相污染；release 构建里只有空实现。
#[cfg(test)]
fn cache_load_counts() -> &'static Mutex<HashMap<PathBuf, u64>> {
    static COUNTS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn cache_loads(root: &Path) -> u64 {
    cache_load_counts()
        .lock()
        .ok()
        .and_then(|counts| counts.get(&semantic_index_path(root)).copied())
        .unwrap_or(0)
}

#[cfg(test)]
fn bump_cache_load(root: &Path) {
    if let Ok(mut counts) = cache_load_counts().lock() {
        let entry = counts.entry(semantic_index_path(root)).or_insert(0u64);
        *entry = entry.saturating_add(1);
    }
}

#[cfg(not(test))]
fn bump_cache_load(_root: &Path) {}

/// 测试钩子：给某个根的首次 SQLite 加载注入可控延迟。
///
/// 单飞（single-flight）单测需要让多个线程真正在「缓存 miss」窗口里重叠；
/// 只靠 SQLite 自身耗时不可靠。这里按根登记一个毫秒延迟，生产构建为空实现。
#[cfg(test)]
fn cache_load_delays() -> &'static Mutex<HashMap<PathBuf, u64>> {
    static DELAYS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    DELAYS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn set_cache_load_delay(root: &Path, delay_ms: u64) {
    let path = semantic_index_path(root);
    if let Ok(mut delays) = cache_load_delays().lock() {
        if delay_ms == 0 {
            delays.remove(&path);
        } else {
            delays.insert(path, delay_ms);
        }
    }
}

#[cfg(test)]
fn apply_cache_load_delay(path: &Path) {
    let delay = cache_load_delays()
        .lock()
        .ok()
        .and_then(|delays| delays.get(path).copied())
        .unwrap_or(0);
    if delay > 0 {
        std::thread::sleep(Duration::from_millis(delay));
    }
}

fn wal_path(path: &Path) -> PathBuf {
    let mut raw = path.as_os_str().to_os_string();
    raw.push("-wal");
    PathBuf::from(raw)
}

fn db_version(path: &Path) -> DbVersion {
    let main = file_version(path);
    let wal = file_version(&wal_path(path));
    (main.0, main.1, wal.0, wal.1)
}

fn source_kind_byte(source: Option<&str>) -> Option<u8> {
    match source {
        Some(value) if value.eq_ignore_ascii_case("memory") => Some(1),
        Some(value) if value.eq_ignore_ascii_case(SOURCE_KIND_IMAGE) => Some(2),
        Some(value) if value.eq_ignore_ascii_case("code") => Some(0),
        Some(_) => None,
        None => None,
    }
}

/// 数据库里的 `source_kind` 文本 → 紧凑 u8 编码（0 = code，1 = memory，2 = image）。
fn source_kind_code(source_kind: &str) -> u8 {
    if source_kind.eq_ignore_ascii_case("memory") {
        1
    } else if source_kind.eq_ignore_ascii_case(SOURCE_KIND_IMAGE) {
        2
    } else {
        0
    }
}

/// 从代码块正文里提取 ASCII 标识符（`snake_case` / `camelCase` 整词），
/// 去重、排序并截断。只用于建图，不进入查询热路径。
fn identifier_hashes(text: &str) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<u64>| {
        if run.len() >= 2 && run.chars().any(|ch| ch.is_ascii_alphabetic()) {
            out.push(fnv1a_64(run.as_bytes()));
        }
        run.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            run.push(ch.to_ascii_lowercase());
        } else {
            flush(&mut run, &mut out);
        }
    }
    flush(&mut run, &mut out);
    out.sort_unstable();
    out.dedup();
    if out.len() > GRAPH_MAX_IDENTIFIERS {
        out.truncate(GRAPH_MAX_IDENTIFIERS);
    }
    out
}

/// 符号名 → 哈希；只接受真正的标识符（`lines:1-2` / `handler#2` 这类切片标签返回 None）。
fn symbol_ident_hash(symbol: &str) -> Option<u64> {
    let lower = symbol.trim().to_ascii_lowercase();
    if lower.len() < 2
        || !lower
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        || !lower.chars().any(|ch| ch.is_ascii_alphabetic())
    {
        return None;
    }
    Some(fnv1a_64(lower.as_bytes()))
}

/// 文件 stem（小写、无扩展名）的哈希；太短的 stem（`a` / `db`）跳过，避免泛匹配。
fn path_stem_hash(path: &str) -> Option<u64> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.split('.').next().unwrap_or(file).to_ascii_lowercase();
    if stem.len() < 4 || !stem.chars().any(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    Some(fnv1a_64(stem.as_bytes()))
}

/// 图像文件的**文件名**（含扩展名、小写）哈希：`assets/tray_icon.png` → `tray_icon.png`。
///
/// 太短的（`a.png`）或无扩展名的返回 None，避免泛匹配。
fn file_name_hash(path: &str) -> Option<u64> {
    let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if file.len() < 5 || !file.contains('.') {
        return None;
    }
    Some(fnv1a_64(file.as_bytes()))
}

/// 直接从代码块正文里提取「以图像扩展名结尾的文件名」的哈希。
///
/// 只做字节扫描，零依赖：`src="./assets/tray_icon.png"` 会得到 `tray_icon.png`。
fn image_filename_hashes(text: &str) -> Vec<u64> {
    const ALLOWED: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789._-";
    let bytes = text.as_bytes();
    let mut out: Vec<u64> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, byte) in bytes.iter().enumerate() {
        let lower = byte.to_ascii_lowercase();
        if ALLOWED.contains(&lower) {
            if start.is_none() {
                start = Some(index);
            }
            continue;
        }
        if let Some(from) = start.take() {
            push_image_name_token(&bytes[from..index], &mut out);
        }
    }
    if let Some(from) = start {
        push_image_name_token(&bytes[from..], &mut out);
    }
    out.sort_unstable();
    out.dedup();
    if out.len() > GRAPH_MAX_IDENTIFIERS {
        out.truncate(GRAPH_MAX_IDENTIFIERS);
    }
    out
}

/// 单个词元（已只含 `[a-z0-9._-]`）→ 图像文件名哈希（仅当扩展名是图像）。
fn push_image_name_token(token: &[u8], out: &mut Vec<u64>) {
    let lower = token.to_ascii_lowercase();
    if lower.len() < 5 || !is_image_file_name(&lower) {
        return;
    }
    out.push(fnv1a_64(&lower));
}

/// 文件名（小写字节）是否以图像扩展名结尾。
fn is_image_file_name(name: &[u8]) -> bool {
    let Some(dot) = name.iter().rposition(|byte| *byte == b'.') else {
        return false;
    };
    let ext = &name[dot + 1..];
    IMAGE_EXTS
        .iter()
        .any(|item| item.as_bytes().eq_ignore_ascii_case(ext))
}

/// 在缓存加载时构建轻量稀疏双层邻接图：
///
///   · `same_file`：同一路径的相邻块双向连接；
///   · `calls` / `defines` / `imports`：正文标识符与其它块符号定义 / 文件 stem 匹配；
///   · `memory_link` / `semantic_nn`：`memory` 块在确定性候选窗口里的 top-M 近邻。
///
/// 所有边都会在建图末尾按亲和度排序、去重并截断，保证每节点 O(1) 出度。
fn build_adjacency_graph(
    entries: &[CachedChunkVec],
    identifiers: &[Vec<u64>],
    symbol_defs: &HashMap<u64, Vec<u32>>,
    file_stems: &HashMap<u64, Vec<u32>>,
    file_names: &HashMap<u64, Vec<u32>>,
    image_refs: &[Vec<u64>],
) -> AdjacencyGraph {
    let mut graph = AdjacencyGraph::new(entries.len());

    // ── same_file：按小写路径分组，连接相邻块（双方向） ──
    let mut by_path: HashMap<&str, Vec<u32>> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_path
            .entry(entry.path_lower.as_str())
            .or_default()
            .push(index as u32);
    }
    for group in by_path.values() {
        for pair in group.windows(2) {
            let left = pair[0] as usize;
            let right = pair[1] as usize;
            graph.push(left, right, EdgeKind::SameFile);
            graph.push(right, left, EdgeKind::SameFile);
        }
    }

    // ── calls / defines / imports：正文标识符 ↔ 符号定义 / 文件 stem ──
    for (index, ids) in identifiers.iter().enumerate() {
        for id in ids {
            if let Some(defs) = symbol_defs.get(id) {
                for &def in defs {
                    let def = def as usize;
                    if def == index {
                        continue;
                    }
                    graph.push(index, def, EdgeKind::Calls);
                    graph.push(def, index, EdgeKind::Defines);
                }
            }
            if let Some(targets) = file_stems.get(id) {
                for &target in targets {
                    let target = target as usize;
                    if target != index {
                        graph.push(index, target, EdgeKind::Imports);
                    }
                }
            }
        }
    }

    // ── image_ref：代码块正文里出现了已索引图像的文件名（双向） ──
    for (index, refs) in image_refs.iter().enumerate() {
        for hash in refs {
            let Some(targets) = file_names.get(hash) else {
                continue;
            };
            for &target in targets {
                let target = target as usize;
                if target == index {
                    continue;
                }
                graph.push(index, target, EdgeKind::ImageRef);
                graph.push(target, index, EdgeKind::ImageRef);
            }
        }
    }

    // ── memory_link / semantic_nn：memory 块的确定性 top-M 近邻 ──
    let n = entries.len();
    if n > 1 {
        let window = MEMORY_NN_WINDOW.min(n);
        let stride = (n / window).max(1);
        for (index, entry) in entries.iter().enumerate() {
            if entry.source_kind != 1 {
                continue;
            }
            let mut best: Vec<(f32, u32)> = Vec::with_capacity(window);
            for step in 1..=window {
                let candidate = (index + step * stride) % n;
                if candidate == index {
                    continue;
                }
                let other = &entries[candidate];
                let similarity = cosine_i8_slice(
                    &entry.data,
                    entry.norm_sq,
                    &other.data,
                    other.norm_sq,
                );
                if similarity > 0.0 {
                    best.push((similarity, candidate as u32));
                }
            }
            if best.len() > MEMORY_NN_M {
                best.select_nth_unstable_by(MEMORY_NN_M, |left, right| {
                    right
                        .0
                        .partial_cmp(&left.0)
                        .unwrap_or(Ordering::Equal)
                        .then_with(|| left.1.cmp(&right.1))
                });
                best.truncate(MEMORY_NN_M);
            }
            for (_, candidate) in best {
                let kind = if entries[candidate as usize].source_kind == 1 {
                    EdgeKind::MemoryLink
                } else {
                    EdgeKind::SemanticNN
                };
                graph.push(index, candidate as usize, kind);
                graph.push(candidate as usize, index, kind);
            }
        }
    }

    graph.finalize();
    graph
}

fn load_vector_cache(conn: &Connection, version: DbVersion) -> Result<VecIndexCache, String> {
    // `substr(content, 1, N)` 按字符切，天然落在 UTF-8 边界上；只取前 1k 字符，
    // 足够覆盖符号头 / 注释 / 主要标识符，同时把常驻内存压到最小。
    let sql = format!(
        "SELECT rowid, source_kind, model, dim, scale, vec_blob, path, symbol, \
         substr(content, 1, {BM25_CONTENT_CHARS}) FROM semantic_chunks"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| format!("准备向量缓存加载失败: {error}"))?;
    let mapped = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, Vec<u8>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .map_err(|error| format!("执行向量缓存加载失败: {error}"))?;
    let mut models: Vec<String> = Vec::new();
    let mut slots: HashMap<String, u8> = HashMap::new();
    let mut entries: Vec<CachedChunkVec> = Vec::new();
    let mut postings: HashMap<u64, Vec<(u32, u16)>> = HashMap::new();
    let mut doc_len: Vec<u16> = Vec::new();
    let mut total_len: u64 = 0;
    // 建图临时元数据：`identifiers` 与 entries 等长，只在本次加载生命周期内存在。
    let mut identifiers: Vec<Vec<u64>> = Vec::new();
    let mut symbol_defs: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut file_stems: HashMap<u64, Vec<u32>> = HashMap::new();
    // 图像文件名（带扩展名）哈希 -> 图像块；`image_refs` 是每个块正文里引用的图像名。
    let mut file_names: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut image_refs: Vec<Vec<u64>> = Vec::new();
    let mut chunk_index: HashMap<i64, u32> = HashMap::new();
    for row in mapped {
        let (chunk_id, source_kind, model, dim, scale, blob, path, symbol, content) =
            row.map_err(|error| format!("读取向量缓存失败: {error}"))?;
        if dim <= 0 || dim > i64::from(u16::MAX) || blob.len() != dim as usize {
            continue;
        }
        let slot = match slots.get(&model) {
            Some(slot) => *slot,
            None => {
                if models.len() >= usize::from(u8::MAX) {
                    continue;
                }
                let slot = models.len() as u8;
                models.push(model.clone());
                slots.insert(model, slot);
                slot
            }
        };
        let data: Vec<i8> = blob.iter().map(|byte| *byte as i8).collect();
        let norm_sq: i64 = data.iter().map(|value| i64::from(*value) * i64::from(*value)).sum();
        let doc_idx = entries.len() as u32;
        // path / symbol 的 3x 权重让「符号命中」稳定压过「正文里提了一次」。
        let mut tf: HashMap<u64, u16> = HashMap::new();
        let mut length: u32 = 0;
        bm25_collect_doc(&mut tf, &mut length, &path, BM25_META_TF_BOOST);
        bm25_collect_doc(&mut tf, &mut length, &symbol, BM25_META_TF_BOOST);
        bm25_collect_doc(&mut tf, &mut length, &content, 1);
        bm25_flush_doc(&mut postings, doc_idx, tf);
        let length = length.min(u32::from(u16::MAX)) as u16;
        doc_len.push(length);
        total_len += u64::from(length);
        chunk_index.insert(chunk_id, doc_idx);
        // 图元数据：符号定义、文件 stem、正文标识符。
        if let Some(hash) = symbol_ident_hash(&symbol) {
            let list = symbol_defs.entry(hash).or_default();
            if list.len() < GRAPH_MAX_DEFS_PER_SYMBOL {
                list.push(doc_idx);
            }
        }
        if let Some(hash) = path_stem_hash(&path) {
            file_stems.entry(hash).or_default().push(doc_idx);
        }
        // 每个块都登记自己的**文件名哈希**：`image` 块靠它做边目标，`code` 块靠它
        // 让「引用了同目录图像的源码」也能被双向找到。
        if let Some(hash) = file_name_hash(&path) {
            let list = file_names.entry(hash).or_default();
            if list.len() < GRAPH_MAX_DEFS_PER_SYMBOL {
                list.push(doc_idx);
            }
        }
        identifiers.push(identifier_hashes(&content));
        image_refs.push(if source_kind.eq_ignore_ascii_case("code") {
            image_filename_hashes(&content)
        } else {
            Vec::new()
        });
        entries.push(CachedChunkVec {
            chunk_id,
            source_kind: source_kind_code(&source_kind),
            model_slot: slot,
            scale: scale as f32,
            dim: dim as u16,
            norm_sq: norm_sq.clamp(0, i64::from(u32::MAX)) as u32,
            path_lower: path.to_lowercase(),
            data,
        });
    }
    let avg_dl = if entries.is_empty() {
        0.0
    } else {
        total_len as f32 / entries.len() as f32
    };
    let graph = build_adjacency_graph(
        &entries,
        &identifiers,
        &symbol_defs,
        &file_stems,
        &file_names,
        &image_refs,
    );
    drop(identifiers);
    Ok(VecIndexCache {
        version,
        models,
        entries,
        postings,
        doc_len,
        avg_dl,
        chunk_index,
        graph,
    })
}

/// 取（或懒加载）某个根的向量缓存。命中时只做两次 `metadata` 调用。
///
/// 缓存 miss 走「每根一把加载锁 + 锁内 double-check」的单飞路径：并发查询同一个
/// 冷根时只有第一个线程真正读 SQLite，其余线程醒来后直接命中同一份 `Arc`。
/// 插入时按 `Instant` 最后访问时间做 LRU，进程内最多 `MAX_CACHED_ROOTS` 个根。
fn vector_cache(root: &Path) -> Result<Arc<VecIndexCache>, String> {
    let path = semantic_index_path(root);
    let version = db_version(&path);
    if let Ok(mut cache) = vector_cache_map().lock() {
        if let Some((entry, last_access)) = cache.get_mut(&path) {
            if entry.version == version {
                *last_access = Instant::now();
                return Ok(Arc::clone(entry));
            }
        }
    }
    // 单飞：同一根只允许一个加载者；其它线程在此排队，醒来后 double-check。
    let load_lock = root_load_lock(&path);
    let _guard = load_lock
        .lock()
        .map_err(|_| "语义缓存加载锁中毒".to_string())?;
    // double-check：第一个加载者可能已经填好缓存。
    let version = db_version(&path);
    if let Ok(mut cache) = vector_cache_map().lock() {
        if let Some((entry, last_access)) = cache.get_mut(&path) {
            if entry.version == version {
                *last_access = Instant::now();
                return Ok(Arc::clone(entry));
            }
        }
    }
    #[cfg(test)]
    apply_cache_load_delay(&path);
    // 用只读连接加载：它不会跑 DDL / WAL pragma，也不改 `-wal`。
    let conn = open_store_readonly(root)?;
    let loaded = load_vector_cache(&conn, (0, 0, 0, 0))?;
    // 必须先关闭连接再读版本号：写连接关闭时的 checkpoint 会删除 `-wal`。
    drop(conn);
    let final_version = db_version(&path);
    let built = Arc::new(VecIndexCache {
        version: final_version,
        ..loaded
    });
    bump_cache_load(root);
    if let Ok(mut cache) = vector_cache_map().lock() {
        // 先腾出位置再插入：LRU 按最后一次访问时间淘汰最旧根。
        evict_lru(&mut cache, MAX_CACHED_ROOTS.saturating_sub(1));
        cache.insert(path, (Arc::clone(&built), Instant::now()));
    }
    Ok(built)
}

/// 纯整数点积的 int8 余弦相似度（两侧范数由调用方预计算）。
fn cosine_i8_slice(query: &[i8], query_norm_sq: u32, vector: &[i8], vector_norm_sq: u32) -> f32 {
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
fn score_cached(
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
fn bm25_cmp(cache: &VecIndexCache, left: &(usize, f32), right: &(usize, f32)) -> Ordering {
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
fn bm25_search_ram(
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

// ── Typed Spreading Activation / 墨滴扩散 ────────────────────────────

/// 查询锚点向量（按模型槽位分开）：方向门控需要「原始查询向量」。
struct QueryAnchor {
    data: Vec<i8>,
    dim: usize,
    norm_sq: u32,
}

/// 把查询期各后端的向量按 `VecIndexCache::models` 槽位索引，供扩散门控使用。
fn collect_anchors(
    cache: &VecIndexCache,
    query_vectors: &[(String, QuantizedVec)],
) -> HashMap<u8, QueryAnchor> {
    let mut out: HashMap<u8, QueryAnchor> = HashMap::new();
    for (model, vector) in query_vectors {
        let Some(slot) = cache.models.iter().position(|candidate| candidate == model) else {
            continue;
        };
        let norm_sq: i64 = vector
            .data
            .iter()
            .map(|value| i64::from(*value) * i64::from(*value))
            .sum();
        out.entry(slot as u8).or_insert_with(|| QueryAnchor {
            data: vector.data.clone(),
            dim: vector.dim,
            norm_sq: norm_sq.clamp(0, i64::from(u32::MAX)) as u32,
        });
    }
    out
}

/// 扩散跳数：默认 2，可经 `LUNAC_SEMANTIC_DIFFUSION_HOPS` 调到 0~3。
///
/// `0` 是 A/B 对照用的「关闭扩散」档：`hybrid_search` 会直接跳过
/// [`spread_activation`]，纯走 BM25 + 向量 RRF；其余取值夹在 `0..=DIFFUSION_MAX_HOPS`。
fn diffusion_hops() -> usize {
    parse_diffusion_hops(std::env::var("LUNAC_SEMANTIC_DIFFUSION_HOPS").ok().as_deref())
}

/// 纯解析 `LUNAC_SEMANTIC_DIFFUSION_HOPS` 的取值（抽出来便于无环境变量竞态的单测）。
fn parse_diffusion_hops(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|hops| hops.min(DIFFUSION_MAX_HOPS))
        .unwrap_or(DIFFUSION_DEFAULT_HOPS)
}

/// 方向惯性门控：`max(0, cos(vec_v, λ·vec_q + (1-λ)·vec_u))`。
///
/// 量化向量已 L2 归一化，故用 int8 点积算两项余弦再做加权平均即近似原式；
/// 跨模型（不同 embedding 空间）无法比较时退回 1.0，完全交给边类型亲和度门控。
fn directional_gate(
    cache: &VecIndexCache,
    from: usize,
    to: usize,
    anchors: &HashMap<u8, QueryAnchor>,
) -> f32 {
    let Some(from_entry) = cache.entries.get(from) else {
        return 0.0;
    };
    let Some(to_entry) = cache.entries.get(to) else {
        return 0.0;
    };
    let anchor = anchors
        .get(&to_entry.model_slot)
        .filter(|anchor| anchor.dim == usize::from(to_entry.dim));
    let cos_query = anchor.map(|anchor| {
        cosine_i8_slice(
            &anchor.data,
            anchor.norm_sq,
            &to_entry.data,
            to_entry.norm_sq,
        )
    });
    let same_space =
        from_entry.model_slot == to_entry.model_slot && from_entry.dim == to_entry.dim;
    let cos_source = if same_space {
        Some(cosine_i8_slice(
            &from_entry.data,
            from_entry.norm_sq,
            &to_entry.data,
            to_entry.norm_sq,
        ))
    } else {
        None
    };
    match (cos_query, cos_source) {
        // 两侧都在同一 embedding 空间：按定义算 `cos(vec_v, λ·vec_q + (1-λ)·vec_u)`。
        // 注意归一化因子 |λq + (1-λ)u| 不能省：省掉会把门控压成“两个余弦的
        // 加权平均”，比定义式严格偏小，真种子边会被误剪。
        (Some(cos_query), Some(cos_source)) => {
            let lambda = DIFFUSION_QUERY_WEIGHT;
            let other = 1.0 - lambda;
            let anchor = anchor.expect("cos_query implies an anchor");
            let cos_pair = if same_space {
                cosine_i8_slice(
                    &anchor.data,
                    anchor.norm_sq,
                    &from_entry.data,
                    from_entry.norm_sq,
                )
            } else {
                0.0
            };
            let blended_norm_sq =
                lambda * lambda + other * other + 2.0 * lambda * other * cos_pair;
            let blended_norm = blended_norm_sq.max(1e-3).sqrt();
            ((lambda * cos_query + other * cos_source) / blended_norm).clamp(0.0, 1.0)
        }
        // 只有一侧可用（跨模型 / 缺锚点）：退回该侧余弦，等价于对应退化式。
        (Some(cos_query), None) => cos_query.clamp(0.0, 1.0),
        (None, Some(cos_source)) => cos_source.clamp(0.0, 1.0),
        (None, None) => 1.0,
    }
}

/// 从 RRF 融合结果取 top-N 作为种子能量，沿类型门控的稀疏图扩散（默认 2 跳）。
///
/// 返回 `(entry 下标, 累计扩散能量)` 与本次扩散耗时（毫秒）。种子本身不计入
/// 返回值（融合阶段单独保留种子分数），只累计真正「被邻居带进来」的能量。
fn spread_activation(
    cache: &VecIndexCache,
    fused: &[(i64, f32)],
    anchors: &HashMap<u8, QueryAnchor>,
) -> (Vec<(u32, f32)>, f64) {
    let started = Instant::now();
    let len = cache.entries.len();
    if len == 0 || fused.is_empty() {
        return (Vec::new(), started.elapsed().as_secs_f64() * 1000.0);
    }
    let max_seed = fused
        .iter()
        .take(DIFFUSION_SEED_COUNT)
        .map(|(_, score)| *score)
        .fold(0.0f32, f32::max);
    if !max_seed.is_finite() || max_seed <= 0.0 {
        return (Vec::new(), started.elapsed().as_secs_f64() * 1000.0);
    }
    let mut energy = vec![0.0f32; len];
    let mut active: Vec<u32> = Vec::with_capacity(DIFFUSION_SEED_COUNT);
    for (chunk_id, score) in fused.iter().take(DIFFUSION_SEED_COUNT) {
        let Some(&index) = cache.chunk_index.get(chunk_id) else {
            continue;
        };
        let seed = (*score / max_seed).clamp(0.0, 1.0);
        if seed < DIFFUSION_EPSILON {
            continue;
        }
        let index = index as usize;
        if energy[index] == 0.0 {
            active.push(index as u32);
        }
        energy[index] = energy[index].max(seed);
    }
    if active.is_empty() {
        return (Vec::new(), started.elapsed().as_secs_f64() * 1000.0);
    }

    let mut diffused = vec![0.0f32; len];
    let hops = diffusion_hops();
    for hop in 1..=hops {
        let decay = DIFFUSION_ALPHA.powi(hop as i32);
        let mut next = vec![0.0f32; len];
        let mut next_active: Vec<u32> = Vec::new();
        for &from in &active {
            let from = from as usize;
            let source_energy = energy[from];
            if source_energy < DIFFUSION_EPSILON {
                continue;
            }
            let Some(edges) = cache.graph.edges.get(from) else {
                continue;
            };
            for edge in edges {
                let to = edge.to as usize;
                if to >= len {
                    continue;
                }
                // `image_ref` 是源码里**字面写出**的文件名引用（已核实事实），不是
                // 语义推测；图像块的 n-gram 向量与代码查询本就无关，方向门控会把
                // 它一律剪掉，所以这类边不过方向门控（仍受亲和度 / ε / β 约束）。
                let gate = if edge.kind == EdgeKind::ImageRef {
                    1.0
                } else {
                    directional_gate(cache, from, to, anchors)
                };
                if gate <= 0.0 {
                    continue;
                }
                let contribution = source_energy * decay * edge.kind.affinity() * gate;
                if contribution < DIFFUSION_EPSILON {
                    continue;
                }
                if next[to] == 0.0 {
                    next_active.push(to as u32);
                }
                next[to] += contribution;
            }
        }
        if next_active.is_empty() {
            break;
        }
        for &to in &next_active {
            let to = to as usize;
            if next[to] >= DIFFUSION_EPSILON {
                // 单节点能量封顶 1.0，保证扩散永远不能压过最强种子。
                diffused[to] = (diffused[to] + next[to]).min(1.0);
            }
        }
        energy = next;
        active = next_active;
    }

    let out: Vec<(u32, f32)> = diffused
        .into_iter()
        .enumerate()
        .filter(|(_, value)| *value >= DIFFUSION_EPSILON)
        .map(|(index, value)| (index as u32, value))
        .collect();
    (out, started.elapsed().as_secs_f64() * 1000.0)
}

/// 融合种子分数与扩散能量：种子按最强种子归一化，扩散节点叠加自身能量。
///
/// 来源过滤在最终名单上再执行一次 —— 扩散可能跨 `code ↔ memory` 边传播，
/// 但用户显式指定 `source` 时结果必须仍然只包含该来源。
fn combine_seed_and_diffusion(
    cache: &VecIndexCache,
    fused: &[(i64, f32)],
    diffused: &[(u32, f32)],
    source: Option<&str>,
    limit: usize,
) -> Vec<(i64, f32)> {
    let max_seed = fused.iter().map(|(_, score)| *score).fold(0.0f32, f32::max);
    let mut scores: HashMap<i64, f32> = HashMap::with_capacity(fused.len() + diffused.len());
    if max_seed > 0.0 {
        for (chunk_id, score) in fused {
            *scores.entry(*chunk_id).or_insert(0.0) += (score / max_seed).clamp(0.0, 1.0);
        }
    } else {
        for (chunk_id, _) in fused {
            scores.entry(*chunk_id).or_insert(0.0);
        }
    }
    for (index, value) in diffused {
        if let Some(entry) = cache.entries.get(*index as usize) {
            // 扩散能量阻尼后叠加：β 防止 2 跳邻居压过原本精确命中的 Top-1 种子。
            *scores.entry(entry.chunk_id).or_insert(0.0) +=
                DIFFUSION_FUSION_BETA * value.min(1.0);
        }
    }
    let filter = source_kind_byte(source);
    let mut ranked: Vec<(i64, f32)> = scores
        .into_iter()
        .filter(|(chunk_id, _)| {
            let Some(index) = cache.chunk_index.get(chunk_id) else {
                return false;
            };
            let entry = &cache.entries[*index as usize];
            filter.map(|kind| entry.source_kind == kind).unwrap_or(true)
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    ranked.truncate(limit);
    ranked
}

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

fn rank_map<I: Iterator<Item = i64>>(ids: I) -> HashMap<i64, usize> {
    let mut map: HashMap<i64, usize> = HashMap::new();
    for (index, id) in ids.enumerate() {
        map.entry(id).or_insert(index + 1);
    }
    map
}

/// 只回查最终 top-N 的元数据：`WHERE rowid IN (?, ?, ...)`。
fn load_hits(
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

fn snippet(text: &str) -> String {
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
fn expand_query(query: &str) -> String {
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

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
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

/// 实机门禁用的评测集：真实高频、口语化、不含精确函数名的查询。
const EVAL_CASES: &[(&str, &str)] = &[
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

    fn normalized_source(&self) -> Option<&str> {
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

fn run_eval_benchmark_cases(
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
fn eval_scaffolding_of(path: &str) -> Option<&'static str> {
    let lower = path.replace('\\', "/").to_lowercase();
    if lower.ends_with("semantic_index.rs") {
        Some("semantic_index")
    } else if lower.ends_with("embed_backends.rs") {
        Some("embed_backends")
    } else {
        None
    }
}

fn hit_matches(hit: &SearchHit, expected: &str) -> bool {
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
// ── 测试 ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "lunac-semantic-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }

    /// 写一个最小合法 PNG（仅签名 + IHDR，宽高写在 16..24），供图像索引单测用。
    fn write_png(root: &Path, rel: &str, width: u32, height: u32) -> PathBuf {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        let mut bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.extend_from_slice(&[0, 0, 0, 13]);
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        fs::write(&path, &bytes).expect("write png fixture");
        path
    }

    #[test]
    fn ast_chunking_uses_symbol_boundaries_for_rust_and_ts() {
        let root = temp_dir("ast");
        let rust = write_file(
            &root,
            "src/audio.rs",
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复\n    let rate = 48_000;\n    let _ = rate;\n}\n\npub struct AudioState {\n    pub rate: u32,\n}\n",
        );
        let ts = write_file(
            &root,
            "src/window.ts",
            "export function stepTrack(id: string) {\n  return id.trim();\n}\n\nexport class MusicWindow {\n  stepTrack() {\n    return 1;\n  }\n}\n",
        );

        let rust_chunks = chunk_source_file(&rust, "src/audio.rs").expect("rust chunks");
        let rust_symbols: Vec<&str> = rust_chunks.iter().map(|c| c.symbol.as_str()).collect();
        assert!(
            rust_symbols.contains(&"recover_audio_device"),
            "{rust_symbols:?}"
        );
        assert!(rust_symbols.contains(&"AudioState"), "{rust_symbols:?}");
        let recover = rust_chunks
            .iter()
            .find(|chunk| chunk.symbol == "recover_audio_device")
            .expect("recover chunk");
        assert_eq!(recover.start_line, 1);
        assert_eq!(recover.end_line, 5);
        assert!(recover.content.contains("虚拟声卡提权报错修复"));
        assert!(
            !recover.content.contains("AudioState"),
            "AST 切片不能串到下一个符号"
        );

        let ts_chunks = chunk_source_file(&ts, "src/window.ts").expect("ts chunks");
        let ts_symbols: Vec<&str> = ts_chunks.iter().map(|c| c.symbol.as_str()).collect();
        assert!(ts_symbols.contains(&"stepTrack"), "{ts_symbols:?}");
        assert!(ts_symbols.contains(&"MusicWindow"), "{ts_symbols:?}");
        // 非 AST 语言必须回退行窗口，而不是直接丢弃。
        let text = write_file(&root, "notes.md", "# 记录\n\n- 音频防爆音平滑\n");
        let text_chunks = chunk_source_file(&text, "notes.md").expect("text chunks");
        assert_eq!(text_chunks.len(), 1);
        assert!(text_chunks[0].symbol.starts_with("lines:"));
        let _ = fs::remove_dir_all(&root);
    }

    fn has_bm25_term(tokens: &[u64], term: &str) -> bool {
        tokens.contains(&fnv1a_64(term.as_bytes()))
    }

    #[test]
    fn bm25_tokenizer_splits_camel_snake_and_cjk_bigrams() {
        let camel = bm25_tokenize("createLogonTask");
        assert!(has_bm25_term(&camel, "createlogontask"), "{camel:?}");
        assert!(has_bm25_term(&camel, "create"), "{camel:?}");
        assert!(has_bm25_term(&camel, "logon"), "{camel:?}");
        assert!(has_bm25_term(&camel, "task"), "{camel:?}");

        let snake = bm25_tokenize("auto_start");
        assert!(has_bm25_term(&snake, "auto_start"), "{snake:?}");
        assert!(has_bm25_term(&snake, "auto"), "{snake:?}");
        assert!(has_bm25_term(&snake, "start"), "{snake:?}");

        let cjk = bm25_tokenize("虚拟声卡");
        assert!(has_bm25_term(&cjk, "虚拟"), "{cjk:?}");
        assert!(has_bm25_term(&cjk, "拟声"), "{cjk:?}");
        assert!(has_bm25_term(&cjk, "声卡"), "{cjk:?}");
        // 孤立单字 CJK 也要可索引。
        assert!(has_bm25_term(&bm25_tokenize("音"), "音"));
        // 纯分隔符不产生任何 term。
        assert!(bm25_tokenize("   ---  ").is_empty());
    }

    #[test]
    fn bm25_metadata_boost_ranks_symbol_hits_above_body_mentions() {
        let root = temp_dir("bm25-boost");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/symbol_hit.rs",
            "pub fn logon_task_impl() {\n    let _ = 1;\n}\n",
        );
        write_file(
            &workspace,
            "src/body_hit.rs",
            "pub fn unrelated_body() {\n    // logon task 只在正文里提了一次\n}\n",
        );
        index_workspace(&root, &workspace).expect("index workspace");

        let cache = vector_cache(&root).expect("vector cache");
        let hits = bm25_search_ram(&cache, "logon task", None, 5);
        assert!(hits.len() >= 2, "两条块都必须被召回: {hits:?}");

        let conn = open_store(&root).expect("store");
        let symbol_rowid: i64 = conn
            .query_row(
                "SELECT rowid FROM semantic_chunks WHERE symbol = 'logon_task_impl'",
                [],
                |row| row.get(0),
            )
            .expect("symbol rowid");
        let body_rowid: i64 = conn
            .query_row(
                "SELECT rowid FROM semantic_chunks WHERE symbol = 'unrelated_body'",
                [],
                |row| row.get(0),
            )
            .expect("body rowid");
        assert_eq!(hits[0], symbol_rowid, "symbol 3x 加权必须排第一: {hits:?}");
        let symbol_pos = hits.iter().position(|id| *id == symbol_rowid).unwrap();
        let body_pos = hits.iter().position(|id| *id == body_rowid).unwrap();
        assert!(symbol_pos < body_pos, "{hits:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn incremental_index_skips_unchanged_files_by_mtime() {
        let root = temp_dir("incremental");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let file = write_file(
            &workspace,
            "src/lib.rs",
            "pub fn alpha() {\n    let _ = 1;\n}\n",
        );

        let first = index_workspace(&root, &workspace).expect("first index");
        assert_eq!(first.files_indexed, 1);
        assert!(first.chunks_indexed >= 1);

        let second = index_workspace(&root, &workspace).expect("second index");
        assert_eq!(second.files_indexed, 0, "未修改文件必须跳过");
        assert_eq!(second.chunks_indexed, 0);
        assert!(second.files_skipped >= 1);

        // mtime 是秒级口径，等一秒再改，确保增量分支真的被触发。
        std::thread::sleep(Duration::from_millis(1_100));
        fs::write(
            &file,
            "pub fn alpha() {\n    let _ = 1;\n}\n\npub fn beta() {\n    let _ = 2;\n}\n",
        )
        .expect("modify fixture");
        let third = index_workspace(&root, &workspace).expect("third index");
        assert_eq!(third.files_indexed, 1);
        assert_eq!(third.chunks_indexed, 2, "修改后应重建该文件的全部符号块");

        let conn = Connection::open(semantic_index_path(&root)).expect("open store");
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM semantic_chunks WHERE path = 'src/lib.rs'",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(count, 2, "旧分块必须被替换，不能重复堆叠");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_first_sha256_verification_hit_miss_corrupt() {
        let miss_root = temp_dir("probe-miss");
        let miss = probe_embedding_model(&miss_root);
        assert!(!miss.model_loaded);
        assert!(!miss.model_cache_hit);
        assert_eq!(miss.model_id, mind_embed::BUILTIN_MODEL);

        let hit_root = temp_dir("probe-hit");
        let model_dir = crate::paths::embedding_models_dir(&hit_root);
        fs::create_dir_all(&model_dir).expect("model dir");
        let weights = model_dir.join("model.bin");
        fs::write(&weights, b"deterministic-embedding-weights").expect("weights");
        let digest = sha256_file(&weights).expect("sha");
        fs::write(
            model_dir.join("manifest.json"),
            serde_json::to_string(&json!({
                "model_id": "bge-small-zh-v1.5-i8",
                "file": "model.bin",
                "sha256": digest,
                "dim": 512,
            }))
            .expect("manifest json"),
        )
        .expect("manifest");
        let hit = probe_embedding_model(&hit_root);
        assert!(hit.model_loaded, "{hit:?}");
        assert!(hit.model_cache_hit, "{hit:?}");
        assert_eq!(hit.model_id, "bge-small-zh-v1.5-i8");

        // 命中后权重被截断 / 改写：进程内缓存必须按权重版本立即失效。
        fs::write(&weights, b"corrupt").expect("corrupt weights");
        let after_corruption = probe_embedding_model(&hit_root);
        assert!(!after_corruption.model_loaded, "{after_corruption:?}");
        assert!(!after_corruption.model_cache_hit, "{after_corruption:?}");
        fs::write(&weights, b"deterministic-embedding-weights").expect("restore weights");
        let restored = probe_embedding_model(&hit_root);
        assert!(restored.model_loaded, "{restored:?}");
        assert!(restored.model_cache_hit, "{restored:?}");

        let corrupt_root = temp_dir("probe-corrupt");
        let corrupt_dir = crate::paths::embedding_models_dir(&corrupt_root);
        fs::create_dir_all(&corrupt_dir).expect("model dir");
        fs::write(corrupt_dir.join("model.bin"), b"corrupted").expect("weights");
        fs::write(
            corrupt_dir.join("manifest.json"),
            serde_json::to_string(&json!({
                "model_id": "bge-small-zh-v1.5-i8",
                "file": "model.bin",
                "sha256": "0".repeat(64),
                "dim": 512,
            }))
            .expect("manifest json"),
        )
        .expect("manifest");
        let corrupt = probe_embedding_model(&corrupt_root);
        assert!(!corrupt.model_loaded, "{corrupt:?}");
        assert!(!corrupt.model_cache_hit, "{corrupt:?}");
        assert_eq!(corrupt.model_id, mind_embed::BUILTIN_MODEL);
        let _ = fs::remove_dir_all(&miss_root);
        let _ = fs::remove_dir_all(&hit_root);
        let _ = fs::remove_dir_all(&corrupt_root);
    }

    #[test]
    fn chinese_natural_language_query_prefers_hybrid() {
        let root = temp_dir("chinese");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复：启动时检测 audiodg 许可并降级采样率，避免爆音。\n    let rate = 48_000;\n    let _ = rate;\n}\n",
        );
        write_file(
            &workspace,
            "src/music.rs",
            "pub fn list_tracks() {\n    // 扫描本地音乐目录\n}\n",
        );
        index_workspace(&root, &workspace).expect("index workspace");

        // 口语化查询与源码字面完全不重合（注意正文用「许可」而不是查询里的「权限」，
        // 否则 bigram BM25 的纯关键词路也会因为共享 bigram 而命中）。
        let query = "声音设备权限失败怎么办";
        let keyword = keyword_search(&root, query, 5, Some("code")).expect("keyword");
        let hybrid = hybrid_search(&root, query, 5, Some("code")).expect("hybrid");
        assert!(
            keyword.is_empty(),
            "纯关键词不应命中字面不重合的代码块: {keyword:?}"
        );
        assert!(!hybrid.is_empty(), "Hybrid 必须通过同义词扩展召回");
        let target = hybrid
            .iter()
            .find(|hit| hit.symbol == "recover_audio_device")
            .expect("hybrid 应召回虚拟声卡提权块");
        assert!(target.rrf_score > 0.0);
        assert!(target.bm25_rank.is_some() || target.vec_rank.is_some());
        assert!(
            target.vec_rank.is_some() || target.bm25_rank.is_some(),
            "至少一路排名必须非空"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hybrid_query_latency_under_sixty_ms() {
        let root = temp_dir("latency");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        for index in 0..20 {
            write_file(
                &workspace,
                &format!("src/module_{index}.rs"),
                &format!(
                    "pub fn handler_{index}(value: u32) -> u32 {{\n    // 音频防爆音平滑与向量检索 {index}\n    value + {index}\n}}\n"
                ),
            );
        }
        index_workspace(&root, &workspace).expect("index workspace");

        // 预热一次（建表 / 打开连接），随后按 M4 门禁测 5 次。
        let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("warmup");
        let mut latencies = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            let hits = hybrid_search(&root, "音频防爆音平滑向量检索", 5, None).expect("query");
            latencies.push(started.elapsed().as_secs_f64() * 1000.0);
            assert!(!hits.is_empty());
        }
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        let p95 = percentile_sorted(&latencies, 0.95);
        assert!(p95 < 60.0, "查询 P95 必须 < 60 ms，实际 {p95:.2} ms");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mind_memories_are_indexed_and_searchable() {
        let root = temp_dir("memory");
        let state_dir = crate::paths::library_dir(&root);
        fs::create_dir_all(&state_dir).expect("state dir");
        let mind_path = crate::library::db_path(&root);
        {
            let conn = Connection::open(&mind_path).expect("mind db");
            conn.execute_batch(
                "CREATE TABLE mind_nodes (
                    id TEXT PRIMARY KEY, kind TEXT NOT NULL, scope TEXT NOT NULL,
                    title TEXT NOT NULL, body TEXT NOT NULL,
                    effect_class TEXT NOT NULL, tau_hours REAL NOT NULL,
                    surprise REAL NOT NULL, confidence REAL NOT NULL,
                    hit_count INTEGER NOT NULL, promoted INTEGER NOT NULL,
                    created_ms INTEGER NOT NULL, last_hit_ms INTEGER NOT NULL
                );",
            )
            .expect("mind schema");
            conn.execute(
                "INSERT INTO mind_nodes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    "episode:audio-1",
                    "episode",
                    "ai",
                    "虚拟声卡提权修复",
                    "上次通过降级采样率并重启 audiodg 解决了音频设备权限失败。",
                    "read_only",
                    168.0,
                    0.9,
                    0.8,
                    3,
                    1,
                    1_700_000_000_000i64,
                    1_700_000_100_000i64,
                ],
            )
            .expect("insert node");
        }

        let report = index_mind_memories(&root).expect("index memories");
        assert_eq!(report.chunks_indexed, 1);
        let hits = hybrid_search(&root, "音频设备权限失败怎么修", 5, Some("memory"))
            .expect("memory search");
        assert!(!hits.is_empty(), "长期记忆必须能被自然语言召回");
        assert_eq!(hits[0].source_kind, "memory");
        assert!(hits[0].path.starts_with("mind://episode:audio-1"));

        // 第二轮必须走 mtime 增量跳过。
        let again = index_mind_memories(&root).expect("index memories again");
        assert_eq!(again.chunks_indexed, 0);
        assert!(again.files_skipped >= 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fallback_is_recorded_and_query_expansion_covers_synonyms() {
        let expanded = expand_query("声音设备权限失败");
        assert!(expanded.contains("虚拟声卡"), "{expanded}");
        assert!(expanded.contains("提权报错"), "{expanded}");
        assert!(expanded.contains("audiodg"), "{expanded}");

        let root = temp_dir("fallback");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/main.rs",
            "pub fn main() {\n    // plain entry\n}\n",
        );
        index_workspace(&root, &workspace).expect("index");
        let before = metrics(&root).fallback_to_bm25_count;
        let _ = hybrid_search(&root, "plain entry", 3, None).expect("search");
        let after = metrics(&root).fallback_to_bm25_count;
        assert!(after > before, "无外部模型时必须记录一次 BM25 降级");
        assert!(!metrics(&root).model_loaded);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn benchmark_helper_reports_keyword_vs_hybrid_recall() {
        let root = temp_dir("benchmark");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复，音频防爆音平滑\n}\n",
        );
        write_file(
            &workspace,
            "src/mind.rs",
            "pub fn mind_recall_entry() {\n    // 长期记忆检索入口\n}\n",
        );
        let report = run_eval_benchmark(&root, &workspace).expect("benchmark");
        assert_eq!(report["ok"], true);
        assert!(report["cases"].as_array().map(Vec::len).unwrap_or(0) >= 5);
        assert!(report["hybrid_top5_recall"].as_f64().unwrap_or(0.0) >= 0.0);
        let p95 = report["query_latency_p95_ms"].as_f64().unwrap_or(0.0);
        assert!(p95 < 60.0, "benchmark P95 必须 < 60 ms，实际 {p95}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vector_cache_is_loaded_once_and_refreshed_after_reindex() {
        let root = temp_dir("vec-cache");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 v1\n}\n",
        );
        index_workspace(&root, &workspace).expect("first index");
        // 第一次查询触发缓存加载。
        let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("first search");
        let db_path = semantic_index_path(&root);
        let cached_rows = vector_cache_map()
            .lock()
            .expect("cache")
            .get(&db_path)
            .map(|entry| entry.0.entries.len())
            .unwrap_or(0);
        assert!(cached_rows >= 1, "首次查询必须把向量装满进程内缓存");

        // 第二次查询：缓存版本命中，不再回 SQLite 读 vec_blob。
        let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("second search");
        let again = vector_cache_map()
            .lock()
            .expect("cache")
            .get(&db_path)
            .map(|entry| entry.0.entries.len())
            .unwrap_or(0);
        assert_eq!(again, cached_rows);

        // 改写文件后 reindex 必须显式失效并重建缓存，检索到新内容。
        std::thread::sleep(Duration::from_millis(1_100));
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 v2 freshly rebuilt marker\n}\n",
        );
        reindex(&root, &workspace).expect("reindex");
        let hits = hybrid_search(&root, "freshly rebuilt marker", 5, None).expect("search after");
        assert!(
            hits.iter().any(|hit| hit.snippet.contains("freshly")),
            "reindex 后必须命中新内容: {hits:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_hybrid_search_hits_vector_cache_without_reloading() {
        let root = temp_dir("warm-vec-cache");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 warm cache marker\n}\n",
        );
        index_workspace(&root, &workspace).expect("index");
        assert_eq!(cache_loads(&root), 0, "建库阶段不应加载向量缓存");

        // 第一次查询：缓存未命中，从 SQLite 加载一次。
        let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("first search");
        assert_eq!(cache_loads(&root), 1, "首次查询必须且只能加载一次");

        // 后续 5 次热查询必须 100% 命中 RAM 缓存，版本号不能被读连接的 WAL 改动打穿。
        for round in 0..5 {
            let hits = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("warm search");
            assert!(!hits.is_empty(), "第 {round} 次热查询必须有命中");
            assert_eq!(
                cache_loads(&root),
                1,
                "热查询必须命中缓存，第 {round} 次不能重新加载"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lru_cache_evicts_least_recently_used_roots() {
        let now = Instant::now();
        let mut map: HashMap<u32, (u32, Instant)> = HashMap::new();
        for index in 0..(MAX_CACHED_ROOTS_LIMIT as u32 + 2) {
            // index 越大越新：0 最旧，5 最新。
            map.insert(
                index,
                (index, now - Duration::from_secs(100 - u64::from(index))),
            );
        }
        evict_lru(&mut map, MAX_CACHED_ROOTS_LIMIT);
        assert_eq!(map.len(), MAX_CACHED_ROOTS_LIMIT);
        assert!(!map.contains_key(&0), "最旧根必须被淘汰");
        assert!(!map.contains_key(&1), "第二旧根必须被淘汰");
        assert!(map.contains_key(&2) && map.contains_key(&5));

        // 触碰 2 之后它必须被“救活”，下一轮淘汰换成 3。
        if let Some(entry) = map.get_mut(&2) {
            entry.1 = now;
        }
        map.insert(6, (6, now - Duration::from_secs(1)));
        evict_lru(&mut map, MAX_CACHED_ROOTS_LIMIT);
        assert!(map.contains_key(&2), "刚访问过的根不能被淘汰");
        assert!(!map.contains_key(&3), "淘汰应转移到当前最旧根");
        assert_eq!(map.len(), MAX_CACHED_ROOTS_LIMIT);
    }

    #[test]
    fn concurrent_cache_miss_loads_sqlite_once() {
        let root = temp_dir("single-flight");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 single flight\n}\n",
        );
        index_workspace(&root, &workspace).expect("index");
        assert_eq!(cache_loads(&root), 0, "建库阶段不加载向量缓存");

        // 注入可控延迟，让 8 个线程真正在冷缓存窗口里重叠。
        set_cache_load_delay(&root, 150);
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let root = root.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let hits = hybrid_search(&root, "音频防爆音平滑", 3, None).expect("search");
                assert!(!hits.is_empty());
            }));
        }
        for handle in handles {
            handle.join().expect("worker thread");
        }
        set_cache_load_delay(&root, 0);
        assert_eq!(
            cache_loads(&root),
            1,
            "并发冷查询必须单飞：只能有一个线程真正读 SQLite"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// A/B 对照开关：`LUNAC_SEMANTIC_DIFFUSION_HOPS=0` 必须被接受为「关闭扩散」，
    /// 非法值退回默认 2，超过上限夹到 3。
    ///
    /// 这里只测纯解析函数、不真的写进程环境变量：单测并行跑，`set_var` 会与
    /// `spreading_activation_pulls_called_symbol_from_another_file` 等用例互相干扰。
    /// 真实 `hybrid_search` 在 hops=0 时跳过扩散由 `tests/ink_diffusion_ab.rs` 实机覆盖。
    #[test]
    fn diffusion_hops_switch_accepts_zero_and_clamps_upper_bound() {
        assert_eq!(parse_diffusion_hops(None), DIFFUSION_DEFAULT_HOPS);
        assert_eq!(parse_diffusion_hops(Some("0")), 0);
        assert_eq!(parse_diffusion_hops(Some(" 1 ")), 1);
        assert_eq!(parse_diffusion_hops(Some("2")), 2);
        assert_eq!(parse_diffusion_hops(Some("3")), 3);
        assert_eq!(parse_diffusion_hops(Some("9")), DIFFUSION_MAX_HOPS);
        assert_eq!(parse_diffusion_hops(Some("abc")), DIFFUSION_DEFAULT_HOPS);
        assert_eq!(parse_diffusion_hops(Some("-1")), DIFFUSION_DEFAULT_HOPS);
    }

    /// 多跳扩散：查询只命中 `entry.rs`；`entry.rs` 调用 `worker.rs` 里定义的
    /// `process_payload`，两文件不共享查询关键词。墨滴扩散必须把 worker 带进 top 结果。
    #[test]
    fn spreading_activation_pulls_called_symbol_from_another_file() {
        let root = temp_dir("diffusion");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/entry.rs",
            "pub fn handle_request() {\n    // 音频防爆音平滑入口\n    process_payload(); process_payload(); process_payload();\n}\n",
        );
        write_file(
            &workspace,
            "src/worker.rs",
            "pub fn process_payload() {\n    let value = 42;\n    let _ = value;\n}\n",
        );
        write_file(
            &workspace,
            "src/unrelated.rs",
            "pub fn unrelated_helper() {\n    let value = 7;\n    let _ = value;\n}\n",
        );
        index_workspace(&root, &workspace).expect("index");

        let query = "音频防爆音平滑";
        let keyword = keyword_search(&root, query, 5, Some("code")).expect("keyword");
        assert!(
            !keyword.iter().any(|hit| hit.path.ends_with("worker.rs")),
            "纯关键词不应召回不共享关键词的 worker: {keyword:?}"
        );

        let hybrid = hybrid_search(&root, query, 5, Some("code")).expect("hybrid");
        let position = hybrid
            .iter()
            .position(|hit| hit.path.ends_with("worker.rs"))
            .expect("扩散必须把 worker.rs 带进 top 结果");
        assert!(position < 5, "worker.rs 必须在 top-5 内: {hybrid:?}");
        let worker = &hybrid[position];
        assert!(
            worker.bm25_rank.is_none(),
            "worker 与查询无字面重合，BM25 排名必须为空: {worker:?}"
        );

        let metrics = metrics(&root);
        assert!(
            metrics.diffusion_latency_ms.is_finite() && metrics.diffusion_latency_ms >= 0.0,
            "扩散耗时必须被记录: {metrics:?}"
        );
        assert!(
            metrics.diffusion_latency_ms < 60.0,
            "扩散耗时必须远低于硬门禁: {metrics:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn image_files_are_indexed_and_searchable_with_image_source() {
        let root = temp_dir("image-source");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_png(&workspace, "assets/mascot-cat.png", 512, 512);
        write_png(&workspace, "assets/tray_icon.png", 32, 32);
        write_file(
            &workspace,
            "assets/mascot-cat.png.ocr.txt",
            "一只趴在键盘上的橘色猫咪吉祥物\n",
        );
        let report = index_workspace(&root, &workspace).expect("index");
        assert!(
            report.files_indexed >= 2,
            "两张 PNG 必须被索引: {report:?}"
        );

        // source = image 只能命中图像块，并且要能带回文件名 + 宽高 + sidecar 文本。
        let hits = hybrid_search(&root, "mascot cat 吉祥物", 10, Some("image"))
            .expect("image search");
        assert!(!hits.is_empty(), "source=image 必须能命中图像块");
        assert!(
            hits.iter().all(|hit| hit.source_kind == "image"),
            "source=image 的结果必须全是 image 块: {hits:?}"
        );
        let mascot = hits
            .iter()
            .find(|hit| hit.path.ends_with("mascot-cat.png"))
            .expect("mascot-cat.png 必须被命中");
        let snippet = mascot.snippet.to_lowercase();
        assert!(
            snippet.contains("512x512"),
            "PNG 文件头宽高必须写进元信息正文: {mascot:?}"
        );
        assert!(
            mascot.symbol.eq_ignore_ascii_case("mascot-cat.png"),
            "图像块的 symbol 必须是文件名: {mascot:?}"
        );
        assert!(
            snippet.contains("image"),
            "图像块正文必须是图像元信息: {mascot:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn code_reference_to_image_is_pulled_in_by_ink_diffusion() {
        let root = temp_dir("image-edge");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_png(&workspace, "assets/hero-banner.png", 1600, 400);
        // 代码块里只出现图像文件名，不含图像正文的任何词。
        write_file(
            &workspace,
            "src/Banner.tsx",
            "export function layoutSplashStrip() {\n    return <img src=\"./assets/hero-banner.png\" alt=\"\" />;\n}\n",
        );
        write_file(
            &workspace,
            "src/unrelated.tsx",
            "export function Misc() {\n    return null;\n}\n",
        );
        index_workspace(&root, &workspace).expect("index");

        // 搜代码功能词：种子在 Banner.tsx，水墨治 code <-> image 边渗透到图像块。
        let hits = hybrid_search(&root, "layoutSplashStrip", 10, None).expect("hybrid");
        assert!(
            hits.iter().any(|hit| hit.path.ends_with("Banner.tsx")),
            "种子代码块必须被命中: {hits:?}"
        );
        let image = hits
            .iter()
            .find(|hit| hit.path.ends_with("hero-banner.png"));
        assert!(
            image.is_some(),
            "水墨渗透必须沿代码引用图边拉回 hero-banner.png: {hits:?}"
        );
        let image = image.expect("image hit");
        assert_eq!(image.source_kind, "image");
        assert!(
            image.bm25_rank.is_none(),
            "图像与查询无字面重合，只能靠扩散边被拉回: {image:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn eval_cases_accept_external_queries_and_ignore_scaffolding_self_hits() {
        let root = temp_dir("eval-cases");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        // 仿造「脚手架自我污染」：workspace 里也有一个同名文件，内容同时包含
        // 所有口语化关键词与真实目标词。
        write_file(
            &workspace,
            "src/semantic_index.rs",
            "pub fn scaffold() {\n    // 音频防爆音平滑 虚拟声卡提权 audio device recover_audio_device\n}\n",
        );
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复，音频防爆音平滑\n}\n",
        );

        let cases = vec![EvalCase {
            query: "之前怎么修虚拟声卡提权报错的".to_string(),
            expected: "recover_audio_device".to_string(),
            source: Some("code".to_string()),
        }];
        let report = run_eval_benchmark_with_eval_cases(&root, &workspace, &cases)
            .expect("external eval benchmark");
        assert_eq!(report["cases_evaluated"], 1);
        let row = &report["cases"][0];
        assert_eq!(row["query"], "之前怎么修虚拟声卡提权报错的");
        assert_eq!(row["hybrid_hit"], true, "{row}");

        // 脚手架命中不算召回；除非 expected 明确点名 semantic_index。
        let scaffold = SearchHit {
            path: "crates/lunac-core/src/semantic_index.rs".to_string(),
            symbol: "SYNONYM_GROUPS".to_string(),
            start_line: 1,
            end_line: 9,
            source_kind: "code".to_string(),
            snippet: "音频防爆音平滑 virtual audio device".to_string(),
            bm25_rank: Some(1),
            vec_rank: Some(1),
            rrf_score: 1.0,
        };
        assert!(!hit_matches(&scaffold, "audio"));
        assert!(!hit_matches(&scaffold, "recover_audio_device"));
        assert!(hit_matches(&scaffold, "semantic_index"));

        let backend_scaffold = SearchHit {
            path: "crates/lunac-core/src/embed_backends.rs".to_string(),
            ..scaffold.clone()
        };
        assert!(!hit_matches(&backend_scaffold, "llama_cpp"));
        assert!(hit_matches(&backend_scaffold, "embed_backends"));

        // 兼容入口：`(query, expected)` 元组形态同样生效。
        let pairs = vec![(
            "之前怎么修虚拟声卡提权报错的".to_string(),
            "recover_audio_device".to_string(),
        )];
        let report = run_eval_benchmark_with_cases(&root, &workspace, Some(&pairs))
            .expect("tuple eval benchmark");
        assert_eq!(report["cases_evaluated"], 1);
        let _ = fs::remove_dir_all(&root);
    }

    /// 28k chunk 的实机性能门禁（默认 `#[ignore]`，防止日常单测变慢）。
    /// 手动跑：`cargo test --release -j 1 --manifest-path crates/lunac-core/Cargo.toml
    /// --lib cached_vectors_keep_p95 -- --ignored --nocapture`
    #[test]
    #[ignore = "28k chunk 性能门禁：release + --ignored 手动运行"]
    fn cached_vectors_keep_p95_under_fifteen_ms_at_28k_chunks() {
        let root = temp_dir("perf-28k");
        let mut conn = open_store(&root).expect("store");
        let mut vector_cache_seed = 0usize;
        {
            let tx = conn.transaction().expect("tx");
            {
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO semantic_chunks \
                         (chunk_id, source_kind, path, symbol, start_line, end_line, mtime_secs, content, model, dim, scale, vec_blob) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    )
                    .expect("insert stmt");
                for index in 0..28_124usize {
                    // 贴近真实代码库的语料：绝大多数块内容互不相同，只有少量块命中
                    // 「音频防爆音平滑与向量检索」这条口语化查询（避免合成最坏情况）。
                    let content = if index % 500 == 0 {
                        format!(
                            "pub fn audio_handler_{index}() {{ // 音频防爆音平滑与向量检索修复样例 {index} }}"
                        )
                    } else {
                        format!(
                            "pub fn handler_{index}(input: u32) -> u32 {{ let scaled = input * {}; scaled + {} }}",
                            index % 97 + 1,
                            index % 31
                        )
                    };
                    let vector = mind_embed::BuiltinHashInt8::new().embed_quantized(&content);
                    vector_cache_seed += vector.data.len();
                    stmt.execute(params![
                        format!("ck_{index:016x}"),
                        if index % 11 == 0 { "memory" } else { "code" },
                        format!("src/module_{}.rs", index % 800),
                        format!("handler_{index}"),
                        1i64,
                        3i64,
                        1_700_000_000i64 + index as i64,
                        content,
                        vector.model,
                        vector.dim as i64,
                        f64::from(vector.scale),
                        vector.to_bytes(),
                    ])
                    .expect("insert chunk");
                }
            }
            tx.commit().expect("commit");
        }
        assert!(vector_cache_seed > 0);
        invalidate_vector_cache(&root);

        // 首次查询负责把 28k 向量装进进程内缓存；随后 12 次按门禁计时。
        let _ = hybrid_search(&root, "音频防爆音平滑", 10, None).expect("warmup");
        let mut latencies: Vec<f64> = Vec::new();
        for _ in 0..12 {
            let started = Instant::now();
            let hits = hybrid_search(&root, "音频防爆音平滑向量检索", 10, None).expect("query");
            latencies.push(started.elapsed().as_secs_f64() * 1000.0);
            assert!(!hits.is_empty());
        }
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        let p50 = percentile_sorted(&latencies, 0.50);
        let p95 = percentile_sorted(&latencies, 0.95);
        let diffusion_p95 = metrics(&root).diffusion_latency_ms;
        println!(
            "28,124 chunks: P50 = {p50:.2} ms, P95 = {p95:.2} ms, diffusion P95 = {diffusion_p95:.3} ms"
        );
        assert!(p95 < 15.0, "目标 P95 必须 < 15 ms，实际 {p95:.2} ms");
        assert!(
            diffusion_p95 < 2.0,
            "扩散额外耗时必须 < 2 ms，实际 {diffusion_p95:.3} ms"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn metrics_expose_backends_memory_and_preserve_build_throughput() {
        let root = temp_dir("metrics");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        write_file(
            &workspace,
            "src/audio.rs",
            "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复\n}\n",
        );
        let first = index_workspace(&root, &workspace).expect("first index");
        assert!(first.chunks_per_sec > 0.0, "{first:?}");

        let first_metrics = metrics(&root);
        assert!(first_metrics.chunks_indexed >= 1, "{first_metrics:?}");
        assert!(
            first_metrics.index_build_chunks_per_sec > 0.0,
            "{first_metrics:?}"
        );
        assert!(first_metrics
            .active_backends
            .iter()
            .any(|item| item == "bm25-ram"));
        assert!(first_metrics
            .active_backends
            .iter()
            .any(|item| item == mind_embed::BUILTIN_MODEL));
        assert!(!first_metrics.onnx_available);
        assert!(!first_metrics.llama_cpp_available);
        #[cfg(windows)]
        assert!(
            first_metrics.rss_memory_mb > 0.0,
            "Windows 必须报真实 RSS: {first_metrics:?}"
        );

        // 全量 mtime 命中（没有新块）：吞吐探针必须保留上一次非零值。
        std::thread::sleep(Duration::from_millis(20));
        let second = reindex(&root, &workspace).expect("incremental reindex");
        assert_eq!(second.chunks_indexed, 0);
        assert!(second.chunks_per_sec > 0.0, "{second:?}");
        let after = metrics(&root);
        assert!(after.index_build_chunks_per_sec > 0.0, "{after:?}");
        let _ = fs::remove_dir_all(&root);
    }
}