// core-agent/src/compaction/prompts.rs
//
// 水位比例、标记串、摘要提示词与「用户契约」抽取。

use super::*;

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
/// CMD-131B：水位一旦到 `HIGH_WATERLINE_RATIO`（0.86，高于摘要水位 0.78），就**放弃
/// 「值不值得」的算计** ——
/// 「省一次调用」和「水位顶到 0.95 之后每轮都 400 或直接丢光历史」不是同一量级的
/// 代价。但「放弃算计」不等于「什么都压」：`< 4` 条或 `< 1500` 字仍是纯噪音
/// （那正是 CMD-069 实测事故的形态：丢 2 条、摘要回退 0 字，却把前缀缓存打到 0%）。
pub(crate) const SUMMARY_MIN_DROP_FLOOR_MSGS: usize = 4;

pub(crate) const SUMMARY_MIN_DROP_FLOOR_CHARS: usize = 1_500;

/// 高水位线：到这个水位就不再挑三拣四（Track 3.1 后锋位阶：
/// `SUMMARY_RATIO` 0.78 → `HIGH_WATERLINE_RATIO` 0.86 → `DROP_RATIO` 0.88）。
///
/// 它必须落在 `SUMMARY_RATIO` 与 `DROP_RATIO` **之间**：高于 `DROP_RATIO` 就会被
/// 紧急线（无条件压）完全遮蔽，噪音地板那一档永远到不了。
pub(crate) const HIGH_WATERLINE_RATIO: f64 = 0.86;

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
        begin = crate::conclusions::INDEX_BEGIN,
        end = crate::conclusions::INDEX_END,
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
