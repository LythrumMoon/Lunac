//! Stage 2A model transport primitives (CMD-086).
//!
//! The harness is deliberately **transport-agnostic**: the same agent loop should be
//! able to talk to an HTTP/SSE endpoint, a WebSocket realtime endpoint, or an in-process
//! FFI model without changing a single call site. This module carries the description of
//! *what* the current endpoint can do ([`ModelCapabilities`]) and the cheap, deterministic
//! request tuning derived from it ([`RequestTuning`]).
//!
//! **Zero new Cargo crates** — everything here is plain `std` + `serde_json`.
//!
//! The second primitive is [`FailoverChain`]: an ordered list of
//! [`FailoverCandidate`]s that can be marked unhealthy after a 429/5xx/connection
//! failure and skipped until [`FailoverChain::reset`] (e.g. at the start of a new turn).
//! It is intentionally not wired into `main.rs` yet — Stage 2B consumes it; unit tests
//! pin the selection / exhaustion behaviour.
#![allow(dead_code)]

use std::collections::HashSet;

/// How the agent talks to a model endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// HTTP request + Server-Sent-Events stream (the current `main.rs` path).
    HttpSse,
    /// Bidirectional realtime transport (reserved for Stage 2B).
    WebSocketRealtime,
    /// In-process / FFI model (local runtime, no network).
    LocalFfi,
}

impl TransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TransportKind::HttpSse => "http_sse",
            TransportKind::WebSocketRealtime => "websocket_realtime",
            TransportKind::LocalFfi => "local_ffi",
        }
    }

    /// Deterministic kind inference from the configured base URL.
    ///
    /// `ffi:` / `local:` / `file:` prefixes are treated as local runtimes so a future
    /// local provider never accidentally gets network-only tuning.
    pub fn from_url(base_url: &str) -> Self {
        let url = base_url.trim().to_ascii_lowercase();
        if url.starts_with("ffi:")
            || url.starts_with("local:")
            || url.starts_with("file:")
        {
            TransportKind::LocalFfi
        } else if url.starts_with("ws://") || url.starts_with("wss://") {
            TransportKind::WebSocketRealtime
        } else {
            TransportKind::HttpSse
        }
    }
}

/// What a concrete `(base_url, model)` pair supports.
///
/// The flags are intentionally conservative heuristics, not hard-coded model lists:
/// they are inferred from the model id + base URL, so a new model behind an existing
/// vendor family inherits sane behaviour without a code change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub kind: TransportKind,
    /// The endpoint honours Anthropic-style `thinking.budget_tokens`.
    ///
    /// `opencode.ai` / DeepSeek explicitly ignore it (measured in Stage 1), so sending
    /// a budget there buys nothing — the runaway cap below is what protects the turn.
    pub supports_budget_tokens: bool,
    /// The endpoint honours `reasoning_effort` (OpenAI-style knobs).
    pub supports_reasoning_effort: bool,
    /// Server-side prompt cache is available (Anthropic `cache_control`, automatic
    /// DeepSeek/OpenAI caches, …).
    pub supports_server_cache: bool,
    /// The model can consume image blocks natively.
    pub supports_native_vision: bool,
    /// Hard ceiling for **one** model step's output tokens.
    ///
    /// This is the fix for the Stage-1 `stage1-ood-01` runaway (20,347 output tokens /
    /// 175 s on a single step): endpoints that ignore `budget_tokens` will happily keep
    /// generating, so the client has to bound the pool. The values stay generous enough
    /// for full-file writes and multi-hunk patches.
    pub max_output_tokens_cap: u32,
}

impl ModelCapabilities {
    /// Infer capabilities from the request target + requested thinking effort.
    ///
    /// `thinking_effort` is one of `off` / `low` / `medium` / `high` (unknown values are
    /// treated as `off`). The effort only affects [`Self::max_output_tokens_cap`] and
    /// the derived [`RequestTuning`]; the capability flags are effort-independent.
    pub fn infer(model: &str, base_url: &str, thinking_effort: &str) -> Self {
        let model = model.trim().to_ascii_lowercase();
        let url = base_url.trim().to_ascii_lowercase();
        let kind = TransportKind::from_url(base_url);
        let local = kind == TransportKind::LocalFfi;

        let deepseek = model.contains("deepseek") || url.contains("deepseek");
        let opencode = url.contains("opencode") || model.contains("opencode");
        let anthropic_native = model.contains("claude") && !deepseek;

        let supports_budget_tokens = !local && anthropic_native;
        let supports_reasoning_effort = !local
            && (opencode
                || model.contains("gpt")
                || model.contains("o1")
                || model.contains("o3")
                || model.contains("o4"));
        let supports_server_cache = !local;
        let supports_native_vision = !local
            && (anthropic_native
                || model.contains("gpt-4o")
                || model.contains("gemini")
                || model.contains("vision")
                || model.contains("vl"));

        Self {
            kind,
            supports_budget_tokens,
            supports_reasoning_effort,
            supports_server_cache,
            supports_native_vision,
            max_output_tokens_cap: output_cap_for_effort(thinking_effort),
        }
    }
}

/// Normalise an effort label (trim + case-insensitive) without allocating.
fn normalize_effort(thinking_effort: &str) -> &'static str {
    let effort = thinking_effort.trim();
    if effort.eq_ignore_ascii_case("low") {
        "low"
    } else if effort.eq_ignore_ascii_case("medium") {
        "medium"
    } else if effort.eq_ignore_ascii_case("high") {
        "high"
    } else {
        "off"
    }
}

/// Runaway single-step output ceiling per effort.
///
/// `off` => 8192, `low` => 12288, `medium` => 16384, `high` => 24576. These caps keep
/// the Stage-1 20,347-token stall impossible while giving DeepSeek/OpenCode endpoints
/// enough headroom to finish a full `Write` call without truncating its JSON argument
/// (CMD-087, `stage2-ood-01`).
pub fn output_cap_for_effort(thinking_effort: &str) -> u32 {
    match normalize_effort(thinking_effort) {
        "low" => 12_288,
        "medium" => 16_384,
        "high" => 24_576,
        _ => 8_192,
    }
}

/// Request tuning derived from [`ModelCapabilities`] + the requested effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestTuning {
    /// Value for the request body's `max_tokens`.
    pub max_tokens: u32,
    /// Value for `thinking.budget_tokens`, or `None` when thinking is off or the
    /// endpoint does not honour the field.
    pub thinking_budget: Option<u32>,
}

impl RequestTuning {
    /// Compute tuning cleanly. `max_tokens` is always the capability cap; a budget is
    /// only attached when the endpoint supports it **and** it stays strictly below the
    /// cap (Anthropic rejects `budget_tokens >= max_tokens`).
    pub fn from_capabilities(caps: &ModelCapabilities, thinking_effort: &str) -> Self {
        let budget = match normalize_effort(thinking_effort) {
            "low" => Some(1_536),
            "medium" => Some(4_096),
            "high" => Some(8_192),
            _ => None,
        };
        let thinking_budget = if caps.supports_budget_tokens {
            budget.filter(|b| *b < caps.max_output_tokens_cap)
        } else {
            None
        };
        Self {
            max_tokens: caps.max_output_tokens_cap,
            thinking_budget,
        }
    }
}

/// One model behind a failover chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailoverCandidate {
    pub id: String,
    pub base_url: String,
    pub model: String,
    pub token: String,
}

impl FailoverCandidate {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        token: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            model: model.into(),
            token: token.into(),
        }
    }
}

/// Ordered fallback list (`ai.json` `savedModels` order is preserved).
#[derive(Debug, Clone, Default)]
pub struct FailoverChain {
    candidates: Vec<FailoverCandidate>,
    failed: HashSet<String>,
}

impl FailoverChain {
    pub fn new(candidates: Vec<FailoverCandidate>) -> Self {
        Self {
            candidates,
            failed: HashSet::new(),
        }
    }

    /// First candidate that has not been marked failed, in declared order.
    pub fn next_healthy(&self) -> Option<&FailoverCandidate> {
        self.candidates
            .iter()
            .find(|c| !self.failed.contains(&c.id))
    }

    /// Mark a candidate unhealthy. Unknown ids are recorded too: a later `new` with the
    /// same id then starts failed, which is the safe direction for retry storms.
    pub fn mark_failed(&mut self, id: &str) {
        self.failed.insert(id.to_string());
    }

    /// Clear every failure mark (typically at the start of a new user turn).
    pub fn reset(&mut self) {
        self.failed.clear();
    }

    /// `true` when every candidate is failed (or the chain is empty).
    pub fn is_exhausted(&self) -> bool {
        self.next_healthy().is_none()
    }

    pub fn len(&self) -> usize {
        self.candidates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn candidates(&self) -> &[FailoverCandidate] {
        &self.candidates
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn ds_model() -> &'static str {
        "deepseek-chat"
    }

    fn ds_url() -> &'static str {
        "https://opencode.ai/inference/go"
    }

    #[test]
    fn infer_detects_opencode_deepseek_caps() {
        let caps = ModelCapabilities::infer(ds_model(), ds_url(), "medium");
        assert_eq!(caps.kind, TransportKind::HttpSse);
        assert!(!caps.supports_budget_tokens, "opencode/go 忽略 budget_tokens");
        assert!(caps.supports_reasoning_effort, "opencode 网关接受 reasoning_effort");
        assert!(caps.supports_server_cache);
        assert_eq!(caps.max_output_tokens_cap, 16_384);
    }

    #[test]
    fn infer_caps_each_effort() {
        for (effort, want) in [
            ("off", 8_192u32),
            ("low", 12_288),
            ("medium", 16_384),
            ("high", 24_576),
            ("", 8_192),
            ("unknown", 8_192),
        ] {
            let caps = ModelCapabilities::infer(ds_model(), ds_url(), effort);
            assert_eq!(caps.max_output_tokens_cap, want, "effort={effort:?}");
        }
    }

    #[test]
    fn infer_marks_native_anthropic_and_local() {
        let claude = ModelCapabilities::infer(
            "claude-sonnet-4-5",
            "https://api.anthropic.com/v1/messages",
            "high",
        );
        assert!(claude.supports_budget_tokens);
        assert!(claude.supports_native_vision);
        assert_eq!(claude.max_output_tokens_cap, 24_576);

        let local = ModelCapabilities::infer("local-7b", "ffi:lunac-local", "medium");
        assert_eq!(local.kind, TransportKind::LocalFfi);
        assert!(!local.supports_budget_tokens);
        assert!(!local.supports_server_cache);
        assert!(!local.supports_native_vision);

        let ws = TransportKind::from_url("wss://example.test/realtime");
        assert_eq!(ws, TransportKind::WebSocketRealtime);
    }

    #[test]
    fn tuning_caps_medium_output_cleanly() {
        let caps = ModelCapabilities::infer(ds_model(), ds_url(), "medium");
        let tuning = RequestTuning::from_capabilities(&caps, "medium");
        assert!(tuning.max_tokens < 24_576, "medium 不得再放任无界的单步输出");
        assert_eq!(tuning.max_tokens, 16_384);
        assert_eq!(tuning.thinking_budget, None, "不支持的端点不发 budget");

        let high_caps = ModelCapabilities::infer(ds_model(), ds_url(), "high");
        let high = RequestTuning::from_capabilities(&high_caps, "high");
        assert_eq!(high.max_tokens, 24_576);

        let off_caps = ModelCapabilities::infer(ds_model(), ds_url(), "off");
        let off = RequestTuning::from_capabilities(&off_caps, "off");
        assert_eq!(off.max_tokens, 8_192);
        assert_eq!(off.thinking_budget, None);
    }

    #[test]
    fn tuning_attaches_budget_only_when_supported_and_below_cap() {
        let caps = ModelCapabilities::infer("claude-opus-4", "https://api.anthropic.com", "high");
        let tuning = RequestTuning::from_capabilities(&caps, "high");
        assert_eq!(tuning.thinking_budget, Some(8_192));
        assert!(tuning.thinking_budget.unwrap() < tuning.max_tokens);

        let medium = RequestTuning::from_capabilities(&caps, "medium");
        assert_eq!(medium.thinking_budget, Some(4_096));

        let low = RequestTuning::from_capabilities(&caps, "low");
        assert_eq!(low.thinking_budget, Some(1_536));
    }

    #[test]
    fn failover_selects_marks_and_resets() {
        let mut chain = FailoverChain::new(vec![
            FailoverCandidate::new("a", "https://a.test", "m-a", "t-a"),
            FailoverCandidate::new("b", "https://b.test", "m-b", "t-b"),
            FailoverCandidate::new("c", "https://c.test", "m-c", "t-c"),
        ]);

        assert_eq!(chain.next_healthy().map(|c| c.id.as_str()), Some("a"));
        chain.mark_failed("a");
        assert_eq!(chain.next_healthy().map(|c| c.id.as_str()), Some("b"));
        chain.mark_failed("b");
        assert_eq!(chain.next_healthy().map(|c| c.id.as_str()), Some("c"));
        assert!(!chain.is_exhausted());

        chain.mark_failed("c");
        assert!(chain.next_healthy().is_none());
        assert!(chain.is_exhausted());

        chain.reset();
        assert_eq!(chain.next_healthy().map(|c| c.id.as_str()), Some("a"));
        assert!(!chain.is_exhausted());
        assert_eq!(chain.len(), 3);
    }

    #[test]
    fn empty_failover_chain_is_exhausted() {
        let chain = FailoverChain::default();
        assert!(chain.is_empty());
        assert!(chain.is_exhausted());
    }
}
