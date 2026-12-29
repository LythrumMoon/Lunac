// core-agent/src/compaction/layers.rs
//
// `Layer` 分层判定与消息体量统计。

use super::*;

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
