//! Cache-First 嵌入模型探测：模型清单解析、权重哈希与可用性判定（只报事实，不下载）。

use super::*;

// ── Cache-First Embedding 模型探测 ─────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProbeCore {
    pub(super) model_loaded: bool,
    pub(super) model_cache_hit: bool,
    pub(super) model_id: String,
}

pub(super) fn builtin_core() -> ProbeCore {
    ProbeCore {
        model_loaded: false,
        model_cache_hit: false,
        model_id: mind_embed::BUILTIN_MODEL.to_string(),
    }
}

/// 进程内按 `manifest.json` + 权重文件的 (mtime, len) 缓存 SHA-256 校验结果。
/// 模型权重通常 30–60 MB，绝不能每次 `/metrics` 都完整重算哈希；但权重被改写 /
/// 截断时版本会变，缓存立刻失效并重新校验。
pub(super) fn probe_cache() -> &'static Mutex<HashMap<PathBuf, ((u64, u64), (u64, u64), ProbeCore)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ((u64, u64), (u64, u64), ProbeCore)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn file_version(path: &Path) -> (u64, u64) {
    embed_backends::file_version(path)
}

pub(super) fn sha256_file(path: &Path) -> Option<String> {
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

pub(super) fn parse_manifest(model_dir: &Path) -> Option<EmbeddingManifest> {
    embed_backends::load_manifest(model_dir)
}

pub(super) fn weight_path(model_dir: &Path, manifest: &EmbeddingManifest) -> Option<PathBuf> {
    let relative = embed_backends::safe_relative(&manifest.file)?;
    Some(model_dir.join(relative))
}

/// 只在「legacy `.bin` + SHA-256」形态上生效；ONNX / llama.cpp 条目的可用性由
/// [`HybridEmbedder`] 实际探测（DLL / 端点 / 二进制），这里不重复判断。
pub(super) fn entry_probe(model_dir: &Path, entry: &EmbeddingModelEntry) -> Option<ProbeCore> {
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

pub(super) fn compute_probe(model_dir: &Path, manifest: &EmbeddingManifest) -> ProbeCore {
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

pub(super) fn probe_core(model_dir: &Path) -> ProbeCore {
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
pub(super) fn probe_core_with(root: &Path, embedder: &HybridEmbedder) -> ProbeCore {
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
