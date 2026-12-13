//! M10 provider failover router: circuit breaker, ordered failover and tiered routing.
//!
//! This module is deliberately transport agnostic. The agent loop passes a closure
//! that performs one model request; the router owns the policy:
//!
//! * one sliding-window circuit breaker per provider endpoint
//!   (`Closed -> Open -> HalfOpen -> Closed`);
//! * retryable faults (`429/502/503/504` and network resets) are retried and may trip
//!   the breaker, non-retryable faults (`400/401/403`) abort immediately;
//! * an ordered failover chain (primary -> fallback_1 -> fallback_2) is only used when
//!   it is explicitly configured. A user-locked model or a missing chain is a hard
//!   "never switch" guard;
//! * declarative tiered routing (`Fast | Balanced | Deep`) plus a session/subagent
//!   budget (`max_cost_cny` / `max_tokens`) with an 80% warning and a graceful 100%
//!   pause;
//! * metrics for `provider_selected`, `provider_failover_count`,
//!   `circuit_breaker_trips`, `route_tier` and `cost_cny_by_tier`.
//!
//! The router never performs I/O itself. `execute` receives the current time and the
//! transport closure so tests can inject 503/429 faults and advance a fake clock
//! deterministically.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Three declarative routing slots from the M10 roadmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteTier {
    /// Context summaries, title generation, read-only lightweight research.
    Fast,
    /// Regular coding and tool-calling turns.
    Balanced,
    /// Architecture planning, hard debugging, cross-file refactors.
    Deep,
}

impl RouteTier {
    pub fn as_str(self) -> &'static str {
        match self {
            RouteTier::Fast => "fast",
            RouteTier::Balanced => "balanced",
            RouteTier::Deep => "deep",
        }
    }
}

/// Circuit breaker state for one provider endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CircuitState {
    #[default]
    Closed,
    Open,
    HalfOpen,
}

impl CircuitState {
    pub fn as_str(self) -> &'static str {
        match self {
            CircuitState::Closed => "closed",
            CircuitState::Open => "open",
            CircuitState::HalfOpen => "half_open",
        }
    }
}

/// One concrete provider endpoint (a base URL + model pair, already authenticated).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderEndpoint {
    /// Stable id used by failover chains (`primary`, `fallback_1`, ...).
    pub id: String,
    /// Model name reported to the UI / trace.
    pub model: String,
    /// Default routing slot for this endpoint when no explicit chain is configured.
    #[serde(default = "default_tier")]
    pub tier: RouteTier,
    /// CNY per 1K input tokens.
    #[serde(default = "default_price")]
    pub input_cost_cny_per_1k: f64,
    /// CNY per 1K output tokens.
    #[serde(default = "default_price")]
    pub output_cost_cny_per_1k: f64,
}

fn default_tier() -> RouteTier {
    RouteTier::Balanced
}

fn default_price() -> f64 {
    0.0
}

impl ProviderEndpoint {
    pub fn new(id: impl Into<String>, model: impl Into<String>, tier: RouteTier) -> Self {
        Self {
            id: id.into(),
            model: model.into(),
            tier,
            input_cost_cny_per_1k: 0.0,
            output_cost_cny_per_1k: 0.0,
        }
    }

    pub fn with_price(mut self, input_cost_cny_per_1k: f64, output_cost_cny_per_1k: f64) -> Self {
        self.input_cost_cny_per_1k = input_cost_cny_per_1k;
        self.output_cost_cny_per_1k = output_cost_cny_per_1k;
        self
    }

    pub fn cost_cny(&self, input_tokens: u64, output_tokens: u64) -> f64 {
        (input_tokens as f64 / 1_000.0) * self.input_cost_cny_per_1k
            + (output_tokens as f64 / 1_000.0) * self.output_cost_cny_per_1k
    }
}

/// Declarative ordered failover chain. The three slots match the roadmap wording.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverChain {
    pub primary: String,
    #[serde(default)]
    pub fallback_1: Option<String>,
    #[serde(default)]
    pub fallback_2: Option<String>,
}

impl FailoverChain {
    pub fn new(primary: impl Into<String>) -> Self {
        Self {
            primary: primary.into(),
            fallback_1: None,
            fallback_2: None,
        }
    }

    pub fn with_fallback_1(mut self, id: impl Into<String>) -> Self {
        self.fallback_1 = Some(id.into());
        self
    }

    pub fn with_fallback_2(mut self, id: impl Into<String>) -> Self {
        self.fallback_2 = Some(id.into());
        self
    }

    /// Ordered ids, skipping empty slots.
    pub fn names(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(3);
        if !self.primary.is_empty() {
            out.push(self.primary.as_str());
        }
        if let Some(id) = self.fallback_1.as_deref() {
            if !id.is_empty() {
                out.push(id);
            }
        }
        if let Some(id) = self.fallback_2.as_deref() {
            if !id.is_empty() {
                out.push(id);
            }
        }
        out
    }

    /// `true` when there is nowhere to fail over to.
    pub fn is_single(&self) -> bool {
        self.names().len() <= 1
    }
}

/// Budget caps for one router (session or subagent scope).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetCaps {
    #[serde(default)]
    pub max_cost_cny: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// Warning ratio, fixed at 80% by the roadmap but configurable for tests.
    #[serde(default = "default_warn_ratio")]
    pub warn_ratio: f64,
}

fn default_warn_ratio() -> f64 {
    0.8
}

impl Default for BudgetCaps {
    fn default() -> Self {
        Self {
            max_cost_cny: None,
            max_tokens: None,
            warn_ratio: default_warn_ratio(),
        }
    }
}

/// Declarative router policy. `chains` is the single source of truth for tiered
/// routing; an empty map plus no `default_chain` means "single endpoint only", which
/// satisfies the strict "never switch without a configured chain" guard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterConfig {
    #[serde(default = "default_failure_threshold")]
    pub failure_threshold: u32,
    #[serde(default = "default_window_ms")]
    pub failure_window_ms: u64,
    #[serde(default = "default_cooldown_ms")]
    pub open_cooldown_ms: u64,
    /// Retries **after** the first attempt on one endpoint.
    #[serde(default = "default_max_retries")]
    pub max_retries_per_endpoint: u32,
    /// User explicitly locked one model. This is an absolute no-failover guard.
    #[serde(default)]
    pub locked_model: Option<String>,
    /// Per-tier ordered chains.
    #[serde(default)]
    pub chains: BTreeMap<RouteTier, FailoverChain>,
    /// Chain used for tiers without a dedicated entry.
    #[serde(default)]
    pub default_chain: Option<FailoverChain>,
    #[serde(default)]
    pub budget: BudgetCaps,
}

fn default_failure_threshold() -> u32 {
    3
}

fn default_window_ms() -> u64 {
    60_000
}

fn default_cooldown_ms() -> u64 {
    30_000
}

fn default_max_retries() -> u32 {
    1
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            failure_threshold: default_failure_threshold(),
            failure_window_ms: default_window_ms(),
            open_cooldown_ms: default_cooldown_ms(),
            max_retries_per_endpoint: default_max_retries(),
            locked_model: None,
            chains: BTreeMap::new(),
            default_chain: None,
            budget: BudgetCaps::default(),
        }
    }
}

/// Configuration error: duplicate ids or a chain pointing at an unknown endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterConfigError {
    NoProviders,
    DuplicateProvider(String),
    UnknownProvider(String),
    UnknownLockedModel(String),
}

impl std::fmt::Display for RouterConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouterConfigError::NoProviders => write!(f, "router needs at least one provider"),
            RouterConfigError::DuplicateProvider(id) => {
                write!(f, "duplicate provider id: {id}")
            }
            RouterConfigError::UnknownProvider(id) => {
                write!(f, "failover chain references unknown provider: {id}")
            }
            RouterConfigError::UnknownLockedModel(model) => {
                write!(
                    f,
                    "locked model is not one of the configured endpoints: {model}"
                )
            }
        }
    }
}

impl std::error::Error for RouterConfigError {}

/// Result of an HTTP / transport failure, split into retryable and non-retryable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderError {
    /// HTTP status when it exists; `None` for a network reset / timeout.
    pub status: Option<u16>,
    /// `true` for 429/502/503/504 and network resets.
    pub retryable: bool,
    pub message: String,
}

impl ProviderError {
    pub fn new(status: Option<u16>, retryable: bool, message: impl Into<String>) -> Self {
        Self {
            status,
            retryable,
            message: message.into(),
        }
    }

    /// Classify an HTTP status. 429/5xx are retryable; 400/401/403 and other
    /// 4xx client errors are parameters/auth problems and must not fail over.
    pub fn from_status(status: u16) -> Self {
        let retryable = matches!(status, 429 | 502 | 503 | 504) || (500..=599).contains(&status);
        Self::new(
            Some(status),
            retryable,
            format!("provider returned HTTP {status}"),
        )
    }

    /// TCP reset / TLS reset / connection closed before a complete response.
    pub fn network_reset(detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self::new(
            None,
            true,
            if detail.is_empty() {
                "network reset".to_string()
            } else {
                format!("network reset: {detail}")
            },
        )
    }

    /// Synthetic error used when every candidate is circuit-open.
    pub fn circuit_open() -> Self {
        Self::new(None, true, "all provider circuits are open")
    }
}

/// What one successful model call consumed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderResponse {
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl ProviderResponse {
    pub fn new(model: impl Into<String>, input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            model: model.into(),
            input_tokens,
            output_tokens,
        }
    }
}

/// Pre-flight token estimate for the next model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BudgetEstimate {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl BudgetEstimate {
    pub fn new(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            input_tokens,
            output_tokens,
        }
    }

    pub fn total_tokens(self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Budget state attached to every outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetReport {
    pub spent_cny: f64,
    pub used_tokens: u64,
    pub projected_cost_cny: Option<f64>,
    pub projected_tokens: u64,
    /// Usage ratio against the tightest configured cap (0.0 when no cap).
    pub projected_ratio: f64,
    /// 80% threshold crossed on this call.
    pub warning: bool,
    /// 100% threshold reached; the call was paused before the provider was touched.
    pub paused: bool,
    pub pause_reason: Option<String>,
}

impl Default for BudgetReport {
    fn default() -> Self {
        Self {
            spent_cny: 0.0,
            used_tokens: 0,
            projected_cost_cny: None,
            projected_tokens: 0,
            projected_ratio: 0.0,
            warning: false,
            paused: false,
            pause_reason: None,
        }
    }
}

/// One attempt in the failover trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub provider: String,
    pub attempt: u32,
    /// `success` / `retryable_error` / `non_retryable_error` / `circuit_open`.
    pub outcome: String,
    pub status: Option<u16>,
    pub message: Option<String>,
}

impl AttemptRecord {
    fn new(
        provider: impl Into<String>,
        attempt: u32,
        outcome: impl Into<String>,
        error: Option<&ProviderError>,
    ) -> Self {
        Self {
            provider: provider.into(),
            attempt,
            outcome: outcome.into(),
            status: error.and_then(|e| e.status),
            message: error.map(|e| e.message.clone()),
        }
    }
}

/// Final result of one routed call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterOutcome {
    pub ok: bool,
    pub provider_selected: Option<String>,
    pub model: Option<String>,
    pub route_tier: RouteTier,
    pub failover_count: u64,
    pub attempts: Vec<AttemptRecord>,
    pub budget: BudgetReport,
    pub paused: bool,
    pub pause_reason: Option<String>,
    pub error: Option<ProviderError>,
    pub response: Option<ProviderResponse>,
}

/// Observable M10 metrics. Serialized directly into `harness-trace.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouterMetrics {
    /// Number of successful selections per provider id.
    pub provider_selected: BTreeMap<String, u64>,
    /// Number of switches to a fallback endpoint.
    pub provider_failover_count: u64,
    /// Number of Closed -> Open transitions (including HalfOpen probe failures).
    pub circuit_breaker_trips: u64,
    /// Number of routed calls per tier.
    pub route_tier: BTreeMap<String, u64>,
    /// Accumulated CNY cost per tier.
    pub cost_cny_by_tier: BTreeMap<String, f64>,
    /// Number of calls that crossed the 80% warning threshold.
    pub budget_warning_count: u64,
    /// Number of calls paused at the 100% budget cap.
    pub budget_pause_count: u64,
    /// Last provider that successfully served a call.
    pub last_provider_selected: Option<String>,
}

impl RouterMetrics {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Sliding-window breaker. The window only ages out *failures*; once open the
/// breaker stays open for the full cooldown before a HalfOpen probe is allowed.
#[derive(Debug, Clone)]
struct CircuitBreaker {
    state: CircuitState,
    failures: VecDeque<u64>,
    opened_at: Option<u64>,
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self {
            state: CircuitState::Closed,
            failures: VecDeque::new(),
            opened_at: None,
        }
    }
}

impl CircuitBreaker {
    fn allow_attempt(&mut self, now_ms: u64, cooldown_ms: u64) -> bool {
        match self.state {
            CircuitState::Closed => true,
            CircuitState::Open => {
                let elapsed = now_ms.saturating_sub(self.opened_at.unwrap_or(now_ms));
                if elapsed >= cooldown_ms {
                    self.state = CircuitState::HalfOpen;
                    true
                } else {
                    false
                }
            }
            // One probe at a time; a concurrent caller skips this provider.
            CircuitState::HalfOpen => false,
        }
    }

    fn record_success(&mut self) {
        self.state = CircuitState::Closed;
        self.failures.clear();
        self.opened_at = None;
    }

    /// Non-retryable 4xx means the endpoint is reachable but the request is wrong.
    /// Keep the circuit closed; only clear a HalfOpen probe reservation.
    fn record_neutral(&mut self) {
        if self.state == CircuitState::HalfOpen {
            self.state = CircuitState::Closed;
            self.failures.clear();
            self.opened_at = None;
        }
    }

    /// Returns `true` when this failure transitioned the breaker to Open.
    fn record_failure(&mut self, now_ms: u64, window_ms: u64, threshold: u32) -> bool {
        if self.state == CircuitState::HalfOpen {
            self.state = CircuitState::Open;
            self.opened_at = Some(now_ms);
            self.failures.clear();
            return true;
        }
        while let Some(front) = self.failures.front().copied() {
            if now_ms.saturating_sub(front) > window_ms {
                self.failures.pop_front();
            } else {
                break;
            }
        }
        self.failures.push_back(now_ms);
        if self.failures.len() >= threshold.max(1) as usize && self.state != CircuitState::Open {
            self.state = CircuitState::Open;
            self.opened_at = Some(now_ms);
            true
        } else {
            false
        }
    }

    fn state_at(&self, now_ms: u64, cooldown_ms: u64) -> CircuitState {
        if self.state == CircuitState::Open {
            let elapsed = now_ms.saturating_sub(self.opened_at.unwrap_or(now_ms));
            if elapsed >= cooldown_ms {
                return CircuitState::HalfOpen;
            }
        }
        self.state
    }
}

/// Provider failover + tiered routing engine.
pub struct ProviderRouter {
    endpoints: BTreeMap<String, ProviderEndpoint>,
    config: RouterConfig,
    breakers: HashMap<String, CircuitBreaker>,
    metrics: RouterMetrics,
    spent_cny: f64,
    used_tokens: u64,
    warned: bool,
}

impl ProviderRouter {
    pub fn new(
        endpoints: Vec<ProviderEndpoint>,
        config: RouterConfig,
    ) -> Result<Self, RouterConfigError> {
        if endpoints.is_empty() {
            return Err(RouterConfigError::NoProviders);
        }
        let mut map = BTreeMap::new();
        for endpoint in endpoints {
            let id = endpoint.id.clone();
            if map.insert(id.clone(), endpoint).is_some() {
                return Err(RouterConfigError::DuplicateProvider(id));
            }
        }
        for chain in config.chains.values().chain(config.default_chain.iter()) {
            for id in chain.names() {
                if !map.contains_key(id) {
                    return Err(RouterConfigError::UnknownProvider(id.to_string()));
                }
            }
        }
        if let Some(locked) = config.locked_model.as_deref() {
            if !map
                .values()
                .any(|endpoint| endpoint.id == locked || endpoint.model == locked)
            {
                return Err(RouterConfigError::UnknownLockedModel(locked.to_string()));
            }
        }
        let breakers = map
            .keys()
            .cloned()
            .map(|id| (id, CircuitBreaker::default()))
            .collect();
        Ok(Self {
            endpoints: map,
            config,
            breakers,
            metrics: RouterMetrics::default(),
            spent_cny: 0.0,
            used_tokens: 0,
            warned: false,
        })
    }

    /// Parse a declarative JSON config:
    /// `{ "providers": [...], "router": { ... } }`.
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct FileConfig {
            providers: Vec<ProviderEndpoint>,
            #[serde(default)]
            router: RouterConfig,
        }
        let parsed: FileConfig = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        Self::new(parsed.providers, parsed.router).map_err(|e| e.to_string())
    }

    pub fn metrics(&self) -> &RouterMetrics {
        &self.metrics
    }

    pub fn metrics_json(&self) -> Value {
        self.metrics.to_json()
    }

    pub fn total_cost_cny(&self) -> f64 {
        self.spent_cny
    }

    pub fn used_tokens(&self) -> u64 {
        self.used_tokens
    }

    pub fn circuit_state(&self, provider_id: &str, now_ms: u64) -> Option<CircuitState> {
        self.breakers
            .get(provider_id)
            .map(|breaker| breaker.state_at(now_ms, self.config.open_cooldown_ms))
    }

    /// Ordered candidates for one tier.
    ///
    /// Hard guards:
    /// * a locked model yields exactly one candidate (never fail over);
    /// * no configured chain yields exactly one candidate (never fail over);
    /// * a single-slot chain also yields one candidate.
    pub fn candidates(&self, tier: RouteTier) -> Vec<String> {
        if let Some(locked) = self.config.locked_model.as_deref() {
            return self
                .endpoints
                .values()
                .filter(|endpoint| endpoint.id == locked || endpoint.model == locked)
                .map(|endpoint| endpoint.id.clone())
                .take(1)
                .collect();
        }
        let chain = self
            .config
            .chains
            .get(&tier)
            .or(self.config.default_chain.as_ref());
        if let Some(chain) = chain {
            return chain
                .names()
                .into_iter()
                .filter(|id| self.endpoints.contains_key(*id))
                .map(str::to_string)
                .collect();
        }
        // No chain: pick exactly one default endpoint for this tier. Never invent
        // a fallback that the user did not declare.
        let mut matching: Vec<&ProviderEndpoint> = self
            .endpoints
            .values()
            .filter(|endpoint| endpoint.tier == tier)
            .collect();
        if matching.is_empty() {
            matching = self.endpoints.values().collect();
        }
        matching.sort_by(|a, b| {
            a.input_cost_cny_per_1k
                .partial_cmp(&b.input_cost_cny_per_1k)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        matching
            .first()
            .map(|endpoint| vec![endpoint.id.clone()])
            .unwrap_or_default()
    }

    /// Execute one model call under the router policy.
    ///
    /// `now_ms` is an explicit fake-clock input; `call` performs exactly one network
    /// attempt. The closure may be invoked multiple times for retries and failover.
    pub fn execute<F>(
        &mut self,
        tier: RouteTier,
        now_ms: u64,
        estimate: BudgetEstimate,
        mut call: F,
    ) -> RouterOutcome
    where
        F: FnMut(&ProviderEndpoint) -> Result<ProviderResponse, ProviderError>,
    {
        self.metrics
            .route_tier
            .entry(tier.as_str().to_string())
            .and_modify(|count| *count += 1)
            .or_insert(1);

        let candidates = self.candidates(tier);
        if candidates.is_empty() {
            return RouterOutcome {
                ok: false,
                provider_selected: None,
                model: None,
                route_tier: tier,
                failover_count: 0,
                attempts: Vec::new(),
                budget: self.budget_snapshot(estimate, &candidates),
                paused: false,
                pause_reason: None,
                error: Some(ProviderError::new(
                    None,
                    false,
                    "no provider configured for this route tier",
                )),
                response: None,
            };
        }

        let mut budget = self.preflight_budget(estimate, &candidates);
        if budget.paused {
            let pause_reason = budget.pause_reason.clone();
            return RouterOutcome {
                ok: false,
                provider_selected: None,
                model: None,
                route_tier: tier,
                failover_count: 0,
                attempts: Vec::new(),
                budget,
                paused: true,
                pause_reason,
                error: None,
                response: None,
            };
        }

        let mut attempts = Vec::new();
        let mut failovers = 0u64;
        let mut last_error: Option<ProviderError> = None;

        for (index, provider_id) in candidates.iter().enumerate() {
            if index > 0 {
                failovers += 1;
                self.metrics.provider_failover_count += 1;
            }
            let breaker = self.breakers.entry(provider_id.clone()).or_default();
            if !breaker.allow_attempt(now_ms, self.config.open_cooldown_ms) {
                let error = ProviderError::circuit_open();
                attempts.push(AttemptRecord::new(
                    provider_id.clone(),
                    index as u32 + 1,
                    "circuit_open",
                    Some(&error),
                ));
                last_error = Some(error);
                continue;
            }

            let Some(endpoint) = self.endpoints.get(provider_id).cloned() else {
                continue;
            };
            let mut attempt_no = 0u32;
            loop {
                attempt_no += 1;
                match call(&endpoint) {
                    Ok(response) => {
                        breaker.record_success();
                        let cost = endpoint.cost_cny(response.input_tokens, response.output_tokens);
                        self.spent_cny += cost;
                        self.used_tokens = self
                            .used_tokens
                            .saturating_add(response.input_tokens)
                            .saturating_add(response.output_tokens);
                        self.metrics
                            .provider_selected
                            .entry(endpoint.id.clone())
                            .and_modify(|count| *count += 1)
                            .or_insert(1);
                        self.metrics
                            .cost_cny_by_tier
                            .entry(tier.as_str().to_string())
                            .and_modify(|total| *total += cost)
                            .or_insert(cost);
                        self.metrics.last_provider_selected = Some(endpoint.id.clone());
                        attempts.push(AttemptRecord::new(
                            endpoint.id.clone(),
                            attempt_no,
                            "success",
                            None,
                        ));
                        budget = self.finish_budget_warning(budget);
                        return RouterOutcome {
                            ok: true,
                            provider_selected: Some(endpoint.id.clone()),
                            model: Some(response.model.clone()),
                            route_tier: tier,
                            failover_count: failovers,
                            attempts,
                            budget,
                            paused: false,
                            pause_reason: None,
                            error: None,
                            response: Some(response),
                        };
                    }
                    Err(error) if error.retryable => {
                        let tripped = breaker.record_failure(
                            now_ms,
                            self.config.failure_window_ms,
                            self.config.failure_threshold,
                        );
                        if tripped {
                            self.metrics.circuit_breaker_trips += 1;
                        }
                        attempts.push(AttemptRecord::new(
                            endpoint.id.clone(),
                            attempt_no,
                            "retryable_error",
                            Some(&error),
                        ));
                        last_error = Some(error);
                        // Switch as soon as the circuit opens, or when retries are
                        // exhausted even if the breaker has not tripped yet.
                        if tripped || attempt_no > self.config.max_retries_per_endpoint {
                            break;
                        }
                    }
                    Err(error) => {
                        // 400/401/403: parameters or credentials are wrong. Retrying
                        // or switching providers would not fix the request.
                        breaker.record_neutral();
                        attempts.push(AttemptRecord::new(
                            endpoint.id.clone(),
                            attempt_no,
                            "non_retryable_error",
                            Some(&error),
                        ));
                        return RouterOutcome {
                            ok: false,
                            provider_selected: None,
                            model: None,
                            route_tier: tier,
                            failover_count: failovers,
                            attempts,
                            budget,
                            paused: false,
                            pause_reason: None,
                            error: Some(error),
                            response: None,
                        };
                    }
                }
            }
        }

        RouterOutcome {
            ok: false,
            provider_selected: None,
            model: None,
            route_tier: tier,
            failover_count: failovers,
            attempts,
            budget,
            paused: false,
            pause_reason: None,
            error: last_error.or_else(|| Some(ProviderError::circuit_open())),
            response: None,
        }
    }

    fn budget_snapshot(&self, estimate: BudgetEstimate, candidates: &[String]) -> BudgetReport {
        let mut report = BudgetReport {
            spent_cny: self.spent_cny,
            used_tokens: self.used_tokens,
            projected_tokens: self.used_tokens.saturating_add(estimate.total_tokens()),
            ..BudgetReport::default()
        };
        let estimated_cost = candidates
            .iter()
            .filter_map(|id| self.endpoints.get(id))
            .map(|endpoint| endpoint.cost_cny(estimate.input_tokens, estimate.output_tokens))
            .fold(0.0_f64, f64::max);
        report.projected_cost_cny = Some(self.spent_cny + estimated_cost);
        report
    }

    fn preflight_budget(
        &mut self,
        estimate: BudgetEstimate,
        candidates: &[String],
    ) -> BudgetReport {
        let mut report = self.budget_snapshot(estimate, candidates);
        let mut ratio = 0.0_f64;
        let mut pause_reason = None;

        if let Some(max_cost) = self.config.budget.max_cost_cny {
            let projected = report.projected_cost_cny.unwrap_or(self.spent_cny);
            ratio = ratio.max(if max_cost > 0.0 {
                projected / max_cost
            } else {
                f64::INFINITY
            });
            if projected >= max_cost {
                pause_reason = Some(format!(
                    "cost budget reached: projected {:.4} CNY >= cap {:.4} CNY",
                    projected, max_cost
                ));
            }
        }
        if let Some(max_tokens) = self.config.budget.max_tokens {
            ratio = ratio.max(if max_tokens > 0 {
                report.projected_tokens as f64 / max_tokens as f64
            } else {
                f64::INFINITY
            });
            if report.projected_tokens >= max_tokens {
                pause_reason = Some(format!(
                    "token budget reached: projected {} >= cap {}",
                    report.projected_tokens, max_tokens
                ));
            }
        }

        report.projected_ratio = ratio;
        if ratio >= self.config.budget.warn_ratio && ratio < 1.0 {
            report.warning = true;
            if !self.warned {
                self.warned = true;
                self.metrics.budget_warning_count += 1;
            }
        }
        if let Some(reason) = pause_reason {
            report.paused = true;
            report.pause_reason = Some(reason);
            self.metrics.budget_pause_count += 1;
        }
        report
    }

    fn finish_budget_warning(&mut self, mut report: BudgetReport) -> BudgetReport {
        report.spent_cny = self.spent_cny;
        report.used_tokens = self.used_tokens;
        let mut ratio = 0.0_f64;
        if let Some(max_cost) = self.config.budget.max_cost_cny {
            if max_cost > 0.0 {
                ratio = ratio.max(self.spent_cny / max_cost);
            }
        }
        if let Some(max_tokens) = self.config.budget.max_tokens {
            if max_tokens > 0 {
                ratio = ratio.max(self.used_tokens as f64 / max_tokens as f64);
            }
        }
        if ratio >= self.config.budget.warn_ratio && ratio < 1.0 {
            report.warning = true;
            if !self.warned {
                self.warned = true;
                self.metrics.budget_warning_count += 1;
            }
        }
        report.projected_ratio = report.projected_ratio.max(ratio);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(id: &str, tier: RouteTier, price: f64) -> ProviderEndpoint {
        ProviderEndpoint::new(id, format!("model-{id}"), tier).with_price(price, price)
    }

    fn chain(primary: &str, fallbacks: &[&str]) -> FailoverChain {
        let mut chain = FailoverChain::new(primary);
        if let Some(first) = fallbacks.first() {
            chain = chain.with_fallback_1(*first);
        }
        if let Some(second) = fallbacks.get(1) {
            chain = chain.with_fallback_2(*second);
        }
        chain
    }

    fn ok_response(endpoint: &ProviderEndpoint) -> Result<ProviderResponse, ProviderError> {
        Ok(ProviderResponse::new(endpoint.model.clone(), 1_000, 200))
    }

    #[test]
    fn retryable_503_and_429_failover_100_percent_then_half_open_recovers() {
        for status in [503u16, 429u16] {
            let config = RouterConfig {
                failure_threshold: 2,
                max_retries_per_endpoint: 1,
                open_cooldown_ms: 1_000,
                chains: BTreeMap::from([(RouteTier::Balanced, chain("primary", &["fallback"]))]),
                ..RouterConfig::default()
            };
            let mut router = ProviderRouter::new(
                vec![
                    endpoint("primary", RouteTier::Balanced, 0.0),
                    endpoint("fallback", RouteTier::Balanced, 0.0),
                ],
                config,
            )
            .expect("router");

            // Fault injection: the primary always returns the retryable status,
            // the fallback always succeeds. Every one of 20 calls must complete.
            let mut selected = 0usize;
            for now in 0..20u64 {
                let outcome = router.execute(
                    RouteTier::Balanced,
                    now,
                    BudgetEstimate::default(),
                    |endpoint| {
                        if endpoint.id == "primary" {
                            Err(ProviderError::from_status(status))
                        } else {
                            ok_response(endpoint)
                        }
                    },
                );
                assert!(
                    outcome.ok,
                    "status {status} call {now} must fail over: {outcome:?}"
                );
                assert_eq!(outcome.provider_selected.as_deref(), Some("fallback"));
                assert!(outcome.failover_count >= 1);
                selected += 1;
            }
            assert_eq!(selected, 20, "failover completion rate must be 100%");
            assert_eq!(
                router.circuit_state("primary", 19),
                Some(CircuitState::Open),
                "primary circuit must be open"
            );
            assert_eq!(router.metrics().circuit_breaker_trips, 1);

            // After the cooldown the primary is probed as HalfOpen. A successful
            // probe closes the circuit and traffic returns to the primary.
            let outcome = router.execute(
                RouteTier::Balanced,
                2_000,
                BudgetEstimate::default(),
                |endpoint| ok_response(endpoint),
            );
            assert!(outcome.ok);
            assert_eq!(outcome.provider_selected.as_deref(), Some("primary"));
            assert_eq!(
                router.circuit_state("primary", 2_000),
                Some(CircuitState::Closed),
                "HalfOpen probe success must close the circuit"
            );
        }
    }

    #[test]
    fn half_open_probe_failure_reopens_the_circuit() {
        let config = RouterConfig {
            failure_threshold: 1,
            max_retries_per_endpoint: 0,
            open_cooldown_ms: 100,
            chains: BTreeMap::from([(RouteTier::Balanced, chain("primary", &["fallback"]))]),
            ..RouterConfig::default()
        };
        let mut router = ProviderRouter::new(
            vec![
                endpoint("primary", RouteTier::Balanced, 0.0),
                endpoint("fallback", RouteTier::Balanced, 0.0),
            ],
            config,
        )
        .expect("router");

        let first = router.execute(RouteTier::Balanced, 0, BudgetEstimate::default(), |ep| {
            if ep.id == "primary" {
                Err(ProviderError::from_status(503))
            } else {
                ok_response(ep)
            }
        });
        assert!(first.ok);
        assert_eq!(router.circuit_state("primary", 0), Some(CircuitState::Open));

        // Cooldown has elapsed: the probe is allowed but fails again.
        let probe = router.execute(RouteTier::Balanced, 200, BudgetEstimate::default(), |ep| {
            if ep.id == "primary" {
                Err(ProviderError::from_status(502))
            } else {
                ok_response(ep)
            }
        });
        assert!(probe.ok);
        assert_eq!(probe.provider_selected.as_deref(), Some("fallback"));
        assert_eq!(
            router.circuit_state("primary", 200),
            Some(CircuitState::Open),
            "a failed HalfOpen probe must re-open the circuit"
        );
        assert_eq!(router.metrics().circuit_breaker_trips, 2);
    }

    #[test]
    fn locked_model_never_fails_over() {
        let config = RouterConfig {
            failure_threshold: 1,
            max_retries_per_endpoint: 3,
            locked_model: Some("primary".to_string()),
            chains: BTreeMap::from([(RouteTier::Balanced, chain("primary", &["fallback"]))]),
            ..RouterConfig::default()
        };
        let mut router = ProviderRouter::new(
            vec![
                endpoint("primary", RouteTier::Balanced, 0.0),
                endpoint("fallback", RouteTier::Balanced, 0.0),
            ],
            config,
        )
        .expect("router");
        let mut fallback_calls = 0usize;
        let outcome = router.execute(RouteTier::Balanced, 0, BudgetEstimate::default(), |ep| {
            if ep.id == "primary" {
                Err(ProviderError::from_status(503))
            } else {
                fallback_calls += 1;
                ok_response(ep)
            }
        });
        assert!(!outcome.ok, "a locked model must surface the failure");
        assert_eq!(fallback_calls, 0, "the fallback must never be called");
        assert_eq!(outcome.failover_count, 0);
        assert_eq!(router.metrics().provider_failover_count, 0);
    }

    #[test]
    fn no_configured_chain_never_fails_over() {
        let mut router = ProviderRouter::new(
            vec![
                endpoint("primary", RouteTier::Balanced, 0.0),
                endpoint("fallback", RouteTier::Balanced, 0.0),
            ],
            RouterConfig {
                failure_threshold: 1,
                max_retries_per_endpoint: 0,
                ..RouterConfig::default()
            },
        )
        .expect("router");
        assert_eq!(router.candidates(RouteTier::Balanced).len(), 1);
        let outcome = router.execute(RouteTier::Balanced, 0, BudgetEstimate::default(), |_| {
            Err(ProviderError::from_status(503))
        });
        assert!(!outcome.ok);
        assert_eq!(outcome.failover_count, 0);
        assert_eq!(outcome.attempts.len(), 1);
    }

    #[test]
    fn non_retryable_401_does_not_switch_providers() {
        let config = RouterConfig {
            failure_threshold: 1,
            max_retries_per_endpoint: 3,
            chains: BTreeMap::from([(RouteTier::Balanced, chain("primary", &["fallback"]))]),
            ..RouterConfig::default()
        };
        let mut router = ProviderRouter::new(
            vec![
                endpoint("primary", RouteTier::Balanced, 0.0),
                endpoint("fallback", RouteTier::Balanced, 0.0),
            ],
            config,
        )
        .expect("router");
        let mut fallback_calls = 0usize;
        let outcome = router.execute(RouteTier::Balanced, 0, BudgetEstimate::default(), |ep| {
            if ep.id == "primary" {
                Err(ProviderError::from_status(401))
            } else {
                fallback_calls += 1;
                ok_response(ep)
            }
        });
        assert!(!outcome.ok);
        assert_eq!(outcome.error.as_ref().and_then(|e| e.status), Some(401));
        assert_eq!(outcome.failover_count, 0);
        assert_eq!(fallback_calls, 0);
        assert_eq!(
            router.circuit_state("primary", 0),
            Some(CircuitState::Closed),
            "auth errors must not trip the health breaker"
        );
    }

    #[test]
    fn sliding_window_forgets_old_failures() {
        let config = RouterConfig {
            failure_threshold: 2,
            failure_window_ms: 1_000,
            max_retries_per_endpoint: 0,
            ..RouterConfig::default()
        };
        let mut router =
            ProviderRouter::new(vec![endpoint("primary", RouteTier::Balanced, 0.0)], config)
                .expect("router");
        let fail = |router: &mut ProviderRouter, now: u64| {
            router.execute(RouteTier::Balanced, now, BudgetEstimate::default(), |_| {
                Err(ProviderError::from_status(503))
            })
        };
        let _ = fail(&mut router, 0);
        // The first failure is outside the 1s window, so this must not trip.
        let _ = fail(&mut router, 2_000);
        assert_eq!(
            router.circuit_state("primary", 2_000),
            Some(CircuitState::Closed)
        );
        // A second failure inside the same window trips the breaker.
        let _ = fail(&mut router, 2_100);
        assert_eq!(
            router.circuit_state("primary", 2_100),
            Some(CircuitState::Open)
        );
    }

    #[test]
    fn tiered_routing_cuts_cost_by_at_least_20_percent() {
        let endpoints = || {
            vec![
                endpoint("fast", RouteTier::Fast, 0.004),
                endpoint("balanced", RouteTier::Balanced, 0.030),
                endpoint("deep", RouteTier::Deep, 0.120),
            ]
        };
        let chains = || {
            BTreeMap::from([
                (RouteTier::Fast, chain("fast", &[])),
                (RouteTier::Balanced, chain("balanced", &["fast"])),
                (RouteTier::Deep, chain("deep", &["balanced"])),
            ])
        };
        let mut tiered = ProviderRouter::new(
            endpoints(),
            RouterConfig {
                chains: chains(),
                ..RouterConfig::default()
            },
        )
        .expect("tiered router");

        // A composite "summarize + research + code" workload. The tiered router
        // sends 3K prompt tokens to Fast, 4K to Balanced and 3K to Deep.
        let workload = [
            (RouteTier::Fast, BudgetEstimate::new(3_000, 500)),
            (RouteTier::Balanced, BudgetEstimate::new(4_000, 1_000)),
            (RouteTier::Deep, BudgetEstimate::new(3_000, 1_500)),
        ];
        for (index, (tier, estimate)) in workload.iter().enumerate() {
            let outcome = tiered.execute(*tier, index as u64, *estimate, |ep| {
                Ok(ProviderResponse::new(
                    ep.model.clone(),
                    estimate.input_tokens,
                    estimate.output_tokens,
                ))
            });
            assert!(outcome.ok, "tier {tier:?} must route");
        }
        let tiered_cost = tiered.total_cost_cny();

        // Same workload forced through the single Deep model.
        let mut single = ProviderRouter::new(
            endpoints(),
            RouterConfig {
                locked_model: Some("deep".to_string()),
                ..RouterConfig::default()
            },
        )
        .expect("single router");
        for (index, (_, estimate)) in workload.iter().enumerate() {
            let outcome = single.execute(RouteTier::Deep, index as u64, *estimate, |ep| {
                Ok(ProviderResponse::new(
                    ep.model.clone(),
                    estimate.input_tokens,
                    estimate.output_tokens,
                ))
            });
            assert!(outcome.ok);
        }
        let single_cost = single.total_cost_cny();
        assert!(single_cost > 0.0);
        let reduction = (single_cost - tiered_cost) / single_cost;
        assert!(
            reduction >= 0.20,
            "tiered routing must cut >=20% cost, got {:.1}% (tiered={tiered_cost}, single={single_cost})",
            reduction * 100.0
        );

        let metrics = tiered.metrics();
        assert_eq!(metrics.route_tier.get("fast"), Some(&1));
        assert_eq!(metrics.route_tier.get("balanced"), Some(&1));
        assert_eq!(metrics.route_tier.get("deep"), Some(&1));
        assert_eq!(metrics.cost_cny_by_tier.len(), 3);
        assert_eq!(metrics.provider_selected.get("fast"), Some(&1));
        assert_eq!(metrics.provider_selected.get("balanced"), Some(&1));
        assert_eq!(metrics.provider_selected.get("deep"), Some(&1));
    }

    #[test]
    fn budget_warns_at_80_percent_and_pauses_at_100_percent() {
        let config = RouterConfig {
            budget: BudgetCaps {
                max_cost_cny: Some(1.0),
                max_tokens: None,
                warn_ratio: 0.8,
            },
            ..RouterConfig::default()
        };
        // 1 CNY / 1K tokens makes the arithmetic obvious.
        let mut router =
            ProviderRouter::new(vec![endpoint("primary", RouteTier::Balanced, 1.0)], config)
                .expect("router");

        // 850 tokens => projected 0.85 CNY, warning but not paused.
        let first = router.execute(RouteTier::Balanced, 0, BudgetEstimate::new(850, 0), |ep| {
            Ok(ProviderResponse::new(ep.model.clone(), 850, 0))
        });
        assert!(first.ok);
        assert!(first.budget.warning, "80% threshold must warn");
        assert!(!first.budget.paused);
        assert_eq!(router.metrics().budget_warning_count, 1);

        // 200 more tokens would cross 1.0 CNY => graceful pause before the call.
        let mut called = false;
        let paused = router.execute(RouteTier::Balanced, 1, BudgetEstimate::new(200, 0), |ep| {
            called = true;
            Ok(ProviderResponse::new(ep.model.clone(), 200, 0))
        });
        assert!(!called, "the provider must not be called after the cap");
        assert!(paused.paused);
        assert!(!paused.ok);
        assert!(paused.pause_reason.is_some());
        assert_eq!(router.metrics().budget_pause_count, 1);
    }

    #[test]
    fn metric_json_has_the_m10_keys() {
        let config = RouterConfig {
            chains: BTreeMap::from([(RouteTier::Fast, chain("primary", &["fallback"]))]),
            ..RouterConfig::default()
        };
        let mut router = ProviderRouter::new(
            vec![
                endpoint("primary", RouteTier::Fast, 0.01),
                endpoint("fallback", RouteTier::Fast, 0.02),
            ],
            config,
        )
        .expect("router");
        let outcome = router.execute(RouteTier::Fast, 0, BudgetEstimate::default(), |ep| {
            if ep.id == "primary" {
                Err(ProviderError::from_status(503))
            } else {
                ok_response(ep)
            }
        });
        assert!(outcome.ok);
        let json = router.metrics_json();
        for key in [
            "provider_selected",
            "provider_failover_count",
            "circuit_breaker_trips",
            "route_tier",
            "cost_cny_by_tier",
        ] {
            assert!(json.get(key).is_some(), "metrics missing {key}: {json}");
        }
        assert_eq!(json["provider_failover_count"], 1);
    }

    #[test]
    fn declarative_json_config_parses() {
        let raw = r#"{
            "providers": [
                {"id": "primary", "model": "m1", "tier": "deep", "input_cost_cny_per_1k": 0.1},
                {"id": "fallback", "model": "m2", "tier": "balanced", "input_cost_cny_per_1k": 0.01}
            ],
            "router": {
                "failure_threshold": 2,
                "chains": {"deep": {"primary": "primary", "fallback_1": "fallback"}}
            }
        }"#;
        let router = ProviderRouter::from_json_str(raw).expect("config parses");
        assert_eq!(
            router.candidates(RouteTier::Deep),
            vec!["primary".to_string(), "fallback".to_string()]
        );
    }
}
