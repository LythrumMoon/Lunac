//! Information-gain guard: replaces the rigid 25-round read-only gate.
//! Tracks marginal evidence (Read line ranges, Grep/Glob signatures) and trips a
//! precision guard after consecutive zero-novelty rounds, with a 40-round ceiling.
use std::collections::{HashMap, HashSet};
use serde_json::Value;
use crate::tools::{MAX_READ_LINES, READ_DEFAULT_LINES};
use crate::is_hard_gate_blocked_tool;

pub(crate) const ZERO_NOVELTY_HARD_GATE_ROUNDS: usize = 5;
/// 软天花板（V2）：连续只读轮数到达这里后只放行「从未读过的新文件」的宽限读。
pub(crate) const SOFT_CONSECUTIVE_READ_ROUNDS: usize = 20;
/// 硬天花板（V2）：连续只读轮数到达这里后拦截所有只读探查工具。
pub(crate) const MAX_CONSECUTIVE_READ_ROUNDS: usize = 28;
pub(crate) const NEW_FILE_GRACE_READS: usize = 2;
/// 小窗口碎步读的行数上限：`end - start < MICRO_READ_MAX_LINES` 才算「小窗口」。
pub(crate) const MICRO_READ_MAX_LINES: usize = 150;
/// 小窗口读与该文件已有已读区间的最大间隙：`<= MICRO_READ_NEAR_GAP` 即判为
/// 「相邻 / 重叠碎步翻读」，不计入有效增益。
pub(crate) const MICRO_READ_NEAR_GAP: usize = 150;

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

/// 执行类工具（`PowerShell` / `Cmd` / `Bash` / `Shell`）的命令文本。
fn shell_command(input: &Value) -> Option<&str> {
    input
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
}

fn is_shell_tool(name: &str) -> bool {
    matches!(name, "PowerShell" | "Bash" | "Shell" | "Cmd")
}

/// 单条 shell 命令是否「可证只读」——与命令白名单同一权威来源（`bash_safety`）。
fn shell_is_readonly(command: &str) -> bool {
    crate::bash_safety::analyze(command).readonly
}

/// 只读 shell 命令的签名（空白归一后整条命令作为一个去重单位）。
fn shell_signature(name: &str, command: &str) -> String {
    let normalized: Vec<&str> = command.split_whitespace().collect();
    format!("{name}\u{1}{}", normalized.join(" "))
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
            || self.read_rounds >= SOFT_CONSECUTIVE_READ_ROUNDS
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
        let mut novel = self.uncovered_lines(path, start, end);
        // V2：已读文件上的小窗口相邻 / 重叠碎步翻读不计增益 —— 否则模型每轮往下翻
        // 50 行就能把 `zero_novelty_streak` 一直清零。未读文件、大窗口（>= 150 行）
        // 与大文件远距离跳读（间隙 > 150 行）照常计增益。
        if (end - start) < MICRO_READ_MAX_LINES && self.near_existing_range(path, start, end) {
            novel = 0;
        }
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

    /// 该文件已读区间里，是否存在与本区间间隙 `<= MICRO_READ_NEAR_GAP` 的区间
    /// （重叠 / 相接的间隙为 0）。未读文件返回 false。
    fn near_existing_range(&self, path: &str, start: usize, end: usize) -> bool {
        let Some(list) = self.ranges.get(path) else { return false };
        list.iter().any(|&(s, e)| {
            let gap = if end <= s {
                s - end
            } else if start >= e {
                start - e
            } else {
                0
            };
            gap <= MICRO_READ_NEAR_GAP
        })
    }

    /// Record one completed round.
    ///
    /// V2 记账规则：
    ///   · `wrote == true`（真实文件写入成功）⇒ 全部清零；
    ///   · 本轮含非只读的执行 / 构建类 shell（`cargo test` / `npm run build`）⇒ **暂停**：
    ///     既不累加、也不清零 `read_rounds` 与 `zero_novelty_streak`；
    ///   · 本轮全为只读探查（只读 `PowerShell` 与 Read/Grep/Glob 同权）⇒ 正常累加
    ///     `read_rounds`，只读命令按命令签名纳入 `searches` 去重，绝不清零 `read_rounds`。
    pub(crate) fn observe_round(
        &mut self,
        calls: &[(String, String, Value)],
        failed: &[bool],
        read_only_round: bool,
        wrote: bool,
    ) -> usize {
        if wrote { self.reset(); return 0; }
        // V2：非只读轮（执行 / 构建 / 其它工具）只是「暂停计数」，不清零任何计数器 ——
        // 只有 `wrote == true` 才清零（见上）。
        if !read_only_round { return 0; }
        let tracked = calls.iter().any(|(_, n, _)| {
            matches!(n.as_str(), "Read" | "Grep" | "Glob") || is_shell_tool(n.as_str())
        });
        if !tracked { return 0; }
        // 先整体判一遍「本轮有没有非只读 shell」：有就是暂停轮，且必须在记账（`ranges` /
        // `searches`）之前返回，否则同一轮的 Read 会留下一半证据。
        let paused = calls.iter().enumerate().any(|(i, (_, name, input))| {
            if failed.get(i).copied().unwrap_or(false) || !is_shell_tool(name.as_str()) {
                return false;
            }
            shell_command(input).map(|cmd| !shell_is_readonly(cmd)).unwrap_or(false)
        });
        if paused { return 0; }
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
                n if is_shell_tool(n) => {
                    // 只读 shell 命令：按命令签名去重，重复探查算 0 增益。
                    let Some(cmd) = shell_command(input) else { continue };
                    if self.searches.insert(shell_signature(n, cmd)) { novelty += 1; }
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
        // V2 双层天花板：软天花板（20~27 轮）只拦「已读文件的 Read + 全部 Grep/Glob」，
        // 从未读过的新文件仍保留 NEW_FILE_GRACE_READS 次宽限；硬天花板（>= 28 轮）全拦。
        let hard_ceiling = self.read_rounds >= MAX_CONSECUTIVE_READ_ROUNDS;
        let soft_ceiling = self.read_rounds >= SOFT_CONSECUTIVE_READ_ROUNDS;
        let mut block = vec![false; n];
        for (i, (_, name, input)) in calls.iter().enumerate() {
            if !is_hard_gate_blocked_tool(name) { continue; }
            if hard_ceiling { block[i] = true; continue; }
            if soft_ceiling {
                block[i] = match name.as_str() {
                    "Read" => {
                        let Some(raw) = input.get("file_path").and_then(Value::as_str) else {
                            continue;
                        };
                        let path = normalize_path(raw);
                        if self.ranges.contains_key(&path) {
                            true
                        } else if self.grace_reads_used < NEW_FILE_GRACE_READS {
                            self.grace_reads_used += 1;
                            false
                        } else {
                            true
                        }
                    }
                    "Grep" | "Glob" => true,
                    _ => false,
                };
                continue;
            }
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
        let notice = if blocked == 0 {
            None
        } else if hard_ceiling {
            Some(format!(
                "[info-gain-guard] Hard ceiling: {} consecutive read-only round(s) with no file \
                 write. Blocked {blocked} read-only call(s). Stop reading now: apply an \
                 Edit/ApplyPatch/Write in this round, or report the exact blocker and the \
                 evidence you already have to the user.",
                self.read_rounds
            ))
        } else if soft_ceiling {
            Some(format!(
                "[info-gain-guard] Soft ceiling: {} consecutive read-only round(s) with no file \
                 write (hard ceiling at {MAX_CONSECUTIVE_READ_ROUNDS}). Blocked {blocked} \
                 already-read read/search call(s). Unseen files still keep {NEW_FILE_GRACE_READS} \
                 grace read(s), {} left. Start editing now (Edit/ApplyPatch/Write) in the next \
                 round, or report the exact blocker to the user.",
                self.read_rounds,
                NEW_FILE_GRACE_READS.saturating_sub(self.grace_reads_used),
            ))
        } else {
            Some(format!(
                "[info-gain-guard] Blocked {blocked} redundant read-only call(s) after {} \
                 consecutive round(s) with no new evidence. Stop re-reading the same ranges \
                 or repeating the same searches; apply the edit now (Edit/ApplyPatch/Write) \
                 or report the exact blocker to the user.",
                self.zero_novelty_streak.max(1)
            ))
        };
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
    fn glob_call(pattern: &str) -> (String, String, Value) {
        ("id".into(), "Glob".into(), json!({ "pattern": pattern }))
    }
    fn ps_call(command: &str) -> (String, String, Value) {
        ("id".into(), "PowerShell".into(), json!({ "command": command }))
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
    fn novel_far_jump_reads_reset_zero_novelty_streak_below_soft_ceiling() {
        let mut guard = InfoGainGuard::new();
        // 软天花板（20 轮）之前：每轮都是远距离跳读的新窗口 ⇒ 零新信息连击始终为 0，
        // 护栏不该误杀。
        for round in 0..(SOFT_CONSECUTIVE_READ_ROUNDS - 1) {
            let call = vec![read_call("big.rs", 1 + round * 1000, 400)];
            assert_eq!(guard.observe_round(&call, &[], true, false), 400);
            assert_eq!(guard.zero_novelty_streak(), 0);
            assert!(!guard.guard_active());
            assert_eq!(guard.decide_round(&call, false).blocked_count(), 0);
        }
        // 重读同一区间（大窗口）⇒ 0 增益，连击累到 4 仍未触发精确护栏。
        let mut reread = InfoGainGuard::new();
        assert_eq!(reread.observe_round(&[read_call("big.rs", 1, 400)], &[], true, false), 400);
        for _ in 0..4 { reread.observe_round(&[read_call("big.rs", 1, 400)], &[], true, false); }
        assert_eq!(reread.zero_novelty_streak(), 4);
        assert!(!reread.guard_active());
        // 远距离跳读新区间 ⇒ 连击清零。
        reread.observe_round(&[read_call("big.rs", 500_000, 400)], &[], true, false);
        assert_eq!(reread.zero_novelty_streak(), 0);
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

    // ── V2 边界 1：只读 PowerShell 按只读探查计，绝不清零 read_rounds ──────────
    #[test]
    fn readonly_powershell_counts_a_read_round_and_never_resets() {
        let probe_cmd = "Get-Content src/lib.rs -TotalCount 200";
        let select_cmd = "Select-String -Path src/lib.rs -Pattern info_gain";
        assert!(crate::bash_safety::analyze(probe_cmd).readonly);
        assert!(crate::bash_safety::analyze(select_cmd).readonly);

        let mut guard = InfoGainGuard::new();
        let probe = vec![ps_call(probe_cmd)];
        assert_eq!(guard.observe_round(&probe, &[], true, false), 1);
        assert_eq!(guard.read_rounds(), 1);
        assert_eq!(guard.zero_novelty_streak(), 0);
        // 同一条只读命令再来一轮：签名去重 ⇒ 0 增益，但 read_rounds 继续累加。
        assert_eq!(guard.observe_round(&probe, &[], true, false), 0);
        assert_eq!(guard.read_rounds(), 2);
        assert_eq!(guard.zero_novelty_streak(), 1);
        // 换一条只读命令 ⇒ 新签名算 1 点增益（清零连击），read_rounds 仍只增不减。
        assert_eq!(guard.observe_round(&[ps_call(select_cmd)], &[], true, false), 1);
        assert_eq!(guard.read_rounds(), 3);
        assert_eq!(guard.zero_novelty_streak(), 0);
    }

    // ── V2 边界 2：执行 / 构建 PowerShell 只「暂停计数」，写成功才清零 ──────────
    #[test]
    fn build_powershell_pauses_counters_and_only_a_real_write_resets() {
        assert!(!crate::bash_safety::analyze("cargo test --lib").readonly);
        let mut guard = InfoGainGuard::new();
        let read = vec![read_call("a.rs", 1, 100)];
        for _ in 0..6 { guard.observe_round(&read, &[], true, false); }
        assert_eq!(guard.read_rounds(), 6);
        assert_eq!(guard.zero_novelty_streak(), 5);
        assert!(guard.guard_active());

        let build = vec![ps_call("cargo test --lib")];
        // 调用方按新判据传 read_only_round=false ⇒ 暂停：不累加、也不清零。
        assert_eq!(guard.observe_round(&build, &[], false, false), 0);
        assert_eq!(guard.read_rounds(), 6);
        assert_eq!(guard.zero_novelty_streak(), 5);
        // 即使调用方误传 read_only_round=true，observe_round 自己也识别出构建命令并暂停。
        assert_eq!(guard.observe_round(&build, &[], true, false), 0);
        assert_eq!(guard.read_rounds(), 6);
        assert_eq!(guard.zero_novelty_streak(), 5);
        // 只读 Read + 构建命令混在同一轮：同样整轮暂停（不能留下半截证据）。
        assert_eq!(guard.observe_round(&[read_call("fresh.rs", 1, 100), ps_call("npm run build")], &[], true, false), 0);
        assert_eq!(guard.read_rounds(), 6);
        assert_eq!(guard.zero_novelty_streak(), 5);
        assert!(!guard.ranges.contains_key("fresh.rs"));

        // 真实文件写入成功（wrote=true）⇒ 全部清零。
        let write = vec![(
            "id".into(), "Edit".into(),
            json!({ "file_path": "a.rs", "old_string": "a", "new_string": "b" }),
        )];
        assert_eq!(guard.observe_round(&write, &[], false, true), 0);
        assert_eq!(guard.read_rounds(), 0);
        assert_eq!(guard.zero_novelty_streak(), 0);
        assert!(!guard.guard_active());
    }

    // ── V2 边界 3：大文件远距离跳读不误杀；相邻 <150 行碎步连读算 0 增益 ────────
    #[test]
    fn far_jumps_are_novel_but_adjacent_micro_steps_are_zero_gain() {
        let mut guard = InfoGainGuard::new();
        for off in [100usize, 1500, 3200, 4800] {
            let call = vec![read_call("huge.rs", off, 100)];
            assert_eq!(guard.observe_round(&call, &[], true, false), 100);
            assert_eq!(guard.zero_novelty_streak(), 0);
        }
        assert_eq!(guard.read_rounds(), 4);
        assert!(!guard.guard_active());

        // 同一文件每轮往下翻 50 行：第一轮算增益，之后全部 0 增益 ⇒ 5 轮触发护栏。
        let mut micro = InfoGainGuard::new();
        assert_eq!(micro.observe_round(&[read_call("s.rs", 1, 50)], &[], true, false), 50);
        for step in 1..=5usize {
            assert_eq!(
                micro.observe_round(&[read_call("s.rs", 1 + step * 50, 50)], &[], true, false),
                0
            );
        }
        assert_eq!(micro.zero_novelty_streak(), 5);
        assert!(micro.guard_active());

        // 间隙边界：恰好 MICRO_READ_NEAR_GAP 仍算碎步；再远一步才算新证据。
        let mut edge = InfoGainGuard::new();
        assert_eq!(edge.observe_round(&[read_call("e.rs", 1, 51)], &[], true, false), 51);
        assert_eq!(edge.observe_round(
            &[read_call("e.rs", 52 + MICRO_READ_NEAR_GAP, 50)], &[], true, false), 0);
        assert_eq!(edge.observe_round(&[read_call("e.rs", 1000, 50)], &[], true, false), 50);

        // 大窗口（>= MICRO_READ_MAX_LINES）即使相邻也只按未覆盖行数计增益。
        let mut wide = InfoGainGuard::new();
        assert_eq!(wide.observe_round(&[read_call("w.rs", 1, 200)], &[], true, false), 200);
        assert_eq!(wide.observe_round(&[read_call("w.rs", 201, 200)], &[], true, false), 200);
        assert_eq!(wide.zero_novelty_streak(), 0);
    }

    // ── V2 边界 4：第 20 轮软天花板（保留新文件宽限）／第 28 轮硬天花板全拦 ─────
    #[test]
    fn soft_ceiling_blocks_seen_reads_and_searches_but_keeps_new_file_grace() {
        let mut guard = InfoGainGuard::new();
        for round in 0..SOFT_CONSECUTIVE_READ_ROUNDS {
            let call = vec![read_call("huge.rs", 1 + round * 1000, 400)];
            assert_eq!(guard.observe_round(&call, &[], true, false), 400);
        }
        assert_eq!(guard.zero_novelty_streak(), 0);
        assert_eq!(guard.read_rounds(), SOFT_CONSECUTIVE_READ_ROUNDS);
        assert!(guard.guard_active());

        let calls = vec![
            read_call("huge.rs", 90_000, 100),
            grep_call("info_gain", "src"),
            glob_call("**/*.rs"),
            read_call("new1.rs", 1, 100),
            read_call("new2.rs", 1, 100),
            read_call("new3.rs", 1, 100),
        ];
        let d = guard.decide_round(&calls, false);
        assert_eq!(d.block, vec![true, true, true, false, false, true]);
        assert_eq!(guard.grace_reads_used(), NEW_FILE_GRACE_READS);
        let notice = d.notice.expect("soft ceiling notice");
        assert!(notice.contains("Soft ceiling"));
        assert!(notice.contains("Edit/ApplyPatch/Write"));
        assert!(notice.contains("0 left"));
    }

    #[test]
    fn hard_ceiling_blocks_every_read_only_probe_tool() {
        let mut guard = InfoGainGuard::new();
        for round in 0..MAX_CONSECUTIVE_READ_ROUNDS {
            let call = vec![read_call("huge.rs", 1 + round * 1000, 400)];
            guard.observe_round(&call, &[], true, false);
        }
        assert_eq!(guard.read_rounds(), MAX_CONSECUTIVE_READ_ROUNDS);
        assert!(guard.guard_active());

        let calls = vec![
            read_call("huge.rs", 90_000, 100),
            read_call("brand_new.rs", 1, 100),
            grep_call("info_gain", "src"),
            glob_call("**/*.rs"),
            ps_call("Get-Content src/lib.rs"),
        ];
        let d = guard.decide_round(&calls, false);
        // 硬天花板：Read / Grep / Glob 全拦（未读新文件也不再有宽限）；只读 PowerShell 不在此列。
        assert_eq!(d.block, vec![true, true, true, true, false]);
        let notice = d.notice.expect("hard ceiling notice");
        assert!(notice.contains("Hard ceiling"));
        assert!(notice.contains("Edit/ApplyPatch/Write"));
    }

    // ── V2 边界 5：只读意图豁免永远放行（硬天花板之上也一样）─────────────────
    #[test]
    fn read_only_intent_exemption_allows_everything_even_at_hard_ceiling() {
        let mut guard = InfoGainGuard::new();
        let read = vec![read_call("a.rs", 1, 100)];
        for _ in 0..(MAX_CONSECUTIVE_READ_ROUNDS + 2) {
            guard.observe_round(&read, &[], true, false);
        }
        assert!(guard.read_rounds() >= MAX_CONSECUTIVE_READ_ROUNDS);
        assert!(guard.guard_active());
        let calls = vec![read_call("a.rs", 1, 100), grep_call("x", "src"), glob_call("**/*.rs")];
        let d = guard.decide_round(&calls, true);
        assert_eq!(d.blocked_count(), 0);
        assert!(d.notice.is_none());
    }
}
