// core-agent/src/thinking_config.rs
//
// Split Batch 13：思考开关 / 提示缓存断点 / 运行配置（自 lib.rs 机械搬出，零行为变更）。
// lib.rs 以 `use thinking_config::*;` 保持调用点不加前缀。
//

use super::*;

// ── 思考开关：跨模型自适应 ───────────────────────────────────────
//
// lunac 的思考只有**开 / 关**两档（2026-09-15 由 fast/think/deep 收敛而来），
// 由 src-tauri 经 `LUNAC_THINKING` 在 spawn 时传入（`off` = 关，其余 = 开）。
//
// 为什么不再做「思考力度」档位：实测本端点**没有力度旋钮** ——
//   · `budget_tokens` 给 1 / 1024 / 32768，思考量完全一样（预算不被 enforce）
//   · `output_config.effort` / `reasoning_effort` 被当未知字段静默忽略
//   · 不发 `thinking` 字段时端点默认就在思考
// 三档在端点上本就退化成两态，UI 也就不该假装有三档。
//
// 但各供应商的兼容端点对 `thinking` 字段的接受度不一样：
//   · DeepSeek   —— 只认 enabled / disabled，传 adaptive 会 400
//   · 原生 Messages 端点的新模型 —— 要求 adaptive，传 enabled+budget 可能 400
//   · Kimi 等兼容层 —— 可能整个字段都不支持，带了就 400
//
// 所以这里**不硬编码模型名单**：按 env 决定首选形态，遇到「与 thinking
// 相关的 400」就沿降级链自动重试一次，并把最终可用的形态缓存在进程内，
// 后续轮次不再试错。

/// 开档随请求附带的思考预算。端点不 enforce 它时该值无意义（实测如此）；
/// 但真会 enforce 的端点要一个合法值，取 8192 是因为它还满足
/// `budget_tokens < max_tokens`（见 `max_tokens_for`）。
pub(crate) const THINKING_BUDGET: u32 = 8192;

/// CMD-078 / BE-1 P0-2：思考力度档位对应的**硬上限** `budget_tokens`。
///
/// `off` 直接关档（预算 0）；`low` / `medium` / `high` 分别给 1536 / 4096 / 8192。
/// 这些是**上限而不是建议**：端点若真的按它计费，思考最多只能吃掉这么多，剩下的
/// `max_tokens` 一定留给答复与 `tool_use` 的 JSON 参数（见 [`request_max_tokens`]）。
/// 旧值（2048 / 4096 / 12288）会让 `high` 档把单步预算推到 4–8 分钟，且没有给
/// 工具入参留出稳定的余量 —— BE-1 把 `low` 进一步压到 1536，`high` 收到 8192。
/// `medium` 不再等于历史默认 `THINKING_BUDGET` —— 未传力度时仍保留旧的 8192 开档。
/// `off` 档的预算值（0）。开档预算只由 `low` / `medium` / `high` 使用；这个常量
/// 仅用于把「off = 0」的校准钉进单测。
#[cfg(test)]
pub(crate) const THINKING_EFFORT_OFF: u32 = 0;
pub(crate) const THINKING_EFFORT_LOW: u32 = 1_536;
pub(crate) const THINKING_EFFORT_MEDIUM: u32 = 4_096;
pub(crate) const THINKING_EFFORT_HIGH: u32 = 8_192;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Thinking {
    /// `{"type":"disabled"}` —— 关档
    Disabled,
    /// `{"type":"enabled","budget_tokens":THINKING_BUDGET}` —— 开档首选形态
    Budget(u32),
    /// `{"type":"adaptive"}` —— 原生 Messages 端点的新模型（降级链第二站）
    Adaptive,
    /// 完全不发该字段，交由端点默认（降级链终点）
    Omit,
}

/// 纯函数形态（`from_env` 只负责取值），便于单测。
/// 只有明确的「关」才算关，其余（含未设置 / 值不认识）一律当开 ——
/// 只有明确的「关」才算关，其余（含未设置 / 值不认识）一律当开 ——
pub(crate) fn thinking_from(value: Option<&str>) -> Thinking {
    match value.map(str::trim) {
        Some("off") | Some("0") | Some("false") => Thinking::Disabled,
        _ => Thinking::Budget(THINKING_BUDGET),
    }
}

/// CMD-078：思考力度（`LUNAC_THINKING_EFFORT`）优先，缺省回到旧的
/// `LUNAC_THINKING` 开关。纯函数，方便把「空值 / 未知值不影响旧行为」钉进单测。
///
/// 规则：
///   · `off` / `low` / `medium` / `high` 四档是唯一的合法力度值；
///   · 力度为空 / 未知 ⇒ 完全按旧开关解析（`off` 才算关，其余都开 8192）；
///   · 力度 `off` 即使旧开关写着 `on` 也关（显式力度优先）。
pub(crate) fn thinking_from_env_values(effort: Option<&str>, legacy: Option<&str>) -> Thinking {
    match effort.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("off") => Thinking::Disabled,
        Some("low") => Thinking::Budget(THINKING_EFFORT_LOW),
        Some("medium") => Thinking::Budget(THINKING_EFFORT_MEDIUM),
        Some("high") => Thinking::Budget(THINKING_EFFORT_HIGH),
        _ => thinking_from(legacy),
    }
}

/// 「按轮思考覆盖」（2026-10-09）：用户消息里带 `"thinking":"off"` ⇒ 该轮**强制关** thinking，
/// 与全局开关（`LUNAC_THINKING` / `cfg.thinking`）无关。目的只有一个：让桌宠那一轮不烧推理 token。
///
/// Batch 21：桌宠的思考力度上限现在是用户可选的（`off` / `low` / `medium`），
/// 因此按轮覆盖也接受 `low` / `medium` —— 语义仍是「**只在本轮**生效」，
/// 全局档（`LUNAC_THINKING_EFFORT` / `cfg.thinking`）一个字节都不动。
/// 其余值（含 `on` / `high`）仍返回 `None` = 不覆盖、用全局档。
pub(crate) fn thinking_override_from(value: Option<&str>) -> Option<Thinking> {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("off") | Some("0") | Some("false") => Some(Thinking::Disabled),
        Some("low") => Some(Thinking::Budget(THINKING_EFFORT_LOW)),
        Some("medium") => Some(Thinking::Budget(THINKING_EFFORT_MEDIUM)),
        _ => None,
    }
}

impl Thinking {
    pub(crate) fn from_env() -> Self {
        let effort = std::env::var("LUNAC_THINKING_EFFORT").ok();
        let legacy = std::env::var("LUNAC_THINKING").ok();
        thinking_from_env_values(effort.as_deref(), legacy.as_deref())
    }

    pub(crate) fn to_json(self) -> Option<Value> {
        match self {
            Thinking::Disabled => Some(json!({ "type": "disabled" })),
            Thinking::Budget(n) => Some(json!({ "type": "enabled", "budget_tokens": n })),
            Thinking::Adaptive => Some(json!({ "type": "adaptive" })),
            Thinking::Omit => None,
        }
    }

    /// 降级链。注意 Disabled **不会**退到 Adaptive —— 那等于反过来把思考打开。
    pub(crate) fn next(self) -> Option<Self> {
        match self {
            Thinking::Disabled => Some(Thinking::Omit),
            Thinking::Budget(_) => Some(Thinking::Adaptive),
            Thinking::Adaptive => Some(Thinking::Omit),
            Thinking::Omit => None,
        }
    }
}

/// 只读 `explore` 子代理的思考档（CMD-084 P0-1）。
///
/// 只读审计的产出是「路径 + 结论」，不需要父代理同等级的预算：父代理 `medium` /
/// `high` 时降到 `low`（1536），父代理本来就是 `low` / `off` 时直接关档。别的角色
/// （coding / review / research / general）保持父代理的档位 —— 它们要写代码、跑测试，
/// 思考被砍会直接变成返工。
pub(crate) fn subagent_thinking_plan(role: subagent_role::Role, parent: Thinking) -> Thinking {
    if role != subagent_role::Role::Explore {
        return parent;
    }
    match parent {
        Thinking::Disabled => Thinking::Disabled,
        Thinking::Budget(budget) if budget <= THINKING_EFFORT_LOW => Thinking::Disabled,
        Thinking::Budget(_) | Thinking::Adaptive | Thinking::Omit => {
            Thinking::Budget(THINKING_EFFORT_LOW)
        }
    }
}

/// 思考档在 `budget_tokens` 之外留给**答复本体**的余量。
///
/// `budget_tokens` 只约束「想多久」；**想的 token 与答复 / 工具参数的 token 共用
/// `max_tokens` 这一个池子**，所以 `budget + 4096` 等于把答复挤到 4096 以内。
/// 2026-10-07 的实测把这条钉死了：当天 `usage-2026-10-07.jsonl` 里 **2 次请求的输出正好
/// 落到 12288**（= 8192 预算 + 4096），即**撞上上限被截断** —— 一次没写完，模型得重来，
/// 是纯浪费（写出去的半截照样按输出计费）。端点侧上限是 384K，余量给到 16384 仍远低于它。
pub(crate) const THINKING_HEADROOM_TOKENS: u32 = 16_384;

/// BE-1 P0-2：无论端点能力上限如何收紧，开档时都必须给答复 / `tool_use` 留出的
/// **硬余量**。`budget_tokens` 只约束思考，但它与工具入参共用同一个 `max_tokens`
/// 池子；剩下的额度低于这个数时，模型会在写 `Write` / `ApplyPatch` 的大段 JSON
/// 时被截断（`stage2-ood-01`）。所以 [`request_max_tokens`] 在套用端点上限之后，
/// 还要用 `budget + 8192` 做下界。
pub(crate) const THINKING_MIN_ANSWER_TOKENS: u32 = 8_192;

/// 开档时 `max_tokens` 的绝对下限：即使 `low` 档的预算只有 1536，整套池子也不低于
/// 16,384 —— 一次 `ApplyPatch` / `Write` 的 JSON 参数本身就可能上万 token。
pub(crate) const THINKING_MIN_ENABLED_MAX_TOKENS: u32 = 16_384;

/// 开档时 `max_tokens` 的最低值：`budget + 8192` 与 16,384 取较大者。
pub(crate) fn required_max_tokens(plan: Thinking) -> u32 {
    match plan {
        Thinking::Budget(n) => n
            .saturating_add(THINKING_MIN_ANSWER_TOKENS)
            .max(THINKING_MIN_ENABLED_MAX_TOKENS),
        _ => BASE_MAX_TOKENS,
    }
}

/// 端点要求 `budget_tokens < max_tokens`，故开档必须抬高 max_tokens，
/// 否则 8192 的预算配 8192 的上限会被判参数非法。
///
/// ⚠️ 这个值**只是上限、不是目标** —— 抬高它不直接增加花费（计费按实际生成量），
/// 只是不再把「思考 + 答复」挤断。关档路径仍用 `BASE_MAX_TOKENS`：那条路径上没有思考
/// 抢池子，收紧上限正是「答案本分」纪律的一部分。
pub(crate) fn max_tokens_for(plan: Thinking) -> u32 {
    match plan {
        Thinking::Budget(n) => (n + THINKING_HEADROOM_TOKENS).max(BASE_MAX_TOKENS),
        _ => BASE_MAX_TOKENS,
    }
}

/// CMD-086：实际发请求用的 `max_tokens`。
///
/// `max_tokens_for` 只按「思考预算 + 余量」抬高上限；当端点**不 enforce**
/// `thinking.budget_tokens` 时（`opencode.ai/inference/go`、DeepSeek 等），模型会把
/// 整个池子一路写满 —— Stage 1 实测出现过单步 20,347 输出 token / 175s 的失控。
/// 所以这里再套一层 `ModelCapabilities::infer` 推出的硬顶：
/// `off => 8192`、`low => 12288`、`medium => 16384`、`high => 24576`。
/// 取 `min` 而不是直接替换：支持预算的端点仍保留原有的余量语义，未来放宽上限只需
/// 改 `transport.rs` 一处。
pub(crate) fn request_max_tokens(model: &str, endpoint: &str, plan: Thinking) -> u32 {
    let effort = match plan {
        Thinking::Disabled => "off",
        Thinking::Budget(n) if n <= THINKING_EFFORT_LOW => "low",
        Thinking::Budget(n) if n <= THINKING_EFFORT_MEDIUM => "medium",
        Thinking::Budget(_) => "high",
        Thinking::Adaptive | Thinking::Omit => "medium",
    };
    let caps = transport::ModelCapabilities::infer(model, endpoint, effort);
    let tuning = transport::RequestTuning::from_capabilities(&caps, effort);
    // BE-1 P0-2：端点能力上限可以收紧总池子，但**不能把答复余量压到
    // `budget + 8192` 以下** —— 否则思考会把 `tool_use` 的 JSON 挤断。
    max_tokens_for(plan)
        .min(tuning.max_tokens)
        .max(required_max_tokens(plan))
}

/// CMD-086：把当前 Turn 进度原子写入 `LUNAC_CHECKPOINT_FILE`（未设置 = 零开销）。
///
/// `begin_turn` 记 `running`，每个 step 边界把**上一个 step** 记为 `last_completed_step`，
/// `end_turn` 记 `completed` / `interrupted` / `error`。进程被重启后读这个文件即可知道
/// 「哪一轮、做到第几步、工作区在哪」，为跨重启续跑提供最小事实。
pub(crate) fn write_turn_checkpoint(
    harness: &harness::SessionHarness,
    workspace: &Path,
    status: &str,
    last_completed_step: u64,
) {
    let Some(path) = std::env::var_os(harness::CHECKPOINT_ENV).map(PathBuf::from) else {
        return;
    };
    let checkpoint = harness::TurnCheckpoint::new(
        harness.tracker.session_id.clone(),
        harness.tracker.turn_index,
        last_completed_step,
        status,
        workspace.display().to_string(),
    );
    if let Err(e) = harness::write_checkpoint(&path, &checkpoint) {
        log::warn(format!(
            "写入 Turn 检查点失败（{}）：{e}",
            path.display()
        ));
    }
}

/// 判断 400 是否与思考参数有关 —— 只有这类才值得降级重试，
/// 判断 400 是否与思考参数有关 —— 只有这类才值得降级重试，
pub(crate) fn thinking_related_error(detail: &str) -> bool {
    let d = detail.to_ascii_lowercase();
    d.contains("thinking") || d.contains("adaptive") || d.contains("budget_tokens")
}

// ── 提示缓存断点。026-11-15）────────────────────────────────────────
//
// 依据：Anthropic 的提示缓存是「按前缀**字节**命中」，断点。
// `cache_control: {"type":"ephemeral"}` 显式标；。**tools 排在 system 之前**。
// 所以最后一。tool 上的断点会把 system + 全部 tools 一起缓存下来。
// 现状（改之前）：`system` 发的是字符串，全仓没有任。`cache_control` 。换到 Anthropic
// 原生端点。system + tools（约 2.5k。k token）每轮全价。
//
// 兼容性：DeepSeek 。Anthropic 兼容端点**会忽。* `cache_control`（官方文。
// `api-docs.deepseek.com/guides/anthropic_api` 与第三方接入指南都写明），它的缓存是
// 自动的，所以默认开启对我们现在的端点是零风险；万一某个端点直接 400，`run_query`
// 会摘掉断点重试一次（。400 分支），不会把用户卡死。
/// 是否给请求加缓存断点：`LUNAC_PROMPT_CACHE=0|off|false` 关闭，缺省开启。
pub(crate) fn prompt_cache_enabled() -> bool {
    prompt_cache_from(std::env::var(PROMPT_CACHE_ENV).ok().as_deref())
}

pub(crate) const PROMPT_CACHE_ENV: &str = "LUNAC_PROMPT_CACHE";

/// 环境变量解析（纯函数，便于单测）。
pub(crate) fn prompt_cache_from(raw: Option<&str>) -> bool {
    !raw.map(|v| v.trim().to_ascii_lowercase()).is_some_and(|v| {
        v == "0" || v == "off" || v == "false" || v == "no"
    })
}

/// 请求体的 `system` 字段：开启断点时。*块数。*（Anthropic 只认块上。cache_control），
/// 关闭时保持原来的字符串形态（字节级与前缀指纹完全一致）。
pub(crate) fn system_value(system_prompt: &str, cache: bool) -> Value {
    if !cache {
        return json!(system_prompt);
    }
    json!([{
        "type": "text",
        "text": system_prompt,
        "cache_control": { "type": "ephemeral" },
    }])
}

/// 请求体的 `tools` 字段：开启断点时。`cache_control` 打在**最后一。*工具。
/// （tools 。system 之前，这个断点把 system + 全部 tools 一起纳入缓存）。
pub(crate) fn tools_value(defs: &[Value], cache: bool) -> Value {
    if !cache {
        return json!(defs);
    }
    let mut list = defs.to_vec();
    if let Some(last) = list.last_mut() {
        if let Some(obj) = last.as_object_mut() {
            obj.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
        }
    }
    json!(list)
}

/// 哪些 HTTP 状态值得退避重试：429 限流、5xx 服务端故障（含 529「过载」）。
/// **4xx 不在此列** —— 除了上面两个专门分支，其余 4xx 重试也不会变。
pub(crate) fn retryable_status(code: u16) -> bool {
    code == 429 || code == 529 || (500..=599).contains(&code)
}

/// 退避时长（毫秒）：2s → 5s → 10s；端点给的 `Retry-After` 优先但夹在上限内。
pub(crate) fn retry_delay_ms(attempt: usize, retry_after_secs: Option<u64>) -> u64 {
    if let Some(secs) = retry_after_secs {
        return secs.saturating_mul(1000).min(RETRY_MAX_MS);
    }
    let index = attempt.saturating_sub(1).min(TRANSIENT_RETRY_DELAYS_MS.len() - 1);
    TRANSIENT_RETRY_DELAYS_MS[index].min(RETRY_MAX_MS)
}

/// 上报一次「瞬时失败 → 退避重试」：前端据此显示状态文案（`system/api_retry`），
/// 同时写进 agent 自己的落盘日志。**进日志的文本必须过 `mask_secrets`**（规则 20）。
///
/// `reason` 里的网络错误由 [`describe_reqwest_error`] 展开过 `source()` 链
/// （DNS / TLS / 连接重置 / 代理拒连 / 上游超时 在日志里必须能分开看）。
pub(crate) fn emit_api_retry(attempt: usize, status: Option<u16>, delay_ms: u64, reason: &str) {
    emit(json!({
        "type": "system",
        "subtype": "api_retry",
        "attempt": attempt,
        "max_retries": MAX_API_RETRIES,
        "error_status": status,
        "delay_ms": delay_ms,
    }));
    log::warn(format!(
        "api retry {attempt}/{MAX_API_RETRIES} after {delay_ms}ms (status={}): {}",
        status.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
        log::mask_secrets(reason)
    ));
}

/// 把错误的 `source()` 因果链摊平成 `a -> b -> c`。
///
/// **为什么需要**：`reqwest::Error` 的 `Display` 只给最外层的
/// 「error sending request」，真正能区分 DNS 解析失败 / TLS 握手失败 /
/// 连接被重置 / 代理拒连 的是 `source()` 里那几层（hyper → io → rustls / hickory）。
/// 不展开的话落盘日志全是同一句话，事后无从判断该改网络、改证书还是改代理。
///
/// 链上空/重复的一环会跳过（reqwest 有时把同一句话包两层）；带 `max` 上限，
/// 防止异常错误源构出环或无限深。
pub(crate) fn format_error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    const MAX_DEPTH: usize = 8;
    let mut chain: Vec<String> = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(e) = cur {
        if chain.len() >= MAX_DEPTH {
            break;
        }
        let text = e.to_string();
        if !text.is_empty() && chain.last() != Some(&text) {
            chain.push(text);
        }
        cur = e.source();
    }
    chain.join(" -> ")
}

/// `reqwest::Error` 的日志形态：外套一层「(超时) / (连接) / (请求构造)」分类标签，
/// 后接 [`format_error_chain`] 的完整因果链。分类标签用的是 reqwest 自带的
/// `is_timeout` / `is_connect` / `is_builder`，比猜字符串可靠。
pub(crate) fn describe_reqwest_error(err: &reqwest::Error) -> String {
    let kind = if err.is_timeout() {
        "超时"
    } else if err.is_connect() {
        "连接"
    } else if err.is_builder() {
        "请求构造"
    } else if err.is_request() {
        "请求"
    } else if err.is_body() || err.is_decode() {
        "响应体"
    } else {
        "网络"
    };
    format!("{}: {}", kind, format_error_chain(err))
}


// ── 运行配置 ─────────────────────────────────────────────────────

/// 子代理 **或** 后台复盘的累计用量（跨线程共享，2026-09-29）。
///
/// 2026-10-27（§待办 3-16 P2-8）起**一个实例只服务一类**：`Cfg.sub` 记子代理
/// （`Agent` / fork 技能）、`Cfg.review` 记后台复盘。两者形状相同，只是账本分开 ——
/// 「钱花在探索还是收口上」必须能分开回答。
///
/// **为什么必须补记**：子代理（`Agent` 工具、fork 技能）与后台复盘各自发自己的 API 请求，
/// 平台照常计费，但 `run_subagent` 的返回值只带最终文本 ⇒ 它们的 token **从来没进过
/// `result.usage`**。实测证据（`usage_data_2026-09-29`）：平台同一 key 记 24 次请求，
/// 本地 `usage-*.jsonl` 只有 17 次 ⇒ 本地账系统性偏低，拿它判断「改哪儿能省钱」是在错的
/// 基数上做决定。
///
/// **为什么挂在 `Cfg` 上而不是往返回值里塞**：`run_subagent` 的三条路径
/// （`Agent` 工具 / fork 技能 / 后台复盘）都只拿得到 `&Cfg`；改签名要一路穿到
/// `run_agent_tool` / `run_forked_skill` / 并行批。而并行子代理批里每个子代理跑的是各自的
/// `Cfg::detached()` 副本 ⇒ 这个字段必须是 `Arc` 才跨得过线程（`detached()` 克隆它）。
///
/// **归并时机**：`run_query` 成功收尾时**取走并归零**（与 `result.usage`「本次提问的绝对值」
/// 同一口径）。后台复盘在提问之间跑完，其用量因此落在「收尾时已经跑完的那一问」或下一问上
/// —— 复盘本来就没有更细的归属，记进某一问比丢掉它准。
#[derive(Default)]
pub(crate) struct SubagentUsage {
    pub(crate) input: AtomicU64,
    pub(crate) cache_read: AtomicU64,
    pub(crate) cache_create: AtomicU64,
    pub(crate) output: AtomicU64,
    /// 逐请求明细，每条形态与 `result.usage.requests[]` 一致
    pub(crate) requests: Mutex<Vec<Value>>,
}

impl SubagentUsage {
    /// 记一轮子代理请求（`run_subagent` 每轮解析出 `usage` 后调用一次）
    pub(crate) fn record(&self, input: u64, cache_read: u64, cache_create: u64, output: u64) {
        self.input.fetch_add(input, Ordering::Relaxed);
        self.cache_read.fetch_add(cache_read, Ordering::Relaxed);
        self.cache_create.fetch_add(cache_create, Ordering::Relaxed);
        self.output.fetch_add(output, Ordering::Relaxed);
        if let Ok(mut v) = self.requests.lock() {
            v.push(json!({
                "in": input, "read": cache_read, "create": cache_create, "out": output,
            }));
        }
        // 子代理的请求同样**逐条上报**（2026-10-06）：主循环那条 `usage_delta` 只覆盖主循环
        // 自己的请求，而子代理 / 复盘烧的钱一样会被「回合被中断」吞掉。前端只累计、不分账，
        // 自己的请求，而子代理 / 复盘烧的钱一样会被「回合被中断」吞掉。前端只累计、不分账，
        emit(json!({
            "type": "usage_delta",
            "usage": { "in": input, "read": cache_read, "create": cache_create, "out": output },
        }));
    }

    /// 取走累计值并归零，返回 `(input, cache_read, cache_create, output, requests)`。
    /// 锁毒化时只丢明细、不让主循环跟着崩 —— 明细是归因用的，不该有这种否决权。
    pub(crate) fn take(&self) -> (u64, u64, u64, u64, Vec<Value>) {
        let reqs = match self.requests.lock() {
            Ok(mut v) => std::mem::take(&mut *v),
            Err(_) => Vec::new(),
        };
        (
            self.input.swap(0, Ordering::Relaxed),
            self.cache_read.swap(0, Ordering::Relaxed),
            self.cache_create.swap(0, Ordering::Relaxed),
            self.output.swap(0, Ordering::Relaxed),
            reqs,
        )
    }
}

pub(crate) struct Cfg {
    pub(crate) client: reqwest::blocking::Client,
    pub(crate) endpoint: String,
    /// 端点的协议形态（Plan A · P1-A）：`AnthropicMessages` = 原生 `/v1/messages`
    /// （默认，请求体与 SSE 解析**逐字节不变**）；`OpenAiChat` = OpenAI 兼容端点，
    /// 请求体经 `protocol::anthropic_body_to_openai` 转换、SSE 帧经
    /// `protocol::OpenAiStreamAdapter` 翻译回 Anthropic 事件序列。
    pub(crate) protocol: protocol::ApiProtocol,
    pub(crate) token: String,
    /// 订阅式网关的附加请求头（占位符已替换，见 [`resolve_extra_headers`]）：
    /// `model_post` 逐条加上。空 Vec = 行为与改造前逐字节一致。
    pub(crate) extra_headers: Vec<(String, String)>,
    pub(crate) model: String,
    /// 当前生效的思考形态；400 降级后会被就地改写并缓存（Cell 便于 &Cfg 共享）
    pub(crate) thinking: Cell<Thinking>,
    /// 上一轮请求实测的上下文体积（token）。跨轮保留：新的一轮要在发请求
    /// 之前先按它判断水位，否则第一发就可能超限。
    pub(crate) last_input: Cell<u64>,
    /// 上次压缩时的实测体积 —— 滞回基准（见 `COMPACT_MIN_GROWTH`）。
    /// 0 表示本进程还没压缩过。
    pub(crate) last_compact: Cell<u64>,
    /// 子代理 / 后台复盘的累计用量（见 `SubagentUsage`）。`Arc` 是刻意的：
    /// `detached()` 出来的副本必须与主循环**记同一本账** —— 并行子代理批正是用副本跑的。
    ///
    /// 2026-10-27（§待办 3-16 P2-8）起拆成两本：`sub` = 子代理（`Agent` / fork 技能），
    /// `review` = 后台复盘。拆开才能回答「钱花在探索上还是收口上」。
    pub(crate) sub: Arc<SubagentUsage>,
    pub(crate) review: Arc<SubagentUsage>,
}

/// 端点是否指向**本机回环**（§规范 5：回环 HTTP 一律 `.no_proxy()`）。
///
/// 实现在 `http::is_loopback_url`（CMD-028：共享 HTTP 层是唯一真相来源）。
pub(crate) fn is_loopback_url(url: &str) -> bool {
    http::is_loopback_url(url)
}

/// 建一个与端点匹配的 HTTP 客户端：**回环端点禁用代理**，远端端点沿用系统代理。
///
/// 生产路径（`Cfg::from_env` / `Cfg::detached`）与单测路径（`cfg_pointing_at`）都走这里 ——
/// 代理行为只有一个真相来源，否则「线上连不上、单测却绿」这种错配会反复出现。
///
/// ⚠️ 「读空闲 [`SSE_READ_TIMEOUT_SECS`] 秒判死」不在这里配：`reqwest 0.12` 的 **blocking** builder 没有
/// `read_timeout`（只有 async 侧有，见 registry 里 `blocking/client.rs` 的方法表）。
/// 等价语义落在 SSE 读循环上 —— 见 [`SSE_READ_TIMEOUT_SECS`] 与那块 `recv_timeout`。
pub(crate) fn build_http_client(
    url: &str,
    connect_timeout_secs: u64,
    timeout_secs: u64,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(connect_timeout_secs))
        .timeout(Duration::from_secs(timeout_secs));
    if is_loopback_url(url) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| format!("build http client: {e}"))
}

/// SSE 块 index 的上限（CMD-028 P1-25）。
///
/// 一条消息不可能有 256 个 content block；`index` 是端点给的外部数字，不夹住就会被
/// `resize_with(i + 1)` 换掉内存。超限事件**整条跳过**（不是截断到 255 —— 那会把
/// 不同块的内容混进同一个里）。
pub(crate) const SSE_MAX_BLOCK_INDEX: usize = 256;

/// SSE 单行的字节上限（同样防 OOM：端点狂吐不含换行的字节时缓冲区会一路涨）。
pub(crate) const SSE_MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// 从一条 SSE 事件里取**夹住的**块 index。`None` = 超限 ⇒ 调用方跳过这条事件。
pub(crate) fn sse_block_index(ev: &Value) -> Option<usize> {
    let raw = ev.get("index").and_then(Value::as_u64).unwrap_or(0);
    usize::try_from(raw).ok().filter(|i| *i <= SSE_MAX_BLOCK_INDEX)
}

/// SSE 读线程里的一行 → 交给主循环的一到多行（Plan A · P1-A）。
///
/// `adapter = None`（**默认的 Anthropic 路径**）⇒ 原样返回这一行，主循环看到的字节
/// 与改造前完全一致。`Some`（OpenAI 兼容端点）⇒ `data:` 载荷交给
/// [`protocol::OpenAiStreamAdapter`] 翻译成 Anthropic 事件、再包回 `data: {...}` 行；
/// 非 `data:` 行（`event:` / 空行 / 注释）整条丢掉（主循环本来也会跳过它们）。
pub(crate) fn wire_lines(
    adapter: Option<&mut protocol::OpenAiStreamAdapter>,
    line: &str,
) -> Vec<String> {
    let Some(adapter) = adapter else {
        return vec![line.to_string()];
    };
    let Some(data) = line.trim().strip_prefix("data:") else {
        return Vec::new();
    };
    adapter
        .feed_sse_data(data.trim())
        .into_iter()
        .filter_map(|ev| serde_json::to_string(&ev).ok())
        .map(|s| format!("data: {s}"))
        .collect()
}

/// 一次 SSE 请求的**流完整性**结论（纯函数，便于单测）。
///
/// 为什么要它：`tool_use` 的参数是逐字符 `input_json_delta` 拼出来的。流在
/// `message_stop` 之前断掉时，手里那份 JSON 可能只是半截 —— 原代码
/// `serde_json::from_str(...)` 失败后 `json!({})` 兜底，等于**把空参数当成模型的意图**
/// 交给工具执行。对 `Bash` / `PowerShell` 来说 `{}` 意味着「用默认参数真跑一次」：
/// 这是把协议错误变成实际动作，比报错严重得多。所以宁可整轮拒执行并回一条可读错误。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StreamVerdict {
    /// 流完整（走到 `message_stop`）且所有 tool_use 的 JSON 都解析成功。
    Ok,
    /// 不该执行工具，`String` 是给模型 / 用户看的原因。
    Refuse(String),
}

pub(crate) fn stream_verdict(
    saw_message_stop: bool,
    stream_broken: Option<&str>,
    bad_tool_json: Option<&str>,
) -> StreamVerdict {
    if let Some(why) = bad_tool_json {
        return StreamVerdict::Refuse(format!(
            "工具调用参数不是合法 JSON（{why}）—— 已拒绝执行，避免用空参数误触发动作。请重发这次工具调用。"
        ));
    }
    if let Some(why) = stream_broken {
        return StreamVerdict::Refuse(format!(
            "回复流中途中断（{why}），这条消息里的工具调用可能不完整 —— 已拒绝执行。请重试。"
        ));
    }
    if !saw_message_stop {
        return StreamVerdict::Refuse(
            "回复流没有走到 message_stop 就结束了（连接被提前关闭），这条消息里的工具调用可能不完整 —— 已拒绝执行。请重试。".into(),
        );
    }
    StreamVerdict::Ok
}

