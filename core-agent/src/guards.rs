// core-agent/src/guards.rs
//
// Split Batch 12：护栏 / 预算常量与纯函数（自 lib.rs 机械搬出，零行为变更）。
// lib.rs 以 use guards::*; 保持调用点不加前缀。

use super::*;

// ── 卡住检测（2026-10-01，用户要求）────────────────────────────────
//
// 动机来自同一批日志：进程#2 的 问#1 打了 16 轮，其中 6 次是 `SessionSearch` 在
// **反复换关键词瞎搜**（`Live2d`→`ComfyUI`→`任务`→`安装`→`帮你`→`E盘`）——
// 那不是「任务长」，是**原地打转**。靠放宽轮次/预算治不了它（只会让它多烧几轮），
// 得单独判、单独介入。
//
// ⚠️ **当前判据覆盖不了上面那个 6 连搜索，只覆盖「调用与结果都重复」那一类。**
// 那 6 次的 query 与结果**每轮都不同**（换一个词搜一次），属「低效探索」而不是
// 「机械重复」；要判它得看「这一轮有没有新信息进来」，那是语义判断，本轮**不做**。
// 如实记在这里，免得以后误以为「日志里那个案例已经被这条判据解决了」——
// 它现在的价值是兜住另一类真实形态：模型把同一条命令 / 同一个查询**原样**再发一遍。
//
// 形态照 OpenManus 的 `is_stuck()`（把最近几轮的 assistant 消息去重，只剩一条 ⇒ 卡死），
// 但我们比的是**工具结果**而不是模型的话 —— 结果才是「有没有进展」的物证。
//   · 这 4 轮的工具名**相同**；
//   · 最近 `STUCK_ROUNDS` 轮**每轮都只调用一个工具**；
//   · 这 4 轮的工具名**相同**；
//   · 这 4 轮的**结果文本头部相同**（`STUCK_FP_CHARS` 个字符）。
pub(crate) const STUCK_ROUNDS: usize = 4;
/// 头部又足以区分「读的是不同文件」（路径就在开头）。
/// （`Found N messages …`），整段比对会因为命中条数不同而永远不相等，反而抓不到。
/// 头部又足以区分「读的是不同文件」（路径就在开头）。
pub(crate) const STUCK_FP_CHARS: usize = 120;
/// 判定卡住后给模型的一次提示。**先提示、再收口**（用户 2026-10-01 定的处置）：
/// 误判的代价只是一句提示，而「再试一下就能通」的情况不少，直接掐掉太亏。
pub(crate) const STUCK_HINT: &str = "You have called the same tool repeatedly and the results are not \
changing — you are not making progress. Stop repeating it: either change your approach \
(a different tool, a more specific query, or reading the actual file), or give the user \
your best answer so far and state clearly what is still missing.";

// ── 只读探索漂移护栏（2026-12-01，用户报「思考和输出一直重复回环」）──────
//
// 证据来自 `plugin-data/ai/history/chat.db`（2026-11-30 两个桌宠热键会话）：
//   · 会话 A：182 轮工具往返，**0 轮写文件**，最长只读连续 182 轮；
//   · 会话 B：第一次写在第 120 轮，前面 228 次只读工具调用。
// 相邻 thinking 的文本相似度几乎为 0，说明模型不是逐字复读，而是**每轮重新
// 从零推理同一个结论**：thinking 按端点要求不回灌，只剩每轮一行阶段小结；
// `STUCK_ROUNDS` 又要求「同工具 + 同结果」，只读探索每轮读不同文件永远不触发。
//
// 这里只数「**没有调用写文件工具**」的连续轮次：
//   · 写成功 / 写失败 / 被审批拒绝都算「尝试过修改」，立即清零；
//   · 只读任务（代码审查、解释、大型项目定位）**不按轮数硬停** —— 16 轮对大型
//     项目是一种误杀（每个模块都要读）。这里第 6 轮软提示一次，第 10 轮起每 6 轮
//     （10/16/22…）再发一次强收敛提醒；真正的收口仍交给 token / 时间预算与
//     「无新证据」判据，不用固定轮数硬停。
pub(crate) const NO_EDIT_HINT_ROUNDS: usize = 6;
/// Batch 5：模糊需求先收敛的轮次 —— 比 `NO_EDIT_HINT_ROUNDS` 早一半。
/// 用户提示本身没有落点（`quality_gates::is_ambiguous_user_prompt`）时，第 3 轮只读
/// 就要求模型先写「目标文件 + 根因假设」（3 条以内）再动手或问 1 个澄清问题。
pub(crate) const INTENT_CONVERGE_ROUNDS: usize = 3;
/// 连续「没有任何新证据」的轮数：同一组 Read/Glob/Grep 参数反复出现才计数。
/// 3 轮提示，8 轮收口；读**新文件/新行区间**会清零，所以大型项目不会被轮数误杀。
pub(crate) const NO_PROGRESS_HINT_ROUNDS: usize = 3;
/// 进展闸门的保底硬收口阈值：只对「完全相同的读/搜参数反复出现」累计；
/// 参数变化 / 读到新证据立即清零，避免分页读大文件或排查多文件时误杀。
pub(crate) const NO_PROGRESS_STOP_ROUNDS: usize = 14;
/// Batch 2B：只读漂移打断默认关闭（默认不在排查中途硬打断）；
/// `LUNAC_NO_EDIT_CONVERGE=1` 显式开启。
pub(crate) const NO_EDIT_CONVERGE_ENV: &str = "LUNAC_NO_EDIT_CONVERGE";

pub(crate) fn no_edit_converge_enabled() -> bool {
    std::env::var(NO_EDIT_CONVERGE_ENV)
        .map(|v| crate::log::is_truthy(&v))
        .unwrap_or(false)
}

/// Batch 2B：其余旧教官式提醒默认统一关闭，仅 `LUNAC_LEGACY_COACHING=1` 回退。
pub(crate) const LEGACY_COACHING_ENV: &str = "LUNAC_LEGACY_COACHING";

pub(crate) fn legacy_coaching_enabled() -> bool {
    std::env::var(LEGACY_COACHING_ENV)
        .map(|v| crate::log::is_truthy(&v))
        .unwrap_or(false)
}

pub(crate) const FILE_EDIT_TOOLS: &[&str] = &["Write", "Edit", "NotebookEdit", "ApplyPatch"];

pub(crate) const NO_EDIT_HINT: &str = "You have spent {rounds} tool rounds reading/searching without \
editing a file. Stop re-reading the same evidence and stop restating the same conclusion. If the \
user's task requires a change, make the concrete edit now with Write/Edit/ApplyPatch (or state \
exactly what blocks you). If writes are disabled in this mode, present the plan/final answer now. \
If this task is genuinely read-only, keep going but only while each round adds new evidence; do \
not run another round just to confirm what you already know.";

/// 强收敛提醒的起始轮次：软提示（第 6 轮）之后再给一次更硬的收口要求。
pub(crate) const NO_EDIT_STRONG_ROUNDS: usize = 10;
/// 强收敛提醒的重复间隔：10 轮之后每 6 轮再来一次（10 / 16 / 22 …）。
pub(crate) const NO_EDIT_STRONG_EVERY: usize = 6;
/// CMD-104（S-3）：第 10 轮起的强收敛提醒文案（`{rounds}` 换成真实轮数）。
pub(crate) const NO_EDIT_STRONG_HINT: &str = "[收敛提醒] 已连续 {rounds} 轮只读探索且尚未修改任何文件。\
请立刻用 ApplyPatch 或 Edit 落盘第一处明确改动，避免无限扫描。";

/// CMD-117（Option C）：只读漂移进入**高轮次**（≥ 第 22 轮）后的收束轮次。
///
/// 10 / 16 轮仍用上面的强提醒（先催「立刻落盘第一处改动」）；到 22 轮还在只读，
/// 说明「再催一次动手」不够 —— 升级为二选一：立即动手，或把已核实的事实讲清楚、
/// 交还控制权。**依然不是硬停**（见 `no_edit_drift_hints_once_and_never_hard_stops`）。
pub(crate) const NO_EDIT_HANDBACK_ROUNDS: usize = 22;
/// 第 22 轮起的「交还控制权 / 立即动手」文案（参考 CMD-117 Option C）。
pub(crate) const NO_EDIT_HANDBACK_HINT: &str = "[交还控制权] 已连续 {rounds} 轮只读探索且尚未修改任何文件。\
立即停止继续扩展搜索：不要再发起新的 Read / Grep / Glob / PowerShell 扫描，直接基于已经读到的\
代码事实修改文件（Edit / ApplyPatch / Write），把第一处确定的改动落盘。\
如果缺少关键复现信息或目标本身存在歧义，不要继续只读空转：立刻在可见回复里列出已核实的事实、\
写明卡点并向用户提问，交还控制权，由用户选择下一步。";

/// 选这次强提醒该用哪一版文案：高轮次（≥ `NO_EDIT_HANDBACK_ROUNDS`）升级为交还控制权。
pub(crate) fn no_edit_strong_hint(rounds: usize) -> &'static str {
    if rounds >= NO_EDIT_HANDBACK_ROUNDS {
        NO_EDIT_HANDBACK_HINT
    } else {
        NO_EDIT_STRONG_HINT
    }
}

// ── U1-A：两级只读漂移硬闸（2026-12-01 之后，用户要求「别再无限只读」）──────
//
// 现状是「只在第 6 / 10 / 16 / 22 轮发文案」—— 实测仍能出现 182 轮 0 次写文件的
// 会话：文案发了，模型照旧下一轮再读一个文件。这里在文案之外补一条**两级**处置：
//
//   · `READ_ONLY_NUDGE_ROUNDS`(15)：正好第 15 轮发**一次**收敛提醒（讲清已确认
//     的事实 + 具体的改动计划），不拦任何工具；
//   · `READ_ONLY_HARD_GATE_ROUNDS`(25)：≥ 25 轮后**在执行前**直接拦掉
//     `Read` / `Grep` / `Glob`（`Err(...)` 工具结果），只留写类 / 询问类工具 ——
//     模型要么立刻落盘改动，要么如实把卡点交给用户。
//
// 计数只看「连续没有成功写文件」的轮次：写成功 / 新用户提问都立即清零。
/// 只读漂移「收敛提醒」的轮次（只发一次，**不拦工具**）。
pub(crate) const READ_ONLY_NUDGE_ROUNDS: usize = 15;
/// 只读漂移硬闸轮次：≥ 该值后 `Read` / `Grep` / `Glob` 在执行前被拦。
pub(crate) const READ_ONLY_HARD_GATE_ROUNDS: usize = 25;
/// 被硬闸拦下时回给模型的工具结果文案（逐字钉住，见 U1-A 单测）。
pub(crate) const READ_ONLY_HARD_GATE_ERROR: &str = "[read-only-hard-gate] Blocked after 25 consecutive read-only rounds without any file edit. Stop reading/searching — either apply your edit now (Edit/ApplyPatch/Write) or report the exact blocker to the user.";
/// 第 15 轮那一次收敛提醒（`{rounds}` 换成真实轮数）。
pub(crate) const READ_ONLY_NUDGE_HINT: &str = "[收敛提醒] 已连续 {rounds} 轮只读探索且尚未修改任何文件。请先在可见回复里写明「已确认的事实」，然后给出具体的改动计划（要改哪个文件、改什么），并立刻用 Edit / ApplyPatch / Write 落盘第一处改动。";

/// 硬闸只拦这三件「继续只读」的工具；写类 / shell / 询问类一律放行。
pub(crate) fn is_hard_gate_blocked_tool(name: &str) -> bool {
    matches!(name, "Read" | "Grep" | "Glob")
}

/// 硬闸判据：连续只读轮次达到 `READ_ONLY_HARD_GATE_ROUNDS` 才拦。
pub(crate) fn read_only_hard_gate_blocks(read_only_rounds: usize, tool: &str) -> bool {
    read_only_rounds >= READ_ONLY_HARD_GATE_ROUNDS && is_hard_gate_blocked_tool(tool)
}

/// 连续只读轮次推进：本轮**成功写过文件** ⇒ 立即清零；否则 +1（首次触发收敛提醒
/// 的那一轮由 `read_only_nudge_due` 判，`hint_sent` 是硬幂等 ⇒ 整回合只提醒一次）。
pub(crate) fn read_only_rounds_progress(rounds: usize, round_wrote: bool) -> usize {
    if round_wrote {
        0
    } else {
        rounds.saturating_add(1).min(999)
    }
}

/// 第 `READ_ONLY_NUDGE_ROUNDS` 轮那一次提醒：正好到达（且尚未发过）才发。
pub(crate) fn read_only_nudge_due(read_only_rounds: usize, hint_sent: bool) -> bool {
    !hint_sent && read_only_rounds >= READ_ONLY_NUDGE_ROUNDS
}

pub(crate) const NO_PROGRESS_HINT: &str = "You have repeated the same read/search calls for several rounds \
without adding new evidence. Do not call them again unchanged: read a different file/line range, \
change the query, or act on what you already have. If the task is genuinely blocked, state the \
blocker and the evidence you have; do not re-derive the same conclusion.";

/// 连续「没有写文件」轮次的推进结果。纯函数，单测覆盖边界。
///
/// **没有 Stop**：轮数不是进展。大型项目几十轮只读是正常的，硬停会截断合法工作。
/// `Hint` = 第 6 轮的软提示；`Strong` = 第 10 轮起每 6 轮的强收敛提醒（同样不是停）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoEditAction {
    None,
    Hint,
    Strong,
}

pub(crate) fn is_file_edit_tool(name: &str) -> bool {
    FILE_EDIT_TOOLS.contains(&name)
}

/// 写工具判据的对外别名：`stall_guard.rs` 复用它，保证「什么算写操作」只有
/// `FILE_EDIT_TOOLS` 一处权威来源（`Edit` / `NotebookEdit` 不可被漏判）。
pub(crate) fn is_write_tool(name: &str) -> bool {
    is_file_edit_tool(name)
}

/// 纯只读工具判据（G4-1 成对层对齐：`stall_guard.rs` 与主循环阶段摘要都从这一处
/// 取值，不再各自硬编码工具名）。
pub(crate) fn is_read_only_tool(name: &str) -> bool {
    is_evidence_tool(name)
}

/// 会引入「新证据」的调用：同一组参数再次出现时，`no_progress` 才计数。
pub(crate) fn is_evidence_tool(name: &str) -> bool {
    matches!(
        name,
        "Read" | "Glob" | "Grep" | "RepoMap" | "LSP" | "WebSearch" | "WebFetch"
    )
}

/// 一轮之后的「新证据 / 重复证据」计数：`Some((new, repeated))` = 本轮有证据调用；
/// `None` = 本轮没有读/搜调用（不计入 no-progress）。抽成纯函数便于单测。
pub(crate) fn progress_round(
    seen: &mut std::collections::HashSet<String>,
    calls: &[(String, String, Value)],
    round_edited: bool,
) -> Option<(usize, usize)> {
    if round_edited {
        return None;
    }
    let mut any = false;
    let mut new = 0usize;
    let mut repeated = 0usize;
    for (_, name, input) in calls {
        if !is_evidence_tool(name) {
            continue;
        }
        any = true;
        let key = format!("{name}\u{1}{input}");
        if seen.insert(key) {
            new += 1;
        } else {
            repeated += 1;
        }
    }
    any.then_some((new, repeated))
}


pub(crate) fn no_edit_progress(
    streak: usize,
    hint_sent: bool,
    round_edited: bool,
) -> (usize, bool, NoEditAction) {
    if round_edited {
        return (0, false, NoEditAction::None);
    }
    let next = streak.saturating_add(1);
    if no_edit_strong_due(next) {
        return (next, true, NoEditAction::Strong);
    }
    if !hint_sent && NO_EDIT_HINT_ROUNDS > 0 && next >= NO_EDIT_HINT_ROUNDS {
        (next, true, NoEditAction::Hint)
    } else {
        (next, hint_sent, NoEditAction::None)
    }
}

/// 强收敛提醒的触发判据：第 `NO_EDIT_STRONG_ROUNDS` 轮，以及之后每 `NO_EDIT_STRONG_EVERY`
/// 轮（10 / 16 / 22 …）。纯由连续轮数决定 —— 写文件清零后自然从头再算。
pub(crate) fn no_edit_strong_due(next: usize) -> bool {
    next >= NO_EDIT_STRONG_ROUNDS
        && (next - NO_EDIT_STRONG_ROUNDS) % NO_EDIT_STRONG_EVERY == 0
}

// ── 外部依赖缓存空转（CMD-112）──────────────────────────────────
//
// 为什么需要它：standalone `agent.exe` 接不熟的 crate（WinRT `windows`）时，会连着十几轮
// PowerShell 去 grep `.cargo/registry`，一个工作区文件都不改。`no_progress_rounds` 抓不到
// （每轮 grep 的是不同文件 ⇒ 参数不重复、每轮都有「新证据」）；`no_edit_streak` 也分不清
// 「读工作区」和「翻依赖缓存」。这里只看**命中的位置**：连续几轮都在翻外部包缓存就软提示。
//
// 三段节奏（CMD-117 / Option C）：第 3 轮软提示、第 6 轮强收敛提醒，第 10 轮起每 6 轮
// （10 / 16 / 22 …）**交还控制权**（Handback）—— 先让模型把已核实的事实与卡点写进可见回复，
// 再由用户 / 上层编排选下一步。既不硬崩，也不闷头把轮数烧在缓存里。
pub(crate) const EXT_DEP_HINT_ROUNDS: usize = 3;
pub(crate) const EXT_DEP_STRONG_ROUNDS: usize = 6;
pub(crate) const EXT_DEP_HANDBACK_ROUNDS: usize = 10;
pub(crate) const EXT_DEP_HANDBACK_EVERY: usize = 6;

/// 第 3 轮的软提示（`{rounds}` 换成真实连续轮数）。
pub(crate) const EXT_DEP_HINT: &str = "[外部依赖缓存] 已连续 {rounds} 轮在翻外部依赖缓存而不是工作区代码。\
先 Grep 当前工作区，找这个 API 在本项目里已有的用法示例；如果确实没有，就写一个最小草稿，\
让 `cargo check` / `flutter analyze` 一步把准确签名报出来。不要再读第四个缓存文件。";
/// 第 `EXT_DEP_STRONG_ROUNDS` 轮（第 6 轮）的强提醒 —— 更硬，但仍不是停。
pub(crate) const EXT_DEP_STRONG_HINT: &str = "[收敛提醒] 已连续 {rounds} 轮在外部依赖缓存\
（`.cargo/registry` / `.pub-cache` / `node_modules`）里搜索，工作区仍无任何改动。\
继续读缓存不会收敛：现在就写出最小可编译草稿并跑编译器，让它给出准确签名与类型；\
只有编译器报错看不懂时，才回工作区 Grep 一个符号。";
/// 第 `EXT_DEP_HANDBACK_ROUNDS` 轮起每 `EXT_DEP_HANDBACK_EVERY` 轮的交还控制权提示：
/// 不再推它继续（也绝不硬崩），而是要求它把已核实的事实 / 卡点 / 可选下一步讲清楚。
pub(crate) const EXT_DEP_HANDBACK_HINT: &str = "You have probed external dependency caches for {rounds} consecutive rounds without editing workspace files. \
Stop probing external caches now: do NOT call another shell/read tool in dependency caches. \
Instead, summarize in your visible reply what you have verified so far, state what external API/SDK detail is still blocking you, \
and hand control back to the user (or supervising orchestrator) with concrete next-step choices \
(e.g., continue digging / provide a snippet / switch approach).";

/// 会「读外部依赖」的工具。只有这些工具的参数才可能指向包缓存。
pub(crate) const EXT_DEP_PROBE_TOOLS: &[&str] = &["PowerShell", "Bash", "Cmd", "Read", "Grep", "Glob"];
/// 包缓存路径标记。反斜杠写法与正斜杠写法都在表里（Windows 上两种都常见）。
pub(crate) const EXT_DEP_MARKERS: &[&str] = &[
    ".cargo/registry",
    ".cargo\\registry",
    ".cargo/git",
    ".cargo\\git",
    ".pub-cache",
    "node_modules",
    "site-packages",
    "target/doc",
    "target\\doc",
    "rustup/toolchains",
    "rustup\\toolchains",
];

/// 连续「翻外部依赖缓存」轮次的推进结果。纯函数，单测覆盖边界。
///
/// `round_edited`（本轮写了工作区文件）或本轮没碰缓存 ⇒ 清零；
/// 第 3 轮 `Hint`，第 6 轮 `Strong`，第 10 轮起每 6 轮 `Handback`（10 / 16 / 22 …）。
/// `Handback` 不是硬停：它要求模型自己收口、把控制权交回用户 / 上层编排。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtDepAction {
    None,
    Hint,
    Strong,
    Handback,
}

/// 这一轮的这个调用是不是在翻外部依赖缓存（`.cargo/registry` 之类）。
///
/// 为什么先把反斜杠归一成 `/`：`Value::to_string()` 是 **JSON 文本**，真实路径
/// `C:\Users\x\.cargo\registry` 会被转义成 `C:\\Users\\x\\.cargo\\registry` ——
/// 直接 `contains` 两种写法都命中不了，于是这个护栏在目标场景里等于不存在。归一之后
/// 正斜杠 / 反斜杠 / 转义写法都落到同一个形状上。
pub(crate) fn is_ext_dep_probe(tool_name: &str, input: &Value) -> bool {
    if !EXT_DEP_PROBE_TOOLS.contains(&tool_name) {
        return false;
    }
    let raw = input.to_string().to_ascii_lowercase();
    // JSON 里成对的 `\\`（转义后的一个真实反斜杠）与单独的 `\` 都归一成 `/`。
    let hay = raw.replace("\\\\", "/").replace('\\', "/");
    EXT_DEP_MARKERS
        .iter()
        .any(|marker| hay.contains(&marker.replace('\\', "/")))
}

pub(crate) fn ext_dep_probe_progress(
    streak: usize,
    round_edited: bool,
    round_hit_ext_dep: bool,
) -> (usize, ExtDepAction) {
    if round_edited || !round_hit_ext_dep {
        return (0, ExtDepAction::None);
    }
    let next = streak.saturating_add(1);
    if next >= EXT_DEP_HANDBACK_ROUNDS
        && (next - EXT_DEP_HANDBACK_ROUNDS) % EXT_DEP_HANDBACK_EVERY == 0
    {
        return (next, ExtDepAction::Handback);
    }
    if next == EXT_DEP_STRONG_ROUNDS {
        return (next, ExtDepAction::Strong);
    }
    if next == EXT_DEP_HINT_ROUNDS {
        return (next, ExtDepAction::Hint);
    }
    (next, ExtDepAction::None)
}

// ── 工具连续失败熔断（2026-11-15；2026-12-24 两级软熔断）────────────────
//
// 只统计**单工具轮**：并行调多个工具说明模型仍在推进，不算「卡在一个工具上」。
//   · 连续 2 轮失败 ⇒ 提示一次换方向（不中止）；
//   · 连续 4 轮失败 ⇒ 强制交还控制权提示（要求停止调用工具、总结卡点）；
//   · 连续 8 轮仍失败 ⇒ 保底收口（简短中性说明，不把原始报错灌进 final_text）。
pub(crate) const TOOL_FAIL_HINT_ROUNDS: usize = 2;
pub(crate) const TOOL_FAIL_FORCE_HANDBACK_ROUNDS: usize = 4;
pub(crate) const TOOL_FAIL_STOP_ROUNDS: usize = 8;
pub(crate) const TOOL_FAIL_HINT: &str = "This tool has now failed several rounds in a row. Do not retry it \
with the same idea again: switch to another tool, change the arguments materially, or stop and \
tell the user plainly what is blocking you and what you have already verified.";
pub(crate) const FORCE_HANDBACK_HINT: &str = "You have failed with the same tool for several rounds. STOP \
calling tools now: do not retry it again. In your next visible reply, summarize what you tried, \
what failed, the evidence you already have, and what information or decision you need from the \
user so they can decide the next step.";

// ── 单次提问的成本预算（2026-10-01；2026-11-02 改为「加权计点」）──────
//
// 闸门口径 = 该提问内**所有请求**的加权计点：`in + create + out` 全额，`read`（缓存命中）
// 按 `CACHE_READ_PRICE_PCT` 计。为什么改：实测长会话 **93.8%** 的输入 token 是缓存命中，
// 按面值计点会让 50 万预算在上下文只占 1/3 时就撞顶 —— 那天 3 小时里因此压了 58 次。
// 账面用量（in/read/create/out）不变，前端 `usage-*.jsonl` 的对账口径也不变，
// 只有这道闸的计点换了权重。
//
// ⚠️ **两件必须说清的事**：
//   ① 预算撞顶时**只续命、不压缩**（2026-11-02）—— 压缩必然丢掉 31–55 条消息 + 一次
//      摘要调用 + 整段前缀缓存作废，而实测那些压缩发生时上下文只占 128k 的 20.7%–52.1%，
//      压完反而让模型失去中段对话、开始重做。所以续命本质上是把闸门**渐进地抬高一档**，
//      `MAX_BUDGET_EXTENSIONS` 才是真上限。只有上下文真的接近上限才做
//      `compact_history(Force)`。
//   ② 真要做压缩时**必须真的把体积降下来**才算数。`Force` 档已经压到只留最近 2 条，
//      若它 `elided + dropped == 0`，说明体积在**对话本身**（不是工具结果）——
//      再压就是白废一次缓存 + 白花一次摘要钱，那种情况**直接收口**。
pub(crate) const TURN_BUDGET_ENV: &str = "LUNAC_TURN_BUDGET_TOKENS";
/// 默认关闭（0 = 不设成本闸门）。
///
/// 证据（`temp\logs\agent-2026-11-10.log`）：默认 50 万计点在长任务里一晚撞了 5 次，
/// 每次都触发 `Compact::Force` 丢掉 101–84 条旧消息；而当时上下文只占 66% / 81% /
/// 96% / 98%，其中 66% / 81% 两次根本没到水位，压完模型就丢掉中段对话、开始重做。
/// 现在压缩只在真实水位（0.72 瘦身 / 0.85 摘要 / 0.95 丢弃）与 400 兜底时发生；
/// 需要成本闸门时默认 50 万 —— 与子代理的 `SUBAGENT_BUDGET_TOKENS`(30 万) 同量级。
pub(crate) const DEFAULT_TURN_BUDGET_TOKENS: u64 = 0;
/// 撞预算后最多续命几次（用户 2026-10-01 定 2 次）。最坏累计 ≈ 3 × 预算。
/// **只用于「没有未完成的任务清单」的普通问答**；有计划且计划未完成时**不数次数**
/// （2026-11-03 用户口径「任务完成前不因预算退出」，见 [`budget_extension_allowed`]）。
pub(crate) const MAX_BUDGET_EXTENSIONS: usize = 2;
/// 缓存命中在计点里打几折（百分比）。取值来源：`config\pricing.json` 预置表
/// （`app-flutter/rust/src/usage.rs` 的 `DEFAULT_PRICING_JSON`，DeepSeek 官方价目）。
/// **只影响计点，不改账面用量**（`in` / `read` / `out` 原样上报）。
pub(crate) const CACHE_READ_PRICE_PCT: u64 = 2;
/// 上下文占上下文预算低于这个比例 ⇒ 预算撞顶时**跳过压缩**、直接续命（2026-11-02）。
/// 判据来自实测：58 次压缩全部发生在 20.7%–52.1% 之间，没有一次是水位逼出来的。
pub(crate) const BUDGET_EXTEND_ROOMY_RATIO: f64 = 0.6;
/// 同一提问内「预算触发」的强制压缩次数上限。轮首水位档与 400 兜底**不在此列**
/// （那两档是安全刚需，不受此限）。
pub(crate) const MAX_BUDGET_COMPACTS_PER_TURN: usize = 1;
/// 两次预算压缩之间至少相隔的轮数（防「压完立刻再撞、再压」）。
pub(crate) const BUDGET_COMPACT_MIN_ROUNDS: usize = 6;
/// 预算用尽时的收口指令。与 `TOOL_BUDGET_HINT` 同款措辞、同一个落点纪律。
pub(crate) const TURN_BUDGET_HINT: &str =
    "This turn's cost budget is used up. Stop calling tools and give the user your final \
answer now, listing what is done and what remains.";
/// 硬收尾时补进**最后一条 `tool_result`** 的断点说明（2026-11-03）。
///
/// 为什么需要：硬收尾只改 `result.result`（给用户看的那句），而 agent 自己的 `history`
/// 里最后一条助手正文仍是**半截**。用户接着说「继续」时，模型只看到一条戛然而止的助手
/// 里最后一条助手正文仍是**半截**。用户接着说「继续」时，模型只看到一条戛然而止的助手
/// 这里把断点与「不要重复」写进模型下一轮一定会读到的位置（尾部新内容，不碰前缀缓存）。
pub(crate) const CUT_OFF_NOTE: &str =
    "[Lunac harness, not tool output] The previous reply was cut off before the task finished. \
If the user asks you to continue, resume from exactly where it stopped. Do NOT repeat or \
restate any text you already produced above.";

// ── 任务级预算（S2 长任务托管第一刀，2026-10-22）─────────────────────
//
// **与回合预算的区别**：`TURN_BUDGET_TOKENS` 是「一次用户提问」的软闸 —— 撞顶后压缩续命、
// 再清零计点；有计划且计划未完成时不数续命次数，只有「上下文再也压不动 / 不宽裕」才停。
// 本闸是「同一个 agent 进程（= 一段连续任务）」的**跨提问累计**：用户连着追问十轮，
// 钱是加在一起算的，撞顶后**不再续命**（否则续命就把任务级上限也一起抬走了）。
//
// 本切片（有意的最小档，边界如实记）：
//   · **只测量 + 收紧**：撞顶后不硬拒绝新提问（S2 的目标是「预算不再终止计划」，
//     真正的「断点续跑」需要检查点 / 调度层，本切片不做）；
//     真正的「断点续跑」需要检查点 / 调度层，本切片不做）；
//   · 撞顶。*所有后续提问禁用预算续。* 。每问最多一个回合预算，不再膨胀。7 倍；
//   · 口径与回合预算**逐字一致**（主请求的 `in + read + create + out`；不含子代理 /
//     复盘 fork —— 它们的预算各自独立，见 `SUBAGENT_BUDGET_TOKENS` / `REVIEW_BUDGET_TOKENS`）；
//   · `0` = 关闭（默认）—— 任务级是**整段任务**的口径，不能默认打开。
pub(crate) const TASK_BUDGET_ENV: &str = "LUNAC_TASK_BUDGET_TOKENS";
pub(crate) const DEFAULT_TASK_BUDGET_TOKENS: u64 = 0;
/// 任务级预算撞顶时的收口指令。与 `TURN_BUDGET_HINT` 同款措辞、同一个落点纪律。
///
/// **必须显式写明「来自 harness、不是工具输出」**：这句话是拼在最后一条 `tool_result`
/// 文本尾部的（零代价落点，见 `append_hint_to_last_tool_result`），紧跟在 `Read` 的文件
/// 内容后面 ⇒ 2026-10-22 实测模型把它当成「文件里夹带的伪造指令」并特意声明不执行。
/// 加上来源限定后语义才不会被误读成被读取内容的一部分。
pub(crate) const TASK_BUDGET_HINT: &str =
    "The Lunac harness (not the tool output above) reports that the task-level cost budget \
for this session is used up. Stop calling tools and give the user your final answer now, \
listing what is done and what remains.";

/// 任务级预算计数器：**跨提问存活**（由 `main()` 持有、按 `&mut` 传进 `run_query`）。
///
/// `used` 只累加主请求的用量；`warned` 保证「撞顶」这件事整个进程只上报一次
/// （跨提问仍是同一条预算，重复提示只会把状态栏刷成噪音）。
pub(crate) struct TaskBudget {
    pub(crate) limit: u64,
    pub(crate) used: u64,
    pub(crate) warned: bool,
}

impl TaskBudget {
    pub(crate) fn new(limit: u64) -> Self {
        Self { limit, used: 0, warned: false }
    }

    /// 记一笔用量（与 `turn_tokens` 的三个累加点逐处对齐）。
    pub(crate) fn record(&mut self, tokens: u64) {
        self.used = self.used.saturating_add(tokens);
    }

    /// `limit == 0` ⇒ 整条闸门关闭（逐字节保持旧行为）。
    pub(crate) fn over(&self) -> bool {
        self.limit > 0 && self.used >= self.limit
    }

    pub(crate) fn describe(&self) -> String {
        format!("{}/{}", self.used, self.limit)
    }
}

/// 解析任务级预算上限。坏值 / 空值一律退回默认（= 关闭），与 `turn_budget_tokens` 同风格 ——
/// 宁可不开闸，也不要让一个笔误的环境变量把长任务掐死。
pub(crate) fn parse_task_budget(raw: Option<&str>) -> u64 {
    match raw {
        Some(v) => v.trim().parse::<u64>().unwrap_or(DEFAULT_TASK_BUDGET_TOKENS),
        None => DEFAULT_TASK_BUDGET_TOKENS,
    }
}

pub(crate) fn task_budget_tokens() -> u64 {
    parse_task_budget(std::env::var(TASK_BUDGET_ENV).ok().as_deref())
}

/// 回合预算撞顶后能否续命。
///
/// 语义（2026-11-03 用户口径「任务完成前不因预算退出」）：
/// * **有计划且未完成** ⇒ 预算只当节流阀：忽略续命次数上限、忽略任务级预算撞顶，
///   只要上下文还能安全继续（压动了 / 仍宽裕）就一直续；
/// * **没有未完成计划** ⇒ 保持旧行为（`MAX_BUDGET_EXTENSIONS` 次上限、任务级一票否决），
///   只要上下文还能安全继续（压动了 / 仍宽裕）就一直续；
pub(crate) fn budget_extension_allowed(
    compressed: bool,
    roomy: bool,
    extensions: usize,
    cap: usize,
    task_over: bool,
    plan_unfinished: bool,
) -> bool {
    if plan_unfinished {
        return compressed || roomy;
    }
    (compressed || roomy) && !task_over && extensions < cap
}

/// 预算撞顶时**是否值得做一次 `Compact::Force`**（纯函数，便于单测）。
///
/// 三条否决理由：
///   · `compacted` —— 本轮轮首已经压过（同一轮再压一次只是白废缓存）；
///   · `roomy` —— 上下文还没到 60%，压了只会丢消息（2026-11-02 的主修复）；
///   · 本问已压次数到顶 / 距上次压缩不足 `BUDGET_COMPACT_MIN_ROUNDS` 轮。
pub(crate) fn should_budget_compact(compacted: bool, roomy: bool, done: usize, rounds_since: usize) -> bool {
    !compacted
        && !roomy
        && done < MAX_BUDGET_COMPACTS_PER_TURN
        && (done == 0 || rounds_since >= BUDGET_COMPACT_MIN_ROUNDS)
}

/// 把一次请求的用量折成「预算计点」。**唯一实现** —— 三个累加点都走它
/// （主请求、`message_delta` 补报、后台复盘并入）。缓存命中按权重折算，
/// 账面用量不受影响。
pub(crate) fn budget_points(input: u64, read: u64, create: u64) -> u64 {
    input
        .saturating_add(create)
        .saturating_add(read.saturating_mul(CACHE_READ_PRICE_PCT) / 100)
}

// ── 端点侧缓存的冷/热（2026-10-01，用户要求）──────────────────────
//
// `result` 事件里的费用原先恒为 `0.0`（字段名 `total_cost_usd`，前端零引用）。
// 现在。*同一张价目表**真算，字段改名为 `total_cost`（`{amount, currency, basis}`）：
//   · 币种。**CNY**（`pricing.json` 的单位是「元 / 百万 token」），叫 `_usd` 就是错的。
//     而换算美元需要汇。—。项目里没有、也不该编一个；
//   · 单价取自 `app-flutter/rust/src/usage.rs` 。`DEFAULT_PRICING_JSON`（DeepSeek 官方价目。
//     非高峰基础价）：`input=1 / cache_read=0.02 / cache_write=0 / output=4`。
//   · **不含峰谷 / 节假日价**（那要按日期与小时查 `time_windows`）⇒ 这个数只。*下界**。
//     权威值仍是宿主的 `usage.rs` + `pricing.json`（按天、按时段、按模型计价）。
pub(crate) const PRICE_INPUT_PER_MTOK: f64 = 1.0;
pub(crate) const PRICE_CACHE_READ_PER_MTOK: f64 = 0.02;
pub(crate) const PRICE_CACHE_WRITE_PER_MTOK: f64 = 0.0;
pub(crate) const PRICE_OUTPUT_PER_MTOK: f64 = 4.0;
pub(crate) const PRICE_CURRENCY: &str = "CNY";
/// `basis` 只写一句人话，说明「这个金额是怎么来的、为什么可能偏低」。
pub(crate) const PRICE_BASIS: &str = "pricing.json 预置基础价（不含峰谷），宿主 usage.rs 为权威";

/// 这次提问的总费用（`pricing.json` 的币种，单位「元」）。四项分别按每百。token 单价折算。
///
/// 纯函数、整数入参：同一份用量永远得到同一个数（与 `budget_points` 的纪律一致）。
pub(crate) fn usage_cost(input: u64, cache_read: u64, cache_create: u64, output: u64) -> f64 {
    let per_m = |tokens: u64, price: f64| tokens as f64 * price / 1_000_000.0;
    per_m(input, PRICE_INPUT_PER_MTOK)
        + per_m(cache_read, PRICE_CACHE_READ_PER_MTOK)
        + per_m(cache_create, PRICE_CACHE_WRITE_PER_MTOK)
        + per_m(output, PRICE_OUTPUT_PER_MTOK)
}

/// `result` 事件里的 `total_cost` 字段（四项用。`{amount, currency, basis}`）。
pub(crate) fn cost_json(input: u64, cache_read: u64, cache_create: u64, output: u64) -> Value {
    json!({
        "amount": usage_cost(input, cache_read, cache_create, output),
        "currency": PRICE_CURRENCY,
        "basis": PRICE_BASIS,
    })
}

// ── 端点侧缓存的冷/热（2026-10-01，用户要求）──────────────────────
//
// 由来：`compact_history` 的收益判据（`worthwhile_elisions`）算的是「省下的 vs
// **被作废的**」，而「被作废」只有在**端点侧那份缓存还热着**的时候才是真代价。
// 距上次请求已经很久（超过本 TTL）时，那份缓存**本来就过期了** —— 此时动历史
// **零额外代价**，正是 Claude Code `microCompact` 的「冷路径」：
// 缓存。直接改内容（反正要重算）；缓存热 。绝不动。
//
// 所以这条判据的作用是**单向放宽**：冷 ⇒ 不受水位与滞回约束，可以每轮清一次
// （「每轮微清理」）；热 。保持原有全部约束。任何情况下都不。*。*激进地压热缓存。
pub(crate) const CACHE_TTL_ENV: &str = "LUNAC_CACHE_TTL_SECS";
/// 默认 **1 小时**（2026-10-02 上调，原为 300s）。
///
/// **为什么必须上调**（release 实测，见 backlog M2-16）：判据的原意是「缓存已过期 ⇒ 动
/// 历史零代价」，但它依赖的 TTL 是**我们猜的**。原默认 300s 的后果是：用户只要停手
/// 5 分钟以上，下一轮就会被判成「冷」并做 `ElideCold` 微清理 —— 可是日志里那次 elide
/// 之后 `read` 仍有 **6528**（≈ system+tools 量级），说明端点那份前缀缓存**并没有全冷**，
/// 是**我们自己**把 history 段打掉的。当天 06:35 / 06:50 / 06:55 / 09:24 / 09:59 各来一次，
/// 命中率当场掉到 21%–63%。
///
/// 端点（DeepSeek 自动前缀缓存 / Anthropic ephemeral）的实际寿命是**小时级**，不是分钟级
/// —— 所以「保守取小」在这里是**反的**：取小不是少几次免费压缩，而是**反复白废热缓存**。
/// 现在取 1 小时（仍远小于端点寿命 ⇒ 只在用户真的离开很久后才走这条冷路径）。
/// 需要更激进的自测可以用 `LUNAC_CACHE_TTL_SECS` 覆盖。
pub(crate) const DEFAULT_CACHE_TTL_SECS: u64 = 3600;

// ── 工具分级瘦身（2026-10-01，用户要求）────────────────────────────
//
// 原先的判据是 `tool_result > ELIDE_TOOL_RESULT_CHARS` **一刀切**，于是
// `Agent` 子代理的报告也会被瘦掉 —— 那是**不可重现**的东西（子代理的工作过程
// 不进主对话，报告是唯一产物），瘦掉等于让模型彻底失忆。
//
// 判断依据照 Claude Code 的 `COMPACTABLE_TOOLS`：**只瘦「用同样的参数再跑一次
// 就能拿回来」的结果**。白名单之外的（`Agent`、`Skill`、`SessionSearch`、`Remember`
// 以及全部 `mcp__*`）一律保留。
pub(crate) const ELIDABLE_TOOLS: &[&str] = &[
    "Read", "Grep", "Glob", "Cmd", "PowerShell", "WebFetch", "WebSearch",
];

/// 该工具的结果是否**可重现**（⇒ 可安全瘦身）。
///
/// `None`（认不出工具名）**一律不瘦** —— 分不清就按「不可重现」处理，宁可多留体积。
/// 纯函数，便于单测钉住「`Agent` / `mcp__*` 绝不进白名单」这条纪律。
pub(crate) fn elidable_tool(name: Option<&str>) -> bool {
    name.map(|n| ELIDABLE_TOOLS.contains(&n)).unwrap_or(false)
}

// ── Todo 里程碑折叠（CMD-129B）──────────────────────────────────────
//
// Empirically observed Gen-5 bottleneck: by step 15-25 the context is filled with
// 60k-90k chars of intermediate `Read` / `Grep` output that is no longer needed once
// the Todo item those probes belonged to is finished. Folding them keeps `Edit` /
// `Write` / `ApplyPatch` receipts and the verification command outputs intact.

/// What one `TodoWrite` payload says about the plan (pure, testable).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TodoPlanState {
    /// Items in the order the model wrote them (`(content, status)`).
    pub(crate) items: Vec<(String, String)>,
}

impl TodoPlanState {
    /// Parse a `TodoWrite` `input` payload. `None` when it is not a todo list at all.
    pub(crate) fn parse(input: &Value) -> Option<Self> {
        let list = input.get("todos")?.as_array()?;
        Some(Self {
            items: list
                .iter()
                .map(|item| {
                    (
                        item.get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        item.get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("pending")
                            .to_string(),
                    )
                })
                .collect(),
        })
    }

    /// Items still to do (`pending` or `in_progress`).
    pub(crate) fn remaining(&self) -> usize {
        self.items
            .iter()
            .filter(|(_, status)| status != "completed")
            .count()
    }
}

/// The item that just moved `in_progress` -> `completed`, with remaining work behind it.
///
/// Returns the completed item's content. `None` when nothing completed, when the plan is
/// finished (folding the last span buys nothing — the turn is about to end), or when the
/// payload is unchanged. Deterministic: same two payloads always give the same answer.
pub(crate) fn completed_todo_transition(prev: &TodoPlanState, next: &TodoPlanState) -> Option<String> {
    if next.remaining() == 0 {
        return None;
    }
    for (content, status) in &next.items {
        if status != "completed" {
            continue;
        }
        let was_running = prev
            .items
            .iter()
            .any(|(c, s)| c == content && s == "in_progress");
        if was_running {
            return Some(content.clone());
        }
    }
    None
}

// ── U1-A：两级只读漂移硬闸 ────────────────────────────────────────
#[cfg(test)]
mod read_only_hard_gate_tests {
    use super::*;

    /// 两条阀值必须逐字钉住（U1-A 契约）。
    #[test]
    fn hard_gate_thresholds_are_the_contracted_numbers() {
        assert_eq!(READ_ONLY_NUDGE_ROUNDS, 15);
        assert_eq!(READ_ONLY_HARD_GATE_ROUNDS, 25);
    }

    /// `< 15` 轮：既不提醒，也不拦任何工具。
    #[test]
    fn below_nudge_threshold_never_nudges_or_blocks() {
        let mut rounds = 0usize;
        for _ in 0..(READ_ONLY_NUDGE_ROUNDS - 1) {
            rounds = read_only_rounds_progress(rounds, false);
        }
        assert_eq!(rounds, READ_ONLY_NUDGE_ROUNDS - 1);
        assert!(!read_only_nudge_due(rounds, false), "< 15 轮不得提醒");
        for tool in ["Read", "Grep", "Glob", "Edit", "Write", "ApplyPatch"] {
            assert!(!read_only_hard_gate_blocks(rounds, tool), "< 15 轮不得拦 {tool}");
        }
    }

    /// 正好第 15 轮：收敛提醒触发一次，但不拦任何工具；之后不重复。
    #[test]
    fn nudge_fires_once_at_15_and_blocks_nothing() {
        let mut rounds = 0usize;
        for _ in 0..READ_ONLY_NUDGE_ROUNDS {
            rounds = read_only_rounds_progress(rounds, false);
        }
        assert_eq!(rounds, READ_ONLY_NUDGE_ROUNDS);
        assert!(read_only_nudge_due(rounds, false), "第 15 轮必须提醒");
        assert!(!read_only_nudge_due(rounds, true), "提醒只发一次");
        for tool in ["Read", "Grep", "Glob", "Edit", "Write", "ApplyPatch"] {
            assert!(!read_only_hard_gate_blocks(rounds, tool), "第 15 轮不得拦 {tool}");
        }
        // 文案占位符必须被替换干净，且写明「事实 + 计划」。
        let text = READ_ONLY_NUDGE_HINT.replace("{rounds}", "15");
        assert!(text.contains("已连续 15 轮只读探索"), "{text}");
        assert!(text.contains("事实"), "{text}");
        assert!(text.contains("改动计划"), "{text}");
        assert!(!text.contains("{rounds}"), "占位符必须被替换干净");
    }

    /// `>= 25` 轮：`Read`/`Grep`/`Glob` 被拦，写类 / shell / 询问类一律放行。
    #[test]
    fn hard_gate_blocks_only_read_search_tools_at_25() {
        let mut rounds = 0usize;
        for _ in 0..READ_ONLY_HARD_GATE_ROUNDS {
            rounds = read_only_rounds_progress(rounds, false);
        }
        assert_eq!(rounds, READ_ONLY_HARD_GATE_ROUNDS);
        for tool in ["Read", "Grep", "Glob"] {
            assert!(read_only_hard_gate_blocks(rounds, tool), "第 25 轮必须拦 {tool}");
        }
        for tool in [
            "Edit",
            "Write",
            "ApplyPatch",
            "PowerShell",
            "Cmd",
            "TodoWrite",
            "AskUserQuestion",
        ] {
            assert!(read_only_hard_gate_blocks(rounds, tool) == false, "不得拦 {tool}");
            assert!(!is_hard_gate_blocked_tool(tool), "不得拦 {tool}");
        }
        assert!(READ_ONLY_HARD_GATE_ERROR.contains("[read-only-hard-gate]"));
        assert!(READ_ONLY_HARD_GATE_ERROR.contains("25 consecutive read-only rounds"));
    }

    /// 写成功 ⇒ 连续只读计数立即清零，硬闸随之解除。
    #[test]
    fn write_success_resets_the_read_only_counter_to_zero() {
        let mut rounds = 0usize;
        for _ in 0..30 {
            rounds = read_only_rounds_progress(rounds, false);
        }
        assert!(read_only_hard_gate_blocks(rounds, "Read"));
        assert_eq!(read_only_rounds_progress(rounds, true), 0);
        assert!(!read_only_hard_gate_blocks(0, "Read"), "写后必须解除硬闸");
        // 清零后重新从 0 数：第 15 轮才提醒、第 25 轮才拦。
        let mut rounds = 0usize;
        for _ in 0..(READ_ONLY_NUDGE_ROUNDS - 1) {
            rounds = read_only_rounds_progress(rounds, false);
        }
        assert!(!read_only_nudge_due(rounds, false));
        assert!(!read_only_hard_gate_blocks(rounds, "Grep"));
    }
}

