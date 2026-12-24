//! G4-1（P2 长任务卡死早停 + 阶段进度摘要）—— 轻量、纯状态机模块。
//!
//! **2026-12-24 改造**：StallGuard 只保留「软引导 + 阶段观测」，不再产生任何硬 break：
//! 1. **同类报错连续重复**：同一编译 / 测试错误指纹连续 **5 轮**未消除 ⇒
//!    返回 `StallAction::SoftNudge { reason, hint }`，提示模型暂停盲目重试、
//!    重新检查报错上下文；报错变化或成功清零。
//! 2. **只读探索**：仅做观测计数（`read_only_streak` / stderr 阶段日志），
//!    不再按轮数硬停或触发早停。只读重复的收敛由 `lib.rs` 的
//!    `evidence_seen` / `no_progress_rounds` 按“是否读到新证据”精确控制。
//!
//! 另有 `format_stage_progress`：给主循环关键节点输出结构化一行阶段进度
//! （`[agent-stage] stage=read|edit|test detail=...`，走 `stderr`，不污染 stdout JSON 流）。

use serde_json::Value;

/// 同一报错指纹连续重复达到该轮数时发软提醒（原 2 轮硬停在 2026-12-24 废除）。
pub const SAME_ERROR_EARLY_STOP_STREAK: usize = 5;

/// 关闸开关：`LUNAC_STALL_GUARD=0` 关闭软提醒与阶段观测（默认开启）。
pub const STALL_GUARD_ENV: &str = "LUNAC_STALL_GUARD";

/// 同类报错连续 5 轮时的软引导文案（绝不截断对话）。
pub const SAME_ERROR_SOFT_NUDGE: &str =
    "你已连续多次遇到相同报错，请暂停盲目重试，先重新检查报错上下文、相关定义或尝试不同修复路径；若缺少必要信息，请直接向用户提问。";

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

/// 决策：`None` = 继续；`SoftNudge` = 在最后一条 tool_result 末尾追加软提醒（不中断回合）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StallAction {
    None,
    SoftNudge { reason: String, hint: String },
}

/// 门控开关（默认开启；`LUNAC_STALL_GUARD=0` 关闸）。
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

/// 只读 / 写入 / 其它（混合或未知）三轮分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundKind {
    ReadOnly,
    Writes,
}

/// 对一个工具名分类：写工具 ⇒ `Writes`；只读工具 ⇒ `ReadOnly`；
/// 其余（`PowerShell` / `Bash` / 子代理等）⇒ `None`。
fn classify_tool(name: &str) -> Option<RoundKind> {
    if is_write_tool(name) {
        Some(RoundKind::Writes)
    } else if is_read_only_tool(name) {
        Some(RoundKind::ReadOnly)
    } else {
        None
    }
}

/// 只读调用的「同一文件 / 同一搜索条件」键：工具名 + 规范化入参。
fn read_call_key(name: &str, input: &Value) -> String {
    format!("{name}\u{1}{}", input)
}

/// 结果内容的稳定摘要（只存哈希，不把大段文件文本留进状态机）。
fn result_digest(text: Option<&str>) -> String {
    format!("{:016x}", crate::log::hash64(text.unwrap_or("")))
}

/// 未变更 Read 去重短桩不是「新信息」：它只是告诉模型复用上文。
fn is_unchanged_read_marker(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("[unchanged since previous Read")
        || t.starts_with("[未变更已读]")
        || t.contains("[unchanged since previous Read in this session")
}

/// `StallGuard`：纯状态机，可单测；主循环每轮喂进「本轮工具调用 + 结果 + 报错指纹」。
#[derive(Debug, Default)]
pub struct StallGuard {
    last_error_fp: Option<String>,
    same_error_streak: usize,
    same_error_nudged: bool,
    read_only_streak: usize,
    /// 已读过的 (工具名 + 入参) → 上次结果摘要；相同键 + 相同结果 = 无新信息。
    seen_reads: std::collections::HashMap<String, String>,
}

impl StallGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前记录的同类报错连续次数（供外层观测 / 日志）。
    pub fn same_error_streak(&self) -> usize {
        self.same_error_streak
    }

    /// 当前连续只读空转观测轮数（仅供阶段日志；不触发硬停）。
    pub fn read_only_streak(&self) -> usize {
        self.read_only_streak
    }

    /// 报错指纹推进：`Some(fp)` 记一次同类报错；`None`（成功 / 无报错）清零。
    /// 连续达到 5 轮时只发一次软提醒（同一 streak 不重复刷屏）。
    fn advance_error(&mut self, fp: Option<&str>) -> bool {
        match fp.filter(|s| !s.is_empty()) {
            Some(cur) => {
                if self.last_error_fp.as_deref() == Some(cur) {
                    self.same_error_streak += 1;
                } else {
                    self.last_error_fp = Some(cur.to_string());
                    self.same_error_streak = 1;
                    self.same_error_nudged = false;
                }
            }
            None => {
                self.last_error_fp = None;
                self.same_error_streak = 0;
                self.same_error_nudged = false;
                return false;
            }
        }
        if !self.same_error_nudged && self.same_error_streak >= SAME_ERROR_EARLY_STOP_STREAK {
            self.same_error_nudged = true;
            true
        } else {
            false
        }
    }

    /// 只读观测推进：只统计、不决策。出现写工具 / 未知工具 / 混合轮清零；
    /// 同一文件相同行段 / 同一搜索条件且结果无变化才累计，否则按新证据重置为 1。
    fn advance_read_only_calls(
        &mut self,
        calls: &[(String, String, Value)],
        results: &[Value],
    ) {
        if calls.is_empty() {
            return;
        }
        let all_read_only = calls
            .iter()
            .all(|(_, name, _)| classify_tool(name) == Some(RoundKind::ReadOnly));
        if !all_read_only {
            self.read_only_streak = 0;
            self.seen_reads.clear();
            return;
        }

        let mut has_new_info = false;
        for (idx, (_, name, input)) in calls.iter().enumerate() {
            let key = read_call_key(name, input);
            let text = results
                .get(idx)
                .and_then(|b| b.get("content"))
                .and_then(Value::as_str);
            let unchanged_marker = text.map(is_unchanged_read_marker).unwrap_or(false);
            let digest = result_digest(text);
            match self.seen_reads.get_mut(&key) {
                Some(prev) => {
                    if !unchanged_marker && *prev != digest {
                        *prev = digest;
                        has_new_info = true;
                    }
                }
                None => {
                    self.seen_reads.insert(key, digest);
                    has_new_info = true;
                }
            }
        }

        if has_new_info {
            self.read_only_streak = 1;
        } else {
            self.read_only_streak = self.read_only_streak.saturating_add(1).min(999);
        }
    }

    /// 主入口（主循环用）：本轮工具调用（含入参）+ 对应结果块 + 报错指纹 ⇒ 决策。
    pub fn observe_round_calls(
        &mut self,
        calls: &[(String, String, Value)],
        results: &[Value],
        error_fp: Option<&str>,
    ) -> StallAction {
        let error_nudge = self.advance_error(error_fp);
        self.advance_read_only_calls(calls, results);

        if error_nudge {
            return StallAction::SoftNudge {
                reason: "same_error_repeat".to_string(),
                hint: SAME_ERROR_SOFT_NUDGE.to_string(),
            };
        }
        StallAction::None
    }

    /// 兼容旧调用 / 只关心工具名的单测：把工具名当作稳定入参送入同一状态机。
    #[allow(dead_code)]
    pub fn observe_round(&mut self, tools: &[String], error_fp: Option<&str>) -> StallAction {
        let calls: Vec<(String, String, Value)> = tools
            .iter()
            .map(|name| (String::new(), name.clone(), Value::Null))
            .collect();
        let results: Vec<Value> = Vec::new();
        self.observe_round_calls(&calls, &results, error_fp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn read_call(name: &str, input: Value) -> (String, String, Value) {
        (String::new(), name.to_string(), input)
    }

    fn result(text: &str) -> Value {
        json!({ "content": text })
    }

    #[test]
    fn same_error_five_times_emits_soft_nudge_not_stop() {
        let mut guard = StallGuard::new();
        let tools = names(&["PowerShell"]);
        for i in 1..SAME_ERROR_EARLY_STOP_STREAK {
            assert_eq!(
                guard.observe_round(&tools, Some("error [e0432]: unresolved import")),
                StallAction::None,
                "round {i}"
            );
        }
        let action = guard.observe_round(&tools, Some("error [e0432]: unresolved import"));
        match action {
            StallAction::SoftNudge { reason, hint } => {
                assert_eq!(reason, "same_error_repeat");
                assert!(hint.contains("你已连续多次遇到相同报错"));
                assert!(hint.contains("请直接向用户提问"));
            }
            other => panic!("expected SoftNudge, got {other:?}"),
        }
        // 同一段连续报错不重复刷软提醒；后续仍由模型自己决定收口。
        assert_eq!(
            guard.observe_round(&tools, Some("error [e0432]: unresolved import")),
            StallAction::None
        );
    }

    #[test]
    fn changed_error_or_success_resets_streak() {
        let mut guard = StallGuard::new();
        let tools = names(&["PowerShell"]);
        assert_eq!(guard.observe_round(&tools, Some("err a")), StallAction::None);
        assert_eq!(guard.same_error_streak(), 1);
        assert_eq!(guard.observe_round(&tools, Some("err b")), StallAction::None);
        assert_eq!(guard.same_error_streak(), 1);
        assert_eq!(guard.observe_round(&tools, None), StallAction::None);
        assert_eq!(guard.same_error_streak(), 0);
        for _ in 0..(SAME_ERROR_EARLY_STOP_STREAK - 1) {
            assert_eq!(guard.observe_round(&tools, Some("err b")), StallAction::None);
        }
        assert!(matches!(
            guard.observe_round(&tools, Some("err b")),
            StallAction::SoftNudge { .. }
        ));
    }

    #[test]
    fn read_only_rounds_are_pure_observation_and_never_stop() {
        let mut guard = StallGuard::new();
        let calls = vec![
            read_call(
                "Read",
                json!({"file_path": "src/lib.rs", "offset": 1, "limit": 200}),
            ),
            read_call("Grep", json!({"pattern": "fn main", "path": "src"})),
        ];
        let results = vec![result("same read text"), result("same grep text")];
        for _ in 0..40 {
            assert_eq!(
                guard.observe_round_calls(&calls, &results, None),
                StallAction::None
            );
        }
        assert!(guard.read_only_streak() >= 39);
    }

    #[test]
    fn reading_different_line_ranges_of_large_file_never_counts_as_idle() {
        let mut guard = StallGuard::new();
        for page in 0..30u64 {
            let offset = page * 200 + 1;
            let calls = vec![read_call(
                "Read",
                json!({"file_path": "big.ts", "offset": offset, "limit": 200}),
            )];
            let results = vec![result(&format!("lines {offset}..{}", offset + 199))];
            let action = guard.observe_round_calls(&calls, &results, None);
            assert_eq!(action, StallAction::None, "page {page}");
            assert_eq!(guard.read_only_streak(), 1, "page {page} is new evidence");
        }
    }

    #[test]
    fn eight_rounds_reading_different_files_never_stop() {
        let mut guard = StallGuard::new();
        for i in 0..8u64 {
            let calls = vec![read_call(
                "Read",
                json!({"file_path": format!("src/file_{i}.rs")}),
            )];
            assert_eq!(
                guard.observe_round_calls(&calls, &[result(&format!("content {i}"))], None),
                StallAction::None
            );
            assert_eq!(guard.read_only_streak(), 1);
        }
    }

    #[test]
    fn same_read_with_changed_result_is_new_info_not_idle() {
        let mut guard = StallGuard::new();
        let calls = vec![read_call("Read", json!({"file_path": "a.rs"}))];
        assert_eq!(
            guard.observe_round_calls(&calls, &[result("v1")], None),
            StallAction::None
        );
        assert_eq!(guard.read_only_streak(), 1);
        assert_eq!(
            guard.observe_round_calls(&calls, &[result("v2")], None),
            StallAction::None
        );
        assert_eq!(guard.read_only_streak(), 1);
        assert_eq!(
            guard.observe_round_calls(
                &calls,
                &[result("[unchanged since previous Read in this session]")],
                None
            ),
            StallAction::None
        );
        assert_eq!(guard.read_only_streak(), 2);
    }

    #[test]
    fn write_round_resets_read_only_streak() {
        let mut guard = StallGuard::new();
        let read_tools = names(&["Read"]);
        for _ in 0..5 {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        assert_eq!(guard.read_only_streak(), 5);
        assert_eq!(guard.observe_round(&names(&["ApplyPatch"]), None), StallAction::None);
        assert_eq!(guard.read_only_streak(), 0);
    }

    #[test]
    fn mixed_round_with_write_clears_read_only() {
        let mut guard = StallGuard::new();
        let read_tools = names(&["Read", "Grep"]);
        for _ in 0..5 {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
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
        let mut guard = StallGuard::new();
        let read_tools = names(&["Read", "Grep"]);
        for _ in 0..5 {
            assert_eq!(guard.observe_round(&read_tools, None), StallAction::None);
        }
        assert_eq!(guard.read_only_streak(), 5);
        assert_eq!(guard.observe_round(&names(&["Edit"]), None), StallAction::None);
        assert_eq!(guard.read_only_streak(), 0);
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
