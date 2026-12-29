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

// ── 子模块 ───────────────────────────────────────────────────────────

mod bm25;
mod cache;
mod chunking;
mod diffusion;
mod eval;
mod graph;
mod indexing;
mod probe;
mod scoring;
mod search;
mod store;
mod telemetry;
#[cfg(test)]
mod tests;

use self::bm25::*;
use self::cache::*;
use self::chunking::*;
use self::diffusion::*;
use self::graph::*;
use self::probe::*;
use self::scoring::*;
use self::search::*;
use self::store::*;
use self::telemetry::*;

// ── 对外 API 再导出（保持原有 `pub` 签名不变）────────────────────────

pub use self::cache::invalidate_vector_cache;
pub use self::chunking::chunk_source_file;
pub use self::eval::{
    EvalCase,
    run_eval_benchmark,
    run_eval_benchmark_with_cases,
    run_eval_benchmark_with_eval_cases,
};
pub use self::indexing::{index_mind_memories, index_workspace, reindex};
pub use self::probe::probe_embedding_model;
pub use self::search::{hybrid_search, keyword_search};
pub use self::store::semantic_index_path;
pub use self::telemetry::{last_diffusion_latency_ms, metrics};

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
