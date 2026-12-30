//! M4.1 / A2（2026-12-09）：本地混合向量后端 —— 纯 Rust `tract-onnx` 嵌入式执行器
//! （可选 `onnxruntime.dll` 加速）+ llama.cpp + 内置 n-gram。
//!
//! 设计口径与 `docs/BACKEND-EVOLUTION-ROADMAP.md` §0 / §4.2 / §M4 保持一致：
//!
//!   · **能力密度与稳定性优先**：可选外部模型（ONNX `.onnx` / llama.cpp `.gguf`）
//!     统一放在 `<root>/extensions/market/ai/models/embedding/`（旧安装回退
//!     `<root>/Modules/ai/models/embedding/`，见 [`crate::paths::embedding_models_dir`]）；
//!   · **内置兜底永远在 `.exe` 里**：`builtin-ngram-i8-v1`（[`crate::mind_embed`]）零依赖、
//!     零网络，任何时候都能出向量；
//!   · **A2 单驻留纯 Rust 嵌入式 ONNX**：`onnxruntime.dll` 只是**可选加速器**。
//!     没有 DLL 时，`lunac-daemon.exe` 内置的 `tract-onnx`（纯 Rust，零 C / C++ 依赖）
//!     直接解析并执行 `extensions/market/ai/models/embedding/*.onnx`；优化后的
//!     `RunnableModel` 在进程内只驻留一份（[`tract_engine::TractOnnxSession::shared`]），
//!     所有 chat session / 子代理共享同一份热实例；
//!   · **零静态 C++ 链接**：ONNX Runtime 通过 Win32 `LoadLibraryW` + `GetProcAddress`
//!     动态拿 `OrtGetApiBase`，`.dll` 缺失 / 版本不匹配 / 模型没装都只是「后端不可用」，
//!     绝不会让 `windows-gnu` 构建变脆，也绝不会让进程起不来；
//!   · **fail-open**：任何后端失败（DLL 加载、会话创建、HTTP 超时、子进程非 0 退出）
//!     都返回 `None`，调用方继续用其它后端 / FTS5 BM25，绝不报错阻塞检索。
//!
//! ONNX Runtime 的 C API 是一张巨大的函数指针表（`OrtApi`）。这里只映射
//! `OrtApi` **v1.20.0 头文件的槽位下标**（下标见 `ORT_SLOT_*` 常量，来源
//! `include/onnxruntime/core/session/onnxruntime_c_api.h`）。`GetApi(20)` 在更老的
//! Runtime 上返回空指针 —— 我们据此干净地降级；新 Runtime 的布局是旧布局的超集，
//! 前 101 个槽位永远稳定。

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mind_embed::{self, QuantizedVec};
use crate::paths;

/// ONNX Runtime 探针首选的 C API 版本（`ORT_API_VERSION`，v1.20 = 20）。
///
/// 本文件用到的 101 个槽位在 v1.16–v1.20 头文件里下标完全一致（官方只会在末尾
/// 追加新函数），所以 `GetApi(20)` 失败时按 [`ORT_API_VERSION_FALLBACKS`] 依次降级。
pub const ORT_API_VERSION: u32 = 20;
/// 兼容旧 Runtime 的降级顺序。
pub const ORT_API_VERSION_FALLBACKS: &[u32] = &[20, 18, 17, 16];
/// 本地 HTTP 后端（llama.cpp server / OpenAI 兼容）的短超时。
pub const LOCAL_EMBED_TIMEOUT_MS: u64 = 2_500;
/// 单条文本送进 tokenizer 的最大 token 数（含 special tokens）。
pub const MAX_TOKENS: usize = 512;
/// `llama-embedding.exe` 子进程上限：模型加载慢，但单条文本必须尽快返回。
const LLAMA_SUBPROCESS_TIMEOUT_MS: u64 = 2_500;

// ── ONNX 失败诊断（A-M4-1）──────────────────────────────────────────
//
// 旧实现里 `TractOnnxSession::shared` / `run` 与 `OnnxEmbedBackend::session`
// 大量使用 `.ok()?` / `Err(_)`，模型损坏 / DLL 版本不匹配 / 张量装配失败时
// 只返回 `None`，进程外部完全看不到根因。这里统一记录「最近一次 ONNX 错误」，
// 同时写 `crate::log`，并由 `semantic_index::SemanticMetrics` / `probe_embedding_model`
// 原样暴露给 `/api/core/semantic/metrics`。

fn last_onnx_error_slot() -> &'static Mutex<Option<String>> {
    static SLOT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 记录一次 ONNX 失败：写日志 + 覆盖进程级 `last_onnx_error`。
///
/// 只保留最近一次错误（不是队列）：诊断面板需要的是「当前为什么不可用」，
/// 而不是一份无限增长的历史。成功路径**不清空**它 —— 进程曾经报过 ONNX
/// 错误这件事本身对排障有价值，重启进程即归零。
pub fn record_onnx_error(context: &str, error: impl std::fmt::Display) {
    let message = format!("{context}: {error}");
    crate::log::warn(format!("[semantic/onnx] {message}"));
    if let Ok(mut slot) = last_onnx_error_slot().lock() {
        *slot = Some(message);
    }
}

/// 最近一次 ONNX 失败诊断；`None` = 当前进程尚未记录到 ONNX 错误。
pub fn last_onnx_error() -> Option<String> {
    last_onnx_error_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
}

// ── 后端模式 ─────────────────────────────────────────────────────────

/// 向量后端的组合模式。`Auto` 用「所有可用的本地后端 + 内置后端」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbedBackendMode {
    /// 所有可用的本地后端（ONNX / llama.cpp）+ 内置 n-gram。
    Auto,
    /// 只用 ONNX Runtime（不可用时回内置）。
    Onnx,
    /// 只用 llama.cpp（不可用时回内置）。
    LlamaCpp,
    /// 显式要求 ONNX + llama.cpp 双路混合（都不可用时回内置）。
    HybridAll,
    /// 只用内置 `builtin-ngram-i8-v1`。
    Builtin,
}

impl EmbedBackendMode {
    /// 解析 `LUNAC_EMBED_BACKEND`；未知值返回 `None`（走默认 `Auto`）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "onnx" | "onnxruntime" => Some(Self::Onnx),
            "llama" | "llama_cpp" | "llamacpp" => Some(Self::LlamaCpp),
            "hybrid" | "hybrid_all" | "all" => Some(Self::HybridAll),
            "builtin" | "ngram" => Some(Self::Builtin),
            _ => None,
        }
    }

    /// 当前进程的默认模式（环境变量覆盖，默认 `Auto`）。
    pub fn from_env() -> Self {
        std::env::var("LUNAC_EMBED_BACKEND")
            .ok()
            .and_then(|raw| Self::parse(&raw))
            .unwrap_or(Self::Auto)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Onnx => "onnx",
            Self::LlamaCpp => "llama_cpp",
            Self::HybridAll => "hybrid",
            Self::Builtin => "builtin",
        }
    }

    /// 该模式下是否允许使用 ONNX。
    pub fn allows_onnx(self) -> bool {
        matches!(
            self,
            Self::Auto | Self::Onnx | Self::HybridAll
        )
    }

    /// 该模式下是否允许使用 llama.cpp。
    pub fn allows_llama_cpp(self) -> bool {
        matches!(
            self,
            Self::Auto | Self::LlamaCpp | Self::HybridAll
        )
    }

}

// 内置本地 bge-small-zh-v1.5 模型的目录优先级 / 兼容检查（独立子模块）。
mod bge;
pub use bge::{
    clamp_max_tokens, compat_dim, BGE_SMALL_ZH_DIM, PREFERRED_EMBED_MODEL_ID,
};

// ── manifest.json（单文件多后端）─────────────────────────────────────

/// `extensions/market/ai/models/embedding/manifest.json` 的兼容读取口径。
///
/// 一个 `manifest.json` 可以同时声明 ONNX 模型与 llama.cpp GGUF 模型：
///
/// ```json
/// {
///   "backend": "hybrid",
///   "model_id": "bge-small-zh-v1.5",
///   "file": "bge-small-zh-v1.5.onnx",
///   "tokenizer": "tokenizer.json",
///   "models": [
///     { "id": "bge-small-zh-v1.5", "backend": "onnx", "weights": "model.onnx", "dim": 512 },
///     { "id": "qwen3-embedding-0.6b", "backend": "llama_cpp", "weights": "qwen3-0.6b.gguf" }
///   ]
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingManifest {
    /// 兼容 `id`。
    #[serde(default, alias = "id")]
    pub model_id: String,
    /// 兼容 `weights`。
    #[serde(default, alias = "weights")]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub dim: Option<usize>,
    /// `onnx` | `llama_cpp` | `hybrid`（可选）。
    #[serde(default)]
    pub backend: Option<String>,
    /// HuggingFace `tokenizer.json` 的相对路径（可选）。
    #[serde(default)]
    pub tokenizer: Option<String>,
    /// 单条文本的 token 上限（`maxTokens` / `max_tokens`，可选）。
    #[serde(default, alias = "maxTokens")]
    pub max_tokens: Option<usize>,
    /// 模型许可证（如 `MIT`，可选）。
    #[serde(default)]
    pub license: Option<String>,
    /// 同一个 manifest 里同时声明多个后端模型。
    #[serde(default)]
    pub models: Option<Vec<EmbeddingModelEntry>>,
}

/// `manifest.json` 的 `models[]` 条目，字段与顶层同口径。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingModelEntry {
    #[serde(default, alias = "id")]
    pub model_id: String,
    #[serde(default, alias = "weights")]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub dim: Option<usize>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub tokenizer: Option<String>,
}

impl EmbeddingManifest {
    /// 顶层条目（`model_id` / `file` 为空时不产出）。
    pub fn top_entry(&self) -> Option<EmbeddingModelEntry> {
        if self.model_id.trim().is_empty() || self.file.trim().is_empty() {
            return None;
        }
        Some(EmbeddingModelEntry {
            model_id: self.model_id.clone(),
            file: self.file.clone(),
            sha256: self.sha256.clone(),
            dim: self.dim,
            backend: self.backend.clone(),
            tokenizer: self.tokenizer.clone(),
        })
    }

    /// 所有声明的模型条目（顶层 + `models[]`，按声明顺序）。
    pub fn entries(&self) -> Vec<EmbeddingModelEntry> {
        let mut out = Vec::new();
        if let Some(entry) = self.top_entry() {
            out.push(entry);
        }
        if let Some(models) = &self.models {
            for entry in models {
                if entry.model_id.trim().is_empty() || entry.file.trim().is_empty() {
                    continue;
                }
                out.push(entry.clone());
            }
        }
        out
    }
}

/// 读取 `manifest.json`；缺失 / JSON 非法都返回 `None`（零报错）。
pub fn load_manifest(model_dir: &Path) -> Option<EmbeddingManifest> {
    let raw = fs::read_to_string(model_dir.join("manifest.json")).ok()?;
    serde_json::from_str::<EmbeddingManifest>(&raw).ok()
}

/// 校验 manifest / 模型条目里的相对路径，拒绝 `..` / 绝对路径 / 盘符。
pub fn safe_relative(relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative.trim());
    if path.as_os_str().is_empty() {
        return None;
    }
    let normal = path
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if normal {
        Some(path.to_path_buf())
    } else {
        None
    }
}

/// `(mtime_nanos, len)` 版本号：只依赖元数据，不读文件内容。
pub fn file_version(path: &Path) -> (u64, u64) {
    fs::metadata(path)
        .map(|meta| {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos() as u64)
                .unwrap_or(0);
            (mtime, meta.len())
        })
        .unwrap_or((0, 0))
}

/// 模型的「后端标签」规范化：`onnx` / `llama_cpp` / `hybrid`。
pub fn normalize_backend(raw: Option<&str>) -> Option<&'static str> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "onnx" | "onnxruntime" => Some("onnx"),
        "llama" | "llama_cpp" | "llamacpp" | "gguf" => Some("llama_cpp"),
        "hybrid" | "all" => Some("hybrid"),
        _ => None,
    }
}

// ── 磁盘上的模型发现 ─────────────────────────────────────────────────

/// 一个在磁盘上发现的候选向量模型。
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredModel {
    /// `onnx` 或 `llama_cpp`。
    pub backend: &'static str,
    pub model_id: String,
    pub model_path: PathBuf,
    pub tokenizer_path: Option<PathBuf>,
    pub dim: Option<usize>,
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = read
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_file()).unwrap_or(false))
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|value| value.to_str())
                .map(|value| value.eq_ignore_ascii_case(ext))
                .unwrap_or(false)
        })
        .collect();
    out.sort();
    out
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("local-embedding")
        .to_string()
}

/// 扫描模型目录：`bge-small-zh-v1.5/` 子目录最优先，其次 manifest 声明的条目，
/// 最后按扩展名发现顶层 `.onnx` / `.gguf`。
///
/// 同一个文件只出现一次（manifest 与 glob 去重）。
pub fn discover_local_models(model_dir: &Path) -> Vec<DiscoveredModel> {
    let manifest = load_manifest(model_dir);
    let mut out: Vec<DiscoveredModel> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();

    bge::push_preferred(model_dir, &mut out, &mut seen);

    let tokenizer_from = |raw: Option<&str>| -> Option<PathBuf> {
        let relative = safe_relative(raw?)?;
        let path = model_dir.join(relative);
        if path.is_file() {
            Some(path)
        } else {
            None
        }
    };
    let default_tokenizer = tokenizer_from(Some("tokenizer.json"));

    if let Some(manifest) = &manifest {
        for entry in manifest.entries() {
            let Some(relative) = safe_relative(&entry.file) else {
                continue;
            };
            let model_path = model_dir.join(relative);
            if !model_path.is_file() {
                continue;
            }
            let declared = normalize_backend(entry.backend.as_deref().or(manifest.backend.as_deref()))
                .filter(|backend| *backend != "hybrid");
            let backend = declared.or_else(|| {
                match model_path.extension().and_then(|value| value.to_str()) {
                    Some(ext) if ext.eq_ignore_ascii_case("onnx") => Some("onnx"),
                    Some(ext) if ext.eq_ignore_ascii_case("gguf") => Some("llama_cpp"),
                    _ => None,
                }
            });
            let Some(backend) = backend else {
                continue;
            };
            let tokenizer_path = entry
                .tokenizer
                .as_deref()
                .and_then(|raw| tokenizer_from(Some(raw)))
                .or_else(|| default_tokenizer.clone());
            if seen.iter().any(|path| path == &model_path) {
                continue;
            }
            seen.push(model_path.clone());
            out.push(DiscoveredModel {
                backend,
                model_id: entry.model_id.trim().to_string(),
                model_path,
                tokenizer_path,
                dim: entry.dim.filter(|dim| *dim > 0),
            });
        }
    }

    for path in files_with_ext(model_dir, "onnx") {
        if seen.iter().any(|existing| existing == &path) {
            continue;
        }
        seen.push(path.clone());
        out.push(DiscoveredModel {
            backend: "onnx",
            model_id: stem_of(&path),
            tokenizer_path: default_tokenizer.clone(),
            model_path: path,
            dim: None,
        });
    }
    for path in files_with_ext(model_dir, "gguf") {
        if seen.iter().any(|existing| existing == &path) {
            continue;
        }
        seen.push(path.clone());
        out.push(DiscoveredModel {
            backend: "llama_cpp",
            model_id: stem_of(&path),
            tokenizer_path: default_tokenizer.clone(),
            model_path: path,
            dim: None,
        });
    }
    out
}

/// 在模型目录里找一个可执行的 llama.cpp 二进制。
pub fn find_llama_binary(model_dir: &Path) -> Option<PathBuf> {
    const NAMES: &[&str] = &["llama-embedding.exe", "llama-server.exe", "llama-embedding"];
    let mut search: Vec<PathBuf> = vec![model_dir.to_path_buf()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            search.push(parent.to_path_buf());
            search.push(parent.join("llama.cpp"));
            search.push(parent.join("llama.cpp").join("bin"));
        }
    }
    for dir in search {
        for name in NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 在模型目录 / 当前 exe 目录里找 `onnxruntime.dll`。
pub fn find_onnxruntime_dll(model_dir: &Path) -> Option<PathBuf> {
    let mut search: Vec<PathBuf> = vec![model_dir.to_path_buf()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            search.push(parent.to_path_buf());
            search.push(parent.join("onnxruntime"));
        }
    }
    for dir in search {
        for name in ["onnxruntime.dll", "libonnxruntime.dll"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// ── HuggingFace tokenizer.json（WordPiece / byte-level BPE）──────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenizerKind {
    WordPiece,
    Bpe,
}

/// HuggingFace `tokenizer.json` 的轻量只读实现。
///
/// 只做编码（`input_ids` / `attention_mask` / `token_type_ids`），不做解码；
/// 不依赖 `tokenizers` crate，也不读 `vocab.txt` 之外的任何格式。
#[derive(Clone, Debug)]
pub struct HfTokenizer {
    kind: TokenizerKind,
    vocab: HashMap<String, u32>,
    unk_id: u32,
    unk_token: String,
    cls_id: Option<u32>,
    sep_id: Option<u32>,
    pad_id: u32,
    lowercase: bool,
    continuing_prefix: String,
    merges: HashMap<(String, String), u32>,
    byte_level: bool,
    byte_chars: HashMap<u8, char>,
    max_input_chars: usize,
}

/// 一次编码的结果；维度长度全部为 `i64`（ONNX INT64 输入）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenizedInputs {
    pub input_ids: Vec<i64>,
    pub attention_mask: Vec<i64>,
    pub token_type_ids: Vec<i64>,
}

fn vocab_from_value(value: Option<&Value>) -> HashMap<String, u32> {
    let mut vocab: HashMap<String, u32> = HashMap::new();
    let Some(value) = value else {
        return vocab;
    };
    if let Some(map) = value.as_object() {
        for (token, id) in map {
            if let Some(id) = id.as_u64() {
                vocab.insert(token.clone(), id as u32);
            }
        }
    } else if let Some(list) = value.as_array() {
        for (index, token) in list.iter().enumerate() {
            if let Some(token) = token.as_str() {
                vocab.insert(token.to_string(), index as u32);
            }
        }
    }
    vocab
}

fn special_id(vocab: &HashMap<String, u32>, names: &[&str]) -> Option<u32> {
    names.iter().find_map(|name| vocab.get(*name).copied())
}

fn bytes_to_unicode() -> HashMap<u8, char> {
    let mut bytes: Vec<u8> = Vec::with_capacity(256);
    bytes.extend((33u16..=126).map(|value| value as u8));
    bytes.extend((161u16..=172).map(|value| value as u8));
    bytes.extend((174u16..=255).map(|value| value as u8));
    let mut chars: Vec<u32> = bytes.iter().map(|value| u32::from(*value)).collect();
    let mut extra = 0u32;
    for value in 0u16..=255 {
        let byte = value as u8;
        if !bytes.contains(&byte) {
            bytes.push(byte);
            chars.push(256 + extra);
            extra += 1;
        }
    }
    bytes
        .into_iter()
        .zip(chars.into_iter().map(|code| char::from_u32(code).unwrap_or('?')))
        .collect()
}

impl HfTokenizer {
    /// 从 `tokenizer.json` 文本解析；结构不认识时返回 `None`。
    pub fn from_json(raw: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(raw).ok()?;
        Self::from_value(&value)
    }

    /// 从 `tokenizer.json` 文件解析。
    pub fn from_file(path: &Path) -> Option<Self> {
        let raw = fs::read_to_string(path).ok()?;
        Self::from_json(&raw)
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        let model = value.get("model")?;
        let kind_raw = model
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("WordPiece");
        let kind = if kind_raw.eq_ignore_ascii_case("BPE") {
            TokenizerKind::Bpe
        } else if kind_raw.eq_ignore_ascii_case("WordPiece") {
            TokenizerKind::WordPiece
        } else {
            return None;
        };
        let vocab = vocab_from_value(model.get("vocab"));
        if vocab.is_empty() {
            return None;
        }
        let unk_token = model
            .get("unk_token")
            .and_then(Value::as_str)
            .unwrap_or("[UNK]")
            .to_string();
        let unk_id = vocab.get(&unk_token).copied().unwrap_or(0);
        let continuing_prefix = model
            .get("continuing_subword_prefix")
            .and_then(Value::as_str)
            .unwrap_or("##")
            .to_string();
        let max_input_chars = model
            .get("max_input_chars_per_word")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(100);
        let lowercase = value
            .get("normalizer")
            .and_then(|normalizer| normalizer.get("lowercase"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let byte_level = value
            .get("pre_tokenizer")
            .and_then(|pre| pre.get("type"))
            .and_then(Value::as_str)
            .map(|kind| kind.eq_ignore_ascii_case("ByteLevel"))
            .unwrap_or(false);

        let mut merges: HashMap<(String, String), u32> = HashMap::new();
        if let Some(list) = model.get("merges").and_then(Value::as_array) {
            for (rank, entry) in list.iter().enumerate() {
                let pair = if let Some(text) = entry.as_str() {
                    let mut parts = text.split_whitespace();
                    match (parts.next(), parts.next()) {
                        (Some(left), Some(right)) => Some((left.to_string(), right.to_string())),
                        _ => None,
                    }
                } else if let Some(items) = entry.as_array() {
                    match (
                        items.first().and_then(Value::as_str),
                        items.get(1).and_then(Value::as_str),
                    ) {
                        (Some(left), Some(right)) => Some((left.to_string(), right.to_string())),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some((left, right)) = pair {
                    merges.entry((left, right)).or_insert(rank as u32);
                }
            }
        }

        // `added_tokens` 里的 special token 优先于 vocab 推断。
        let mut cls_id = special_id(&vocab, &["[CLS]", "<s>", "<|startoftext|>"]);
        let mut sep_id = special_id(&vocab, &["[SEP]", "</s>", "<|endoftext|>"]);
        let mut pad_id = special_id(&vocab, &["[PAD]", "<pad>"]).unwrap_or(unk_id);
        if let Some(added) = value.get("added_tokens").and_then(Value::as_array) {
            for entry in added {
                let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
                let Some(id) = entry.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                match content {
                    "[CLS]" | "<s>" => cls_id = Some(id as u32),
                    "[SEP]" | "</s>" => sep_id = Some(id as u32),
                    "[PAD]" | "<pad>" => pad_id = id as u32,
                    _ => {}
                }
            }
        }

        Some(Self {
            kind,
            vocab,
            unk_id,
            unk_token,
            cls_id,
            sep_id,
            pad_id,
            lowercase,
            continuing_prefix,
            merges,
            byte_level,
            byte_chars: bytes_to_unicode(),
            max_input_chars,
        })
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    pub fn unk_token(&self) -> &str {
        &self.unk_token
    }

    pub fn pad_id(&self) -> u32 {
        self.pad_id
    }

    /// 编码一条文本为 ONNX 需要的三件套。
    pub fn encode(&self, text: &str, max_tokens: usize) -> TokenizedInputs {
        let budget = max_tokens.max(2);
        let mut ids: Vec<i64> = Vec::new();
        if let Some(cls) = self.cls_id {
            ids.push(i64::from(cls));
        }
        let body_budget = budget.saturating_sub(
            usize::from(self.cls_id.is_some()) + usize::from(self.sep_id.is_some()),
        );
        let mut body: Vec<u32> = Vec::new();
        for word in self.split_words(text) {
            match self.kind {
                TokenizerKind::WordPiece => self.wordpiece_word(&word, &mut body),
                TokenizerKind::Bpe => self.bpe_word(&word, &mut body),
            }
            if body.len() >= body_budget {
                break;
            }
        }
        body.truncate(body_budget);
        ids.extend(body.into_iter().map(i64::from));
        if let Some(sep) = self.sep_id {
            ids.push(i64::from(sep));
        }
        if ids.is_empty() {
            ids.push(i64::from(self.unk_id));
        }
        let len = ids.len();
        TokenizedInputs {
            attention_mask: vec![1; len],
            token_type_ids: vec![0; len],
            input_ids: ids,
        }
    }

    fn split_words(&self, text: &str) -> Vec<String> {
        let lower = if self.lowercase {
            text.to_lowercase()
        } else {
            text.to_string()
        };
        let mut out: Vec<String> = Vec::new();
        let mut word = String::new();
        let mut pending_space = false;
        for ch in lower.chars() {
            if ch.is_whitespace() {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                pending_space = true;
                continue;
            }
            let isolated = is_cjk_char(ch) || (!ch.is_alphanumeric() && ch != '_');
            if isolated {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                out.push(ch.to_string());
                pending_space = false;
                continue;
            }
            if word.is_empty() && pending_space && self.byte_level {
                word.push('\u{0120}');
            }
            pending_space = false;
            word.push(ch);
        }
        if !word.is_empty() {
            out.push(word);
        }
        out
    }

    fn wordpiece_word(&self, word: &str, out: &mut Vec<u32>) {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            return;
        }
        if chars.len() > self.max_input_chars {
            out.push(self.unk_id);
            return;
        }
        let mut start = 0usize;
        let mut pieces: Vec<u32> = Vec::new();
        while start < chars.len() {
            let mut end = chars.len();
            let mut matched: Option<u32> = None;
            while start < end {
                let mut candidate: String = chars[start..end].iter().collect();
                if start > 0 {
                    candidate = format!("{}{candidate}", self.continuing_prefix);
                }
                if let Some(id) = self.vocab.get(&candidate) {
                    matched = Some(*id);
                    break;
                }
                end -= 1;
            }
            match matched {
                Some(id) => {
                    pieces.push(id);
                    start = end;
                }
                None => {
                    out.push(self.unk_id);
                    return;
                }
            }
        }
        out.extend(pieces);
    }

    fn bpe_word(&self, word: &str, out: &mut Vec<u32>) {
        if word.is_empty() {
            return;
        }
        let mut symbols: Vec<String> = if self.byte_level {
            word.chars()
                .map(|ch| {
                    let mut buffer = [0u8; 4];
                    ch.encode_utf8(&mut buffer)
                        .bytes()
                        .map(|byte| {
                            self.byte_chars
                                .get(&byte)
                                .copied()
                                .unwrap_or(byte as char)
                                .to_string()
                        })
                        .collect::<String>()
                })
                .collect()
        } else {
            word.chars().map(|ch| ch.to_string()).collect()
        };
        if symbols.is_empty() {
            return;
        }
        while symbols.len() > 1 {
            let mut best: Option<(usize, u32)> = None;
            for index in 0..symbols.len() - 1 {
                let pair = (symbols[index].clone(), symbols[index + 1].clone());
                if let Some(rank) = self.merges.get(&pair) {
                    if best.map(|(_, current)| *rank < current).unwrap_or(true) {
                        best = Some((index, *rank));
                    }
                }
            }
            let Some((index, _)) = best else {
                break;
            };
            let merged = format!("{}{}", symbols[index], symbols[index + 1]);
            symbols.splice(index..index + 2, [merged]);
        }
        for symbol in symbols {
            out.push(self.vocab.get(&symbol).copied().unwrap_or(self.unk_id));
        }
    }
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

// ── 向量后处理 ───────────────────────────────────────────────────────

/// 对 `seq_len × hidden` 的 token 向量按 attention mask 做 mean pooling。
pub fn mean_pool(values: &[f32], seq_len: usize, hidden: usize, mask: &[i64]) -> Option<Vec<f32>> {
    if hidden == 0 || values.len() < seq_len.saturating_mul(hidden) {
        return None;
    }
    let mut pooled = vec![0.0f32; hidden];
    let mut used = 0usize;
    for token in 0..seq_len {
        let weight = mask.get(token).copied().unwrap_or(1) as f32;
        if weight <= 0.0 {
            continue;
        }
        used += 1;
        let base = token * hidden;
        for (index, slot) in pooled.iter_mut().enumerate() {
            *slot += values[base + index] * weight;
        }
    }
    if used == 0 {
        return None;
    }
    for slot in &mut pooled {
        *slot /= used as f32;
    }
    Some(pooled)
}

// ── ONNX Runtime（动态加载，零静态 C++ 链接）────────────────────────

#[cfg(windows)]
mod onnx_rt {
    use super::*;
    use std::ffi::{c_char, c_void};

    mod slots {
        // OrtApi v1.20.0 头文件槽位（`onnxruntime_c_api.h`）。
        pub const CREATE_ENV: usize = 3;
        pub const CREATE_SESSION: usize = 7;
        pub const RUN: usize = 9;
        pub const CREATE_SESSION_OPTIONS: usize = 10;
        pub const SET_SESSION_GRAPH_OPTIMIZATION_LEVEL: usize = 23;
        pub const SET_INTRA_OP_NUM_THREADS: usize = 24;
        pub const SESSION_GET_INPUT_COUNT: usize = 30;
        pub const SESSION_GET_OUTPUT_COUNT: usize = 31;
        pub const SESSION_GET_OUTPUT_TYPE_INFO: usize = 34;
        pub const SESSION_GET_INPUT_NAME: usize = 36;
        pub const SESSION_GET_OUTPUT_NAME: usize = 37;
        pub const CREATE_TENSOR_AS_ORT_VALUE: usize = 48;
        pub const CREATE_TENSOR_WITH_DATA_AS_ORT_VALUE: usize = 49;
        pub const GET_TENSOR_MUTABLE_DATA: usize = 51;
        pub const CAST_TYPE_INFO_TO_TENSOR_INFO: usize = 55;
        pub const GET_TENSOR_ELEMENT_TYPE: usize = 60;
        pub const GET_DIMENSIONS_COUNT: usize = 61;
        pub const GET_DIMENSIONS: usize = 62;
        pub const CREATE_CPU_MEMORY_INFO: usize = 69;
        pub const ALLOCATOR_FREE: usize = 76;
        pub const GET_ALLOCATOR_WITH_DEFAULT_OPTIONS: usize = 78;
        pub const RELEASE_ENV: usize = 92;
        pub const RELEASE_STATUS: usize = 93;
        pub const RELEASE_MEMORY_INFO: usize = 94;
        pub const RELEASE_SESSION: usize = 95;
        pub const RELEASE_VALUE: usize = 96;
        pub const RELEASE_TYPE_INFO: usize = 98;
        pub const RELEASE_SESSION_OPTIONS: usize = 100;
    }

    /// 需要读取的最大槽位下标 + 1（v1.20.0 的 0..=100 全部覆盖）。
    const SLOTS: usize = 101;

    const ORT_LOGGING_LEVEL_WARNING: i32 = 2;
    const ORT_ENABLE_ALL: i32 = 99;
    const ORT_DEVICE_ALLOCATOR: i32 = 0;
    const ORT_MEM_TYPE_DEFAULT: i32 = 0;
    const ONNX_FLOAT: i32 = 1;
    const ONNX_INT64: i32 = 7;

    // `extern "system"` 声明：kernel32 的动态加载三件套。
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    fn wide(text: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        let mut out: Vec<u16> = text.as_os_str().encode_wide().collect();
        out.push(0);
        out
    }

    fn symbol(module: *mut c_void, name: &str) -> Option<*const c_void> {
        let mut buffer = Vec::with_capacity(name.len() + 1);
        buffer.extend_from_slice(name.as_bytes());
        buffer.push(0);
        let proc = unsafe { GetProcAddress(module, buffer.as_ptr()) };
        if proc.is_null() {
            None
        } else {
            Some(proc)
        }
    }

    /// `OrtApi` 的前 101 个槽位（函数指针数组，`#[repr(C)]` 布局）。
    #[repr(C)]
    pub struct OrtApiVtable {
        slots: [*const c_void; SLOTS],
    }

    impl OrtApiVtable {
        fn slot(&self, index: usize) -> *const c_void {
            self.slots[index]
        }
    }

    /// 动态加载的 ONNX Runtime 模块 + `OrtApi`。
    pub struct OnnxRuntime {
        module: *mut c_void,
        api: OrtApiVtable,
        pub version: String,
    }

    /// `OrtApiBase` 的两个导出（顺序与 C 头文件一致）。
    #[repr(C)]
    struct OrtApiBaseVtable {
        get_api: unsafe extern "system" fn(u32) -> *const c_void,
        get_version: unsafe extern "system" fn() -> *const c_char,
    }

    impl OnnxRuntime {
        pub fn load(dll: &Path) -> Option<Self> {
            let wide = wide(dll);
            let module = unsafe { LoadLibraryW(wide.as_ptr()) };
            if module.is_null() {
                return None;
            }
            let entry = match symbol(module, "OrtGetApiBase") {
                Some(entry) if !entry.is_null() => entry,
                _ => {
                    unsafe {
                        let _ = FreeLibrary(module);
                    }
                    return None;
                }
            };
            // `OrtGetApiBase()` 返回 `const OrtApiBase*`，其第一个成员才是 GetApi。
            let get_api_base: unsafe extern "system" fn() -> *const c_void =
                unsafe { std::mem::transmute(entry) };
            let base = unsafe { get_api_base() };
            if base.is_null() {
                unsafe {
                    let _ = FreeLibrary(module);
                }
                return None;
            }
            // SAFETY：`base` 是 ONNX Runtime 提供的进程级只读函数表。
            let table = unsafe { &*(base as *const OrtApiBaseVtable) };
            let mut api_ptr: *const c_void = std::ptr::null();
            for version in ORT_API_VERSION_FALLBACKS {
                api_ptr = unsafe { (table.get_api)(*version) };
                if !api_ptr.is_null() {
                    break;
                }
            }
            if api_ptr.is_null() {
                unsafe {
                    let _ = FreeLibrary(module);
                }
                return None;
            }
            let version_ptr = unsafe { (table.get_version)() };
            let version = if version_ptr.is_null() {
                String::new()
            } else {
                unsafe { std::ffi::CStr::from_ptr(version_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            let api = unsafe { std::ptr::read_unaligned(api_ptr as *const OrtApiVtable) };
            Some(Self {
                module,
                api,
                version,
            })
        }

        fn slot(&self, index: usize) -> *const c_void {
            self.api.slot(index)
        }
    }

    impl Drop for OnnxRuntime {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }

    // SAFETY：模块句柄与只读函数表在进程生命周期内不可变，引用计数由 Arc 管理。
    unsafe impl Send for OnnxRuntime {}
    unsafe impl Sync for OnnxRuntime {}

    type CreateEnv = unsafe extern "system" fn(i32, *const c_char, *mut *mut c_void) -> *mut c_void;
    type CreateSession = unsafe extern "system" fn(
        *const c_void,
        *const u16,
        *const c_void,
        *mut *mut c_void,
    ) -> *mut c_void;
    type Run = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const *const c_char,
        *const *const c_void,
        usize,
        *const *const c_char,
        usize,
        *mut *mut c_void,
    ) -> *mut c_void;
    type CountOut = unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void;
    type NameOut = unsafe extern "system" fn(
        *const c_void,
        usize,
        *mut c_void,
        *mut *mut c_char,
    ) -> *mut c_void;
    type CreateTensorWithData = unsafe extern "system" fn(
        *const c_void,
        *mut c_void,
        usize,
        *const i64,
        usize,
        i32,
        *mut *mut c_void,
    ) -> *mut c_void;
    type CreateTensor = unsafe extern "system" fn(
        *mut c_void,
        *const i64,
        usize,
        i32,
        *mut *mut c_void,
    ) -> *mut c_void;

    fn transmute_slot<T: Copy>(api: &OnnxRuntime, index: usize) -> T {
        unsafe { std::mem::transmute_copy(&api.slot(index)) }
    }

    unsafe fn status_text(status: *mut c_void, api: &OnnxRuntime) -> String {
        if status.is_null() {
            return String::new();
        }
        let get_message: unsafe extern "system" fn(*const c_void) -> *const c_char =
            transmute_slot(api, 2);
        let message = get_message(status);
        let text = if message.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr(message)
                .to_string_lossy()
                .into_owned()
        };
        let release: unsafe extern "system" fn(*mut c_void) = transmute_slot(api, slots::RELEASE_STATUS);
        release(status);
        text
    }

    fn check(status: *mut c_void, api: &OnnxRuntime) -> Result<(), String> {
        if status.is_null() {
            Ok(())
        } else {
            Err(unsafe { status_text(status, api) })
        }
    }

    unsafe fn read_name(
        api: &OnnxRuntime,
        session: *mut c_void,
        allocator: *mut c_void,
        index: usize,
        output: bool,
    ) -> Option<String> {
        let name_fn: NameOut = transmute_slot(
            api,
            if output {
                slots::SESSION_GET_OUTPUT_NAME
            } else {
                slots::SESSION_GET_INPUT_NAME
            },
        );
        let mut raw: *mut c_char = std::ptr::null_mut();
        let status = name_fn(session, index, allocator, &mut raw);
        if !status.is_null() || raw.is_null() {
            let _ = check(status, api);
            return None;
        }
        let name = std::ffi::CStr::from_ptr(raw).to_string_lossy().into_owned();
        let free: unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void =
            transmute_slot(api, slots::ALLOCATOR_FREE);
        let _ = check(free(allocator, raw as *mut c_void), api);
        Some(name)
    }

    /// 一个已加载的 ONNX 会话（懒创建，失败后不再重试同一模型）。
    pub struct OnnxSession {
        runtime: Arc<OnnxRuntime>,
        env: *mut c_void,
        session: *mut c_void,
        allocator: *mut c_void,
        input_names: Vec<String>,
        output_name: String,
        output_dims: Vec<i64>,
        output_type: i32,
    }

    unsafe impl Send for OnnxSession {}
    unsafe impl Sync for OnnxSession {}

    impl OnnxSession {
        pub fn create(runtime: Arc<OnnxRuntime>, model_path: &Path) -> Result<Self, String> {
            let api: &OnnxRuntime = &runtime;
            unsafe {
                let create_env: CreateEnv = transmute_slot(api, slots::CREATE_ENV);
                let mut env: *mut c_void = std::ptr::null_mut();
                check(
                    create_env(
                        ORT_LOGGING_LEVEL_WARNING,
                        b"lunac-embed\0".as_ptr() as *const c_char,
                        &mut env,
                    ),
                    api,
                )?;
                if env.is_null() {
                    return Err("CreateEnv returned null".to_string());
                }
                let create_options: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                    transmute_slot(api, slots::CREATE_SESSION_OPTIONS);
                let mut options: *mut c_void = std::ptr::null_mut();
                let status = create_options(&mut options);
                if let Err(error) = check(status, api) {
                    let release_env: unsafe extern "system" fn(*mut c_void) =
                        transmute_slot(api, slots::RELEASE_ENV);
                    release_env(env);
                    return Err(error);
                }
                let set_graph: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void =
                    transmute_slot(api, slots::SET_SESSION_GRAPH_OPTIMIZATION_LEVEL);
                let _ = check(set_graph(options, ORT_ENABLE_ALL), api);
                let set_threads: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void =
                    transmute_slot(api, slots::SET_INTRA_OP_NUM_THREADS);
                let threads = std::thread::available_parallelism()
                    .map(|value| value.get())
                    .unwrap_or(2)
                    .clamp(1, 4) as i32;
                let _ = check(set_threads(options, threads), api);

                let create_session: CreateSession = transmute_slot(api, slots::CREATE_SESSION);
                let mut session: *mut c_void = std::ptr::null_mut();
                let wide = wide(model_path);
                let status = create_session(env, wide.as_ptr(), options, &mut session);
                let release_options: unsafe extern "system" fn(*mut c_void) =
                    transmute_slot(api, slots::RELEASE_SESSION_OPTIONS);
                release_options(options);
                if let Err(error) = check(status, api) {
                    let release_env: unsafe extern "system" fn(*mut c_void) =
                        transmute_slot(api, slots::RELEASE_ENV);
                    release_env(env);
                    return Err(error);
                }
                if session.is_null() {
                    let release_env: unsafe extern "system" fn(*mut c_void) =
                        transmute_slot(api, slots::RELEASE_ENV);
                    release_env(env);
                    return Err("CreateSession returned null".to_string());
                }

                let get_allocator: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                    transmute_slot(api, slots::GET_ALLOCATOR_WITH_DEFAULT_OPTIONS);
                let mut allocator: *mut c_void = std::ptr::null_mut();
                let _ = check(get_allocator(&mut allocator), api);

                let mut input_count = 0usize;
                let get_input_count: CountOut =
                    transmute_slot(api, slots::SESSION_GET_INPUT_COUNT);
                if let Err(error) = check(get_input_count(session, &mut input_count), api) {
                    Self::release_raw(api, env, session);
                    return Err(error);
                }
                let mut input_names = Vec::with_capacity(input_count);
                for index in 0..input_count {
                    if let Some(name) = read_name(api, session, allocator, index, false) {
                        input_names.push(name);
                    }
                }

                let mut output_count = 0usize;
                let get_output_count: CountOut =
                    transmute_slot(api, slots::SESSION_GET_OUTPUT_COUNT);
                if let Err(error) = check(get_output_count(session, &mut output_count), api) {
                    Self::release_raw(api, env, session);
                    return Err(error);
                }
                if output_count == 0 {
                    Self::release_raw(api, env, session);
                    return Err("ONNX model exposes no outputs".to_string());
                }
                let output_name = read_name(api, session, allocator, 0, true)
                    .ok_or_else(|| "ONNX output name unavailable".to_string())?;
                let (output_dims, output_type) =
                    Self::output_shape(api, session).unwrap_or_else(|_| (vec![-1, -1], ONNX_FLOAT));

                Ok(Self {
                    runtime,
                    env,
                    session,
                    allocator,
                    input_names,
                    output_name,
                    output_dims,
                    output_type,
                })
            }
        }

        unsafe fn output_shape(
            api: &OnnxRuntime,
            session: *mut c_void,
        ) -> Result<(Vec<i64>, i32), String> {
            let get_type_info: unsafe extern "system" fn(
                *const c_void,
                usize,
                *mut *mut c_void,
            ) -> *mut c_void = transmute_slot(api, slots::SESSION_GET_OUTPUT_TYPE_INFO);
            let mut type_info: *mut c_void = std::ptr::null_mut();
            check(get_type_info(session, 0, &mut type_info), api)?;
            if type_info.is_null() {
                return Err("ONNX output type info unavailable".to_string());
            }
            let cast: unsafe extern "system" fn(*const c_void, *mut *const c_void) -> *mut c_void =
                transmute_slot(api, slots::CAST_TYPE_INFO_TO_TENSOR_INFO);
            let mut tensor_info: *const c_void = std::ptr::null();
            let status = cast(type_info, &mut tensor_info);
            let result = (|| -> Result<(Vec<i64>, i32), String> {
                check(status, api)?;
                if tensor_info.is_null() {
                    return Err("ONNX output is not a tensor".to_string());
                }
                let get_count: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void =
                    transmute_slot(api, slots::GET_DIMENSIONS_COUNT);
                let mut count = 0usize;
                check(get_count(tensor_info, &mut count), api)?;
                let mut dims = vec![0i64; count];
                let get_dims: unsafe extern "system" fn(
                    *const c_void,
                    *mut i64,
                    usize,
                ) -> *mut c_void = transmute_slot(api, slots::GET_DIMENSIONS);
                check(get_dims(tensor_info, dims.as_mut_ptr(), count), api)?;
                let get_type: unsafe extern "system" fn(*const c_void, *mut i32) -> *mut c_void =
                    transmute_slot(api, slots::GET_TENSOR_ELEMENT_TYPE);
                let mut element_type = ONNX_FLOAT;
                check(get_type(tensor_info, &mut element_type), api)?;
                Ok((dims, element_type))
            })();
            let release: unsafe extern "system" fn(*mut c_void) =
                transmute_slot(api, slots::RELEASE_TYPE_INFO);
            release(type_info);
            result
        }

        fn release_raw(api: &OnnxRuntime, env: *mut c_void, session: *mut c_void) {
            unsafe {
                if !session.is_null() {
                    let release_session: unsafe extern "system" fn(*mut c_void) =
                        transmute_slot(api, slots::RELEASE_SESSION);
                    release_session(session);
                }
                if !env.is_null() {
                    let release_env: unsafe extern "system" fn(*mut c_void) =
                        transmute_slot(api, slots::RELEASE_ENV);
                    release_env(env);
                }
            }
        }

        /// 跑一次会话：WordPiece/BPE → INT64 张量 → Run → mean pooling。
        pub fn run(&self, tokenizer: &HfTokenizer, text: &str) -> Option<Vec<f32>> {
            let api: &OnnxRuntime = &self.runtime;
            let tokens = tokenizer.encode(text, MAX_TOKENS);
            let seq = tokens.input_ids.len();
            if seq == 0 {
                return None;
            }
            let shape: [i64; 2] = [1, seq as i64];
            unsafe {
                let create_memory: unsafe extern "system" fn(i32, i32, *mut *mut c_void) -> *mut c_void =
                    transmute_slot(api, slots::CREATE_CPU_MEMORY_INFO);
                let mut memory_info: *mut c_void = std::ptr::null_mut();
                if !check(create_memory(ORT_DEVICE_ALLOCATOR, ORT_MEM_TYPE_DEFAULT, &mut memory_info), api).is_ok()
                {
                    return None;
                }
                let release_memory: unsafe extern "system" fn(*mut c_void) =
                    transmute_slot(api, slots::RELEASE_MEMORY_INFO);
                let create_tensor: CreateTensorWithData =
                    transmute_slot(api, slots::CREATE_TENSOR_WITH_DATA_AS_ORT_VALUE);
                let release_value: unsafe extern "system" fn(*mut c_void) =
                    transmute_slot(api, slots::RELEASE_VALUE);

                let mut ids = tokens.input_ids.clone();
                let mut mask = tokens.attention_mask.clone();
                let mut types = tokens.token_type_ids.clone();
                let mut names: Vec<std::ffi::CString> = Vec::new();
                let mut values: Vec<*mut c_void> = Vec::new();

                let push_tensor = |name: &str,
                                   data: &mut Vec<i64>,
                                   names: &mut Vec<std::ffi::CString>,
                                   values: &mut Vec<*mut c_void>|
                 -> bool {
                    let Ok(c_name) = std::ffi::CString::new(name) else {
                        return false;
                    };
                    let mut value: *mut c_void = std::ptr::null_mut();
                    let bytes = data.len() * std::mem::size_of::<i64>();
                    let status = create_tensor(
                        memory_info,
                        data.as_mut_ptr() as *mut std::ffi::c_void,
                        bytes,
                        shape.as_ptr(),
                        shape.len(),
                        ONNX_INT64,
                        &mut value,
                    );
                    if !status.is_null() || value.is_null() {
                        let _ = status_text(status, api);
                        return false;
                    }
                    names.push(c_name);
                    values.push(value);
                    true
                };

                let single_input = self.input_names.len() == 1;
                for name in &self.input_names {
                    let lower = name.to_ascii_lowercase();
                    let ok = if lower.contains("attention") {
                        push_tensor(name, &mut mask, &mut names, &mut values)
                    } else if lower.contains("token_type") || lower.contains("segment") {
                        push_tensor(name, &mut types, &mut names, &mut values)
                    } else if lower.contains("input_ids") || lower.contains("input") || single_input {
                        push_tensor(name, &mut ids, &mut names, &mut values)
                    } else {
                        // 未识别的可选输入（position_ids / pixel_values ...）不猜：跳过。
                        continue;
                    };
                    if !ok {
                        for value in values.drain(..) {
                            release_value(value);
                        }
                        release_memory(memory_info);
                        return None;
                    }
                }
                if values.is_empty() {
                    release_memory(memory_info);
                    return None;
                }

                let Some(output_length) = resolve_output_len(&self.output_dims, seq) else {
                    for value in values.drain(..) {
                        release_value(value);
                    }
                    release_memory(memory_info);
                    return None;
                };
                let mut output_shape: Vec<i64> =
                    resolve_output_shape(&self.output_dims, seq).unwrap_or_else(|| {
                        vec![1, seq as i64, self.output_dims.last().copied().unwrap_or(0)]
                    });
                if output_shape.is_empty() {
                    output_shape = vec![1, output_length as i64];
                }
                let create_output: CreateTensor =
                    transmute_slot(api, slots::CREATE_TENSOR_AS_ORT_VALUE);
                let mut output: *mut c_void = std::ptr::null_mut();
                let status = create_output(
                    self.allocator,
                    output_shape.as_ptr(),
                    output_shape.len(),
                    self.output_type,
                    &mut output,
                );
                if !check(status, api).is_ok() || output.is_null() {
                    for value in values.drain(..) {
                        release_value(value);
                    }
                    release_memory(memory_info);
                    return None;
                }

                let name_ptrs: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
                let Ok(output_name) = std::ffi::CString::new(self.output_name.clone()) else {
                    for value in values.drain(..) {
                        release_value(value);
                    }
                    release_value(output);
                    release_memory(memory_info);
                    return None;
                };
                let output_name_ptrs = [output_name.as_ptr() as *const c_char];
                let mut outputs = [output as *mut c_void];
                let run: Run = transmute_slot(api, slots::RUN);
                let status = run(
                    self.session,
                    std::ptr::null(),
                    name_ptrs.as_ptr(),
                    values.as_ptr() as *const *const c_void,
                    values.len(),
                    output_name_ptrs.as_ptr(),
                    1,
                    outputs.as_mut_ptr(),
                );
                let run_result = check(status, api);
                for value in values.drain(..) {
                    release_value(value);
                }
                release_memory(memory_info);
                if let Err(_error) = run_result {
                    release_value(output);
                    return None;
                }

                let get_data: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> *mut c_void =
                    transmute_slot(api, slots::GET_TENSOR_MUTABLE_DATA);
                let mut data_ptr: *mut c_void = std::ptr::null_mut();
                let status = get_data(output, &mut data_ptr);
                let ok = check(status, api).is_ok() && !data_ptr.is_null();
                let pooled = if ok && self.output_type == ONNX_FLOAT && output_length > 0 {
                    let values = std::slice::from_raw_parts(data_ptr as *const f32, output_length);
                    if output_shape.len() >= 3 {
                        let hidden = *output_shape.last().unwrap_or(&0) as usize;
                        mean_pool(values, seq, hidden, &tokens.attention_mask)
                    } else {
                        Some(values.to_vec())
                    }
                } else {
                    None
                };
                release_value(output);
                pooled.filter(|vector| !vector.is_empty() && vector.iter().all(|value| value.is_finite()))
            }
        }
    }

    impl Drop for OnnxSession {
        fn drop(&mut self) {
            Self::release_raw(&self.runtime, self.env, self.session);
        }
    }

    fn resolve_output_shape(dims: &[i64], seq: usize) -> Option<Vec<i64>> {
        if dims.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(dims.len());
        for (index, dim) in dims.iter().enumerate() {
            if *dim > 0 {
                out.push(*dim);
                continue;
            }
            if index == 0 {
                out.push(1);
            } else if index + 1 == dims.len() && dims.len() > 2 {
                // 最后一维（hidden size）是动态的 ⇒ 无法预分配输出，交给上层降级。
                return None;
            } else {
                out.push(seq as i64);
            }
        }
        Some(out)
    }

    fn resolve_output_len(dims: &[i64], seq: usize) -> Option<usize> {
        let shape = resolve_output_shape(dims, seq)?;
        let mut total = 1usize;
        for dim in shape {
            total = total.checked_mul(dim.max(0) as usize)?;
        }
        if total == 0 {
            None
        } else {
            Some(total)
        }
    }
}

// ── 纯 Rust 嵌入式 ONNX 执行器（A2，tract-onnx）────────────────────

/// 进程级单驻留：同一 `.onnx` 只解析 / 优化一次，所有 chat session / 子代理共享。
#[cfg(windows)]
mod tract_engine {
    use super::{file_version, mean_pool, HfTokenizer, MAX_TOKENS};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, OnceLock};

    use tract_onnx::prelude::*;

    /// 嵌入式引擎标识（探针 / 日志用；与 `onnxruntime.dll` 的 `ort-dll` 区分）。
    pub const ENGINE_TAG: &str = "tract-embedded";
    /// 未安装 `onnxruntime.dll` 时报告的版本字符串。
    pub const VERSION: &str = "tract-onnx-0.21";

    /// 进程内 `HashMap<模型路径, 已优化 RunnableModel>`。
    fn sessions() -> &'static Mutex<HashMap<PathBuf, Arc<TractOnnxSession>>> {
        static SESSIONS: OnceLock<Mutex<HashMap<PathBuf, Arc<TractOnnxSession>>>> =
            OnceLock::new();
        SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// 纯 Rust ONNX 会话：`RunnableModel` 只读，可被多线程同时 `run(&self, ...)`。
    pub struct TractOnnxSession {
        model: TypedRunnableModel<TypedModel>,
        input_names: Vec<String>,
        version: (u64, u64),
    }

    impl TractOnnxSession {
        fn load(path: &Path) -> Result<Self, String> {
            let model = tract_onnx::onnx()
                .model_for_path(path)
                .map_err(|error| format!("tract-onnx 解析失败: {error}"))?
                .into_optimized()
                .map_err(|error| format!("tract-onnx 优化失败: {error}"))?
                .into_runnable()
                .map_err(|error| format!("tract-onnx 执行计划失败: {error}"))?;
            let input_names: Vec<String> = model
                .model()
                .inputs
                .iter()
                .map(|outlet| model.model().node(outlet.node).name.clone())
                .collect();
            Ok(Self {
                model,
                input_names,
                version: file_version(path),
            })
        }

        /// 取进程内共享实例；首次调用解析 + 优化，之后零成本命中。
        ///
        /// `(mtime, len)` 变了（用户替换 / 升级模型）才重建，避免读到半截权重。
        pub fn shared(path: &Path) -> Option<Arc<Self>> {
            let version = file_version(path);
            if version == (0, 0) {
                super::record_onnx_error(
                    "tract-onnx 模型缺失",
                    path.display(),
                );
                return None;
            }
            let mut cache = match sessions().lock() {
                Ok(cache) => cache,
                Err(poisoned) => {
                    super::record_onnx_error(
                        "tract-onnx 会话缓存锁",
                        poisoned.to_string(),
                    );
                    return None;
                }
            };
            if let Some(existing) = cache.get(path) {
                if existing.version == version {
                    return Some(Arc::clone(existing));
                }
            }
            cache.remove(path);
            match Self::load(path) {
                Ok(session) => {
                    let session = Arc::new(session);
                    cache.insert(path.to_path_buf(), Arc::clone(&session));
                    Some(session)
                }
                Err(error) => {
                    super::record_onnx_error("tract-onnx 会话加载", &error);
                    None
                }
            }
        }

        /// 一次前向：tokenizer → INT64 `[1, seq]` 张量 → 输出池化。
        pub fn run(&self, tokenizer: &HfTokenizer, text: &str) -> Option<Vec<f32>> {
            let tokens = tokenizer.encode(text, MAX_TOKENS);
            let seq = tokens.input_ids.len();
            if seq == 0 {
                super::record_onnx_error("tract-onnx 推理", "tokenizer 返回空序列");
                return None;
            }
            if self.input_names.is_empty() {
                super::record_onnx_error("tract-onnx 推理", "ONNX 图没有输入张量");
                return None;
            }
            // 按 ONNX 图里**真实的输入名 / 数量**装配张量：1 / 2 / 3 输入的
            // embedding 模型（input_ids / attention_mask / token_type_ids）都能跑。
            let mut inputs = TVec::new();
            for name in &self.input_names {
                let lower = name.to_ascii_lowercase();
                let data: Vec<i64> = if lower.contains("attention") {
                    tokens.attention_mask.clone()
                } else if lower.contains("token_type") || lower.contains("segment") {
                    tokens.token_type_ids.clone()
                } else if lower.contains("position") {
                    // 位置编码：0..seq（部分 BERT 变体把它当显式输入）。
                    (0..seq as i64).collect()
                } else if lower.contains("input_ids")
                    || lower.contains("input")
                    || self.input_names.len() == 1
                {
                    tokens.input_ids.clone()
                } else {
                    // 不认识的输入（pixel_values / past_key_values ...）不猜。
                    super::record_onnx_error(
                        "tract-onnx 推理",
                        format!("无法识别的 ONNX 输入名: {name}"),
                    );
                    return None;
                };
                let array = match tract_ndarray::Array2::from_shape_vec((1, seq), data) {
                    Ok(array) => array,
                    Err(error) => {
                        super::record_onnx_error(
                            "tract-onnx 输入张量",
                            format!("{name}: {error}"),
                        );
                        return None;
                    }
                };
                inputs.push(array.into_tvalue());
            }
            if inputs.len() != self.input_names.len() {
                super::record_onnx_error(
                    "tract-onnx 推理",
                    format!(
                        "张量数量不匹配: {} != {}",
                        inputs.len(),
                        self.input_names.len()
                    ),
                );
                return None;
            }
            let outputs = match self.model.run(inputs) {
                Ok(outputs) => outputs,
                Err(error) => {
                    super::record_onnx_error("tract-onnx 执行", error);
                    return None;
                }
            };
            let Some(output) = outputs.first() else {
                super::record_onnx_error("tract-onnx 执行", "模型没有返回输出张量");
                return None;
            };
            let tensor = match output.cast_to::<f32>() {
                Ok(tensor) => tensor,
                Err(error) => {
                    super::record_onnx_error("tract-onnx 输出转换", error);
                    return None;
                }
            };
            let view = match tensor.to_array_view::<f32>() {
                Ok(view) => view,
                Err(error) => {
                    super::record_onnx_error("tract-onnx 输出视图", error);
                    return None;
                }
            };
            let shape: Vec<usize> = view.shape().to_vec();
            let values: Vec<f32> = view.iter().copied().collect();
            if values.is_empty() {
                super::record_onnx_error("tract-onnx 输出", "输出张量为空");
                return None;
            }
            let pooled = if shape.len() >= 3 && shape.get(1).copied() == Some(seq) {
                // `[1, seq, dim]`：按 attention_mask 做 mean pooling。
                let hidden = values.len() / seq;
                match mean_pool(&values, seq, hidden, &tokens.attention_mask) {
                    Some(vector) => Some(vector),
                    None => {
                        super::record_onnx_error("tract-onnx 池化", "mean pooling 失败");
                        None
                    }
                }
            } else {
                // `[1, dim]`（或已经池化的 `[1, 1, dim]`）：直接当句向量。
                Some(values)
            };
            let pooled = pooled.filter(|vector| {
                !vector.is_empty() && vector.iter().all(|value| value.is_finite())
            });
            if pooled.is_none() {
                super::record_onnx_error("tract-onnx 输出", "向量为空或含非有限值");
            }
            pooled
        }
    }
}

/// ONNX embedding 后端：有 `onnxruntime.dll` 时走动态 ORT 加速器，否则用内置
/// 纯 Rust `tract-onnx` 直接执行 `.onnx`（裸机零外部依赖）。
#[cfg(windows)]
pub struct OnnxEmbedBackend {
    model_id: String,
    model_path: PathBuf,
    tokenizer: HfTokenizer,
    dim: Option<usize>,
    /// 动态加载的 `onnxruntime.dll`（可选加速器）。
    runtime: Option<Arc<onnx_rt::OnnxRuntime>>,
    /// 纯 Rust 嵌入式会话（无 DLL 时使用；懒加载，进程内共享）。
    tract: Mutex<Option<Arc<tract_engine::TractOnnxSession>>>,
    session: Mutex<Option<Arc<onnx_rt::OnnxSession>>>,
    session_failed: Mutex<bool>,
}

#[cfg(windows)]
impl OnnxEmbedBackend {
    /// 发现并验证 ONNX 后端；任何一步缺失都返回 `None`（不 panic、不等待）。
    pub fn probe(root: &Path) -> Option<Arc<Self>> {
        probe_onnx_cached(&paths::embedding_models_dir(root))
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn dim(&self) -> Option<usize> {
        self.dim
    }

    pub fn runtime_version(&self) -> &str {
        match &self.runtime {
            Some(runtime) => &runtime.version,
            None => tract_engine::VERSION,
        }
    }

    /// 实际生效的 ONNX 引擎：`ort-dll`（外部 `onnxruntime.dll`）或
    /// `tract-embedded`（`lunac-daemon.exe` 内置纯 Rust）。
    pub fn runtime_tag(&self) -> &'static str {
        if self.runtime.is_some() {
            "ort-dll"
        } else {
            tract_engine::ENGINE_TAG
        }
    }

    /// 懒加载进程内共享的 `tract-onnx` 会话（DLL 会话失败时的兜底）。
    fn tract_session(&self) -> Option<Arc<tract_engine::TractOnnxSession>> {
        if let Ok(guard) = self.tract.lock() {
            if let Some(session) = guard.as_ref() {
                return Some(Arc::clone(session));
            }
        }
        let loaded = tract_engine::TractOnnxSession::shared(&self.model_path);
        if let Ok(mut guard) = self.tract.lock() {
            *guard = loaded.clone();
        }
        loaded
    }

    fn session(&self) -> Option<Arc<onnx_rt::OnnxSession>> {
        let runtime = self.runtime.as_ref()?;
        if let Ok(guard) = self.session.lock() {
            if let Some(session) = guard.as_ref() {
                return Some(Arc::clone(session));
            }
        }
        if let Ok(failed) = self.session_failed.lock() {
            if *failed {
                return None;
            }
        }
        let created = onnx_rt::OnnxSession::create(Arc::clone(runtime), &self.model_path);
        match created {
            Ok(session) => {
                let session = Arc::new(session);
                if let Ok(mut guard) = self.session.lock() {
                    *guard = Some(Arc::clone(&session));
                }
                Some(session)
            }
            Err(error) => {
                crate::log::warn(format!(
                    "[semantic/onnx] onnxruntime 会话创建失败: {error}"
                ));
                record_onnx_error("onnxruntime 会话创建", &error);
                if let Ok(mut failed) = self.session_failed.lock() {
                    *failed = true;
                }
                None
            }
        }
    }

    /// 推理一条文本，返回量化向量；任何失败都返回 `None`。
    pub fn embed(&self, text: &str) -> Option<QuantizedVec> {
        if text.trim().is_empty() {
            return None;
        }
        // ① 外部 `onnxruntime.dll`（若已安装且能建会话）。
        if let Some(session) = self.session() {
            if let Some(pooled) = session.run(&self.tokenizer, text) {
                return Some(mind_embed::quantize_f32(&self.model_id, &pooled));
            }
        }
        // ② 内置纯 Rust `tract-onnx`（裸机 / DLL 会话失败时的主路径）。
        let pooled = self.tract_session()?.run(&self.tokenizer, text)?;
        Some(mind_embed::quantize_f32(&self.model_id, &pooled))
    }
}

#[cfg(windows)]
fn probe_onnx_cached(model_dir: &Path) -> Option<Arc<OnnxEmbedBackend>> {
    struct Entry {
        signature: Vec<(u64, u64)>,
        backend: Option<Arc<OnnxEmbedBackend>>,
    }
    fn cache() -> &'static Mutex<HashMap<PathBuf, Entry>> {
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, Entry>>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    let models = discover_local_models(model_dir);
    let model = models.iter().find(|model| model.backend == "onnx")?;
    bge::log_compat(model_dir, model);
    let tokenizer_path = model.tokenizer_path.clone()?;
    // `onnxruntime.dll` 只是可选加速器：缺失时用内置 `tract-onnx` 直接跑 `.onnx`。
    let dll = find_onnxruntime_dll(model_dir);
    let signature = vec![
        dll.as_ref().map(|path| file_version(path)).unwrap_or((0, 0)),
        file_version(&model.model_path),
        file_version(&tokenizer_path),
        file_version(&model_dir.join("manifest.json")),
    ];
    if let Ok(cache) = cache().lock() {
        if let Some(entry) = cache.get(model_dir) {
            if entry.signature == signature {
                return entry.backend.clone();
            }
        }
    }
    let backend = (|| {
        let tokenizer = HfTokenizer::from_file(&tokenizer_path)?;
        // (a) 有 DLL 且 `OrtGetApiBase` 绑定成功 → 动态 ORT 加速器。
        let runtime = dll
            .as_deref()
            .and_then(onnx_rt::OnnxRuntime::load)
            .map(Arc::new);
        // (b) 没有 DLL（或绑定失败）→ 内置纯 Rust `tract-onnx`；
        //     `shared` 会在进程内缓存优化后的 `RunnableModel`，只加载一次。
        let tract = if runtime.is_none() {
            tract_engine::TractOnnxSession::shared(&model.model_path)
        } else {
            None
        };
        if runtime.is_none() && tract.is_none() {
            return None;
        }
        Some(Arc::new(OnnxEmbedBackend {
            model_id: if model.model_id.trim().is_empty() {
                "onnx-embedding".to_string()
            } else {
                model.model_id.clone()
            },
            model_path: model.model_path.clone(),
            tokenizer,
            dim: model.dim,
            runtime,
            tract: Mutex::new(tract),
            session: Mutex::new(None),
            session_failed: Mutex::new(false),
        }))
    })();
    if let Ok(mut cache) = cache().lock() {
        cache.insert(model_dir.to_path_buf(), Entry { signature, backend: backend.clone() });
    }
    backend
}

#[cfg(windows)]
impl crate::mind_embed::EmbedBackend for OnnxEmbedBackend {
    fn model(&self) -> &str {
        &self.model_id
    }

    fn embed(&self, text: &str) -> Option<QuantizedVec> {
        OnnxEmbedBackend::embed(self, text)
    }
}

// 非 Windows 平台：ONNX Runtime 不做假装，直接报告不可用。
#[cfg(not(windows))]
#[derive(Clone)]
pub struct OnnxEmbedBackend {
    model_id: String,
    dim: Option<usize>,
}

#[cfg(not(windows))]
impl OnnxEmbedBackend {
    pub fn probe(_root: &Path) -> Option<Arc<Self>> {
        None
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn dim(&self) -> Option<usize> {
        self.dim
    }

    pub fn embed(&self, _text: &str) -> Option<QuantizedVec> {
        None
    }
}

// ── llama.cpp（HTTP / 子进程）────────────────────────────────────────

/// llama.cpp 的 embedding 后端。
///
/// 支持三种形态，任一可用即可：
///   1. `LUNAC_LLAMA_EMBED_URL` / `LUNAC_EMBED_URL` 指向 `llama-server` 的
///      OpenAI 兼容 `/v1/embeddings`；
///   2. 同一端点上的 llama.cpp 原生 `/embedding`；
///   3. 磁盘上的 `llama-embedding.exe` + `.gguf`，走带 `CREATE_NO_WINDOW` 的子进程。
#[derive(Clone, Debug)]
pub struct LlamaCppEmbedBackend {
    model_id: String,
    endpoint: Option<String>,
    model_path: Option<PathBuf>,
    embed_exe: Option<PathBuf>,
}

impl LlamaCppEmbedBackend {
    /// 从环境变量 / 模型目录发现 llama.cpp；什么都没配时返回 `None`。
    pub fn discover(root: &Path) -> Option<Self> {
        Self::discover_in(&paths::embedding_models_dir(root))
    }

    /// 从指定模型目录发现（供测试 / 自定义安装目录复用）。
    pub fn discover_in(model_dir: &Path) -> Option<Self> {
        let endpoint = std::env::var("LUNAC_LLAMA_EMBED_URL")
            .ok()
            .or_else(|| std::env::var("LUNAC_EMBED_URL").ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let model = discover_local_models(model_dir)
            .into_iter()
            .find(|model| model.backend == "llama_cpp");
        let embed_exe = find_llama_binary(model_dir);
        let has_subprocess = model.is_some() && embed_exe.is_some();
        if endpoint.is_none() && !has_subprocess {
            return None;
        }
        Some(Self {
            model_id: model
                .as_ref()
                .map(|model| model.model_id.clone())
                .filter(|id| !id.trim().is_empty())
                .unwrap_or_else(|| "llama-cpp-embedding".to_string()),
            endpoint,
            model_path: model.map(|model| model.model_path),
            embed_exe,
        })
    }

    /// 测试 / 显式配置用构造器（只走 HTTP）。
    pub fn with_endpoint(endpoint: &str, model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            endpoint: Some(endpoint.trim().to_string()),
            model_path: None,
            embed_exe: None,
        }
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    pub fn model_path(&self) -> Option<&Path> {
        self.model_path.as_deref()
    }

    /// 推理一条文本；HTTP 失败后自动尝试子进程，全部失败返回 `None`。
    pub fn embed(&self, text: &str) -> Option<QuantizedVec> {
        if text.trim().is_empty() {
            return None;
        }
        if let Some(values) = self.embed_http(text) {
            return Some(mind_embed::quantize_f32(&self.model_id, &values));
        }
        if let Some(values) = self.embed_subprocess(text) {
            return Some(mind_embed::quantize_f32(&self.model_id, &values));
        }
        None
    }

    fn embed_http(&self, text: &str) -> Option<Vec<f32>> {
        let endpoint = self.endpoint.as_deref()?;
        let client = http_client(endpoint)?;
        for url in candidate_urls(endpoint) {
            let payload = serde_json::json!({
                "model": self.model_id,
                "input": text,
                "content": text,
            });
            let response = match client.post(&url).json(&payload).send() {
                Ok(response) => response,
                Err(_) => continue,
            };
            if !response.status().is_success() {
                continue;
            }
            let value: Value = match response.json() {
                Ok(value) => value,
                Err(_) => continue,
            };
            if let Some(values) = parse_embedding_value(&value) {
                return Some(values);
            }
        }
        None
    }

    fn embed_subprocess(&self, text: &str) -> Option<Vec<f32>> {
        let exe = self.embed_exe.as_deref()?;
        let model = self.model_path.as_deref()?;
        let mut command = std::process::Command::new(exe);
        command
            .arg("-m")
            .arg(model)
            .arg("-p")
            .arg(text)
            .arg("--embd-output-format")
            .arg("json")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().ok()?;
        let deadline = Instant::now() + Duration::from_millis(LLAMA_SUBPROCESS_TIMEOUT_MS);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return None;
                    }
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(_) => return None,
            }
        }
        let mut buffer = Vec::new();
        child.stdout.take()?.read_to_end(&mut buffer).ok()?;
        if buffer.len() > 8 * 1024 * 1024 {
            return None;
        }
        let text = String::from_utf8_lossy(&buffer);
        let value: Value = serde_json::from_str(text.trim()).ok()?;
        parse_embedding_value(&value)
    }
}

impl crate::mind_embed::EmbedBackend for LlamaCppEmbedBackend {
    fn model(&self) -> &str {
        &self.model_id
    }

    fn embed(&self, text: &str) -> Option<QuantizedVec> {
        LlamaCppEmbedBackend::embed(self, text)
    }
}

/// 解析 OpenAI `/v1/embeddings` 与 llama.cpp 原生 `/embedding` 的响应。
///
/// 兼容：
///   · `{"data":[{"embedding":[...]}]}`
///   · `{"embedding":[...]}` / `{"embeddings":[[...]]}`
///   · `[{"embedding":[...]}]`
///   · `{"content":[{"embedding":[...]}]}`
pub fn parse_embedding_value(value: &Value) -> Option<Vec<f32>> {
    let as_vector = |candidate: &Value| -> Option<Vec<f32>> {
        let array = candidate.as_array()?;
        let vector: Vec<f32> = array
            .iter()
            .filter_map(|item| item.as_f64().map(|number| number as f32))
            .collect();
        if vector.is_empty() {
            None
        } else {
            Some(vector)
        }
    };

    // OpenAI 格式。
    if let Some(first) = value.get("data").and_then(Value::as_array).and_then(|items| items.first())
    {
        if let Some(vector) = first.get("embedding").and_then(as_vector) {
            return Some(vector);
        }
    }
    // llama.cpp 原生单条。
    if let Some(vector) = value.get("embedding").and_then(as_vector) {
        return Some(vector);
    }
    if let Some(first) = value
        .get("embeddings")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
    {
        if let Some(vector) = as_vector(first) {
            return Some(vector);
        }
    }
    // llama.cpp `/embedding` 数组形态。
    if let Some(first) = value.as_array().and_then(|items| items.first()) {
        if let Some(vector) = first.get("embedding").and_then(as_vector) {
            return Some(vector);
        }
        if let Some(vector) = as_vector(first) {
            return Some(vector);
        }
    }
    // 老版本 `content[]` 包装。
    if let Some(first) = value
        .get("content")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
    {
        if let Some(vector) = first.get("embedding").and_then(as_vector) {
            return Some(vector);
        }
    }
    None
}

fn candidate_urls(endpoint: &str) -> Vec<String> {
    let base = endpoint.trim_end_matches('/');
    let mut out: Vec<String> = Vec::new();
    if base.ends_with("/v1/embeddings") || base.ends_with("/embedding") {
        out.push(base.to_string());
        return out;
    }
    if let Some(prefix) = base.strip_suffix("/v1") {
        out.push(format!("{prefix}/v1/embeddings"));
        out.push(format!("{prefix}/embedding"));
        return out;
    }
    out.push(format!("{base}/v1/embeddings"));
    out.push(format!("{base}/embedding"));
    out
}

fn http_client(endpoint: &str) -> Option<reqwest::blocking::Client> {
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(LOCAL_EMBED_TIMEOUT_MS))
        .no_proxy();
    if !is_loopback_endpoint(endpoint) {
        // 远端 sidecar 也允许，但同样保持短超时；这里只是显式关掉环境代理。
        builder = builder.no_proxy();
    }
    builder.build().ok()
}

fn is_loopback_endpoint(endpoint: &str) -> bool {
    let Ok(url) = url::Url::parse(endpoint) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_matches(|ch| ch == '[' || ch == ']');
    host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host == "0.0.0.0"
        || host.starts_with("127.")
}

// ── 多后端 RRF 融合 ─────────────────────────────────────────────────

/// 多路排名 RRF 融合：`score = Σ 1 / (k + rank)`（`rank` 从 1 开始）。
///
/// 这是 `mind_embed::rrf_fuse` 的 N 路版本：ONNX 排名 + llama.cpp 排名 +
/// 内置 n-gram 排名 + FTS5 BM25 排名可以一次性融合，同分按 key 升序稳定排序。
pub fn rrf_fuse_many<T>(rankings: &[Vec<(T, f32)>], k: f32) -> Vec<(T, f32)>
where
    T: Clone + Eq + std::hash::Hash + Ord,
{
    let k = if k.is_finite() && k > 0.0 { k } else { 60.0 };
    let mut scores: HashMap<T, f64> = HashMap::new();
    for ranking in rankings {
        let mut ordered: Vec<&(T, f32)> = ranking.iter().collect();
        ordered.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        for (index, (key, _score)) in ordered.iter().enumerate() {
            *scores.entry((*key).clone()).or_insert(0.0) += 1.0 / (f64::from(k) + index as f64 + 1.0);
        }
    }
    let mut fused: Vec<(T, f32)> = scores
        .into_iter()
        .map(|(key, score)| (key, score as f32))
        .collect();
    fused.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    fused
}

// ── 组合器 ───────────────────────────────────────────────────────────

/// 内置后端标签（永远可用）。
pub const BUILTIN_BACKEND_TAG: &str = mind_embed::BUILTIN_MODEL;
/// 词法后端标签：查询热路径已切到进程内 Okapi BM25（RAM 倒排表）。
pub const BM25_BACKEND_TAG: &str = "bm25-ram";

/// ONNX + llama.cpp + 内置 n-gram 的组合器。
#[derive(Clone)]
pub struct HybridEmbedder {
    mode: EmbedBackendMode,
    onnx: Option<Arc<OnnxEmbedBackend>>,
    llama: Option<Arc<LlamaCppEmbedBackend>>,
    builtin: mind_embed::BuiltinHashInt8,
}

impl HybridEmbedder {
    /// 探测指定根下的所有本地后端（结果按 (root, manifest/权重版本) 缓存）。
    pub fn from_root(root: &Path) -> Self {
        Self::from_root_with_mode(root, EmbedBackendMode::from_env())
    }

    /// 指定模式探测（测试 / 显式配置用）。
    pub fn from_root_with_mode(root: &Path, mode: EmbedBackendMode) -> Self {
        let model_dir = paths::embedding_models_dir(root);
        let onnx = if mode.allows_onnx() {
            OnnxEmbedBackend::probe(root)
        } else {
            None
        };
        let llama = if mode.allows_llama_cpp() {
            LlamaCppEmbedBackend::discover_in(&model_dir).map(Arc::new)
        } else {
            None
        };
        Self {
            mode,
            onnx,
            llama,
            builtin: mind_embed::BuiltinHashInt8::new(),
        }
    }

    pub fn mode(&self) -> EmbedBackendMode {
        self.mode
    }

    pub fn onnx(&self) -> Option<&Arc<OnnxEmbedBackend>> {
        self.onnx.as_ref()
    }

    pub fn llama_cpp(&self) -> Option<&Arc<LlamaCppEmbedBackend>> {
        self.llama.as_ref()
    }

    pub fn onnx_available(&self) -> bool {
        self.onnx.is_some()
    }

    pub fn llama_cpp_available(&self) -> bool {
        self.llama.is_some()
    }

    /// `GET /api/core/semantic/metrics` 的 `active_backends`（含词法后端）。
    pub fn active_backends(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if self.onnx_available() {
            out.push("onnx".to_string());
        }
        if self.llama_cpp_available() {
            out.push("llama_cpp".to_string());
        }
        out.push(mind_embed::BUILTIN_MODEL.to_string());
        out.push(BM25_BACKEND_TAG.to_string());
        out
    }

    /// 编辑期（建库）首选模型：ONNX > llama.cpp（显式开启时）> 内置。
    pub fn preferred_model(&self) -> String {
        if let Some(onnx) = &self.onnx {
            return onnx.model_id().to_string();
        }
        if let Some(llama) = &self.llama {
            if std::env::var("LUNAC_EMBED_INDEX").map(|value| value == "llama").unwrap_or(false)
            {
                return llama.model_id().to_string();
            }
        }
        mind_embed::BUILTIN_MODEL.to_string()
    }

    /// 建库时为一条文本生成向量；任何外部后端失败都回内置。
    pub fn embed_for_index(&self, text: &str) -> QuantizedVec {
        if let Some(onnx) = &self.onnx {
            if let Some(vector) = onnx.embed(text) {
                return vector;
            }
        }
        if let Some(llama) = &self.llama {
            if std::env::var("LUNAC_EMBED_INDEX").map(|value| value == "llama").unwrap_or(false) {
                if let Some(vector) = llama.embed(text) {
                    return vector;
                }
            }
        }
        self.builtin.embed_quantized(text)
    }

    /// 查询期把所有可用后端的查询向量列出来（内置永远在最后兜底）。
    pub fn query_vectors(&self, text: &str) -> Vec<(String, QuantizedVec)> {
        let mut out: Vec<(String, QuantizedVec)> = Vec::new();
        if let Some(onnx) = &self.onnx {
            if let Some(vector) = onnx.embed(text) {
                out.push((onnx.model_id().to_string(), vector));
            }
        }
        if let Some(llama) = &self.llama {
            if let Some(vector) = llama.embed(text) {
                out.push((llama.model_id().to_string(), vector));
            }
        }
        out.push((
            mind_embed::BUILTIN_MODEL.to_string(),
            self.builtin.embed_quantized(text),
        ));
        out
    }

    /// 当前首选后端的模型标识（探针 `model_id`）。
    pub fn model_id(&self) -> String {
        self.preferred_model()
    }

    /// 是否至少有一个外部（非内置）向量后端可用。
    pub fn has_external(&self) -> bool {
        self.onnx.is_some() || self.llama.is_some()
    }
}

// ── 测试 ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::SystemTime;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "lunac-embed-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn wordpiece_tokenizer() -> HfTokenizer {
        let value = json!({
            "normalizer": { "type": "BertNormalizer", "lowercase": true },
            "model": {
                "type": "WordPiece",
                "unk_token": "[UNK]",
                "continuing_subword_prefix": "##",
                "max_input_chars_per_word": 100,
                "vocab": {
                    "[PAD]": 0,
                    "[CLS]": 1,
                    "[SEP]": 2,
                    "[UNK]": 3,
                    "hello": 4,
                    "world": 5,
                    "un": 6,
                    "##want": 7,
                    "##ed": 8,
                    "##s": 9,
                    "虚拟": 10,
                    "声卡": 11
                }
            }
        });
        HfTokenizer::from_value(&value).expect("wordpiece tokenizer")
    }

    #[test]
    fn wordpiece_tokenizer_json_encodes_ids_mask_and_segments() {
        let tokenizer = wordpiece_tokenizer();
        assert_eq!(tokenizer.vocab_size(), 12);
        let encoded = tokenizer.encode("Hello unwanted worlds", MAX_TOKENS);
        // [CLS] hello un ##want ##ed world ##s [SEP]
        assert_eq!(
            encoded.input_ids,
            vec![1, 4, 6, 7, 8, 5, 9, 2],
            "{:?}",
            encoded.input_ids
        );
        assert_eq!(encoded.attention_mask.len(), encoded.input_ids.len());
        assert!(encoded.attention_mask.iter().all(|flag| *flag == 1));
        assert!(encoded.token_type_ids.iter().all(|flag| *flag == 0));

        // 未知整词 → 单个 [UNK]；超长文本按 max_tokens 截断但保留 [SEP]。
        let unknown = tokenizer.encode("zzzz", MAX_TOKENS);
        assert_eq!(unknown.input_ids, vec![1, 3, 2]);
        let truncated = tokenizer.encode("hello world hello world hello world", 4);
        assert_eq!(truncated.input_ids, vec![1, 4, 5, 2]);

        // 中文按字切分，命中 vocab 的双字组合。
        let cjk = tokenizer.encode("虚拟声卡", MAX_TOKENS);
        assert!(cjk.input_ids.len() >= 3, "{:?}", cjk.input_ids);
    }

    #[test]
    fn tokenizer_parses_vocab_alias_and_bpe_merges() {
        // vocab 用数组形态（Unigram / 简化导出）也必须能解析。
        let value = json!({
            "model": {
                "type": "WordPiece",
                "unk_token": "[UNK]",
                "vocab": ["[PAD]", "[CLS]", "[SEP]", "[UNK]", "audio", "device"]
            }
        });
        let tokenizer = HfTokenizer::from_value(&value).expect("array vocab");
        assert_eq!(tokenizer.vocab_size(), 6);
        assert_eq!(
            tokenizer.encode("audio device", 8).input_ids,
            vec![1, 4, 5, 2]
        );

        // BPE：merges 必须真正生效。
        let bpe = json!({
            "pre_tokenizer": { "type": "ByteLevel" },
            "model": {
                "type": "BPE",
                "unk_token": "<unk>",
                "vocab": { "<unk>": 0, "<s>": 1, "</s>": 2, "l": 3, "o": 4, "w": 5, "low": 6, "lower": 7, "e": 8, "r": 9 },
                "merges": ["l o", "lo w", "low e", "lowe r"]
            }
        });
        let bpe = HfTokenizer::from_value(&bpe).expect("bpe");
        let encoded = bpe.encode("lower", 8);
        assert_eq!(encoded.input_ids, vec![1, 7, 2], "{:?}", encoded.input_ids);
    }

    #[test]
    fn embedding_manifest_accepts_aliases_and_multi_backend_entries() {
        let manifest: EmbeddingManifest = serde_json::from_value(json!({
            "id": "bge-small-zh-v1.5",
            "weights": "bge.onnx",
            "dim": 512,
            "backend": "hybrid",
            "models": [
                { "id": "bge-small-zh-v1.5", "backend": "onnx", "weights": "bge.onnx", "dim": 512 },
                { "id": "qwen3-embedding-0.6b", "backend": "llama_cpp", "weights": "qwen3.gguf" }
            ]
        }))
        .expect("manifest");
        assert_eq!(manifest.model_id, "bge-small-zh-v1.5");
        assert_eq!(manifest.file, "bge.onnx");
        assert_eq!(manifest.entries().len(), 3);
        assert!(manifest
            .entries()
            .iter()
            .any(|entry| entry.backend.as_deref() == Some("llama_cpp")));
    }

    #[test]
    fn discover_finds_onnx_and_gguf_and_rejects_unsafe_paths() {
        let dir = temp_dir("discover");
        fs::write(dir.join("model.onnx"), b"onnx").expect("onnx");
        fs::write(dir.join("model.gguf"), b"gguf").expect("gguf");
        fs::write(dir.join("tokenizer.json"), b"{}").expect("tokenizer");
        let models = discover_local_models(&dir);
        assert!(models.iter().any(|model| model.backend == "onnx"));
        assert!(models.iter().any(|model| model.backend == "llama_cpp"));
        assert!(models
            .iter()
            .all(|model| model.tokenizer_path.as_deref() == Some(dir.join("tokenizer.json").as_path())));

        fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&json!({
                "model_id": "evil",
                "file": "../../escape.onnx",
                "dim": 384
            }))
            .expect("manifest"),
        )
        .expect("manifest write");
        let models = discover_local_models(&dir);
        assert!(
            models.iter().all(|model| model.model_id != "evil"),
            "manifest 的路径穿越条目必须被忽略"
        );
        assert!(safe_relative("../../x").is_none());
        assert!(safe_relative("models/x.onnx").is_some());

        // 顶层 backend = "hybrid" 时按扩展名落到具体后端（这里应是 onnx）。
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&json!({
                "model_id": "hybrid-onnx",
                "file": "model.onnx",
                "backend": "hybrid",
                "dim": 384
            }))
            .expect("manifest"),
        )
        .expect("manifest write");
        let models = discover_local_models(&dir);
        let hybrid = models
            .iter()
            .find(|model| model.model_id == "hybrid-onnx")
            .expect("hybrid manifest entry");
        assert_eq!(hybrid.backend, "onnx");
        assert_eq!(hybrid.dim, Some(384));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 起一个极简 HTTP 服务：阻塞 accept，按路径匹配响应，进程退出时自动结束。
    fn mock_server(paths: Vec<(&'static str, String)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        let routes: Vec<(String, String)> = paths
            .into_iter()
            .map(|(needle, body)| (needle.to_string(), body))
            .collect();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut request = [0u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let text = String::from_utf8_lossy(&request[..read]).to_string();
                let matched = routes
                    .iter()
                    .find(|(needle, _)| text.starts_with(&format!("POST {needle}")))
                    .map(|(_, body)| body.clone());
                let response = match matched {
                    Some(body) => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    ),
                    None => {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    }
                };
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://{address}")
    }

    #[test]
    fn llama_cpp_openai_and_native_http_responses_are_parsed_and_quantized() {
        let openai = json!({ "data": [{ "embedding": [0.6, 0.8, 0.0] }] }).to_string();
        let endpoint = mock_server(vec![("/v1/embeddings", openai)]);
        let backend = LlamaCppEmbedBackend::with_endpoint(&endpoint, "mock-llama");
        // 全量测试并行时 CPU 很挤：给本机 loopback 最多 3 次重试。
        let vector = (0..3)
            .find_map(|_| {
                let vector = backend.embed("音频防爆音");
                if vector.is_none() {
                    std::thread::sleep(Duration::from_millis(50));
                }
                vector
            })
            .expect("openai embedding");
        assert_eq!(vector.model, "mock-llama");
        assert_eq!(vector.dim, 3);
        assert!(vector.scale > 0.0);
        assert!(vector.data.iter().any(|value| *value != 0));

        // llama.cpp 原生 `/embedding` 形态（`/v1/embeddings` 返回 404）。
        let native = "[[0.1,0.2,0.9]]".to_string();
        let endpoint = mock_server(vec![("/embedding", native)]);
        let backend = LlamaCppEmbedBackend::with_endpoint(&endpoint, "mock-native");
        let native_vector = (0..3)
            .find_map(|_| {
                let vector = backend.embed("native format");
                if vector.is_none() {
                    std::thread::sleep(Duration::from_millis(50));
                }
                vector
            })
            .expect("native embedding");
        assert_eq!(native_vector.dim, 3);
        assert_eq!(native_vector.model, "mock-native");

        // 没有端点 / 二进制时优雅返回 None。
        let bare = LlamaCppEmbedBackend {
            model_id: "bare".to_string(),
            endpoint: None,
            model_path: None,
            embed_exe: None,
        };
        assert!(bare.embed("anything").is_none());

        // 纯解析函数覆盖所有已知形态。
        assert_eq!(
            parse_embedding_value(&json!({ "embedding": [1.0, 2.0] })).map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            parse_embedding_value(&json!({ "embeddings": [[1.0, 2.0]] })).map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            parse_embedding_value(&json!({ "content": [{ "embedding": [0.5] }] })).map(|v| v.len()),
            Some(1)
        );
        assert!(parse_embedding_value(&json!({ "error": "no" })).is_none());
    }

    #[test]
    fn multi_backend_rrf_fusion_rewards_shared_hits() {
        let onnx = vec![("code:audio".to_string(), 0.92f32), ("code:music".to_string(), 0.80)];
        let llama = vec![("code:audio".to_string(), 0.88f32), ("code:mixer".to_string(), 0.70)];
        let bm25 = vec![("code:music".to_string(), 0.60f32), ("code:audio".to_string(), 0.55)];
        let fused = rrf_fuse_many(&[onnx, llama, bm25], 60.0);
        assert_eq!(fused.first().map(|item| item.0.as_str()), Some("code:audio"));
        assert!(fused.iter().any(|item| item.0 == "code:mixer"));
        assert_eq!(fused.len(), 3);
        // 输入内部的顺序不影响结果（按分数排序）。
        let a = rrf_fuse_many(&[vec![("a".to_string(), 1.0)], vec![("a".to_string(), 0.5)]], 60.0);
        let b = rrf_fuse_many(&[vec![("a".to_string(), 0.5)], vec![("a".to_string(), 1.0)]], 60.0);
        assert_eq!(a, b);
    }

    /// 仓库里若带有真实 `onnxruntime.dll`（发布依赖归档），必须能动态绑定成功。
    #[cfg(windows)]
    #[test]
    fn real_onnxruntime_dll_binds_through_ort_get_api_base_when_present() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let candidates = [
            manifest.join("../../release/deps/zipvoice/_stage/zipvoice/onnxruntime.dll"),
            manifest.join("../../release/deps/zipvoice/_dl/onnxruntime.dll"),
        ];
        let Some(dll) = candidates.iter().find(|path| path.is_file()) else {
            // 没有随仓库分发的 Runtime：视为「未安装」，不阻塞本机单测。
            return;
        };
        let runtime = onnx_rt::OnnxRuntime::load(dll)
            .unwrap_or_else(|| panic!("OrtGetApiBase / GetApi 绑定失败: {}", dll.display()));
        assert!(
            !runtime.version.is_empty(),
            "GetVersionString 必须返回非空版本"
        );
    }

    /// A2：**没有 `onnxruntime.dll`** 时，内置纯 Rust `tract-onnx` 必须直接执行 `.onnx`。
    ///
    /// 图：`Cast(input_ids → f32)` → `Unsqueeze(axis=2)` → `Mul(weights[1,4])`，
    /// 输出 `[1, seq, 4]`（3D ⇒ 走 mean pooling 分支）。
    #[cfg(windows)]
    fn minimal_embedding_onnx() -> Vec<u8> {
        use prost::Message;
        use tract_onnx::pb;

        type Dimension = pb::tensor_shape_proto::Dimension;
        type DimValue = pb::tensor_shape_proto::dimension::Value;

        fn dimension(value: DimValue) -> Dimension {
            Dimension {
                denotation: String::new(),
                value: Some(value),
            }
        }

        fn value_info(name: &str, elem_type: i32, dims: Vec<Dimension>) -> pb::ValueInfoProto {
            pb::ValueInfoProto {
                name: name.to_string(),
                r#type: Some(pb::TypeProto {
                    denotation: String::new(),
                    value: Some(pb::type_proto::Value::TensorType(pb::type_proto::Tensor {
                        elem_type,
                        shape: Some(pb::TensorShapeProto { dim: dims }),
                    })),
                }),
                doc_string: String::new(),
            }
        }

        let weights = pb::TensorProto {
            dims: vec![1, 4],
            data_type: pb::tensor_proto::DataType::Float as i32,
            name: "weights".to_string(),
            float_data: vec![0.5, -1.0, 2.0, 0.25],
            ..Default::default()
        };
        let axes = pb::TensorProto {
            dims: vec![1],
            data_type: pb::tensor_proto::DataType::Int64 as i32,
            name: "axes".to_string(),
            int64_data: vec![2],
            ..Default::default()
        };
        let cast = pb::NodeProto {
            input: vec!["input_ids".to_string()],
            output: vec!["ids_f32".to_string()],
            name: "cast".to_string(),
            op_type: "Cast".to_string(),
            attribute: vec![pb::AttributeProto {
                name: "to".to_string(),
                r#type: pb::attribute_proto::AttributeType::Int as i32,
                i: 1, // TensorProto.DataType.FLOAT
                ..Default::default()
            }],
            ..Default::default()
        };
        let unsqueeze = pb::NodeProto {
            input: vec!["ids_f32".to_string(), "axes".to_string()],
            output: vec!["ids_3d".to_string()],
            name: "unsqueeze".to_string(),
            op_type: "Unsqueeze".to_string(),
            ..Default::default()
        };
        let scale = pb::NodeProto {
            input: vec!["ids_3d".to_string(), "weights".to_string()],
            output: vec!["sentence_embeddings".to_string()],
            name: "scale".to_string(),
            op_type: "Mul".to_string(),
            ..Default::default()
        };
        let graph = pb::GraphProto {
            node: vec![cast, unsqueeze, scale],
            name: "lunac-tract-embedding".to_string(),
            initializer: vec![weights, axes],
            input: vec![value_info(
                "input_ids",
                pb::tensor_proto::DataType::Int64 as i32,
                vec![
                    dimension(DimValue::DimValue(1)),
                    dimension(DimValue::DimParam("seq".to_string())),
                ],
            )],
            output: vec![value_info(
                "sentence_embeddings",
                pb::tensor_proto::DataType::Float as i32,
                vec![
                    dimension(DimValue::DimValue(1)),
                    dimension(DimValue::DimParam("seq".to_string())),
                    dimension(DimValue::DimValue(4)),
                ],
            )],
            ..Default::default()
        };
        let model = pb::ModelProto {
            ir_version: 7,
            opset_import: vec![pb::OperatorSetIdProto {
                domain: String::new(),
                version: 13,
            }],
            producer_name: "lunac-test".to_string(),
            graph: Some(graph),
            ..Default::default()
        };
        model.encode_to_vec()
    }

    #[cfg(windows)]
    #[test]
    fn tract_embedded_onnx_runs_without_onnxruntime_dll() {
        let root = temp_dir("tract-embedded");
        let model_dir = crate::paths::embedding_models_dir(&root);
        fs::create_dir_all(&model_dir).expect("model dir");
        fs::write(model_dir.join("tract-test.onnx"), minimal_embedding_onnx()).expect("onnx");
        fs::write(
            model_dir.join("manifest.json"),
            serde_json::to_string(&json!({
                "model_id": "tract-embedded-test",
                "file": "tract-test.onnx",
                "backend": "onnx",
                "tokenizer": "tokenizer.json",
                "dim": 4
            }))
            .expect("manifest"),
        )
        .expect("manifest write");
        fs::write(
            model_dir.join("tokenizer.json"),
            serde_json::to_string(&json!({
                "normalizer": { "type": "BertNormalizer", "lowercase": true },
                "model": {
                    "type": "WordPiece",
                    "unk_token": "[UNK]",
                    "continuing_subword_prefix": "##",
                    "vocab": {
                        "[PAD]": 0, "[CLS]": 1, "[SEP]": 2, "[UNK]": 3,
                        "hello": 4, "world": 5
                    }
                }
            }))
            .expect("tokenizer"),
        )
        .expect("tokenizer write");

        // 模型目录里没有 `onnxruntime.dll`：必须由内置 tract-onnx 接管。
        let backend = OnnxEmbedBackend::probe(&root).expect("tract-embedded backend");
        assert_eq!(
            backend.runtime_tag(),
            "tract-embedded",
            "没有 DLL 时必须走纯 Rust 嵌入式引擎"
        );
        assert_eq!(backend.model_id(), "tract-embedded-test");
        assert_eq!(backend.dim(), Some(4));

        let vector = backend.embed("hello world").expect("embedded inference");
        assert_eq!(vector.model, "tract-embedded-test");
        assert_eq!(vector.dim, 4);
        assert!(vector.scale > 0.0, "非零向量必须有 scale");
        assert!(
            vector.data.iter().any(|value| *value != 0),
            "tract-onnx 必须产出真实稠密向量: {:?}",
            vector.data
        );
        // `quantize_f32` 先 L2 归一化再 int8 量化 ⇒ 还原向量范数 ≈ 1。
        let norm: f32 = vector
            .data
            .iter()
            .map(|value| {
                let restored = f32::from(*value) * vector.scale;
                restored * restored
            })
            .sum::<f32>()
            .sqrt();
        assert!((norm - 1.0).abs() < 0.05, "必须 L2 归一化，实际范数 {norm}");

        // 同一进程内重复推理 / 重复 probe 必须命中同一份常驻实例且结果稳定。
        let again = backend.embed("hello world").expect("second inference");
        assert_eq!(again.data, vector.data);
        assert_eq!(again.scale, vector.scale);
        let cached = OnnxEmbedBackend::probe(&root).expect("cached backend");
        assert!(cached.embed("world").is_some());

        // 进程级单驻留：两次 `shared` 必须是同一个 `Arc`（同一份 RunnableModel）。
        let first = tract_engine::TractOnnxSession::shared(&model_dir.join("tract-test.onnx"))
            .expect("first shared session");
        let second = tract_engine::TractOnnxSession::shared(&model_dir.join("tract-test.onnx"))
            .expect("second shared session");
        assert!(
            Arc::ptr_eq(&first, &second),
            "同一 `.onnx` 必须进程内单驻留共享"
        );

        // 组合器 / 探针：`onnx_available == true`、`active_backends` 含 `onnx`。
        let hybrid = HybridEmbedder::from_root_with_mode(&root, EmbedBackendMode::Auto);
        assert!(hybrid.onnx_available());
        assert_eq!(hybrid.active_backends().first().map(String::as_str), Some("onnx"));
        assert_eq!(hybrid.preferred_model(), "tract-embedded-test");
        assert_eq!(hybrid.query_vectors("hello").len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    /// A-M4-1：损坏的 `.onnx` 必须记录 `last_onnx_error` 并在探针里可见，
    /// 不能继续用 `.ok()?` 静默吞掉根因。
    #[cfg(windows)]
    #[test]
    fn tract_onnx_failures_are_logged_and_surfaced_as_diagnostics() {
        let root = temp_dir("onnx-error");
        let model_dir = crate::paths::embedding_models_dir(&root);
        fs::create_dir_all(&model_dir).expect("model dir");
        let broken = model_dir.join("broken-embedding.onnx");
        fs::write(&broken, b"this is not an onnx protobuf").expect("broken onnx");

        assert!(
            tract_engine::TractOnnxSession::shared(&broken).is_none(),
            "损坏的 .onnx 必须返回 None"
        );
        let error = last_onnx_error().expect("ONNX 失败必须被记录");
        assert!(error.contains("tract-onnx"), "{error}");

        // 语义探针必须把同一条诊断透出给 `/api/core/semantic/metrics`。
        let probe = crate::semantic_index::probe_embedding_model(&root);
        assert!(
            probe.last_onnx_error.as_deref() == Some(error.as_str()),
            "probe must surface last_onnx_error: {probe:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn absent_binaries_and_weights_fall_back_gracefully() {        let root = temp_dir("fallback");
        assert!(OnnxEmbedBackend::probe(&root).is_none());
        assert!(LlamaCppEmbedBackend::discover_in(&crate::paths::embedding_models_dir(&root)).is_none());
        let hybrid = HybridEmbedder::from_root_with_mode(&root, EmbedBackendMode::Auto);
        assert!(!hybrid.onnx_available());
        assert!(!hybrid.llama_cpp_available());
        assert!(!hybrid.has_external());
        assert_eq!(
            hybrid.active_backends(),
            vec![
                mind_embed::BUILTIN_MODEL.to_string(),
                BM25_BACKEND_TAG.to_string()
            ]
        );
        let vector = hybrid.embed_for_index("混合检索兜底");
        assert_eq!(vector.model, mind_embed::BUILTIN_MODEL);
        assert_eq!(hybrid.query_vectors("混合检索兜底").len(), 1);
        assert_eq!(EmbedBackendMode::parse("hybrid"), Some(EmbedBackendMode::HybridAll));
        assert_eq!(EmbedBackendMode::parse("unknown"), None);
        assert!(!EmbedBackendMode::Builtin.allows_onnx());
        assert!(!EmbedBackendMode::Onnx.allows_llama_cpp());
        let _ = fs::remove_dir_all(&root);
    }
}
