// core-agent/src/tokens.rs
//
// M1（2026-12-08）：本地精确 Tokenizer 与上下文预算探针。
//
// 目标（docs/BACKEND-EVOLUTION-ROADMAP.md §M1）：
//   1. 用 `tiktoken-rs` 内置的 `o200k_base` / `cl100k_base` 做**本地精确** token 计数，
//      替掉「4 字符 / token + CJK 2 字符 / token」的粗估（中英混排 / 代码缩进 / JSON
//      工具返回下误差可达 25%–45%）。
//   2. 非 OpenAI 家族模型（DeepSeek / Claude）的分词口径与 o200k 并不完全一致，
//      因此用 Provider 实报的 `usage` 动态校准一个**定点比例尺**（千分比）。
//
// 硬约束（不得放宽）：
//   · **绝不阻塞冷启动**：两个 BPE 词表都包在 `OnceLock<Option<CoreBPE>>` 里，首次真正
//     需要计数时才构建。`agent.exe --version` / `--analyze` 等路径一次都不会碰到它们。
//   · **绝不因词表失败而崩溃**：初始化失败 ⇒ 记一次 WARN，随后永久回退到
//     [`crate::compaction::estimate_tokens_cjk_aware`] 的字符估算。
//   · 纯内存、无磁盘 IO、线程安全（`OnceLock` + `AtomicU64`）。
//
// 本模块只提供度量原语；接线点（每轮 API 调用的预算探针 / `--probe-tokens`）在
// `main.rs`，压缩阈值仍由 `compaction.rs` 的既有水位逻辑持有（M1 不改压缩策略本身）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;
use tiktoken_rs::{cl100k_base, o200k_base, CoreBPE};

/// 校准比例尺的硬下界（千分比）。低于它说明本地 tokenizer 严重高估，
/// 继续下探只会让预算判断失真 —— 宁可慢一点收敛也不放开。
pub(crate) const CALIBRATION_MIN_PERMILLE: u64 = 650;
/// 校准比例尺的硬上界（千分比）。DeepSeek / Claude 与 o200k 的偏差远小于 60%，
/// 超过这个范围基本是端点把「缓存命中 / 批量折扣」等口径混进了 `usage`，不应学习。
pub(crate) const CALIBRATION_MAX_PERMILLE: u64 = 1_600;
/// 第一条样本的 EMA 权重（千分比）。首条样本信息量最大，给 0.5 让它快速靠近。
const FIRST_OBSERVATION_WEIGHT: u64 = 500;
/// 后续样本的 EMA 权重（千分比）。0.35 兼顾收敛速度与抗抖动。
const STEADY_OBSERVATION_WEIGHT: u64 = 350;
/// 太小的样本没有统计意义（framing / 缓存对齐会主导比例），直接忽略。
const MIN_CALIBRATION_SAMPLE_TOKENS: u64 = 64;

// ── BPE 编码器的惰性单例 ─────────────────────────────────────────

fn o200k() -> Option<&'static CoreBPE> {
    static BPE: OnceLock<Option<CoreBPE>> = OnceLock::new();
    BPE.get_or_init(|| match o200k_base() {
        Ok(bpe) => Some(bpe),
        Err(e) => {
            crate::log::warn(format!(
                "o200k_base 词表初始化失败，token 计数回退到字符估算: {e}"
            ));
            None
        }
    })
    .as_ref()
}

fn cl100k() -> Option<&'static CoreBPE> {
    static BPE: OnceLock<Option<CoreBPE>> = OnceLock::new();
    BPE.get_or_init(|| match cl100k_base() {
        Ok(bpe) => Some(bpe),
        Err(e) => {
            crate::log::warn(format!(
                "cl100k_base 词表初始化失败，token 计数回退到字符估算: {e}"
            ));
            None
        }
    })
    .as_ref()
}

/// 这些老模型的官方词表是 `cl100k_base`；其余一律按 `o200k_base`（含 DeepSeek /
/// Claude —— 它们的真实偏差交给 [`TokenCalibrator`] 在线学习）。
fn uses_cl100k(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    model.contains("gpt-3.5")
        || model.contains("gpt-4-0613")
        || model.contains("gpt-4-32k")
        || model.contains("claude-2")
}

fn encode_len(bpe: Option<&'static CoreBPE>, text: &str) -> Option<u64> {
    bpe.map(|bpe| bpe.encode_with_special_tokens(text).len() as u64)
}

/// 用指定词表精确计数；`None` 表示该词表不可用（调用方决定回退策略）。
fn count_with_bpe(model: &str, text: &str) -> Option<u64> {
    if text.is_empty() {
        return Some(0);
    }
    let bpe = if uses_cl100k(model) { cl100k() } else { o200k() };
    encode_len(bpe, text)
}

// ── 文本计数缓存 ─────────────────────────────────────────────────
//
// 一轮对话里 `count_messages_tokens` 会把**整份** history 重新编码一遍；history
// 只追加不改写，于是每一轮都在重复计算前面几十条的同一段文本。tiktoken 对
// 十万字符级的历次要几十毫秒，而这段代码就夹在每次 send 之前 —— 流式对话
// 时它是一块最稳定的常驻 CPU。
//
// 缓存键取文本的两条独立 64 位哈希：`DefaultHasher` 只按字节扫一遍，比 BPE
// 编码快两个数量级。**两条哈希都与记录一致才算命中**，这样不必保留原文就能
// 把误判概率压到可忽略（真撞上也只是预算差几十个 token，不是逻辑错误）。
// 条目上限固定，写满整体清空 —— 一轮对话不会把内存拖成无界增长。
const TOKEN_CACHE_CAPACITY: usize = 4_096;
const HASH_SEED_PRIMARY: u64 = 0x9e37_79b9_7f4a_7c15;
const HASH_SEED_SECONDARY: u64 = 0x2545_f491_4f6c_dd1d;

#[derive(Debug, Clone, Copy)]
struct TokenCacheEntry {
    /// 第二条哈希：键命中之后再用它复核一次，别把哈希碰撞当命中。
    verify: u64,
    count: u64,
}

fn token_cache() -> &'static Mutex<HashMap<u64, TokenCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, TokenCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hash_with_seed(seed: u64, text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    seed.hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

/// 精确 token 计数（带平滑降级 + 进程内文本缓存）。
///
/// 模型名只影响「选 o200k 还是 cl100k」；词表初始化失败时回退到
/// [`crate::compaction::estimate_tokens_cjk_aware`]，**永不 panic、永不阻塞启动**。
///
/// 结果按 (词表族, 文本) 缓存：同一段历史每轮都会被重新问一遍，而它并不会变。
pub(crate) fn count_tokens_exact(model: &str, text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    // cl100k 与 o200k 对同一段文本给出不同的数，缓存键必须带上词表族。
    let family = if uses_cl100k(model) { 1u64 } else { 0u64 };
    let key = hash_with_seed(
        HASH_SEED_PRIMARY ^ family.wrapping_mul(0x100_0000_01b3),
        text,
    );
    let verify = hash_with_seed(HASH_SEED_SECONDARY ^ family, text);
    if let Ok(cache) = token_cache().lock() {
        if let Some(entry) = cache.get(&key) {
            if entry.verify == verify {
                return entry.count;
            }
        }
    }
    let count = count_with_bpe(model, text)
        .unwrap_or_else(|| crate::compaction::estimate_tokens_cjk_aware(text));
    if let Ok(mut cache) = token_cache().lock() {
        if cache.len() >= TOKEN_CACHE_CAPACITY {
            cache.clear();
        }
        cache.insert(key, TokenCacheEntry { verify, count });
    }
    count
}

/// `--probe-tokens` 用：强制走 `o200k_base`（与模型选择无关）。
pub(crate) fn count_tokens_o200k(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    encode_len(o200k(), text)
        .unwrap_or_else(|| crate::compaction::estimate_tokens_cjk_aware(text))
}

/// `--probe-tokens` 用：强制走 `cl100k_base`（与模型选择无关）。
pub(crate) fn count_tokens_cl100k(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    encode_len(cl100k(), text)
        .unwrap_or_else(|| crate::compaction::estimate_tokens_cjk_aware(text))
}

// ── 消息体计数 ───────────────────────────────────────────────────

/// 每轮请求里一条 message 的固定 framing 开销（role / 分隔符 / 结构标记）。
/// 与 OpenAI 的 `tokens_per_message` 同量级；对 100+ 条历史，这部分不可忽略。
pub(crate) const MESSAGE_FRAMING_TOKENS: u64 = 4;

/// 图片块没有可分词文本（base64 更不该进 tokenizer）。给一个保守的固定值，
/// 避免把整段 base64 串按字符数计成几万 token。
const IMAGE_BLOCK_TOKEN_ESTIMATE: u64 = 1_600;

fn count_content_block(model: &str, block: &Value, total: &mut u64) {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                *total = total.saturating_add(count_tokens_exact(model, text));
            }
        }
        Some("thinking") => {
            let text = block
                .get("thinking")
                .or_else(|| block.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            *total = total.saturating_add(count_tokens_exact(model, text));
        }
        Some("tool_use") => {
            if let Some(name) = block.get("name").and_then(Value::as_str) {
                *total = total.saturating_add(count_tokens_exact(model, name));
            }
            if let Some(input) = block.get("input") {
                let json = serde_json::to_string(input).unwrap_or_default();
                *total = total.saturating_add(count_tokens_exact(model, &json));
            }
        }
        Some("tool_result") => match block.get("content") {
            Some(Value::String(text)) => {
                *total = total.saturating_add(count_tokens_exact(model, text));
            }
            Some(Value::Array(blocks)) => {
                for inner in blocks {
                    count_content_block(model, inner, total);
                }
            }
            Some(other) => {
                let json = serde_json::to_string(other).unwrap_or_default();
                *total = total.saturating_add(count_tokens_exact(model, &json));
            }
            None => {}
        },
        Some("image") => {
            *total = total.saturating_add(IMAGE_BLOCK_TOKEN_ESTIMATE);
        }
        _ => {
            // 未知块：退回序列化计数。已知的文本 / 工具 / 图片块都不会走到这里，
            // 因此不会把 base64 正文按字符计成巨量 token。
            let json = serde_json::to_string(block).unwrap_or_default();
            *total = total.saturating_add(count_tokens_exact(model, &json));
        }
    }
}

fn count_message(model: &str, message: &Value) -> u64 {
    let mut total = MESSAGE_FRAMING_TOKENS;
    match message.get("content") {
        Some(Value::String(text)) => {
            total = total.saturating_add(count_tokens_exact(model, text));
        }
        Some(Value::Array(blocks)) => {
            for block in blocks {
                count_content_block(model, block, &mut total);
            }
        }
        Some(Value::Null) | None => {}
        Some(other) => {
            let json = serde_json::to_string(other).unwrap_or_default();
            total = total.saturating_add(count_tokens_exact(model, &json));
        }
    }
    total
}

/// 一次完整请求的输入 token 数：系统提示词 + 工具 schema + 全部消息内容块。
///
/// `tools_json` 是序列化后的工具定义（BTreeMap 键序，逐字节可复现）；
/// 传空串表示本次请求没有工具。
pub(crate) fn count_messages_tokens(
    model: &str,
    system: &str,
    tools_json: &str,
    messages: &[Value],
) -> u64 {
    let mut total = count_tokens_exact(model, system);
    total = total.saturating_add(count_tokens_exact(model, tools_json));
    for message in messages {
        total = total.saturating_add(count_message(model, message));
    }
    total
}

// ── 在线校准 ─────────────────────────────────────────────────────

/// 定点比例尺：`apply(raw) = (raw * scale + 500) / 1000`。
///
/// 所有字段都是 `AtomicU64`，因此可以被多个会话线程共享；进程内单例见
/// [`global_calibrator`]。
#[derive(Debug)]
pub(crate) struct TokenCalibrator {
    /// 千分比比例尺，初值 1000（= 不校准），钳制在
    /// [`CALIBRATION_MIN_PERMILLE`, `CALIBRATION_MAX_PERMILLE`]。
    scale_permille: AtomicU64,
    /// 已采纳的样本数（首条样本用更大的 EMA 权重）。
    samples: AtomicU64,
}

impl TokenCalibrator {
    pub(crate) const fn new() -> Self {
        Self {
            scale_permille: AtomicU64::new(1000),
            samples: AtomicU64::new(0),
        }
    }

    pub(crate) fn scale_permille(&self) -> u64 {
        self.scale_permille.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn samples(&self) -> u64 {
        self.samples.load(Ordering::Acquire)
    }

    /// 把本地原始计数换算成「预计 Provider 会报的输入 token 数」。
    pub(crate) fn apply(&self, raw_tokens: u64) -> u64 {
        let scale = self.scale_permille();
        raw_tokens.saturating_mul(scale).saturating_add(500) / 1_000
    }

    /// 学习一条 `(本地原始计数, Provider 实报总输入)` 样本。
    ///
    /// 只有两侧都达到 [`MIN_CALIBRATION_SAMPLE_TOKENS`] 才采纳；比例先钳制再走 EMA，
    /// 首条权重 0.5、其后 0.35。非 OpenAI 模型（DeepSeek / Claude）通常 2–3 轮
    /// 就能把误差压到 5% 以内。
    pub(crate) fn observe(&self, raw_tokens: u64, provider_total_input_tokens: u64) {
        if raw_tokens < MIN_CALIBRATION_SAMPLE_TOKENS
            || provider_total_input_tokens < MIN_CALIBRATION_SAMPLE_TOKENS
        {
            return;
        }
        // 先占样本序号：0 = 首条。并发下可能出现两条都拿到 0 的极小窗口，
        // 但比例尺本身用 CAS 更新，结果仍然单调且被钳制，不影响正确性。
        let prior = self.samples.fetch_add(1, Ordering::AcqRel);
        let weight = if prior == 0 {
            FIRST_OBSERVATION_WEIGHT
        } else {
            STEADY_OBSERVATION_WEIGHT
        };
        let target_u128 = (provider_total_input_tokens as u128 * 1_000)
            .saturating_add(raw_tokens as u128 / 2)
            / raw_tokens as u128;
        let target = if target_u128 < CALIBRATION_MIN_PERMILLE as u128 {
            CALIBRATION_MIN_PERMILLE
        } else if target_u128 > CALIBRATION_MAX_PERMILLE as u128 {
            CALIBRATION_MAX_PERMILLE
        } else {
            target_u128 as u64
        };

        let _ = self.scale_permille.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |current| {
                let current = current.clamp(CALIBRATION_MIN_PERMILLE, CALIBRATION_MAX_PERMILLE);
                let delta = target as i128 - current as i128;
                let step = delta * weight as i128 / 1_000;
                let next = (current as i128 + step)
                    .clamp(CALIBRATION_MIN_PERMILLE as i128, CALIBRATION_MAX_PERMILLE as i128)
                    as u64;
                Some(next)
            },
        );
    }
}

impl Default for TokenCalibrator {
    fn default() -> Self {
        Self::new()
    }
}

/// 进程级默认校准器（一个 `agent.exe` 通常只服务一个会话）。
pub(crate) fn global_calibrator() -> &'static TokenCalibrator {
    static CALIBRATOR: OnceLock<TokenCalibrator> = OnceLock::new();
    CALIBRATOR.get_or_init(TokenCalibrator::new)
}

// ── 预算探针 ─────────────────────────────────────────────────────

/// 每轮 API 响应落进 `harness-trace.jsonl` 的预算探针。
///
/// `estimation_error_pct` 是**学习前**的预测误差（本地原始估算 vs Provider 实报），
/// `calibrated_error_pct` 是校准后的误差。两者一起看才能判断「校准是否真的在收敛」。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct TokenBudgetProbe {
    pub(crate) local_estimated_input_tokens: u64,
    pub(crate) calibrated_input_tokens: u64,
    pub(crate) provider_reported_input_tokens: u64,
    pub(crate) estimation_error_pct: f64,
    pub(crate) calibrated_error_pct: f64,
    pub(crate) cache_read_tokens: u64,
    pub(crate) cache_creation_tokens: u64,
    pub(crate) cache_hit_ratio: f64,
    pub(crate) calibrator_scale_permille: u64,
    pub(crate) compaction_triggered: bool,
}

/// 百分比误差：`|local - provider| / provider`，`provider == 0` 时返回 0.0
/// （绝不产生 NaN / Inf —— 这些值要进 JSONL 和前端图表）。
pub(crate) fn estimation_error_pct(local: u64, provider: u64) -> f64 {
    if provider == 0 {
        return 0.0;
    }
    local.abs_diff(provider) as f64 / provider as f64 * 100.0
}

/// 缓存命中率：`cache_read / 总输入`（总输入 = 直付 + 缓存读 + 缓存写）。
fn cache_hit_ratio(cache_read_tokens: u64, provider_total_input_tokens: u64) -> f64 {
    if provider_total_input_tokens == 0 {
        return 0.0;
    }
    cache_read_tokens as f64 / provider_total_input_tokens as f64
}

impl TokenBudgetProbe {
    /// 构造探针。`provider_reported_input_tokens` 必须是三类输入之和
    /// （`input + cache_read + cache_creation`）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_probe(
        local_estimated_input_tokens: u64,
        calibrated_input_tokens: u64,
        provider_reported_input_tokens: u64,
        cache_read_tokens: u64,
        cache_creation_tokens: u64,
        calibrator_scale_permille: u64,
        compaction_triggered: bool,
    ) -> Self {
        Self {
            local_estimated_input_tokens,
            calibrated_input_tokens,
            provider_reported_input_tokens,
            estimation_error_pct: estimation_error_pct(
                local_estimated_input_tokens,
                provider_reported_input_tokens,
            ),
            calibrated_error_pct: estimation_error_pct(
                calibrated_input_tokens,
                provider_reported_input_tokens,
            ),
            cache_read_tokens,
            cache_creation_tokens,
            cache_hit_ratio: cache_hit_ratio(
                cache_read_tokens,
                provider_reported_input_tokens,
            ),
            calibrator_scale_permille,
            compaction_triggered,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_text_is_zero_and_encoders_initialize() {
        assert_eq!(count_tokens_exact("gpt-4o", ""), 0);
        assert_eq!(count_tokens_o200k(""), 0);
        assert_eq!(count_tokens_cl100k(""), 0);
        // 两个词表都必须能成功惰性构建（离线资产随 crate 分发）。
        assert!(o200k().is_some(), "o200k_base 应当可用");
        assert!(cl100k().is_some(), "cl100k_base 应当可用");
    }

    #[test]
    fn counts_english_text() {
        let text = "The quick brown fox jumps over the lazy dog. \
                    Deterministic token counting beats character heuristics.";
        let tokens = count_tokens_exact("gpt-4o", text);
        // 英文平均约 4 字符/token；单词边界会带来少量波动。
        assert!(tokens >= 15, "英文计数偏低: {tokens}");
        assert!(tokens < text.chars().count() as u64, "英文计数不应超过字符数");
        // 同名文本在两条词表路径上都应给出正数（cl100k 只对老模型名生效）。
        assert!(count_tokens_o200k(text) > 0);
        assert!(count_tokens_cl100k(text) > 0);
        assert!(count_tokens_exact("gpt-3.5-turbo", text) > 0);
    }

    #[test]
    fn counts_chinese_text() {
        let text = "本地精确分词器应该显著降低中英文混合内容的预算误差，\
                    尤其是在代码缩进和工具返回 JSON 的场景下。";
        let tokens = count_tokens_exact("deepseek-chat", text);
        let chars = text.chars().count() as u64;
        // 中文常见 1–2 字符/token；精确分词明显少于按字符计。
        assert!(tokens > 0);
        assert!(tokens <= chars, "中文 token 数不应超过字符数: {tokens} vs {chars}");
        assert!(tokens * 2 >= chars / 2, "中文计数异常偏低: {tokens}");
    }

    #[test]
    fn counts_rust_and_typescript_code() {
        let rust = r#"
fn main() {
    let values: Vec<u64> = (0..10).map(|n| n * n).collect();
    print!("{values:?}");
}
"#;
        let ts = r#"
export function turnsFromHistoryResponse(response: HistoryResponse): Turn[] {
  return response.messages.flatMap((message) =>
    message.role === "assistant" ? message.turns ?? [] : [],
  );
}
"#;
        for code in [rust, ts] {
            let tokens = count_tokens_exact("gpt-4o", code);
            assert!(tokens > 10, "代码 token 数异常: {tokens}");
            assert!(
                tokens < code.chars().count() as u64,
                "代码 token 数不应超过字符数: {tokens}"
            );
        }
        // 代码里的符号密集，通常比等长自然语言更费 token。
        assert!(
            count_tokens_exact("gpt-4o", rust) > count_tokens_exact("gpt-4o", "hello world hello world")
        );
    }

    #[test]
    fn counts_json_payloads_and_message_blocks() {
        let payload = json!({
            "file_path": "D:\\cc\\lunac-master\\core-agent\\src\\main.rs",
            "offset": 1024,
            "limit": 200,
            "content": "fn main() { let total = 1 + 1; }"
        });
        let encoded = serde_json::to_string(&payload).unwrap();
        assert!(count_tokens_exact("gpt-4o", &encoded) > 8);

        let messages = vec![
            json!({"role": "user", "content": "请精确统计这段内容的 token 数。"}),
            json!({"role": "assistant", "content": [
                {"type": "text", "text": "好的，我先读取文件。"},
                {"type": "tool_use", "id": "toolu_1", "name": "Read",
                 "input": {"file_path": "src/main.rs", "offset": 0, "limit": 200}}
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1",
                 "content": [{"type": "text", "text": "fn main() { /* ... */ }"}]}
            ]}),
        ];
        let tools = r#"[{"name":"Read","description":"Read a file","input_schema":{"type":"object"}}]"#;
        let total = count_messages_tokens("deepseek-chat", "You are a coding agent.", tools, &messages);
        assert!(total > 3 * MESSAGE_FRAMING_TOKENS, "消息计数应包含 framing 与正文");
        // 去掉系统提示词和工具后，消息部分必须更小。
        let messages_only = count_messages_tokens("deepseek-chat", "", "", &messages);
        assert!(messages_only > 0 && messages_only < total);
    }

    #[test]
    fn calibration_converges_within_three_turns_for_high_ratio() {
        let raw = 4_000u64;
        let provider = (raw as f64 * 1.18).round() as u64;
        let calibrator = TokenCalibrator::new();
        for _ in 0..3 {
            let _prediction = calibrator.apply(raw);
            calibrator.observe(raw, provider);
        }
        let error = estimation_error_pct(calibrator.apply(raw), provider);
        assert!(
            error < 5.0,
            "1.18x 校准 3 轮后误差应 < 5%，实际 {error:.2}% (scale={})",
            calibrator.scale_permille()
        );
        assert_eq!(calibrator.samples(), 3);
    }

    #[test]
    fn calibration_converges_within_three_turns_for_low_ratio() {
        let raw = 4_000u64;
        let provider = (raw as f64 * 0.85).round() as u64;
        let calibrator = TokenCalibrator::new();
        for _ in 0..3 {
            let _prediction = calibrator.apply(raw);
            calibrator.observe(raw, provider);
        }
        let error = estimation_error_pct(calibrator.apply(raw), provider);
        assert!(
            error < 5.0,
            "0.85x 校准 3 轮后误差应 < 5%，实际 {error:.2}% (scale={})",
            calibrator.scale_permille()
        );
        // 比例尺必须落在合法区间内。
        assert!(
            (CALIBRATION_MIN_PERMILLE..=CALIBRATION_MAX_PERMILLE)
                .contains(&calibrator.scale_permille())
        );
    }

    #[test]
    fn calibration_ignores_tiny_samples_and_clamps_extremes() {
        let calibrator = TokenCalibrator::new();
        calibrator.observe(10, 10_000);
        assert_eq!(calibrator.samples(), 0, "过小样本必须被忽略");
        assert_eq!(calibrator.scale_permille(), 1000);

        // 极端高估：比例尺只会向 1600 逼近，且绝不越过硬上界。
        for _ in 0..64 {
            calibrator.observe(1_000, 100_000);
        }
        let high = calibrator.scale_permille();
        assert!(high <= CALIBRATION_MAX_PERMILLE, "比例尺越过上界: {high}");
        assert!(high >= CALIBRATION_MAX_PERMILLE - 5, "比例尺未逼近上界: {high}");

        // 极端低估：同理，最终逼近 650 硬下界（provider 仍需 ≥ 64 才被采纳）。
        for _ in 0..128 {
            calibrator.observe(1_000, 64);
        }
        let low = calibrator.scale_permille();
        assert!(low >= CALIBRATION_MIN_PERMILLE, "比例尺越过下界: {low}");
        assert!(low <= CALIBRATION_MIN_PERMILLE + 5, "比例尺未逼近下界: {low}");
    }

    #[test]
    fn probe_computes_percentages_and_cache_ratio() {
        let probe = TokenBudgetProbe::build_probe(100, 110, 120, 60, 20, 1_100, true);
        assert_eq!(probe.local_estimated_input_tokens, 100);
        assert_eq!(probe.calibrated_input_tokens, 110);
        assert_eq!(probe.provider_reported_input_tokens, 120);
        assert!((probe.estimation_error_pct - (20.0 / 120.0 * 100.0)).abs() < 1e-9);
        assert!((probe.calibrated_error_pct - (10.0 / 120.0 * 100.0)).abs() < 1e-9);
        assert!((probe.cache_hit_ratio - 0.5).abs() < 1e-9);
        assert!(probe.compaction_triggered);

        let value = serde_json::to_value(&probe).unwrap();
        assert_eq!(value["local_estimated_input_tokens"], json!(100));
        assert_eq!(value["provider_reported_input_tokens"], json!(120));
        assert_eq!(value["calibrator_scale_permille"], json!(1_100));
        assert_eq!(value["compaction_triggered"], json!(true));
        // 键序稳定（BTreeMap），序列化可复现。
        let again = serde_json::to_string(&probe).unwrap();
        assert_eq!(again, serde_json::to_string(&probe).unwrap());
    }

    #[test]
    fn probe_is_zero_division_safe() {
        let probe = TokenBudgetProbe::build_probe(0, 0, 0, 0, 0, 1_000, false);
        assert_eq!(probe.estimation_error_pct, 0.0);
        assert_eq!(probe.calibrated_error_pct, 0.0);
        assert_eq!(probe.cache_hit_ratio, 0.0);
        assert!(probe.estimation_error_pct.is_finite());
        assert!(probe.calibrated_error_pct.is_finite());
        assert!(probe.cache_hit_ratio.is_finite());
        // 即使本地估算为正、Provider 报 0，也不能出现 NaN / Inf。
        let fallback = TokenBudgetProbe::build_probe(500, 450, 0, 0, 0, 1_000, false);
        assert_eq!(fallback.estimation_error_pct, 0.0);
        assert_eq!(fallback.calibrated_error_pct, 0.0);
        assert!(serde_json::to_value(&fallback).is_ok());
    }

    #[test]
    fn image_blocks_use_fixed_estimate_not_base64_length() {
        let huge_base64 = "A".repeat(200_000);
        let messages = vec![json!({"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": huge_base64}}
        ]})];
        let tokens = count_messages_tokens("gpt-4o", "", "", &messages);
        assert_eq!(tokens, MESSAGE_FRAMING_TOKENS + IMAGE_BLOCK_TOKEN_ESTIMATE);
    }

    #[test]
    fn count_is_never_panicking_for_unknown_shapes() {
        let weird = vec![
            json!({"role": "user"}),
            json!({"role": "assistant", "content": null}),
            json!({"role": "user", "content": 42}),
            json!({"role": "user", "content": [{"type": "future_block", "payload": {"a": 1}}]}),
        ];
        let tokens = count_messages_tokens("gpt-4o", "sys", "", &weird);
        assert!(tokens >= 4 * MESSAGE_FRAMING_TOKENS);
    }
}
