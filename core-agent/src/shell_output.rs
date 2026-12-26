//! 命令输出的 Head + Tail 保留：前 30% + 后 70%（编译器/测试报错几乎都在末尾）。

use crate::tools_repomap::{INLINE_HEAD_CHARS, INLINE_TAIL_CHARS};

pub(crate) const SHELL_HEAD_PCT: usize = 30;
pub(crate) const SHELL_TAIL_PCT: usize = 70;

/// Cmd / PowerShell 超预算时的内联预览：前 30% + 后 70%，并标出省略行数。
pub(crate) fn shell_preview(body: &str, total: usize, lines: usize, note: &str) -> String {
    let keep = INLINE_HEAD_CHARS + INLINE_TAIL_CHARS;
    let total = body.chars().count().max(total);
    if total <= keep {
        return body.to_string();
    }
    let head_budget = keep * SHELL_HEAD_PCT / (SHELL_HEAD_PCT + SHELL_TAIL_PCT);
    let tail_budget = keep.saturating_sub(head_budget);
    let head: String = body.chars().take(head_budget).collect();
    let head_chars = head.chars().count();
    let tail: String = body
        .chars()
        .skip(total.saturating_sub(tail_budget))
        .collect();
    let omitted_chars = total.saturating_sub(head_chars + tail.chars().count());
    let omitted_lines = if omitted_chars == 0 {
        0
    } else {
        let omitted: String = body
            .chars()
            .skip(head_chars)
            .take(omitted_chars)
            .collect();
        omitted.lines().count().max(1)
    };
    format!(
        "{head}\n\n… [{omitted_lines} lines omitted / 省略 {omitted_lines} 行 ({omitted_chars} chars) — \
         {total} chars / {lines} lines in total]\n\n{tail}\n\n{note}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_preview_keeps_thirty_thirty_seventy_tail_and_line_count() {
        let body: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        let total = body.chars().count();
        let out = shell_preview(&body, total, 1000, "[note]");
        let keep = INLINE_HEAD_CHARS + INLINE_TAIL_CHARS;
        let head_budget = keep * 30 / 100;
        let head: String = body.chars().take(head_budget).collect();
        let tail: String = body.chars().skip(total - (keep - head_budget)).collect();
        assert!(out.starts_with(&head), "前 30% 必须保留");
        assert!(out.contains(&tail), "后 70% 必须保留");
        assert!(out.contains("lines omitted"), "必须标明省略行数");
        assert!(out.contains("省略 "), "提示同时含中文省略行数");
        assert!(out.ends_with("[note]"));
    }
}
