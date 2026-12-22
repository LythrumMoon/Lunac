//! G4-1（P2 长任务卡死早停 + 阶段进度摘要）—— 轻量、纯状态机模块。
//!
//! 两个判据（全部纯内存、零 IO、零依赖）：
//! 1. **同类报错连续重复**：同一编译 / 测试错误指纹连续重复 **2 次**未消除 ⇒
//!    触发早停建议 `StallAction::EarlyStop { reason, summary }`；报错变化或成功清零。
//! 2. **连续只读空转**：连续 **6 轮**只有只读工具（`Read` / `Grep` / `Glob`）且
//!    没有任何写工具（`ApplyPatch` / `Write`）⇒ 触发早停；中间出现写操作即清零。
//!
//! 另有 `format_stage_progress`：给主循环关键节点输出结构化一行阶段进度
//! （`[agent-stage] stage=read|edit|test detail=...`，走 `stderr`，不污染 stdout JSON 流）。

/// 同一报错指纹连续重复触发早停的阈值。
pub const SAME_ERROR_EARLY_STOP_STREAK: usize = 2;
/// 连续纯只读轮次触发早停的阈值。
pub const READ_ONLY_EARLY_STOP_STREAK: usize = 6;

/// 关闸开关：`LUNAC_STALL_GUARD=0` 关闭早停（默认开启）。
pub const STALL_GUARD_ENV: &str = "LUNAC_STALL_GUARD";

/// 只读工具名（不产生任何工作区写入）。
///
/// **单一权威来源**：`lib.rs::is_read_only_tool`（与 `is_evidence_tool` 同一集合）。
/// 本模块不再另存一份名单，避免两处硬编码漂移。
fn is_read_only_tool(name: &str) -> bool {
    crate::is_read_only_tool(name)
}

/// 写工具名：**唯一权威来源**是 `lib.rs::FILE_EDIT_TOOLS`（本模块不另行硬编码，
/// 避免两处常量漂移导致 `Edit` 这类写工具被漏判成只读）。
fn is_write_tool(name: &str) -> bool {
    crate::is_write_tool(name)
}

/// 早停决策：`None` = 继续；`EarlyStop` = 终止空转循环并把摘要交回外层。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StallAction {
    None,
    EarlyStop { reason: String, summary: String },
}

/// 干跑是否开启（默认开启；`LUNAC_STALL_GUARD=0` 关闸）。
pub fn stall_guard_enabled() -> bool {
    match std::env::var(STALL_GUARD_ENV) {
        Ok(v) => {
            let t = v.trim().to_ascii_lowercase();
            !(t == "0" || t == "off" || t == "false")
        }
        Err(_) => true,
    }
}

/// 结构化一行阶段进度：`[agent-stage] stage=<read|edit|test> detail=...`。
/// `detail` 里的换行与连续空白会压成单空格，保证一定是**单行**。
pub fn format_stage_progress(stage: &str, detail: &str) -> String {
    let flat = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    let detail = if flat.is_empty() { "-".to_string() } else { flat };
    format!("[agent-stage] stage={} detail={}", stage.trim(), detail)
}

/// 把 `detail` 截到 `max` 个字符（早停摘要用，避免把整段报错灌给外层）。
fn clamp_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// 只读 / 写入 / 其它（混合或未知）三轮分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundKind {
    ReadOnly,
    Writes,
}

/// 对一个工具名分类：写工具 ⇒ `Writes`；只读工具 ⇒ `ReadOnly`；
/// 其余（`PowerShell` / `Bash` / 子代理等「不产生写操作、但也不算纯只读」的工具）
/// ⇒ `None`：既不累计只读空转计数，也不算写操作（但会像写操作一样清零只读连击，
/// 见 `advance_read_only`）。
fn classify_tool(name: &str) -> Option<RoundKind> {
    if is_write_tool(name) {
        Some(RoundKind::Writes)
    } else if is_read_only_tool(name) {
        Some(RoundKind::ReadOnly)
    } else {
        None
    }
}

/// `StallGuard`：纯状态机，可单测；主循环每轮喂进「本轮报错指纹 + 本轮工具名」。
#[derive(Debug, Default)]
pub struct StallGuard {
    last_error_fp: Option<String>,
    same_error_streak: usize,
    read_only_streak: usize,
}

impl StallGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前记录的同类报错连续次数（供外层观测 / 日志）。
    pub fn same_error_streak(&self) -> usize {
        self.same_error_streak
    }

    /// 当前连续只读轮数（供外层观测 / 日志）。
    pub fn read_only_streak(&self) -> usize {
        self.read_only_streak
    }

    /// 报错指纹推进：`Some(fp)` 记一次同类报错；`None`（成功 / 无报错）清零。
    fn advance_error(&mut self, fp: Option<&str>) -> bool {
        match fp.filter(|s| !s.is_empty()) {
            Some(cur) => {
                if self.last_error_fp.as_deref() == Some(cur) {
                    self.same_error_streak += 1;
                } else {
                    self.last_error_fp = Some(cur.to_string());
                    self.same_error_streak = 1;
                }
                self.same_error_streak >= SAME_ERROR_EARLY_STOP_STREAK
            }
            None => {
                self.last_error_fp = None;
                self.same_error_streak = 0;
                false
            }
        }
    }

    /// 只读空转推进：本轮全部调用都是 `Read` / `Grep` / `Glob` 才累计；
    /// 出现任何写工具（或其它未知工具）立即清零。
    fn advance_read_only(&mut self, tools: &[String]) -> bool {
        if tools.is_empty() {
            return false;
        }
        let mut all_read_only = true;
        for name in tools {
            if classify_tool(name) != Some(RoundKind::ReadOnly) {
                all_read_only = false;
                break;
            }
        }
        if all_read_only {
            self.read_only_streak += 1;
            self.read_only_streak >= READ_ONLY_EARLY_STOP_STREAK
        } else {
            self.read_only_streak = 0;
            false
        }
    }

    /// 主入口：本轮工具名 + 本轮报错指纹 ⇒ 是否早停。
    pub fn observe_round(&mut self, tools: &[String], error_fp: Option<&str>) -> StallAction {
        let error_stop = self.advance_error(error_fp);
        let read_only_stop = self.advance_read_only(tools);

        if error_stop {
            let fp = self.last_error_fp.clone().unwrap_or_default();
            let summary = format!(
                "同类报错连续 {} 轮未消除（同一编译/测试错误指纹）：{}",
                self.same_error_streak,
                clamp_chars(&fp, 160),
            );
            return StallAction::EarlyStop {
                reason: "same_error_repeat".to_string(),
                summary,
            };
        }
        if read_only_stop {
            let summary = format!(
                "连续 {} 轮只有只读工具调用（Read/Grep/Glob），无任何写操作或新结论",
                self.read_only_streak,
            );
            return StallAction::EarlyStop {
                reason: "read_only_idle".to_string(),
                summary,
            };
        }
        StallAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn same_error_twice_triggers_early_stop() {
        let mut guard = StallGuard::new();
        let tools = names(&["PowerShell"]);
        assert_eq!(guard.observe_round(&tools, Some("error [e0432]: unresolved import")), StallAction::None);
        let action = guard.observe_round(&tools, Some("error [e0432]: unresolved import"));
        match action {
            StallAction::EarlyStop { reason, summary } => {
                assert_eq!(reason, "same_error_repeat");
                assert!(summary.contains("连续 2 轮"));
                assert!(summary.contains("e0432"));
            }
            other => panic!("expected EarlyStop, got {other:?}"),
        }
    }

    #[test]
    fn changed_error_or_success_resets_streak() {
        let mut guard = StallGuard::new();
        let tools = names(&["PowerShell"]);
        // 同一报错 1 次
        assert_eq!(guard.observe_round(&tools, Some("err a")), StallAction::None);
        assert_eq!(guard.same_error_streak(), 1);
        // 报错变化 ⇒ 从 1 重新计，不早停
        assert_eq!(guard.observe_round(&tools, Some("err b")), StallAction::None);
        assert_eq!(guard.same_error_streak(), 1);
        // 成功（无报错）⇒ 清零
        assert_eq!(guard.observe_round(&tools, None), StallAction::None);
        assert_eq!(guard.same_error_streak(), 0);
        // 之后再重复同一报错 2 次才早停
        assert_eq!(guard.observe_round(&tools, Some("err b")), StallAction::None);
        assert!(matches!(
            guard.observe_round(&tools, Some("err b")),
            StallAction::EarlyStop { .. }
        ));
    }

    #[test]
    fn six_read_only_rounds_trigger_early_stop() {
        let mut guard = StallGuard::new();
        let tools = names(&["Read", "Grep", "Glob"]);
        for i in 1..READ_ONLY_EARLY_STOP_STREAK {
            assert_eq!(guard.observe_round(&tools, None), StallAction::None, "round {i}");
            assert_eq!(guard.read_only_streak(), i);
        }
        match guard.observe_round(&tools, None) {
            StallAction::EarlyStop { reason, summary } => {
                assert_eq!(reason, "read_only_idle");
                assert!(summary.contains("连续 6 轮"));
            }
            other => panic!("expected EarlyStop, got {other:?}"),
        }
    }

    #[test]
    fn write_round_resets_read_only_streak() {
        let mut guard = StallGuard::new();
        let read_tools = names(&["Read"]);
        for _ in 0..(READ_ONLY_EARLY_STOP_STREAK - 1) {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        assert_eq!(guard.read_only_streak(), READ_ONLY_EARLY_STOP_STREAK - 1);
        // 中间一轮写操作 ⇒ 清零
        assert_eq!(guard.observe_round(&names(&["ApplyPatch"]), None), StallAction::None);
        assert_eq!(guard.read_only_streak(), 0);
        // 再连续只读 5 轮仍不早停
        for _ in 0..(READ_ONLY_EARLY_STOP_STREAK - 1) {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        assert_eq!(guard.read_only_streak(), READ_ONLY_EARLY_STOP_STREAK - 1);
    }

    #[test]
    fn mixed_round_with_write_clears_read_only() {
        let mut guard = StallGuard::new();
        let read_tools = names(&["Read", "Grep"]);
        for _ in 0..5 {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        // 只读 + 写入混在一轮 ⇒ 视为有写操作，清零
        assert_eq!(
            guard.observe_round(&names(&["Read", "Write"]), None),
            StallAction::None
        );
        assert_eq!(guard.read_only_streak(), 0);
    }

    #[test]
    fn non_read_only_unknown_tool_does_not_count() {
        let mut guard = StallGuard::new();
        let tools = names(&["Bash"]);
        for _ in 0..10 {
            assert_eq!(guard.observe_round(&tools, None), StallAction::None);
        }
        assert_eq!(guard.read_only_streak(), 0);
    }

    #[test]
    fn edit_tool_counts_as_write_and_clears_read_only() {
        // 成对层对齐回归：`Edit` 是 `FILE_EDIT_TOOLS` 里的写工具，必须清零只读连击，
        // 不能被当成只读 / 未知工具。
        let mut guard = StallGuard::new();
        let read_tools = names(&["Read", "Grep"]);
        for _ in 0..5 {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        assert_eq!(guard.read_only_streak(), 5);
        assert_eq!(guard.observe_round(&names(&["Edit"]), None), StallAction::None);
        assert_eq!(guard.read_only_streak(), 0);
        // 且 `Edit` 与 `Read` 混在同一轮也算有写操作。
        for _ in 0..5 {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        assert_eq!(
            guard.observe_round(&names(&["Read", "Edit"]), None),
            StallAction::None
        );
        assert_eq!(guard.read_only_streak(), 0);
    }

    #[test]
    fn read_only_set_matches_evidence_tools() {
        // 只读判定与 `lib.rs::is_evidence_tool` 同源（单点权威，不双份硬编码）。
        for name in ["Read", "Glob", "Grep", "RepoMap", "LSP", "WebSearch", "WebFetch"] {
            assert!(is_read_only_tool(name), "{name} should be read-only");
        }
        for name in ["Write", "Edit", "NotebookEdit", "ApplyPatch", "PowerShell"] {
            assert!(!is_read_only_tool(name), "{name} should not be read-only");
        }
    }

    #[test]
    fn stage_progress_format_is_single_line() {
        assert_eq!(
            format_stage_progress("read", "WindowRouter.tsx lines 1-120"),
            "[agent-stage] stage=read detail=WindowRouter.tsx lines 1-120"
        );
        assert_eq!(
            format_stage_progress("edit", "  two\nlines\there "),
            "[agent-stage] stage=edit detail=two lines here"
        );
        assert_eq!(format_stage_progress("test", ""), "[agent-stage] stage=test detail=-");
    }
}
