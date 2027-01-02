// core-agent/src/context_budget.rs
//
// Split Batch 12：瞬时失败重试 + 上下文预算 / 记忆与成长注入（自 lib.rs 机械搬出，零行为变更）。
// lib.rs 以 use context_budget::*; 保持调用点不加前缀。

use super::*;

// ── 瞬时失败重试（2026-09）───────────────────────────────────────
//
// 只对「请求根本没被端点受理」的失败退避重试，所以永远不会产生重复内容。
// 覆盖范围刻意收窄到「重试有意义」的两类：
//   · 网络层：连接失败 / 连接重置 / 超时（reqwest 的 builder 错误除外）
//   · 429 限流、5xx 服务端故障（含 529「过载」）
// 下面这些**不**走这里，各有专门分支：
//   · 400 + thinking 相关 → 沿思考降级链换形态再试（已存在）
//   · 400 + 上下文超限   → 强制压缩后再试（已存在）
//   · 其余 4xx           → 重试也不会变（鉴权 / 参数错），直接报错
// Batch 2B：最多原地退避重试 3 次（2s → 5s → 10s），不再一次闪断就炸掉整轮。
pub(crate) const MAX_API_RETRIES: usize = 3;
pub(crate) const TRANSIENT_RETRY_DELAYS_MS: [u64; MAX_API_RETRIES] = [2_000, 5_000, 10_000];
/// 退避上限（也用来夹住端点给的 `Retry-After`，免得界面长时间无响应）。
pub(crate) const RETRY_MAX_MS: u64 = 10_000;

/// 断网 / 传输层瞬时失败判据：这些错误原地退避重试有意义。
/// 覆盖连接丢失 / 重置 / EOF / TLS / DNS / 超时以及 HTTP 429 / 5xx。
pub(crate) fn is_transient_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "network connection lost",
        "connection lost",
        "connection reset",
        "connection aborted",
        "connection refused",
        "connection closed",
        "unexpected eof",
        "eof while",
        "broken pipe",
        "timed out",
        "timeout",
        "tls",
        "ssl",
        "dns",
        "failed to lookup",
        "name or service not known",
        "error sending request",
        "http 429",
        "status 429",
        "too many requests",
    ];
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    // HTTP 429 / 5xx（含 500/502/503/504 等）数字状态码；只看独立数字 token。
    lower
        .split(|c: char| !c.is_ascii_digit())
        .filter(|token| !token.is_empty() && token.len() <= 3)
        .filter_map(|token| token.parse::<u16>().ok())
        .any(|code| code == 429 || (500..=599).contains(&code))
}

// ── 上下文预算 ───────────────────────────────────────────────────
//
// 端点的上下文窗口是硬限制，超了就是 400；而每轮失败都会把 history 整体回滚，
// 所以不管理体积的话对话会「越用越死」——压不进去就再也发不出去。
//
// 两级处理，都不额外调用模型（省 token、无副作用、可离线推理）：
//   ① 瘦身：把较旧轮次里的大块 tool_result 就地替换成占位串
//      （文件内容 / Grep 结果通常是体积大头，且对后续推理价值递减）
//   ② 摘要：瘦身之后仍压不进预算，才花一次调用把还必须丢的整段压成 Brief。
// 另对「上下文超限」这类 400 做一次强制压缩后重试，兜住估算误差。

pub(crate) static RUNTIME_MAX_CONTEXT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn infer_agent_model_context_window(model: &str) -> u64 {
    let m = model.trim().to_ascii_lowercase();
    if m.contains("deepseek-v4") || m.contains("deepseek-4") {
        return 1_000_000;
    }
    if m.contains("gemini-1.5")
        || m.contains("gemini-2")
        || m.contains("gemini-3")
        || m.contains("gemini-4")
    {
        return 1_048_576;
    }
    if m.contains("gpt-4.1") {
        return 1_047_576;
    }
    if m.contains("gpt-5") {
        return 400_000;
    }
    if m.contains("kimi-k2") || m.contains("moonshot-v1-256k") {
        return 256_000;
    }
    if m.contains("claude-") || m.contains("claude3") || m.contains("claude4") {
        return 200_000;
    }
    DEFAULT_MAX_CONTEXT_TOKENS
}

/// 第 4 级自校正：从上游 400 超限报错中解析真实截断上限（例如 `maximum context length is 65536`）。
#[allow(dead_code)]
pub(crate) fn learn_context_limit_from_error(err: &str) -> Option<u64> {
    let lower = err.to_ascii_lowercase();
    if !lower.contains("context") && !lower.contains("token") {
        return None;
    }
    for marker in [
        "maximum context length is ",
        "max context length is ",
        "context length is ",
        "limit is ",
    ] {
        if let Some(idx) = lower.find(marker) {
            let rest = &lower[idx + marker.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>() {
                if n >= MIN_CONTEXT_TOKENS {
                    RUNTIME_MAX_CONTEXT.store(n, Ordering::Relaxed);
                    return Some(n);
                }
            }
        }
    }
    None
}

pub(crate) fn max_context_tokens() -> u64 {
    let learned = RUNTIME_MAX_CONTEXT.load(Ordering::Relaxed);
    if learned >= MIN_CONTEXT_TOKENS {
        return learned;
    }
    if let Some(env_n) = std::env::var(MAX_CONTEXT_ENV)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|n| *n >= MIN_CONTEXT_TOKENS)
    {
        return env_n;
    }
    if let Ok(model) = std::env::var("LUNAC_AGENT_MODEL") {
        if !model.trim().is_empty() {
            return infer_agent_model_context_window(&model);
        }
    }
    DEFAULT_MAX_CONTEXT_TOKENS
}

/// 单次提问的成本预算（token）。`0` = 关掉这道闸门（只留轮次兜底）。
pub(crate) fn turn_budget_tokens() -> u64 {
    match std::env::var(TURN_BUDGET_ENV) {
        Ok(v) => v.trim().parse::<u64>().unwrap_or(DEFAULT_TURN_BUDGET_TOKENS),
        Err(_) => DEFAULT_TURN_BUDGET_TOKENS,
    }
}

/// 端点侧前缀缓存的 TTL（秒）。低于 30 秒的取值视为笔误，退回默认。
pub(crate) fn cache_ttl() -> u64 {
    std::env::var(CACHE_TTL_ENV)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|n| *n >= 30)
        .unwrap_or(DEFAULT_CACHE_TTL_SECS)
}

/// 把一句提示**拼进最后一条 `tool_result` 的文本内部**（不动消息条数、不动块数量）。
///
/// 这是 `TOOL_BUDGET_HINT` / `STUCK_HINT` / `TURN_BUDGET_HINT` 共用的落点 —— 形态由
/// 2026-09-20 的单变量实测钉死（见 `TOOL_BUDGET_HINT` 上方那张表）：新增一条消息或
/// 新增一个内容块，都会让端点侧的前缀缓存整段失配。
///
/// 返回是否真的拼上了；历史末尾不是工具消息时拼不上（调用方据此决定要不要把
/// 「已提示」置位 —— 拼不上就置位，会让模型永远得不到提示）。
pub(crate) fn append_hint_to_last_tool_result(history: &mut [Value], hint: &str) -> bool {
    let Some(arr) = history
        .last_mut()
        .and_then(|m| m.get_mut("content"))
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let Some(tr) = arr
        .iter_mut()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
    else {
        return false;
    };
    let Some(prev) = tr.get("content").and_then(Value::as_str) else {
        return false;
    };
    tr["content"] = json!(format!("{prev}\n\n{hint}"));
    true
}

/// 一轮的工具结果指纹（卡住检测用）：结果文本**去空格后的前 `STUCK_FP_CHARS` 个字符**。
///
/// 为什么取头部不取整段：搜索结果这类文本的头部格式固定（`Found N messages …`），
/// 整段比对会因为命中条数不同而永远不相等 ⇒ 抓不到「换了关键词但一无所获」这个形态。
/// 整段比对会因为命中条数不同而永远不相等 ⇒ 抓不到「换了关键词但一无所获」这个形态。
///
/// 多工具轮把各结果拼起来（`\u{1}` 分隔）—— 调用方只在**单工具轮**才把它入窗口。
pub(crate) fn result_fingerprint(texts: &[String]) -> String {
    texts
        .iter()
        .map(|t| {
            t.trim()
                .chars()
                .filter(|c| !c.is_whitespace())
                .take(STUCK_FP_CHARS)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\u{1}")
}

/// 卡住判据（纯函数，便于单测）：窗口里是否四项同工具、同指纹。
///
/// 窗口由调用方维护成「最近 `STUCK_ROUNDS` 轮，每轮都是单工具轮」；
/// 这里只回答最后那个问题 —— 它们是不是在**重复同一件事**。
pub(crate) fn is_stuck(window: &std::collections::VecDeque<(String, String)>) -> bool {
    if window.len() < STUCK_ROUNDS {
        return false;
    }
    let Some((first_name, first_fp)) = window.front() else {
        return false;
    };
    window
        .iter()
        .all(|(name, fp)| name == first_name && fp == first_fp)
}

/// 工具连续失败计数的推进（纯函数，便于单测）。
///
/// `round` = 本轮「单工具且失败」的工具名；任何其他情况（成功、并行、无工具）传 `None`
/// 。计数清零。返。`None` 表示清零，`Some((name, n))` 表示该工具已连续失败 `n` 轮。
pub(crate) fn next_fail_streak(current: Option<(String, usize)>, round: Option<&str>) -> Option<(String, usize)> {
    let name = round?;
    Some(match current {
        Some((last, count)) if last == name => (last, count + 1),
        _ => (name.to_string(), 1),
    })
}

/// 该消息是否是 tool_result 载体（这类消息不能作为历史开头）
pub(crate) fn is_tool_result_msg(msg: &Value) -> bool {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        })
        .unwrap_or(false)
}

/// 该消息里是否含 `TodoWrite` 的 tool_use（backlog §8.3 的任务快照要用）。
pub(crate) fn has_todo_write(msg: &Value) -> bool {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks.iter().any(|b| {
                b.get("type").and_then(Value::as_str) == Some("tool_use")
                    && b.get("name").and_then(Value::as_str) == Some("TodoWrite")
            })
        })
        .unwrap_or(false)
}

/// 把**最近一条** `TodoWrite` 的清单渲染成一段纯文本快照（backlog §8.3「任务快照」）。
///
/// 为什么取「最近一条」而不是累积：`TodoWrite` 的契约就是**每次发完整清单、覆盖上一份**
/// （见 tools.rs 的工具描述），所以最后一条即当前真相。
/// 返回 `None` = 历史里没有 `TodoWrite`，或清单为空 / 结构不对。
pub(crate) fn latest_todo_snapshot(history: &[Value]) -> Option<String> {
    for msg in history.iter().rev() {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks.iter().rev() {
            if block.get("type").and_then(Value::as_str) != Some("tool_use")
                || block.get("name").and_then(Value::as_str) != Some("TodoWrite")
            {
                continue;
            }
            let todos = block
                .get("input")
                .and_then(|i| i.get("todos"))
                .and_then(Value::as_array)?;
            if todos.is_empty() {
                return None;
            }
            let mut out = String::from(TASK_SNAPSHOT_HEADER);
            for (i, t) in todos.iter().enumerate() {
                let content = t.get("content").and_then(Value::as_str).unwrap_or("").trim();
                if content.is_empty() {
                    continue;
                }
                let status = t.get("status").and_then(Value::as_str).unwrap_or("pending");
                out.push_str(&format!("\n{}. [{}] {}", i + 1, status, content));
            }
            return Some(out);
        }
    }
    None
}

/// 任务清单里是否还有**未完成项**（`pending` / `in_progress`）。
///
/// 判据就是任务快照的渲染格式 `N. [status] content`（见 `latest_todo_snapshot`）——
/// 不去解析 `TodoWrite` 的原始 JSON，因为快照是压缩后**唯一幸存**的那份（两者同源）。
/// **没有清单 ⇒ false**（保守：没计划就不放宽预算闸门）。
///
/// 用途见 [`budget_extension_allowed`]：预算撞顶时，只有「计划未完成」才允许继续续命
/// （且此时不数次数，只要求上下文还能安全继续）。
pub(crate) fn todo_has_unfinished(history: &[Value]) -> bool {
    match latest_todo_snapshot(history) {
        Some(s) => s
            .lines()
            .any(|l| l.contains("[pending]") || l.contains("[in_progress]")),
        None => false,
    }
}


/// 本轮契约锚点。026-11-15，用户报障「多次纠正后仍回不到目标」）。
///
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
/// cache-miss；用户消息本来就是新的，多一个短文本块只影响本轮尾部。
/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) const GOAL_ANCHOR_HEADER: &str = "[this turn's contract]";
pub(crate) const GOAL_ANCHOR_CHARS: usize = 400;

/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) fn narrows_scope(text: &str) -> bool {
    pub(crate) const MARKERS: [&str; 12] = [
        "只做", "只处理", "只要", "只改", "不要了", "不要", "别再", "不用", "别", "而不是",
        "only", "don't",
    ];
    let lower = text.to_ascii_lowercase();
    MARKERS
        .iter()
        .any(|marker| text.contains(marker) || lower.contains(marker))
}

/// 生成锚点文本；空消息 / 纯空。`None`（不凭空加块）。
pub(crate) fn goal_anchor(prompt: &str) -> Option<String> {
    let text = prompt.trim();
    if text.is_empty() {
        return None;
    }
    let clipped: String = text.chars().take(GOAL_ANCHOR_CHARS).collect();
    let mut out = format!(
        "{GOAL_ANCHOR_HEADER}\nThe user's newest message (authoritative for this turn; \
it overrides earlier plans, todos and your own printed judgements):\n{clipped}"
    );
    if narrows_scope(text) {
        out.push_str(
            "\nThis message narrows or reverses the scope: do ONLY what it names. \
Stop and say so before touching anything outside it.",
        );
    }
    Some(out)
}


/// 判断 400 是否由「上下文超限」引起 —— 只有这类才值得压缩后重试
pub(crate) fn context_related_error(detail: &str) -> bool {
    let d = detail.to_ascii_lowercase();
    d.contains("context") || d.contains("too long") || d.contains("input length")
}


/// 主循环认的 stdin 输入类型（2026-10-11 起新增 compact）。
///
/// 抽成枚举只为可单测「哪些类型被识别」；判定与主循环那处 match **逐字一致** ——
/// 不带 compact 时行为与改造前逐字节相同，未知类型仍落 Unknown（照旧打「忽略输入类型」）。
pub(crate) enum StdinKind<'a> {
    User,
    SetHistory,
    ControlResponse,
    Compact,
    /// 暂停当前回合（§待办 3-28.1）：只在**轮首安全点**生效，不在工具批中途打断。
    Pause,
    /// 丢弃缓存的 HTTP client / DNS 结果（AI 窗口关闭或代理配置变化）。
    NetworkRefresh,
    Unknown(Option<&'a str>),
}

pub(crate) fn stdin_kind(msg: &Value) -> StdinKind<'_> {
    match msg.get("type").and_then(Value::as_str) {
        Some("user") => StdinKind::User,
        Some("set_history") => StdinKind::SetHistory,
        Some("control_response") => StdinKind::ControlResponse,
        Some("compact") => StdinKind::Compact,
        Some("pause") => StdinKind::Pause,
        Some("network_refresh") => StdinKind::NetworkRefresh,
        other => StdinKind::Unknown(other),
    }
}

/// 回合运行中收到的消息该怎么处理（§待办 3-28.1「中途三态控制」）。
///
/// 判定集中在 [`drain_steering`] 一处：只有显式带 `steer = "insert"` 的 `user`
/// 才会被注入，其余消息原样进 `backlog` 交给主循环 —— 这样其他调用方（agent_server /
/// 桌宠）在回合中误发的消息不会被吞掉，仍在回合结束后按原语义执行。
pub(crate) struct Steering {
    /// 要注入本回合的 user 消息（text, 原始 image 块）。
    pub(crate) inserts: Vec<(String, Vec<Value>)>,
    /// 收到 `{"type":"pause"}` ⇒ 在轮首停住并落检查点。
    pub(crate) paused: bool,
    /// 收到 `{"type":"compact","focus":...}` ⇒ 在轮首安全点立即执行一次手动压缩
    /// （`Some(focus)` 表示本轮首触发压缩；`focus` 本身可为 `None`）。
    pub(crate) compact_focus: Option<Option<String>>,
}

/// 轮首安全点：把 stdin 队列里**已到达**的消息分流。
///
/// 为什么只能在轮首做：此刻上一批 `tool_use` 的 `tool_result` 已经全部回灌，
/// history 是静止的 —— 注入一条 user 消息或原地压缩都不会拆坏配对；
/// 而工具批中途改 history 会直接触发端点的 `tool_use` / `tool_result` 校验失败。
pub(crate) fn drain_steering(rx: &mpsc::Receiver<Value>, backlog: &mut VecDeque<Value>) -> Steering {
    let mut inserts = Vec::new();
    let mut paused = false;
    let mut compact_focus: Option<Option<String>> = None;
    loop {
        match rx.try_recv() {
            Ok(msg) => match stdin_kind(&msg) {
                StdinKind::User
                    if msg.get("steer").and_then(Value::as_str) == Some("insert") =>
                {
                    let mut text = extract_user_text(&msg);
                    let images = extract_user_images(&msg);
                    if text.trim().is_empty() && images.is_empty() {
                        continue;
                    }
                    if text.trim().is_empty() {
                        text = "(the user attached image(s) with no text)".to_string();
                    }
                    inserts.push((text, images));
                }
                StdinKind::Pause => paused = true,
                StdinKind::Compact => {
                    let focus = msg
                        .get("focus")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    compact_focus = Some(focus);
                }
                // 非插入类消息一律留给主循环（顺序与到达顺序一致）。
                _ => backlog.push_back(msg),
            },
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
    Steering {
        inserts,
        paused,
        compact_focus,
    }
}

/// 把一批中途插入压进 history，并上报统计事件。返回实际插入的条数。
pub(crate) fn apply_steering(
    inserts: Vec<(String, Vec<Value>)>,
    history: &mut Vec<Value>,
    question_seq: u64,
    steer_count: &mut usize,
) -> usize {
    let n = inserts.len();
    for (text, images) in inserts {
        push_steering_message(history, &text, &images);
        *steer_count += 1;
        log::info(format!(
            "steer=q{question_seq} #{} chars={}",
            *steer_count,
            text.chars().count()
        ));
        // 只发一条统计事件：界面自己已经把用户那句话渲染出来了，不在这里重复正文。
        emit(json!({
            "type": "system",
            "subtype": "steer_inserted",
            "chars": text.chars().count() as u64,
        }));
    }
    n
}

/// 把一条中途插入的 user 消息压进 history。文本长度沿用单条提问的上限。
pub(crate) fn push_steering_message(history: &mut Vec<Value>, text: &str, raw_images: &[Value]) {
    let text = if text.chars().count() > MAX_USER_CHARS {
        text.chars().take(MAX_USER_CHARS).collect::<String>()
    } else {
        text.to_string()
    };
    let (image_blocks, skipped) = collect_image_blocks(raw_images);
    for n in &skipped {
        log::warn(format!(
            "中途插入的附件未发出: {}（{}）",
            n.get("path").and_then(Value::as_str).unwrap_or("?"),
            n.get("reason").and_then(Value::as_str).unwrap_or("?"),
        ));
    }
    let mut content: Vec<Value> = vec![json!({ "type": "text", "text": text })];
    content.extend(image_blocks);
    history.push(json!({ "role": "user", "content": content }));
    // Batch V4-1：插入的新用户消息开启新一轮；清掉此前已完成轮次的 thinking。
    strip_completed_turn_thinking(history);
}


/// 环境说明（接在 SYSTEM_PROMPT 之后）。
///
/// 为什么需要它：只说「你是 Lunac 的助手」不够 —— 模型在答「我自己的 skills 在哪」这类
/// 问题时只能从文件系统反推，一旦工作区（默认是用户主目录）里躺着**别的 agent 框架**的
/// 目录（`~/.hermes/skills` 之类），它就会把那个框架当成宿主，整个思考过程都锁死在
/// 「我在 hermes 里」上。这里明确给出：宿主是谁、工作目录的绝对路径、**Lunac 自己的
/// 技能目录在哪**，并显式禁止「用磁盘上的文件反推宿主」。
///
/// 稳定性要求（ai-spec §11 规则 18）：内容必须在一次会话内逐字节不变，否则前缀缓存失效
/// —— cwd 与技能目录在 agent 进程生命周期内都是常量，满足该条件。
/// AI 扩展目录（CMD-047A）：`LUNAC_AI_EXTENSIONS_DIR` 优先，回退老的 `LUNAC_SKILLS_DIR`。
///
/// 六桶布局里技能与自定义工具统一落在 `<根>\plugin-data\ai\extensions`；老宿主只注入
/// `LUNAC_SKILLS_DIR`，仍然按同一份口径读（值就是同一个目录）。
pub fn extensions_dir() -> Option<PathBuf> {
    for key in ["LUNAC_AI_EXTENSIONS_DIR", "LUNAC_SKILLS_DIR"] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
    }
    None
}

/// 开关：`0` / `false` / `off` / `no` 关闭（与 `LUNAC_SUMMARY_COMPACT` 同写法）。**默认开**。
pub(crate) const MEMORY_ENV: &str = "LUNAC_MEMORY";

pub(crate) fn memory_enabled() -> bool {
    match std::env::var(MEMORY_ENV) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

/// 注入模式（A/B 实验开关）：`LUNAC_MEMORY_MODE=full|index`。
///
/// · `full`（默认）：整份记忆正文注入（24k 字上限），行为与改造前逐字节一致。
/// · `index`：只注入「页名 + 每条首行摘要」的目录（`MEMORY_INDEX_CHARS` 硬上限），
///   并提示模型在依赖记忆前调用 `MemorySearch` 读命中条目。
///
/// 只影响**注入**，不影响写入 / 检索 / 复盘：两种模式读的是同一份 `MEMORY.md`，
/// 所以同一份数据可以直接对比上下文体积与答对率。非法值按 `full` 处理（不因笔误
/// 悄悄改变线上行为）。
pub(crate) const MEMORY_MODE_ENV: &str = "LUNAC_MEMORY_MODE";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryMode {
    Full,
    Index,
}

impl MemoryMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            MemoryMode::Full => "full",
            MemoryMode::Index => "index",
        }
    }
}

pub(crate) fn parse_memory_mode(raw: Option<&str>) -> MemoryMode {
    match raw.map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("index") => MemoryMode::Index,
        _ => MemoryMode::Full,
    }
}

pub(crate) fn memory_mode() -> MemoryMode {
    parse_memory_mode(std::env::var(MEMORY_MODE_ENV).ok().as_deref())
}

/// index 目录总长硬上限（远小于 `MEMORY_INJECT_CHARS`）：目录只负责「告诉模型有什么」，
/// 具体条目由 `MemorySearch` 取。
pub(crate) const MEMORY_INDEX_CHARS: usize = 2_000;
/// 目录里每条只保留首行前这么多字符。
pub(crate) const MEMORY_INDEX_ENTRY_CHARS: usize = 80;

/// 把完整记忆正文压成目录：`## 页名` + 每条 bullet 的首行摘要。
///
/// 输入形态见 `ModuleData/memory`（`MEMORY.md` + `memory/pages/<page>.md`，读取时拼成
/// `## page` 小节）。这里只做**展示压缩**：不改条目、不跨页合并、不猜语义；超过
/// `MEMORY_INDEX_CHARS` 就停止并标注还有多少条未展开。返回空串 = 没有可索引的 bullet
/// （调用方会退回整段注入，避免老格式记忆被目录模式吞掉）。
pub(crate) fn memory_index_text(body: &str) -> String {
    let total = body
        .lines()
        .filter(|line| {
            line.strip_prefix("- ")
                .is_some_and(|rest| !rest.trim().is_empty())
        })
        .count();
    if total == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut current_page = String::new();
    let mut emitted_page = String::new();
    let mut shown = 0usize;
    let mut truncated = false;
    for line in body.lines() {
        if let Some(page) = line.strip_prefix("## ") {
            current_page = page.trim().to_string();
            continue;
        }
        if line.starts_with("→ refs:") {
            continue;
        }
        let Some(entry) = line.strip_prefix("- ") else {
            continue;
        };
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if truncated {
            continue;
        }
        let mut piece = String::new();
        if current_page != emitted_page && !current_page.is_empty() {
            piece.push_str(&format!("## {current_page}\n"));
        }
        piece.push_str("- ");
        let mut chars = entry.chars();
        let preview: String = chars.by_ref().take(MEMORY_INDEX_ENTRY_CHARS).collect();
        piece.push_str(&preview);
        if chars.next().is_some() {
            piece.push('…');
        }
        piece.push('\n');
        if out.chars().count() + piece.chars().count() > MEMORY_INDEX_CHARS {
            truncated = true;
            continue;
        }
        out.push_str(&piece);
        emitted_page = current_page.clone();
        shown += 1;
    }
    if shown < total {
        out.push_str(&format!(
            "- … ({} more entries are not shown here; use `MemorySearch` with a keyword to read them)\n",
            total - shown
        ));
    }
    out
}

pub(crate) fn log_memory_mode_once(mode: MemoryMode) {
    static LOGGED: OnceLock<()> = OnceLock::new();
    if LOGGED.set(()).is_ok() {
        crate::log::info(format!("记忆注入模式：{}（{MEMORY_MODE_ENV}）", mode.as_str()));
    }
}

/// 注入侧长度上限。与服务端 `memory.rs::MAX_TOTAL_CHARS` 同值（2026-11-20 额度调高：
/// 9000 → 24000 字符；正文额度 16000、单条 4000）。服务端按「正文额度 + 总长硬顶」管「写」，
/// 这里按同一个**总长硬顶**管「发」⇒ 服务端允许落盘的文件能**整份**注入，不会在注入时
/// 被二次截断；用户手工把文件改大时，兜底截断仍然由这一层负责。
// 2026-11-20 用户要求额度调高：与服务端 `memory.rs` 的 `MAX_TOTAL_CHARS` 保持同值
// （9000 → 24000）。服务端允许落盘多少，这里就整份注入多少；按需检索仍走 `MemorySearch`。
pub(crate) const MEMORY_INJECT_CHARS: usize = 24_000;

/// 按注入上限截断（**唯一的注入封顶实现**，记忆与成长笔记共用）：超 `MEMORY_INJECT_CHARS`
/// 就截到头。抽成纯函数是为了可单测（§65：往 history 里塞东西的每条路径都要有硬上限）。
pub(crate) fn cap_inject(text: &str) -> String {
    if text.chars().count() > MEMORY_INJECT_CHARS {
        crate::log::truncate_chars(text, MEMORY_INJECT_CHARS)
    } else {
        text.to_string()
    }
}

/// 直接从本地 `LUNAC_MEMORY_DIR` 兜底读取长期记忆（`MEMORY.md` + `pages/*.md`）。
///
/// 当 stdio MCP 桥不可用 / 握手超时时，不再静默把长期记忆注空，保证重启或断桥下
/// 记忆注入依然可靠生效。
pub(crate) fn read_local_memory_dir(scope: tools::MemoryScope) -> Option<String> {
    let dir = std::env::var_os("LUNAC_MEMORY_DIR").map(std::path::PathBuf::from)?;
    if !dir.is_dir() {
        return None;
    }
    let main_file = match scope {
        tools::MemoryScope::Global => dir.join("MEMORY.md"),
        tools::MemoryScope::Pet => dir.join("pet-memory.md"),
    };
    let mut out = String::new();
    if let Ok(text) = std::fs::read_to_string(&main_file) {
        let trimmed = text.trim_start_matches('\u{feff}').trim();
        if !trimmed.is_empty() {
            out.push_str(trimmed);
        }
    }
    if matches!(scope, tools::MemoryScope::Global) {
        let pages_dir = dir.join("pages");
        if let Ok(entries) = std::fs::read_dir(&pages_dir) {
            let mut files: Vec<std::path::PathBuf> = entries
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            files.sort();
            for path in files {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let trimmed = text.trim_start_matches('\u{feff}').trim();
                if trimmed.is_empty() {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("notes");
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(&format!("## {stem}\n{trimmed}"));
            }
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 取当前长期记忆文本；优先走宿主 MCP 桥，桥不可用或失败时直接读本地 `LUNAC_MEMORY_DIR` 兜底。
pub(crate) fn fetch_memory(bridge: Option<&mut mcp::McpSet>, scope: tools::MemoryScope) -> Option<String> {
    if let Some(b) = bridge {
        match b.memory_read(scope.as_str()) {
            Ok(t) => {
                let t = t.trim();
                if !t.is_empty() && t != "(long-term memory is empty)" {
                    return Some(t.to_string());
                }
            }
            Err(e) => {
                elog!("[agent] MCP 长期记忆读取失败，回退本地直读: {e}");
            }
        }
    }
    read_local_memory_dir(scope)
}

/// 取某一作用域的「记忆注入段」（带前导空行，拼进注入块正文）。
///
/// `remember_tool_on` = `Remember` 真的在工具池里。**必须传**：段里写着「用 `Remember`
/// 工具追加」，工具不在还这么写，等于指挥模型去调一个不存在的工具（与往期会话索引遇
/// `SessionSearch` 被禁就不注入是同一条纪律）。
///
/// `scope` 决定读哪一份（全局 / 桌宠私有）：两份各一个文件、各一段，**互不掺入**。
///
/// 拿不到就返回**空串**，任何情况都不报错、不阻断启动。
pub(crate) fn memory_block(
    bridge: Option<&mut mcp::McpSet>,
    remember_tool_on: bool,
    scope: tools::MemoryScope,
) -> String {
    if !memory_enabled() {
        elog!("[agent] 长期记忆已关闭（{MEMORY_ENV}=0）");
        return String::new();
    }
    let mode = memory_mode();
    log_memory_mode_once(mode);
    // 记忆正文（可能为空）。*空记忆不再直接返回空。*：改造前那样写，全新安装时提示词
    // 里完全没有 Remember 引导，模型不知道可以主动写、而唯一能播种的复盘又没触发 ⇒ 冷启动
    // 死锁（2026-10-11 修，方案 D）。改为「正文可空、引导照发」。
    //
    // 超限时保留**较早**的部分（truncate_chars 留头部）：较早的条目是更 established 的约定，
    // 尾部的新条目丢掉时至少下次还能再写一次。正常路径到不了这里（服务端写入已按同值封顶），
    // 尾部的新条目丢掉时至少下次还能再写一次。正常路径到不了这里（服务端写入已按同值封顶），
    let raw = fetch_memory(bridge, scope).unwrap_or_default();
    // 老格式 / 没有 bullet 时目录会空：退回整段注入，**连说明文案也退回 full**，
    // 否则会出现「下面只是目录」但实际贴了整份正文的自相矛盾提示。
    let (text_mode, body) = match mode {
        MemoryMode::Full => (MemoryMode::Full, cap_inject(&raw)),
        MemoryMode::Index => {
            let index = memory_index_text(&raw);
            if index.is_empty() && !raw.trim().is_empty() {
                elog!("[agent] 记忆目录为空（无 bullet），本次退回整段注入");
                (MemoryMode::Full, cap_inject(&raw))
            } else {
                (MemoryMode::Index, index)
            }
        }
    };
    let block = memory_block_text_mode(text_mode, remember_tool_on, &body, scope);
    if block.is_empty() {
        return block;
    }
    // 全局那两条日志文案**逐字节不变**（e2e / 日志检索都按它认冷启动）；桌宠用同构文案。
    let label = match scope {
        tools::MemoryScope::Global => "长期记忆",
        tools::MemoryScope::Pet => "桌宠私有记忆",
    };
    if body.is_empty() {
        elog!("[agent] {label}为空，已注入 Remember 引导（冷启动）");
    } else {
        elog!("[agent] {label}已注入（{} 字）", body.chars().count());
    }
    block
}

/// 组装记忆注入段（纯函数：只依赖「写侧引导是否可用」「记忆正文」「作用域」，便于单测）。
///
/// 缓存纪律（2026-10-11 方案 D 明确）：表头与引导句是**固定前缀**，记忆正文永远拼在它们
/// 之后（顺序固定为 表头 + 引导 + 空行 + 正文）。于是「空记忆 → 有记忆」时，块首到引导末尾
/// 逐字节不变 —— 端点按最长公共前缀命中，只有正文那一段 miss，而不是从块首整段作废。
/// 反面做法（正文插到引导之前 / 引导里回显正文）会让**每写一次记忆就打掉一次缓存**。
///
/// 表头按 `scope` 区分（全局 / 桌宠各一段）：全局措辞**逐字节不变**（缓存不变量）。
///
/// 空记忆 + 写侧不可用 ⇒ 空串：没有正文可注、也没有可写的工具，拿一句「记忆是空的」去占
#[cfg(test)]
pub(crate) fn memory_block_text(remember_tool_on: bool, body: &str, scope: tools::MemoryScope) -> String {
    memory_block_text_mode(MemoryMode::Full, remember_tool_on, body, scope)
}
