// turn_helpers（自 lib.rs 机械拆出，零行为变更）。
use super::*;

/// 预算 / 轮次硬收尾时补一句**用户可见的结论**。
///
/// 2026-11-02：日志里多次出现「成本预算用尽且收口提示无效，硬收尾」后对话直接停住 ——
/// 最后一轮如果只有工具调用、没有文本，`final_text` 是空串，`result.result` 也就是空，
/// 前端没有任何可显示的内容（用户看到的是「AI 无缘无故不说了」）。
/// 这里统一在硬收尾前把原因写进 `final_text`（不覆盖已有正文，只追加），
/// 同时由调用点 emit `system/<scope>_hard_stop` 让界面**当场**显示一条旁注。
pub fn append_hard_stop(final_text: &mut String, reason: &str) {
    if !final_text.trim().is_empty() {
        final_text.push_str("\n\n");
    }
    final_text.push_str(reason);
}

/// 一条消息里所有 `tool_use` 块的 id（不是助手消息 / 没有块 ⇒ 空）。
pub fn tool_use_ids(msg: &Value) -> Vec<String> {
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|b| b.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// 一条消息里所有 `tool_result` 块的 `tool_use_id`（不是用户消息 ⇒ 空）。
pub fn tool_result_ids(msg: &Value) -> Vec<String> {
    if msg.get("role").and_then(Value::as_str) != Some("user") {
        return Vec::new();
    }
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        .filter_map(|b| b.get("tool_use_id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// 本轮（`history[base..]`）里**已完成工具轮**的结束边界与数量。
///
/// 一个「干净」的轮 = 一条带 `tool_use` 的 assistant 消息 + 其后第一条带 `tool_result` 的
/// user 消息，且那条 user 覆盖了前者**全部** id（少一条就是半截轮 —— 结果没回来）。
/// 返回 `(boundary, rounds)`：`boundary` 是最后一个完整轮之后的位置（不含），可以直接
/// `truncate`；`rounds == 0` 时 `boundary == base`（与旧行为逐字节一致）。
///
/// 为什么跳过「中间那些不是 tool_result 的消息」：中途插入（`steer`）会在安全点往
/// history 里塞 user 文本块，它们夹在 assistant 与 tool_result 之间，不代表轮中断了。
pub fn completed_tool_rounds(history: &[Value], base: usize) -> (usize, usize) {
    let base = base.min(history.len());
    let mut boundary = base;
    let mut rounds = 0usize;
    let mut i = base;
    while i < history.len() {
        let wants = tool_use_ids(&history[i]);
        if wants.is_empty() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut got: Vec<String> = Vec::new();
        while j < history.len() {
            let ids = tool_result_ids(&history[j]);
            if !ids.is_empty() {
                got = ids;
                break;
            }
            j += 1;
        }
        let complete = j < history.len() && wants.iter().all(|id| got.contains(id));
        if !complete {
            // 第一个半截轮之后的都不可能是「已完成」的轮：停在这里。
            break;
        }
        boundary = j + 1;
        rounds += 1;
        i = boundary;
    }
    (boundary, rounds)
}

/// 出错时收尾：**只回滚没跑完的那一截**。
///
/// 原来无条件 `truncate(base)`：一次网络 / SSE 故障就把本轮**已经成功的工具轮**
/// 一起丢掉 —— 用户看到「改了 3 个文件，然后告诉我请求失败」，下一轮模型对这三个
/// 文件一无所知。现在先算最后一个完整工具轮的边界（见 `completed_tool_rounds`）：
///   · 至少成功过 1 轮 ⇒ 只截到那个边界，保留用户提问 + 所有完成过的轮，并在
///     `result` 里报 `preserved_rounds: N`；
///   · 一轮都没完成 ⇒ 照旧整个回滚到 `base`。
pub fn finish_error(
    history: &mut Vec<Value>,
    base: usize,
    msg: &str,
    started: Instant,
    turns: usize,
) {
    elog!("[agent] {msg}");
    let (boundary, preserved) = completed_tool_rounds(history, base);
    history.truncate(boundary);
    if preserved > 0 {
        log::warn(format!(
            "出错收尾保留 {preserved} 个已完成工具轮（history 截到 {boundary}，base={base}）"
        ));
    }
    // A6：同一份失败同时给出「人话」与原始细节，前端卡片默认只展示前者。
    let report = http::classify_error(msg);
    let mut payload = json!({
        "type": "result",
        "subtype": "error_during_execution",
        "is_error": true,
        "duration_ms": started.elapsed().as_millis() as u64,
        "num_turns": turns,
        "result": msg,
        "error_category": report.category.as_str(),
        "error_summary": report.summary,
        "error_suggestion": report.suggestion,
        "technical_details": report.technical,
        "session_id": session_id(),
        // 费用字段**故意不给**：这轮是失败收尾，本函数拿不到累计用量（`in/read/out` 。
        // `run_query` 的局部变量里）⇒ 。0 等于谎报「没花钱」。宿主按 `usage_delta`
        // 逐请求落账，仍然能算出真实花费。
    });
    if preserved > 0 {
        payload["preserved_rounds"] = json!(preserved);
    }
    emit(payload);
}
