//! Information-gain guard: replaces the rigid 25-round read-only gate.
//! Tracks marginal evidence (Read line ranges, Grep/Glob signatures) and trips a
//! precision guard after consecutive zero-novelty rounds, with a 40-round ceiling.
use std::collections::{HashMap, HashSet};
use serde_json::Value;
use crate::tools::{MAX_READ_LINES, READ_DEFAULT_LINES};
use crate::is_hard_gate_blocked_tool;

pub(crate) const ZERO_NOVELTY_HARD_GATE_ROUNDS: usize = 5;
pub(crate) const MAX_CONSECUTIVE_READ_ROUNDS: usize = 40;
pub(crate) const NEW_FILE_GRACE_READS: usize = 2;

/// Lightweight Chinese/English classifier for clearly read-only user requests.
pub(crate) fn is_read_only_user_intent(prompt: &str) -> bool {
    let p = prompt.trim().to_lowercase();
    if p.is_empty() { return false; }
    const EXPLICIT: &[&str] = &[
        "read-only", "readonly", "只读", "不要修改", "不要改", "不用改", "无需修改",
        "不改代码", "no code changes", "without changing", "without modifying",
    ];
    if EXPLICIT.iter().any(|m| p.contains(m)) { return true; }
    const MUTATION: &[&str] = &[
        "实现", "修复", "修改", "改一下", "改成", "添加", "新增", "删除", "移除",
        "重构", "写入", "创建", "替换", "更新", "fix", "implement", "add ", "create",
        "delete", "remove", "refactor", "update ", "change ", "edit ", "write ", "patch",
        "rename", "build ",
    ];
    if MUTATION.iter().any(|m| p.contains(m)) { return false; }
    const READ_ONLY: &[&str] = &[
        "解释", "说明", "分析", "审查", "评审", "诊断", "排查", "为什么", "是什么",
        "什么意思", "架构", "梳理", "总结", "概览", "评估", "对比", "区别", "报错原因",
        "日志", "explain", "analyze", "analysis", "review", "architecture", "diagnos",
        "why does", "why is", "why did", "how does", "how do", "what is", "what does",
        "overview", "walk through", "summarize", "assess", "compare", "root cause",
    ];
    READ_ONLY.iter().any(|m| p.contains(m))
}

fn normalize_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") { s = rest.to_string(); }
    while s.contains("//") { s = s.replace("//", "/"); }
    s
}

fn read_range(input: &Value) -> (usize, usize) {
    let offset = input.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
    let limit = input.get("limit").and_then(Value::as_u64)
        .unwrap_or(READ_DEFAULT_LINES as u64).min(MAX_READ_LINES as u64) as usize;
    (offset, offset.saturating_add(limit))
}

fn search_signature(name: &str, input: &Value) -> Option<String> {
    let pattern = input.get("pattern").and_then(Value::as_str)?;
    if pattern.is_empty() { return None; }
    let path = input.get("path").and_then(Value::as_str).unwrap_or("");
    Some(format!("{name}\u{1}{pattern}\u{1}{}", normalize_path(path)))
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GuardDecision {
    pub(crate) block: Vec<bool>,
    pub(crate) notice: Option<String>,
}

impl GuardDecision {
    pub(crate) fn blocked_count(&self) -> usize { self.block.iter().filter(|b| **b).count() }
}

#[derive(Debug, Default)]
pub(crate) struct EvidenceLedger {
    ranges: HashMap<String, Vec<(usize, usize)>>,
    searches: HashSet<String>,
    zero_novelty_streak: usize,
    read_rounds: usize,
    grace_reads_used: usize,
}

/// Stateful name used at the call site.
pub(crate) type InfoGainGuard = EvidenceLedger;

impl EvidenceLedger {
    pub(crate) fn new() -> Self { Self::default() }
    pub(crate) fn reset(&mut self) { *self = Self::default(); }
    pub(crate) fn zero_novelty_streak(&self) -> usize { self.zero_novelty_streak }
    pub(crate) fn read_rounds(&self) -> usize { self.read_rounds }
    #[cfg(test)]
    pub(crate) fn grace_reads_used(&self) -> usize { self.grace_reads_used }
    pub(crate) fn guard_active(&self) -> bool {
        self.zero_novelty_streak >= ZERO_NOVELTY_HARD_GATE_ROUNDS
            || self.read_rounds >= MAX_CONSECUTIVE_READ_ROUNDS
    }

    fn uncovered_lines(&self, path: &str, start: usize, end: usize) -> usize {
        if end <= start { return 0; }
        let mut novel = end - start;
        if let Some(list) = self.ranges.get(path) {
            for &(s, e) in list {
                let (lo, hi) = (start.max(s), end.min(e));
                if lo < hi { novel = novel.saturating_sub(hi - lo); }
            }
        }
        novel
    }

    fn add_range(&mut self, path: &str, start: usize, end: usize) -> usize {
        if end <= start { return 0; }
        let novel = self.uncovered_lines(path, start, end);
        let list = self.ranges.entry(path.to_string()).or_default();
        list.push((start, end));
        list.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(list.len());
        for (s, e) in list.drain(..) {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 { last.1 = last.1.max(e); continue; }
            }
            merged.push((s, e));
        }
        *list = merged;
        novel
    }

    /// Record one completed round; `wrote` resets all counters and evidence.
    pub(crate) fn observe_round(
        &mut self,
        calls: &[(String, String, Value)],
        failed: &[bool],
        read_only_round: bool,
        wrote: bool,
    ) -> usize {
        if wrote { self.reset(); return 0; }
        if !read_only_round { self.zero_novelty_streak = 0; self.read_rounds = 0; return 0; }
        let tracked = calls.iter().any(|(_, n, _)| matches!(n.as_str(), "Read" | "Grep" | "Glob"));
        if !tracked { return 0; }
        let mut novelty = 0usize;
        for (i, (_, name, input)) in calls.iter().enumerate() {
            if failed.get(i).copied().unwrap_or(false) { continue; }
            match name.as_str() {
                "Read" => {
                    if let Some(path) = input.get("file_path").and_then(Value::as_str) {
                        let (start, end) = read_range(input);
                        novelty += self.add_range(&normalize_path(path), start, end);
                    }
                }
                "Grep" | "Glob" => {
                    if let Some(sig) = search_signature(name, input) {
                        if self.searches.insert(sig) { novelty += 1; }
                    }
                }
                _ => {}
            }
        }
        self.read_rounds = self.read_rounds.saturating_add(1);
        if novelty > 0 {
            self.zero_novelty_streak = 0;
            self.grace_reads_used = 0;
        } else {
            self.zero_novelty_streak = self.zero_novelty_streak.saturating_add(1);
        }
        novelty
    }

    /// Decide blocks for the upcoming round; emits at most one consolidated notice.
    pub(crate) fn decide_round(
        &mut self,
        calls: &[(String, String, Value)],
        exempt: bool,
    ) -> GuardDecision {
        let n = calls.len();
        if exempt || !self.guard_active() {
            return GuardDecision { block: vec![false; n], notice: None };
        }
        let ceiling = self.read_rounds >= MAX_CONSECUTIVE_READ_ROUNDS;
        let mut block = vec![false; n];
        for (i, (_, name, input)) in calls.iter().enumerate() {
            if !is_hard_gate_blocked_tool(name) { continue; }
            if ceiling { block[i] = true; continue; }
            block[i] = match name.as_str() {
                "Read" => {
                    let Some(raw) = input.get("file_path").and_then(Value::as_str) else { continue };
                    let path = normalize_path(raw);
                    let (start, end) = read_range(input);
                    if !self.ranges.contains_key(&path) {
                        if self.grace_reads_used < NEW_FILE_GRACE_READS {
                            self.grace_reads_used += 1;
                            false
                        } else { true }
                    } else { self.uncovered_lines(&path, start, end) == 0 }
                }
                "Grep" => search_signature(name, input)
                    .map(|sig| self.searches.contains(&sig)).unwrap_or(false),
                "Glob" => false,
                _ => false,
            };
        }
        let blocked = block.iter().filter(|b| **b).count();
        let notice = (blocked > 0).then(|| format!(
            "[info-gain-guard] Blocked {blocked} redundant read-only call(s) after {} \
             consecutive round(s) with no new evidence. Stop re-reading the same ranges \
             or repeating the same searches; apply the edit now (Edit/ApplyPatch/Write) \
             or report the exact blocker to the user.",
            self.zero_novelty_streak.max(1)
        ));
        GuardDecision { block, notice }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_call(path: &str, offset: usize, limit: usize) -> (String, String, Value) {
        ("id".into(), "Read".into(), json!({ "file_path": path, "offset": offset, "limit": limit }))
    }
    fn grep_call(pattern: &str, path: &str) -> (String, String, Value) {
        ("id".into(), "Grep".into(), json!({ "pattern": pattern, "path": path }))
    }

    #[test]
    fn read_only_intent_exemption_never_blocks() {
        assert!(is_read_only_user_intent("请解释一下这个模块的架构"));
        assert!(is_read_only_user_intent("review the logging code and diagnose the error"));
        assert!(!is_read_only_user_intent("fix the bug in auth.rs"));
        let mut guard = InfoGainGuard::new();
        let calls = vec![read_call("a.rs", 1, 100)];
        for _ in 0..8 { guard.observe_round(&calls, &[], true, false); }
        let d = guard.decide_round(&calls, true);
        assert_eq!(d.blocked_count(), 0);
        assert!(d.notice.is_none());
    }

    #[test]
    fn novel_reads_reset_zero_novelty_streak_no_false_kill_at_round_25() {
        let mut guard = InfoGainGuard::new();
        for round in 0..25usize {
            let call = vec![read_call("big.rs", 1 + round * 10, 10)];
            assert_eq!(guard.observe_round(&call, &[], true, false), 10);
            assert_eq!(guard.zero_novelty_streak(), 0);
            assert!(!guard.guard_active());
            assert_eq!(guard.decide_round(&call, false).blocked_count(), 0);
        }
        for _ in 0..4 { guard.observe_round(&[read_call("big.rs", 1, 10)], &[], true, false); }
        assert_eq!(guard.zero_novelty_streak(), 4);
        guard.observe_round(&[read_call("big.rs", 500, 10)], &[], true, false);
        assert_eq!(guard.zero_novelty_streak(), 0);
    }

    #[test]
    fn five_consecutive_zero_novelty_rounds_trip_guard_immediately() {
        let mut guard = InfoGainGuard::new();
        let call = vec![read_call("a.rs", 1, 100)];
        guard.observe_round(&call, &[], true, false);
        for i in 1..=5 {
            guard.observe_round(&call, &[], true, false);
            if i < 5 { assert!(!guard.guard_active()); }
        }
        assert_eq!(guard.zero_novelty_streak(), 5);
        assert!(guard.guard_active());
        let d = guard.decide_round(&call, false);
        assert_eq!(d.blocked_count(), 1);
        assert!(d.notice.is_some());
    }

    #[test]
    fn parallel_calls_same_tripped_round_emit_single_consolidated_notice() {
        let mut guard = InfoGainGuard::new();
        let initial = vec![read_call("a.rs", 1, 100), grep_call("foo", "src")];
        guard.observe_round(&initial, &[], true, false);
        for _ in 0..5 { guard.observe_round(&initial, &[], true, false); }
        assert!(guard.guard_active());
        let mut parallel = Vec::new();
        for _ in 0..6 {
            parallel.push(read_call("a.rs", 1, 100));
            parallel.push(grep_call("foo", "src"));
        }
        let d = guard.decide_round(&parallel, false);
        assert_eq!(d.blocked_count(), parallel.len());
        let notice = d.notice.expect("one notice");
        assert!(notice.starts_with("[info-gain-guard]"));
        assert_eq!(notice.matches("[info-gain-guard]").count(), 1);
    }

    #[test]
    fn grace_allows_two_unseen_reads_then_blocks_extra() {
        let mut guard = InfoGainGuard::new();
        let call = vec![read_call("a.rs", 1, 100)];
        for _ in 0..6 { guard.observe_round(&call, &[], true, false); }
        let calls = vec![
            read_call("b.rs", 1, 100),
            read_call("c.rs", 1, 100),
            read_call("d.rs", 1, 100),
        ];
        let d = guard.decide_round(&calls, false);
        assert!(!d.block[0] && !d.block[1]);
        assert!(d.block[2]);
        assert_eq!(guard.grace_reads_used(), 2);
    }

    #[test]
    fn successful_write_resets_ledger_streak_cleanly() {
        let mut guard = InfoGainGuard::new();
        let read = vec![read_call("a.rs", 1, 100)];
        for _ in 0..6 { guard.observe_round(&read, &[], true, false); }
        assert!(guard.guard_active());
        let write = vec![(
            "id".into(), "Edit".into(),
            json!({ "file_path": "a.rs", "old_string": "a", "new_string": "b" }),
        )];
        assert_eq!(guard.observe_round(&write, &[], false, true), 0);
        assert_eq!(guard.zero_novelty_streak(), 0);
        assert_eq!(guard.read_rounds(), 0);
        assert!(!guard.guard_active());
        assert_eq!(guard.decide_round(&read, false).blocked_count(), 0);
    }
}
