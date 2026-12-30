//! 内置本地中文 embedding 模型 `BAAI/bge-small-zh-v1.5`：目录优先级、
//! manifest 维度 / `MAX_TOKENS` 兼容检查（由 `scripts/fetch-bge-small-zh.ps1` 落盘，
//! 父模块用纯 Rust `tract-onnx` 零 DLL 加载）。

use std::path::{Path, PathBuf};

use super::{load_manifest, safe_relative, DiscoveredModel, EmbeddingManifest, MAX_TOKENS};

/// 内置本地中文 embedding 模型的标识与目录名
/// （`extensions/market/ai/models/embedding/bge-small-zh-v1.5/`）。
pub const PREFERRED_EMBED_MODEL_ID: &str = "bge-small-zh-v1.5";
/// `bge-small-zh-v1.5` 的句向量维度（兼容检查用）。
pub const BGE_SMALL_ZH_DIM: usize = 512;
/// `<id>/` 子目录里可接受的 ONNX 权重文件名（按优先级）。
const PREFERRED_WEIGHT_FILES: &[&str] = &["model.onnx", "model_quantized.onnx"];

/// 按执行器上限 [`MAX_TOKENS`] 截断 manifest 声明的 `maxTokens`
/// （缺失 / `0` 回落到上限，超过上限按上限截断）。
pub fn clamp_max_tokens(declared: Option<usize>) -> usize {
    match declared {
        Some(value) if value > 0 => value.min(MAX_TOKENS),
        _ => MAX_TOKENS,
    }
}

/// 维度兼容检查：`0` 视为未声明，只保留正维度。
pub fn compat_dim(declared: Option<usize>) -> Option<usize> {
    declared.filter(|dim| *dim > 0)
}

impl EmbeddingManifest {
    /// 单条文本 token 预算（按 [`MAX_TOKENS`] 截断后的值）。
    pub fn max_tokens_budget(&self) -> usize {
        clamp_max_tokens(self.max_tokens)
    }

    /// 已声明的有效维度（`0` 视为未声明）。
    pub fn dim_hint(&self) -> Option<usize> {
        compat_dim(self.dim)
    }
}

/// 优先发现 `<model_dir>/bge-small-zh-v1.5/`：同时具备
/// `model.onnx`（或 `model_quantized.onnx`）与 `tokenizer.json` 才算可用。
///
/// 缺文件 / 缺 tokenizer 时返回 `None`，调用方继续扫描其它候选。
fn discover_embedded(model_dir: &Path) -> Option<DiscoveredModel> {
    let dir = model_dir.join(PREFERRED_EMBED_MODEL_ID);
    if !dir.is_dir() {
        return None;
    }
    let tokenizer = dir.join("tokenizer.json");
    if !tokenizer.is_file() {
        return None;
    }
    let manifest = load_manifest(&dir);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(relative) = manifest
        .as_ref()
        .map(|manifest| manifest.file.trim())
        .filter(|file| !file.is_empty())
        .and_then(safe_relative)
    {
        candidates.push(dir.join(relative));
    }
    candidates.extend(PREFERRED_WEIGHT_FILES.iter().map(|name| dir.join(name)));
    let model_path = candidates.into_iter().find(|path| {
        path.is_file()
            && path
                .extension()
                .and_then(|value| value.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("onnx"))
                .unwrap_or(false)
    })?;
    let dim = manifest.as_ref().and_then(|manifest| {
        compat_dim(manifest.dim).or_else(|| {
            manifest
                .entries()
                .into_iter()
                .find_map(|entry| compat_dim(entry.dim))
        })
    });
    Some(DiscoveredModel {
        backend: "onnx",
        model_id: PREFERRED_EMBED_MODEL_ID.to_string(),
        model_path,
        tokenizer_path: Some(tokenizer),
        dim,
    })
}

/// 把优先目录里发现的 bge 模型放到候选列表最前（父模块的 1 行胶水）。
pub(super) fn push_preferred(
    model_dir: &Path,
    out: &mut Vec<DiscoveredModel>,
    seen: &mut Vec<PathBuf>,
) {
    if let Some(model) = discover_embedded(model_dir) {
        seen.push(model.model_path.clone());
        out.push(model);
    }
}

/// 维度 / `MAX_TOKENS` 兼容检查：只记日志与上限截断提示，绝不阻塞加载。
pub(super) fn log_compat(model_dir: &Path, model: &DiscoveredModel) {
    let manifest = if model.model_id == PREFERRED_EMBED_MODEL_ID {
        load_manifest(&model_dir.join(PREFERRED_EMBED_MODEL_ID))
            .or_else(|| load_manifest(model_dir))
    } else {
        load_manifest(model_dir)
    };
    let declared = manifest.as_ref().and_then(|manifest| manifest.max_tokens);
    if let Some(declared) = declared {
        if declared > MAX_TOKENS {
            crate::log::warn(format!(
                "[semantic/onnx] manifest maxTokens={declared} 超过执行器上限 {MAX_TOKENS}，按 {} 截断",
                clamp_max_tokens(Some(declared))
            ));
        }
    }
    if model.model_id == PREFERRED_EMBED_MODEL_ID {
        if let Some(dim) = model.dim {
            if dim != BGE_SMALL_ZH_DIM {
                crate::log::warn(format!(
                    "[semantic/onnx] {PREFERRED_EMBED_MODEL_ID} 声明 dim={dim}，预期 {BGE_SMALL_ZH_DIM}"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "lunac-embed-bge-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn bge_manifest_parses_dim_max_tokens_and_license() {
        let manifest: EmbeddingManifest = serde_json::from_value(json!({
            "id": "bge-small-zh-v1.5",
            "file": "model.onnx",
            "backend": "onnx",
            "tokenizer": "tokenizer.json",
            "dim": 512,
            "maxTokens": 512,
            "license": "MIT",
            "sha256": "ab".repeat(32)
        }))
        .expect("bge manifest");
        assert_eq!(manifest.model_id, PREFERRED_EMBED_MODEL_ID);
        assert_eq!(manifest.dim_hint(), Some(BGE_SMALL_ZH_DIM));
        assert_eq!(manifest.max_tokens_budget(), MAX_TOKENS);
        assert_eq!(manifest.license.as_deref(), Some("MIT"));
        assert_eq!(manifest.sha256.len(), 64);
        assert!(manifest.top_entry().is_some());

        // 超上限的 maxTokens 一律按 MAX_TOKENS 截断；dim=0 视为未声明。
        let oversized: EmbeddingManifest = serde_json::from_value(json!({
            "id": "bge-small-zh-v1.5",
            "dim": 0,
            "max_tokens": 4096
        }))
        .expect("oversized manifest");
        assert_eq!(oversized.max_tokens_budget(), MAX_TOKENS);
        assert_eq!(oversized.dim_hint(), None);
        assert_eq!(clamp_max_tokens(Some(128)), 128);
        assert_eq!(clamp_max_tokens(Some(0)), MAX_TOKENS);
        assert_eq!(clamp_max_tokens(None), MAX_TOKENS);
        assert_eq!(compat_dim(Some(0)), None);
        assert_eq!(compat_dim(Some(BGE_SMALL_ZH_DIM)), Some(BGE_SMALL_ZH_DIM));
    }

    #[test]
    fn discover_prefers_bge_subdirectory_then_falls_back() {
        let dir = temp_dir("discover");
        fs::write(dir.join("other.onnx"), b"onnx").expect("other onnx");
        fs::write(dir.join("tokenizer.json"), b"{}").expect("tokenizer");
        let bge = dir.join(PREFERRED_EMBED_MODEL_ID);
        fs::create_dir_all(&bge).expect("bge dir");
        fs::write(bge.join("model.onnx"), b"bge onnx").expect("bge onnx");
        fs::write(bge.join("tokenizer.json"), b"{}").expect("bge tokenizer");
        fs::write(
            bge.join("manifest.json"),
            serde_json::to_string(&json!({
                "id": PREFERRED_EMBED_MODEL_ID,
                "file": "model.onnx",
                "backend": "onnx",
                "dim": BGE_SMALL_ZH_DIM,
                "maxTokens": 512,
                "license": "MIT"
            }))
            .expect("manifest"),
        )
        .expect("manifest write");

        let models = discover_local_models(&dir);
        let first = models.first().expect("first model");
        assert_eq!(first.model_id, PREFERRED_EMBED_MODEL_ID);
        assert_eq!(first.backend, "onnx");
        assert_eq!(first.model_path, bge.join("model.onnx"));
        assert_eq!(first.tokenizer_path, Some(bge.join("tokenizer.json")));
        assert_eq!(first.dim, Some(BGE_SMALL_ZH_DIM));
        assert!(models.iter().any(|model| model.model_id == "other"));

        // 缺 tokenizer 的 bge 目录不参与优先级，自动回落到其它 `.onnx`。
        fs::remove_file(bge.join("tokenizer.json")).expect("remove tokenizer");
        let models = discover_local_models(&dir);
        assert!(models
            .iter()
            .all(|model| model.model_id != PREFERRED_EMBED_MODEL_ID));
        assert!(models.iter().any(|model| model.model_id == "other"));

        // 只剩 `model_quantized.onnx` 也算完整的 bge 目录。
        fs::remove_file(bge.join("model.onnx")).expect("remove model");
        fs::write(bge.join("model_quantized.onnx"), b"int8 onnx").expect("quantized");
        fs::write(bge.join("tokenizer.json"), b"{}").expect("restore tokenizer");
        let models = discover_local_models(&dir);
        assert_eq!(
            models.first().map(|model| model.model_id.as_str()),
            Some(PREFERRED_EMBED_MODEL_ID)
        );
        assert_eq!(
            models.first().map(|model| model.model_path.clone()),
            Some(bge.join("model_quantized.onnx"))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 模型缺失 / 损坏时绝不 panic：探针返回 `None`，组合器降级到内置
    /// `builtin-ngram-i8-v1`，`/api/core/semantic/metrics` 的探针口径同步回落。
    #[cfg(windows)]
    #[test]
    fn bge_probe_falls_back_to_builtin_when_missing_or_corrupt() {
        let root = temp_dir("fallback");
        let model_dir = crate::paths::embedding_models_dir(&root);
        let bge = model_dir.join(PREFERRED_EMBED_MODEL_ID);
        fs::create_dir_all(&bge).expect("bge dir");

        let empty = HybridEmbedder::from_root_with_mode(&root, EmbedBackendMode::Auto);
        assert!(!empty.onnx_available());
        assert_eq!(empty.model_id(), mind_embed::BUILTIN_MODEL);
        assert_eq!(
            empty.embed_for_index("缺模型").model,
            mind_embed::BUILTIN_MODEL
        );

        // 权重损坏 + 合法 tokenizer：tract-onnx 加载失败也只是「后端不可用」。
        fs::write(bge.join("model.onnx"), b"not an onnx protobuf").expect("broken onnx");
        let tokenizer = serde_json::to_string(&json!({
            "normalizer": { "type": "BertNormalizer", "lowercase": true },
            "model": {
                "type": "WordPiece",
                "unk_token": "[UNK]",
                "continuing_subword_prefix": "##",
                "vocab": { "[PAD]": 0, "[CLS]": 1, "[SEP]": 2, "[UNK]": 3 }
            }
        }))
        .expect("tokenizer");
        fs::write(bge.join("tokenizer.json"), tokenizer).expect("tokenizer file");

        assert!(OnnxEmbedBackend::probe(&root).is_none());
        let broken = HybridEmbedder::from_root_with_mode(&root, EmbedBackendMode::Auto);
        assert!(!broken.onnx_available());
        assert_eq!(broken.model_id(), mind_embed::BUILTIN_MODEL);
        assert_eq!(
            broken.embed_for_index("模型损坏时的兜底").model,
            mind_embed::BUILTIN_MODEL
        );
        let probe = crate::semantic_index::probe_embedding_model(&root);
        assert!(!probe.model_loaded, "{probe:?}");
        assert_eq!(probe.model_id, mind_embed::BUILTIN_MODEL);
        let _ = fs::remove_dir_all(&root);
    }
}
