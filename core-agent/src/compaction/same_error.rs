// core-agent/src/compaction/same_error.rs
//
// 同错循环（same-error loop）指纹、进度与提示语。

use super::*;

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
