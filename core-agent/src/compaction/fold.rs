// core-agent/src/compaction/fold.rs
//
// 可重取块的指针定位、todo 段折叠与陈旧 tool_result 折叠。

use super::*;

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
pub(super) const TODO_FOLDABLE_TOOLS: &[&str] = &["Read", "Grep", "Glob", "ListDir"];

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
pub(super) fn tool_names_index(history: &[Value]) -> std::collections::HashMap<String, String> {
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
pub(super) fn cap_chars(s: &str, max: usize) -> String {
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
pub(super) fn tool_result_body_text(block: &Value) -> Option<String> {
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
pub(super) fn folded_tool_result_pointer_with_ref(chars: usize, body: &str, read_ref: Option<&str>) -> String {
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
pub(super) fn read_body_line_span(body: &str) -> Option<(usize, usize)> {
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
pub(super) fn fold_tool_refs(history: &[Value]) -> std::collections::HashMap<String, (String, Option<String>)> {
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
