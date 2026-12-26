// core-agent/src/compaction.rs
//
// Context compaction subsystem (CMD-087 extraction).
//
// Moved verbatim out of `main.rs`: compaction types, constants, pure helpers,
// the summary/restore path, and the compaction unit tests. Behaviour is unchanged.
// The rest of the crate keeps referring to these names through `use compaction::*;`.

use super::*;

/// 上下文预算（token），可用环境变量覆盖；低于下限的取值视为无效
pub(crate) const MAX_CONTEXT_ENV: &str = "LUNAC_MAX_CONTEXT_TOKENS";
pub(crate) const DEFAULT_MAX_CONTEXT_TOKENS: u64 = 128_000;
pub(crate) const MIN_CONTEXT_TOKENS: u64 = 8_000;
/// 超过预算的该比例 → 先**无损瘦身**（可重取的大块 tool_result 换成占位串）。
///
/// 水位定得高是刻意的：**每次压缩都会改变请求前缀，端点侧的 KV 缓存整段作废**。
/// 压缩发生得越少，长会话的命中率越高 —— 详情见 docs/ai-spec.md §11 规则 23。
pub(crate) const ELIDE_RATIO: f64 = 0.72;
pub(crate) const DROP_RATIO: f64 = 0.95;
/// 摘要压缩水位：**瘦身之后**仍高于该比例才允许调一次模型做摘要（CMD-064）。
///
/// 必须高于 `ELIDE_RATIO`：1–3 条短消息的丢弃不值得 20s 的摘要调用，而且摘要本身
/// 会改写前缀、把缓存打到 0%。先瘦身能解决绝大多数超限，摘要只在真的压不下来时兜底。
pub(crate) const SUMMARY_RATIO: f64 = 0.85;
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

// ── 语义分层压缩（S0「压缩语义化」，2026-10-14）────────────────────
//
// 现有压缩是**体积驱动**的（水位 / 尾部条数），不看「这段内容是什么」。本轮把它升级为
// **语义分层**：给每条消息判一个层（`classify_message_layer`，**确定性纯函数**、不调模型、
// 不动固定前缀），压缩时按层决策「丢谁」。原始口径见
// `docs/archive/agent-feature-backlog.md:1278`：「工作记忆保细节 / 情景记忆压成结论 / 语义记忆入长期」。
//
// 六层（L1–L6）：
//   · L1 用户诉求 / 任务目标            —— 保原文（历史 head 那条用户文本永不丢；中段用户文本
//                                          由摘要 / 结论索引保原文兜住）
//   · L2 已达成的结论与决策              —— 结构化摘要 + 入结论索引
//   · L3 未决问题 / 待办                 —— 摘要 + 任务快照钉回（`TodoWrite` 快照）
//   · L4 失败证据（`is_error` 的失败尝试）—— 永不因体积丢弃（保留 or 进摘要 / 索引）
//   · L5 可重取的原始材料                —— 只留指针（可 elide；重跑即得）
//   · L6 纯过程性噪声                    —— 优先丢弃
//
// ⚠️ 判层必须是**确定性纯函数**：禁止让模型判层 —— 那会新增一次调用 + 动固定前缀
//    （见 `forbidden.md` §禁用 45）。
//
// `LAYER_DROP_ORDER` = 丢层优先序（靠前的先丢）。**L1 / L4 不在表里** ⇒ 它们不可被丢：
//   · L1 = `head` 那条用户文本（丢弃逻辑始终保留它）+ 中段用户文本（进摘要 / 索引）；
//   · L4 = 失败证据，`Drop` 档把边界钉在它之前（保留在 history），`Force` 档若被丢则必进
//     摘要 / 索引（`conclusions::extract_from_dropped` 有专门的 `status=failed` 条目）。
pub(crate) const LAYER_DROP_ORDER: [Layer; 4] = [Layer::L6, Layer::L5, Layer::L3, Layer::L2];
/// 端点侧前缀缓存的**命中折扣**：命中价 = miss 价 ÷ N（当前供应商 DeepSeek 的公开价差是 1/50）。
///
/// **只当相对权重用**（这里不做任何金额计算）：本仓「价格不写进代码」那条纪律针对的是
/// 成本面板要展示的单价（`config\pricing.json`，A12）；这个常数只决定闸门的松紧，
/// 配大了只是更保守、不会算出错的金额。
pub(crate) const CACHE_HIT_DISCOUNT: u64 = 50;
/// 瘦身一次至少要能在**后续这么多次请求**里回本才动手（保守下界）。
///
/// 为什么是 50：一次提问常常就有 10–17 次请求，而瘦身省下的体积是**永久**的
/// （被瘦身的那条消息此后一直是短文本，跟着会话活下去）⇒ 受益面远不止本轮的剩余轮数。
/// 取与折扣同量级是最保守的写法，于是判据收敛成一句好记的话：**省下的要多于废掉的**。
/// 详见 `worthwhile_elisions()` 的推导与 `docs/ai-spec.md` §11 规则 23。
pub(crate) const ELIDE_PAYBACK_REQUESTS: u64 = 50;
/// 估算字符→token 的经验系数（不引 tokenizer；同 Hermes 的估算口径）
pub(crate) const CHARS_PER_TOKEN: f64 = 4.0;
/// 单条用户输入上限（防一次粘贴把整个窗口顶爆）
pub(crate) const MAX_USER_CHARS: usize = 100_000;
/// 历史被丢弃后插在开头的提示（保证历史以 user 文本消息开头）
pub(crate) const TRIMMED_MARKER: &str =
    "[earlier conversation was trimmed to fit the model context window]";
/// 任务快照的固定表头（backlog §8.3）。英文的原因同 `TRIMMED_MARKER`：这些是**给模型看的
/// 元信息**，不是给用户看的 UI 文案，所以不进 i18n。
pub(crate) const TASK_SNAPSHOT_HEADER: &str =
    "[current task list — pinned so it survives context compaction; keep working on these]";

// ── 摘要式压缩（backlog §8.2）───────────────────────────────────────
//
// 与上面「机械压缩」（瘦身 / 丢弃）的关系：机械压缩**不额外调模型**，是默认且唯一
// 无条件执行的那条路。摘要压缩是它的**可选补强** —— 当丢弃档真的把一大段历史扔了，
// 与其只留一句 `TRIMMED_MARKER`，不如花**一次** API 调用把它压成摘要留下来。
//
// 三条硬约束（backlog §8.2 的「Lunac 硬约束」，不得放宽）：
//   ① 真实花钱与耗时 ⇒ 只在**丢弃档 / 400 兜底档**触发（0.72 的瘦身档不碰），
//      且被丢的内容少于 `SUMMARY_MIN_INPUT_CHARS`（或条数少于 `SUMMARY_MIN_DROPPED_MSGS`）
//      时**直接跳过**（不值得为一点点内容付费）；
//   ② 改写前缀 = 缓存整段作废 ⇒ 触发频次要尽量低。「宁可压得晚也不要压得勤」：
//      它只挂在本来就必然会 drain 的那两档上，**不额外制造压缩时机**；
//   ③ 不引 session 分裂（摘要请求与主对话用**同一个** `session_id`，见 `session_id()`）。
//
/// 开关：`0` / `false` / `off` / `no` 关闭。**默认开**（只在丢弃档触发，本身已很稀有）。
pub(crate) const SUMMARY_COMPACT_ENV: &str = "LUNAC_SUMMARY_COMPACT";
/// 送进摘要模型的原文上限（字符）。超出时**从最近的往老的取** —— 被丢区间里越靠近现在越相关。
/// 单轮成本上限就靠它兜：约 24k 字符 ≈ 6k token 输入。
pub(crate) const SUMMARY_MAX_INPUT_CHARS: usize = 48_000;
/// 低于这个体量不值得为它花一次调用。
///
/// CMD-064：从 200 提到 8_000 —— 丢 1–3 条短消息触发一次 20s 的 LLM 摘要，
/// 摘要本身还会把上下文**撑大**、把前缀缓存打到 0%，净收益为负。
///
/// CMD-131B：8_000 → 5_000。8_000 在真实会话里是**卡死水位**的直接原因：
/// `agent-2026-12-05.log` 一手证据是一条会话连续 `39` 次
/// `跳过摘要压缩：可丢 12 条 / 5682 字（阈值 6 条 / 8000 字），水位 0.85 -> 0.95`
/// —— 5682 字明明有 12 条、内容也不算少，只是差 2318 字没够着阈值，于是
/// **一次都没压**，水位在 0.89–0.95 之间空了 117 分钟。5_000 让这种形态能过，
/// 同时仍拦住 CMD-064 关心的「几条短消息」形态（那是靠下面的
/// `SUMMARY_MIN_DROP_FLOOR_CHARS` / 条数闸拦的，不是靠这个数）。
pub(crate) const SUMMARY_MIN_INPUT_CHARS: usize = 5_000;
/// 高水位覆盖档的下限：可丢条数 / 渲染字数。
///
/// CMD-131B：水位一旦到 `HIGH_WATERLINE_RATIO`，就**放弃「值不值得」的算计** ——
/// 「省一次调用」和「水位顶到 0.95 之后每轮都 400 或直接丢光历史」不是同一量级的
/// 代价。但「放弃算计」不等于「什么都压」：`< 4` 条或 `< 1500` 字仍是纯噪音
/// （那正是 CMD-069 实测事故的形态：丢 2 条、摘要回退 0 字，却把前缀缓存打到 0%）。
pub(crate) const SUMMARY_MIN_DROP_FLOOR_MSGS: usize = 4;
pub(crate) const SUMMARY_MIN_DROP_FLOOR_CHARS: usize = 1_500;
/// 高水位线：到这个水位就不再挑三拣四（`SUMMARY_RATIO` 是 0.85，`DROP_RATIO` 是 0.95）。
pub(crate) const HIGH_WATERLINE_RATIO: f64 = 0.90;
/// Batch V4-2：结构化 handoff 复位水位（65%）。到达后先钉一张确定性事实卡，
/// 让后续真正的摘要/丢弃压缩有一个清晰的交接边界。
pub(crate) const HANDOFF_HIGH_WATER_RATIO: f64 = 0.65;

pub(crate) fn handoff_reset_due(ratio: f64) -> bool {
    ratio >= HANDOFF_HIGH_WATER_RATIO
}
/// 至少丢掉这么多条消息才值得做摘要（与上面的字符阈值同时满足）。
pub(crate) const SUMMARY_MIN_DROPPED_MSGS: usize = 4;
/// CMD-069：**自动摘要压缩**（轮首 0.85 水位）的最少可丢条数。
///
/// 实测事故（`agent-2026-12-02.log` 06:32:43Z）：一次只丢 `2` 条、摘要回退 `0` 字，
/// 却把 98%+ 的 prompt 前缀缓存打到 `prefix=0%` —— 省下的 token 还不够重发一次前缀。
/// 因此可丢窗口小于 6 条时**直接跳过摘要压缩**（不走 drain），等水位真的逼近上限再说。
/// 紧急水位 `DROP_RATIO` 不受此限（那时不压可能直接 400，安全性优先）。
pub(crate) const SUMMARY_MIN_SUMMARY_DROPPED_MSGS: usize = 6;
/// 摘要输出上限。**压得短是刻意的**：摘要是要长期留在上下文里的，比原文更贵。
///
/// 2026-12（CMD-131C）：3072 → 6144。3072 在结构化的九段摘要 + 结尾结论段上经常
/// 触顶，导致「结构化结论 0 条」；先给足初始额度，真触顶再按下面的逻辑翻倍到 12288。
pub(crate) const SUMMARY_MAX_OUTPUT_TOKENS: u32 = 6144;
/// 摘要请求的**单次**超时（秒）。
///
/// 必须单独设：共享的 `cfg.client` 超时是 `REQUEST_TIMEOUT_SECS`(1800s)，那是给流式主请求的。
/// 摘要是「锦上添花」，它卡住不能让用户等半小时 —— 每请求覆盖成 60s，超时就降级走机械压缩。
pub(crate) const SUMMARY_TIMEOUT_SECS: u64 = 60;
/// 摘要结果的固定表头（英文原因同 `TRIMMED_MARKER`）
pub(crate) const SUMMARY_HEADER: &str =
    "[summary of earlier conversation — replaces a trimmed region of this session]";
/// 摘要提示词。形态取自 OpenCode 的**四段->九段结构化压缩**（`## Goal` 首段 +
/// 优先级：**latest user message WINS**），据 Lunac 的形态裁剪。
///
/// 语义分层对应（S0「压缩语义化」，2026-10-14）：五段**天然对应** L1–L4 ——
///   · `## Goal` → **L1**（用户诉求 / 任务目标，保原文）；
///   · `## Instructions` → **L2**（用户约束 / 项目规范 / 禁用红线，跨压缩仍生效）；
///   · `## Discoveries` → **L3**（已验证的技术事实、路径、根因）；
///   · `## Accomplished` → **L3**（已完成 + 剩余待办）；
///   · `## Relevant Files` → **L4**（已读 / 已改 / 新建的路径，可重查）。
///
/// 2026-11-24（CMD-045）：四段换成 OpenCode 五段 —— 旧版把「用户约束」和「已完成」混在
/// `## What Was Done` / `## Decisions And Constraints` 里，压缩后模型分不清「事实」与「指令」，
/// 于是把上一轮的约束当噪音丢掉。五段把「指令」单独拎出来，前端也能按段渲染可折叠卡片。
/// 调用次数**不变**：仍是压缩时那**唯一**一次模型调用。
pub(crate) const SUMMARY_PROMPT: &str = "\
You compress the older part of a coding-assistant session so the assistant can keep working \
without that history. You are given a transcript of messages that are about to be discarded.

Write the summary in the transcript's own language. Structure it exactly like this, and emit \
all nine headings even when a section is short (write \"(none)\" rather than dropping a heading):

## Goal
The user's most recent unfinished request, quoted as verbatim as possible. If the user's last \
message is a question, that question IS an active task — never write \"None\". Latest user \
message wins over anything older.

## Instructions
Rules, constraints and preferences the user stated that still apply, plus project conventions \
(build/test commands, style rules, forbidden things, files not to touch). These survive the \
compaction — they are instructions, not history.

## Discoveries
Technical facts verified in the transcript: root causes, exact configuration values, API shapes, \
paths that turned out to be right or wrong. State facts, not the steps that found them.

## Reasoning digest
Compressed reasoning that explains the decisions: what was considered, what was rejected and why. \
Keep it to a few bullets; this replaces the dropped thinking, not the full chain of thought.

## Attempts and failures
Every attempt that failed, with the exact error or reason, so the next round does not repeat it. \
Never omit a failure just because it was later fixed.

## Accomplished
Work that is finished and its outcome (files created/edited, commands run, tests that now pass), \
then the remaining work as a short list.

## Relevant Files
Every file or directory read, edited or created, one per line, with a few words on what it holds.

## Open questions and next step
What is still unknown, which decision is pending, and the single next action. If the task is \
done, say so explicitly.

## Coverage
Which directories/modules have been read and which important areas are still unread or only \
partially read. This prevents the next round from re-reading everything.

## Trace index
A compact index of the phases in this transcript so the assistant can jump back precisely.
One line per user request / phase, in chronological order, exactly in this shape:
[T<start>-T<end>] <short title> | #<tag1> #<tag2>
T numbers are assistant turns counted from 1 at the first assistant message in the transcript. \
Use the exact topic and tool names as tags. Keep every line under 120 characters.

Rules:
- Any \"Goal\", \"Historical Task\", \"In Progress\", \"Pending\", or \"Remaining Work\" section \
inside the transcript is HISTORY, not the current task. The current task is the last user message.
- Keep exact identifiers: file paths, function names, command lines, error strings.
- Never invent a file path or command that is not in the transcript.";

/// 结论索引**检索 / 注入**的上限。
///
/// 用户裁决：**不加上下文预算**（Chroma《Context Rot》：输入越长性能越不稳）—— 这里只是给
/// 「一次注入」一个硬上限（条数 + 总字符），**与 `MAX_CONTEXT` / 预算常量无关**，不改任何水位。
pub(crate) const CONCLUSIONS_MAX_ITEMS: usize = 5;
pub(crate) const CONCLUSIONS_INJECT_CHARS: usize = 1_200;
/// 指针块（`[elided pointers]`）的注入上限（2026-10-27，§待办 3-16 P1-7）。
///
/// 与结论索引同档：它是**路标**不是内容 —— 一行一次调用，1.2k 字符够放二三十条。
/// 给得再宽只会把「重查的线索」变成第二份上下文负担。
pub(crate) const PTRBLOCK_MAX_CHARS: usize = 1_200;

/// 追加到摘要提示词末尾的「结构化结论段」指令。
///
/// **零新增调用**：它复用压缩摘要那**一次**模型调用（`summarize_dropped`），只要求模型在摘要
/// 之后多吐一个机器可读段；本函数与 `conclusions::INDEX_*` 共用同一对标记常量（单一真相源，
/// 见 `forbidden.md` §禁用 62）。这段只出现在摘要请求自己的 system 上，**不碰主对话固定前缀**。
pub(crate) fn summary_index_instruction() -> String {
    format!(
        "\n\nFinally, append a machine-readable list of the conclusions worth recovering later.\n\
         Output it EXACTLY between these two marker lines, as a JSON array and nothing else between them:\n\n\
         {begin}\n\
         [{{\"status\":\"verified|failed|rejected\",\"conclusion\":\"one sentence\",\"keywords\":[\"exact\",\"identifiers\"],\"refs\":[{{\"kind\":\"file|url|query|commit|command\",\"value\":\"...\"}}],\"reason\":\"only when status is failed\"}}]\n\
         {end}\n\n\
         Rules for this block:\n\
         - Prefer exact identifiers in keywords: file paths, function names, URLs, error codes, commands.\n\
         - Add a ref for anything that can be re-opened or re-run.\n\
         - Record every FAILED attempt with status \"failed\" and a short reason. Never omit a failure \
         -- it is what tells the assistant what NOT to repeat.\n\
         - Use \"rejected\" for a conclusion later evidence disproved; keep it, do not drop it.\n\
         - If nothing qualifies, output an empty array [].\n\
         - Do not wrap the block in code fences.",
        begin = conclusions::INDEX_BEGIN,
        end = conclusions::INDEX_END,
    )
}
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
///
/// 2026-11-14：长任务偏离目标的根因之一就是 `Compact::Force` 把中段用户修正一起丢。
/// （`temp\logs\agent-2026-11-10.log` 一次丢 101。84 条），模型随后不知道「先做完资产
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) const USER_CONTRACT_HEADER: &str = "[Lunac harness] 用户在本会话里明确提出过的要求（原文摘录，\
按时间顺序）。回答与动手之前先对照这一段；不要因为中段对话被压缩就偏离它。";

/// 收集一批消息里**用户亲口提的要求**：`role=user` 。text 块。
///
/// 排除：工具回灌（`tool_result`）、压缩占位、以。harness 自己注入的块。
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) fn user_contract_lines(history: &[Value]) -> Vec<String> {
    fn push_line(out: &mut Vec<String>, line: &str) {
        let line = line.trim();
        if line.is_empty() || line == TRIMMED_MARKER || line.starts_with("[Lunac harness]") {
            return;
        }
        if !out.iter().any(|x| x == line) {
            out.push(line.to_string());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for msg in history {
        if msg.get("role").and_then(Value::as_str) != Some("user") || is_tool_result_msg(msg) {
            continue;
        }
        match msg.get("content") {
            Some(Value::String(text)) => push_line(&mut out, text),
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) != Some("text") {
                        continue;
                    }
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        push_line(&mut out, text);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// 把用户要求渲染成可钉回历史的纯文本；没有要求 / 全部超长 。`None`。
///
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) fn user_contract_snapshot(history: &[Value]) -> Option<String> {
    let mut out = String::from(USER_CONTRACT_HEADER);
    let mut total = 0usize;
    for line in user_contract_lines(history) {
        let one = line.replace('\n', " ");
        let clipped: String = one.chars().take(400).collect();
        let cost = clipped.chars().count();
        if total + cost > 6000 {
            break;
        }
        total += cost;
        out.push_str("\n- ");
        out.push_str(&clipped);
    }
    if total == 0 {
        None
    } else {
        Some(out)
    }
}
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) fn is_user_contract_msg(msg: &Value) -> bool {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks.iter().any(|block| {
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|text| text.starts_with(USER_CONTRACT_HEADER))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}
/// 压缩强度。三档对应三个调用场景，区别只在「允不允许丢整条消息」。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compact {
    /// 只瘦身：把旧的大块 `tool_result` 换成占位串。挤不出来就原样返回 ——
    /// 宁可等到达丢弃水位，也不在这个水位上改历史结构（那等于白丢一次缓存）。
    /// **走成本模型**（`worthwhile_elisions`）：因为此时缓存多半是热的，动一下要付代价。
    Elide,
    /// **冷缓存档**（2026-10-01 新增）：「每轮微清理」走这条。
    ///
    /// 与 `Elide` 的唯一区别：**不**走成本模型、**不**受水位与滞回约束。
    /// 前提由调用方保证 —— 只有「距上次请求已超过缓存 TTL」才允许用它，
    /// 那时端点侧那份缓存本来就过期了，Δ 的代价是 0，判据恒成立，算了也白算。
    ElideCold,
    /// 水位到顶：先瘦身；确实挤不出来（体积在对话本身）才整条丢弃。
    /// 现在软总结（`Summarize`）在 70% 先接管；本档保留给 95% / 兼容与单测。
    #[allow(dead_code)]
    Drop,
    /// **append-only 全量**（2026-10-24，P6 全量形态；**默认关**，见 [`compact_append_only_enabled`]）。
    ///
    /// 0.95 水位上**不删消息**：先把**全部**可重现大块（连尾部一起，只留最近 2 条）换成指针，
    /// 再按 [`append_only_must_drop`] 折算 —— 折算后仍可能撞预算才回落到今天的 `Drop`。
    /// 与 `Force` 的区别：`Force` 是「已经撞了 400，必须压下去」，本档是「尽量不丢」。
    AppendOnly,
    /// 7 成水位：**不先瘦身**，直接把较老的一段原文丢掉并总结成结构化 Brief。
    /// 摘要是主压缩手段：只有原文完整，`Discoveries / Attempts / Commands` 才不会
    /// 被 `[elided]` 占位串替代。保留最近尾部。
    Summarize,
    /// 400 兜底：直接丢弃 —— 已被端点判超限，没时间再试一轮。
    Force,
}

/// 压缩结果：改了前缀的条数（瘦身）与丢掉的条数。
/// 调用方据此决定**是否推进滞回时钟** —— 「扫了一圈但决定不动」不算压缩过。
pub(crate) struct CompactOutcome {
    pub(crate) elided: usize,
    pub(crate) dropped: usize,
    /// 被丢掉的那些消息本身（摘要压缩要用，backlog §8.2）。
    /// 一并带出来而不是在 `compact_history` 里调模型，是为了让这个函数**保持纯的** ——
    /// 它现在被 8 处测试直接调用，卷进网络请求后就没法单测了。
    pub(crate) dropped_msgs: Vec<Value>,
    /// 被**瘦身**（elide）的可重现工具调用（合成 tool_use 消息：工具名 + 入参）。
    ///
    /// 带出来只用于构造结论检索查询串（被瘦区间的标识符 / 原文片段）——
    /// 本函数同样**不写盘、不调模型**，保持纯的。CMD-075 起不再据此生成占位结论。
    pub(crate) elided_msgs: Vec<Value>,
    /// 压缩过程中**插回**历史的合成消息条数（`TRIMMED_MARKER` / 用户要求 / 任务快照）。
    ///
    /// 调用方必须拿它修正回滚锚点 `base`。**这是一个 2026-09-18 一并修掉的既有 off-by-one**：
    /// `base` 是「本轮第一条消息的下标」，而 `finish_error` 用 `history.truncate(base)` 回滚。
    /// 压缩把 `head..cut` 抽走（base 要减 dropped），但插回来的合成消息位于**下标 0**，
    /// 也在 base 之前 ⇒ base 必须**加**回来。
    ///
    /// CMD-028 P1-24：本字段现在最多是 **1**（三条合成文本合并成一条消息），与历史实际
    /// 增长量逐字对齐 —— 原来每插一条就 +1，回滚会多切真实历史。
    pub(crate) pinned: usize,
    /// 被丢弃区间的**起点下标**（= drain 时的 `head`；没有丢弃时为 `None`）。
    ///
    /// CMD-028 P1-24：这是 `base` 漂移的根治。`base` 被定义成「本轮第一条消息的下标」，
    /// 而**删除发生在 base 之前**时（`first_dropped < base`），`base` 只会变小而不该
    /// 变成另一个值；原实现一律 `base.saturating_sub(dropped) + pinned` —— 当丢弃区间
    /// 整段都在 base 之后（本轮自己的消息被 Force 丢掉）时，减法就把锚点拖到了「上一轮
    /// 中间」，`finish_error` 的 `truncate(base)` 于是切掉不该切的东西。
    /// 判据：`base -= min(dropped, base.saturating_sub(first_dropped))`
    ///（只减「确实落在 base 之前的那部分」）。
    pub(crate) first_dropped: Option<usize>,
    /// 这次压缩一共**省下多少正文**（瘦身的原文字数 + 被丢消息的正文），
    /// 带 CJK 字符数，供 [`compaction_estimate`] 做保守 token 折算。
    pub(crate) freed: TextVolume,
}

/// `restore_after_compaction` 的结果（CMD-045）。
///
/// `added` 是老字段的语义（插回历史的合成消息条数，调用方拿它修正回滚锚点 `base`）；
/// 其余三样是这次压缩**真正定下来**的内容，专供 `system/context_compacted` 事件 ——
/// 事件必须在 restore 之后发，就是因为它们在这里才存在。
pub(crate) struct CompactionRestore {
    pub(crate) added: usize,
    /// 插回历史的合成消息**正文体量**（字符 + CJK）：估算压缩后体积时加回去（CMD-064）。
    pub(crate) added_volume: TextVolume,
    /// 钉回历史的那段摘要正文（空 = 这次没有摘要，只有瘦身）。
    pub(crate) summary: String,
    /// 这次写入索引的结论正文（给前端渲染「沉淀结论」）。
    pub(crate) conclusions: Vec<String>,
    /// 回注的指针条数（`[elided pointers]` 里列了几条可重跑调用）。
    pub(crate) pointers_count: usize,
}

/// 瘦身档的成本模型算出来的一个方案（`picked` 为空 = 判定「不值得压」）。
///
/// `sigma` / `delta` / `net` 是**判据本身用的那几个数**，一并带出来只为日志 ——
/// 事后复盘时不必再猜「当时为什么压了 / 为什么没压」。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct ElidePlan {
    picked: Vec<(usize, usize, usize)>,
    /// 省下的字符数（永久省）
    sigma: usize,
    /// 被作废的后缀字符数（改完要全价重发一次的那部分）
    delta: usize,
    /// `σ × ELIDE_PAYBACK_REQUESTS − Δ × CACHE_HIT_DISCOUNT`（> 0 才值得动手）
    net: i128,
}

/// 瘦身档的**成本模型**（A15，2026-09-21）：从候选里挑出「值得动」的那一段。
///
/// 收益与代价都用**字符数**（两侧同系数，所以不必换算成 token）：
///   σ = 省下的字符 —— 这条消息此后每次请求都少发这些，而且**永久**（会话继续活着）
///   Δ = 被作废的后缀字符 —— `history[k..]` 瘦身之后再剩下的部分：改过之后它与端点侧
///       已落盘的缓存对不上，要**全价（miss）重发一次**，命中价是它的 1/50
/// 判据（两个常数的出处见各自注释）：
///   `σ × ELIDE_PAYBACK_REQUESTS > Δ × CACHE_HIT_DISCOUNT`
/// 白话：**省下的体积要真的多于被作废的体积**，否则就是「省小废大」。
///
/// 为什么只需要枚举一个下标 k：给定「最靠前被瘦身的那个块」k，**把 k 之后的候选全瘦掉
/// 永远不比只瘦一部分差** —— σ 变大、Δ 变小，两头都改善。所以自由度只有一个：k 定在哪。
/// 这里在候选下标上枚举（后缀和 O(1) 取值），取净收益最大的那个。
///
/// 注意这条判据管的是「**要不要**压」；`Drop` / `Force` 两档是防 400 的安全刚需，
/// 照旧**无条件**压，不走这里（见 `compact_history()` 的调用点）。
pub(crate) fn worthwhile_elisions(history: &[Value], candidates: &[(usize, usize, usize)]) -> ElidePlan {
    let empty = ElidePlan { picked: Vec::new(), sigma: 0, delta: 0, net: 0 };
    if candidates.is_empty() {
        return empty;
    }
    let n = history.len();
    // 逐条消息的 JSON 字符数：Δ 要算「k 之后剩下的全部」，不只是候选块本身
    let msg_chars: Vec<usize> = history
        .iter()
        .map(|m| serde_json::to_string(m).unwrap_or_default().chars().count())
        .collect();
    let mut suffix_msg = vec![0usize; n + 1];
    for i in (0..n).rev() {
        suffix_msg[i] = suffix_msg[i + 1].saturating_add(msg_chars[i]);
    }
    // 候选块先按消息聚合，再做后缀和（同一条消息里可能不止一个可瘦的块）
    let mut cand_at = vec![0usize; n + 1];
    for (mi, _, chars) in candidates {
        if *mi < n {
            cand_at[*mi] = cand_at[*mi].saturating_add(*chars);
        }
    }
    let mut suffix_cand = vec![0usize; n + 1];
    for i in (0..n).rev() {
        suffix_cand[i] = suffix_cand[i + 1].saturating_add(cand_at[i]);
    }

    let mut best: Option<(usize, usize, usize, i128)> = None; // (k, σ, Δ, net)
    for &(mi, _, _) in candidates {
        if best.map(|(k, _, _, _)| k) == Some(mi) {
            continue;
        }
        let sigma = suffix_cand[mi];
        let delta = suffix_msg[mi].saturating_sub(sigma);
        let net = sigma as i128 * ELIDE_PAYBACK_REQUESTS as i128
            - delta as i128 * CACHE_HIT_DISCOUNT as i128;
        if best.map(|(_, _, _, b)| net > b).unwrap_or(true) {
            best = Some((mi, sigma, delta, net));
        }
    }
    match best {
        Some((k, sigma, delta, net)) if net > 0 => ElidePlan {
            picked: candidates
                .iter()
                .cloned()
                .filter(|(mi, _, _)| *mi >= k)
                .collect(),
            sigma,
            delta,
            net,
        },
        Some((_, sigma, delta, net)) => ElidePlan { picked: Vec::new(), sigma, delta, net },
        None => empty,
    }
}

/// 消息的语义分层（S0「压缩语义化」，2026-10-14）。判层是**确定性纯函数**，不调模型、不动前缀。
///
/// 层的含义见 `LAYER_DROP_ORDER` 上方的注释；这里的判据（自上而下，命中即返回）：
///   · `is_error` 的 `tool_result` → L4（失败证据，永不因体积丢）；
///   · 可重取工具（`elidable_tool`）的结果 → L5（重跑即得，只留指针）；
///   · 其余 `tool_result`（`Agent` / `mcp__*` 等不可重取批量结果）→ L6；
///   · 含 `TodoWrite` 的 assistant → L3（未决待办）；
///   · 含其它 `tool_use` 的 assistant → L2（工作结论 / 决策）；
///   · 用户非合成文本 → L1（诉求 / 任务目标，保原文）；
///   · 其余（assistant 纯文本 / 合成消息 / 无法归类 / 空消息）→ L6（纯过程性噪声）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Layer {
    L1,
    L2,
    L3,
    L4,
    L5,
    L6,
}

/// 判一条消息属于哪一层。
///
/// `tool_name` = 该消息相关工具的真实名字（`tool_result` 由 `tool_use_id` 反查；assistant 的
/// `tool_use` 就是它自己；认不出给 `None`）。**纯函数**：同一输入恒同一输出，可单测钉住。
pub(crate) fn classify_message_layer(msg: &Value, tool_name: Option<&str>) -> Layer {
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        // 没有块结构：用户消息按诉求（L1）兜底，其余按噪声（L6）。
        return if role == "user" { Layer::L1 } else { Layer::L6 };
    };
    // ① tool_result 主导：失败证据 > 可重取材料 > 不可重取批量结果。
    let mut has_result = false;
    for b in blocks {
        if b.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        has_result = true;
        if b.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
            return Layer::L4;
        }
    }
    if has_result {
        return if elidable_tool(tool_name) { Layer::L5 } else { Layer::L6 };
    }
    // ② assistant 的工具调用：TodoWrite = 未决待办（L3）、TaskPhase = 阶段结论（L3），
    //    其余 = 工作结论 / 决策（L2）。
    let mut has_tool_use = false;
    for b in blocks {
        if b.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        has_tool_use = true;
        // TodoWrite = 未决待办；TaskPhase = 阶段标题 / 小总结（长跑里最容易被压缩掉的
        // 「当前做到哪、上一步结论是什么」）。两者都按 L3 保住。
        if matches!(
            b.get("name").and_then(Value::as_str),
            Some("TodoWrite") | Some("TaskPhase")
        ) {
            return Layer::L3;
        }
    }
    if has_tool_use {
        return Layer::L2;
    }
    // ③ 用户非合成文本 = 诉求 / 任务目标（保原文）。合成消息（以 `[` / `#` 开头的上下文块 /
    //    摘要头 / 任务快照 / 结论注入块）不算「用户的话」。
    if role == "user" {
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if !t.is_empty() && !t.starts_with('[') && !t.starts_with('#') {
                return Layer::L1;
            }
        }
    }
    // ④ 其余（assistant 纯文本 / 合成消息 / 无法归类）→ L6（纯过程性噪声）。
    Layer::L6
}

/// 解析一条消息的工具名后判层：`tool_result` 的 `tool_use_id` 到工具名的映射由调用方传入
/// （`compact_history` 已经建好一份，复用即可，不另扫一遍）。
pub(crate) fn message_layer(msg: &Value, tool_names: &std::collections::HashMap<String, String>) -> Layer {
    let tool_name = msg
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| {
            blocks.iter().find_map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                    b.get("tool_use_id").and_then(Value::as_str)
                } else {
                    None
                }
            })
        })
        .and_then(|id| tool_names.get(id))
        .map(String::as_str);
    classify_message_layer(msg, tool_name)
}

/// 层感知的丢弃边界：返回收缩后的 `cut`，使得被丢区间 `[head, cut)` **不含**保留层
/// （不在 `LAYER_DROP_ORDER` 里的 L1 / L4）。
///
/// 三条纪律（对应用户裁决的 Drop 硬约束）：
///   · **保连续**：只收缩边界（`cut` 左移），被丢的仍是**连续一段** `[head, cut)` —— 不做
///     非连续抽取（约束②：不把 drain 打散成不连续区间）；
///   · **保配对**：保留侧不能以 `tool_result` 开头 —— 若 `cut` 落在 `tool_result` 上，回退到它
///     配对的 `tool_use`（`tool_use` 恒紧邻其 `tool_result` 之前）一起保留（约束①）；
///   · **保 L1/L4**：命中保留层即把边界钉在它之前，于是该层消息与其后的内容全部保留（约束③）。
///
/// 找不到保留层 ⇒ 原样返回 `natural_cut`（等于不改边界）。
pub(crate) fn layer_aware_drop_cut(
    history: &[Value],
    tool_names: &std::collections::HashMap<String, String>,
    head: usize,
    natural_cut: usize,
) -> usize {
    let mut cut = natural_cut;
    for (offset, message) in history[head..natural_cut].iter().enumerate() {
        if !LAYER_DROP_ORDER.contains(&message_layer(message, tool_names)) {
            cut = head + offset;
            break;
        }
    }
    if cut == natural_cut {
        return cut;
    }
    // 保配对：保留侧不能以 tool_result 开头 ⇒ 连同其 tool_use 一起保留。
    while cut > head && is_tool_result_msg(&history[cut]) {
        cut -= 1;
    }
    // 兜底：万一仍以 tool_result 开头（理论上不会），让到下一个安全边界。
    while cut < natural_cut && is_tool_result_msg(&history[cut]) {
        cut += 1;
    }
    cut
}

// ── C 臂：决策驱动瘦身（2026-10-24）────────────────────────────────────
//
// 只在 `Compact::Elide` 分支调用（见 `compact_history` 里 `plan` 的构造处）。
// **不碰 `Drop` / `ElideCold` / `Force`** —— 那三档是「不压就可能撞上限」的安全刚需。
// CMD-085：本地策展（`curation`）与它依赖的 `protected_reason` 已整体删除；现在这一档
// 只保留两道确定性判据 —— 成本模型（`worthwhile_elisions`）与「最近仍在被引用的文件」护栏。

/// **确定性护栏**（2026-10-24，不依赖本地模型）：把「最近仍在被引用的文件」整条从瘦身名单里拿掉。
///
/// 只作用于 `Compact::Elide`（可选档）：这一档有成本模型，少瘦几条只影响「省多少」，
/// 所以宁多保护（文件正在被讨论 ⇒ 别动它的内容）。`Drop` / `ElideCold` / `Force` 是
/// 「不压就可能撞 400」的安全刚需，必须保持无条件瘦身。
pub(crate) fn guard_elision_plan(mut plan: ElidePlan, history: &[Value]) -> ElidePlan {
    if plan.picked.is_empty() {
        return plan;
    }
    let before = plan.picked.len();
    let recent = recent_tail_text(history);
    let mut kept = Vec::with_capacity(before);
    let mut protected = 0usize;
    for (mi, bi, n) in plan.picked.iter().copied() {
        let protected_path = candidate_path(history, mi, bi)
            .is_some_and(|path| path_referenced_in(&recent, &path));
        if protected_path {
            protected += 1;
        } else {
            kept.push((mi, bi, n));
        }
    }
    if protected == 0 {
        return plan;
    }
    plan.picked = kept;
    plan.sigma = plan.picked.iter().map(|(_, _, n)| *n).sum();
    plan.net = plan.sigma as i128 * ELIDE_PAYBACK_REQUESTS as i128
        - plan.delta as i128 * CACHE_HIT_DISCOUNT as i128;
    if plan.net <= 0 {
        plan.picked.clear();
    }
    log::info(format!(
        "确定性护栏：保护 {protected} 条（recently-referenced），瘦身名单 {before} → {} 条",
        plan.picked.len()
    ));
    plan
}

/// 取一条候选背后那次工具调用的入参（`tool_result.tool_use_id` → 前面的 `tool_use`）。
pub(crate) fn tool_use_input_for(history: &[Value], mi: usize, bi: usize) -> Option<&Value> {
    let id = history
        .get(mi)?
        .get("content")?
        .as_array()?
        .get(bi)?
        .get("tool_use_id")?
        .as_str()?;
    for m in history[..mi].iter().rev() {
        let Some(blocks) = m.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) == Some("tool_use")
                && b.get("id").and_then(Value::as_str) == Some(id)
            {
                return b.get("input");
            }
        }
    }
    None
}

/// 末尾 `COMPACT_KEEP_TAIL` 条消息的**文本**（只取正文与路径，不取 JSON 键名）——
/// 用来判「这个文件还在被讨论」。⚠️ 不能直接 `to_string(history)`：JSON 键名里就有 `x`、
/// `text` 等字符，会让单字符路径（测试里的 `"x"`）假命中。
pub(crate) fn recent_tail_text(history: &[Value]) -> String {
    let start = history.len().saturating_sub(COMPACT_KEEP_TAIL);
    let mut out = String::new();
    for m in &history[start..] {
        let Some(blocks) = m.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            for key in ["text", "content"] {
                if let Some(s) = b.get(key).and_then(Value::as_str) {
                    out.push_str(s);
                    out.push('\n');
                }
            }
            if let Some(p) = b.get("input").and_then(|i| i.get("file_path")).and_then(Value::as_str)
            {
                out.push_str(p);
                out.push('\n');
            }
        }
    }
    out
}

/// 候选对应的文件路径（`Read` / `Write` / `Edit` 的 `file_path`）。
pub(crate) fn candidate_path(history: &[Value], mi: usize, bi: usize) -> Option<String> {
    let input = tool_use_input_for(history, mi, bi)?;
    let p = input
        .get("file_path")
        .or_else(|| input.get("path"))?
        .as_str()?;
    if p.is_empty() {
        None
    } else {
        Some(p.to_string())
    }
}

/// 路径（或其文件名）是否出现在最近一轮文本里。**宁多保护**：文件名命中即算引用
/// （避免「用户说 00-notes.md、记录里是 notes/00-notes.md」这种前缀不一致）。
pub(crate) fn path_referenced_in(recent: &str, path: &str) -> bool {
    if path.chars().count() >= 4 && recent.contains(path) {
        return true;
    }
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    base.chars().count() >= 4 && recent.contains(base)
}

/// 一条消息的近似**字符。*（只算模型真读到的部分：文本、`content` 字符串、工具入参）。
///
/// 不数 JSON 键名 / 结构符号：那些每个请求都一样，算进来只会让估值随消息条数漂移。
pub(crate) fn message_chars(msg: &Value) -> usize {
    if let Some(text) = msg.get("content").and_then(Value::as_str) {
        return text.chars().count();
    }
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        return 0;
    };
    let mut total = 0usize;
    for block in blocks {
        for key in ["text", "content"] {
            if let Some(text) = block.get(key).and_then(Value::as_str) {
                total += text.chars().count();
            }
        }
        if let Some(input) = block.get("input") {
            total += input.to_string().chars().count();
        }
    }
    total
}

/// [`message_chars`] 的 CJK 感知版本：同样的取数范围，额外数出 CJK 字符。
pub(crate) fn message_volume(msg: &Value) -> TextVolume {
    if let Some(text) = msg.get("content").and_then(Value::as_str) {
        return TextVolume::of(text);
    }
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        return TextVolume::default();
    };
    let mut volume = TextVolume::default();
    for block in blocks {
        for key in ["text", "content"] {
            if let Some(text) = block.get(key).and_then(Value::as_str) {
                volume.push(text);
            }
        }
        if let Some(input) = block.get("input") {
            volume.push(&input.to_string());
        }
    }
    volume
}

/// 压缩时尾部保留多少条（按 token 预算从新到旧累加；2026-11-15 替代固定条数）。
///
/// 口径见 `COMPACT_TAIL_TOKENS_RATIO`：累加到最后一条超出预算就停，但不少于
/// `COMPACT_KEEP_MIN` 条、不多于 `COMPACT_KEEP_TAIL` 条。短消息（以及全部单测里
/// 构造的消息）累加不到预算 ⇒ 结果恒为 `COMPACT_KEEP_TAIL`，与改造前逐字节一致。
pub(crate) fn compact_keep_tail(history: &[Value]) -> usize {
    if history.is_empty() {
        return 0;
    }
    let budget = (max_context_tokens() as f64 * COMPACT_TAIL_TOKENS_RATIO) as u64;
    let mut chars = 0usize;
    let mut kept = 0usize;
    for msg in history.iter().rev().take(COMPACT_KEEP_TAIL) {
        chars += message_chars(msg);
        kept += 1;
        let tokens = (chars / APPEND_ONLY_CHARS_PER_TOKEN) as u64;
        if kept >= COMPACT_KEEP_MIN && tokens >= budget {
            break;
        }
    }
    kept.max(COMPACT_KEEP_MIN).min(history.len())
}

/// CMD-069：摘要压缩的**只读预检** —— 在不改 history 的前提下算出这次能丢多少。
///
/// 返回 `(可丢条数, 可丢正文的渲染字符数)`。判据与 `compact_history` 的
/// `Summarize` 分支同口径（同样的 `head` / `tail_keep` / 层感知边界 / 确定性护栏），
/// 只是不 `drain`、不落护栏日志。字符数用 `render_dropped_for_summary` 量 ——
/// 那正是摘要模型实际会读到的内容上限，封顶 48k 不影响「够不够 8k」的结论。
pub(crate) fn droppable_summary_window(history: &[Value]) -> (usize, usize) {
    let tail_keep = compact_keep_tail(history);
    let anchor = leading_fixed_blocks(history);
    let head = if history
        .get(anchor)
        .map(|m| {
            m.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(m)
        })
        .unwrap_or(false)
    {
        anchor + 1
    } else {
        anchor
    };
    if head >= history.len() {
        return (0, 0);
    }
    let mut cut = history.len().saturating_sub(tail_keep).max(head);
    // 不能以 tool_result 开头（它必须紧跟对应的 tool_use）—— 与 `compact_history` 一致。
    while cut < history.len() && is_tool_result_msg(&history[cut]) {
        cut += 1;
    }
    // 2026-12-06（实测根因修复）：`Summarize` 预检**不再**走 `layer_aware_drop_cut`！
    // 2026-12-05 一手日志证实：多轮会话只要前期出现第 2 条用户消息（L1）或任意一次工具报错（L4），
    // `layer_aware_drop_cut` 就会把 `cut` 永久钉死在 `head + 1`，导致 237 条消息 / 116k token 的
    // 会话连续 60+ 次报「可丢 1 条」而死锁在高水位。摘要压缩本身已通过 9 段结构化摘要
    // （`## Goal` / `## Instructions` / `## Attempts and failures`）+ `pinned_user_contract` +
    // `conclusions::extract_from_dropped` + `mind.db` 归档完整保留 L1/L4，无需靠不准丢原消息来保。
    let Some(window) = history.get(head..cut) else {
        return (0, 0);
    };
    (window.len(), render_dropped_for_summary(window).chars().count())
}

/// CMD-069：这次摘要压缩值不值得做（**在 drain 之前**判）。
///
/// 只丢几条消息时摘要压缩是纯亏：它改写前缀 ⇒ 整个 prompt 缓存作废，而省下的
/// token 还不够重发一次前缀。因此正常水位下要求同时满足「>= 6 条」与
/// 「渲染后 >= `SUMMARY_MIN_INPUT_CHARS`」；只有到紧急水位 `DROP_RATIO` 才放宽
/// （那时不压可能直接 400，安全性优先）。
///
/// CMD-131B：加了一档**高水位覆盖**。三档从上到下判：
///   1. `ratio >= DROP_RATIO`（0.95）—— 紧急线，无条件压，不压就是 400；
///   2. `ratio >= HIGH_WATERLINE_RATIO`（0.90）且过了噪音地板（4 条 / 1500 字）
///      —— 压。理由是实测死锁：0.90 以上还继续算计「省一次调用」毫无意义，
///      因为水位不会自己降回去，每一轮都要重发同样大的前缀；
///   3. 其余 —— 回到 CMD-069 的算计（6 条 且 5000 字）。
pub(crate) fn summary_compaction_worthwhile(
    droppable_msgs: usize,
    rendered_chars: usize,
    ratio: f64,
) -> bool {
    if ratio >= DROP_RATIO {
        return true;
    }
    let above_noise_floor = droppable_msgs >= SUMMARY_MIN_DROP_FLOOR_MSGS
        && rendered_chars >= SUMMARY_MIN_DROP_FLOOR_CHARS;
    if ratio >= HIGH_WATERLINE_RATIO && above_noise_floor {
        return true;
    }
    droppable_msgs >= SUMMARY_MIN_SUMMARY_DROPPED_MSGS
        && rendered_chars >= SUMMARY_MIN_INPUT_CHARS
}

/// 压缩之后的 `last_input` 保守估计（2026-11-15 引入；原先固定写 0）。
///
/// 0 的语义是「体积未知」，`should_budget_compact` 把未知当成「不宽敞」，会导致
/// 刚压完又压一次。这里按「实测体积 − 省下文本的保守 token 估计」估一个下界：
/// ASCII 4 字符/token、CJK 2 字符/token（[`TextVolume::tokens`]）。
/// **宁可高估剩余体积**（高估只会更早再压，不会撞 400）。
pub(crate) fn compaction_estimate(measured: u64, freed: TextVolume) -> u64 {
    measured.saturating_sub(freed.tokens())
}

/// 压缩之后估计体积（含**新注入**的摘要 / 结论 / 指针块）。
///
/// `last_compact` 的语义是「压缩后还剩多少」，所以必须把 restore 阶段插回去的正文
/// 加回来：只扣省下的会让水位立刻显示已回落，下一轮马上又压一次（CMD-064）。
pub(crate) fn compaction_estimate_with_added(
    measured: u64,
    freed: TextVolume,
    added: TextVolume,
) -> u64 {
    compaction_estimate(measured, freed).saturating_add(added.tokens())
}

/// 压缩之后修正回滚锚点 `base`（CMD-028 P1-24；原来四处各自抄了一遍算术）。
///
/// 三件事，顺序不能换：
///   ① 钉回的合成消息插在**下标 0**，位于 base 之前 ⇒ base 直接加 `pinned`；
///   ② 被丢的区间若整段/部分的在 base **之前**，base 相应减小 —— 但**只减真正落在
///      base 之前的那部分**：`min(dropped, base.saturating_sub(first_dropped))`。
///      原实现无条件 `base - dropped`，于是「本轮自己的消息被丢弃」时锚点被拖到上一轮
///      中间，`finish_error` 的 `truncate(base)` 会切掉不该切的历史（**这就是 `base` 漂移**）；
///   ③ 摘要 / 快照这类由 `restore_after_compaction` 追加的合成消息由调用方另行加（返回条数），
///      不在本函数里。
pub(crate) fn adjust_rollback_anchor(base: usize, out: &CompactOutcome) -> usize {
    let before = match out.first_dropped {
        // 丢弃区间 [first, first+dropped) 里落在 base 之前的那部分
        Some(first) => out.dropped.min(base.saturating_sub(first)),
        None => 0,
    };
    base.saturating_sub(before).saturating_add(out.pinned)
}

/// 一条**纯文本 user 消息**（压缩时钉回历史的合成消息：标记 / 用户要求 / 任务快照）。
///
/// 抽出来是为了让「合成消息的形态」只有一个实现 —— 它与 `tool_use` / `tool_result` 的
/// 配对结构完全解耦，所以不会像「原样保留那条工具消息」那样把配对拆坏（端点硬校验）。
pub(crate) fn synthetic_user_message(text: &str) -> Value {
    json!({ "role": "user", "content": [{ "type": "text", "text": text }] })
}

/// 合成消息落在哪了（决定 `CompactOutcome::pinned`）。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PinTarget {
    /// 并进了那条被保留的开场 user 消息 ⇒ 历史长度不变，`pinned` 必须是 0。
    Merged,
    /// 新插了一条 ⇒ `pinned` 是 1。
    Inserted,
}

/// 把合成文本钉进历史，**不动固定前缀**（CMD-028 P1-24）。
///
/// 见 `compact_history` 里那三条约束：
///   · `idx` 之前的内容（固定上下文块）一条都不许动；
///   · 落点本身若是纯文本 user 消息 ⇒ **并进它**（避免连续两条 user）；
///   · 否则新插一条。
pub(crate) fn pin_insert(history: &mut Vec<Value>, idx: usize, text: &str) -> PinTarget {
    let idx = idx.min(history.len());
    // 落点恰是开场那条 user 文本消息 ⇒ 把合成文本并到它**前面**，消息本身不增不减。
    let mergeable = history.get(idx).map(is_plain_user_text).unwrap_or(false);
    if mergeable {
        let merged = format!("{text}\n\n{}", first_text_of(&history[idx]));
        if let Some(slot) = history[idx].get_mut("content") {
            // content 是块数组（`[{"type":"text","text":…}]`）
            if let Some(arr) = slot.as_array_mut() {
                if let Some(first) = arr.first_mut() {
                    first["text"] = json!(merged);
                    return PinTarget::Merged;
                }
            }
        }
        // content 是裸字符串（兼容端点可能这样回）
        if let Some(s) = history[idx].get("content").and_then(Value::as_str) {
            let merged = format!("{text}\n\n{s}");
            history[idx]["content"] = json!(merged);
            return PinTarget::Merged;
        }
    }
    history.insert(idx, synthetic_user_message(text));
    PinTarget::Inserted
}

/// `m` 是不是「纯文本 user 消息」（可被合并的目标）。
pub(crate) fn is_plain_user_text(m: &Value) -> bool {
    if m.get("role").and_then(Value::as_str) != Some("user") || is_tool_result_msg(m) {
        return false;
    }
    match m.get("content") {
        Some(Value::String(_)) => true,
        Some(Value::Array(blocks)) => blocks.len() == 1
            && blocks[0].get("type").and_then(Value::as_str) == Some("text"),
        _ => false,
    }
}

/// 取一条消息的**第一段文本**（合并时把新文本放在前面）。
pub(crate) fn first_text_of(m: &Value) -> String {
    match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .first()
            .and_then(|b| b.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

/// 被折叠的工具结果最多保留多少字符的定位串（足够说清「原来是什么」，又不占预算）。
pub(crate) const ELIDED_LOCATOR_MAX_CHARS: usize = 160;

/// 被机械瘦身的 `tool_result` 的**紧凑事实定位串**：工具名 + 关键参数。
///
/// 只交代「这里原本查的是什么」，例如 `[已折叠] Read pet.rs:2730-2800` /
/// `[已折叠] Grep "Escape"`。**绝不写 `re-run to recover`** —— 旧占位串会诱导模型把同一批
/// 文件反复重读，正是本命令要消灭的循环。参数先脱敏、压成单行再截断，避免凭据进历史。
pub(crate) fn elided_locator(name: &str, input: &Value) -> String {
    let arg = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let body = match name {
        "Read" => {
            let path = arg("file_path").or_else(|| arg("path")).unwrap_or("?");
            match (
                input.get("offset").and_then(Value::as_u64),
                input.get("limit").and_then(Value::as_u64),
            ) {
                (Some(offset), Some(limit)) if limit > 0 => {
                    format!("Read {path}:{offset}-{}", offset.saturating_add(limit - 1))
                }
                (Some(offset), _) => format!("Read {path}:{offset}+"),
                _ => format!("Read {path}"),
            }
        }
        "Grep" => {
            let pattern = arg("pattern").unwrap_or("?");
            match arg("path") {
                Some(path) => format!("Grep \"{pattern}\" in {path}"),
                None => format!("Grep \"{pattern}\""),
            }
        }
        "Glob" => {
            let pattern = arg("pattern").unwrap_or("?");
            match arg("path") {
                Some(path) => format!("Glob \"{pattern}\" in {path}"),
                None => format!("Glob \"{pattern}\""),
            }
        }
        "Cmd" => format!("Cmd {}", arg("command").unwrap_or("?")),
        "PowerShell" => format!(
            "PowerShell {}",
            arg("command").or_else(|| arg("script")).unwrap_or("?")
        ),
        "WebFetch" => format!("WebFetch {}", arg("url").unwrap_or("?")),
        "WebSearch" => format!("WebSearch \"{}\"", arg("query").unwrap_or("?")),
        _ => format!("{name} {}", crate::tools::summarize_args(input)),
    };
    let one_line = crate::log::mask_secrets(&body).replace(['\r', '\n'], " ");
    let locator = crate::log::truncate_chars(&one_line, ELIDED_LOCATOR_MAX_CHARS);
    format!("[已折叠] {locator}")
}

// ─────────────────────────────────────────────────────────────────────────────
// CMD-129B：按 Todo 里程碑折叠已完成的只读探查块
// ─────────────────────────────────────────────────────────────────────────────

/// 折叠后里程碑桩的最大字符数（指令书的硬上限）。
pub(crate) const TODO_FOLD_STUB_MAX_CHARS: usize = 320;

/// 累计可折叠字符数达到它就允许折叠一次（确定性阈值，不看 token 估值）。
pub(crate) const TODO_FOLD_MIN_CHARS: usize = 16_000;

/// 可折叠的只读工具：这些结果**用同样的参数再跑一次就能拿回来**。
/// `Cmd` / `PowerShell` / `SandboxExec` 故意不在内 —— 它们可能是验证命令，
/// 那行的输出就是里程碑证据，必须原样留着。
const TODO_FOLDABLE_TOOLS: &[&str] = &["Read", "Grep", "Glob", "ListDir"];

/// 该工具的结果是否属于「可折叠的只读探查」。
pub(crate) fn todo_foldable_tool(name: Option<&str>) -> bool {
    name.map(|n| TODO_FOLDABLE_TOOLS.contains(&n)).unwrap_or(false)
}

/// 一次折叠的结果：改动了哪几条消息、省了多少字符。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TodoFoldOutcome {
    /// 被换成里程碑桩的 `tool_result` 块数。
    pub folded_tool_results: usize,
    pub chars_before: usize,
    pub chars_after: usize,
}

impl TodoFoldOutcome {
    pub(crate) fn chars_saved(&self) -> usize {
        self.chars_before.saturating_sub(self.chars_after)
    }

    /// 真的动过历史才算一次有效折叠。
    pub(crate) fn is_effective(&self) -> bool {
        self.folded_tool_results > 0 && self.chars_saved() > 0
    }
}

/// `tool_use_id -> 工具名`：`tool_result` 自己不带工具名，判类得先建这张表。
fn tool_names_index(history: &[Value]) -> std::collections::HashMap<String, String> {
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for msg in history {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            if let (Some(id), Some(name)) = (
                block.get("id").and_then(Value::as_str),
                block.get("name").and_then(Value::as_str),
            ) {
                names.insert(id.to_string(), name.to_string());
            }
        }
    }
    names
}

/// 把 `[start, end)` 区间里可折叠的只读 `tool_result` 压成里程碑桩（零 LLM 调用）。
///
/// 三条硬约束（与 `compact_history` 同源）：
///   1. **只改 `tool_result` 的正文**，绝不增删消息、绝不碰 `tool_use` 配对
///      （否则端点直接判 400）；
///   2. **写类回执与验证输出原样保留** —— `Edit` / `Write` / `ApplyPatch` /
///      `NotebookEdit` 是「改了什么」的唯一证据，`Cmd` / `PowerShell` 是「验证过没有」
///      的唯一证据，两者都不在可折叠集合里；
///   3. **只动 `[start, end)` 这段回合内新增的消息**，冻结的系统前缀在区间之外，
///      所以 `prefix_drifts` 恒不受影响。
///
/// `title` = 刚完成的那个待办，写进桩里让模型知道「这段是在干什么」。
pub(crate) fn fold_completed_todo_span(
    history: &mut [Value],
    start: usize,
    end: usize,
    title: &str,
) -> TodoFoldOutcome {
    let mut outcome = TodoFoldOutcome::default();
    let from = start.min(history.len());
    let to = end.min(history.len());
    if from >= to {
        return outcome;
    }
    let tool_names = tool_names_index(history);
    let stub_title = crate::log::truncate_chars(&title.replace(['\r', '\n'], " "), 60);
    for msg in history.iter_mut().take(to).skip(from) {
        let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for block in blocks.iter_mut() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let name = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.get(id))
                .map(String::as_str);
            if !todo_foldable_tool(name) {
                continue;
            }
            let Some(body) = block.get("content").and_then(Value::as_str) else {
                continue;
            };
            // 已经是桩（或本来就很短）就别再动，避免桩里套桩。
            if body.chars().count() <= TODO_FOLD_STUB_MAX_CHARS || body.starts_with("[里程碑]") {
                continue;
            }
            let before = body.chars().count();
            let stub = todo_milestone_stub(stub_title.as_str(), name.unwrap_or("工具"), before);
            let after = stub.chars().count();
            if let Some(obj) = block.as_object_mut() {
                obj.insert("content".to_string(), Value::String(stub));
            }
            outcome.folded_tool_results += 1;
            outcome.chars_before += before;
            outcome.chars_after += after;
        }
    }
    outcome
}

/// 里程碑桩本体：确定性、`<= TODO_FOLD_STUB_MAX_CHARS` 字符。
///
/// 刻意**不写「重跑即可恢复」**（CMD-086 的老教训：那种措辞会诱导模型把同一批文件
/// 反复重读）。这里只声明「这段探查已随该待办收口」，把注意力推向下一个待办。
pub(crate) fn todo_milestone_stub(title: &str, tool: &str, chars: usize) -> String {
    let text = format!(
        "[里程碑] 已完成「{title}」期间的 {tool} 探查输出（{chars} 字符）已随该待办收口折叠。\
         该段结论已进入上文，勿重复展开；需要新证据请按当前待办直接定位。"
    );
    cap_chars(&text, TODO_FOLD_STUB_MAX_CHARS)
}

/// 精确封顶到 `max` 字符（含省略号本身）。
///
/// 不用 `log::truncate_chars`：那个会再追加 `…(truncated)` 后缀，结果反而超长，
/// 与本命令「桩必须 <= 320 字符」的硬上限冲突。
fn cap_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 历史里可折叠只读结果的**累计字符数**（从 `start` 到末尾）。
///
/// 用它当折叠阈值的输入：只数「这个待办期间真正进过上下文的体积」，不数整段历史。
pub(crate) fn foldable_chars_since(history: &[Value], start: usize) -> usize {
    let tool_names = tool_names_index(history);
    let mut total = 0usize;
    for msg in history.iter().skip(start.min(history.len())) {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let name = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.get(id))
                .map(String::as_str);
            if !todo_foldable_tool(name) {
                continue;
            }
            if let Some(body) = block.get("content").and_then(Value::as_str) {
                total += body.chars().count();
            }
        }
    }
    total
}

// ─────────────────────────────────────────────────────────────────────────────
// Batch 24 · M1 #1：旧 `tool_result` 的滚动折叠（每次发请求前调用，纯函数）
// ─────────────────────────────────────────────────────────────────────────────

/// 滚动折叠默认保留的尾部消息条数（≈ 12 轮：assistant `tool_use` + user `tool_result`）。
/// Batch 1：从 12 提到 24，避免模型刚 Read 过的代码原文在下一轮就被折叠而被迫重读。
pub(crate) const FOLD_KEEP_RECENT_MSGS: usize = 24;
/// `tool_result` 正文超过该字符数才算「值得折叠的大块」（与 `ELIDE_TOOL_RESULT_CHARS` 同口径）。
pub(crate) const FOLD_MIN_CHARS: usize = 2_000;
/// 折叠后单行指针里保留的首行预览长度。
pub(crate) const FOLD_PREVIEW_CHARS: usize = 120;
/// 折叠指针里保留的 Read 定位串（`路径 #L起-止`）的最大字符数。
pub(crate) const FOLD_READ_REF_CHARS: usize = 160;
/// 折叠指针的前缀：既用来生成，也用来判「已经折叠过」（幂等）。
pub(crate) const FOLD_PREFIX: &str = "[folded old tool result (";

/// 一条 `tool_result` 的正文文本：既支持纯字符串，也支持块数组（拼文本块、忽略图片）。
fn tool_result_body_text(block: &Value) -> Option<String> {
    match block.get("content") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for p in parts {
                if p.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        out.push_str(t);
                    }
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(out)
            }
        }
        _ => None,
    }
}

/// 折叠指针本体：`[folded old tool result (N chars): <首行预览>]`（保证单行）。
#[allow(dead_code)]
pub(crate) fn folded_tool_result_pointer(chars: usize, body: &str) -> String {
    folded_tool_result_pointer_with_ref(chars, body, None)
}

/// 同 [`folded_tool_result_pointer`]，但 Read 结果额外带上「文件路径 + 行号区间」，
/// 让模型知道被折掉的是哪一段，能直接用 offset/limit 窄行段重读（根治「读→折→重读」螺旋）。
fn folded_tool_result_pointer_with_ref(chars: usize, body: &str, read_ref: Option<&str>) -> String {
    let first_line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let preview = cap_chars(first_line, FOLD_PREVIEW_CHARS);
    let mut out = format!("{FOLD_PREFIX}{chars} chars): {preview}]");
    if let Some(r) = read_ref {
        out.push_str(&format!(
            " [已折叠 Read: {}，如需精确原文请用 Read 指定 offset/limit 重读窄行段]",
            cap_chars(r, FOLD_READ_REF_CHARS)
        ));
    }
    out
}

/// Read 正文的行号区间：Read 输出每行都是 `N\t<正文>`，取首末行号（无行号格式返回 None）。
fn read_body_line_span(body: &str) -> Option<(usize, usize)> {
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    for line in body.lines() {
        let Some((num, _)) = line.split_once('\t') else {
            continue;
        };
        let Ok(n) = num.trim().parse::<usize>() else {
            continue;
        };
        if first.is_none() {
            first = Some(n);
        }
        last = Some(n);
    }
    Some((first?, last?))
}

/// `tool_use_id -> (工具名, Read 的 file_path)`：折叠 Read 结果时要带上路径与行号区间。
fn fold_tool_refs(history: &[Value]) -> std::collections::HashMap<String, (String, Option<String>)> {
    let mut out: std::collections::HashMap<String, (String, Option<String>)> =
        std::collections::HashMap::new();
    for msg in history {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let (Some(id), Some(name)) = (
                block.get("id").and_then(Value::as_str),
                block.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            let file_path = block
                .get("input")
                .and_then(|i| i.get("file_path"))
                .and_then(Value::as_str)
                .map(str::to_string);
            out.insert(id.to_string(), (name.to_string(), file_path));
        }
    }
    out
}

/// 滚动折叠：把「足够旧」的大块 `tool_result` 正文换成一行指针。
///
/// * **最后 `keep_recent_msgs` 条消息原样不动** —— 模型正在用的证据必须逐字保留；
/// * 只换**正文**，`tool_use_id` / `is_error` / 消息条数 / 块顺序都不动 ⇒ Anthropic 的
///   `tool_use ↔ tool_result` 配对与 OpenAI 的消息映射都不会被破坏；
/// * `is_error == true` 的失败证据永不折叠（与 `compact_history` 的 L4 口径一致）；
/// * 幂等：已经折叠过的（正文以 `FOLD_PREFIX` 开头）不再折第二次。
///
/// 返回被折叠的块数。
pub(crate) fn fold_stale_tool_results(
    history: &mut [Value],
    keep_recent_msgs: usize,
    min_chars: usize,
) -> usize {
    let tail_start = history.len().saturating_sub(keep_recent_msgs);
    if tail_start == 0 {
        return 0;
    }
    // Batch 1：旧 `Read` 结果的折叠摘要必须保留「文件路径 + 行号区间」，
    // 否则模型只知道「被折过」却不知道在哪 ⇒ 只能整文件重读，形成死亡螺旋。
    let refs = fold_tool_refs(history);
    let mut folded = 0usize;
    for msg in history.iter_mut().take(tail_start) {
        let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for block in blocks.iter_mut() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            if block.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(body) = tool_result_body_text(block) else {
                continue;
            };
            if body.starts_with(FOLD_PREFIX) {
                continue;
            }
            let chars = body.chars().count();
            if chars <= min_chars {
                continue;
            }
            let read_ref = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .and_then(|id| refs.get(id))
                .filter(|(name, _)| name == "Read")
                .map(|(_, path)| match (path.as_deref(), read_body_line_span(&body)) {
                    (Some(p), Some((s, e))) => format!("{p} #L{s}-{e}"),
                    (Some(p), None) => p.to_string(),
                    _ => String::new(),
                })
                .filter(|s| !s.is_empty());
            let pointer =
                folded_tool_result_pointer_with_ref(chars, &body, read_ref.as_deref());
            if let Some(obj) = block.as_object_mut() {
                obj.insert("content".to_string(), Value::String(pointer));
                folded += 1;
            }
        }
    }
    folded
}

/// 压缩历史。`measured_tokens` = 上一轮实测的上下文体积（0 = 未知），只进日志。
pub(crate) fn compact_history(
    history: &mut Vec<Value>,
    mode: Compact,
    measured_tokens: u64,
) -> CompactOutcome {
    let force = mode == Compact::Force;
    let append_only = mode == Compact::AppendOnly;
    // 尾部保留条数：按 token 预算取（。`compact_keep_tail`）。在**改动历史之前**算一。—。
    //    强制模式下连尾部也瘦（只留最近 2 条）—— 否则尾部若塞了多个超大
    let tail_keep = compact_keep_tail(history);
    //    强制模式下连尾部也瘦（只留最近 2 条）—— 否则尾部若塞了多个超大
    //    强制模式下连尾部也瘦（只留最近 2 条）—— 否则尾部若塞了多个超大
    //    tool_result，光靠「丢弃更老的消息」根本压不下来。
    //    append-only 档同样瘦到只剩 2 条：它**不丢消息**，只能靠瘦尾部把体积让出来。
    let elide_keep = if force || append_only { 2 } else { tail_keep };
    let tail_start = history.len().saturating_sub(elide_keep);

    // ── 工具分级索引（2026-10-01）：`tool_use_id` → 工具名 ──────────────
    // `tool_result` 块自己只带 `tool_use_id`，工具名在**前一条 assistant 消息**的
    // `tool_use` 块里 ⇒ 先扫一遍建索引，才谈得上「哪一类结果可以瘦」。
    // 用 owned `String` 而不是 `&str`：下面要拿 `&mut history`，借用活不到那时。
    let mut tool_names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // 同一趟扫描顺手把入参也存下：瘦身时要把「查过的指针」抄给结论索引（见 `elided_msgs`）。
    let mut tool_inputs: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for msg in history.iter() {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            if let (Some(id), Some(name)) = (
                block.get("id").and_then(Value::as_str),
                block.get("name").and_then(Value::as_str),
            ) {
                tool_names.insert(id.to_string(), name.to_string());
                tool_inputs
                    .insert(id.to_string(), block.get("input").cloned().unwrap_or(Value::Null));
            }
        }
    }

    // 先**只统计**、再由成本模型决定动不动手（推导见 `worthwhile_elisions()`）。
    let mut candidates: Vec<(usize, usize, usize)> = Vec::new();
    for (mi, msg) in history.iter().enumerate().take(tail_start) {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for (bi, block) in blocks.iter().enumerate() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            // 工具分级（2026-10-01）：只瘦**可重现**的结果。`Agent` 子代理的报告
            // 与全部 `mcp__*` 结果都是不可重现的 —— 瘦掉就是永久失忆。
            let tool_name = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.get(id))
                .map(String::as_str);
            // 语义分层（S0，第 1 步）：elide 候选**只限 L5（可重取的原始材料）**。等价于
            // 「可重现工具的结果」，但多一条硬规矩 —— **失败证据（L4）永不瘦身**：`is_error` 的
            // `tool_result` 即使工具本身可重取（如 `Cmd` 报错），也判 L4 而非 L5（`status=failed`
            // 是模型纠错所需的证据，见 `conclusions.rs` 的 Manus 口径）。
            if classify_message_layer(msg, tool_name) != Layer::L5 {
                continue;
            }
            if let Some(Value::String(s)) = block.get("content") {
                let n = s.chars().count();
                if n > ELIDE_TOOL_RESULT_CHARS {
                    candidates.push((mi, bi, n));
                }
            }
        }
    }
    // 成本模型只在**瘦身档**生效（它是可选档：压不压都能跑）。
    // `Drop`（0.95 水位）与 `Force`（400 兜底）是**安全刚需** —— 不压就可能撞上限，
    // 所以这两档照旧无条件瘦，不看收益；Force 还连尾部也瘦（`elide_keep = 2`）。
    let plan = if mode == Compact::Summarize {
        // 软总结：不先瘦身。保留原文（tool_result / 结论 / reasoning digest）给摘要模型。
        ElidePlan { picked: Vec::new(), sigma: 0, delta: 0, net: 0 }
    } else if mode == Compact::Elide {
        let plan = worthwhile_elisions(history, &candidates);
        // 确定性护栏（2026-10-24）：最近仍在被引用的文件不瘦身。
        guard_elision_plan(plan, history)
    } else if append_only {
        // append-only：**不看**成本模型（这一档是「尽量不丢消息」，压得越多越好）。
        // CMD-085：本地事实行护栏已随 `curation` 删除；这一档只保留可重现性分级。
        // 没有成本模型 ⇒ `delta` / `net` 恒 0。
        let sigma: usize = candidates.iter().map(|(_, _, n)| *n).sum();
        ElidePlan { picked: candidates.clone(), sigma, delta: 0, net: 0 }
    } else {
        let sigma: usize = candidates.iter().map(|(_, _, n)| *n).sum();
        ElidePlan { picked: candidates.clone(), sigma, delta: 0, net: 0 }
    };
    let skip_elide = matches!(mode, Compact::Elide | Compact::Summarize)
        && plan.picked.is_empty();

    let mut elided = 0usize;
    let mut elided_chars = 0usize;
    let mut elided_volume = TextVolume::default();
    // 被瘦身的工具调用（合成 tool_use 消息），供结论索引写指针条目（见 `CompactOutcome`）。
    let mut elided_msgs: Vec<Value> = Vec::new();
    if skip_elide {
        // 判为「省小废大」：**一个字都不动**（动了就是白废一段前缀缓存）。
        // 与旧实现的关键差别：旧闸门只看「可省体积占上下文的比例」，看不见代价的
        // 位置 —— 于是「省 2%、废 60%」这种压法也能过闸（A15 的起因）。
        //
        // 数字写成 `sigma=/delta=/net=` 这种 `key=value`（与 A16 的 `请求前缀` 行同风格）：
        // 中文散文给人看，键值给机器取 —— `target\hooktest\e2e-a15.ps1` 就是靠它们
        // 断言的（PS 5.1 脚本是 ANSI，脚本里没法写中文模式串）。
        log::info(format!(
            "跳过瘦身 sigma={} delta={} net={} ctx={} tokens \
             —— 判为省小废大（省下的不比废掉的多），一个字都不动。",
            plan.sigma, plan.delta, plan.net, measured_tokens
        ));
    } else {
        for (mi, bi, n) in &plan.picked {
            let Some(block) = history
                .get_mut(*mi)
                .and_then(|m| m.get_mut("content"))
                .and_then(Value::as_array_mut)
                .and_then(|a| a.get_mut(*bi))
            else {
                continue;
            };
            // 抄下被瘦身的是哪个工具、带什么入参。结论检索的查询串仍要用这些标识符
            // 把相关结论拉回来；但**不再**据此生成占位结论（CMD-075）。
            let locator = if let Some(id) = block.get("tool_use_id").and_then(Value::as_str) {
                let name = tool_names.get(id).cloned();
                let input = tool_inputs.get(id).cloned().unwrap_or(Value::Null);
                if let Some(name) = name.as_deref() {
                    elided_msgs.push(json!({"role": "assistant", "content": [
                        {"type": "tool_use", "id": id, "name": name, "input": input.clone()}
                    ]}));
                }
                name.map(|n| elided_locator(&n, &input))
            } else {
                None
            };
            // 原位只留「原来是什么」的事实定位串，绝不写 `re-run to recover`。
            if let Some(old) = block.get("content").and_then(Value::as_str) {
                elided_volume.push(old);
            }
            block["content"] = json!(locator.unwrap_or_else(|| "[已折叠] tool output".to_string()));
            elided += 1;
            elided_chars += n;
        }
        if mode == Compact::Elide && elided > 0 {
            // 与上面那条「上下文压缩」汇总行配套：这里把**决策依据**也落一行，
            // 事后复盘不必再猜「当时为什么压这一段」（A15 的埋点口径）。
            log::info(format!(
                "瘦身决策 sigma={} delta={} net={} ctx={} tokens —— 省大废小，动手（命中折扣 {}×）",
                elided_chars, plan.delta, plan.net, measured_tokens, CACHE_HIT_DISCOUNT
            ));
        }
        if mode == Compact::ElideCold && elided > 0 {
            // 冷路径没有「判据」可记，只需留痕说明**为什么敢不看代价** ——
            // 事后复盘时它要与 `cache_cold=true` 那条日志配套看。
            log::info(format!(
                "冷缓存微清理：瘦身 {elided} 个可重现工具结果（省 {elided_chars} 字）\
                 —。缓存已过期，此时动历史零额外代价"
            ));
        }
    }

    // ② 丢弃：强制模式，或「已到丢弃水位却挤不出来」（说明体积在对话本身）。
    //    只瘦身档永不丢弃 —— 在 0.85 水位上丢整条消息会把缓存一次性废掉，
    //    而按 0.95 水位多等一会儿完全来得及。
    //    只瘦身档永不丢弃 —— 在 0.85 水位上丢整条消息会把缓存一次性废掉，
    let can_drop = match mode {
        // `ElideCold` 与 `Elide` 同：**永不丢整条消息**。冷缓存只免掉「动历史」的
        // 那笔缓存代价，并不改变「0.85 水位上丢消息会一次性废掉整段前缀」这个判断。
        Compact::Elide | Compact::ElideCold => false,
        Compact::Drop => elided == 0,
        Compact::Summarize => true,
        // append-only：**默认不丢**；只有保守折算后仍会顶到预算才回落（见 `append_only_must_drop`）。
        Compact::AppendOnly => append_only_must_drop(measured_tokens, elided_chars),
        Compact::Force => true,
    };
    let mut dropped = 0usize;
    // 被丢掉区间的起点（= 下面的 `head`；调用方据此修正回滚锚点，见 `CompactOutcome`）。
    let mut first_dropped: Option<usize> = None;
    // 被丢消息的正文体量（只用于 `freed` 。压缩后的体积估计。
    let mut dropped_volume = TextVolume::default();
    // 被丢掉的消息本体（摘要压缩的输入，见 CompactOutcome::dropped_msgs）
    let mut dropped_msgs: Vec<Value> = Vec::new();
    // 任务快照（backlog §8.3）：`TodoWrite` 的清单躺在**历史中段**，而它恰恰是「当前在做什么」
    // 的唯一载体 —— drop 一压就没了，模型随后就会跑偏（这正是 §8.3 要解决的问题）。
    // 所以**在 drain 之前**先把最近一条抄下来（源马上就不存在了），压缩完再钉回历史开头。
    // 只在「被丢的区间里真的含 TodoWrite」时抄 —— 否则与幸存的那份重复，反而干扰模型。
    let mut pinned_task_snapshot: Option<String> = None;
    if can_drop {
        // 固定前缀块 + 开场那条 user 文本消息都要留下：前者是 `history[0]` 的语义
        // （挪动即整段前缀缓存作废），后者是端点的「历史必须以 user 开头」硬要求。
        let anchor = leading_fixed_blocks(history.as_slice());
        let head = if history
            .get(anchor)
            .map(|m| {
                m.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(m)
            })
            .unwrap_or(false)
        {
            anchor + 1
        } else {
            anchor
        };
        let mut cut = history.len().saturating_sub(tail_keep).max(head);
        // 不能以 tool_result 开头（它必须紧跟对应的 tool_use）
        while cut < history.len() && is_tool_result_msg(&history[cut]) {
            cut += 1;
        }
        // 语义分层（S0，第 2 步）：`Drop` 档改「按层丢」—— 把保留层（L1 / L4）钉在保留侧。
        // **只收缩连续段的右边界**（`head..cut` 仍是一段连续区间），不把 drain 打散。
        // `Force`（400 兜底）**不走层感知**：它是「不压就撞上限」的安全刚需，必须能压下去；
        // 其被丢的 L4 仍进摘要 / 索引（`restore_after_compaction`），证据不消失。
        // append-only 的**回落**要走与 `Drop` 完全相同的一套（层感知 + 护栏）：它就是
        // 「今天的 Drop」，不是第三套丢弃策略。
        // 语义分层（S0，第 2 步）：仅无摘要的机械 `Drop` / `AppendOnly` 走层感知钉死边界；
        // `Summarize` 与 `Force` **不走** `layer_aware_drop_cut`：
        //   · 2026-12-05 一手日志实锤：`Summarize` 走层感知会被早期 L1/L4 钉死在「可丢 1 条」，
        //     全天 0 次摘要成功；
        //   · `Summarize` 被丢的 L1/L4 会完整进 9 段结构化摘要 + `pinned_user_contract` +
        //     `conclusions::extract_from_dropped` + `mind.db` 阶段归档，证据不消失且水位一步跌回低位。
        if matches!(mode, Compact::Drop | Compact::AppendOnly) {
            cut = layer_aware_drop_cut(history.as_slice(), &tool_names, head, cut);
        }
        if cut > head {
            if history[head..cut].iter().any(has_todo_write) {
                pinned_task_snapshot = latest_todo_snapshot(history);
            }
            dropped_msgs = history.drain(head..cut).collect();
            dropped = dropped_msgs.len();
            first_dropped = Some(head);
            for msg in &dropped_msgs {
                dropped_volume.merge(message_volume(msg));
            }
        }
    }
    // 用户要求快照：只。*丢过消息**的轮次钉回。
    // 2026-11-15：只。tool_result、没丢消息的轮次**不插消息** —。插在 history 靠前
    // 位置会从这条起作废整段前缀缓存（见下方「副作用」注释），而这类压缩发生得很频繁。
    // 「没丢消息也要重新强调目标」改由每轮贴在用户消息里。`goal_anchor` 承担（尾部，不碰前缀）。
    let pinned_user_contract = if dropped > 0 {
        user_contract_snapshot(&dropped_msgs)
    } else {
        None
    };
    // 固定前缀块占了历史开头几条（通常是 1 条 `context_block_message`；没注入时是 0）。
    // 合成消息只能插在它们**之后** —— 见下面那段的三条约束。
    let pin_index = leading_fixed_blocks(history.as_slice());
    // 历史必须以 user 文本消息开头，否则端点可能拒绝。
    //
    // CMD-028 P1-24：判据必须在**任何插入之前**算 —— 「先插标记、再判 starts_ok」永远判真，
    // 那正是旧实现里 `pinned` 与 `history` 实际增长量对不上的来源之一。
    // 「开头」指的是**第一条真实消息**：`history[0]` 可能是固定上下文块
    // （`context_block_message`），它不是这轮对话的一部分，也不该被动。
    let starts_ok = history
        .get(pin_index)
        .map(|m| m.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(m))
        .unwrap_or(false);

    // CMD-028 P1-24：**合成消息只有一条**，且落点必须尊重固定前缀。
    //
    // 三条约束，缺一条都会变成回归：
    //   ① `history[0]` 若是固定上下文块（`context_block_message`），**它必须留在 0 号位** ——
    //      那是固定前缀的一部分，挪动等于整段前缀缓存作废（规范 6 / 禁用 45）；
    //   ② 所以落点是 `pin_index`（= 固定块的条数，通常是 1；没有固定块时是 0）；
    //   ③ 若落点正好是**被保留下来的那条开场 user 消息**（`head` 那条刻意不丢的提问），
    //      把合成文本**并进它**的第一段文本，而不是在它前面再插一条 —— 否则会出现
    //      「连续两条 user」这种端点会直接 400 的形态（而我们正是靠这条链兜 400 的）。
    // 旧实现插在 0 号位、且每条合成文本各占一条，两个错都在这段注释里被钉住。
    if pinned_user_contract.is_some() {
        history.retain(|m| !is_user_contract_msg(m));
    }
    let mut pinned_texts: Vec<String> = Vec::new();
    if !starts_ok {
        pinned_texts.push(TRIMMED_MARKER.to_string());
    }
    if let Some(contract) = pinned_user_contract {
        pinned_texts.push(contract);
        log::info("用户要求快照已钉住：压缩丢消息时保住原始目标与中途修改");
    }
    if let Some(snapshot) = pinned_task_snapshot {
        pinned_texts.push(snapshot);
        elog!("[agent] 任务快照已钉住：丢弃历史时保住了当前任务清单（backlog §8.3）");
    }
    let mut pinned = 0usize;
    let mut merged_into_head = false;
    if !pinned_texts.is_empty() {
        let text = pinned_texts.join("\n\n");
        match pin_insert(history, pin_index, &text) {
            PinTarget::Merged => merged_into_head = true,
            PinTarget::Inserted => pinned = 1,
        }
    }
    let _ = merged_into_head;
    if append_only {
        // 落一行「这一档到底做了什么」：瘦了多少、折算后离预算多远、有没有被迫丢消息。
        let freed = (elided_chars / APPEND_ONLY_CHARS_PER_TOKEN) as u64;
        log::info(format!(
            "append-only：瘦身 {elided} 块（省 {elided_chars} 字 ≈ {freed} token），折算后 ~{} / {} ⇒ {}",
            measured_tokens.saturating_sub(freed),
            max_context_tokens(),
            if dropped > 0 {
                format!("仍可能撞上限，回落 Drop 丢 {dropped} 条")
            } else {
                "不丢消息".to_string()
            }
        ));
    }

    if elided > 0 || dropped > 0 {
        // 走 `log::info` 落 agent 日志，**不再用 eprintln**（2026-09-20）：宿主只是把 stderr
        // 以 warn 级**镜像**一份，而这条恰恰是 A 类命中率崩塌的**唯一物证** ——
        // 实测 09-18 那次 elide（瘦身 23 个 tool_result / 省 176101 字）让当轮 `read`
        // 从 108160 掉到 2176，只能靠 lunac 日志的镜像行才找到。落自己的日志更直接。
        log::info(format!(
            "上下文压缩：瘦身 {elided} 个 tool_result（省 {elided_chars} 字），丢弃 {dropped} 条旧消息"
        ));
        // CMD-045：这里**不再**发 `context_compacted`。压缩本体只是「丢了多少」，
        // 而事件现在必须带 `summary` / `sections` / `conclusions` / `pointersCount` ——
        // 那几样要到 `restore_after_compaction` 才算得出来。CMD-045R：手动档与自动档
        // （Drop / AppendOnly / ElideCold / Elide / 预算 Force / 400 兜底）**全部**在
        // `restore_after_compaction` 之后调一次 `compaction_event`，那是唯一事件出口。
    }
    let mut freed = elided_volume;
    freed.merge(dropped_volume);
    CompactOutcome {
        elided,
        dropped,
        dropped_msgs,
        elided_msgs,
        pinned,
        first_dropped,
        freed,
    }
}
/// 手动压缩一次（stdin 输入类型 compact，2026-10-11）。
///
/// **复用自动压缩的同一条路径**（PreCompact hook -> compact_history(Force) -> 摘要压缩）——
/// 它只是 Force 档的第三个调用点（前两个：预算续命、400 兜底），不再抄一份压缩逻辑。
///
/// 护栏：
///   · 空历史：**不**调 compact_history。Force 档会给「开头不是 user 文本消息」的历史插一条
///     TRIMMED_MARKER 合成消息，空历史会因此被无中生有地塞一条 ⇒ 直接回 elided/dropped 均为 0
///     的回执，既不崩也不污染历史。
///   · read_only / plan 档：**允许**压缩。它只改内存里的 history，不写盘、不新增落点；自动路径
///     （预算闸 / 400 兜底）同样不看 read_only ⇒ 这里保持同一语义（PreCompact hook 照发）。
///   · 压不动（elided + dropped 均为 0）：这里回一条 0/0 的完整回执 —— 前端「已请求压缩」
///     的占位一定能收到明确回执。纯机械瘦身（只折叠旧工具结果、没丢消息也没摘要）则静默
///     改历史、不发卡片（CMD-075），免得伪造「沉淀 N 条结论」。
///   · 并发：本函数在**主循环**里调用；跑回合时主循环正阻塞在 run_query ⇒ 压缩期间到达的
///     compact 只会在 stdin 队列里排队、**等本回合收尾后才执行**（不打断流式 / 审批）。选最安全的排队。
///
/// CMD-045（2026-11-24）：
///   · `focus` = `/compact <关注点>` 那段文字，只进摘要请求的提示词（不改段结构）；
///   · `system/context_compacted` **只在本函数里、在 `restore_after_compaction` 之后**发一次，
///     且带全 `summary` / `sections` / `conclusions` / `pointersCount` / `compactedAtMs` ——
///     `compact_history` 已不再自己发事件，所以这里返回的 bool 只表示「是否真压动过」
///     （调用方据此在压缩边界刷新记忆快照，§待办 3-9 C），不再有「补发回执」这条语义。
/// 抽成函数便于单测：空历史 / 压不动两条路径都不联网。
pub(crate) fn manual_compact(
    cfg: &Cfg,
    history: &mut Vec<Value>,
    cwd: &Path,
    scope: tools::MemoryScope,
    focus: Option<&str>,
) -> bool {
    if history.is_empty() {
        log::info("手动压缩：历史为空，无可压缩内容");
        emit(compaction_event(0, 0, None, &[], 0, focus));
        return false;
    }
    fire_plain_hook("PreCompact", cwd, json!({ "trigger": "manual" }));
    let measured = cfg.last_input.get();
    // 记忆候选抽取（S1 第二切片）：压缩事件同样触发一次；**只落账本**、不改压缩行为、不改注入。
    extract_candidates(history, scope, 0);
    let out = compact_history(history, Compact::Force, measured);
    // 摘要压缩 + 结论索引写入 + 检索重注入：与自动路径同款（Force 档丢弃量最大，最值钱）。
    // 返回值里的条数本路径没有回滚锚点 ⇒ 不用；其余几样直接喂事件。
    let restore = restore_after_compaction(
        cfg,
        history,
        &out.dropped_msgs,
        &out.elided_msgs,
        scope,
        0,
        &conclusions::default_dir(),
        focus,
    );
    // last_input 清零（与自动路径一致）：下一次请求重新按实测水位判断。
    cfg.last_input.set(0);
    let moved = out.elided + out.dropped > 0;
    if moved {
        // 只有真压动才推进滞回时钟 —— 「扫了一圈但没动」不该白等一个增长窗口。
        // CMD-028 P1-24：基准取压缩**后**的估计体积（`measured` 在手动压缩前往往已经
        // 归零 / 过时，直接拿它会给出一个偏小的基准，反而更容易反复压）。
        cfg.last_compact
            .set(compaction_estimate(measured, out.freed));
    }
    log::info(format!(
        "手动压缩：瘦身 {} 个 tool_result，丢弃 {} 条旧消息{}",
        out.elided,
        out.dropped,
        if focus.map(str::trim).is_some_and(|f| !f.is_empty()) {
            "（带关注点）"
        } else {
            ""
        }
    ));
    // 唯一一条回执：真摘要 / 真丢弃压缩发完整结构化字段；0/0 也发（前端要明确答复）。
    // 纯机械瘦身（只折叠旧工具结果、没丢消息也没摘要）不发卡片，静默改 history。
    if should_emit_compaction_card(
        out.elided,
        out.dropped,
        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
    ) {
        emit(compaction_event(
            out.elided,
            out.dropped,
            (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
            &restore.conclusions,
            restore.pointers_count,
            focus,
        ));
    }
    moved
}

/// 2026-12-06（实测 `[171..184]` 连续 14 轮撞同一个 `untrusted mount point` 报错的根因修复）：
/// 同类错误循环熔断器 —— 纯函数，不调模型、不动固定前缀。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SameErrorAction {
    None,
    PivotHint,
    Handback,
}

/// 从最近一条 `tool_result` 中提取归一化错误指纹（仅当 `is_error == true` 时返回 `Some`）。
///
/// 归一化规则：取首条有意义的报错行，去掉数字（行号/时间戳/PID）与多余空白，压到 120 字符内，
/// 使「同类报错反复换临时路径或时间戳出现」能稳定命中同一指纹。
pub(crate) fn extract_last_error_fingerprint(history: &[Value]) -> Option<String> {
    let last = history.last()?;
    if !is_tool_result_msg(last) {
        return None;
    }
    let blocks = last.get("content").and_then(Value::as_array)?;
    for b in blocks.iter().rev() {
        if b.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        if !b.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let raw = match b.get("content") {
            Some(Value::String(s)) => s.as_str(),
            Some(Value::Array(arr)) => arr
                .iter()
                .find_map(|x| x.get("text").and_then(Value::as_str))
                .unwrap_or(""),
            _ => "",
        };
        let first_line = raw
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("[system:"))
            .unwrap_or("");
        if first_line.is_empty() {
            continue;
        }
        let mut norm = String::with_capacity(first_line.len().min(120));
        let mut prev_space = false;
        for ch in first_line.chars() {
            if ch.is_ascii_digit() {
                continue;
            }
            if ch.is_whitespace() {
                if !prev_space {
                    norm.push(' ');
                    prev_space = true;
                }
            } else {
                norm.push(ch.to_ascii_lowercase());
                prev_space = false;
            }
            if norm.chars().count() >= 120 {
                break;
            }
        }
        let cleaned = norm.trim().to_string();
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

/// 同类报错连续计数推进：
/// - 连续 3 轮同指纹 → `PivotHint`（强制换策略，不再重复同一试错）；
/// - 连续 6 轮起每 3 轮 → `Handback`（要求停止空转、向用户汇报环境卡点与已核实事实）。
pub(crate) fn same_error_loop_progress(
    last_fp: Option<&str>,
    streak: usize,
    current_fp: Option<&str>,
) -> (Option<String>, usize, SameErrorAction) {
    let Some(cur) = current_fp.filter(|s| !s.is_empty()) else {
        return (None, 0, SameErrorAction::None);
    };
    let next_streak = if last_fp == Some(cur) { streak + 1 } else { 1 };
    let action = if next_streak == 3 {
        SameErrorAction::PivotHint
    } else if next_streak >= 6 && (next_streak - 6) % 3 == 0 {
        SameErrorAction::Handback
    } else {
        SameErrorAction::None
    };
    (Some(cur.to_string()), next_streak, action)
}

pub(crate) const SAME_ERROR_PIVOT_HINT: &str = "\
[system: You have hit the exact same tool error {rounds} rounds in a row. \
STOP retrying the same approach or minor variations of it. Either switch to a fundamentally \
different strategy, or report the concrete environmental/code blocker clearly to the user.]";

pub(crate) const SAME_ERROR_HANDBACK_HINT: &str = "\
[system: Same tool error has repeated {rounds} consecutive rounds. \
Stop looping immediately, summarize the verified facts and exact blocker, and hand control back to the user.]";

/// 摘要压缩是否启用（backlog §8.2）。默认开，只有显式关才关。
pub(crate) fn summary_compact_enabled() -> bool {
    match std::env::var(SUMMARY_COMPACT_ENV) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

// CMD-069：`thinking_digest()` 已删除。它曾把 thinking 压成 `[reasoning digest ...]`
// 的普通 text 块回灌 history，模型会模仿自己上一轮的 assistant 文本，把该标记与
// 英文内心独白直接吐进用户可见回复。thinking 块现在只进 `display`（前端折叠展示）。

/// 把一条历史消息渲染成摘要模型看得懂的纯文本。工具调用只留「做了什么」的骨架
/// （名字 + 关键入参），工具结果按需截断 —— 摘要是压缩，不是搬运。
pub(crate) fn render_one_message_for_summary(msg: &Value) -> String {
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("?");
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for b in blocks {
        match b.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
            }
            "tool_use" => {
                let name = b.get("name").and_then(Value::as_str).unwrap_or("?");
                let input = b
                    .get("input")
                    .map(|i| i.to_string())
                    .unwrap_or_default()
                    .chars()
                    .take(RENDER_TOOL_INPUT_CHARS)
                    .collect::<String>();
                parts.push(format!("[tool_use {name}] {input}"));
            }
            "tool_result" => {
                // `content` 可能是字符串，也可能是块数组（Read 读到图片时是
                // `[text, image]`，见 `tool_result_block`）—— 图片只渲染成 `[image]`，
                // 不把 base64 灌进摘要输入（既没用又极贵）。
                let raw = b.get("content");
                let joined = match raw {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(arr)) => arr
                        .iter()
                        .map(|x| match x.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                x.get("text").and_then(Value::as_str).unwrap_or("").to_string()
                            }
                            Some("image") => "[image]".to_string(),
                            _ => String::new(),
                        })
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                };
                let t = joined
                    .trim()
                    .chars()
                    .take(RENDER_TOOL_RESULT_CHARS)
                    .collect::<String>();
                if !t.is_empty() {
                    parts.push(format!("[tool_result] {t}"));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("{role}: {}", parts.join("\n"))
}

/// 送进摘要模型的单条工具入参 / 结果上限（字符）
pub(crate) const RENDER_TOOL_INPUT_CHARS: usize = 400;
pub(crate) const RENDER_TOOL_RESULT_CHARS: usize = 600;

/// 把将被丢弃的消息渲染成摘要输入，**总量封顶在 `SUMMARY_MAX_INPUT_CHARS`**。
///
/// 从**最近的往老的**取：被丢区间里越靠近现在的内容越相关，预算不够时优先保它；
/// 最后再翻转回时间顺序（模型读起来才是顺的）。
pub(crate) fn render_dropped_for_summary(dropped: &[Value]) -> String {
    let mut chosen: Vec<String> = Vec::new();
    let mut budget = SUMMARY_MAX_INPUT_CHARS;
    for msg in dropped.iter().rev() {
        let line = render_one_message_for_summary(msg);
        let n = line.chars().count();
        if line.is_empty() {
            continue;
        }
        if n > budget {
            // 单条就超预算：不再往前找（再老的更不重要），保留已选的即可
            break;
        }
        budget -= n;
        chosen.push(line);
    }
    chosen.reverse();
    chosen.join("\n\n")
}

/// 调模型把被丢弃的历史压成摘要（backlog §8.2）。
///
/// **失败一律返回 `None`，绝不把错误往上抛** —— 摘要压缩是「锦上添花」，它失败时必须
/// 让调用方照旧走纯机械压缩，而不是让整轮对话挂掉（对照规则 25 的瞬时失败处理思路）。
/// 摘要请求的 system 提示 = 九段提示词 + 结构化结论段指令 + （可选）用户点名的关注点。
///
/// `/compact <关注点>`（CMD-045）只影响这一次摘要的**倾向**（哪一段多写、哪些标识符必须留住），
/// **不改段结构** —— 前端靠九段结构渲染折叠卡片，结构一变卡片就退化成一整块文本。
/// focus 截到 300 字：它只是一句话的倾向，不是第二份任务说明书。
pub(crate) fn summary_system_prompt(focus: Option<&str>) -> String {
    let mut prompt = format!("{SUMMARY_PROMPT}{}", summary_index_instruction());
    if let Some(focus) = focus.map(str::trim).filter(|f| !f.is_empty()) {
        let focus: String = focus.chars().take(300).collect();
        prompt.push_str(&format!(
            "\n\nThe user asked for this compaction to focus on: {focus}\n\
             Keep the same nine headings, but put the details about \"{focus}\" first inside \
             ## Discoveries / ## Reasoning digest / ## Attempts and failures / ## Accomplished \
             and make sure every identifier related to it is kept."
        ));
    }
    prompt
}

pub(crate) fn summarize_dropped(
    cfg: &Cfg,
    dropped: &[Value],
    meta: &conclusions::Meta,
    focus: Option<&str>,
) -> Option<(String, Vec<conclusions::Conclusion>)> {
    let transcript = render_dropped_for_summary(dropped);
    // 不值得为一点点内容花一次调用
    if dropped.len() < SUMMARY_MIN_DROPPED_MSGS {
        elog!(
            "[agent] 跳过摘要压缩：被丢消息仅 {} 条 < 阈值 {SUMMARY_MIN_DROPPED_MSGS} 条",
            dropped.len()
        );
        return None;
    }
    if transcript.chars().count() < SUMMARY_MIN_INPUT_CHARS {
        elog!(
            "[agent] 跳过摘要压缩：被丢内容仅 {} 字 < 阈值 {SUMMARY_MIN_INPUT_CHARS} 字",
            transcript.chars().count()
        );
        return None;
    }
    // 摘要提示。= 原摘要指。+ 结构化结论段指令。*同一次调用产出两。*，零新增请求）。
    let system_prompt = summary_system_prompt(focus);
    let mut body = json!({
        "model": cfg.model,
        "max_tokens": SUMMARY_MAX_OUTPUT_TOKENS,
        // **非流式**：摘要是内部产物，不必往前端流 —— 也不该占用 stream_event 通道
        "stream": false,
        "system": system_prompt,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": transcript }] }],
        // 2026-11-02：摘要**必须关思考**。不关时端点默认就思考，1024 的输出额度会被
        // 思考吃光 ⇒ 返回空摘要（2026-11-01 实测 8/49 次）。DeepSeek 认 disabled；
        // 不认该字段的兼容层会在下面按 400 去掉它重试一次。
        "thinking": { "type": "disabled" },
    });
    let started = Instant::now();
    // 调试转储（LUNAC_DUMP_API）：摘要请求非流式，request/response 各一行。摘要用量本就
    // 不落任何账，req_id 用时间戳生成、仅供人工区分（不与 usage 明细对应）。
    let dump_on = log::dump_api_enabled();
    let dump_rid = if dump_on {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("summarize-{ms}")
    } else {
        String::new()
    };
    // 一次摘要最多三次尝试（三条互斥的重试理由，各自只放一次）：
    //   ① 端点不接受 `thinking=disabled` ⇒ 去掉该字段；
    //   ② 返回空摘要 ⇒ max_tokens 翻倍；
    //   ③ 输出触顶（out_tokens == max_tokens）⇒ 结构化结论段在输出末尾，极可能被截断 ⇒ 翻倍重试。
    // ③ 是 2026-11-04 补的：实测 3 次摘要压缩全部「结构化结论 0 条」且输出恰好 1024 tokens，
    // 模型根本没机会写到末尾的 JSON 段；此前只在「空摘要」时重试，截断完全看不见。
    // 2026-12：初始额度提到 6144；触顶后仍翻倍到 12288（绝不拿同一个上限重试）。
    let mut max_tokens = SUMMARY_MAX_OUTPUT_TOKENS;
    let mut retried_thinking = false;
    let mut retried_empty = false;
    let mut retried_truncation = false;
    let (text, out_tokens) = loop {
        body["max_tokens"] = json!(max_tokens);
        if dump_on {
            log::dump_api("request", &dump_rid, &cfg.model, None, None, &body);
        }
        let resp = model_post(cfg)
            // 单请求覆盖超时：共享客户端是 1800s（给流式主请求），摘要不能占用那么久
            .timeout(Duration::from_secs(SUMMARY_TIMEOUT_SECS))
            .header("authorization", format!("Bearer {}", cfg.token))
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send();
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                if dump_on {
                    log::dump_api(
                        "response",
                        &dump_rid,
                        &cfg.model,
                        None,
                        Some(&e.to_string()),
                        &Value::Null,
                    );
                }
                log::warn(format!("摘要压缩失败（网络层）：{e}"));
                return None;
            }
        };
        let status = resp.status();
        if !status.is_success() {
            let detail: String = resp
                .text()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(200)
                .collect();
            if dump_on {
                log::dump_api(
                    "response",
                    &dump_rid,
                    &cfg.model,
                    Some(status.as_u16()),
                    None,
                    &Value::String(detail.clone()),
                );
            }
            if status == 400 && thinking_related_error(&detail) && !retried_thinking {
                retried_thinking = true;
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("thinking");
                }
                log::warn("摘要压缩：端点不接受 thinking=disabled，去掉该字段重试一次");
                continue;
            }
            log::warn(format!("摘要压缩失败：HTTP {status} {detail}"));
            return None;
        }
        let v: Value = match resp.json() {
            Ok(v) => v,
            Err(e) => {
                log::warn(format!("摘要压缩失败（响应不是 JSON）：{e}"));
                return None;
            }
        };
        if dump_on {
            log::dump_api("response", &dump_rid, &cfg.model, Some(status.as_u16()), None, &v);
        }
        let text = v
            .get("content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let out_tokens = v
            .get("usage")
            .and_then(|u| u.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if text.trim().is_empty() {
            if !retried_empty {
                retried_empty = true;
                max_tokens = max_tokens.saturating_mul(2);
                log::warn("摘要压缩：模型返回空摘要，max_tokens 翻倍重试一次");
                continue;
            }
            log::warn("摘要压缩失败：模型返回空摘要");
            return None;
        }
        // 触顶判定（2026-11-04）：结构化结论段在输出**末尾**，模型恰好写满 max_tokens 时
        // 它最先被截掉。不判这一条，日志只会留下「结构化结论 0 条」，看起来像模型没照做。
        // `>=` 而不是 `==`：有的兼容层会把 output_tokens 报得比请求上限略大。
        if out_tokens >= u64::from(max_tokens) && !retried_truncation {
            retried_truncation = true;
            let prev = max_tokens;
            max_tokens = max_tokens.saturating_mul(2);
            log::warn(format!(
                "摘要压缩：输出触顶（{out_tokens}/{prev} tokens）⇒ max_tokens 提到 {max_tokens} 重试一次"
            ));
            continue;
        }
        break (text, out_tokens);
    };
    let text = text.trim();
    // 切出结构化结论段：摘要正文里**不留**它（钉回历史的只有摘要）。拿不到段 ⇒ 结论为空，
    // 调用方退到确定性抽取（见 `restore_after_compaction`）。
    let (summary, entries) = conclusions::parse_model_block(text, meta);
    if summary.is_empty() {
        log::warn("摘要压缩失败：模型返回空摘要（去掉结构化段后为空）");
        return None;
    }
    // 「0 条」不能只留一行 INFO（2026-11-04）：它意味着模型侧的结论索引这一轮完全缺位，
    // 调用方会退到确定性抽取（能力更弱）。让它在日志里显眼，才能发现截断复发。
    if entries.is_empty() {
        log::warn(
            "摘要压缩：结构化结论 0 条（模型未按标记输出，或重试后仍被截断）—— 本轮退到确定性抽取",
        );
    }
    log::info(format!(
        "摘要压缩：{} 条旧消息 / {} 字 → 摘要 {} 字 / 结构化结论 {} 条（输出 {out_tokens} tokens，耗时 {}ms）",
        dropped.len(),
        transcript.chars().count(),
        summary.chars().count(),
        entries.len(),
        started.elapsed().as_millis()
    ));
    Some((format!("{SUMMARY_HEADER}\n{}", with_trace_index(summary, dropped)), entries))
}

/// 压缩后的收尾：摘要钉回 + **可恢复结论索引**写入 + 检索并重注入。
///
/// 2026-11-24（CMD-045）：返回 [`CompactionRestore`]（条数 + 这次真正定下来的摘要 / 结论 /
/// 指针条数），而不是裸的 `usize`。原因很直接：`system/context_compacted` 现在要带
/// `summary` / `sections` / `conclusions` / `pointersCount`，这些值**只有这里**知道 ——
/// 由 `compact_history` 发事件时它们还没算出来，所以事件只能在这之后发（且只发一次）。
///
/// 与任务快照同一个位置策略 —— 合成消息**插在第一条之后**，不抢「开头那条用户提问」的位置。
/// 三者同时存在时的顺序是 [摘要][结论索引][任务快照]：摘要 = 「过去发生了什么」，结论索引 =
/// 「可复用的结论」，任务快照 = 「现在要做什么」，读起来正好由远及近。
/// **全部落在可变层（history），绝不进 system / 固定前缀**（见 `forbidden.md` §禁用 45）。
///
/// 四件事都只在这里做（**单一入口**，被 Drop / Force 四个调用点复用，见 §禁用 62）：
///   ① 摘要（或确定性兜底清单）。**2026-10-10 起拿不到模型摘要也必须退到
///      `fallback_digest_of_dropped`**：`compact_history` 是先 drain 再让模型写摘要，原先模型
///      摘要失败就 `return false` ⇒ 被丢的几十条永久没有顶替物，模型手里只剩「开头那条最早的
///      提问」+ 尾部，于是把**最早那个诉求**当成当前任务往下做（用户报障原话：「只要压缩上下文
///      直接回到了上一次人格修改」）。
///      提问」+ 尾部，于是把**最早那个诉求**当成当前任务往下做（用户报障原话：「只要压缩上下文
///      抽取。**失败条目不删**（Manus「Keep the Wrong
///      Stuff In」：删掉失败会移除模型纠错所需的证据）—— 用 `status=failed` + `reason` 标注。
///      CMD-075：机械瘦身不再写「consulted earlier」占位结论，定位信息留在被折叠块原位。
///   ③ 检索 + 重注入：按「最近诉求 + 任务快照关键词 + 被丢区间标识符」查询，重排后取 top-N，
///      拼成一段注入到**紧随压缩摘要之后**（可变层，避开 lost-in-the-middle）。
///   ④ 指针回注（2026-10-27，§待办 3-16 P1-7）：被丢区间里的**可重跑**调用（Read / Grep /
///      Glob / Cmd / PowerShell / WebFetch / WebSearch）列成 `[elided pointers]`，让模型
///      知道「怎么再查一遍」而不只是「查过什么」。只对 `dropped` 做（瘦身档参数还在原位）。
///
/// 返回**插入的合成消息条数**（摘要 0/1 + 结论块 0/1 + 指针块 0/1）—— 调用方拿它修正回滚锚点 `base`。
/// 参数虽多，但都是不同来源的既存状态；拆 struct 会掩盖「谁可变、谁借用」这些关键信息。
#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_after_compaction(
    cfg: &Cfg,
    history: &mut Vec<Value>,
    dropped: &[Value],
    elided: &[Value],
    scope: tools::MemoryScope,
    turn: u64,
    dir: &Path,
    focus: Option<&str>,
) -> CompactionRestore {
    let meta = conclusions::Meta {
        ts: now_epoch_secs(),
        scope,
        turn,
        session_id: session_id(),
    };
    let handoff_card: Option<String> = if dropped.is_empty() {
        None
    } else {
        let snapshot = handoff_snapshot_from_slices(&[dropped, history.as_slice()]);
        (!snapshot.is_empty()).then(|| crate::handoff_reset::render_handoff_card(&snapshot))
    };
    let mut entries: Vec<conclusions::Conclusion> = Vec::new();
    let mut summary_text: Option<String> = None;
    if !dropped.is_empty() {
        let (text, model_entries) = if summary_compact_enabled() {
            match summarize_dropped(cfg, dropped, &meta, focus) {
                Some((s, e)) => (s, Some(e)),
                None => {
                    let d = fallback_digest_of_dropped(dropped);
                    log::warn(format!(
                        "摘要压缩不可用（模型摘要失败 / 输入过短）⇒ 退到确定性兜底清单（{} 字），\
                         保证被丢弃的 {} 条有顶替物",
                        d.chars().count(),
                        dropped.len()
                    ));
                    (d, None)
                }
            }
        } else {
            (fallback_digest_of_dropped(dropped), None)
        };
        if !text.trim().is_empty() {
            summary_text = Some(text);
        }
        // 优先用模型结构化段；拿不到（或段为空）⇒ 确定性抽取（**兜底路径也写索引**）。
        entries = match model_entries {
            Some(e) if !e.is_empty() => e,
            _ => conclusions::extract_from_dropped(dropped, &meta),
        };
    }
    // CMD-075：机械瘦身**不再**生成「consulted earlier (result elided; re-run to recover)」
    // 这类占位结论 —— 它们零事实价值、会污染「沉淀 N 条结论」列表，还会诱导模型反复重读。
    // 真正的结论只来自摘要（模型结构化段）与被丢弃消息的确定性抽取。
    conclusions::append(dir, scope, &entries);

    let mut added = 0usize;
    let mut added_volume = TextVolume::default();
    if let Some(text) = summary_text.as_deref() {
        history.insert(
            1.min(history.len()),
            json!({ "role": "user", "content": [{ "type": "text", "text": text }] }),
        );
        added += 1;
        added_volume.push(text);
    }
    let mut pointers_count = 0usize;
    // 检索 + 重注入：只在**真的丢了内容**（Drop / Force）时做 —— Elide / ElideCold 不丢整条，
    // 无「结论被丢」可言，也就没有重注入的必要（用户裁决：检索时机 = 压缩完成后 Drop/Force）。
    if !dropped.is_empty() {
        let query = build_conclusion_query(history, dropped, elided);
        let picked = conclusions::retrieve(
            dir,
            scope,
            &query,
            meta.ts,
            CONCLUSIONS_MAX_ITEMS,
            CONCLUSIONS_INJECT_CHARS,
        );
        let block = conclusions::render_injection(&picked);
        if !block.is_empty() {
            // 紧随摘要之后（没有摘要时紧随 head 之后）。
            let at = (if added > 0 { 2usize } else { 1usize }).min(history.len());
            history.insert(
                at,
                json!({ "role": "user", "content": [{ "type": "text", "text": block }] }),
            );
            log::info(format!(
                "结论索引注入：{} 条 / {} 字，落在可变层（紧随压缩摘要之后）",
                picked.len(),
                block.chars().count()
            ));
            added += 1;
            added_volume.push(&block);
        }
    }
    // ③ 指针回注（2026-10-27，§待办 3-16 P1-7）：把**被丢掉**的可重跑调用列成
    // `[elided pointers]`。只在 `dropped` 非空时做 —— 瘦身档的结果原位只剩一个占位符，
    // 参数与工具名都还在，模型自己看得到，再列一遍只是白占预算。
    if !dropped.is_empty() {
        let calls = collect_pointer_calls(dropped);
        if !calls.is_empty() {
            let recent = recent_user_requests(history, 2);
            let pointers = ptrblock::render_pointers(&calls, &recent, PTRBLOCK_MAX_CHARS);
            if !pointers.is_empty() {
                let at = (1 + added).min(history.len());
                history.insert(
                    at,
                    json!({ "role": "user", "content": [{ "type": "text", "text": pointers }] }),
                );
                log::info(format!(
                    "指针回注：{} 条可重跑调用 / {} 字（紧随结论索引，可变层）",
                    pointers.lines().count().saturating_sub(1),
                    pointers.chars().count()
                ));
                added += 1;
                added_volume.push(&pointers);
                pointers_count = calls.len();
            }
        }
    }
    if let Some(card) = handoff_card {
        if let Some(idx) = handoff_message_index(history) {
            replace_handoff_in_message(&mut history[idx], &card);
        } else {
            let at = (1 + added).min(history.len());
            history.insert(at, synthetic_user_message(&card));
            added += 1;
            added_volume.push(&card);
        }
    }
    CompactionRestore {
        added,
        added_volume,
        summary: summary_text.unwrap_or_default(),
        conclusions: entries.iter().map(|e| e.conclusion.clone()).collect(),
        pointers_count,
    }
}

// ── Batch V4-2：结构化 65% handoff 复位 ─────────────────────────────

fn push_unique(out: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
        out.push(trimmed.to_string());
    }
}

fn public_text(msg: &Value) -> Option<String> {
    match msg.get("content") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(blocks)) => {
            let mut out = String::new();
            for b in blocks {
                if let Some(t) = b.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                    out.push('\n');
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

fn handoff_objective(slices: &[&[Value]]) -> String {
    for slice in slices.iter().rev() {
        for msg in slice.iter().rev() {
            if msg.get("role").and_then(Value::as_str) != Some("user") || is_tool_result_msg(msg) {
                continue;
            }
            let Some(text) = public_text(msg) else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('[')
                || trimmed.starts_with('#')
                || trimmed.starts_with(crate::handoff_reset::HANDOFF_CARD_START)
            {
                continue;
            }
            return trimmed.chars().take(500).collect();
        }
    }
    String::new()
}

fn patch_paths(patch: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in patch.lines() {
        let line = line.trim();
        if let Some(p) = line
            .strip_prefix("*** Update File:")
            .or_else(|| line.strip_prefix("*** Add File:"))
            .or_else(|| line.strip_prefix("*** Move to:"))
        {
            push_unique(&mut out, p);
        }
    }
    out
}

/// Build a deterministic [`crate::handoff_reset::HandoffSnapshot`] from one or
/// more history slices (older slices first, latest wins for objective / todos).
pub(crate) fn handoff_snapshot_from_slices(slices: &[&[Value]]) -> crate::handoff_reset::HandoffSnapshot {
    use crate::handoff_reset::HandoffSnapshot;
    let mut results: std::collections::HashMap<String, (bool, String)> =
        std::collections::HashMap::new();
    for slice in slices {
        for msg in *slice {
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                let ok = !block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let text = match block.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                results.insert(id.to_string(), (ok, text));
            }
        }
    }
    let mut modified_files = Vec::new();
    let mut verified_commands = Vec::new();
    let mut read_files = Vec::new();
    let mut pending_todos = Vec::new();
    for slice in slices {
        for msg in *slice {
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    continue;
                }
                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                let succeeded = results.get(id).map(|(ok, _)| *ok).unwrap_or(true);
                match name {
                    "Edit" | "Write" | "NotebookEdit" => {
                        if succeeded {
                            if let Some(p) = input
                                .get("file_path")
                                .or_else(|| input.get("path"))
                                .or_else(|| input.get("notebook_path"))
                                .and_then(Value::as_str)
                            {
                                push_unique(&mut modified_files, p);
                            }
                        }
                    }
                    "ApplyPatch" => {
                        if succeeded {
                            if let Some(patch) = input.get("patch").and_then(Value::as_str) {
                                for p in patch_paths(patch) {
                                    push_unique(&mut modified_files, &p);
                                }
                            }
                        }
                    }
                    "Read" | "ReadSymbol" => {
                        if succeeded {
                            if let Some(p) = input
                                .get("file_path")
                                .or_else(|| input.get("path"))
                                .and_then(Value::as_str)
                            {
                                push_unique(&mut read_files, p);
                            }
                        }
                    }
                    "Cmd" | "PowerShell" | "Bash" | "Shell" | "SandboxExec" => {
                        let verified = results.get(id).map(|(ok, output)| {
                            crate::edit_verify::command_succeeded(output, !*ok)
                        }).unwrap_or(false);
                        if verified {
                            if let Some(cmd) = input
                                .get("command")
                                .or_else(|| input.get("script"))
                                .and_then(Value::as_str)
                            {
                                push_unique(&mut verified_commands, cmd);
                            }
                        }
                    }
                    "TodoWrite" => {
                        if let Some(todos) =
                            input.get("todos").and_then(Value::as_array)
                        {
                            let mut next = Vec::new();
                            for t in todos {
                                let status = t
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .unwrap_or("pending");
                                if status == "completed" {
                                    continue;
                                }
                                if let Some(content) =
                                    t.get("content").and_then(Value::as_str)
                                {
                                    push_unique(&mut next, content);
                                }
                            }
                            pending_todos = next;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    HandoffSnapshot {
        objective: handoff_objective(slices),
        modified_files,
        verified_commands,
        read_files,
        pending_todos,
    }
}

pub(crate) fn handoff_snapshot_from_history(history: &[Value]) -> crate::handoff_reset::HandoffSnapshot {
    handoff_snapshot_from_slices(&[history])
}

fn handoff_message_index(history: &[Value]) -> Option<usize> {
    history.iter().position(|m| {
        public_text(m)
            .map(|t| t.contains(crate::handoff_reset::HANDOFF_CARD_START))
            .unwrap_or(false)
    })
}

fn replace_handoff_text(text: &mut String, card: &str) -> bool {
    let Some(start) = text.find(crate::handoff_reset::HANDOFF_CARD_START) else {
        return false;
    };
    let rest = &text[start..];
    let end = rest
        .find(crate::handoff_reset::HANDOFF_CARD_END)
        .map(|e| start + e + crate::handoff_reset::HANDOFF_CARD_END.len())
        .unwrap_or(text.len());
    if text[start..end] == *card {
        return false;
    }
    text.replace_range(start..end, card);
    true
}

fn replace_handoff_in_message(msg: &mut Value, card: &str) -> bool {
    if let Some(Value::String(s)) = msg.get_mut("content") {
        return replace_handoff_text(s, card);
    }
    let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
        return false;
    };
    for block in blocks {
        if let Some(Value::String(s)) = block.get_mut("text") {
            if replace_handoff_text(s, card) {
                return true;
            }
        }
    }
    false
}

/// Insert (or optionally refresh) the structured handoff card without touching
/// the fixed prefix block at index 0.
pub(crate) fn upsert_handoff_card(
    history: &mut Vec<Value>,
    card: &str,
    replace_existing: bool,
) -> bool {
    if let Some(idx) = handoff_message_index(history) {
        if replace_existing {
            let mut msg = std::mem::take(&mut history[idx]);
            let changed = replace_handoff_in_message(&mut msg, card);
            history[idx] = msg;
            return changed;
        }
        return false;
    }
    let idx = leading_fixed_blocks(history.as_slice());
    matches!(pin_insert(history, idx, card), PinTarget::Inserted | PinTarget::Merged)
}

/// 65% high-water hook: pin the structured handoff card once when the context
/// ratio reaches the handoff waterline. Returns true if the card was inserted.
pub(crate) fn maybe_handoff_reset(history: &mut Vec<Value>, ratio: f64) -> bool {
    if !handoff_reset_due(ratio) {
        return false;
    }
    let snapshot = handoff_snapshot_from_history(history);
    if snapshot.is_empty() {
        return false;
    }
    let card = crate::handoff_reset::render_handoff_card(&snapshot);
    upsert_handoff_card(history, &card, false)
}

/// 从被丢弃的消息里收集**可重跑**的调用，供 `ptrblock` 渲染。
///
/// 只看 `tool_use` 块（`tool_result` 自己不带参数）；`input` 摊平成键值对，非字符串值走
/// JSON 序列化。**顺序是确定的**：`serde_json` 的 Map 是 BTreeMap（未开 `preserve_order`），
/// 键按字典序 —— 指针块进 history 后若每轮不一样，就成了「自己打掉自己前缀缓存」的新来源。
pub(crate) fn collect_pointer_calls(dropped: &[Value]) -> Vec<ptrblock::Elided> {
    let mut out: Vec<ptrblock::Elided> = Vec::new();
    for msg in dropped {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let Some(name) = b.get("name").and_then(Value::as_str) else {
                continue;
            };
            let mut input: Vec<(String, String)> = Vec::new();
            if let Some(Value::Object(map)) = b.get("input") {
                for (k, v) in map {
                    let text = match v {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => serde_json::to_string(other).unwrap_or_default(),
                    };
                    input.push((k.clone(), text));
                }
            }
            out.push(ptrblock::Elided {
                tool: name.to_string(),
                input,
            });
        }
    }
    out
}

/// 最近 N 条**真实用户诉求**（跳过合成消息：以 `[` / `#` 开头的上下文块、摘要、结论块）。
///
/// 两个消费者共用：结论检索的查询串（`build_conclusion_query`）与指针块的「相关性排序」
/// （`ptrblock`）。抽出来是为了让「什么算用户说的话」只有一处判据 —— 两处各写一份，
/// 迟早有一处把注入的合成块也当成用户诉求。
pub(crate) fn recent_user_requests(history: &[Value], limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if limit == 0 {
        return out;
    }
    for msg in history.iter().rev() {
        if out.len() >= limit {
            break;
        }
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if t.is_empty() || t.starts_with('[') || t.starts_with('#') {
                continue;
            }
            out.push(t.chars().take(300).collect());
            break;
        }
    }
    out
}

/// 构造检索查询串：**最近的用户诉求 + 任务快照关键词 + 被丢弃 / 被瘦身区间的标识符**。
///
/// 设计说明（为什么这么拼）：
///   · 最近的用户诉求 = 「现在要做什么」，是检索的相关性锚点（取尾部最近 2 条用户文本）；
///   · 任务快照 = 当前清单（`TodoWrite`），补上「用户没再重复、但仍在做」的目标；
///   · 被丢区间的标识符 = 让「文件名 / 函数名 / 命令」这类精确标识符能把对应结论拉回来。
pub(crate) fn build_conclusion_query(history: &[Value], dropped: &[Value], elided: &[Value]) -> String {
    let mut parts: Vec<String> = recent_user_requests(history, 2);
    if let Some(snap) = latest_todo_snapshot(history) {
        parts.push(snap);
    }
    let mut ids: Vec<String> = Vec::new();
    // 除标识符外也带上被丢区间的**原文片段**：BM25 是词面匹配，标识符未必覆盖普通词
    // （如错误文本里的 cannot / find / macro），带上原文才能把相关结论拉回来。
    let mut raw: Vec<String> = Vec::new();
    for msg in dropped.iter().chain(elided.iter()) {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        ids.extend(conclusions::extract_identifiers(t));
                        raw.push(t.chars().take(200).collect());
                    }
                }
                Some("tool_use") => {
                    if let Some(i) = b.get("input") {
                        let args = tools::summarize_args(i);
                        ids.extend(conclusions::extract_identifiers(&args));
                        raw.push(args.chars().take(200).collect());
                    }
                }
                _ => {}
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids.truncate(40);
    raw.truncate(40);
    parts.extend(ids);
    parts.extend(raw);
    parts.join(" ")
}

/// 里程碑写入（结论索引的**第二个写入点**，用户裁决「里程碑 / 压缩边界」里的里程碑）：
/// 一轮提问收尾（`run_query` 返回）后，从最近的对话窗口里**确定性**抽取结论写进索引。
///
/// 为什么选「轮末」而不是「每次工具调用 / 每轮」：轮末是**里程碑**（一轮诉求完成）；工具调用
/// 级别会频繁变动前缀、制造噪音、打爆 prompt cache（用户裁决红线）。本写入**不调模型**，且
/// `append` 去重 ⇒ 反复抽到同一结论不会让索引膨胀。
///
/// 与压缩边界那次写入的分工：里程碑把结论**提前**落盘（在它们可能被丢弃之前）；压缩边界那次
/// 负责补上「里程碑之后又被丢掉的那一段」（见 `restore_after_compaction`）。
pub(crate) fn flush_turn_conclusions(scope: tools::MemoryScope, history: &[Value], turn: u64) {
    if history.is_empty() {
        return;
    }
    // 只看最近一个窗口（去重保证不重复写）；不扫全历史，避免每次轮末都做重活。
    let start = history.len().saturating_sub(COMPACT_KEEP_TAIL * 2);
    let meta = conclusions::Meta {
        ts: now_epoch_secs(),
        scope,
        turn,
        session_id: session_id(),
    };
    let entries = conclusions::extract_from_dropped(&history[start..], &meta);
    conclusions::append(&conclusions::default_dir(), scope, &entries);
}

/// 摘要里的 trace 索引表头（CMD-071）。表格之外的一段纯文本，前端解析器会把未知标题
/// 并入上一段（`## Coverage`），所以它既不会丢，也不会破坏九段卡片的段键。
pub(crate) const TRACE_INDEX_HEADER: &str = "## Trace index";
/// trace 索引单行标题上限（字符）。
pub(crate) const TRACE_LINE_TITLE_CHARS: usize = 80;

/// 从被丢弃的消息里生成确定性的 trace 索引行（CMD-071）。
///
/// 形状：`[T<start>-T<end>] <title> | #<tool> #<tool>`。
///   · 一条用户文本消息开启一段；其后所有 assistant 轮都算进这一段（`T` 是 assistant 轮号，
///     从 1 开始，与 `summary` 里的说明一致）；
///   · 标签取该段内调用过的工具名（去重、最多 4 个）；
///   · 合成消息（`[` 开头，例如摘要头 / 上下文块）不是用户诉求，跳过。
///
/// 不调模型、不猜内容：这是摘要模型没按时产出 trace 段时的确定性兜底。
pub(crate) fn trace_index_lines(dropped: &[Value]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut turn = 0usize;
    let mut start: Option<usize> = None;
    let mut title = String::new();
    let mut tags: Vec<String> = Vec::new();

    fn flush(
        lines: &mut Vec<String>,
        start: &mut Option<usize>,
        title: &mut String,
        tags: &mut Vec<String>,
        end: usize,
    ) {
        let Some(begin) = start.take() else {
            tags.clear();
            return;
        };
        let end = end.max(begin);
        let mut line = format!("[T{begin}-T{end}] {}", title.trim());
        if !tags.is_empty() {
            line.push_str(" | ");
            line.push_str(
                &tags
                    .iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        lines.push(line);
        tags.clear();
    }

    for msg in dropped {
        match msg.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                turn += 1;
                if start.is_none() {
                    continue;
                }
                if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                            continue;
                        }
                        if let Some(name) = block.get("name").and_then(Value::as_str) {
                            if tags.len() < 4 && !tags.iter().any(|t| t == name) {
                                tags.push(name.to_string());
                            }
                        }
                    }
                }
            }
            Some("user") => {
                let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                    continue;
                };
                let text = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .map(str::trim)
                    .find(|t| !t.is_empty() && !t.starts_with('['));
                let Some(text) = text else { continue };
                flush(&mut lines, &mut start, &mut title, &mut tags, turn.max(1));
                let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                title = collapsed.chars().take(TRACE_LINE_TITLE_CHARS).collect();
                start = Some(turn + 1);
            }
            _ => {}
        }
    }
    flush(&mut lines, &mut start, &mut title, &mut tags, turn.max(1));
    lines
}

/// 把 trace 索引追加到一段摘要末尾（模型已自带 `## Trace index` 时不重复）。
pub(crate) fn with_trace_index(summary: String, dropped: &[Value]) -> String {
    if summary.contains(TRACE_INDEX_HEADER) {
        return summary;
    }
    let lines = trace_index_lines(dropped);
    if lines.is_empty() {
        return summary;
    }
    let mut out = summary;
    out.push_str("\n\n");
    out.push_str(TRACE_INDEX_HEADER);
    out.push('\n');
    out.push_str(&lines.join("\n"));
    out
}

/// 摘要压缩的**确定性兜底清单**（不调模型、不会失败）。
///
/// 2026-11-24（CMD-045）：输出改成与 `SUMMARY_PROMPT` 同构的 **OpenCode 五段**。旧版只是一段
/// 「用户请求编号清单」，前端拿不到段，折叠卡片只能整段原样铺开；五段之后兜底与模型摘要
/// 在界面上是同一种卡片，`parse_compaction_sections` 也只需要一套解析。
///
/// 取**被丢区间里的用户文本消息**（「用户一路想要什么」的最直接载体）进 `## Goal`，
/// 工具结果只计数（进 `## Discoveries`），可重跑的类名进 `## Relevant Files` ——
/// 全部都是确定性抽取，不含猜测。
/// 我们的合成消息（`TRIMMED_MARKER` / 摘要头 / 任务快照 / 本兜底自身）都以 `[` 开头，一律跳过。
pub(crate) fn fallback_digest_of_dropped(dropped: &[Value]) -> String {
    const MAX_ASKS: usize = 40;
    const ASK_CHARS: usize = 140;
    const MAX_TOOLS: usize = 12;
    let mut asks: Vec<String> = Vec::new();
    let mut tool_names: Vec<String> = Vec::new();
    let mut tool_results = 0usize;
    for msg in dropped {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        let is_user = msg.get("role").and_then(Value::as_str) == Some("user");
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_result") => tool_results += 1,
                Some("tool_use") => {
                    if let Some(name) = block.get("name").and_then(Value::as_str) {
                        if tool_names.len() < MAX_TOOLS && !tool_names.iter().any(|n| n == name) {
                            tool_names.push(name.to_string());
                        }
                    }
                }
                Some("text") if is_user => {
                    let Some(t) = block.get("text").and_then(Value::as_str) else {
                        continue;
                    };
                    let one = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    if one.is_empty() || one.starts_with('[') {
                        continue; // 合成消息，不是用户的话
                    }
                    asks.push(one.chars().take(ASK_CHARS).collect());
                }
                _ => {}
            }
        }
    }
    if asks.is_empty() && tool_results == 0 {
        return String::new();
    }
    let total = asks.len();
    let shown = total.min(MAX_ASKS);
    let mut out = String::from("## Goal");
    if asks.is_empty() {
        out.push_str("\n(no user message was inside the trimmed region)");
    } else {
        // 最新的一条就是当前任务：它就是「latest user message WINS」的确定性版本。
        out.push_str(&format!("\n{}", asks[total - 1]));
        if shown > 1 {
            out.push_str("\n\nEarlier requests over that span, in order:");
            for (i, a) in asks.iter().take(shown.saturating_sub(1)).enumerate() {
                out.push_str(&format!("\n{}. {a}", i + 1));
            }
            if total > shown {
                out.push_str(&format!("\n…(+{} earlier requests omitted)", total - shown));
            }
        }
    }
    out.push_str("\n\n## Instructions\n(none recoverable without a model summary)");
    out.push_str("\n\n## Discoveries");
    if tool_results > 0 {
        out.push_str(&format!(
            "\n{tool_results} tool results from that span were dropped; re-read or re-run as needed."
        ));
    } else {
        out.push_str("\n(none)");
    }
    out.push_str("\n\n## Accomplished");
    out.push_str(&format!(
        "\n{} user message(s) and {} tool result(s) were compressed away; \
         the work they covered is not summarised in this fallback.",
        total, tool_results
    ));
    out.push_str("\n\n## Relevant Files");
    if tool_names.is_empty() {
        out.push_str(
            "\n(none recorded) — re-read the paths you need; the tool results above are gone.",
        );
    } else {
        out.push_str(&format!(
            "\nTools invoked in that span (re-run them to recover exact paths): {}",
            tool_names.join(", ")
        ));
    }
    let trace = trace_index_lines(dropped);
    if !trace.is_empty() {
        out.push_str("\n\n");
        out.push_str(TRACE_INDEX_HEADER);
        out.push('\n');
        out.push_str(&trace.join("\n"));
    }
    out
}

/// 九段结构化压缩的段落键（前端 `CompactionRecord.sections` 只认这九个）。
pub(crate) const COMPACTION_SECTION_KEYS: [&str; 9] = [
    "goal",
    "instructions",
    "discoveries",
    "reasoningDigest",
    "attempts",
    "accomplished",
    "relevantFiles",
    "nextStep",
    "coverage",
];

/// 摘要里的五段标题 -> 段键。值是可匹配的标题写法（小写、去空白后比较）。
///
/// 旧的四段标题（`## Historical Task Snapshot` / `## What Was Done` /
/// `## Decisions And Constraints` / `## Pending`）也映射到新键 —— 老会话里钉回历史的摘要
/// 就是这个形态，解析器不认它，升级后的前端会把一段现成的压缩结果当成「无段」整段铺开。
pub(crate) fn compaction_heading_key(heading: &str) -> Option<&'static str> {
    let h = heading.trim().to_lowercase();
    let h = h.trim_end_matches(':').trim();
    match h {
        "goal" | "historical task snapshot" | "goal and context" => Some("goal"),
        "instructions" | "constraints" | "decisions and constraints" | "rules" => {
            Some("instructions")
        }
        "discoveries" | "findings" | "verified facts" => Some("discoveries"),
        "reasoning digest" | "reasoning" | "thinking digest" | "decisions and rationale" => {
            Some("reasoningDigest")
        }
        "attempts and failures" | "attempts" | "failures" | "failed attempts" => {
            Some("attempts")
        }
        "accomplished" | "what was done" | "done" | "progress" | "pending" => {
            Some("accomplished")
        }
        "relevant files" | "files" | "files touched" | "key files" => Some("relevantFiles"),
        "open questions and next step" | "open questions" | "next step" => Some("nextStep"),
        "coverage" | "read coverage" | "evidence coverage" => Some("coverage"),
        _ => None,
    }
}

/// 纯函数：把一份压缩摘要切成 `{ goal, instructions, discoveries, accomplished, relevantFiles }`。
///
/// 只按 `## ` 级别标题切；标题认不出来就并进**上一段**（不丢内容 —— 丢内容是压缩最贵的错），
/// 第一段之前的前言行同样并进 `goal`。五段全空时返回空对象，前端据此退回整段 markdown 渲染。
pub(crate) fn parse_compaction_sections(summary: &str) -> Value {
    let mut out: HashMap<&'static str, String> = HashMap::new();
    let mut current: Option<&'static str> = None;
    let mut preamble = String::new();
    for line in summary.lines() {
        let trimmed = line.trim_start();
        let heading = trimmed.strip_prefix("## ").or_else(|| {
            // 容忍 `### 目标 (Goal)` 这类多一级 / 带列表符的写法。
            trimmed
                .strip_prefix("### ")
                .or_else(|| trimmed.strip_prefix("**## "))
        });
        let key = heading.and_then(compaction_heading_key);
        match (heading, key) {
            (Some(_), Some(key)) => {
                current = Some(key);
                out.entry(key).or_default();
                continue;
            }
            (Some(_), None) => {
                // 认不出的标题：当成正文并进当前段（它后面那段内容本来就不该消失）。
            }
            (None, _) => {}
        }
        let body = match current {
            Some(key) => out.entry(key).or_default(),
            None => &mut preamble,
        };
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(line.trim_end());
    }
    if let Some(goal) = out.get_mut("goal") {
        if !preamble.trim().is_empty() {
            if goal.trim().is_empty() {
                *goal = preamble.clone();
            } else {
                let merged = format!("{}\n{}", preamble.trim_end(), goal);
                *goal = merged;
            }
        }
    } else if !preamble.trim().is_empty() {
        out.insert("goal", preamble);
    }
    let mut object = serde_json::Map::new();
    for key in COMPACTION_SECTION_KEYS {
        let value = out.get(key).map(|v| v.trim()).unwrap_or("");
        if !value.is_empty() {
            object.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    Value::Object(object)
}

/// 这次压缩是否值得给用户一张 `system/context_compacted` 卡片（CMD-075）。
///
/// **纯机械瘦身**（`dropped == 0`、只把旧 `tool_result` 换成定位串、没有真模型摘要）
/// 只应静默改 `history`：它没有「沉淀结论」，弹卡片只会显示一堆零事实价值的占位项，
/// 还把用户的注意力从真正发生的事上带走。真正的摘要 / 丢弃压缩照旧发卡片。
///
/// `elided == 0 && dropped == 0` 是另一类：手动 `/compact` 的 0/0 回执（前端要明确
/// 收到「已请求压缩」的答复），不受本判据影响。
pub(crate) fn should_emit_compaction_card(elided: usize, dropped: usize, summary: Option<&str>) -> bool {
    let pure_mechanical_elision = dropped == 0
        && elided > 0
        && summary.map(str::trim).unwrap_or("").is_empty();
    !pure_mechanical_elision
}

/// 压缩完成后发给前端的 `system/context_compacted`（CMD-045：带完整结构化字段）。
///
/// CMD-045R：「唯一一条」的表述以前写歪了 —— `compact_history` **不**发任何事件，
/// 本函数是压缩链路上**唯一**的事件出口，手动与全部自动档（Drop / AppendOnly /
/// ElideCold / Elide / 预算 Force / 400 兜底 Force）都在 `restore_after_compaction`
/// 之后调它一次。摘要文本、`sections`、结论与指针条数都要到那一步才定得下来，
/// 所以事件只能在这里发。
///
/// `focus` = `/compact <关注点>` 那段文字：`None` / 空白时**不写** `focus` 字段
/// （前端据此区分「没带关注点」与「带了但为空」）；非空时写 trim 后的值。
pub(crate) fn compaction_event(
    elided: usize,
    dropped: usize,
    summary: Option<&str>,
    conclusions: &[String],
    pointers_count: usize,
    focus: Option<&str>,
) -> Value {
    let summary_text = summary.unwrap_or("").to_string();
    let sections = if summary_text.trim().is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        parse_compaction_sections(&summary_text)
    };
    let mut event = json!({
        "type": "system",
        "subtype": "context_compacted",
        "elided": elided,
        "dropped": dropped,
        "summary": summary_text,
        "sections": sections,
        "conclusions": conclusions,
        "pointersCount": pointers_count,
        "compactedAtMs": now_ms(),
    });
    if let Some(focus) = focus.map(str::trim).filter(|f| !f.is_empty()) {
        if let Some(obj) = event.as_object_mut() {
            obj.insert("focus".to_string(), Value::String(focus.to_string()));
        }
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{cfg_for_tests, cfg_pointing_at};

    // ── CMD-028 P1-24：压缩滞回与回滚锚点 ───────────────────────────

    /// 滞回基准必须是**压缩后**的估计值。
    ///
    /// 两轮的真实形态：第一轮压完（基准 = 压缩后），第二轮体积只涨了一点点 ⇒
    /// **不该**再压一次。若基准误用压缩前的 `measured`，第二轮就要先长回
    /// 「压缩前 + 15%」才允许再压 —— 那正是多轮长会话涨到端点 400 的成因。
    #[test]
    fn compaction_hysteresis_uses_post_compaction_estimate() {
        let budget = max_context_tokens() as f64;
        let frozen = budget * 0.95; // 触发 Drop 档的水位
        let measured = frozen as u64; // 压缩前实测
        // 省下 40% 预算的字符（ASCII 4 字符/token，与 `compaction_estimate` 同口径）
        let freed_chars = (budget * 0.40 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let after = compaction_estimate(measured, TextVolume { chars: freed_chars, cjk: 0 });
        assert!(after < measured, "压缩后的估计值必须低于压缩前");

        // 滞回判据本体（与 `_ =>` 分支里那一行逐字同口径）
        let grew_enough = |m: u64, base: u64| m > base + (budget * COMPACT_MIN_GROWTH) as u64;

        // 第一轮：从 0 起步 ⇒ 必然「长了足够多」
        assert!(grew_enough(measured, 0), "第一次必须允许压");

        // 第二轮：体积回涨到「压缩后 + 5% 预算」，仍低于水位 ⇒ 本来就不该压，
        // 而**即便到达水位**也只该在长够 15% 之后才压。
        let second = after + (budget * 0.05) as u64;
        assert!(!grew_enough(second, after), "压缩后只长 5% 不该再压");

        // 反例：若基准误用压缩前的 `measured`，同一体积要长过「压缩前 + 15%」才允许压 ——
        // 那是整整一个压缩前尺寸的浪费，长会话因此一路涨到 400。
        let would_need = measured + (budget * COMPACT_MIN_GROWTH) as u64;
        assert!(
            would_need > second,
            "旧口径要求体积回到 {would_need}，而实际只有 {second}"
        );
        assert!(
            !grew_enough(second, measured),
            "旧口径（基准 = 压缩前）在这轮会拒绝压缩"
        );
    }

    /// 压缩后的估计体积不能为负（`saturating_sub`），且 0 表示「未知」这一语义不受影响。
    #[test]
    fn compaction_estimate_saturates() {
        assert_eq!(
            compaction_estimate(10, TextVolume { chars: 1_000_000, cjk: 0 }),
            0
        );
        assert_eq!(compaction_estimate(0, TextVolume::default()), 0);
    }

    /// CMD-064：**瘦身必须先于摘要**，且摘要只在瘦身之后仍高于 0.85 时才触发。
    ///
    /// 反例（改造前）：`SUMMARY_RATIO = 0.70` 排在 `ELIDE_RATIO = 0.85` 前面 ⇒ 只要过 70%
    /// 就直接调一次 20s 的摘要、跳过了零成本瘦身；摘要还改写前缀把缓存打到 0%。
    #[test]
    fn elide_runs_before_summarize() {
        assert!(
            ELIDE_RATIO < SUMMARY_RATIO,
            "瘦身水位必须低于摘要水位，否则摘要永远先跑（ELIDE_RATIO={ELIDE_RATIO}, SUMMARY_RATIO={SUMMARY_RATIO}）"
        );
        assert!(ELIDE_RATIO >= 0.70 && ELIDE_RATIO <= 0.75, "瘦身水位应在 0.72 附近");
        assert_eq!(SUMMARY_RATIO, 0.85);
        // 丢 1–3 条短消息绝不值得一次摘要调用。
        assert!(SUMMARY_MIN_DROPPED_MSGS >= 4);
        // CMD-131B：8_000 → 5_000。实测 12 条 / 5682 字被 8000 一直拦下。
        assert_eq!(SUMMARY_MIN_INPUT_CHARS, 5_000);

        let budget = 100_000f64;
        // 0.80 预算：过瘦身水位、未过摘要水位 ⇒ 只瘦身、不调模型。
        let measured = (budget * 0.80) as u64;
        let ratio = measured as f64 / budget;
        assert!(ratio > ELIDE_RATIO && ratio <= SUMMARY_RATIO);

        // 瘦身省下 15% 预算之后，连瘦身水位都不到了 ⇒ 也不可能进摘要分支。
        let freed_chars = (budget * 0.15 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let after = compaction_estimate(measured, TextVolume { chars: freed_chars, cjk: 0 });
        assert!(
            (after as f64 / budget) < ELIDE_RATIO,
            "瘦身之后应回落到水位以下：{after}"
        );
    }

    /// CMD-069：微压缩的**缓存守卫** —— 只丢几条消息时不做摘要压缩。
    ///
    /// 实测事故（06:32:43Z）：一次只丢 2 条、摘要回退 0 字，却把 98%+ 的前缀缓存
    /// 打到 `prefix=0%`。紧急水位（`DROP_RATIO`）才放行，因为那时不压可能直接 400。
    #[test]
    fn summary_compaction_skips_micro_drops() {
        // 事故形态：2 条 / 0 字正文 ⇒ 跳过。
        assert!(!summary_compaction_worthwhile(2, 0, SUMMARY_RATIO));
        // 条数不够，正文再大也跳过（缓存作废与正文大小无关）。
        // CMD-131B：这条只能在**高水位以下**验 —— 0.90 起进了覆盖档，5 条 / 50000 字
        // 是「条数不多但正文很大」，那时该压（见 high_waterline_overrides_the_char_threshold）。
        assert!(!summary_compaction_worthwhile(
            5,
            50_000,
            HIGH_WATERLINE_RATIO - 0.01
        ));
        // CMD-131B：0.90 现在是高水位覆盖档，得降到它下面才能验「条数够、正文不够」。
        assert!(!summary_compaction_worthwhile(
            6,
            SUMMARY_MIN_INPUT_CHARS - 1,
            HIGH_WATERLINE_RATIO - 0.01
        ));
        // 两个阈值同时满足才放行。
        assert!(summary_compaction_worthwhile(
            SUMMARY_MIN_SUMMARY_DROPPED_MSGS,
            SUMMARY_MIN_INPUT_CHARS,
            SUMMARY_RATIO
        ));
        // 紧急水位不再拦：安全性优先。
        assert!(summary_compaction_worthwhile(2, 0, DROP_RATIO));
        assert!(!summary_compaction_worthwhile(2, 0, DROP_RATIO - 0.01));
    }

    /// CMD-131B：0.90 以上不再被 `SUMMARY_MIN_INPUT_CHARS` 卡住（117 分钟死锁的根因）。
    ///
    /// 一手证据 `agent-2026-12-05.log` 03:40–05:34：连续 39 次
    /// `跳过摘要压缩：可丢 12 条 / 5682 字（阈值 6 条 / 8000 字），水位 0.89 -> 0.95`。
    /// 条数早就够了，只差 2318 字没够着 8000 ⇒ 一次都没压 ⇒ 水位停在 0.89–0.95。
    #[test]
    fn high_waterline_overrides_the_char_threshold() {
        // 实测形态：12 条 / 5682 字。8000 阈值下必然被拒（旧行为），5000 + 高水位下放行。
        assert!(
            summary_compaction_worthwhile(12, 5_682, HIGH_WATERLINE_RATIO),
            "0.90 水位 + 12 条 / 5682 字必须压，否则重演 117 分钟死锁"
        );
        // 高水位以下同一份内容仍走旧算计：5682 > 5000 ⇒ 过（阈值降到 5000 的直接效果）。
        assert!(summary_compaction_worthwhile(12, 5_682, SUMMARY_RATIO));
        // 高水位 + 条数够但正文是纯噪音 ⇒ 仍然拒绝（不放宽到「什么都压」）。
        assert!(!summary_compaction_worthwhile(
            SUMMARY_MIN_DROP_FLOOR_MSGS,
            SUMMARY_MIN_DROP_FLOOR_CHARS - 1,
            HIGH_WATERLINE_RATIO
        ));
        // 高水位 + 正文够但条数不足噪音地板 ⇒ 仍然拒绝。
        assert!(!summary_compaction_worthwhile(
            SUMMARY_MIN_DROP_FLOOR_MSGS - 1,
            900_000,
            HIGH_WATERLINE_RATIO
        ));
        // 刚好踩到噪音地板的两条边都必须放行（判据是 >=，不是 >）。
        assert!(summary_compaction_worthwhile(
            SUMMARY_MIN_DROP_FLOOR_MSGS,
            SUMMARY_MIN_DROP_FLOOR_CHARS,
            HIGH_WATERLINE_RATIO
        ));
    }

    /// Batch V4-2：65% 高水位触发结构化 handoff 卡，且重复调用不刷屏。
    #[test]
    fn handoff_reset_pins_structured_card_at_65_percent() {
        assert!(!handoff_reset_due(0.649));
        assert!(handoff_reset_due(0.65));
        let history = vec![
            json!({"role":"user","content":[{"type":"text","text":"修好 Read 工具并跑单测"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"src/lib.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"r1","content":"fn main() {}"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"src/lib.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"e1","content":"ok"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"c1","name":"PowerShell","input":{"command":"cargo test -j 1"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"c1","content":"exit code: 0\nok"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"TodoWrite","input":{"todos":[
                    {"content":"补回归测试","status":"in_progress"},
                    {"content":"已完成项","status":"completed"}
                ]}}
            ]}),
        ];
        let mut history = history;
        assert!(maybe_handoff_reset(&mut history, 0.65));
        let card = history
            .iter()
            .filter_map(public_text)
            .find(|t| t.contains("<structured-handoff>"))
            .expect("65% 高水位必须钉回结构化 handoff 卡");
        for needle in [
            "objective: 修好 Read 工具并跑单测",
            "- src/lib.rs",
            "- cargo test -j 1",
            "- 补回归测试",
            "<structured-handoff>",
        ] {
            assert!(card.contains(needle), "handoff 卡缺少 {needle:?}:\n{card}");
        }
        assert!(!card.contains("已完成项"), "completed todo 不该进 pending_todos");
        assert!(!maybe_handoff_reset(&mut history, 0.70), "已钉回后重复调用不再插");
    }

    /// Batch V4-2：压缩恢复后边界带结构化 handoff 卡（保留被丢区间里的事实）。
    #[test]
    fn restore_pins_structured_handoff_card_on_drop() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-handoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"修复 grep 紧凑模式"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"src/search.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"e1","content":"ok"}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0);
        let _ = restore_after_compaction(
            &cfg,
            &mut history,
            &out.dropped_msgs,
            &out.elided_msgs,
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );
        let card = history
            .iter()
            .filter_map(public_text)
            .find(|t| t.contains("<structured-handoff>"))
            .expect("压缩边界必须带结构化 handoff 卡");
        assert!(card.contains("objective: 修复 grep 紧凑模式"), "{card}");
        assert!(card.contains("- src/search.rs"), "{card}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-069：预检必须与 `compact_history` 的丢弃边界同口径 —— 只数可丢窗口，
    /// 不含固定前缀、开场 user 文本与保留尾部。
    #[test]
    fn droppable_summary_window_matches_drop_boundary() {
        let user = |t: &str| json!({"role": "user", "content": [{"type": "text", "text": t}]});
        let asst = |t: &str| json!({"role": "assistant", "content": [{"type": "text", "text": t}]});

        // 1 条开场 user + 20 条 assistant ⇒ 保留尾部 8 条，可丢 12 条。
        let mut history = vec![user("任务目标")];
        for i in 0..20 {
            history.push(asst(&format!("结论 {i} {}", "x".repeat(1_000))));
        }
        let (count, chars) = droppable_summary_window(&history);
        assert_eq!(count, 12, "可丢窗口 = 总条数 - 开场 user - 保留尾部");
        assert!(chars >= SUMMARY_MIN_INPUT_CHARS, "20 条大消息的渲染正文应过阈值：{chars}");
        assert!(summary_compaction_worthwhile(count, chars, SUMMARY_RATIO));

        // 1 条开场 user + 10 条 assistant ⇒ 只剩 2 条可丢（事故形态）。
        let mut small = vec![user("任务目标")];
        for _ in 0..10 {
            small.push(asst("ok"));
        }
        let (count, _) = droppable_summary_window(&small);
        assert_eq!(count, 2);
        assert!(!summary_compaction_worthwhile(count, 0, SUMMARY_RATIO));
    }

    /// CJK 感知估计器：ASCII 4 字符/token、CJK 2 字符/token，两侧都保守向上取整。
    #[test]
    fn cjk_aware_estimator_counts_chinese_at_two_chars_per_token() {
        assert_eq!(estimate_tokens_cjk_aware("abcd"), 1);
        assert_eq!(estimate_tokens_cjk_aware("abcde"), 2, "ASCII 必须向上取整");
        assert_eq!(estimate_tokens_cjk_aware("中文"), 1);
        assert_eq!(estimate_tokens_cjk_aware("中文字"), 2, "CJK 必须向上取整");
        // 8 ASCII = 2 token；4 CJK = 2 token。
        assert_eq!(estimate_tokens_cjk_aware("abcdefgh中文中文"), 4);
        assert_eq!(estimate_tokens_cjk_aware(""), 0);

        // 同一批字符数：中文的估计体积必须是英文的 2 倍（保守方向）。
        let ascii = TextVolume::of(&"a".repeat(400));
        let cjk = TextVolume::of(&"中".repeat(400));
        assert_eq!(ascii.tokens(), 100);
        assert_eq!(cjk.tokens(), 200);
        assert_eq!(compaction_estimate(1_000, cjk), 800, "中文会话水位必须准确回落");
        assert_eq!(
            compaction_estimate_with_added(1_000, cjk, ascii),
            900,
            "新注入正文同样按 CJK 感知折算"
        );
    }

    /// CMD-064：摘要 / 结论 / 指针这些**新注入**的正文必须算回压缩后的体积，
    /// 否则水位立刻显示回落，下一轮马上又压一次。
    #[test]
    fn compaction_estimate_accounts_for_injected_text() {
        let budget = max_context_tokens() as f64;
        let measured = (budget * 0.90) as u64;
        let freed_chars = (budget * 0.30 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let added_chars = (budget * 0.10 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let freed = TextVolume { chars: freed_chars, cjk: 0 };
        let added = TextVolume { chars: added_chars, cjk: 0 };
        let plain = compaction_estimate(measured, freed);
        let with_added = compaction_estimate_with_added(measured, freed, added);
        assert!(
            with_added > plain,
            "注入的摘要正文必须抬高压缩后体积（plain={plain}, with_added={with_added}）"
        );
        assert_eq!(with_added - plain, added.tokens());
    }

    /// 回滚锚点：**只有落在 base 之前的那部分丢弃**才让 base 变小。
    ///
    /// 原来无条件 `base - dropped`：本轮自己的消息被 Force 丢掉时，锚点会被拖到上一轮
    /// 中间，`finish_error` 的 `truncate(base)` 于是切掉不该切的历史（base 漂移）。
    #[test]
    fn rollback_anchor_only_moves_for_drops_before_base() {
        // 丢弃区间 [2, 5)，base = 10 ⇒ base 之前被丢了 3 条
        let out = CompactOutcome {
            elided: 0,
            dropped: 3,
            dropped_msgs: Vec::new(),
            elided_msgs: Vec::new(),
            pinned: 0,
            first_dropped: Some(2),
            freed: TextVolume::default(),
        };
        assert_eq!(adjust_rollback_anchor(10, &out), 7);
        // 同样 3 条，但起点在 base 之后（base = 2）⇒ 一条都不该从 base 里扣
        assert_eq!(adjust_rollback_anchor(2, &out), 2);
        // 部分重叠：base = 3、区间 [2,5) ⇒ 只有 1 条在 base 之前
        assert_eq!(adjust_rollback_anchor(3, &out), 2);
        // 没有丢弃 ⇒ 只加 pinned
        let pinned_only = CompactOutcome {
            dropped: 0,
            first_dropped: None,
            pinned: 1,
            ..out
        };
        assert_eq!(adjust_rollback_anchor(5, &pinned_only), 6);
    }

    /// 合成消息最多一条，且历史不出现「连续同角色」（端点会 400）。
    #[test]
    fn compaction_pins_at_most_one_synthetic_message() {
        // 带一条 TodoWrite 让**三路**合成文本都想落位（标记 / 要求快照 / 任务快照）。
        let mut history: Vec<Value> = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "目标：改脚本" }] }),
            json!({ "role": "assistant", "content": [{
                "type": "tool_use", "id": "t1", "name": "TodoWrite",
                "input": { "todos": [{ "content": "a", "status": "in_progress", "activeForm": "a" }] }
            }]}),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }] }),
        ];
        for i in 0..(COMPACT_KEEP_TAIL * 2) {
            history.push(json!({ "role": "assistant", "content": [{ "type": "text", "text": format!("m{i}") }] }));
        }
        // 用 Force 档保证真丢东西
        let out = compact_history(&mut history, Compact::Force, 100_000);
        assert!(out.dropped > 0, "Force 档必须丢消息");
        assert!(out.pinned <= 1, "合成消息最多一条，实得 {}", out.pinned);
        // 开头的合成消息形态正确（纯文本 user），而且没有两条连续的 user
        assert_eq!(history[0]["role"], "user");
        let mut prev = "";
        for m in &history {
            let role = m["role"].as_str().unwrap_or("");
            assert!(
                !(role == "user" && prev == "user"),
                "压缩后不该出现连续两条 user 消息：{history:#?}"
            );
            prev = role;
        }
    }
    // ── 瘦身护栏的纯函数证据（2026-10-24；CMD-085 后只保留确定性部分）──────────
    //
    // 只测 `guard_elision_plan`（纯函数、不碰网络）：它只按「最近仍在被引用的文件」
    // 收缩名单，并按实际体积重算 `sigma` / `net`。

    fn plan_with(picked: Vec<(usize, usize, usize)>, delta: usize) -> ElidePlan {
        let sigma = picked.iter().map(|(_, _, n)| *n).sum();
        ElidePlan {
            sigma,
            delta,
            net: sigma as i128 * ELIDE_PAYBACK_REQUESTS as i128
                - delta as i128 * CACHE_HIT_DISCOUNT as i128,
            picked,
        }
    }

    /// 构造一条 `tool_result` 消息（护栏只看 `content` 字符串）。
    fn tool_result_msg(text: &str) -> Value {
        json!({"role": "user", "content": [{"type": "tool_result", "content": text}]})
    }

    /// 没有命中 ⇒ 逐字段原样（护栏不得改变任何东西）。
    #[test]
    fn guard_is_identity_when_nothing_is_protected() {
        let h = vec![tool_result_msg(&"z".repeat(50_000))];
        let plan = plan_with(vec![(0, 0, 50_000)], 100);
        assert_eq!(guard_elision_plan(plan.clone(), &h), plan);
    }

    /// 构造一条 `tool_use` 消息（护栏靠它拿候选的文件路径）。
    fn tool_use_msg(id: &str, file_path: &str) -> Value {
        json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": file_path}}
        ]})
    }

    /// 构造一条带 `tool_use_id` 的 `tool_result` 消息。
    fn tool_result_for(id: &str, text: &str) -> Value {
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": text}
        ]})
    }

    /// 最近一轮提到过的文件 ⇒ 不瘦身；只提到别的文件 ⇒ 照旧。
    #[test]
    fn guard_protects_files_referenced_in_the_recent_tail() {
        let mut h = vec![
            tool_use_msg("t1", "notes/a.md"),
            tool_result_for("t1", &"x".repeat(50_000)),
            tool_use_msg("t2", "notes/c.md"),
            tool_result_for("t2", &"y".repeat(30_000)),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            h.push(json!({"role": "user", "content": [{"type": "text", "text": format!("继续看 notes/a.md 第 {i} 段")}]}));
        }
        let plan = plan_with(vec![(1, 0, 50_000), (3, 0, 30_000)], 100);
        let out = guard_elision_plan(plan, &h);
        assert_eq!(out.picked, vec![(3, 0, 30_000)], "被引用的 a.md 应保留");
    }

    /// 最近一轮只提到别的文件 ⇒ 逐字段原样。
    #[test]
    fn guard_does_not_protect_unrelated_files() {
        let mut h = vec![
            tool_use_msg("t1", "notes/a.md"),
            tool_result_for("t1", &"x".repeat(50_000)),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            h.push(json!({"role": "user", "content": [{"type": "text", "text": format!("继续看 notes/b.md 第 {i} 段")}]}));
        }
        let plan = plan_with(vec![(1, 0, 50_000)], 100);
        assert_eq!(guard_elision_plan(plan.clone(), &h), plan);
    }
    /// 造一段历史：`tool_chars` 大小的 tool_result 躺在**瘦身范围**里，其后是
    /// `COMPACT_KEEP_TAIL` 条 `tail_chars` 大小的文本消息（都在保留尾部里）。
    ///
    /// 尾部大小是构造「净亏」局面的旋钮：尾部**不是候选**（不在瘦身范围），瘦身也不动它，
    /// 所以它只进 Δ —— `tail_chars × COMPACT_KEEP_TAIL > tool_chars` 就是「省小废大」。
    /// 2026-10-01 起这段历史**必须带工具名**：工具分级瘦身靠 `tool_use_id` 反查
    /// `tool_use.name`，而配不出名字的结果一律不瘦（`elidable_tool(None) == false`）。
    /// 这不是测试的权宜之计 —— 真实历史里端点**硬校验** `tool_use`/`tool_result` 的配对，
    /// 所以造数据必须照真实形态来。副作用：tool_result 的下标从 1 变成 **2**。
    fn history_for_elide(tool_chars: usize, tail_chars: usize) -> (Vec<Value>, Value) {
        history_for_elide_tool("Read", tool_chars, tail_chars)
    }

    // ── CMD-129B：按 Todo 里程碑折叠只读探查块 ────────────────────────

    /// 造一段「一个待办期间」的历史：Read/Grep 的大块 + 一条 Edit 回执 + 一条验证命令。
    fn todo_span_history() -> Vec<Value> {
        vec![
            json!({"role":"user","content":[{"type":"text","text":"做第一件事"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"a.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"r1","content":"R".repeat(9_000)}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"g1","name":"Grep","input":{"pattern":"x"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"g1","content":"G".repeat(8_000)}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"a.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"e1","content":"EDIT-RECEIPT-KEEP-ME"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"c1","name":"PowerShell","input":{"command":"cargo test"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"c1","content":"VERIFY-RESULT-KEEP-ME"}
            ]}),
        ]
    }

    /// 只读探查块折成桩；写类回执与验证输出**原样保留**；消息条数与配对不变。
    #[test]
    fn fold_shrinks_read_only_probes_and_keeps_receipts() {
        let mut history = todo_span_history();
        let len_before = history.len();
        let outcome = fold_completed_todo_span(&mut history, 1, len_before, "改标题");

        assert_eq!(outcome.folded_tool_results, 2, "Read + Grep 两条可折叠");
        assert!(outcome.is_effective(), "确实省了字符才算有效折叠");
        assert_eq!(history.len(), len_before, "绝不增删消息（配对不能坏）");

        for (idx, id) in [(2usize, "r1"), (4usize, "g1")] {
            let body = history[idx]["content"][0]["content"].as_str().unwrap();
            assert!(body.starts_with("[里程碑]"), "{id} 应换成里程碑桩");
            assert!(
                body.chars().count() <= TODO_FOLD_STUB_MAX_CHARS,
                "{id} 桩必须 <= {TODO_FOLD_STUB_MAX_CHARS} 字符"
            );
        }
        assert_eq!(
            history[6]["content"][0]["content"].as_str().unwrap(),
            "EDIT-RECEIPT-KEEP-ME"
        );
        assert_eq!(
            history[8]["content"][0]["content"].as_str().unwrap(),
            "VERIFY-RESULT-KEEP-ME"
        );
        assert_eq!(history[1]["content"][0]["name"].as_str().unwrap(), "Read");
        assert_eq!(history[3]["content"][0]["name"].as_str().unwrap(), "Grep");
    }

    /// 区间之外（冻结前缀 / 更早待办）一律不碰。
    #[test]
    fn fold_only_touches_the_given_span() {
        let mut history = vec![
            json!({"role":"system","content":"SYSTEM-PREFIX-KEEP"}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"old","name":"Read","input":{"file_path":"old.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"old","content":"O".repeat(9_000)}
            ]}),
        ];
        history.extend_from_slice(&todo_span_history()[1..]);
        let prefix_before = history[0].to_string();
        let old_block = history[2]["content"][0]["content"]
            .as_str()
            .unwrap()
            .to_string();

        let span_end = history.len();
        let outcome = fold_completed_todo_span(&mut history, 3, span_end, "第二件事");
        assert_eq!(outcome.folded_tool_results, 2);
        assert_eq!(history[0].to_string(), prefix_before, "系统前缀不能动");
        assert_eq!(
            history[2]["content"][0]["content"].as_str().unwrap(),
            old_block,
            "区间外的更早待办块不能动"
        );
    }

    /// 已经折过的不再折（桩里套桩 = 纯浪费），空区间也不产出事件。
    #[test]
    fn fold_is_idempotent_and_ignores_empty_spans() {
        let mut history = todo_span_history();
        let len = history.len();
        let first = fold_completed_todo_span(&mut history, 1, len, "改标题");
        assert_eq!(first.folded_tool_results, 2);
        let second = fold_completed_todo_span(&mut history, 1, len, "改标题");
        assert_eq!(second.folded_tool_results, 0, "已折叠的不再折叠");
        assert!(!second.is_effective());

        let empty = fold_completed_todo_span(&mut history, 5, 5, "x");
        assert!(!empty.is_effective());
    }

    /// 阈值输入只数「可折叠的只读结果」，写类回执与验证输出不计入。
    #[test]
    fn foldable_chars_counts_only_read_only_probes() {
        let history = todo_span_history();
        assert_eq!(
            foldable_chars_since(&history, 0),
            17_000,
            "9k + 8k = 17k；回执 / 验证输出不计"
        );
        assert_eq!(foldable_chars_since(&history, history.len()), 0);
    }

    /// 里程碑桩确定性且带硬上限。
    #[test]
    fn milestone_stub_is_deterministic_and_capped() {
        let a = todo_milestone_stub("改标题", "Read", 9_000);
        let b = todo_milestone_stub("改标题", "Read", 9_000);
        assert_eq!(a, b, "同输入恒同输出");
        assert!(a.chars().count() <= TODO_FOLD_STUB_MAX_CHARS);
        assert!(a.contains("改标题"));
        assert!(!a.contains("重跑"), "桩里不许出现「重跑即可恢复」这类诱导措辞");

        let long = todo_milestone_stub(&"长".repeat(500), "Read", 1);
        assert!(long.chars().count() <= TODO_FOLD_STUB_MAX_CHARS);
    }

    /// 可折叠集合是闭集：写类回执 / 验证命令 / 未知工具都不许折。
    #[test]
    fn foldable_tool_whitelist_is_closed() {
        for ok in ["Read", "Grep", "Glob", "ListDir"] {
            assert!(todo_foldable_tool(Some(ok)), "{ok} 是可重现的只读探查");
        }
        for no in [
            "Edit",
            "Write",
            "ApplyPatch",
            "NotebookEdit",
            "Cmd",
            "PowerShell",
            "Agent",
            "TodoWrite",
        ] {
            assert!(!todo_foldable_tool(Some(no)), "{no} 绝不许折");
        }
        assert!(!todo_foldable_tool(None), "认不出工具名 ⇒ 保守不折");
    }

    /// 同上，但指定工具名 —— 用来钉「哪些工具的结果可瘦」这条纪律。
    fn history_for_elide_tool(
        tool_name: &str,
        tool_chars: usize,
        tail_chars: usize,
    ) -> (Vec<Value>, Value) {
        let big = json!("x".repeat(tool_chars));
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"tu1","name":tool_name,"input":{"file_path":"x"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tu1","content":big.clone()}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"user","content":[
                {"type":"text","text":format!("t{i}:{}", "y".repeat(tail_chars))}
            ]}));
        }
        (history, big)
    }

    /// 成本模型（A15）：**省下的 < 废掉的** ⇒ 一个字都不许动。
    ///
    /// 旧闸门只看「可省体积 ÷ 上下文体积」，看不见**代价的位置** —— 这里刻意造出
    /// 「总量很小、但被改的那条后面拖着一整段」（省 3000 / 废 2.4 万）：旧闸门会放行，
    /// 新模型必须否决 —— 放行就是白废一段前缀缓存（A15 的起因）。
    #[test]
    fn elide_is_skipped_when_it_costs_more_than_it_saves() {
        let (mut history, big) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 0, "省 3000 废 2.4 万 ⇒ 判为省小废大，不该动手");
        assert_eq!(out.dropped, 0, "瘦身档永不丢弃整条消息");
        assert_eq!(history[2]["content"][0]["content"], big, "历史必须逐字节原样保留");
    }

    /// 成本模型：**省下的 > 废掉的** ⇒ 动手。
    #[test]
    fn elide_proceeds_when_it_saves_more_than_it_costs() {
        let (mut history, big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 1);
        assert_ne!(history[2]["content"][0]["content"], big);
        let text = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(text.starts_with("[已折叠]"), "瘦身后要留下事实定位串：{text}");
        assert!(text.contains("Read"), "定位串必须带工具名：{text}");
        assert!(!text.contains("re-run to recover"), "绝不诱导模型重跑：{text}");
    }

    /// CMD-075：被折叠的 `tool_result` 留下的是**事实定位串**（工具名 + 参数），
    /// 不是诱导模型重跑的占位语。范围参数要收成 `path:start-end`。
    #[test]
    fn elided_locator_is_factual_and_never_says_rerun() {
        let locator = elided_locator(
            "Read",
            &json!({"file_path": "pet.rs", "offset": 2730, "limit": 71}),
        );
        assert_eq!(locator, "[已折叠] Read pet.rs:2730-2800");

        let locator = elided_locator("Grep", &json!({"pattern": "Escape", "path": "src"}));
        assert_eq!(locator, "[已折叠] Grep \"Escape\" in src");

        let locator = elided_locator("Grep", &json!({"pattern": "Escape"}));
        assert_eq!(locator, "[已折叠] Grep \"Escape\"");

        let locator = elided_locator("Cmd", &json!({"command": "cargo test --bins"}));
        assert!(locator.starts_with("[已折叠] Cmd cargo test --bins"), "{locator}");
        assert!(!locator.contains("re-run to recover"), "绝不写重跑诱导语：{locator}");
    }

    /// CMD-075：纯机械瘦身（只折叠旧工具结果、没丢消息也没摘要）
    /// ⇒ 不生成任何占位结论，也不该给用户弹 `context_compacted` 卡片。
    #[test]
    fn mechanical_elision_writes_no_placeholder_conclusions_and_no_card() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-elide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let (mut history, big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert!(out.elided > 0, "这组数据必须真的折叠了工具结果");
        assert_eq!(out.dropped, 0, "Elide 档永不丢整条消息");

        let folded = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(folded.starts_with("[已折叠] Read x"), "原位要留事实定位串：{folded}");
        assert_ne!(history[2]["content"][0]["content"], big);

        let restored = restore_after_compaction(
            &cfg,
            &mut history,
            &out.dropped_msgs,
            &out.elided_msgs,
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );
        assert!(restored.summary.is_empty(), "没丢消息就不该有摘要");
        assert!(conclusions::load(&dir, tools::MemoryScope::Global).is_empty(),
            "机械瘦身不得写占位结论");

        let blob = serde_json::to_string(&history).unwrap();
        assert!(!blob.contains("re-run to recover"), "历史里不得出现重跑诱导语");
        assert!(!blob.contains("consulted earlier"), "历史里不得出现占位结论");
        assert!(
            !should_emit_compaction_card(out.elided, out.dropped, None),
            "纯机械瘦身不得弹伪造的结论卡片"
        );
        // 真摘要 / 真丢弃仍要发卡片；手动 0/0 回执也保留。
        assert!(should_emit_compaction_card(2, 3, Some("## Goal\n继续")));
        assert!(should_emit_compaction_card(0, 0, None));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 成本模型只动**净收益最大**的那一段：靠前那条大块若「连累的后缀太长」就留着不动。
    ///
    /// 这正是 backlog 候选手段②「瘦身从靠近尾部开始」的自然结果 —— 枚举「最靠前被瘦身的块」
    /// 取净收益最大的 k，不必另加规则。
    #[test]
    fn elide_picks_the_segment_with_the_best_net_gain() {
        // 两条大结果都要**配出工具名**（2026-10-01 起的工具分级，见 history_for_elide 的注）
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a1","name":"Read","input":{"file_path":"a"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"a1","content":"a".repeat(3_000)}
            ]}),
            // 中间夹一段**非候选**的大文本：动上面那条要连它一起作废 ⇒ 不划算
            json!({"role":"assistant","content":[{"type":"text","text":"z".repeat(50_000)}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Read","input":{"file_path":"b"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","content":"b".repeat(30_000)}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"user","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 1, "只该动净收益更大的那一条（靠后那条）");
        assert_eq!(
            history[2]["content"][0]["content"].as_str().map(str::len),
            Some(3_000),
            "靠前那条要原样留着 —— 动它得连 5 万字一起作废"
        );
        assert!(
            history[5]["content"][0]["content"].as_str().unwrap().starts_with("[已折叠]"),
            "靠后那条（后缀短 ⇒ 净收益胜出）应当被瘦身"
        );
    }

    /// `Drop` / `Force` 是防 400 的安全刚需 —— **不走成本模型**：净亏也照压。
    #[test]
    fn drop_and_force_ignore_the_cost_model() {
        let (mut history, big) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert_eq!(out.elided, 1, "Drop 是水位刚需，不许被成本模型拦下");
        assert_eq!(out.dropped, 0, "砍得动 tool_result 时不必丢整条消息");
        assert_ne!(history[2]["content"][0]["content"], big);

        let (mut history, _) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Force, 100_000);
        assert_eq!(out.elided, 1, "Force 是 400 兜底，不许被成本模型拦下");
    }

    /// 工具分级瘦身（2026-10-01）：**只瘦可重现的结果**。
    ///
    /// 三组数据刻意造得完全一样（同体积、同净亏局面），唯一的变量是**工具名** ——
    /// 于是断言失败时能直接读出「是哪一类被判错了」。第三条是对照组：证明前两条
    /// 不是「什么都没发生」（否则一个恒真的 bug 也能让这个用例通过）。
    ///
    /// 用 `ElideCold` 而不是 `Drop` 验证分级本身：冷档**永不丢整条消息**，
    /// 于是「没瘦」只能归因于分级判据，不会与「整条被丢」混在一起
    /// （后者的行为单独由 `drop_still_evicts_what_the_grade_refuses_to_slim` 钉住）。
    #[test]
    fn tool_grade_keeps_subagent_reports_but_slims_reproducible_results() {
        // 子代理报告**不可重现**：子代理的中间过程不进主对话，报告是唯一产物
        let (mut history, big) = history_for_elide_tool("Agent", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 0, "压掉子代理报告 = 永久失忆，代价远高于省下的体积");
        assert_eq!(out.dropped, 0, "冷档永不丢整条消息");
        assert_eq!(history[2]["content"][0]["content"], big, "报告必须逐字节原样留着");

        // MCP 工具同理（`mcp__*` 永远不在白名单里）
        let (mut history, big) = history_for_elide_tool("mcp__github__search", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 0, "MCP 结果同样不可重现");
        assert_eq!(history[2]["content"][0]["content"], big);

        // 同一局面换成 `Read` ⇒ 该瘦
        let (mut history, big) = history_for_elide_tool("Read", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 1, "Read 的结果重跑一次就能拿回来，该瘦");
        assert_ne!(history[2]["content"][0]["content"], big);
    }

    /// Summarize 档：**不先瘦身**，直接把旧原文交给摘要模型（否则摘要只看到 [elided]）。
    #[test]
    fn summarize_mode_drops_raw_context_instead_of_eliding_it() {
        let (mut history, big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Summarize, 100_000);
        assert_eq!(out.elided, 0, "Summarize 不能先瘦身");
        assert!(out.dropped > 0, "Summarize 必须丢掉旧消息交给摘要");
        assert!(
            out.dropped_msgs.iter().any(|m| {
                m.to_string().contains("tool_result") && m.to_string().contains(&big.to_string())
            }),
            "被丢原文必须保留完整 tool_result，供摘要模型提取证据"
        );
    }

    /// 压缩的**顺序口径**（§待办 3-16 P1-6）：「先瘦可重取的 tool_result，再（只在瘦不下
    /// 来时）丢整条消息」。`can_drop = (elided == 0)` 那一行就是这条口径的实现 ——
    /// 这次瘦身成功 ⇒ 一条消息都不许丢，否则等于把刚省下来的又白丢一遍。
    #[test]
    fn drop_mode_elides_first_and_only_drops_when_nothing_was_elided() {
        let (mut history, _big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(out.elided > 0, "Drop 档先瘦可重取的大块 tool_result");
        assert_eq!(out.dropped, 0, "瘦下来了就不该再丢整条消息");
        assert!(
            history.iter().any(|m| {
                m["content"][0]["content"]
                    .as_str()
                    .map(|s| s.starts_with("[已折叠]"))
                    .unwrap_or(false)
            }),
            "原位置应换成指针块，而不是把消息删掉"
        );
    }

    /// ⚠️ **已知权衡，如实钉住**（2026-10-01；2026-10-14 补注）：`Drop` 档是 0.95 水位的
    /// **安全刚需** —— 「挤不出来（瘦不动）就丢整条消息」。所以**工具分级（elidable 那一层）
    /// 拦不住丢弃**：不可瘦的结果在 `Drop` 档下仍然可能被整条丢掉。
    ///
    /// 2026-10-14 的语义分层（S0）给 Drop **加了一层按层排序**，但它只保护 **L1 / L4**
    /// （用户诉求 / 失败证据）；`Agent` 报告这类**不可重取批量结果 = L6**，仍属「优先丢弃」
    /// 的层 ⇒ 本用例的结论不变。**写在这里是为了防止以后误以为「子代理报告永不丢」**。
    #[test]
    fn drop_still_evicts_what_the_grade_refuses_to_slim() {
        let (mut history, _) = history_for_elide_tool("Agent", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert_eq!(out.elided, 0, "分级不许瘦它");
        assert!(out.dropped > 0, "瘦不动 ⇒ Drop 档转而丢整条消息（安全刚需）");
    }

    /// 语义分层（S0，第 2 步）：`Drop` **优先丢 L6 噪声、保 L4 失败证据**。
    ///
    /// 造法：head 用户诉求 → 两条噪声 → 一次 `is_error` 的失败尝试 → 尾部。
    /// 若不按层丢，`natural_cut` 会把失败证据一起丢掉；按层丢则边界收缩到失败证据之前。
    #[test]
    fn drop_prefers_noise_over_failed_evidence() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n1"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n2"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Cmd","input":{"command":"cargo test"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","is_error":true,"content":"error: boom"}
            ]}),
            json!({"role":"assistant","content":[{"type":"text","text":"继续"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        // len = 14；natural_cut = 14 - 8 = 6（> 失败证据所在的下标 4）
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(out.dropped > 0, "前面的噪声应当被丢掉：{}", out.dropped);
        assert!(
            history.iter().any(|m| m["content"][0]["is_error"].as_bool() == Some(true)),
            "失败证据（L4）必须留在 history 里，不因体积丢弃"
        );
        assert!(
            !history.iter().any(|m| m["content"][0]["text"].as_str() == Some("n1"))
                && !history.iter().any(|m| m["content"][0]["text"].as_str() == Some("n2")),
            "前面的噪声（L6）应当已被丢掉"
        );
    }

    /// 语义分层（S0）：**L4 不因体积消失** —— 失败证据躺在深处、`natural_cut` 越过它时，
    /// `Drop` 档必须把边界收缩到它之前（保留在 history）。
    #[test]
    fn failed_evidence_survives_compaction() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"把 parse_args 改对"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"先看看"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Cmd","input":{"command":"cargo test --bins"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","is_error":true,
                 "content":"error: cannot find macro parse_args_panics"}
            ]}),
        ];
        // 后面垫足够多的噪声，使 natural_cut 落在失败证据之后（下标 3）。
        for i in 0..(COMPACT_KEEP_TAIL + 4) {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        // len = 16；natural_cut = 8（越过失败证据）
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(
            history.iter().any(|m| m["content"][0]["is_error"].as_bool() == Some(true)),
            "L4 不因体积消失：必须保留在 history（或进摘要 / 索引）"
        );
        assert!(out.dropped > 0, "其余噪声仍应被丢弃：{}", out.dropped);
    }

    /// 语义分层（S0）：**用户诉求（L1）不被丢** —— head 那条 + 中段那条都要活过 `Drop`。
    #[test]
    fn pinned_user_request_survives() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"原始诉求：修渲染层"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n1"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n2"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n3"}]}),
            json!({"role":"user","content":[{"type":"text","text":"第二个诉求：别动 docs"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        // len = 13；natural_cut = 5（包含中段用户诉求）
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(out.dropped > 0, "前面的噪声应当被丢");
        assert_eq!(
            history[0]["content"][0]["text"].as_str(),
            Some("原始诉求：修渲染层"),
            "head 用户诉求必须保留在 0 号位"
        );
        assert!(
            history
                .iter()
                .any(|m| m["content"][0]["text"].as_str() == Some("第二个诉求：别动 docs")),
            "中段用户诉求（L1）也不因体积丢弃"
        );
    }

    /// 语义分层（S0）：**配对完整** —— 边界恰好落在 `tool_result` 上时必须退到安全的配对边界，
    /// 被丢段不会产生「`tool_result` 无对应 `tool_use`」的孤儿。
    #[test]
    fn drop_does_not_orphan_tool_results() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a1","name":"Read","input":{"file_path":"a"}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a1","content":"A"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a2","name":"Read","input":{"file_path":"b"}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a2","content":"B"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a3","name":"Read","input":{"file_path":"c"}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a3","content":"C"}]}),
        ];
        for i in 0..(COMPACT_KEEP_TAIL - 3) {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        // len = 12；natural_cut = 12 - 8 = 4，正好指向 a2 的 tool_result（配对边界用例）
        let mut h = history.clone();
        let out = compact_history(&mut h, Compact::Drop, 100_000);
        assert!(out.dropped > 0, "这个用例必须真的丢过东西，否则没测到配对");
        // 配对完整：history 里任何 tool_result 都必须有对应的 tool_use。
        let uses: std::collections::HashSet<String> = h
            .iter()
            .filter_map(|m| m.get("content").and_then(Value::as_array))
            .flatten()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            .filter_map(|b| b.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        for m in &h {
            let Some(blocks) = m.get("content").and_then(Value::as_array) else {
                continue;
            };
            for b in blocks {
                if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                assert!(uses.contains(id), "tool_result {id} 成了孤儿（无配对 tool_use）");
            }
        }
    }

    /// 白名单是**闭集**：认不出名字的（`None`）一律不瘦 —— 分不清就按「不可重现」处理。
    #[test]
    fn elidable_tool_whitelist_is_closed() {
        for ok in ["Read", "Grep", "Glob", "Cmd", "PowerShell", "WebFetch", "WebSearch"] {
            assert!(elidable_tool(Some(ok)), "{ok} 可重现，应当可瘦");
        }
        for no in ["Agent", "Skill", "TodoWrite", "Remember", "SessionSearch", "mcp__x__y"] {
            assert!(!elidable_tool(Some(no)), "{no} 不可重现，绝不许瘦");
        }
        assert!(!elidable_tool(None), "认不出工具名 ⇒ 保守不瘦");
    }

    /// append-only（P6 全量形态）：折算后不会撞预算 ⇒ **一条消息都不丢**，只把大块换成指针。
    #[test]
    fn append_only_keeps_every_message_when_elision_is_enough() {
        let (mut history, big) = history_for_elide_tool("Read", 30_000, 1_000);
        let len_before = history.len();
        let out = compact_history(&mut history, Compact::AppendOnly, 120_000);
        assert_eq!(out.elided, 1, "可重现大块应被换成指针");
        assert_eq!(out.dropped, 0, "折算后仍有余量 ⇒ 不丢消息");
        assert_eq!(history.len(), len_before, "append-only 不改变消息条数");
        assert_ne!(history[2]["content"][0]["content"], big);
    }

    /// append-only：折算后**仍会撞预算** ⇒ 回落到今天的 `Drop`（层感知 + 护栏都照旧）。
    #[test]
    fn append_only_falls_back_to_drop_when_the_estimate_still_overflows() {
        let (mut history, _) = history_for_elide_tool("Read", 30_000, 1_000);
        let len_before = history.len();
        let out = compact_history(&mut history, Compact::AppendOnly, 5_000_000);
        assert_eq!(out.elided, 1, "回落之前仍先把能瘦的瘦掉");
        assert!(out.dropped > 0, "折算后仍超预算必须丢整条（否则下一请求直接 400）");
        assert!(history.len() < len_before);
    }

    /// append-only 与 `Elide` 的关键差别：**尾部也瘦**（只保最近 2 条）。
    /// 大块落在 `len-3` ⇒ `Elide`（保 8 条）不碰它，append-only 会瘦它。
    #[test]
    fn append_only_elides_inside_the_normal_keep_tail() {
        let big = json!("z".repeat(30_000));
        let build = || {
            let mut h = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
            for i in 0..6 {
                h.push(json!({"role":"assistant","content":[{"type":"text","text":format!("n{i}")}]}));
            }
            h.push(json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"f.txt"}}
            ]}));
            h.push(json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":big.clone()}
            ]}));
            for i in 0..2 {
                h.push(json!({"role":"assistant","content":[{"type":"text","text":format!("d{i}")}]}));
            }
            // len = 11；大块在下标 8 = len-3（在 `Elide` 的保留尾部内、在 append-only 的 2 条外）
            h
        };
        let mut plain = build();
        let out = compact_history(&mut plain, Compact::Elide, 100_000);
        assert_eq!(out.elided, 0, "Elide 保最近 8 条 ⇒ 不碰尾部的大块");
        assert_eq!(plain[8]["content"][0]["content"], big);

        let mut append = build();
        let out = compact_history(&mut append, Compact::AppendOnly, 100_000);
        assert_eq!(out.elided, 1, "append-only 只保最近 2 条 ⇒ 尾部的大块也换成指针");
        assert_ne!(append[8]["content"][0]["content"], big);
        assert_eq!(out.dropped, 0);
    }

    /// append-only 的回落判据是**保守**的：体积未知（`measured == 0`）⇒ 直接回落；
    /// 折算用 4 字符 ≈ 1 token（估少不估多）。
    #[test]
    fn append_only_must_drop_is_conservative() {
        assert!(append_only_must_drop(0, 400_000), "体积未知 ⇒ 回落，不拿 400 赌");
        assert!(!append_only_must_drop(100_000, 0), "100k < 128k ⇒ 不回落");
        assert!(append_only_must_drop(200_000, 0), "200k ≥ 128k ⇒ 必须回落");
        // 省 40 万字 ≈ 10 万 token（4 字/token）⇒ 200k - 100k = 100k < 128k ⇒ 不回落。
        assert!(!append_only_must_drop(200_000, 400_000));
    }

    /// 语义分层（S0）：`classify_message_layer` 是**确定性纯函数**，六层各一例。
    #[test]
    fn layer_classification_covers_every_layer() {
        // L1：用户非合成文本 = 诉求 / 任务目标（保原文）
        let l1 = json!({"role":"user","content":[{"type":"text","text":"帮我把 parse_args 改对"}]});
        assert_eq!(classify_message_layer(&l1, None), Layer::L1);
        // 合成消息（以 `[` 开头）不算「用户的话」⇒ 落 L6
        let synthetic = json!({"role":"user","content":[{"type":"text","text":"[summary of earlier]"}]});
        assert_eq!(classify_message_layer(&synthetic, None), Layer::L6);

        // L2：assistant 的工具调用（工作结论 / 决策）
        let l2 = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"a","name":"Read","input":{"file_path":"x"}}
        ]});
        assert_eq!(classify_message_layer(&l2, Some("Read")), Layer::L2);

        // L3：TodoWrite 的未决待办
        let l3 = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"t","name":"TodoWrite","input":{"todos":[]}}
        ]});
        assert_eq!(classify_message_layer(&l3, Some("TodoWrite")), Layer::L3);

        // L3：TaskPhase 的阶段标题 / 小总结（2026-11-21，长跑里最容易被压缩掉）
        let l3_phase = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"p","name":"TaskPhase","input":{"state":"done","summary":"ok"}}
        ]});
        assert_eq!(
            classify_message_layer(&l3_phase, Some("TaskPhase")),
            Layer::L3
        );

        // L4：`is_error` 的失败证据 —— 即使工具本身可重取（Cmd）也判 L4，**不是** L5
        let l4 = json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"b","is_error":true,"content":"error: boom"}
        ]});
        assert_eq!(classify_message_layer(&l4, Some("Cmd")), Layer::L4);

        // L5：可重取工具的结果（重跑即得）
        let l5 = json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"r","content":"file body"}
        ]});
        assert_eq!(classify_message_layer(&l5, Some("Read")), Layer::L5);
        // 不可重取（Agent / MCP）的结果**不是** L5（照旧不可瘦身）
        assert_eq!(classify_message_layer(&l5, Some("Agent")), Layer::L6);

        // L6：assistant 纯文本 = 纯过程性噪声
        let l6 = json!({"role":"assistant","content":[{"type":"text","text":"好的，我来处理"}]});
        assert_eq!(classify_message_layer(&l6, None), Layer::L6);
    }

    /// 冷缓存档（2026-10-01）：缓存已过期 ⇒ **不走成本模型**，净亏也照瘦；
    /// 但「永不丢整条消息」这条纪律与 `Elide` 一致。
    #[test]
    fn cold_elide_ignores_the_cost_model_and_never_drops() {
        // 与 `elide_is_skipped_when_it_costs_more_than_it_saves` **同一组数据**
        // （省 3000 / 废 2.4 万）：热档判「省小废大」不动手，冷档必须动手 ——
        // 差别只该来自「端点那份缓存还在不在」，不该来自别的地方。
        let (mut history, _) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 0, "热档：省小废大 ⇒ 一个字都不动");

        let (mut history, big) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 1, "冷档：缓存本来就过期了，Δ 的代价是 0 ⇒ 照瘦");
        assert_eq!(out.dropped, 0, "冷档同样永不丢整条消息");
        let text = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(text.starts_with("[已折叠]"), "冷档的定位串形状与热档一致：{text}");
        assert_ne!(history[2]["content"][0]["content"], big);
    }
    /// 判据本体是纯函数：**位置**决定收益（σ）与代价（Δ），钉死四种局面。
    #[test]
    fn worthwhile_elisions_decides_by_positions() {
        let text = |s: &str| json!({"role":"user","content":[{"type":"text","text":s}]});
        let tool = |n: usize| {
            json!({"role":"user","content":[{"type":"tool_result","content":"x".repeat(n)}]})
        };

        // ① 没有候选 → 什么都不做
        let p = worthwhile_elisions(&[text("hi")], &[]);
        assert!(p.picked.is_empty() && p.sigma == 0 && p.delta == 0 && p.net == 0);

        // ② 单候选、后面拖着一大段非候选 ⇒ 净亏：否决，但把数字带出来供日志
        let h = vec![text("hi"), tool(3_000), text(&"z".repeat(50_000))];
        let p = worthwhile_elisions(&h, &[(1, 0, 3_000)]);
        assert!(p.net < 0, "省 3000 废 5 万 ⇒ 净亏：{}", p.net);
        assert!(p.picked.is_empty(), "净亏时不许挑出任何一段");
        assert_eq!(p.sigma, 3_000);
        assert!(p.delta > 50_000, "Δ 要把后缀里那段非候选也算进去：{}", p.delta);

        // ③ 后缀里两条候选：最好的 k 在最靠前 ⇒ k 之后**全瘦**，σ 是后缀候选之和
        let h = vec![text("hi"), tool(3_000), tool(30_000)];
        let p = worthwhile_elisions(&h, &[(1, 0, 3_000), (2, 0, 30_000)]);
        assert!(p.net > 0);
        assert_eq!(p.sigma, 33_000);
        assert_eq!(p.picked.len(), 2);

        // ④ 两条候选中间夹一大段非候选 ⇒ 最优的 k 落在**后面**那条
        let h = vec![text("hi"), tool(3_000), text(&"z".repeat(200_000)), tool(30_000)];
        let p = worthwhile_elisions(&h, &[(1, 0, 3_000), (3, 0, 30_000)]);
        assert_eq!(p.picked, vec![(3, 0, 30_000)], "只挑净收益最大的那一段");
        assert_eq!(p.sigma, 30_000);
        assert!(p.net > 0);
    }

    /// backlog §8.3：丢弃历史时，「当前任务清单」必须活下来（否则模型会跑偏）。
    #[test]
    fn task_snapshot_survives_a_drop() {
        // 历史：用户提问（head，丢弃逻辑刻意保留它）→ TodoWrite → 它的 tool_result → 一堆后续消息。
        // 后续消息要够多，保证 drop 区间 [head, cut) 覆盖到 TodoWrite 那两条。
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"TodoWrite",
                "input":{"todos":[
                    {"content":"改 build-release.ps1","status":"completed","activeForm":"改脚本"},
                    {"content":"继续 docs 未完成任务","status":"in_progress","activeForm":"做任务"}
                ]}
            }]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }

        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0, "Force 档必须真的丢了消息，否则这个用例没测到东西");
        assert!(
            !history.iter().any(has_todo_write),
            "原始 TodoWrite 消息应当已被丢弃 —— 快照是唯一的幸存者"
        );

        let snap = history
            .iter()
            .find(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.contains(TASK_SNAPSHOT_HEADER))
                    .unwrap_or(false)
            })
            .expect("应当把任务快照钉回历史");
        assert_eq!(snap["role"].as_str(), Some("user"), "快照必须是 user 文本消息（配对结构无关）");
        let text = snap["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("继续 docs 未完成任务"), "快照要带上清单内容：{text}");
        assert!(text.contains("[in_progress]"), "快照要保留状态：{text}");
        assert!(text.contains("[completed]"), "快照要保留状态：{text}");

        // 位置：0 号位仍是那次提问（head 的语义不能被抢走）；快照并进同一条消息的前面，
        // 所以这里断言「那条 user 消息里同时有原始提问与快照」，而不是「快照单独一条」。
        let head_text = history[0]["content"][0]["text"].as_str().unwrap();
        assert_eq!(history[0]["role"], "user");
        assert!(
            head_text.contains("帮我改脚本"),
            "原始提问必须保留在开场那条 user 消息里：{head_text}"
        );
    }

    /// 没丢东西时**不插**快照 —— 原清单还在历史里，插了就是重复。
    #[test]
    fn task_snapshot_is_not_pinned_when_nothing_is_dropped() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"TodoWrite",
                "input":{"todos":[{"content":"a","status":"pending","activeForm":"a"}]}
            }]}),
        ];
        let out = compact_history(&mut history, Compact::Elide, 0);
        assert_eq!(out.dropped, 0);
        assert!(
            !history.iter().any(|m| m["content"][0]["text"]
                .as_str()
                .map(|t| t.contains(TASK_SNAPSHOT_HEADER))
                .unwrap_or(false)),
            "没丢消息时不该插快照"
        );
    }

    /// 取「最近一条」清单；空清单 / 空历史 / 结构不对都返回 None。
    #[test]
    fn task_snapshot_takes_the_latest_list() {
        let older = json!({"role":"assistant","content":[{
            "type":"tool_use","id":"a","name":"TodoWrite",
            "input":{"todos":[{"content":"旧的","status":"pending","activeForm":"旧的"}]}
        }]});
        let newer = json!({"role":"assistant","content":[{
            "type":"tool_use","id":"b","name":"TodoWrite",
            "input":{"todos":[{"content":"新的","status":"in_progress","activeForm":"新的"}]}
        }]});
        let snap = latest_todo_snapshot(&[older, newer]).expect("应当取到快照");
        assert!(snap.contains("新的") && !snap.contains("旧的"), "必须取最近一条：{snap}");

        assert!(latest_todo_snapshot(&[]).is_none(), "空历史没有快照");
        assert!(
            latest_todo_snapshot(&[json!({"role":"assistant","content":[{
                "type":"tool_use","id":"c","name":"TodoWrite","input":{"todos":[]}
            }]})])
            .is_none(),
            "空清单不该产出快照"
        );
    }
    /// 结论索引用例的最小 `Meta`（不碰磁盘 / 网络）。
    fn test_meta() -> conclusions::Meta<'static> {
        conclusions::Meta {
            ts: 1_000,
            scope: tools::MemoryScope::Global,
            turn: 1,
            session_id: "sess-test",
        }
    }

    /// 起一个**只服务一次请求**的本地 HTTP stub，返回 (端点 URL, 收到的请求体)。
    ///
    /// 为什么值得写：摘要压缩唯一真正没被单测覆盖的东西就是**它发出去的 HTTP 形状**
    /// —— 非流式、不带 tools、system 是提示词、messages 是单条 user。真打端点要花钱且不确定，
    /// 而用一个 stub 就能把这些**逐字节断言**下来，且进常规 `cargo test`（零成本、不联网）。
    fn start_stub_server(response_body: String) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let mut reader = std::io::BufReader::new(sock.try_clone().expect("clone sock"));
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 {
                    break;
                }
                let t = line.trim_end().to_string();
                if t.is_empty() {
                    break;
                }
                let lower = t.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_length];
            use std::io::Read as _;
            let _ = reader.read_exact(&mut body);
            let _ = tx.send(String::from_utf8_lossy(&body).to_string());

            use std::io::Write as _;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            let _ = sock.write_all(resp.as_bytes());
            let _ = sock.flush();
        });
        (format!("http://{addr}/v1/messages"), rx)
    }

    /// 多请求桩：按顺序为每个新连接返回一条响应，并把每个请求体发回。
    ///
    /// 单请求桩（上面的 `start_stub_server`）只能验证一次往返；摘要的「触顶重试」需要
    /// 第二个请求，所以单独加这一个，不改既有用例的语义。
    fn start_stub_sequence(responses: Vec<String>) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for response_body in responses {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut reader = std::io::BufReader::new(sock.try_clone().expect("clone sock"));
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                use std::io::Read as _;
                let _ = reader.read_exact(&mut body);
                let _ = tx.send(String::from_utf8_lossy(&body).to_string());

                use std::io::Write as _;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                let _ = sock.write_all(resp.as_bytes());
                let _ = sock.flush();
            }
        });
        (format!("http://{addr}/v1/messages"), rx)
    }

    /// 摘要压缩的**请求形状 + 响应解析**（零成本、不联网）。
    ///
    /// 覆盖：`stream:false` / `max_tokens` / `system` 是提示词 / **不带 tools** / messages 是
    /// 单条 user 且内容是渲染后的原文；以及响应侧 `content[].text` 抽取 + `SUMMARY_HEADER` 前缀。
    #[test]
    fn summary_request_shape_and_response_parsing() {
        let canned = json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [
                {"type": "text", "text": "## Historical Task Snapshot\n继续验证 §8.2"}
            ],
            "usage": {"input_tokens": 100, "output_tokens": 42}
        })
        .to_string();
        let (endpoint, rx) = start_stub_server(canned);
        let cfg = cfg_pointing_at(&endpoint);

        // 造一段够长的被丢历史（必须过 SUMMARY_MIN_INPUT_CHARS）
        let dropped: Vec<Value> = (0..6)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(2_000))
                }]})
            })
            .collect();

        let (out, entries) =
            summarize_dropped(&cfg, &dropped, &test_meta(), None).expect("stub 返回正常时应当拿到摘要");
        assert!(out.starts_with(SUMMARY_HEADER), "摘要必须带固定表头：{out}");
        assert!(
            out.contains("继续验证 §8.2"),
            "必须用响应的 content[].text：{out}"
        );
        assert!(entries.is_empty(), "响应里没有结构化段 ⇒ 结论为空，调用方退到确定性抽取");

        let sent: Value =
            serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).expect("应当收到请求"))
                .expect("请求体是 JSON");
        assert_eq!(sent["stream"], json!(false), "摘要请求必须是非流式");
        assert_eq!(sent["max_tokens"], json!(SUMMARY_MAX_OUTPUT_TOKENS));
        let system = sent["system"].as_str().expect("system 必须是字符串");
        assert!(system.starts_with(SUMMARY_PROMPT), "system 必须以摘要提示词开头");
        assert!(
            system.contains(conclusions::INDEX_BEGIN)
                && system.contains(conclusions::INDEX_END),
            "摘要提示词末尾必须追加结构化结论段指令（否则索引没有模型侧来源）"
        );
        assert!(sent.get("tools").is_none(), "摘要请求不该带 tools");
        assert_eq!(sent["messages"].as_array().map(Vec::len), Some(1));
        assert_eq!(sent["messages"][0]["role"].as_str(), Some("user"));
        let text = sent["messages"][0]["content"][0]["text"]
            .as_str()
            .expect("渲染后的原文要放在 text 块里");
        for kept in ["m5:", "m4:", "m3:"] {
            assert!(text.contains(kept), "送进去的应当是被丢的原文（含 {kept}）");
        }
    }

    /// 输出触顶必须重试一次（2026-11-04）。
    ///
    /// 结构化结论段在输出**末尾**，模型写满 `max_tokens` 时最先被截掉；此前只在「空摘要」
    /// 时重试，于是每次压缩都留下「结构化结论 0 条」而不自知。这条用例同时钉住：
    /// ① 第一次请求用默认上限；② 第二次请求上限翻倍；③ 重试后能解析出结论。
    #[test]
    fn summary_retries_once_when_output_hits_max_tokens() {
        let truncated = json!({
            "id": "m1",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": "## Historical Task Snapshot\n继续验证"}],
            "usage": {"input_tokens": 100, "output_tokens": SUMMARY_MAX_OUTPUT_TOKENS}
        })
        .to_string();
        let ok = json!({
            "id": "m2",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": format!(
                "## Historical Task Snapshot\n继续验证\n\n{}\n[{{\"status\":\"verified\",\"conclusion\":\"缓存命中率已核对\",\"keywords\":[\"cache\"]}}]\n{}",
                conclusions::INDEX_BEGIN, conclusions::INDEX_END
            )}],
            "usage": {"input_tokens": 100, "output_tokens": 200}
        })
        .to_string();

        let (endpoint, rx) = start_stub_sequence(vec![truncated, ok]);
        let cfg = cfg_pointing_at(&endpoint);
        let (out, entries) =
            summarize_dropped(&cfg, &long_dropped(), &test_meta(), None).expect("重试后应当拿到摘要");
        assert!(!out.contains("缓存命中率已核对"), "结构化段不该留在摘要正文：{out}");
        assert_eq!(entries.len(), 1, "重试后结构化结论必须解析出来");

        let first: Value = serde_json::from_str(
            &rx.recv_timeout(Duration::from_secs(5))
                .expect("第一次请求"),
        )
        .expect("请求体是 JSON");
        let second: Value = serde_json::from_str(
            &rx.recv_timeout(Duration::from_secs(5))
                .expect("重试请求"),
        )
        .expect("请求体是 JSON");
        assert_eq!(first["max_tokens"], json!(SUMMARY_MAX_OUTPUT_TOKENS));
        assert_eq!(
            second["max_tokens"],
            json!(SUMMARY_MAX_OUTPUT_TOKENS * 2),
            "触顶后必须把 max_tokens 翻倍再试"
        );
    }

    /// 端点返回非 2xx / 非 JSON / 空摘要时，一律降级为 `None`（不能让整轮对话失败）。
    #[test]
    fn summary_failures_degrade_instead_of_erroring() {
        let meta = test_meta();
        // 非 JSON 的 200
        let (endpoint, _rx) = start_stub_server("not json at all".to_string());
        assert!(summarize_dropped(&cfg_pointing_at(&endpoint), &long_dropped(), &meta, None).is_none());

        // 200 但 content 为空
        let (endpoint, _rx) = start_stub_server(
            json!({"content": [], "usage": {"output_tokens": 0}}).to_string(),
        );
        assert!(summarize_dropped(&cfg_pointing_at(&endpoint), &long_dropped(), &meta, None).is_none());

        // 200 但文本全空白
        let (endpoint, _rx) = start_stub_server(
            json!({"content": [{"type": "text", "text": "   \n  "}]}).to_string(),
        );
        assert!(summarize_dropped(&cfg_pointing_at(&endpoint), &long_dropped(), &meta, None).is_none());

        // 连不上（端口 1）
        assert!(summarize_dropped(&cfg_for_tests(), &long_dropped(), &meta, None).is_none());
    }

    fn long_dropped() -> Vec<Value> {
        (0..6)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(2_000))
                }]})
            })
            .collect()
    }

    /// **真打端点**验「非流式摘要请求被接受」+ 摘要内容符合模板（需要外网 + 真实凭据）。
    ///
    /// 为什么 stub 用例不够：stub 只能证明**我们发出去的形状自洽**，证明不了**真端点接受它**
    /// —— 例如端点是否允许 `stream:false`、是否强制要求 `tools`、是否只认 SSE、`system` 是否被接受。
    /// 这是摘要压缩唯一必须靠真实端点才能验的部分。
    ///
    /// 跑法（沿用 `fallback_scrapers` 的范式：唯一依赖真实凭据的摘要用例，故意不进常规 `cargo test`）：
    ///
    /// ```text
    /// $env:LUNAC_AGENT_BASE_URL="https://api.deepseek.com"
    /// $env:LUNAC_AGENT_TOKEN="sk-..."
    /// $env:LUNAC_AGENT_MODEL="deepseek-flash"
    /// cd core-agent; cargo test summary_compaction_against_the_real_endpoint -- --ignored --nocapture
    /// ```
    ///
    /// 注意：`## Historical Task Snapshot` 里那句 sentinel 是**模型逐字引用**的检查项。
    /// 它偶尔会因模型改写而失败 —— 那是**模型行为**，不是代码 bug；此时改为人工看 `--nocapture` 的打印。
    #[test]
    #[ignore = "需要外网 + 真实凭据：直打 /v1/messages 验非流式摘要请求"]
    fn summary_compaction_against_the_real_endpoint() {
        let cfg = match Cfg::from_env() {
            Ok(c) => c,
            Err(e) => {
                olog!("[summary-live] 跳过：{e}（需要 LUNAC_AGENT_BASE_URL / TOKEN / MODEL）");
                return;
            }
        };

        // 拟真的一段待丢历史：早先的任务描述 + 一次工具调用 + 若干轮往返 + **最后一条用户输入**
        let sentinel = "LUNAC-SENTINEL-8421";
        let mut dropped = vec![
            json!({"role":"user","content":[{"type":"text","text":
                "帮我把渲染层架构决策写进 docs 里，并把优先级调到最高。"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":
                "好，我先读一遍现有规范再动笔。"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"Read",
                "input":{"file_path":"d:/cc/claude-code-cli-master/docs/ai-spec.md"}}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1",
                "content":"（此处是 20000 字规范正文，演示用省略）"}]}),
        ];
        for i in 0..12 {
            dropped.push(json!({"role":"assistant","content":[{"type":"text","text":
                format!("第 {i} 步：核对 §{} 的表述，确认与既定决策一致。{}", i, "内容".repeat(60))}]}));
        }
        dropped.push(json!({"role":"user","content":[{"type":"text","text":format!(
            "先停下。现在改成去验证摘要压缩，记住这个标记 {sentinel}，别丢。"
        )}]}));

        let transcript_len: usize = dropped
            .iter()
            .map(|m| render_one_message_for_summary(m).chars().count())
            .sum();
        assert!(
            transcript_len >= SUMMARY_MIN_INPUT_CHARS,
            "用例自身的输入太短（{transcript_len} 字），改长一点才有意义"
        );

        let (summary, index_entries) =
            summarize_dropped(&cfg, &dropped, &test_meta(), None).expect("真端点应当接受非流式摘要请求");
        olog!(
            "[summary-live] 原文 {transcript_len} 字 → 摘要 {} 字 / 结构化结论 {} 条：\n{summary}",
            summary.chars().count(),
            index_entries.len()
        );

        assert!(summary.starts_with(SUMMARY_HEADER), "必须带固定表头：{summary}");
        assert!(
            summary.contains("## Historical Task Snapshot"),
            "提示词要求首段固定为该标题：{summary}"
        );
        assert!(summary.chars().count() > 80, "摘要不该是空壳：{summary}");
        assert!(
            summary.contains(sentinel),
            "「latest user message WINS」要求逐字留住最后一条用户输入，但摘要里没有 {sentinel}：{summary}"
        );
    }

    /// 被丢弃的消息必须**原样带出来** —— 摘要压缩的输入就是它。
    #[test]
    fn dropped_messages_are_handed_to_the_caller_for_summarising() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"好"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0, "Force 档必须真的丢了消息");
        assert_eq!(
            out.dropped_msgs.len(),
            out.dropped,
            "带出来的消息条数必须与 dropped 一致"
        );
        assert!(
            out.dropped_msgs
                .iter()
                .any(|m| m["content"][0]["text"].as_str() == Some("好")),
            "带出来的应当是**被丢掉的那段**（含那条 assistant 消息）"
        );
    }

    /// 纯机械压缩返回 `pinned = 0`；钉了任务快照才为 1。
    ///
    /// 这个计数是回滚锚点 `base` 的修正项 —— 漏掉它，`finish_error` 的
    /// `history.truncate(base)` 会多切掉一条真实历史。
    ///
    /// CMD-028 P1-24：合成文本若能**并进**开场那条 user 消息，就不新插消息（`pinned = 0`），
    /// 因为长度真的没变。这里把两种落点都钉住：先验「合并」，再验「必须新插」。
    #[test]
    fn pinned_counts_the_synthetic_messages_inserted() {
        // 不带 TodoWrite：不应插入任何合成消息
        let mut plain = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            plain.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let out = compact_history(&mut plain, Compact::Force, 0);
        assert_eq!(out.pinned, 0, "没插合成消息时 pinned 必须是 0");

        // 带 TodoWrite：快照文本并进开场那条 user 消息 ⇒ 长度不变 ⇒ pinned == 0
        let mut with_todo = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"TodoWrite",
                "input":{"todos":[{"content":"a","status":"pending","activeForm":"a"}]}
            }]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            with_todo.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let len_before = with_todo.len();
        let out = compact_history(&mut with_todo, Compact::Force, 0);
        assert!(out.dropped > 0);
        assert_eq!(
            with_todo.len(),
            len_before - out.dropped + out.pinned,
            "pinned 必须与历史的实际增长量逐字一致（这是 base 修正的唯一依据）"
        );
        // 快照真的在历史里（并进了开场那条 user 消息）
        assert!(
            with_todo.iter().any(|m| m["content"][0]["text"]
                .as_str()
                .map(|t| t.contains(TASK_SNAPSHOT_HEADER))
                .unwrap_or(false)),
            "任务快照必须被钉回历史"
        );
    }

    /// 落点**不是** user 文本消息时必须新插一条（`pinned = 1`），否则合成文本会丢。
    #[test]
    fn pin_inserts_when_the_anchor_message_is_not_mergeable() {
        let text = TASK_SNAPSHOT_HEADER;
        // ① 空历史 ⇒ 插一条
        let mut empty: Vec<Value> = Vec::new();
        assert_eq!(pin_insert(&mut empty, 0, text), PinTarget::Inserted);
        assert_eq!(empty.len(), 1);
        // ② 落点是 assistant ⇒ 不能并（并进 assistant 消息会把合成文本变成「模型说的话」）
        let mut with_asst = vec![json!({"role":"assistant","content":[{"type":"text","text":"x"}]})];
        assert_eq!(pin_insert(&mut with_asst, 0, text), PinTarget::Inserted);
        assert_eq!(with_asst.len(), 2);
        assert_eq!(with_asst[0]["role"], "user");
        // ③ 落点是 tool_result ⇒ 必须新插（并进去会拆坏 tool_use / tool_result 配对）
        let mut with_tr = vec![json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":"ok"}
        ]})];
        assert_eq!(pin_insert(&mut with_tr, 0, text), PinTarget::Inserted);
        assert_eq!(with_tr.len(), 2);
        assert_eq!(with_tr[0]["role"], "user");
        assert!(with_tr[0]["content"][0]["text"].as_str().unwrap().contains(TASK_SNAPSHOT_HEADER));
        // ④ 固定前缀块必须留在 0 号位，合成消息插在它之后
        let ctx = context_block_message("# Background context (fixed for this session)\n- x").unwrap();
        let mut with_ctx = vec![ctx.clone(), json!({"role":"assistant","content":[{"type":"text","text":"a"}]})];
        let idx = leading_fixed_blocks(&with_ctx);
        assert_eq!(idx, 1, "固定块只该占 0 号位");
        assert_eq!(pin_insert(&mut with_ctx, idx, text), PinTarget::Inserted);
        assert_eq!(with_ctx[0], ctx, "固定前缀块必须逐字节不动");
        assert!(with_ctx[1]["content"][0]["text"].as_str().unwrap().contains(TASK_SNAPSHOT_HEADER));
    }

    /// 渲染进摘要的原文：**保留最近的内容**、按时间顺序、总量封顶。
    #[test]
    fn summary_input_keeps_the_newest_and_stays_under_the_cap() {
        let dropped: Vec<Value> = (0..10)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(5_000))
                }]})
            })
            .collect();
        let rendered = render_dropped_for_summary(&dropped);

        assert!(
            rendered.chars().count() <= SUMMARY_MAX_INPUT_CHARS,
            "必须封顶在 {SUMMARY_MAX_INPUT_CHARS} 字以内，实际 {}",
            rendered.chars().count()
        );
        // 48k 上限下放得下 9 条（9×~5005 = 45045），应当是被丢段里**最新的**那 9 条
        for kept in ["m9:", "m8:", "m7:", "m6:", "m1:"] {
            assert!(rendered.contains(kept), "应当保留 {kept}");
        }
        assert!(!rendered.contains("m0:"), "超预算时应当丢掉最老的 m0");

        // 时间顺序：老的在前
        let pos = |s: &str| rendered.find(s).unwrap();
        assert!(pos("m6:") < pos("m7:") && pos("m7:") < pos("m8:") && pos("m8:") < pos("m9:"));
    }

    /// 工具调用在摘要输入里只留骨架（名字 + 截断的入参），空消息直接跳过。
    #[test]
    fn summary_input_skeletonises_tools_and_skips_empty_messages() {
        let long = "y".repeat(5_000);
        let msg = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"t1","name":"Cmd","input":{"command": long}},
            {"type":"tool_result","tool_use_id":"t1","content": long},
        ]});
        let rendered = render_one_message_for_summary(&msg);
        assert!(rendered.starts_with("assistant: [tool_use Cmd]"), "{rendered}");
        assert!(rendered.contains("[tool_result]"));
        assert!(
            rendered.chars().count()
                < RENDER_TOOL_INPUT_CHARS + RENDER_TOOL_RESULT_CHARS + 60,
            "工具入参 / 结果都必须截断，实际 {} 字",
            rendered.chars().count()
        );

        assert_eq!(render_one_message_for_summary(&json!({"role":"user","content":[]})), "");
        assert_eq!(render_one_message_for_summary(&json!({"role":"user"})), "");
    }

    /// 没有可丢 / 可瘦的内容时，`restore_after_compaction` 一条网络请求都不发、一条合成消息都不插。
    #[test]
    fn restore_does_nothing_when_nothing_was_dropped_or_elided() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-nop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut history = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
        let restored = restore_after_compaction(
            &cfg,
            &mut history,
            &[],
            &[],
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );
        assert_eq!(restored.added, 0, "无丢无瘦 ⇒ 不插合成消息、不发请求");
        assert!(restored.summary.is_empty());
        assert_eq!(restored.pointers_count, 0);
        assert_eq!(history.len(), 1, "不该改动历史");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内容太短时跳过 —— 不值得为一点点东西花一次调用（单轮成本上限的一道闸）。
    #[test]
    fn tiny_dropped_regions_are_not_summarised() {
        let cfg = cfg_for_tests();
        let small = vec![json!({"role":"assistant","content":[{"type":"text","text":"很短"}]})];
        assert!(
            summarize_dropped(&cfg, &small, &test_meta(), None).is_none(),
            "低于 SUMMARY_MIN_INPUT_CHARS 时不该调模型"
        );
    }

    /// 造一段「Force 档必然 drain 掉中段的结论 / 失败尝试 / 文件指针」的历史。
    fn history_with_droppable_conclusions() -> Vec<Value> {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"把 core-agent 的 parse_args 改对，文件在 src/main.rs"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Cmd","input":{"command":"cargo test --bins"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","is_error":true,"content":"error: cannot find macro parse_args_panics"}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("tail{i}")}]}));
        }
        history
    }

    /// **端到端（写入 + 检索 + 注入）**：触发一次真实压缩 ⇒ 索引出现条目（**失败那条带 `reason`**、
    /// 指针字段正确），压缩后检索命中并把结论块注入到可变层。
    ///
    /// 走**确定性路径**（dropped 不足 `SUMMARY_MIN_INPUT_CHARS` ⇒ 摘要调用被跳过、不联网）。
    #[test]
    fn compaction_writes_index_and_reinjects_conclusions() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut history = history_with_droppable_conclusions();
        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0, "Force 档必须真的丢了中段");

        let restored = restore_after_compaction(
            &cfg,
            &mut history,
            &out.dropped_msgs,
            &out.elided_msgs,
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );
        assert!(restored.added >= 1, "至少要把摘要 / 兜底清单钉回");

        let entries = conclusions::load(&dir, tools::MemoryScope::Global);
        let failed = entries
            .iter()
            .find(|e| e.status == conclusions::STATUS_FAILED)
            .expect("失败尝试必须进索引（不得删 —— Manus：保留纠错证据）");
        assert!(!failed.reason.is_empty(), "失败条目必须带 reason");
        assert!(
            failed.reason.contains("parse_args_panics"),
            "reason 应当是错误文本：{}",
            failed.reason
        );
        assert!(
            entries.iter().any(|e| e
                .refs
                .iter()
                .any(|r| r.kind == "command" && r.value.contains("cargo test"))),
            "失败的 Cmd 要留 command 指针"
        );

        // 检索 + 注入：历史里出现结论块（可变层，紧随摘要之后，不在 0 号位）。
        let injected = history
            .iter()
            .position(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(conclusions::INJECT_HEADER))
                    .unwrap_or(false)
            })
            .expect("压缩后必须检索并注入结论块");
        assert!(injected >= 1, "注入块不能在 0 号位（那是 head / 固定上下文块）");

        // ③ 指针回注（§待办 3-16 P1-7）：被丢区间里的**可重跑**调用要列出来，
        // 且排在结论索引之后（[摘要][结论][指针] 的固定顺序）。
        let pointers = history
            .iter()
            .position(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(ptrblock::HEADER))
                    .unwrap_or(false)
            })
            .expect("被丢区间含可重跑调用 ⇒ 必须回注指针块");
        assert!(pointers > injected, "指针块必须排在结论索引之后");
        let text = history[pointers]["content"][0]["text"].as_str().unwrap_or("");
        assert!(
            text.contains("Cmd cargo test --bins (re-runnable)"),
            "指针块要带上原命令：{text}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **前缀不变量**：压缩 + 结论注入**只动可变层（history）** —— `system` 提示词（固定前缀）与
    /// 历史开头的固定上下文块逐字节不变（`code-standards.md` §规范 6 / `forbidden.md` §禁用 45）。
    #[test]
    fn compaction_and_injection_leave_the_fixed_prefix_untouched() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // 历史开头放一条固定上下文块（模拟 `context_block_message` 注入的那条）。
        let ctx = context_block_message(
            "# Background context (fixed for this session)\n- prefers tabs",
        )
        .unwrap();
        let mut history = vec![ctx.clone()];
        history.extend(history_with_droppable_conclusions());
        let system_before = SYSTEM_PROMPT.to_string();

        let out = compact_history(&mut history, Compact::Force, 0);
        let _ = restore_after_compaction(
            &cfg,
            &mut history,
            &out.dropped_msgs,
            &out.elided_msgs,
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );

        // ① `system` 提示词（真的固定前缀）逐字节不变 —— 本函数根本不接收它，这里把意图钉住。
        assert_eq!(SYSTEM_PROMPT, system_before);
        // ② 历史开头那条固定上下文块逐字节不变（压缩保留 head；注入块不占 0 号位）。
        assert_eq!(history[0], ctx, "history[0] 必须是原样的固定上下文块");
        // ③ 结论块是可变层里的**独立 user 消息**（带固定表头）。
        let injected = history
            .iter()
            .find(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(conclusions::INJECT_HEADER))
                    .unwrap_or(false)
            })
            .expect("结论块必须注入");
        assert_eq!(injected["role"].as_str(), Some("user"), "注入块是可变层的 user 文本消息");

        // ④ 语义分层（S0）的 `Drop` 档也走一遍：前缀不变量必须一样成立。
        //    造一段「噪声 ×3 → 用户诉求(L1) → 失败证据(L4) → 尾部」的历史，Drop 只丢噪声。
        let mut h2 = vec![ctx.clone()];
        for i in 0..3 {
            h2.push(json!({"role":"assistant","content":[{"type":"text","text":format!("noise{i}")}]}));
        }
        h2.push(json!({"role":"user","content":[{"type":"text","text":"继续修 parse_args"}]}));
        h2.push(json!({"role":"assistant","content":[
            {"type":"tool_use","id":"b9","name":"Cmd","input":{"command":"cargo test"}}
        ]}));
        h2.push(json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"b9","is_error":true,"content":"error: boom"}
        ]}));
        for i in 0..COMPACT_KEEP_TAIL {
            h2.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        let drop_out = compact_history(&mut h2, Compact::Drop, 0);
        assert!(drop_out.dropped > 0, "Drop 档应当丢掉了噪声");
        assert_eq!(SYSTEM_PROMPT, system_before);
        assert_eq!(h2[0], ctx, "Drop 档下 history[0] 仍必须是原样的固定上下文块");
        assert!(
            h2.iter().any(|m| m["content"][0]["is_error"].as_bool() == Some(true)),
            "Drop 档下失败证据（L4）仍在（前缀不变量与保证据同时成立）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **零新增调用**：压缩时结构化的结论提取**复用摘要那一次调用** —— 同一份模型响应既产出钉回
    /// 历史的摘要，又产出进索引的结论；全程**只有一次** API 请求。
    #[test]
    fn structured_conclusions_reuse_the_single_summary_call() {
        let body = format!(
            "## Historical Task Snapshot\n继续改 parse_args\n\n{}\n\
             [{{\"status\":\"failed\",\"conclusion\":\"试了 cargo test 不行\",\"reason\":\"cannot find macro\",\"keywords\":[\"parse_args\"],\"refs\":[{{\"kind\":\"file\",\"value\":\"src/main.rs\"}}]}}]\n{}",
            conclusions::INDEX_BEGIN,
            conclusions::INDEX_END
        );
        let canned =
            json!({"content":[{"type":"text","text":body}],"usage":{"output_tokens":10}}).to_string();
        let (endpoint, rx) = start_stub_server(canned);
        let cfg = cfg_pointing_at(&endpoint);
        let dir = std::env::temp_dir().join(format!("lunac-concl-call-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // dropped 要够长（>= `SUMMARY_MIN_INPUT_CHARS`）才触发那一次调用。
        let dropped: Vec<Value> = (0..6)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(2_000))
                }]})
            })
            .collect();
        let mut history = vec![json!({"role":"user","content":[{"type":"text","text":"继续"}]})];

        let _ = restore_after_compaction(
            &cfg,
            &mut history,
            &dropped,
            &[],
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );

        // ① 摘要钉回（来自这次调用）
        assert!(
            history
                .iter()
                .any(|m| m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(SUMMARY_HEADER))
                    .unwrap_or(false)),
            "摘要必须钉回"
        );
        // ② 结构化结论落进索引 —— **同一份响应既产摘要又产结论 = 复用那一次调用**
        let entries = conclusions::load(&dir, tools::MemoryScope::Global);
        assert!(
            entries.iter().any(|e| e.status == conclusions::STATUS_FAILED
                && e.refs.iter().any(|r| r.value == "src/main.rs")),
            "结构化段必须进索引（否则模型侧结论提取没接上）"
        );
        // ③ 那一次请求确实发生（stub 只服务一次 ⇒ 它就是全部模型调用）
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok(), "必须发出且只发一次摘要请求");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `set_history` 钉回压缩摘要（CMD-045）：插在下标 1（紧跟第一条用户消息之后），
    /// 且**重复恢复不得钉成多份**。
    ///
    /// 去重那条判据曾经写成 `message.to_string().contains(summary)` —— JSON 序列化把换行
    /// 转义成 `\n`，五段摘要永远匹配不上，每次恢复都多钉一条。这条测试盯的就是它。
    #[test]
    fn set_history_pins_the_compaction_summary_once() {
        let summary = "## Goal\n补 chat.db 快照\n## Relevant Files\n- chat_history.rs";
        let mut history = vec![
            normalize_history(vec![json!({"role":"user","content":"旧问题"})])
                .pop()
                .unwrap(),
        ];
        // 与分支里同款的判据 + 插入（抽成闭包，等价于跑两次 set_history）。
        let pin = |history: &mut Vec<Value>| {
            let already = history.iter().take(3).any(|m| {
                m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| {
                        blocks.iter().any(|b| {
                            b.get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|t| t.trim() == summary)
                        })
                    })
            });
            if !already {
                history.insert(
                    1.min(history.len()),
                    json!({ "role": "user", "content": [{ "type": "text", "text": summary }] }),
                );
            }
        };
        pin(&mut history);
        pin(&mut history);
        assert_eq!(history.len(), 2, "第二次恢复不该再钉一条：{history:?}");
        assert_eq!(history[1]["content"][0]["text"], summary);
    }

    /// 空历史手动压缩：必须发一条 elided/dropped 均为 0 的完整 context_compacted，
    /// 且**不得**被塞进 TRIMMED_MARKER 之类的合成消息（Force 档对空历史会做那件事）。
    #[test]
    fn manual_compact_on_empty_history_receipts_zero_without_pollution() {
        let cfg = cfg_for_tests();
        let mut history: Vec<Value> = Vec::new();
        let compacted = manual_compact(
            &cfg,
            &mut history,
            &std::env::temp_dir(),
            tools::MemoryScope::Global,
            None,
        );
        assert!(!compacted, "空历史不算压动过（不该触发记忆快照刷新）");
        assert!(history.is_empty(), "空历史不得被插进合成消息");
    }

    /// 无可压缩内容时的手动压缩：历史逐字节不变，但仍发 0/0 回执
    /// （CMD-045：事件现在是 `compaction_event`，压不动也发，且五段字段齐全）。
    #[test]
    fn manual_compact_receipts_zero_when_nothing_to_compress() {
        let cfg = cfg_for_tests();
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"hello"}]}),
        ];
        let before = history.clone();
        let compacted = manual_compact(
            &cfg,
            &mut history,
            &std::env::temp_dir(),
            tools::MemoryScope::Global,
            None,
        );
        assert!(!compacted, "没压动就不该触发记忆快照刷新");
        assert_eq!(history, before, "没有可压缩内容时历史必须逐字节不变");
        let ev = compaction_event(0, 0, None, &[], 0, None);
        assert_eq!(ev["type"], "system");
        assert_eq!(ev["subtype"], "context_compacted");
        assert_eq!(ev["elided"], 0);
        assert_eq!(ev["dropped"], 0);
        assert_eq!(ev["summary"], "");
        assert_eq!(ev["sections"], json!({}));
        assert_eq!(ev["pointersCount"], 0);
        assert!(
            ev.get("focus").is_none(),
            "没带关注点时必须**不写** focus 字段，前端据此区分「未提供」与「空字符串」"
        );
    }
    /// CMD-045：五段解析 —— 模型按 `SUMMARY_PROMPT` 回的五段必须被切进五个键。
    ///
    /// 判据是「一段都不能丢」：认不出的标题、开头的正文都并进 `goal`，
    /// 五段全空才返回空对象（前端据此退回整段渲染）。
    #[test]
    fn parse_compaction_sections_splits_all_five_headings() {
        let summary = "\
前言：这是一段压缩摘要。
## Goal
把 chat.db 里的压缩快照补回来
## Instructions
- 不要动 docs/gemini-command.md
- 提交前跑 flutter analyze
## Discoveries
`chat_history.rs` 的 trim_session 把未知字段整段丢了。
## Accomplished
已加 compaction 快照的保留逻辑。
剩下：Dart 侧回灌。
## Relevant Files
app-flutter/rust/src/chat_history.rs — 落盘裁剪
chat_panel.dart — 事件渲染";
        let sections = parse_compaction_sections(summary);
        assert_eq!(
            sections["goal"].as_str().unwrap_or("").lines().last(),
            Some("把 chat.db 里的压缩快照补回来"),
            "前言要并进 goal，不能丢"
        );
        assert!(
            sections["instructions"].as_str().unwrap_or("").contains("flutter analyze"),
            "instructions 必须保住用户约束原文"
        );
        assert!(sections["discoveries"].as_str().unwrap_or("").contains("trim_session"));
        let accomplished = sections["accomplished"].as_str().unwrap_or("");
        assert!(accomplished.contains("compaction") && accomplished.contains("剩下"));
        assert!(sections["relevantFiles"].as_str().unwrap_or("").contains("chat_panel.dart"));
    }

    /// 九段摘要（2026-12-01）：新增的推理摘要 / 失败尝试 / 下一步 / 覆盖范围
    /// 必须各自成段，不能被并进上一段。
    #[test]
    fn parse_compaction_sections_splits_all_nine_headings() {
        let summary = "\
## Goal
修好压缩链路
## Instructions
- 跑 cargo test
## Discoveries
软压缩在 70% 触发
## Reasoning digest
- 选择先摘要后丢弃，避免摘要只看到 elided
## Attempts and failures
- 直接回灌 thinking 会 400
## Accomplished
- 九段提示词已落地
## Relevant Files
core-agent/src/main.rs
## Open questions and next step
- 下一轮跑 E2E
## Coverage
- 已读 core-agent；app-flutter 未读";
        let sections = parse_compaction_sections(summary);
        assert_eq!(sections["goal"], "修好压缩链路");
        assert_eq!(sections["instructions"], "- 跑 cargo test");
        assert_eq!(sections["discoveries"], "软压缩在 70% 触发");
        assert!(sections["reasoningDigest"].as_str().unwrap_or("").contains("elided"));
        assert!(sections["attempts"].as_str().unwrap_or("").contains("400"));
        assert!(sections["accomplished"].as_str().unwrap_or("").contains("九段"));
        assert!(sections["relevantFiles"].as_str().unwrap_or("").contains("main.rs"));
        assert!(sections["nextStep"].as_str().unwrap_or("").contains("E2E"));
        assert!(sections["coverage"].as_str().unwrap_or("").contains("app-flutter"));
        assert_eq!(
            sections.as_object().map(|o| o.len()),
            Some(9),
            "九个标题都必须产出独立段"
        );
    }

    /// 旧四段标题（老会话里钉回历史的摘要就是这个形态）也要解析出来 ——
    /// 否则升级后老会话的压缩卡片会退化成整段铺开。
    #[test]
    fn parse_compaction_sections_accepts_legacy_four_section_headings() {
        let legacy = "\
## Historical Task Snapshot
改对 parse_args
## What Was Done
改了 src/main.rs
## Decisions And Constraints
跑 cargo test 再提交
## Pending
补单测";
        let sections = parse_compaction_sections(legacy);
        assert_eq!(sections["goal"], "改对 parse_args");
        assert_eq!(sections["accomplished"], "改了 src/main.rs\n补单测");
        assert_eq!(sections["instructions"], "跑 cargo test 再提交");
        assert!(sections.get("discoveries").is_none(), "没有对应段的标题不该凭空造段");
    }

    /// 认不出的 `##` 标题不许吃掉它后面的正文：并进上一段，正文一字不少。
    #[test]
    fn parse_compaction_sections_keeps_unknown_headings_inline() {
        let sections = parse_compaction_sections(
            "## Goal\nA\n## Next Steps\n先读 chat_history.rs\n## Relevant Files\n- x.rs",
        );
        let goal = sections["goal"].as_str().unwrap_or("");
        assert!(goal.starts_with('A'), "{goal}");
        assert!(goal.contains("## Next Steps"), "未知标题要原样保留：{goal}");
        assert!(goal.contains("先读 chat_history.rs"), "未知段的正文不能丢：{goal}");
        assert_eq!(sections["relevantFiles"], "- x.rs");
    }

    #[test]
    fn parse_compaction_sections_returns_empty_object_for_empty_summary() {
        assert_eq!(parse_compaction_sections(""), json!({}));
        assert_eq!(parse_compaction_sections("   \n  "), json!({}));
    }

    /// `/compact <关注点>` 的 focus 只改提示词的倾向段，**不改九段结构**。
    #[test]
    fn focus_is_appended_to_the_summary_prompt() {
        let with = summary_system_prompt(Some("滚动位置"));
        assert!(with.starts_with(SUMMARY_PROMPT), "九段提示词本身不能被替换");
        assert!(with.contains("滚动位置"), "关注点必须真的进提示词");
        assert!(with.contains("nine headings"), "仍要求九段结构");
        // 空 / 纯空白的 focus 等于没给（不能往提示词里塞一句空话）。
        let plain = format!("{SUMMARY_PROMPT}{}", summary_index_instruction());
        assert_eq!(summary_system_prompt(None), plain);
        assert_eq!(summary_system_prompt(Some("   ")), plain);
    }

    /// 兜底清单（模型摘要失败 / 关闭时那条路）也必须是五段形态 —— 前端只认这一套。
    #[test]
    fn fallback_digest_emits_the_five_sections() {
        let dropped = vec![
            json!({"role":"user","content":[{"type":"text","text":"先读 chat_history.rs"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a1","name":"Read","input":{}},
                {"type":"text","text":"读完了"},
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"a1","content":"fn trim_session(..)"},
                {"type":"text","text":"再改 chat_panel.dart"},
            ]}),
        ];
        let digest = fallback_digest_of_dropped(&dropped);
        let sections = parse_compaction_sections(&digest);
        assert_eq!(
            sections["goal"].as_str().unwrap_or("").lines().next(),
            Some("再改 chat_panel.dart"),
            "最新那条用户消息 = 当前任务（latest wins）"
        );
        assert!(sections.get("instructions").is_some(), "五段必须齐全，缺的写 (none)");
        assert!(sections.get("discoveries").is_some());
        assert!(sections.get("accomplished").is_some());
        let files = sections["relevantFiles"].as_str().unwrap_or("");
        assert!(files.contains("Read"), "用过的工具要列出来供重跑：{files}");
        assert!(digest.contains("先读 chat_history.rs"), "更早的提问也要留：{digest}");
    }

    /// 压缩事件必须带全前端要的那几样（CMD-045）。
    #[test]
    fn compaction_event_carries_the_full_payload() {
        let summary = "## Goal\n补 chat.db 快照\n## Relevant Files\n- chat_history.rs";
        let event = compaction_event(3, 7, Some(summary), &["结论一".to_string()], 2, None);
        assert_eq!(event["type"], "system");
        assert_eq!(event["subtype"], "context_compacted");
        assert_eq!(event["elided"], 3);
        assert_eq!(event["dropped"], 7);
        assert_eq!(event["summary"], summary);
        assert_eq!(event["sections"]["goal"], "补 chat.db 快照");
        assert_eq!(event["conclusions"][0], "结论一");
        assert_eq!(event["pointersCount"], 2);
        assert!(event["compactedAtMs"].as_i64().unwrap_or(0) > 0, "时间戳要真实");
    }

    /// `focus` 只在**非空**时进事件；`None` 与全空白都必须省略该字段（CMD-045R）。
    #[test]
    fn compaction_event_carries_focus_only_when_provided() {
        let with_focus = compaction_event(
            1,
            2,
            Some("## Goal\n只补日志"),
            &[],
            0,
            Some("  只补日志  "),
        );
        assert_eq!(
            with_focus["focus"], "只补日志",
            "带关注点时写 trim 后的原文"
        );
        for empty in [None, Some(""), Some("   ")] {
            let event = compaction_event(0, 0, None, &[], 0, empty);
            assert!(
                event.get("focus").is_none(),
                "focus={empty:?} 时不得写 focus 字段"
            );
        }
    }
    /// CMD-071：trace 索引行必须是 `[T<start>-T<end>] <title> | #<tag>` 形状，且一段
    /// 用户请求对应一行、标签来自该段用过的工具。
    #[test]
    fn trace_index_lines_use_the_documented_shape() {
        let dropped = vec![
            json!({"role":"user","content":[{"type":"text","text":"修复登录接口"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Read","input":{}},
                {"type":"tool_use","id":"t2","name":"Edit","input":{}},
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"改好了"}]}),
            json!({"role":"user","content":[{"type":"text","text":"再补一个测试"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t3","name":"Write","input":{}},
            ]}),
        ];
        let lines = trace_index_lines(&dropped);
        assert_eq!(lines.len(), 2, "每段用户请求一行: {lines:?}");
        assert!(lines[0].starts_with("[T1-T2] 修复登录接口"), "{:?}", lines[0]);
        assert!(lines[0].contains("| #Read #Edit"), "{:?}", lines[0]);
        assert!(lines[1].starts_with("[T3-T3] 再补一个测试"), "{:?}", lines[1]);
        assert!(lines[1].contains("| #Write"), "{:?}", lines[1]);
        // 已有模型 trace 段时不得重复追加。
        let once = with_trace_index("## Goal\nx\n\n## Trace index\n[T1-T1] y".into(), &dropped);
        assert_eq!(once.matches(TRACE_INDEX_HEADER).count(), 1);
        // 没有用户请求（纯合成消息）⇒ 不生成 trace 索引。
        assert!(trace_index_lines(&[json!({"role":"user","content":[{"type":"text","text":"[summary of earlier conversation]"}]})]).is_empty());
    }

    /// 结构化摘要提示词必须包含 reasoning / failures / coverage，而不只是五个旧段。
    #[test]
    fn compaction_summary_prompt_covers_reasoning_and_coverage() {
        let prompt = summary_system_prompt(None);
        for heading in [
            "## Goal",
            "## Instructions",
            "## Discoveries",
            "## Reasoning digest",
            "## Attempts and failures",
            "## Accomplished",
            "## Relevant Files",
            "## Open questions and next step",
            "## Coverage",
        ] {
            assert!(prompt.contains(heading), "摘要提示词缺少 {heading}");
        }
    }

    /// 2026-12-05 一手实测回归（死锁陷阱 #1）：
    /// 多轮会话早期存在第 2 条用户消息（L1）与早期工具报错（L4 `is_error=true`）时，
    /// `droppable_summary_window` 与 `Compact::Summarize` 绝不能被钉死在「可丢 1 条」！
    #[test]
    fn summarize_does_not_deadlock_on_early_l1_user_or_l4_error() {
        let mut history: Vec<Value> = vec![
            json!({"role":"user","content":[{"type":"text","text":"初始任务 CMD-129"}]}),
            json!({"role":"assistant","content":[{"type":"tool_use","id":"e1","name":"PowerShell","input":{"command":"broken"}}]}),
            // 早期 L4 失败证据（原本会立刻钉死 layer_aware_drop_cut！）
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"e1","is_error":true,"content":"error 448: untrusted mount point"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"遇到挂载点报错，继续尝试"}]}),
            // 早期第 2 条用户消息（L1，原本同样会钉死 layer_aware_drop_cut！）
            json!({"role":"user","content":[{"type":"text","text":"请不要删除产出条，只删除 Review"}]}),
        ];
        for i in 0..18 {
            let id = format!("t{i}");
            history.push(json!({"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Read","input":{"path":format!("src/f{i}.rs")}}]}));
            history.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"x".repeat(400)}]}));
        }

        let (droppable, chars) = droppable_summary_window(&history);
        assert!(
            droppable >= 25,
            "多轮含 L1/L4 历史必须能整段折叠，不能被钉死在 1 条，实际 droppable={droppable}"
        );
        assert!(chars >= SUMMARY_MIN_INPUT_CHARS, "rendered chars={chars}");

        let out = compact_history(&mut history, Compact::Summarize, 115_000);
        assert!(
            out.dropped >= 25,
            "Summarize 必须真正排空前段历史让水位回落，实际 dropped={}",
            out.dropped
        );
        // 验证早期 L4 报错仍在 dropped_msgs 中（供摘要与 conclusions 抽取，证据不丢失）
        assert!(
            out.dropped_msgs.iter().any(|m| m.to_string().contains("untrusted mount point")),
            "被折叠的 L4 失败证据必须交给摘要/结论抽取层"
        );
        // 验证尾部保持精瘦，水位一步跌回低位
        assert!(history.len() <= COMPACT_KEEP_TAIL + 4, "after len={}", history.len());
    }

    /// 2026-12-05 一手实测回归（死循环陷阱 #2）：
    /// 对应 `[171..184]` 连续 14 轮命中同一个 `untrusted mount point` 报错：
    /// 第 3 轮触发切换策略提示，第 6 轮触发交还控制权，中间成功一轮立刻清零。
    #[test]
    fn same_error_loop_breaks_at_3_and_handbacks_at_6() {
        let mut fp: Option<String> = None;
        let mut streak: usize = 0;

        let err_r1 = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a1","is_error":true,"content":"Error 448 at 19:52:01: untrusted mount point (.plugin_symlinks)"}]})];
        let err_r2 = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a2","is_error":true,"content":"Error 448 at 19:52:19: untrusted mount point (.plugin_symlinks)"}]})];

        let f1 = extract_last_error_fingerprint(&err_r1);
        let f2 = extract_last_error_fingerprint(&err_r2);
        assert!(f1.is_some());
        assert_eq!(f1, f2, "去掉时间戳/数字后同类报错必须归一化到同一指纹");

        let mut actions = Vec::new();
        for _ in 0..6 {
            let (nfp, ns, act) = same_error_loop_progress(fp.as_deref(), streak, f1.as_deref());
            fp = nfp;
            streak = ns;
            actions.push(act);
        }
        assert_eq!(
            actions,
            vec![
                SameErrorAction::None,
                SameErrorAction::None,
                SameErrorAction::PivotHint,
                SameErrorAction::None,
                SameErrorAction::None,
                SameErrorAction::Handback,
            ]
        );

        // 成功一轮（无报错）立刻清零
        let (nfp, ns, act) = same_error_loop_progress(fp.as_deref(), streak, None);
        assert!(nfp.is_none());
        assert_eq!(ns, 0);
        assert_eq!(act, SameErrorAction::None);
    }

    // ── Batch 24 · M1 #1：滚动折叠 `fold_stale_tool_results` ──────────────

    /// 造一条 `tool_result` 的 user 消息（Anthropic 线格式）。
    fn fold_tr_msg(id: &str, body: &str, is_error: bool) -> Value {
        let mut blk = json!({"type":"tool_result","tool_use_id":id,"content":body});
        if is_error {
            blk["is_error"] = json!(true);
        }
        json!({"role":"user","content":[blk]})
    }

    /// 造一条配对的 assistant `tool_use` 消息。
    fn fold_tu_msg(id: &str, name: &str) -> Value {
        json!({"role":"assistant","content":[{"type":"tool_use","id":id,"name":name,"input":{}}]})
    }

    #[test]
    fn fold_stale_tool_results_recent_messages_untouched() {
        // 10 条 = 5 轮；keep_recent=6 ⇒ 只有前 4 条（= 前 2 轮）允许被折。
        let big = format!("first line\n{}", "x".repeat(5_000));
        let mut h: Vec<Value> = Vec::new();
        for i in 0..3 {
            h.push(fold_tu_msg(&format!("u{i}"), "Read"));
            h.push(fold_tr_msg(&format!("u{i}"), &big, false));
        }
        // 尾部 4 条（2 轮）再压 2 条凑满 10 条 —— 它们必须一字不改。
        for i in 3..5 {
            h.push(fold_tu_msg(&format!("u{i}"), "Read"));
            h.push(fold_tr_msg(&format!("u{i}"), &big, false));
        }
        assert_eq!(h.len(), 10);
        let tail_before: Vec<Value> = h[4..].to_vec();

        let n = fold_stale_tool_results(&mut h, 6, 2_000);
        // 前 4 条里恰好 2 个 tool_result 被折。
        assert_eq!(n, 2);
        assert_eq!(h.len(), 10, "折叠绝不增删消息（保配对）");
        assert_eq!(h[4..].to_vec(), tail_before, "最近 keep_recent 条一字不动");
        // 折叠后每条旧 tool_result 都变一行指针。
        let folded = h[1]["content"][0]["content"].as_str().unwrap();
        assert!(folded.starts_with(FOLD_PREFIX));
        assert!(!folded.contains('\n'), "折叠后必须是单行");
        assert!(folded.contains("first line"));
    }

    #[test]
    fn fold_stale_tool_results_error_untouched() {
        let big = format!("boom\n{}", "e".repeat(5_000));
        let mut h = vec![
            fold_tu_msg("e1", "Cmd"),
            fold_tr_msg("e1", &big, true),
            fold_tu_msg("u2", "Read"),
            fold_tr_msg("u2", &big, false),
            fold_tu_msg("u3", "Read"),
            fold_tr_msg("u3", "ok", false),
        ];
        let n = fold_stale_tool_results(&mut h, 2, 2_000);
        assert_eq!(n, 1, "只有非错误的大块被折");
        assert_eq!(
            h[1]["content"][0]["content"].as_str().unwrap(),
            big.as_str(),
            "is_error 的失败证据永不折叠"
        );
        assert!(h[3]["content"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with(FOLD_PREFIX));
        // 短文本不动。
        assert_eq!(h[5]["content"][0]["content"].as_str().unwrap(), "ok");
    }

    #[test]
    fn fold_stale_tool_results_keeps_tool_use_id() {
        let big = "  Lorem ipsum dolor\n".to_string() + &"y".repeat(4_000);
        let mut h = vec![
            fold_tu_msg("toolu_abc", "Read"),
            fold_tr_msg("toolu_abc", &big, false),
            fold_tu_msg("toolu_tail", "Read"),
            fold_tr_msg("toolu_tail", "tiny", false),
        ];
        let n = fold_stale_tool_results(&mut h, 2, 2_000);
        assert_eq!(n, 1);
        let blk = &h[1]["content"][0];
        assert_eq!(blk["tool_use_id"].as_str(), Some("toolu_abc"), "配对 id 保留");
        assert_eq!(blk["type"].as_str(), Some("tool_result"));
        let pointer = blk["content"].as_str().unwrap();
        assert_eq!(
            pointer,
            format!(
                "[folded old tool result ({} chars): Lorem ipsum dolor]",
                big.chars().count()
            )
        );
        // 指针长度受控（首行预览 <= 120 字符）。
        assert!(pointer.chars().count() < 200);
    }

    #[test]
    fn fold_stale_tool_results_is_idempotent() {
        let big = "header\n".to_string() + &"z".repeat(4_000);
        let mut h = vec![
            fold_tu_msg("a", "Read"),
            fold_tr_msg("a", &big, false),
            fold_tu_msg("b", "Read"),
            fold_tr_msg("b", &big, false),
        ];
        let first = fold_stale_tool_results(&mut h, 0, 2_000);
        assert_eq!(first, 2);
        let snapshot = h.clone();
        let second = fold_stale_tool_results(&mut h, 0, 2_000);
        assert_eq!(second, 0, "已折叠的不得再折");
        assert_eq!(h, snapshot, "第二次调用必须零改动");
    }

    /// Batch 1：旧 `Read` 结果的折叠摘要必须带「文件路径 + 行号区间」，
    /// 否则模型不知道被折掉的是哪一段 ⇒ 反复重读同一文件（59 轮死亡螺旋）。
    #[test]
    fn fold_stale_read_result_keeps_path_and_line_span() {
        let body: String = (300..500)
            .map(|n| format!("{n}\tconst line_{n} = {n};"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut h = vec![
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"tu_read","name":"Read",
                "input":{"file_path":"src/petWindow.ts","offset":300,"limit":200}
            }]}),
            fold_tr_msg("tu_read", &body, false),
            fold_tu_msg("tu_tail", "Read"),
            fold_tr_msg("tu_tail", "tiny", false),
        ];
        let n = fold_stale_tool_results(&mut h, 2, 2_000);
        assert_eq!(n, 1);
        let pointer = h[1]["content"][0]["content"].as_str().unwrap();
        assert!(pointer.starts_with(FOLD_PREFIX), "仍是一行指针：{pointer}");
        assert!(pointer.contains("src/petWindow.ts"), "必须保留文件路径：{pointer}");
        assert!(pointer.contains("#L300-499"), "必须保留行号区间：{pointer}");
        assert!(pointer.contains("offset/limit"), "必须给出窄行段重读指引：{pointer}");
        assert!(!pointer.contains('\n'), "折叠后必须是单行");
        // 幂等：已折叠的不再折。
        let snapshot = h.clone();
        assert_eq!(fold_stale_tool_results(&mut h, 2, 2_000), 0);
        assert_eq!(h, snapshot);
    }

    /// Batch 1：尾部保留条数从 12 提到 24（≈ 12 轮），别把刚读过的原文提前折掉。
    #[test]
    fn fold_keep_recent_msgs_is_24() {
        assert_eq!(FOLD_KEEP_RECENT_MSGS, 24);
        assert!(FOLD_KEEP_RECENT_MSGS >= 24, "至少保护最近 12 轮读取结果");
    }
}
