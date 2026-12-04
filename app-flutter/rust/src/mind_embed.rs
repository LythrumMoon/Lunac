//! Stage 5.1（CMD-095）：端侧量化 int8 向量引擎 + 混合检索融合 + 离线慢循环蒸馏。
//!
//! 这个模块刻意保持**纯跨平台 Rust**：没有 `#[cfg(windows)]`，没有新增 Cargo crate，
//! 也不依赖任何本地模型文件。默认后端 `BuiltinHashInt8` 是一个确定性的
//! 双语 n-gram 符号特征哈希投影器（CJK 2/3-gram + ASCII/Latin 单词 & 3-gram），
//! 256 维、L2 归一化后量化到 `i8`，单条文本 < 0.1ms、0 网络依赖。
//!
//! 外部向量模型只作为**可选加速**：`LUNAC_EMBED_URL` 非空时才会尝试 OpenAI 兼容的
//! `/v1/embeddings`；任何失败 / 超时都 fail-open 回内置哈希后端，绝不阻塞主链路。
//! 离线摘要同理：`LUNAC_LOCAL_LFM_URL` 非空时才尝试本地 LFM，失败回确定性抽取式摘要。
//!
//! 量化口径（与 `mind_graph::mind_embeddings` 的 BLOB 存储一致）：
//!   · 先 L2 归一化输入；
//!   · `scale = max_abs / 127.0`（零向量 `scale = 0.0`）；
//!   · `data[i] = clamp(round(normalized[i] / scale), -127, 127)`。
//!
//! `cosine_int8` 直接做整数点积；两侧 `scale` 在余弦公式里约掉，返回 `[-1, 1]`。

use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};

/// 内置哈希投影维度（也是 `mind_embeddings` 的默认 dim）。
pub const DEFAULT_DIM: usize = 256;
/// 内置后端模型标识；写进 `mind_embeddings.model`，换模型时便于整体重建。
pub const BUILTIN_MODEL: &str = "builtin-ngram-i8-v1";

const CJK_UNIGRAM_WEIGHT: f32 = 0.8;
const CJK_BIGRAM_WEIGHT: f32 = 1.2;
const CJK_TRIGRAM_WEIGHT: f32 = 0.6;
const WORD_WEIGHT: f32 = 1.5;
const WORD_TRIGRAM_WEIGHT: f32 = 0.4;

const REMOTE_EMBED_TIMEOUT_MS: u64 = 2_500;
const REMOTE_LFM_TIMEOUT_MS: u64 = 3_000;
const MAX_SUMMARY_CHARS: usize = 320;
const DEFAULT_RRF_K: f32 = 60.0;

// ── 量化向量 ─────────────────────────────────────────────────────────

/// 一个 int8 标量量化向量。`scale` 与 `data` 一起还原近似 f32 向量。
#[derive(Clone, Debug, PartialEq)]
pub struct QuantizedVec {
    pub model: String,
    pub dim: usize,
    pub scale: f32,
    pub data: Vec<i8>,
}

/// L2 归一化 + 对称 int8 量化。零向量 / NaN 输入安全地返回 `scale = 0.0`。
pub fn quantize_f32(model: &str, v: &[f32]) -> QuantizedVec {
    let dim = v.len();
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    let mut normalized = vec![0.0f32; dim];
    if norm.is_finite() && norm > 0.0 {
        for (dst, src) in normalized.iter_mut().zip(v.iter()) {
            *dst = *src / norm;
        }
    }
    let max_abs = normalized
        .iter()
        .fold(0.0f32, |acc, value| acc.max(value.abs()));
    if !max_abs.is_finite() || max_abs <= f32::EPSILON {
        return QuantizedVec {
            model: model.to_string(),
            dim,
            scale: 0.0,
            data: vec![0; dim],
        };
    }
    let scale = max_abs / 127.0;
    let data = normalized
        .iter()
        .map(|value| (value / scale).round().clamp(-127.0, 127.0) as i8)
        .collect();
    QuantizedVec {
        model: model.to_string(),
        dim,
        scale,
        data,
    }
}

/// 快速 int8 余弦相似度。维度不一致 / 任一零范数都返回 `0.0`。
pub fn cosine_int8(a: &QuantizedVec, b: &QuantizedVec) -> f32 {
    if a.dim != b.dim
        || a.dim == 0
        || a.data.len() != a.dim
        || b.data.len() != b.dim
        || !a.scale.is_finite()
        || !b.scale.is_finite()
        || a.scale <= 0.0
        || b.scale <= 0.0
    {
        return 0.0;
    }
    let mut dot: i64 = 0;
    let mut norm_a: i64 = 0;
    let mut norm_b: i64 = 0;
    for index in 0..a.dim {
        let x = i64::from(a.data[index]);
        let y = i64::from(b.data[index]);
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0 || norm_b == 0 {
        return 0.0;
    }
    let denominator = (norm_a as f64).sqrt() * (norm_b as f64).sqrt();
    if denominator <= 0.0 {
        return 0.0;
    }
    ((dot as f64) / denominator).clamp(-1.0, 1.0) as f32
}

impl QuantizedVec {
    /// SQLite `BLOB` 存储：每个 `i8` 占一字节。
    pub fn to_bytes(&self) -> Vec<u8> {
        self.data.iter().map(|value| *value as u8).collect()
    }

    /// 从 `BLOB` 还原；字节长度必须等于 `dim`。
    pub fn from_bytes(model: String, dim: usize, scale: f32, bytes: &[u8]) -> Option<QuantizedVec> {
        if bytes.len() != dim {
            return None;
        }
        Some(QuantizedVec {
            model,
            dim,
            scale,
            data: bytes.iter().map(|byte| *byte as i8).collect(),
        })
    }
}

// ── 可插拔后端 ───────────────────────────────────────────────────────

/// 可插拔嵌入后端：`BuiltinHashInt8`（永远可用）或 `RemoteOpenAiCompat`（可选）。
pub trait EmbedBackend {
    fn model(&self) -> &str;
    /// 失败返回 `None`；调用方必须 fail-open。
    fn embed(&self, text: &str) -> Option<QuantizedVec>;
}

/// 零依赖、确定性的双语 n-gram 特征哈希后端。
#[derive(Clone, Copy, Debug, Default)]
pub struct BuiltinHashInt8;

impl BuiltinHashInt8 {
    pub fn new() -> Self {
        Self
    }

    /// 投影到 `DEFAULT_DIM` 维 f32（尚未归一化 / 量化）。
    pub fn embed_f32(&self, text: &str) -> Vec<f32> {
        let mut acc = vec![0.0f32; DEFAULT_DIM];
        let features = collect_features(text);
        for (feature, weight) in features {
            let hash = fnv1a64(feature.as_bytes(), 0x9e37_79b9_7f4a_7c15);
            let bucket = (hash as usize) % DEFAULT_DIM;
            let sign = if (hash >> 63) & 1 == 0 { 1.0 } else { -1.0 };
            acc[bucket] += sign * weight;
        }
        acc
    }

    /// 直接得到量化后的 256 维向量。
    pub fn embed_quantized(&self, text: &str) -> QuantizedVec {
        quantize_f32(BUILTIN_MODEL, &self.embed_f32(text))
    }
}

impl EmbedBackend for BuiltinHashInt8 {
    fn model(&self) -> &str {
        BUILTIN_MODEL
    }

    fn embed(&self, text: &str) -> Option<QuantizedVec> {
        Some(self.embed_quantized(text))
    }
}

/// 可选的 OpenAI 兼容 `/v1/embeddings` 调用器（本地 sidecar / 远程均可）。
#[derive(Clone, Debug)]
pub struct RemoteOpenAiCompat {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl RemoteOpenAiCompat {
    /// 仅当 `LUNAC_EMBED_URL` 非空时启用；模型 / key 用同名环境变量覆盖。
    pub fn from_env() -> Option<Self> {
        let endpoint = std::env::var("LUNAC_EMBED_URL").ok()?.trim().to_string();
        if endpoint.is_empty() {
            return None;
        }
        let model = std::env::var("LUNAC_EMBED_MODEL")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "text-embedding-3-small".to_string());
        let api_key = std::env::var("LUNAC_EMBED_API_KEY")
            .ok()
            .or_else(|| std::env::var("LUNAC_EMBED_KEY").ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        Some(Self {
            endpoint,
            model,
            api_key,
        })
    }

    pub fn embeddings_url(&self) -> String {
        join_url(&self.endpoint, "v1/embeddings")
    }

    /// 原始 f32 向量；超时 / HTTP 错误 / 结构异常都返回 `None`。
    pub fn embed_f32(&self, text: &str) -> Option<Vec<f32>> {
        let client = http_client(REMOTE_EMBED_TIMEOUT_MS, &self.endpoint)?;
        let mut request = client
            .post(self.embeddings_url())
            .json(&json!({ "model": self.model, "input": text }));
        if let Some(key) = self.api_key.as_deref() {
            request = request.bearer_auth(key);
        }
        let response = request.send().ok()?.error_for_status().ok()?;
        let value: Value = response.json().ok()?;
        parse_embedding(&value)
    }
}

impl EmbedBackend for RemoteOpenAiCompat {
    fn model(&self) -> &str {
        &self.model
    }

    fn embed(&self, text: &str) -> Option<QuantizedVec> {
        self.embed_f32(text)
            .map(|values| quantize_f32(&self.model, &values))
    }
}

/// 自动选择后端；任何远程失败都 fail-open 回内置哈希，永不返回错误。
pub fn embed_text(text: &str) -> QuantizedVec {
    if !text.trim().is_empty() {
        if let Some(remote) = RemoteOpenAiCompat::from_env() {
            if let Some(vector) = remote.embed(text) {
                return vector;
            }
        }
    }
    BuiltinHashInt8.embed_quantized(text)
}

/// 当前生效后端的短标签（写入 `embedding_stats_json.backend`）。
pub fn backend_name() -> &'static str {
    if RemoteOpenAiCompat::from_env().is_some() {
        "remote-openai-compat"
    } else {
        "builtin-hash-int8"
    }
}

/// 当前生效后端的模型标识（远程未配置时就是内置模型）。
pub fn active_model() -> String {
    RemoteOpenAiCompat::from_env()
        .map(|remote| remote.model)
        .unwrap_or_else(|| BUILTIN_MODEL.to_string())
}

/// 当前生效后端的默认维度。远程真实维度以响应为准，这里给内置默认值。
pub fn active_dim() -> usize {
    DEFAULT_DIM
}

fn parse_embedding(value: &Value) -> Option<Vec<f32>> {
    let first = value.get("data")?.as_array()?.first()?;
    let values = first.get("embedding")?.as_array()?;
    let vector: Vec<f32> = values
        .iter()
        .filter_map(|item| item.as_f64().map(|number| number as f32))
        .collect();
    if vector.is_empty() {
        None
    } else {
        Some(vector)
    }
}

// ── 特征哈希 / 双语分词 ─────────────────────────────────────────────

fn fnv1a64(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || (ch.is_alphabetic() && !is_cjk(ch))
}

fn push_cjk_features(run: &[char], out: &mut Vec<(String, f32)>) {
    match run.len() {
        0 => {}
        1 => out.push((run[0].to_string(), CJK_UNIGRAM_WEIGHT)),
        _ => {
            for window in run.windows(2) {
                out.push((window.iter().collect::<String>(), CJK_BIGRAM_WEIGHT));
            }
            if run.len() >= 3 {
                for window in run.windows(3) {
                    out.push((window.iter().collect::<String>(), CJK_TRIGRAM_WEIGHT));
                }
            }
        }
    }
}

fn push_word_features(word: &str, out: &mut Vec<(String, f32)>) {
    if word.is_empty() {
        return;
    }
    out.push((format!("w:{word}"), WORD_WEIGHT));
    let chars: Vec<char> = word.chars().collect();
    if chars.len() >= 3 {
        for window in chars.windows(3) {
            out.push((
                format!("g:{}", window.iter().collect::<String>()),
                WORD_TRIGRAM_WEIGHT,
            ));
        }
    }
}

/// CJK 连续串按 2/3-gram 切；ASCII/Latin 单词保留整词并补 3-gram。
fn collect_features(text: &str) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = Vec::new();
    let mut cjk_run: Vec<char> = Vec::new();
    let mut word = String::new();
    for ch in text.chars().flat_map(|item| item.to_lowercase()) {
        if is_cjk(ch) {
            if !word.is_empty() {
                push_word_features(&word, &mut out);
                word.clear();
            }
            cjk_run.push(ch);
        } else if is_word_char(ch) {
            if !cjk_run.is_empty() {
                push_cjk_features(&cjk_run, &mut out);
                cjk_run.clear();
            }
            word.push(ch);
        } else {
            if !cjk_run.is_empty() {
                push_cjk_features(&cjk_run, &mut out);
                cjk_run.clear();
            }
            if !word.is_empty() {
                push_word_features(&word, &mut out);
                word.clear();
            }
        }
    }
    if !cjk_run.is_empty() {
        push_cjk_features(&cjk_run, &mut out);
    }
    if !word.is_empty() {
        push_word_features(&word, &mut out);
    }
    out
}

// ── 混合检索 RRF 融合 ────────────────────────────────────────────────

/// Reciprocal Rank Fusion：词法列表 + 向量候选列表（按相似度降序）融合。
///
/// `score = Σ 1 / (k + rank)`，`rank` 从 1 开始；同分按 id 字典序稳定排序。
pub fn rrf_fuse(
    lexical_ids: &[String],
    vector_ids: &[(String, f32)],
    k: f32,
) -> Vec<(String, f32)> {
    let k = if k.is_finite() && k > 0.0 {
        k
    } else {
        DEFAULT_RRF_K
    };
    let mut scores: HashMap<String, f64> = HashMap::new();
    let mut add = |id: &str, rank: usize| {
        if id.trim().is_empty() {
            return;
        }
        *scores.entry(id.to_string()).or_insert(0.0) +=
            1.0 / (f64::from(k) + rank as f64);
    };
    for (index, id) in lexical_ids.iter().enumerate() {
        add(id, index + 1);
    }
    let mut vector_sorted: Vec<&(String, f32)> = vector_ids.iter().collect();
    vector_sorted.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    for (index, (id, _similarity)) in vector_sorted.iter().enumerate() {
        add(id, index + 1);
    }
    let mut fused: Vec<(String, f32)> = scores
        .into_iter()
        .map(|(id, score)| (id, score as f32))
        .collect();
    fused.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    fused
}

// ── 离线慢循环蒸馏 ───────────────────────────────────────────────────

/// 离线抽取式摘要 + 可选本地 LFM 精炼。
///
/// **只用于后台慢循环**，绝不进入前台主模型决策路径。输出永远是非空文本
/// （输入为空时返回空串），长度按字符计不超过 320。
pub fn distill_offline_summary(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.chars().count() <= MAX_SUMMARY_CHARS {
        return trimmed.to_string();
    }
    if let Some(local) = LocalLfm::from_env() {
        if let Some(summary) = local.summarize(trimmed) {
            let cleaned = collapse_whitespace(&summary);
            if !cleaned.is_empty() {
                return clip_chars(&cleaned, MAX_SUMMARY_CHARS);
            }
        }
    }
    deterministic_summary(trimmed)
}

struct LocalLfm {
    endpoint: String,
    model: String,
    api_key: Option<String>,
}

impl LocalLfm {
    fn from_env() -> Option<Self> {
        let endpoint = std::env::var("LUNAC_LOCAL_LFM_URL")
            .ok()?
            .trim()
            .to_string();
        if endpoint.is_empty() {
            return None;
        }
        let model = std::env::var("LUNAC_LOCAL_LFM_MODEL")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "lfm".to_string());
        let api_key = std::env::var("LUNAC_LOCAL_LFM_API_KEY")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        Some(Self {
            endpoint,
            model,
            api_key,
        })
    }

    fn completions_url(&self) -> String {
        join_url(&self.endpoint, "v1/chat/completions")
    }

    fn summarize(&self, text: &str) -> Option<String> {
        let client = http_client(REMOTE_LFM_TIMEOUT_MS, &self.endpoint)?;
        let body = json!({
            "model": self.model,
            "temperature": 0.0,
            "max_tokens": 256,
            "messages": [
                {
                    "role": "system",
                    "content": "你是离线慢循环摘要器。只输出不超过 320 字的事实摘要，不要寒暄，不要编造。"
                },
                { "role": "user", "content": text }
            ]
        });
        let mut request = client.post(self.completions_url()).json(&body);
        if let Some(key) = self.api_key.as_deref() {
            request = request.bearer_auth(key);
        }
        let response = request.send().ok()?.error_for_status().ok()?;
        let value: Value = response.json().ok()?;
        let content = value
            .get("choices")?
            .as_array()?
            .first()?
            .get("message")?
            .get("content")?
            .as_str()?
            .trim();
        if content.is_empty() {
            None
        } else {
            Some(content.to_string())
        }
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn contains_any(text: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| text.contains(marker))
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut buffer = String::new();
    for ch in text.chars() {
        buffer.push(ch);
        if matches!(
            ch,
            '。' | '！' | '？' | '；' | '!' | '?' | ';' | '\n' | '.'
        ) {
            let sentence = buffer.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_string());
            }
            buffer.clear();
        }
    }
    let tail = buffer.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn deterministic_summary(text: &str) -> String {
    const TOOL_MARKERS: &[&str] = &[
        "tool", "工具", "error", "failed", "失败", "成功", "测试", "test", "passed", "修复",
        "result", "结果", "exit code", "完成", "运行",
    ];
    const GOAL_MARKERS: &[&str] = &[
        "目标", "需求", "用户", "要求", "goal", "task", "任务", "问题",
    ];
    const CONCLUSION_MARKERS: &[&str] = &[
        "结论", "因此", "所以", "最终", "总结", "完成", "todo", "下一步", "建议",
    ];

    let sentences = split_sentences(text);
    if sentences.is_empty() {
        return clip_chars(text.trim(), MAX_SUMMARY_CHARS);
    }

    struct Candidate {
        index: usize,
        text: String,
        score: f64,
    }

    let mut candidates: Vec<Candidate> = Vec::new();
    for (index, sentence) in sentences.iter().enumerate() {
        let trimmed = sentence.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut score = 1.0f64;
        if contains_any(&lower, TOOL_MARKERS) {
            score += 2.0;
        }
        if contains_any(&lower, GOAL_MARKERS) {
            score += 1.5;
        }
        if contains_any(&lower, CONCLUSION_MARKERS) {
            score += 1.0;
        }
        let length = trimmed.chars().count();
        if length < 4 {
            score -= 0.5;
        }
        // 越靠前的句子越可能是目标 / 结论，给一个很小的位置偏置。
        score += 0.5 / (index as f64 + 1.0);
        candidates.push(Candidate {
            index,
            text: trimmed.to_string(),
            score,
        });
    }

    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.index.cmp(&b.index))
    });

    let mut selected: Vec<(usize, String)> = Vec::new();
    let mut used = 0usize;
    for candidate in candidates {
        let extra = candidate.text.chars().count() + usize::from(!selected.is_empty());
        if used + extra <= MAX_SUMMARY_CHARS {
            used += extra;
            selected.push((candidate.index, candidate.text));
        }
        if used >= MAX_SUMMARY_CHARS.saturating_sub(8) {
            break;
        }
    }
    if selected.is_empty() {
        return clip_chars(text.trim(), MAX_SUMMARY_CHARS);
    }
    selected.sort_by_key(|(index, _)| *index);
    let joined = selected
        .into_iter()
        .map(|(_, sentence)| sentence)
        .collect::<Vec<_>>()
        .join(" ");
    clip_chars(&joined, MAX_SUMMARY_CHARS)
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

// ── HTTP 小工具（全部跨平台，loopback 强制 no_proxy）───────────────

fn http_client(timeout_ms: u64, endpoint: &str) -> Option<reqwest::blocking::Client> {
    let mut builder =
        reqwest::blocking::Client::builder().timeout(Duration::from_millis(timeout_ms));
    if is_loopback_endpoint(endpoint) {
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

fn join_url(base: &str, suffix: &str) -> String {
    let base = base.trim_end_matches('/');
    let direct = format!("/{suffix}");
    if base.ends_with(&direct) {
        return base.to_string();
    }
    if let Some(rest) = suffix.strip_prefix("v1/") {
        if let Some(prefix) = base.strip_suffix("/v1") {
            return format!("{prefix}/v1/{rest}");
        }
    }
    format!("{base}/{suffix}")
}

// ── 测试 ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_cosine_roundtrip_accuracy() {
        let model = "test-model";
        let vector = quantize_f32(model, &[0.6, 0.8]);
        assert_eq!(vector.model, model);
        assert_eq!(vector.dim, 2);
        assert!((cosine_int8(&vector, &vector) - 1.0).abs() < 0.01);

        let right = quantize_f32(model, &[1.0, 0.0]);
        let up = quantize_f32(model, &[0.0, 1.0]);
        let left = quantize_f32(model, &[-1.0, 0.0]);
        assert!(cosine_int8(&right, &up).abs() < 0.01, "正交向量必须接近 0");
        assert!(
            (cosine_int8(&right, &left) + 1.0).abs() < 0.01,
            "相反向量必须接近 -1"
        );
    }

    #[test]
    fn quantize_zero_vector_and_dim_mismatch_are_safe() {
        let zero = quantize_f32("m", &[0.0, 0.0, 0.0]);
        assert_eq!(zero.scale, 0.0);
        assert!(zero.data.iter().all(|value| *value == 0));
        assert_eq!(cosine_int8(&zero, &zero), 0.0);

        let a = quantize_f32("m", &[1.0, 0.0]);
        let b = quantize_f32("m", &[1.0, 0.0, 0.0]);
        assert_eq!(cosine_int8(&a, &b), 0.0, "维度不一致必须返回 0");
    }

    #[test]
    fn quantize_bytes_roundtrip_preserves_similarity() {
        let vector = quantize_f32("m", &[0.2, -0.5, 0.9, 0.1]);
        let bytes = vector.to_bytes();
        assert_eq!(bytes.len(), vector.dim);
        let restored = QuantizedVec::from_bytes(
            vector.model.clone(),
            vector.dim,
            vector.scale,
            &bytes,
        )
        .expect("合法长度必须还原");
        assert_eq!(restored.data, vector.data);
        assert!((cosine_int8(&vector, &restored) - 1.0).abs() < 0.001);
        assert!(QuantizedVec::from_bytes("m".to_string(), 8, 1.0, &bytes).is_none());
    }

    #[test]
    fn builtin_bilingual_similarity_beats_unrelated() {
        let backend = BuiltinHashInt8::new();
        let cjk_query = backend.embed_quantized("向量检索与混合召回");
        let cjk_related = backend.embed_quantized("混合检索向量方案");
        let cjk_unrelated = backend.embed_quantized("今天天气晴朗");
        let related = cosine_int8(&cjk_query, &cjk_related);
        let unrelated = cosine_int8(&cjk_query, &cjk_unrelated);
        assert!(related > 0.15, "相关中文短语相似度太低: {related}");
        assert!(
            related > unrelated + 0.15,
            "相关({related}) 必须显著高于无关({unrelated})"
        );

        let en_query = backend.embed_quantized("hybrid vector retrieval");
        let en_related = backend.embed_quantized("vector retrieval hybrid engine");
        let en_unrelated = backend.embed_quantized("pasta recipe cooking");
        let en_related_score = cosine_int8(&en_query, &en_related);
        let en_unrelated_score = cosine_int8(&en_query, &en_unrelated);
        assert!(
            en_related_score > 0.4,
            "相关英文短语相似度太低: {en_related_score}"
        );
        assert!(
            en_related_score > en_unrelated_score + 0.2,
            "英文相关({en_related_score}) 必须显著高于无关({en_unrelated_score})"
        );
    }

    #[test]
    fn builtin_hash_is_deterministic_and_256_dim() {
        let backend = BuiltinHashInt8::new();
        let first = backend.embed("混合检索 memory recall").unwrap();
        let second = backend.embed("混合检索 memory recall").unwrap();
        assert_eq!(first.model, BUILTIN_MODEL);
        assert_eq!(first.dim, DEFAULT_DIM);
        assert_eq!(first.data, second.data);
        assert_eq!(first.scale, second.scale);
        assert!(cosine_int8(&first, &second) > 0.999);
    }

    #[test]
    fn rrf_fuse_shared_item_outranks_single_list_items() {
        let lexical = vec!["a".to_string(), "b".to_string()];
        let vector = vec![("b".to_string(), 0.9f32), ("c".to_string(), 0.8f32)];
        let fused = rrf_fuse(&lexical, &vector, 60.0);
        assert_eq!(fused.first().map(|item| item.0.as_str()), Some("b"));
        assert!(fused.iter().any(|item| item.0 == "a"));
        assert!(fused.iter().any(|item| item.0 == "c"));

        // 同分时按 id 字典序稳定排序（确定性）。
        let tie = rrf_fuse(&["z".to_string()], &[("y".to_string(), 0.1)], 60.0);
        assert_eq!(tie[0].0, "y");
        assert_eq!(tie[1].0, "z");
    }

    #[test]
    fn distill_offline_summary_is_deterministic_and_bounded() {
        let text = concat!(
            "目标：修复发布脚本并恢复安装流程。",
            "Read 工具返回 error: not found，用户要求重来一次。",
            "Edit 工具修复了脚本中的路径拼接错误。",
            "运行测试全部通过，构建成功。",
            "结论：发布流程已恢复，下一步补充回归测试。",
            "补充说明：这次改动只涉及离线慢循环，不影响前台主模型决策。",
            "验证：连续运行两次必须得到同一份摘要。"
        )
        .repeat(4);
        assert!(text.chars().count() > MAX_SUMMARY_CHARS);
        let first = distill_offline_summary(&text);
        let second = distill_offline_summary(&text);
        assert!(!first.is_empty());
        assert_eq!(first, second, "摘要必须确定性");
        assert!(
            first.chars().count() <= MAX_SUMMARY_CHARS,
            "摘要必须 <= 320 字符，实际 {}",
            first.chars().count()
        );
        assert!(
            first.contains("error") || first.contains("测试") || first.contains("结论"),
            "摘要应保留关键工具 / 结论句：{first}"
        );
    }
}
