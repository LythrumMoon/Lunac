//! Turn phase state machine + explain-first gate (moved verbatim out of `lib.rs`).
//!
//! Split Batch 18: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod turn_phase; use turn_phase::*;` in `lib.rs`.

use super::*;

// ── 「先解释后执行」闸（2026-11-05，§待办 1-16 第 1 条）──────────────
//
// 判据只做一次（纯函数、可单测）：用户消息里出现明确的**顺序词**时，本回合视为
// 「只读计划轮」—— 写类 / 命令类 / 派子代理 / MCP 一律在**审批卡之前**拒掉，
// 模型只能输出说明与一个「是否继续」的问句。下一轮用户确认后自然解除（闸是逐轮的
// 局部变量，不写全局状态、不新增 stream-json 事件）。
//
// 为什么不用 `needs_approval_with` 直接当判据：它把 `WebSearch` / `WebFetch` /
// `AskUserQuestion` 也算「需审批」，但那三件是**读 / 交互**，不属于「动手」。

/// 用户消息里的顺序词。命中任意一条 ⇒ 本轮先解释。
pub(crate) const EXPLAIN_FIRST_MARKERS: &[&str] = &[
    "先解释",
    "先说清楚",
    "先说明",
    "先讲清楚",
    "先回答",
    "先告诉我",
    "先告知",
    "先讲",
    "才能继续",
    "再继续改",
    "先别改",
    "先不要改",
    "先别动",
    "先不要动",
    "先不动手",
    "explain first",
    "before you continue",
    "before continuing",
    "ask before",
];

pub(crate) const EXPLAIN_FIRST_NEGATIONS: &[&str] = &[
    "不用先解释",
    "不需要先解释",
    "无需先解释",
    "不用解释",
    "不用先说明",
    "直接改",
];

/// 空会话里的**裸重试词**（大小写不敏感，trim 掉末尾标点后**整句完全等于**其一才算）。
///
/// 为什么单列这一条：新建对话时用户一句「继续」/「再试一次」，模型拿不到任何上文，
/// 于是自己去扫目录、猜上一轮在干什么 —— 一次提问烧掉十几轮工具调用，还把猜出来的
/// 话题写进记忆。这里在**入口**就挡住：没有上文就说清要做什么。
///
/// 只认**整句完全匹配**：`继续改 src/lib.rs 的 X` 这类带主语的是正常指令，绝不能被拦。
pub(crate) const BARE_RETRY_PHRASES: [&str; 8] = [
    "再试一次",
    "重试一下",
    "重试",
    "继续",
    "再来一次",
    "try again",
    "retry",
    "continue",
];

/// 末尾标点（中英文都算）——「继续。」「retry!」与裸词同义。
pub(crate) const BARE_RETRY_TRAILING_PUNCTUATION: [char; 9] = [
    '。', '.', '！', '!', '？', '?', '，', ',', '…',
];

/// 空会话裸重试 / 无主语指令的前置短路判据（纯函数，便于单测）。
///
/// `has_history` = 本轮之前已经有过 user / assistant 消息（注入的固定前缀块不算）。
/// 返回 `true` 时**不发请求、不调工具**，直接回一句提示 —— 因为没有上文时任何「继续」
/// 都只能靠猜，猜错比不答更贵。
pub(crate) fn is_bare_retry_without_context(has_history: bool, prompt: &str) -> bool {
    if has_history {
        return false;
    }
    let trimmed = prompt
        .trim()
        .trim_end_matches(&BARE_RETRY_TRAILING_PUNCTUATION[..])
        .trim();
    if trimmed.is_empty() {
        return false;
    }
    // `to_lowercase()` 对 ASCII 与中文都正确（英文只需大小写折叠）。
    let lower = trimmed.to_lowercase();
    BARE_RETRY_PHRASES.iter().any(|p| lower == *p)
}

/// 本轮之前**真正**的对话历史条数（`context_block_message` 注入的固定前缀块不算）。
///
/// 判据与 `leading_fixed_blocks` 同源：固定前缀块是一个 `role=user` 的注入消息，
/// 只看「history 里有没有 user 消息」会把「首轮 + 已注入记忆」误判成「已经有上文」。
pub(crate) fn has_conversation_history(history: &[Value]) -> bool {
    history
        .iter()
        .skip(leading_fixed_blocks(history))
        .any(|m| matches!(m.get("role").and_then(Value::as_str), Some("user" | "assistant")))
}

/// 空会话裸重试的收口文案（界面直接显示，纯文字不带 emoji —— `forbidden.md` §禁用 12）。
pub(crate) const BARE_RETRY_NOTICE: &str = "当前会话还没有上一轮对话，请说明你想执行的具体任务。";

/// 空会话裸重试的短路收口：一条 `result`、零工具调用、`num_turns=1`，不写记忆。
///
/// 必须与 `run_query` 的正常收口**同样**把 Turn / 检查点 / 遥测收干净，否则前端会
/// 停在「进行中」（与 CMD-071 同一个坑的另一面）。
pub(crate) fn finish_bare_retry(
    history: &mut Vec<Value>,
    base: usize,
    started: Instant,
    harness: &mut harness::SessionHarness,
    turn_guard: &mut Option<journal::TurnGuard>,
    tctx: &tools::Ctx,
) {
    // 本轮压入的那条 user 消息也撤掉：提示已经把话说清楚了，不必留一条「继续」在历史里。
    history.truncate(base);
    log::info("空会话裸重试：不发请求、不调工具，直接提示用户说明具体任务");
    write_turn_checkpoint(harness, &tctx.cwd, "completed", 0);
    harness.end_turn("success");
    // 与正常收口同源：不显式 complete 的话 `TurnGuard::drop` 会把这条 run 记成
    // `suspended`（= 等宿主提示「可以续跑」），而这里根本没发生过一次模型往返。
    if let Some(guard) = turn_guard.as_mut() {
        guard.checkpoint(history);
        guard.complete(false);
    }
    emit(json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "duration_ms": started.elapsed().as_millis() as u64,
        "num_turns": 1,
        "result": BARE_RETRY_NOTICE,
        "session_id": session_id(),
        "total_cost": cost_json(0, 0, 0, 0),
        "usage": {
            "input_tokens": 0,
            "output_tokens": 0,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 0,
            "subagent": {
                "input_tokens": 0,
                "output_tokens": 0,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
                "requests": 0,
            },
            "review": {
                "input_tokens": 0,
                "output_tokens": 0,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
                "requests": 0,
            },
            "requests": [],
        },
    }));
}

/// 默认关闭（高误报教官式打断）；`LUNAC_EXPLAIN_FIRST=1/on/true` 显式开启。
pub(crate) fn explain_first_enabled() -> bool {
    std::env::var("LUNAC_EXPLAIN_FIRST")
        .map(|v| crate::log::is_truthy(&v))
        .unwrap_or(false)
}

/// 去掉反引号 / 引号 / 书名号内的代码引用文本，避免用户指令里提到某个注释名
/// 或代码片段时命中顺序词而被误锁进只读计划轮。
fn strip_quoted_references(prompt: &str) -> String {
    let chars: Vec<char> = prompt.chars().collect();
    let mut out = String::with_capacity(prompt.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        let close = match ch {
            '`' => Some('`'),
            '"' => Some('"'),
            '\'' => Some('\''),
            '“' => Some('”'),
            '‘' => Some('’'),
            '「' => Some('」'),
            '『' => Some('』'),
            '《' => Some('》'),
            '〈' => Some('〉'),
            _ => None,
        };
        let Some(close_ch) = close else {
            out.push(ch);
            i += 1;
            continue;
        };
        let mut j = i + 1;
        let mut found = None;
        while j < chars.len() {
            if chars[j] == close_ch {
                found = Some(j);
                break;
            }
            j += 1;
        }
        match found {
            Some(end) => {
                out.push(' ');
                i = end + 1;
            }
            None => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// 本条用户消息是否要求「先解释、再决定是否继续」。
pub(crate) fn explain_first_requested(prompt: &str) -> bool {
    let stripped = strip_quoted_references(prompt);
    let lower = stripped.to_lowercase();
    if EXPLAIN_FIRST_NEGATIONS.iter().any(|m| lower.contains(m)) {
        return false;
    }
    EXPLAIN_FIRST_MARKERS.iter().any(|m| lower.contains(m))
}

/// 只读计划轮里是否应当拒绝这个工具。
///
/// 放行：`Read` / `Glob` / `Grep` 等只读工具，`TodoWrite` / `SendUserFile` /
/// `PushNotification` 等无本机副作用的工具，以及 `WebSearch` / `WebFetch` /
/// `WebBrowser` / `AskUserQuestion` / `EnterPlanMode`。
/// 拒绝：写文件、命令、`Agent`（能间接写）、fork 技能、写记忆、worktree、图片生成，
/// 以及无法判断读写的 MCP 工具（按外部副作用保守处理）。
pub(crate) fn explain_first_blocks(name: &str, input: &Value, skills: &[skills::Skill]) -> bool {
    if matches!(
        name,
        "WebSearch" | "WebFetch" | "WebBrowser" | "AskUserQuestion" | "EnterPlanMode"
    ) {
        return false;
    }
    if name == "CronDelete" {
        return true;
    }
    if name.starts_with("mcp__") {
        return true;
    }
    needs_approval_with(name, input, skills)
}

/// 被「先解释」闸拒绝时的文案。必须明确告诉模型**下一步该做什么**，
/// 否则它会换一个写类工具再试一遍。
pub(crate) fn explain_first_denial(
    explain_first: bool,
    name: &str,
    input: &Value,
    skills: &[skills::Skill],
) -> Option<String> {
    if !explain_first || !explain_first_blocks(name, input, skills) {
        return None;
    }
    Some(format!(
        "Denied for this turn: the user asked you to explain first. Do not call {name} (or any \
         other write / command / agent / MCP tool) now. Explain what you found and what you \
         intend to change, then ask the user whether to continue. Wait for their confirmation \
         before acting."
    ))
}

/// 两串「history **逐条**指纹」的公共前缀长度 —— A16 判据的核心（2026-09-21）。
///
/// 读法（与 `请求前缀` 行的 `公共前缀=N/M条` 同一语义）：
///   · `N == prev.len()` ⇒ **纯追加**：本侧没有就地改写历史，`read` 若掉了是端点侧的事；
///   · `N <  prev.len()` ⇒ **本侧在第 N 条改写了历史**，其后整段前缀缓存必然失效，
///     顺着 `上下文压缩` 行找是哪一档压的。
///
/// 之所以单独成函数：它的 `prev` 必须**跨提问**存活（由 `main()` 持有、`&mut` 传进来）。
/// 早先它是 `run_query` 的局部变量 ⇒ 每一问的首请求都拿不到上一问末请求的指纹，
/// 日志只会打 `0/0条`，「两次提问之间本侧有没有改写 history」就**永远无法判定**
/// —— 这正是 A16 一开始卡住的地方。
pub(crate) fn common_prefix_len(prev: &[u64], cur: &[u64]) -> usize {
    prev.iter().zip(cur.iter()).take_while(|(a, b)| a == b).count()
}

/// 前缀稳定性的告警线（2026-10-27，§待办 3-16 P1-4）：相邻请求的 history 公共前缀
/// 掉到这个百分比以下就 `warn`。
///
/// 为什么是 90：纯追加时公共前缀**恒等于**上轮条数（100%）；唯一的正当下跌是压缩
/// （`compacted_this_round` / `compacted_for_retry`，那两档只记 info）。夹在中间的
/// 「只改了一条」也该报 —— 它同样会让其后整段缓存作废。
pub(crate) const PREFIX_STABILITY_MIN_PERCENT: usize = 90;
/// 少于这么多条不判：一问刚开始时 history 只有两三条，任何一次重排都会显得「塌了」。
pub(crate) const PREFIX_STABILITY_MIN_ITEMS: usize = 8;

/// 公共前缀是否已跌破告警线；`Some(百分比)` = 该告警（或压缩时记 info），`None` = 正常。
///
/// 抽成纯函数是为了可单测：阈值与「条数太少不判」这两条口径不依赖运行时状态。
pub(crate) fn prefix_stability_break(cur_common: usize, prev_len: usize) -> Option<usize> {
    if prev_len < PREFIX_STABILITY_MIN_ITEMS {
        return None;
    }
    // 先算百分比再比较：整数除法会向下取整，边界（正好 90%）判为稳定，符合「90% 以下才告警」。
    let pct = cur_common.saturating_mul(100) / prev_len;
    (pct < PREFIX_STABILITY_MIN_PERCENT).then_some(pct)
}

/// 归并一次请求的**输入侧**用量 `(input, cache_read, cache_creation)`。
///
/// 为什么需要它（2026-10-07 实测）：Anthropic 原生把三类输入放在 `message_start` 的
/// `message.usage` 里；但**中转端点可能在那里全填 0**，真值只在 `message_delta` 的
/// `usage` 上（实测 `api.moonobscura.com`：`message_start` 三类全 0，`message_delta`
/// 才给出 `input_tokens`）。只认 `message_start` 的话，输入 / 命中 / 写入三列**永远是 0**，
/// 命中率与金额一起失真（面板上就是用户看到的「没有数值」）。
///
/// 判据是「**有没有量**」而不是端点身份：`start` 有任何非零 ⇒ 用它（原生路径逐字节不变）；
/// 三类全 0 ⇒ 回落到 `delta`。因此对同一条 delta 重复归并是**幂等**的（第二次 `merged`
/// 等于现值，调用方据此跳过），不会把一次请求的输入计两遍。
pub(crate) fn merge_input_usage(start: (u64, u64, u64), delta: (u64, u64, u64)) -> (u64, u64, u64) {
    if start.0 + start.1 + start.2 > 0 {
        start
    } else {
        delta
    }
}

/// 落一份检查点（回合末尾与每批工具结果后共用）。
///
/// 写失败只 warn —— 续跑是增强能力，不能反过来中断对话。
pub(crate) fn save_checkpoint(
    enabled: bool,
    question_seq: u64,
    task_budget_used: u64,
    approval: &checkpoint::ApprovalContext,
    history: &[Value],
) {
    if !enabled {
        return;
    }
    if let Err(e) = checkpoint::save(session_id(), question_seq, task_budget_used, approval, history) {
        log::warn(format!("检查点写入失败：{e}"));
    }
}

/// 一轮对话的**内部相位**（2026-11-05，§待办 1-17 第 1 条）。
///
/// 只在 core-agent 内部与落盘日志里使用，**不进 stream-json**（协议不变，v2 也无需改）。
///
/// 完整链路：`Idle → Planning(只读) → AwaitingUser → Done/Interrupted`，或
/// `Idle → Executing → Done/Interrupted`。
///   · `Planning`：用户要求「先解释」的只读计划轮；写类工具一律拒绝并转 `AwaitingUser`。
///   · `AwaitingUser`：已拦下写操作、等用户确认；本轮剩余写操作继续拒（不能换个工具再试）。
///   · `Executing`：正常执行轮，写类工具按审批档位走。
///   · `Interrupted`：用户暂停 / 拒绝并中断；`Done`：正常收口（含预算 / 轮次硬收口）。
///
/// 为什么没有 `reviewing`：后台复盘（`run_review_fork`）是**轮次之外的异步 fork**，
/// 不改变本轮相位，故不塞进这张表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnPhase {
    Idle,
    Planning,
    AwaitingUser,
    Executing,
    Done,
    Interrupted,
}

impl TurnPhase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Planning => "Planning",
            Self::AwaitingUser => "AwaitingUser",
            Self::Executing => "Executing",
            Self::Done => "Done",
            Self::Interrupted => "Interrupted",
        }
    }

    /// 只有 `Executing` 允许写；其余相位都只读（`AwaitingUser` 尤其如此 ——
    /// 用户还没答应继续，模型不能换个工具再试）。
    pub(crate) fn allows_writes(self) -> bool {
        self == Self::Executing
    }

    /// `Done` / `Interrupted` 是终态：到了这里这一轮不可能再产出任何东西。
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Interrupted)
    }

    /// 合法迁移表（§待办 1-17 第 1 条）。`Done` / `Interrupted` 是终态。
    ///
    /// **不把 `Planning → Executing` 写进去**：一旦本轮被判为「先解释」，同一轮内
    /// 用户还没回答，不能靠模型自己「解释完了」就切到可写；确认一定来自下一条用户消息
    /// （新的一轮从 `Idle` 重新开始）。
    pub(crate) fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Idle, Self::Planning | Self::Executing)
                | (
                    Self::Planning,
                    Self::AwaitingUser | Self::Done | Self::Interrupted
                )
                | (Self::AwaitingUser, Self::Done | Self::Interrupted)
                | (Self::Executing, Self::Done | Self::Interrupted)
        )
    }
}

/// 相位迁移只在**变化时**记一行，避免每轮刷日志。
/// 非法迁移照旧执行（不能让状态机把对话卡死），但必须留 warn 供事后对账。
pub(crate) fn set_turn_phase(cur: &mut TurnPhase, next: TurnPhase, question_seq: u64) {
    if *cur == next {
        return;
    }
    if cur.can_transition_to(next) {
        log::info(format!(
            "回合状态 q{question_seq}: {} → {}",
            cur.as_str(),
            next.as_str()
        ));
    } else {
        log::warn(format!(
            "回合状态 q{question_seq}: 非法迁移 {} → {}（已强制执行）",
            cur.as_str(),
            next.as_str()
        ));
    }
    *cur = next;
    // 相位事实同步给 UI（见 `emit_turn_phase`）：`result` 可能丢，这条路不依赖它。
    emit_turn_phase(next, question_seq);
}

/// 回合相位事件（用户 2026-12-05：「任务已结束仍显示进行中」必须根本修复）。
///
/// 为什么需要它：UI 的 `busy` 只靠 `result` 解除，而 `result` 走 stdout，一旦那次写入
/// 丢掉（管道瞬时满 / 句柄被换 / 宿主重启），这一轮就永远停在「进行中」，用户只能再发
/// 一句去撞它 —— 这正是「重复发送 3 次」的成因。日志里「回合状态 q1: Executing → Done」
/// 一直是对的，只是那个事实从来没到过 UI。
///
/// 现在相位每次变化都额外发一条 `turn_phase`，`Done` / `Interrupted` 自带终态语义，
/// UI 拿到就能收口。它比 `result` 早一步（`set_turn_phase(Done)` 在 emit(result) 之前），
/// 所以**不依赖** `result` 那条路是否成功。
pub(crate) fn emit_turn_phase(phase: TurnPhase, question_seq: u64) {
    let _ = question_seq;
    emit(json!({
        "type": "system",
        "subtype": "turn_phase",
        "phase": phase.as_str(),
        "terminal": phase.is_terminal(),
    }));
}

