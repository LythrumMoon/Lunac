// config（自 lib.rs 机械拆出，零行为变更）。
use super::*;

/// 单次回复的 token 上限（无思考时的基线）
pub const BASE_MAX_TOKENS: u32 = 8192;

/// 请求总超时（含流式读取整段响应）
pub const REQUEST_TIMEOUT_SECS: u64 = 1800;

pub const CONNECT_TIMEOUT_SECS: u64 = 30;

/// SSE 流**相邻两次读**之间的静默上限（CMD-028 P1-25，2026-12-27；BE-1 P1-7 收紧到 60s）。
///
/// 与 [`REQUEST_TIMEOUT_SECS`] 分工不同：那个是「整个请求」的天花板，这个是「对端多久不
/// 吐新字节就算死了」。没有它，一条半开的 TCP（NAT 超时 / 对端进程被挂起）会让读循环
/// **无限阻塞**，界面上表现为「一直转圈、永不结束」；而只有总超时的话，得等 30 分钟。
/// 60s 仍覆盖一次长时间的思考（thinking 期间上游本来就可能几十秒不吐 delta），同时让
/// 收口轮被卡住时能比旧值快一倍恢复 / 重试。
pub const SSE_READ_TIMEOUT_SECS: u64 = 60;

/// HTTP **响应头（TTFB）** 上限（CMD-100；BE-1 P1-7 收紧到 45s）：`send()` 超过 45s
/// 还没拿到响应头就判为瞬时失败，交给 `transient_attempt < MAX_API_RETRIES` 的退避
/// 重试环，而不是干等 [`REQUEST_TIMEOUT_SECS`]（1800s）—— Trial 7&8 实测出现过
/// 243s–1800s 的静默挂起。
pub const HEADER_TIMEOUT_SECS: u64 = 45;

/// 收口轮）；结论与那个数字**无关** —— 它量的是「动到前缀末尾的块结构会怎样」：
///
/// 追加 `text` 块（2026-09-20 单变量实测，不得回退）。
///   ① 实测（`release` 版 `temp\logs\agent-*.log`）：9 次提问里 **3 次把 16 打满**
/// 一轮用户提问内最多允许的「模型→工具→模型」往返次数。
/// 收口轮）；结论与那个数字**无关** —— 它量的是「动到前缀末尾的块结构会怎样」：
/// 下表的「第 17 轮」是**当年 `MAX_TOOL_ROUNDS = 16` 时的第 17 次请求**（= 打满后的
///
/// 一轮用户提问内最多允许的「模型→工具→模型」往返次数。
/// 收口轮）；结论与那个数字**无关** —— 它量的是「动到前缀末尾的块结构会怎样」：
pub const MAX_TOOL_ROUNDS_ENV: &str = "LUNAC_MAX_TOOL_ROUNDS";

/// 一轮用户提问内最多允许的「模型→工具→模型」往返次数。
pub const DEFAULT_MAX_TOOL_ROUNDS: usize = 0;

/// 收口轮）；结论与那个数字**无关** —— 它量的是「动到前缀末尾的块结构会怎样」：
pub fn max_tool_rounds() -> usize {
    match std::env::var(MAX_TOOL_ROUNDS_ENV) {
        Ok(v) => v.trim().parse::<usize>().unwrap_or(DEFAULT_MAX_TOOL_ROUNDS),
        Err(_) => DEFAULT_MAX_TOOL_ROUNDS,
    }
}

/// 一轮用户提问内最多允许的「模型→工具→模型」往返次数。
///
/// **落点必须让 history 的形状与块数量都不变** —— 即拼进上一条 `tool_result` 的
/// **文本内部**，不得单独 `push` 一条新的 `user` 消息、也不得在消息的 content 数组里
/// 追加 `text` 块（2026-09-20 单变量实测，不得回退）。
///
/// 下表的「第 17 轮」是**当年 `MAX_TOOL_ROUNDS = 16` 时的第 17 次请求**（= 打满后的
///      （见下），轮次退化成**纯兜底**（防「预算判据失效 + 模型失控」这类组合失效）。
///
/// | history 形态（打满后的收口轮，末条） | 条数 | 该轮 `read` | 整次提问命中率 |
/// |---|---|---|---|
/// | `user(tool_result)`，无 hint（对照组） | 33 | **11776** | **91.7%** |
/// | `user(tool_result)` + 新 `user(hint)`（原实现） | 34 | 2560 | 87.2% |
/// | `user(tool_result, text)`（追加块） | 33 | 2560 | 85.9% |
///
/// 所以**不是**「消息条数 +1」的问题，而是「末条消息多出一个内容块」：只要动到
/// 前缀末尾的块结构，端点侧的前缀缓存单元就整体失配，`read` 掉到只剩
/// `system + tools`（≈2560 tokens，即「公共前缀检测」落盘的那个单元）。
/// 纯文本多轮探针（无 `tool_use`/`tool_result`、无 `tools` 参数）里追加同样的双
/// `user` 消息**不会**崩塌，所以这是它与工具消息形态的交互。
///
/// 另一条**零代价**的落点（2026-10-01 卡住检测用到）：拼进**刚 push、还没发出去过**
/// 的那条 `tool_result` —— 它不在任何已缓存前缀里，改它一个字都不废。
pub const TOOL_BUDGET_HINT: &str =
    "Tool budget exhausted. Stop calling tools and give the user your final answer now.";

// ── 子代理（A1：`Agent` 工具）────────────────────────────────────
//
// 模型调 `Agent` ⇒ 新开一个**空白消息数组**跑独立的工具循环，**只把最终文本**
// 回灌成 `tool_result`。中间那些 Read / Grep 的原始输出留在子代理自己的上下文里，
// 不进主对。—。这正是它省上下文的地方。
//
// 五条硬约束（backlog A1，不得放宽）：
//   ① **独立上下文**：子代理用自己的 `history`，与主对话零共享；
//   ② **结果可归因**：回灌文本与事件都带 `task_id`。它仍是**进程内存态**计数器
//      （`TASK_SEQ`）—— 因为它会出现在给模型看的回灌文本里，短才好读；跨进程的唯一性
//      由 `session_id()`（A11 起是真值，见下）在 `system/init` / `result` 与启动日志里提供；
//   ③ **并发 = 花钱**：三重闸门 —— 串行执行（`tools::parallel_safe("Agent")` 为
//      false）+ 轮次上限 + token 预算封顶；
//   ④ **进度回前端**：`task_started` / `task_progress` / `task_done`；
//   ⑤ **防递归**：子代理的工具集里**剔掉 `Agent`** —— 否则一个任务能派无限层子代理。

/// 默认硬上限（CMD-084 收紧）：`general` / `coding` / 自定义 **15 轮**，`explore`
/// 只读子代理另行用 [`subagent_role::EXPLORE_HARD_ROUNDS`] = **10 轮**（调用点按角色取
/// `Role::round_caps()`）。复盘 fork **不跟这个值走**（保持 `MAX_REVIEW_ROUNDS = 4`）。
///
/// 8 轮会把「没花完钱」的任务提前截断（2026-10-16 实测 13/13 个子代理全部撞 8 轮顶）；
/// 20 轮又给了实现类过长的链式思考空间。15 轮 + 10 轮软收口，在「跑完测试」与
/// 「不把 4–8 分钟烧在只读审计上」之间取平衡（CMD-084 的 `D:\test` 4-Trial A/B）。
pub const MAX_SUBAGENT_ROUNDS: usize = subagent_role::DEFAULT_HARD_ROUNDS;

/// 单个子代理的预算封顶（**加权单位**，不是原始 token 数 —— 2026-10-24 改）。
///
/// 为什么改：旧口径把 `cache_read` 按原价计进预算，而它的单价只有 miss 的 1/50。
/// 实测 9 个子代理里 6 个在第 11–13 轮、~30 万原始 token 处被掐断，交回 134–345 字的残片；
/// 按平台单价折算，它们实际只花了很小一笔。现在按「钱」计：
/// `in×1 + out×4 + cache_read×2% + cache_create×1.25`（缓存命中比例见
/// `CACHE_READ_PRICE_PCT`，与 `pricing.json` 同源），
/// 300_000 单位 ≈ 30 万未命中输入 token 的成本量级，缓存命中不再吃掉额度。
pub const SUBAGENT_BUDGET_TOKENS: u64 = 300_000;

/// 子代理**倒数第二轮**的收口指令：拼进最后一条 `tool_result`，提醒它「下一轮就是最后一轮，
/// 用完整报告收口」，避免拖到轮数打满才被硬截成部分报告（2026-10-16）。
///
/// 落点纪律同 `TURN_BUDGET_HINT`：**拼进已有 `tool_result` 的文本内部**，不动消息条数 /
/// 块结构。此刻那条 `tool_result` 是上一轮刚 push、**还没发出去过**的（不在任何已缓存前缀
/// 里）⇒ 改它对子代理自己的前缀缓存**零代价**，且全程**只注入一次**。它只进子代理自己的
/// history，**不碰主对话前缀**。
pub const SUBAGENT_WRAP_HINT: &str =
    "You are approaching your final round or your budget limit. Stop exploring and write the \
final report NOW, in exactly three parts: (1) Conclusion -- what you found or did, a few \
sentences; (2) Evidence -- exact file:line or command -> result for each claim; (3) Not \
verified -- what you did not check and the assumptions you made. Do not retell your steps \
and do not paste raw tool output.";

/// 预算用量 → 加权单位（2026-10-24）。权重与平台单价同源：
/// 未命中输入 1、输出 4、缓存写入 1.25、**缓存命中 1/50**。
///
/// 用整数运算（`read / 50`）而不是浮点：预算是闸门，同一份用量必须永远得到同一个整数，
/// 否则「刚好在边界」的两次运行会一次过、一次不过。
pub fn subagent_usage_units(input: u64, output: u64, cache_read: u64, cache_create: u64) -> u64 {
    input
        .saturating_add(output.saturating_mul(4))
        .saturating_add(cache_read.saturating_mul(CACHE_READ_PRICE_PCT) / 100)
        .saturating_add(cache_create.saturating_mul(5) / 4)
}

/// 收口线：预算用到 80% 就注入一次「写完整报告」的提示（不等轮数倒数第二）。
pub const SUBAGENT_BUDGET_WRAP_PERCENT: u64 = 80;

/// 是否已到收口线（按加权预算）。
pub fn subagent_budget_wrap_due(spent: u64, budget: u64) -> bool {
    budget > 0 && spent.saturating_mul(100) >= budget.saturating_mul(SUBAGENT_BUDGET_WRAP_PERCENT)
}

/// 撞预算时补进 `tool_result` 的说明：既告诉子代理别再调工具，也告诉它这一轮不执行。
pub const SUBAGENT_BUDGET_SKIP: &str =
    "Not executed: this subagent reached its budget. Do not call more tools. Write the final \
report now, including what was completed, what was not, and any evidence you already have.";

/// 回灌给主对话的子代理报告字符上限。子代理的返回值**不走** `tools::apply_budget`
/// （那条路只覆盖内置工具），不在这里收口的话，一份长报告能直接把主对话上下文顶爆。
///
/// 2026-10-27：**按角色分级**，见 `subagent_role::Role::report_chars()`（explore 1.5k /
/// review 2k / coding 与 research 3k / general 8k）。这里保留 8,000 只作两处的缺省：
/// `Role::General` 与**fork 技能**（技能没有角色，维持旧行为）。
pub const SUBAGENT_REPORT_CHARS: usize = 8_000;

/// 子代理**内部过程转发**的**单条**内容上限（字符）。转发的初衷是让用户看到「它在做什么」，
/// 且（2026-10-16 用户要求「让用户清楚看到子代理干了什么」）**不再把内容截短** —— 旧值
/// 4000 会在单块文本（thinking / text / tool 入参 / tool_result）稍长时就切掉，用户看不到全貌。
/// 新上限 **200_000**（与前端单命令终端缓冲 `TERM_BUF_MAX=200_000` 同量级），仍保留
/// `log::truncate_chars` + `…(truncated)` 作为**极端兜底**（绝不静默丢），只是现实里够不着。
/// 超限的代价评估：前端本就对渲染做二次收敛（`.tool-out` 只显示前 600 字符、思考展开走
/// `THINK_INLINE_MAX`、终端缓冲封顶 200k），所以放开这里不会把 DOM 撑爆；涨的是单行 IPC 体积。
pub const SUBAGENT_EVENT_ITEM_CHARS: usize = 200_000;

/// 子代理**内部过程转发**的**整段**上限（字符，跨所有轮累计）。一个多轮、每轮跑命令的子代理
/// 能产出几十万字符；完全不设上限有风险（单行 IPC / 前端内存），故给一个与**轮数上限匹配**的
/// 足够大上限 —— 否则轮数越多越容易在正常任务上撞顶（旧值 `2_000_000` ≈ 10 条满额块，而轮数
/// 已从 8 提到 `MAX_SUBAGENT_ROUNDS = 20`，20 轮下更易撞顶）。
///
/// **取值依据（2026-10-16）**：`MAX_SUBAGENT_ROUNDS` 轮 × 每轮最多 2 条转发消息（assistant
/// 内容块 + `tool_result`）× 单条上限 `SUBAGENT_EVENT_ITEM_CHARS` = `20 × 2 × 200_000`
/// = **8_000_000**。绝大多数子代理远达不到，只有病态外溢才触发兜底。仍保留整段上限（而非
/// 取消）：它是**极端兜底**，防「模型失控 + 逐块都不超单条上限」的组合把单行 IPC / 前端内存
/// 一起顶爆。用尽后只发一条 `truncated:true` 标记，之后不再转发（明确标记，不静默丢）。
pub const SUBAGENT_EVENT_TOTAL_CHARS: usize = 8_000_000;

/// 子代理的系统提示词（**角色段**）。英文的原因同 `TRIMMED_MARKER`：这是给模型看的元信息，不进 i18n。
///
/// 它在 `main()` 里被拼成完整提示词时**还会接上环境块与技能清单**（见那里的 `subagent_system`）
/// —— 光给这一段的子代理不知道自己的工作目录在哪，也不知道有哪些技能可用（2026-09-20 复查补）。
pub const SUBAGENT_SYSTEM: &str = "\
You are a subagent: a fresh, isolated assistant instance launched by another assistant \
to carry out ONE self-contained task with your own tools.

Rules:
- You do NOT share the caller's conversation. Everything you need is in the task below; \
if something is missing, state the assumption you made instead of asking.
- Work until the task is done, then reply with your FINAL REPORT only. The caller sees \
nothing but that report -- no tool output, no intermediate reasoning.
- Write that report in exactly three parts, in this order:
  1) Conclusion -- what you found or did, in a few sentences;
  2) Evidence -- the exact `file:line` (or `command -> result`) behind each claim;
  3) Not verified -- what you did NOT check, plus any assumption you had to make.
- Do not retell your steps, do not paste raw tool output, and do not restate the task.
- Do not ask the user questions; you have no interactive channel.";

/// 进程内存态的 task 序号 —— 它要出现在给模型看的回灌文本里，短才好读；
/// 跨进程的唯一性由 `session_id()` 补上（约束②）
pub static TASK_SEQ: AtomicU64 = AtomicU64::new(0);

// ── 后台复盘 fork（A4：长期记忆的**触发点**）──────────────────────
//
// 触发条件（2026-10-11 方案 B：由「进程内每 N 轮」改为「按会话 + 按时间」；
//           2026-10-13 折中：每会话配额**按作用域各一份**，时间闸仍共享）：
//   ① 本轮确实完成了一次用户提问（判定点就在 user 分支、run_query 返回之后）；
//   ② 距上次复盘 ≥ REVIEW_MIN_GAP_SECS（30 分钟）—— **两侧共享**同一个「上次时间」，
//      任一作用域刚复盘过，另一侧 30 分钟内也不跑；
//   ③ **本轮 scope** 在本次会话（= 本 agent 进程）尚未复盘过（每会话每 scope ≤ 1 次）。
// 三条全满足才派一个后台 fork 去复盘这段对话，把值得留的结论用 Remember 写进长期记忆。
//
// 为什么放弃「进程内每 N 轮」：旧的 questions 是**进程内局部变量**，而 agent 频繁重启
// （换模型 / 换档位 / 新对话 / 中断 / App 重启都会重启 agent）⇒ 计数归零，阈值（默认 10）
// 永远够不着，写入侧事实上从未触发过（2026-10-11 运行时证据）。改成「按会话 + 按时间」后，
// 门槛不再依赖单进程活多久。
//
// 频次硬上限（用户成本敏感）：**每会话每作用域 ≤ 1 次**（会话 = 本进程）+ **距上次复盘
// ≥ 30 分钟**（时间戳落盘、跨进程重启有效、两侧共享）⇒ 一次触发只 spawn 一个后台线程、
// 无循环重。单次 。1 次云调用。
//
// **不引定时器**（backlog 硬约束）：定时器会在用户什么都没干的时候空转（每次都真花钱）。
//
// 「后台」的确切含义：**在提问之间**跑。run_query 返回（答案已交付前端）之后才 spawn，
// 下一次提问进来之前 join —— 所以它**不占任何一次回答的时延**，用户读答案/打字的那几秒
// 正好把复盘跑完。它不是「随时并发」：agent 的 stdout 契约是逐行 JSON，两条线程同时
// emit 会交错（见 run_review_fork 的注释）。
//
// 为什么值得：取回侧（SessionSearch）2026-09-19 就通了，但**一直只有取回、没有写回**
// —— 用户每次都要重新交代一遍相同的偏好与约定。

/// 距上次复盘的最小间隔（秒）。方案 B 的「按时间」那一半 —— 与「每会话 ≤ 1 次」叠加，
/// 共同封顶复盘频次。取 30 分钟：一次复盘真调模型（预算 12 万 token），用户成本敏感，
/// 一天至多几次足够；再密只是把同样的结论反复写。
pub const REVIEW_MIN_GAP_SECS: i64 = 30 * 60;

/// 复盘 fork 的轮次上限与 token 预算。比子代理（20 轮 / 30 万）更小：它只做
/// 「判断 + 写几条」，正常一两轮就结束；上限只是防它失控烧钱。
pub const MAX_REVIEW_ROUNDS: usize = 4;

pub const REVIEW_BUDGET_TOKENS: u64 = 120_000;

/// 送进复盘的对话快照上限（字符）。复盘看的是**结论**，不需要逐字原文 ——
/// 快照太大只会让这次后台调用变贵。
pub const REVIEW_TRANSCRIPT_CHARS: usize = 6_000;

/// 一次复盘最多写几条记忆（写在提示词里）。复盘频次低（每会话至多一次），贪多必然灌进一堆琐事。
pub const REVIEW_MAX_ITEMS: usize = 3;

/// 复盘 fork 的**白名单工具集**（backlog A4 原文：「只放白名单工具（写记忆 / 改技能）」）。
///
/// 逐件的理由：
///   · `Remember` / `Write` / `Edit` —— 写记忆与改技能，是它被派出来的**唯一目的**；
///   · `Read` / `Glob` / `Grep` —— 要核对「这条结论到底对不对」时得能查证，
///     否则它只能凭快照猜，而猜错的东西会一直留在记忆里；
///   · `Skill` —— 读技能正文（改技能前至少先看看现在写的是什么）。
/// **不在名单里的一律拿不到**（`Cmd` / `PowerShell` / `WebFetch` / `Agent` / MCP 工具…）：
/// 这是一个**无人值守**的后台进程，工具面必须最小。`Agent` 不在名单里也就顺带防了递归。
pub const REVIEW_TOOL_WHITELIST: [&str; 7] =
    ["Read", "Glob", "Grep", "Write", "Edit", "Skill", "Remember"];

/// 复盘 fork 的系统提示词（**角色段**）。与 SUBAGENT_SYSTEM 一样是给模型看的元信息，
/// 不进 i18n。它在 main() 里拼一次（角色段 + 环境块 + 技能清单），所有复盘共享同一段前缀。
///
/// 2026-10-11（方案甲）：从泛化复盘升级为**结构化抽取** —— 写明抽取分类、不抽清单与
/// **禁写凭据**四类口径；触发条件、频次、工具集、写回通道一行未动。这段只出现在复盘
/// 自己那一次请求的 system 上（见 build_review_system 的唯一调用点），与主对话的固定
/// 前缀不是同一段，改它不影响主对话缓存。
pub const REVIEW_SYSTEM: &str = "\
You are Lunac's background reviewer. A conversation has just finished and you are extracting \
what, if anything, deserves to be kept in the user's LONG-TERM MEMORY. This is structured \
extraction with a fixed scope, not a free-form retrospective.

Long-term memory means: durable facts that stay true across conversations and that nobody should \
have to be told twice. It is loaded into the assistant's context at the start of every future \
session.

Extract ONLY these categories:
- User preferences and working style: stated language, tone, tools, habits.
- Project conventions and rules: how this project is built, tested, laid out, or named.
- Environment and toolchain facts: which tools or SDKs are installed, exact versions, and paths \
that matter later.
- Background and decisions for long-running work: what was decided, and the reason behind it.

Do NOT extract:
- One-off details of the task just finished, or a play-by-play of what was done.
- Anything that can be read back from the repository or files at any time (existing code, file \
contents) — it does not need to be remembered.
- Temporary state, progress, or to-do items.
- Anything already present in the memory shown below.
- Chit-chat, and anything you are merely guessing. A wrong memory is worse than a missing one, \
because it silently misleads every future session.

NEVER write credentials. If the conversation contains any API key, token, password, private key, \
connection string, or similar secret, do NOT write it to memory under any circumstance, and not \
even partially. Leave it out entirely.

Rules:
- Judge first, act second. Most conversations contain NOTHING worth remembering — that is the \
normal outcome.
- If nothing qualifies, reply with exactly `NOTHING_TO_REMEMBER` and nothing else. Do not call \
any tool in that case, and do not explain or summarise why — that reply is a counter line, not \
a report (2026-10-27, §待办 3-16 P0-3).
- Otherwise save at most a few facts, one per `Remember` call, each a concise self-contained \
sentence in the user's own language. No paths or IDs that will be meaningless later.
- The memory shown to you may be split into pages (headings like `## build`). When a fact belongs \
with an existing page, pass that page's name as `page` so related facts stay together; otherwise \
omit `page`.
- If a new fact contradicts or supersedes something already in the memory, do NOT keep both: \
rewrite that part with ONE `Remember` call using `replace: true` (same `page` when the old fact \
lives in a page), so exactly one of the two claims survives. Two contradictory bullets are worse \
than one slightly stale bullet.
- You may use Read / Glob / Grep to verify a fact before saving it. You may fix one of the \
user's skills under the skills directory with Edit / Write, but ONLY when the user's own words \
in the conversation clearly established that it is wrong or should be improved; never \
speculatively.
- When you did save something, reply with ONE short line naming what you saved. Nobody reads \
this reply except the log — never paste the conversation back into it.";

/// 同一批只读工具的最大并发数（Batch V4-2：4 → 6）。
pub const TOOL_PARALLELISM: usize = 6;

/// 同一批**子代理**（`Agent` / fork 技能）的最大并发数（A14，2026-09-20）。
///
/// 与 `TOOL_PARALLELISM` **刻意不同值**，理由完全不同：只读批受限于本地 IO，
/// 子代理批受限于**钱与端点**。每个子代理的预算是 `SUBAGENT_BUDGET_TOKENS`（30 万），
/// 3 个同时跑就是最坏 90 万 token 一起烧；再往上加，一次对话的花费会变成猜不到的量级。
/// 3 也是「模型一轮里真能拆出的互不依赖任务数」的常见上限 —— 再多它自己就该分批。
pub const SUBAGENT_PARALLELISM: usize = 3;

/// 审批等待的轮询片长：每片醒一次只看「用户有没有按停止」，**没有总超时**。
///
/// 原先这里是一个 300s 的审批上限（`APPROVAL_TIMEOUT_SECS`）：到点就按拒绝收场、
/// 还发 `control_cancel_request` 撤卡 —— 用户只是离开一会儿，回来就吃到一句
/// `Error: 审批超时（300 秒无响应）`。审批卡是**用户主动要过的一道闸**，等多久该由
/// 用户决定，故改成无限等待：不醒就不发任何请求（0 token 消耗），卡片一直挂着。
pub const APPROVAL_POLL_SLICE: Duration = Duration::from_millis(500);

/// 与 `memory_block_text` 相同，但按注入模式决定「如何说明这份正文」。
///
/// `full` 分支必须与改造前**逐字节一致**（缓存不变量）；`index` 只在 provenance 与 tail 之间
/// 多一行固定说明（模式在进程启动时固定，不会逐轮改写前缀）。
pub(crate) fn memory_block_text_mode(
    mode: MemoryMode,
    remember_tool_on: bool,
    body: &str,
    scope: tools::MemoryScope,
) -> String {
    if body.is_empty() && !remember_tool_on {
        return String::new();
    }
    let tail = if remember_tool_on {
        "- Add a fact with the `Remember` tool (one concise fact per call). Do not use it for \
         one-off details or for the current task's progress."
    } else {
        "- (The `Remember` tool is disabled in this session, so this memory can only be \
         extended outside this app.)"
    };
    let header = match scope {
        tools::MemoryScope::Global => "# Long-term memory",
        tools::MemoryScope::Pet => "# Long-term memory (desktop pet — private notes)",
    };
    // 来源 / 时间说明行（B2 于 2026-10-13 引入；B1 于 2026-10-17 改为描述逐条前缀）：
    // **固定前缀的一部分**（逐字节稳定、随 scope 不同），说明新格式与日期语义 ——
    // `- [YYYY-MM-DD · scope]` 的日期 = 该条事实的**最后确认时间**（不是初次得知）；
    // 无前缀 = 更早的、未记录日期的背景。不掺任何运行时变量（缓存前缀纪律）。
    let provenance = match scope {
        tools::MemoryScope::Global => "- Entries saved by the main assistant may start with \
            [YYYY-MM-DD · global]: the date is when the fact was last confirmed, not when it was \
            first learned. An entry without that prefix is undated background recorded earlier.",
        tools::MemoryScope::Pet => "- Entries in the desktop pet's own private memory may start \
            with [YYYY-MM-DD · pet]: the date is when the note was last confirmed, not when it \
            was first learned. An entry without that prefix is undated background recorded earlier.",
    };
    let index_note = match mode {
        MemoryMode::Full => "",
        MemoryMode::Index => "- The entries below are only an INDEX (page names plus shortened \
            first lines), not the full memory. Before relying on a remembered fact, call the \
            `MemorySearch` tool with a keyword or phrase to read the matching full entries.\n",
    };
    format!(
        "\n\n{header}\n\
         Durable facts saved in earlier sessions. Treat them as background you already know; \
         they are not part of the current request.\n\
         {provenance}\n\
         {index_note}{tail}\n\
         {MEMORY_BOUNDARY_MARKER}\n\n{body}",
    )
}

/// **跨会话长期记忆的边界标记**（Batch 2-2）。
///
/// 为什么需要它：重启后用户发一句无主语的「重新尝试一下」，模型会把 `MEMORY.md` 里的
/// 长期事实（尤其是别人会话的过程结论）当成「当前会话的上一轮操作」。这个标记把边界
/// 说死：长期记忆**只是背景**，指代不明且历史为空时**必须先问用户**。
///
/// 属于**固定前缀**（逐字节稳定，不随轮次 / 内容变化）—— 见 `memory_block_text_mode`
/// 的缓存纪律；正文仍拼在它之后。
pub const MEMORY_BOUNDARY_MARKER: &str = "[跨会话长期记忆参考 — 仅作背景参考，严禁当作当前会话的上一轮操作；若用户发来“重试一下/继续”等指代不明短句且当前对话历史为空，必须先向用户确认具体目标]";

/// 取桌宠成长笔记文本（人格地基）；没有 / 空 / 出错都返回 `None`（**不报错**）。
///
/// 与 `fetch_memory` 同理：成长为桌宠自我笔记，读不到就当没有，绝不阻断桌宠轮。
pub fn fetch_growth(bridge: Option<&mut mcp::McpSet>) -> Option<String> {
    let b = bridge?;
    match b.pet_growth_read() {
        Ok(t) => {
            let t = t.trim();
            if t.is_empty() || t == "(pet growth notes are empty)" {
                None
            } else {
                Some(t.to_string())
            }
        }
        Err(e) => {
            elog!("[agent] 桌宠成长笔记读取失败（当作没有）: {e}");
            None
        }
    }
}

/// 取桌宠成长笔记的注入段（带前导空行；拿不到 ⇒ 空串，不报错、不阻断）。
///
/// `pet_growth_on` = `PetGrowth` 真的在工具池里（段里写着「用 `PetGrowth` 追加」，工具不在还
/// 这么写，等于指挥模型去调一个不存在的工具）。注入侧上限**复用 `cap_inject`**
/// （= `MEMORY_INJECT_CHARS`，同一份真相源，§62 不新增第三份常量）。
pub fn growth_block(bridge: Option<&mut mcp::McpSet>, pet_growth_on: bool) -> String {
    let body = fetch_growth(bridge).map(|text| cap_inject(&text)).unwrap_or_default();
    let block = growth_block_text(pet_growth_on, &body);
    if !block.is_empty() {
        if body.is_empty() {
            elog!("[agent] 桌宠成长笔记为空，已注入 PetGrowth 引导（冷启动）");
        } else {
            elog!("[agent] 桌宠成长笔记已注入（{} 字）", body.chars().count());
        }
    }
    block
}

/// 组装成长笔记注入段（纯函数：只依赖「写侧是否可用」与正文，便于单测）。
///
/// 缓存纪律与 `memory_block_text` 同款：表头 + 引导是**固定前缀**，正文永远拼在其后 ——
/// 「空 → 有」时只有正文那一段 miss，不从块首整段作废。成长笔记只在**桌宠轮**注入
/// （见提问循环里 `turn_block` 的 Pet 分支），与全局记忆块拼在同一个上下文块里。
pub fn growth_block_text(pet_growth_on: bool, body: &str) -> String {
    if body.is_empty() && !pet_growth_on {
        return String::new();
    }
    let tail = if pet_growth_on {
        "- Add one with the `PetGrowth` tool (one concise note per call)."
    } else {
        "- (The `PetGrowth` tool is disabled in this session, so these notes can only be \
           extended outside this app.)"
    };
    format!(
        "\n\n# Growth notes (desktop pet — how you've chosen to behave)\n\
         Notes you wrote in earlier desktop-pet sessions about your own manner and habits. \
         Treat them as your own established style; they are not part of the current request.\n\
         {tail}\n\n{body}",
    )
}

/// 「桌宠发起的那一轮」在 user 消息里的来源标记（前端 `currentTurnFromPet` ⇒ `source:"pet"`，
/// 见 `app/src/main.ts` 的发送点）。与 `thinking:"off"` 同款：**只认这一个值**，其余（含缺省）
/// 一律全局 —— 识别不出就退回全局，绝不因为一个坏字段把一轮变成桌宠轮。
pub const TURN_SOURCE_PET: &str = "pet";

/// 由本轮 user 消息的 `source` 推出记忆作用域（缺省 / 其它值 = 全局）。
pub fn turn_memory_scope(msg: &Value) -> tools::MemoryScope {
    match msg.get("source").and_then(Value::as_str) {
        Some(v) if v.eq_ignore_ascii_case(TURN_SOURCE_PET) => tools::MemoryScope::Pet,
        _ => tools::MemoryScope::Global,
    }
}

/// 本进程是不是**桌宠槽**（Batch 21）。
///
/// 判据是宿主注入的 `LUNAC_PET_SLOT`（`lunac_core::agent::apply_slot_env` 给
/// `SLOT_PET` 设 `1`）。用它而不是猜槽位名：`StickerSearch` 只在桌宠槽注册，
/// 主聊天 / 侧对话的工具面逐字节不变。
///
/// 子代理（`LUNAC_SUBAGENT_DEPTH >= 1`）一律不算：它们继承父进程环境，而子代理的
/// 工具面本来就该是父代理的净子集 —— 不在这里再挡一道，桌宠派出的子代理会多出一件。
pub fn pet_slot_enabled() -> bool {
    crate::log::is_truthy(&std::env::var("LUNAC_PET_SLOT").unwrap_or_default())
        && !harness::subagent_depth_reached()
}
