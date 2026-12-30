// core-agent/src/compaction/budget.rs
//
// 上下文预算与水位常量、CJK 感知的 token 计量、append-only / midturn 闸门。

use super::*;

/// 上下文预算（token），可用环境变量覆盖；低于下限的取值视为无效
pub(crate) const MAX_CONTEXT_ENV: &str = "LUNAC_MAX_CONTEXT_TOKENS";

pub(crate) const DEFAULT_MAX_CONTEXT_TOKENS: u64 = 128_000;

pub(crate) const MIN_CONTEXT_TOKENS: u64 = 8_000;

// ── Track 3.1：有效输入预算（防超窗校准，2026-12）──────────────────────
//
// 压缩水位比 `ratio` 的分母不能直接用窗口总大小：一次请求里「输出 `max_tokens`」与
// 「系统提示词 + 工具 Schema」都占同一份窗口，而它们**从不计入** `measured_tokens`
// （那是上一轮实测的输入 token）。不扣掉这两块，水位算出来偏乐观 —— 一个超大工具
// 输出进来就直接顶穿上游硬上限，撞 400。

/// 给输出预留的余量（思考 + 答复 + 工具入参共用 `max_tokens`，见 `thinking_config`）。
pub(crate) const RESERVED_OUTPUT_TOKENS: u64 = 8_192;

/// 给系统提示词 + 工具 Schema 预留的固定占用（每轮请求都要带，与历史无关）。
pub(crate) const RESERVED_PROMPT_SCHEMA_TOKENS: u64 = 6_000;

/// 固定开销合计（8_192 + 6_000 = 14_192，落在 12k–16k 的设计区间内）。
pub(crate) const EFFECTIVE_INPUT_OVERHEAD_TOKENS: u64 =
    RESERVED_OUTPUT_TOKENS + RESERVED_PROMPT_SCHEMA_TOKENS;

/// 有效输入预算的**安全下限**：极小窗口（如 `MIN_CONTEXT_TOKENS`）扣完成负会更糟 ——
/// 预算为 0 的水位判据恒为「超限」，每轮都会压一次。
pub(crate) const MIN_EFFECTIVE_INPUT_TOKENS: u64 = 8_000;

/// 窗口总大小 → 有效输入预算（纯函数，便于单测）。
///
/// 扣掉 [`EFFECTIVE_INPUT_OVERHEAD_TOKENS`]，但预留不许把预算吃到下限以下
/// （小窗口按可用空间收缩预留），并且结果永不低于 `min(下限, total / 2)`。
pub(crate) fn effective_input_budget_for(total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    let floor = MIN_EFFECTIVE_INPUT_TOKENS.min(total / 2).max(1);
    let overhead = EFFECTIVE_INPUT_OVERHEAD_TOKENS.min(total.saturating_sub(floor));
    total.saturating_sub(overhead).max(floor)
}

/// 本会话当前的有效输入预算（压缩水位比 `ratio` 的分母）。
pub(crate) fn effective_input_budget() -> u64 {
    effective_input_budget_for(max_context_tokens())
}

/// 超过预算的该比例 → 先**无损瘦身**（可重取的大块 tool_result 换成占位串）。
///
/// 水位定得高是刻意的：**每次压缩都会改变请求前缀，端点侧的 KV 缓存整段作废**。
/// 压缩发生得越少，长会话的命中率越高 —— 详情见 docs/ai-spec.md §11 规则 23。
pub(crate) const ELIDE_RATIO: f64 = 0.72;

/// 丢弃水位：Track 3.1 前移 0.95 → 0.88（保护 KV Cache —— 别等到贴着硬上限才动手）。
pub(crate) const DROP_RATIO: f64 = 0.88;

/// 摘要压缩水位：**瘦身之后**仍高于该比例才允许调一次模型做摘要（CMD-064）。
///
/// 必须高于 `ELIDE_RATIO`：1–3 条短消息的丢弃不值得 20s 的摘要调用，而且摘要本身
/// 会改写前缀、把缓存打到 0%。先瘦身能解决绝大多数超限，摘要只在真的压不下来时兜底。
/// Track 3.1：前移 0.85 → 0.78（同样是为了别让前缀缓存撑到最后一刻才一起报废）。
pub(crate) const SUMMARY_RATIO: f64 = 0.78;

// ── Track 3.1：400 超窗自适应下调会话窗口上限 ─────────────────────────
//
// 上游仍报 400 context-length / token-limit 时说明我们的估算偏乐观。此时把本会话的
// 运行时感知窗口上限下调到「触发体积 × 0.85」（保底 16_000），后续轮次按新上限算水位，
// 不再反复撞 400。

/// 下调时的保底窗口（再小就没有可用的对话空间了）。
pub(crate) const OVERFLOW_DOWNGRADE_FLOOR_TOKENS: u64 = 16_000;

/// 下调系数：触发 400 的实测体积再留 15% 余量。
pub(crate) const OVERFLOW_DOWNGRADE_FACTOR: f64 = 0.85;

/// 纯函数：把当前感知窗口上限 `current` 按触发 400 的实测体积下调。
///
/// `min(current, max(16_000, triggered_tokens * 0.85))`；`triggered_tokens == 0`
/// （体积未知）时保持原值 —— 拿未知数去砍窗口只会把还宽裕的会话误砍成 16k。
pub(crate) fn downgraded_context_limit(current: u64, triggered_tokens: u64) -> u64 {
    if triggered_tokens == 0 {
        return current;
    }
    let target = ((triggered_tokens as f64) * OVERFLOW_DOWNGRADE_FACTOR) as u64;
    current.min(target.max(OVERFLOW_DOWNGRADE_FLOOR_TOKENS))
}

/// 用当前感知窗口上限算下调结果（**不写**全局，便于单测）。
#[cfg(test)]
pub(crate) fn lowered_context_limit(triggered_tokens: u64) -> u64 {
    downgraded_context_limit(max_context_tokens(), triggered_tokens)
}

/// 400 超窗触发 `Compact::Force` 自动重试时调用：把本会话运行时感知窗口上限下调到
/// [`downgraded_context_limit`] 的结果并返回新上限。
pub(crate) fn adapt_context_limit_after_overflow(triggered_tokens: u64) -> u64 {
    let current = max_context_tokens();
    let next = downgraded_context_limit(current, triggered_tokens);
    if next < current && next >= MIN_CONTEXT_TOKENS {
        RUNTIME_MAX_CONTEXT.store(next, Ordering::Relaxed);
        log::info(format!(
            "400 超窗：本会话运行时窗口上限 {current} → {next}\
             （触发体积 {triggered_tokens} × {OVERFLOW_DOWNGRADE_FACTOR}）"
        ));
    }
    next
}

/// 距上次压缩之后至少要再长「预算 × 该比例」才允许第二次动历史（滞回）。
///
/// 没有这道闸，每轮都会有一两条旧消息跨过保留尾部被瘦身 → 前缀每轮都变、
/// 缓存每轮归零。见 `COMPACT_MIN_GROWTH` 的调用点。
pub(crate) const COMPACT_MIN_GROWTH: f64 = 0.15;

/// 压缩时始终保留最近的消息条数（**下限**，见 `compact_keep_tail`）。
pub(crate) const COMPACT_KEEP_TAIL: usize = 8;

/// 尾部保留的 **token 预算** 占上下文预算的比例（2026-12-06 收紧：0.25 → 0.15）。
///
/// 固定条数的问题：它不认识「一条消息有多大」—— 保留 8 条可能只占 200 token，也可能
/// 直接吃掉半个窗口。改成按预算从新到旧累加：越靠后的消息越可能正在用，先保它们；
/// 体量到顶就停手。**下限仍是 `COMPACT_KEEP_TAIL` 条**（短消息场景与旧行为逐字节一致），
/// 上限也只有它 —— 压到 0.15 让摘要折叠后水位真正跌回 15%–25% 低位（对齐 OpenCode 体验）。
pub(crate) const COMPACT_TAIL_TOKENS_RATIO: f64 = 0.15;

/// 尾部至少保留的条数（token 预算再小也不少于它）。
pub(crate) const COMPACT_KEEP_MIN: usize = 2;

/// tool_result 内容超过该字符数才算「值得瘦身的大块」。
pub(crate) const ELIDE_TOOL_RESULT_CHARS: usize = 2_000;

// ── append-only 全量（P6 全量形态，2026-10-24）────────────────────────
//
// 目标（`docs/todo.md` §待办 3-6 补 P6）：0.95 水位上**不删消息** —— 先把**全部**可瘦块
// （含尾部）换成指针，折算后仍可能撞预算才回落到今天的 `Drop`。价值 = 「不丢消息」：
// 被瘦的块原位留下**事实定位串**（工具名 + 参数，见 `elided_locator`），可重跑取回；
// 而 `Drop` 丢掉的消息只剩摘要。代价 = 尾部也被动 ⇒ 当前任务正用的工具结果要重读一次。
//
// **默认关**（`LUNAC_COMPACT_APPEND_ONLY`）：它改变 0.95 水位的行为，而生产 128k 下
// 「Drop 真实触发频率」**至今没有实测数据**（todo 里记的前置动作）。关着时本档不可达 ⇒
// 行为与改造前逐字节一致。

/// 开关：`1/true/on/yes`（口径同 `LUNAC_DUMP_API` / `LUNAC_LOCAL_DECIDE`）。进程内只读一次。
pub(crate) const APPEND_ONLY_ENV: &str = "LUNAC_COMPACT_APPEND_ONLY";

/// 折算用的**保守**比例：**4 字符 ≈ 1 token**。
///
/// 刻意取大（= 少算省下的 token）：估少了只会**更早**回落到 `Drop`（安全）；估多了才会
/// 「以为够、结果下一请求撞 400」。中文实际约 1 字符/token，这里留了 4 倍余量。
pub(crate) const APPEND_ONLY_CHARS_PER_TOKEN: usize = 4;

/// CJK 码点判定（与 `mind_graph::is_cjk` 同口径：汉字 / 假名 / 谚文 / 兼容区）。
pub(crate) fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// 一段文本的体量：总字符数 + 其中 CJK 字符数。
///
/// 只带这两个数就够做 CJK 感知的保守折算：ASCII 4 字符/token、CJK 2 字符/token。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextVolume {
    pub(crate) chars: usize,
    pub(crate) cjk: usize,
}

impl TextVolume {
    pub(crate) fn of(text: &str) -> Self {
        let mut volume = Self::default();
        volume.push(text);
        volume
    }

    pub(crate) fn push(&mut self, text: &str) {
        for ch in text.chars() {
            self.chars += 1;
            if is_cjk_char(ch) {
                self.cjk += 1;
            }
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.chars = self.chars.saturating_add(other.chars);
        self.cjk = self.cjk.saturating_add(other.cjk);
    }

    /// 保守 token 估计：两侧都向上取整（宁可高估剩余体积，也不拿 400 赌）。
    pub(crate) fn tokens(self) -> u64 {
        let ascii = self.chars.saturating_sub(self.cjk) as u64;
        let cjk = self.cjk as u64;
        ascii.div_ceil(APPEND_ONLY_CHARS_PER_TOKEN as u64).saturating_add(cjk.div_ceil(2))
    }
}

/// CJK 感知的保守 token 估计器：ASCII 4 字符/token、CJK 2 字符/token。
///
/// 生产路径用 [`TextVolume::tokens`]（同一口径，只是输入已经是计数）；这个
/// 文本入口保留给单测直接钉住估计器行为，同时作为 `tokens::count_tokens_exact`
/// 在 BPE 词表初始化失败时的**平滑降级**（M1，2026-12-08）。
pub(crate) fn estimate_tokens_cjk_aware(text: &str) -> u64 {
    TextVolume::of(text).tokens()
}

pub(crate) fn compact_append_only_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| log::is_truthy(&std::env::var(APPEND_ONLY_ENV).unwrap_or_default()))
}

// ── 默认严格 Append-Only 冻结前缀（Batch 2B）────────────────────────
//
// 默认关闭中途 `Compact::Elide` / `ElideCold` / 旧滚动折叠：上下文达到真正高水位
// （>= 0.82）之前一个字节都不动历史；到高水位或 400 超限时才做一次干净的
// `Summarize` / `Force` 摘要压缩，开启下一段冻结前缀。
// `LUNAC_MIDTURN_ELIDE=1` 兼容回退旧行为（老单测 / 排障）。
pub(crate) const MIDTURN_ELIDE_ENV: &str = "LUNAC_MIDTURN_ELIDE";

pub(crate) const MIDTURN_SUMMARIZE_WATERLINE: f64 = 0.82;

pub(crate) fn midturn_elide_requested(raw: Option<&str>) -> bool {
    raw.map(log::is_truthy).unwrap_or(false)
}

pub(crate) fn midturn_elide_enabled() -> bool {
    midturn_elide_requested(std::env::var(MIDTURN_ELIDE_ENV).ok().as_deref())
}

/// append-only 的**回落判据**：保守折算后仍会顶到预算 ⇒ 必须丢整条（否则下一请求直接 400）。
///
/// `measured_tokens == 0`（体积未知）⇒ 同样回落：宁可少省一次，也不拿 400 赌。
pub(crate) fn append_only_must_drop(measured_tokens: u64, elided_chars: usize) -> bool {
    if measured_tokens == 0 {
        return true;
    }
    let freed = (elided_chars / APPEND_ONLY_CHARS_PER_TOKEN) as u64;
    measured_tokens.saturating_sub(freed) >= max_context_tokens()
}
