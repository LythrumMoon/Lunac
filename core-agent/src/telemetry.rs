//! Phase 8 · Wave P8-0：系统 B 雏形地基 —— 零开销行为遥测（telemetry）。
//!
//! 设计约束（三条硬边界，越界即失败）：
//!
//! 1. **0 模型开销**：采集只在本地内存里做整数自增，不发任何请求、不改 `history`
//!    （不进上下文 ⇒ 固定前缀一字不动）。
//! 2. **0 后台线程 / 0 轮询**：没有 timer、没有 channel，只在 `run_query` 已经存在的
//!    调用点上同步打点。
//! 3. **永不阻断 Agent**：落盘走 [`append_telemetry`]，调用点丢弃 `io::Result`；
//!    文件有界（[`TELEMETRY_ROTATE_BYTES`]），超过就裁剪保留最新一半。
//!
//! 产出两层：
//! - [`TurnTelemetry`]：一回合一条的扁平记录，追加写 JSONL 到
//!   `<data_root>/cache/agent-telemetry.jsonl`。
//! - [`FragmentedEditHint`]：同一文件被连续单点 `Edit` 的**即时**信号（由
//!   [`TelemetryCollector::on_tool_call`] 返回），供 harness 把它作为一行提示拼进
//!   已有 `tool_result` 尾部。
//!
//! 只读聚合 [`summarize_recent_telemetry`] 给后续离线反思 / 认知演进读取，本 Wave
//! 不消费它（先落数据，再谈用它）。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 遥测 JSONL 相对 `data_root` 的落点。
pub const TELEMETRY_REL_PATH: &str = "cache/agent-telemetry.jsonl";

/// 单文件上限：超过即裁剪保留最新一半（约 1 MB），永不无限膨胀。
pub const TELEMETRY_ROTATE_BYTES: u64 = 2 * 1024 * 1024;

/// 同一文件连续单点 `Edit` 达到这个次数时给出防碎步提示；之后**每 3 次**再给一次。
///
/// 值只写在 [`crate::harness::FRAGMENTED_EDIT_NUDGE_AT`] 一处（`docs/forbidden.md`
/// §禁用 7 第 62 条：同一个值不得有两份实现），这里只是同义公开名。
pub const FRAGMENTED_EDIT_THRESHOLD: u32 = crate::harness::FRAGMENTED_EDIT_NUDGE_AT;

/// 防碎步提示的固定前缀（与 harness 其它 `[harness]` 行同一方言）。
const FRAGMENTED_EDIT_NUDGE: &str =
    "[harness] 同一文件已连续 {n} 次单点 Edit，建议改用 ApplyPatch 一次合批修改以减少往返轮次。";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 64 位 FNV-1a。`core-agent` 不依赖 `lunac_core`，这里自带一份（与
/// `harness::fnv1a_64` 同算法，但不跨模块耦合）。
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 工作区指纹：对 cwd 规范化（分隔符统一、大小写折叠）后取 FNV-1a 的**前 12 位**十六进制。
///
/// 只用于「按工作区隔离统计」，不回写任何绝对路径（路径不出户，见 `docs/forbidden.md` §禁用 6）。
pub fn workspace_hash(cwd: &Path) -> String {
    let normalized = cwd
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    let hex = format!("{:016x}", fnv1a_64(normalized.as_bytes()));
    hex[..12].to_string()
}

// ─────────────────────────────────────────────────────────────────────────────
// 记录与提示
// ─────────────────────────────────────────────────────────────────────────────

/// 一回合一条的遥测记录。字段全部是扁平标量，便于 `serde_json` 直出与离线聚合。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnTelemetry {
    pub session_id: String,
    /// [`workspace_hash`] 的产物（12 位十六进制）。
    pub workspace_hash: String,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    pub total_turns: u32,
    /// 本回合第一次成功写文件（`Edit` / `ApplyPatch` / `Write`）时的轮次号。
    pub first_edit_turn: Option<u32>,
    pub read_count: u32,
    pub edit_count: u32,
    pub apply_patch_count: u32,
    pub write_count: u32,
    pub shell_count: u32,
    pub tool_error_count: u32,
    pub no_edit_nudges: u32,
    pub fragmented_edit_nudges: u32,
    pub cache_read_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub user_interrupted: bool,
}

/// 同一文件连续单点 `Edit` 达到阈值的即时信号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentedEditHint {
    /// 被反复单点编辑的文件（取自工具入参，可能为空字符串）。
    pub file: String,
    /// 该文件**连续**单点 `Edit` 的次数（3、6、9 …）。
    pub consecutive: u32,
}

impl FragmentedEditHint {
    /// 一行中文引导（拼进已有 `tool_result` 尾部，不新增消息 / 块）。
    pub fn message(&self) -> String {
        FRAGMENTED_EDIT_NUDGE.replace("{n}", &self.consecutive.to_string())
    }
}

fn is_shell_tool(tool: &str) -> bool {
    matches!(
        tool.to_ascii_lowercase().as_str(),
        "powershell" | "bash" | "shell" | "sh" | "cmd" | "terminal"
    )
}

fn is_write_tool(tool: &str) -> bool {
    matches!(tool, "Edit" | "ApplyPatch" | "Write" | "MultiEdit")
}

// ─────────────────────────────────────────────────────────────────────────────
// 内存采集器
// ─────────────────────────────────────────────────────────────────────────────

/// 零开销内存采集器：只有整数自增与一个「当前连续单点 Edit」槽位，没有分配预算之外的东西。
#[derive(Debug, Clone)]
pub struct TelemetryCollector {
    session_id: String,
    workspace_hash: String,
    started_at_ms: u64,
    current_turn: u32,
    total_turns: u32,
    first_edit_turn: Option<u32>,
    read_count: u32,
    edit_count: u32,
    apply_patch_count: u32,
    write_count: u32,
    shell_count: u32,
    tool_error_count: u32,
    no_edit_nudges: u32,
    fragmented_edit_nudges: u32,
    cache_read_tokens: u64,
    input_tokens: u64,
    output_tokens: u64,
    /// `Some((file, consecutive))` = 当前正在累积的「同一文件连续单点 Edit」。
    edit_streak: Option<(String, u32)>,
}

impl TelemetryCollector {
    pub fn new(session_id: impl Into<String>, cwd: &Path) -> Self {
        Self {
            session_id: session_id.into(),
            workspace_hash: workspace_hash(cwd),
            started_at_ms: now_ms(),
            current_turn: 0,
            total_turns: 0,
            first_edit_turn: None,
            read_count: 0,
            edit_count: 0,
            apply_patch_count: 0,
            write_count: 0,
            shell_count: 0,
            tool_error_count: 0,
            no_edit_nudges: 0,
            fragmented_edit_nudges: 0,
            cache_read_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            edit_streak: None,
        }
    }

    /// 轮次开始。`turn` 是本回合内的轮次号（0 起）。`total_turns` 记「见过的最大轮次 + 1」。
    pub fn on_turn_start(&mut self, turn: u32) {
        self.current_turn = turn;
        self.total_turns = self.total_turns.max(turn.saturating_add(1));
    }

    /// 记一次工具调用。
    ///
    /// - 按工具名累加 `read_count` / `edit_count` / `apply_patch_count` / `write_count` /
    ///   `shell_count`，`is_error` 累加 `tool_error_count`。
    /// - 成功的写类工具记下 `first_edit_turn`（首次写操作轮次）。
    /// - 跟踪同一文件**连续**单点 `Edit`：达到 [`FRAGMENTED_EDIT_THRESHOLD`] 的次数（3、6、9…）
    ///   返回 `Some(FragmentedEditHint)`。`ApplyPatch` 或切到别的文件都重置该计数；
    ///   其它工具（`Read` 等）不重置——「读一眼再单点改」仍然是碎步。
    pub fn on_tool_call(
        &mut self,
        turn: u32,
        tool_name: &str,
        target_file: Option<&str>,
        is_error: bool,
    ) -> Option<FragmentedEditHint> {
        self.on_turn_start(turn);
        if is_error {
            self.tool_error_count = self.tool_error_count.saturating_add(1);
        }
        match tool_name {
            "Read" | "NotebookRead" | "Glob" | "Grep" | "ListDir" => {
                self.read_count = self.read_count.saturating_add(1);
            }
            "Edit" | "MultiEdit" => {
                self.edit_count = self.edit_count.saturating_add(1);
            }
            "ApplyPatch" => {
                self.apply_patch_count = self.apply_patch_count.saturating_add(1);
            }
            "Write" => {
                self.write_count = self.write_count.saturating_add(1);
            }
            other if is_shell_tool(other) => {
                self.shell_count = self.shell_count.saturating_add(1);
            }
            _ => {}
        }
        if is_write_tool(tool_name) && !is_error && self.first_edit_turn.is_none() {
            self.first_edit_turn = Some(turn);
        }

        // ── 防碎步：同一文件连续单点 Edit ──
        if tool_name == "ApplyPatch" {
            // 合批写入已发生 ⇒ 之前的碎步序列结算完毕。
            self.edit_streak = None;
            return None;
        }
        if tool_name != "Edit" {
            // 其它工具既不推进也不重置（`Write` 也不是「单点 Edit」）。
            return None;
        }
        let file = target_file.unwrap_or("").to_string();
        let consecutive = match &self.edit_streak {
            Some((tracked, n)) if *tracked == file => n.saturating_add(1),
            // 换了文件 ⇒ 重新开一条序列。
            _ => 1,
        };
        self.edit_streak = Some((file.clone(), consecutive));
        if consecutive >= FRAGMENTED_EDIT_THRESHOLD && consecutive % FRAGMENTED_EDIT_THRESHOLD == 0 {
            self.fragmented_edit_nudges = self.fragmented_edit_nudges.saturating_add(1);
            return Some(FragmentedEditHint { file, consecutive });
        }
        None
    }

    /// 记一次「只读漂移」提醒（`no_edit_nudge`）。
    pub fn on_no_edit_nudge(&mut self) {
        self.no_edit_nudges = self.no_edit_nudges.saturating_add(1);
    }

    /// 记一次模型往返的用量样本（绝对值，直接累加）。
    pub fn on_usage(&mut self, in_tok: u64, cache_read_tok: u64, out_tok: u64) {
        self.input_tokens = self.input_tokens.saturating_add(in_tok);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(cache_read_tok);
        self.output_tokens = self.output_tokens.saturating_add(out_tok);
    }

    /// 收口：产出回合记录。**不清空计数器**（采集器可复用，中途快照也读得通）。
    pub fn finish(&self, elapsed_ms: u64, user_interrupted: bool) -> TurnTelemetry {
        TurnTelemetry {
            session_id: self.session_id.clone(),
            workspace_hash: self.workspace_hash.clone(),
            started_at_ms: self.started_at_ms,
            elapsed_ms,
            total_turns: self.total_turns,
            first_edit_turn: self.first_edit_turn,
            read_count: self.read_count,
            edit_count: self.edit_count,
            apply_patch_count: self.apply_patch_count,
            write_count: self.write_count,
            shell_count: self.shell_count,
            tool_error_count: self.tool_error_count,
            no_edit_nudges: self.no_edit_nudges,
            fragmented_edit_nudges: self.fragmented_edit_nudges,
            cache_read_tokens: self.cache_read_tokens,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            user_interrupted,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 落盘（有界轮转）
// ─────────────────────────────────────────────────────────────────────────────

/// `<data_root>/cache/agent-telemetry.jsonl`。
pub fn telemetry_path(data_root: &Path) -> PathBuf {
    data_root.join(TELEMETRY_REL_PATH)
}

/// 超过 [`TELEMETRY_ROTATE_BYTES`] 时裁剪保留最新一半（按整行对齐）。
///
/// 返回被裁掉后文件的新长度；任何错误都让调用方继续照常追加（写日志不能反噬主流程）。
fn rotate_if_needed(path: &Path, incoming: u64) -> io::Result<()> {
    let len = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(_) => return Ok(()),
    };
    if len.saturating_add(incoming) <= TELEMETRY_ROTATE_BYTES {
        return Ok(());
    }
    let bytes = fs::read(path)?;
    let half = bytes.len() / 2;
    // 从中间往后找第一个换行 ⇒ 保留下来的是**完整的 JSON 行**，不产生半截记录。
    let start = match bytes[half..].iter().position(|b| *b == b'\n') {
        Some(off) => half + off + 1,
        None => bytes.len(),
    };
    fs::write(path, &bytes[start..])
}

/// 追加一条记录到 `<data_root>/cache/agent-telemetry.jsonl`。
///
/// 调用方**必须**丢弃错误（静默降级）：遥测永远不是 Agent 能否继续的理由。
pub fn append_telemetry(data_root: &Path, record: &TurnTelemetry) -> io::Result<PathBuf> {
    let path = telemetry_path(data_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(record)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    line.push('\n');
    // 轮转失败（只读 / 被占用）不该连累追加：先尽力轮转，结果忽略。
    let _ = rotate_if_needed(&path, line.len() as u64);
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(line.as_bytes())?;
    Ok(path)
}

// ─────────────────────────────────────────────────────────────────────────────
// 只读聚合
// ─────────────────────────────────────────────────────────────────────────────

/// 最近若干条遥测的聚合快照（离线反思 / 认知演进的读入口）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySummary {
    pub records: usize,
    pub total_turns: u64,
    pub total_elapsed_ms: u64,
    pub total_read_count: u64,
    pub total_edit_count: u64,
    pub total_apply_patch_count: u64,
    pub total_write_count: u64,
    pub total_shell_count: u64,
    pub total_tool_error_count: u64,
    pub total_no_edit_nudges: u64,
    pub total_fragmented_edit_nudges: u64,
    pub total_cache_read_tokens: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub interrupted_turns: u64,
    /// 本回合从头到尾没写过文件的记录数。
    pub turns_without_first_edit: u64,
    /// 触发过防碎步提醒的记录数。
    pub fragment_nudge_records: u64,
    /// 首次写操作轮次的平均值（没有样本时 `None`）。
    pub avg_first_edit_turn: Option<f64>,
}

/// 读 `<data_root>/cache/agent-telemetry.jsonl` 的**最近 `limit` 条**并聚合。
///
/// `limit == 0` 表示不设上限；文件不存在 / 有坏行时返回已有部分的聚合（不 panic、不报错）。
pub fn summarize_recent_telemetry(data_root: &Path, limit: usize) -> TelemetrySummary {
    let path = telemetry_path(data_root);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => return TelemetrySummary::default(),
    };
    let mut records: Vec<TurnTelemetry> = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<TurnTelemetry>(line).ok())
        .collect();
    if limit > 0 && records.len() > limit {
        records.drain(..records.len() - limit);
    }
    let mut summary = TelemetrySummary {
        records: records.len(),
        ..TelemetrySummary::default()
    };
    let mut first_edit_total: u64 = 0;
    let mut first_edit_samples: u64 = 0;
    for r in &records {
        summary.total_turns += u64::from(r.total_turns);
        summary.total_elapsed_ms += r.elapsed_ms;
        summary.total_read_count += u64::from(r.read_count);
        summary.total_edit_count += u64::from(r.edit_count);
        summary.total_apply_patch_count += u64::from(r.apply_patch_count);
        summary.total_write_count += u64::from(r.write_count);
        summary.total_shell_count += u64::from(r.shell_count);
        summary.total_tool_error_count += u64::from(r.tool_error_count);
        summary.total_no_edit_nudges += u64::from(r.no_edit_nudges);
        summary.total_fragmented_edit_nudges += u64::from(r.fragmented_edit_nudges);
        summary.total_cache_read_tokens += r.cache_read_tokens;
        summary.total_input_tokens += r.input_tokens;
        summary.total_output_tokens += r.output_tokens;
        if r.user_interrupted {
            summary.interrupted_turns += 1;
        }
        if r.fragmented_edit_nudges > 0 {
            summary.fragment_nudge_records += 1;
        }
        match r.first_edit_turn {
            Some(turn) => {
                first_edit_total += u64::from(turn);
                first_edit_samples += 1;
            }
            None => summary.turns_without_first_edit += 1,
        }
    }
    if first_edit_samples > 0 {
        summary.avg_first_edit_turn = Some(first_edit_total as f64 / first_edit_samples as f64);
    }
    summary
}

// ─────────────────────────────────────────────────────────────────────────────
// 单元测试
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-telemetry-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn workspace_hash_is_stable_and_12_hex_chars() {
        let a = workspace_hash(Path::new("D:\\cc\\lunac-master"));
        let b = workspace_hash(Path::new("d:/cc/lunac-master/"));
        assert_eq!(a, b, "分隔符与大小写不该影响工作区指纹");
        assert_eq!(a.len(), 12);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, workspace_hash(Path::new("D:\\cc\\other")));
    }

    #[test]
    fn first_edit_turn_is_recorded_once() {
        let mut c = TelemetryCollector::new("sess-1", Path::new("D:\\ws"));
        c.on_turn_start(0);
        assert!(c.on_tool_call(0, "Read", Some("a.rs"), false).is_none());
        assert_eq!(c.finish(1, false).first_edit_turn, None);
        // 第 2 轮第一次写出文件。
        assert!(c.on_tool_call(2, "ApplyPatch", Some("a.rs"), false).is_none());
        assert!(c.on_tool_call(3, "Edit", Some("b.rs"), false).is_none());
        let rec = c.finish(100, false);
        assert_eq!(rec.first_edit_turn, Some(2), "只记第一次写操作");
        assert_eq!(rec.read_count, 1);
        assert_eq!(rec.apply_patch_count, 1);
        assert_eq!(rec.edit_count, 1);
        assert_eq!(rec.total_turns, 4, "见过最大轮次 3 ⇒ 4 轮");
        // 失败的写工具不算「写过了」。
        let mut c2 = TelemetryCollector::new("sess-2", Path::new("D:\\ws"));
        assert!(c2.on_tool_call(1, "Write", Some("x.rs"), true).is_none());
        assert_eq!(c2.finish(10, false).first_edit_turn, None);
    }

    #[test]
    fn three_consecutive_edits_on_one_file_nudge_then_every_third() {
        let mut c = TelemetryCollector::new("sess", Path::new("D:\\ws"));
        assert!(c.on_tool_call(0, "Edit", Some("src/a.rs"), false).is_none());
        assert!(c.on_tool_call(1, "Edit", Some("src/a.rs"), false).is_none());
        // 中途读一次不重置：仍是同一文件的碎步。
        assert!(c.on_tool_call(2, "Read", Some("src/a.rs"), false).is_none());
        let hint = c
            .on_tool_call(3, "Edit", Some("src/a.rs"), false)
            .expect("第 3 次单点 Edit 必须给提示");
        assert_eq!(hint.file, "src/a.rs");
        assert_eq!(hint.consecutive, 3);
        assert_eq!(
            hint.message(),
            "[harness] 同一文件已连续 3 次单点 Edit，建议改用 ApplyPatch 一次合批修改以减少往返轮次。"
        );
        // 4、5 次不再提示；第 6 次再提示一次。
        assert!(c.on_tool_call(4, "Edit", Some("src/a.rs"), false).is_none());
        assert!(c.on_tool_call(5, "Edit", Some("src/a.rs"), false).is_none());
        let hint6 = c
            .on_tool_call(6, "Edit", Some("src/a.rs"), false)
            .expect("第 6 次再提示");
        assert_eq!(hint6.consecutive, 6);
        let rec = c.finish(50, false);
        assert_eq!(rec.fragmented_edit_nudges, 2);
        assert_eq!(rec.edit_count, 6);
    }

    #[test]
    fn apply_patch_or_switching_file_resets_the_streak() {
        let mut c = TelemetryCollector::new("sess", Path::new("D:\\ws"));
        c.on_tool_call(0, "Edit", Some("a.rs"), false);
        c.on_tool_call(1, "Edit", Some("a.rs"), false);
        // 合批写入 ⇒ 序列结算。
        assert!(c.on_tool_call(2, "ApplyPatch", Some("a.rs"), false).is_none());
        assert!(c.on_tool_call(3, "Edit", Some("a.rs"), false).is_none());
        assert!(c.on_tool_call(4, "Edit", Some("a.rs"), false).is_none());
        let hint = c
            .on_tool_call(5, "Edit", Some("a.rs"), false)
            .expect("ApplyPatch 之后重新从 1 数到 3");
        assert_eq!(hint.consecutive, 3);
        // 切到别的文件 ⇒ 重新计数（新文件只算 1）。
        assert!(c.on_tool_call(6, "Edit", Some("b.rs"), false).is_none());
        assert!(c.on_tool_call(7, "Edit", Some("b.rs"), false).is_none());
        let hint_b = c
            .on_tool_call(8, "Edit", Some("b.rs"), false)
            .expect("b.rs 自己数到 3");
        assert_eq!(hint_b.file, "b.rs");
        assert_eq!(hint_b.consecutive, 3);
        // 无目标文件的 Edit 也不 panic，按空文件名单列一条序列。
        assert!(c.on_tool_call(9, "Edit", None, false).is_none());
        assert_eq!(c.finish(1, false).fragmented_edit_nudges, 2);
    }

    #[test]
    fn error_usage_and_no_edit_counters_round_trip() {
        let mut c = TelemetryCollector::new("sess", Path::new("D:\\ws"));
        c.on_turn_start(0);
        c.on_tool_call(0, "PowerShell", None, true);
        c.on_tool_call(1, "Bash", None, false);
        c.on_no_edit_nudge();
        c.on_no_edit_nudge();
        c.on_usage(1200, 800, 300);
        c.on_usage(100, 50, 25);
        let rec = c.finish(4242, true);
        assert_eq!(rec.shell_count, 2);
        assert_eq!(rec.tool_error_count, 1);
        assert_eq!(rec.no_edit_nudges, 2);
        assert_eq!(rec.input_tokens, 1300);
        assert_eq!(rec.cache_read_tokens, 850);
        assert_eq!(rec.output_tokens, 325);
        assert!(rec.user_interrupted);
        assert_eq!(rec.elapsed_ms, 4242);
        assert_eq!(rec.session_id, "sess");
        assert_eq!(rec.workspace_hash.len(), 12);
        assert!(rec.started_at_ms > 0);
    }

    #[test]
    fn append_telemetry_writes_jsonl_and_summary_reads_it_back() {
        let root = temp_root("jsonl");
        let mut c = TelemetryCollector::new("sess-a", Path::new("D:\\ws"));
        c.on_tool_call(0, "Read", Some("a.rs"), false);
        c.on_tool_call(1, "Edit", Some("a.rs"), false);
        c.on_tool_call(2, "Edit", Some("a.rs"), false);
        c.on_tool_call(3, "Edit", Some("a.rs"), false);
        c.on_usage(1000, 600, 200);
        let first = c.finish(1500, false);
        let path = append_telemetry(&root, &first).expect("落盘成功");
        assert_eq!(path.file_name().and_then(|n| n.to_str()), Some("agent-telemetry.jsonl"));
        assert_eq!(
            path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()),
            Some("cache")
        );
        assert!(path.exists(), "落盘后文件真的存在");

        let mut c2 = TelemetryCollector::new("sess-b", Path::new("D:\\ws"));
        c2.on_tool_call(0, "Read", Some("a.rs"), false);
        let second = c2.finish(500, true);
        append_telemetry(&root, &second).expect("第二条落盘成功");

        let body = fs::read_to_string(&path).expect("读回");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2, "一条记录一行 JSON");
        let parsed: TurnTelemetry = serde_json::from_str(lines[0]).expect("首行可反序列化");
        assert_eq!(parsed.session_id, "sess-a");
        assert_eq!(parsed.edit_count, 3);
        assert_eq!(parsed.fragmented_edit_nudges, 1);
        assert_eq!(parsed.first_edit_turn, Some(1));

        let summary = summarize_recent_telemetry(&root, 0);
        assert_eq!(summary.records, 2);
        assert_eq!(summary.total_edit_count, 3);
        assert_eq!(summary.total_read_count, 2);
        assert_eq!(summary.total_fragmented_edit_nudges, 1);
        assert_eq!(summary.fragment_nudge_records, 1);
        assert_eq!(summary.total_elapsed_ms, 2000);
        assert_eq!(summary.interrupted_turns, 1);
        assert_eq!(summary.turns_without_first_edit, 1);
        assert_eq!(summary.avg_first_edit_turn, Some(1.0));
        assert_eq!(summary.total_input_tokens, 1000);
        assert_eq!(summary.total_cache_read_tokens, 600);
        assert_eq!(summary.total_output_tokens, 200);

        // `limit` 取最近 N 条（最近一条没有编辑）。
        let recent = summarize_recent_telemetry(&root, 1);
        assert_eq!(recent.records, 1);
        assert_eq!(recent.total_edit_count, 0);
        assert_eq!(recent.interrupted_turns, 1);

        // 不存在的目录 ⇒ 空聚合，不报错。
        let missing = summarize_recent_telemetry(&temp_root("jsonl-missing"), 5);
        assert_eq!(missing, TelemetrySummary::default());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn oversized_file_rotates_and_keeps_the_newest_half() {
        let root = temp_root("rotate");
        let path = telemetry_path(&root);
        fs::create_dir_all(path.parent().expect("cache 目录")).expect("建 cache");
        // 预置 ~2.4 MB 的记录（每行约 1.2 KB），已超过 2 MB 上限。
        let mut seeded = String::new();
        let mut i = 0u32;
        while (seeded.len() as u64) < TELEMETRY_ROTATE_BYTES + 400 * 1024 {
            let rec = TurnTelemetry {
                session_id: format!("seed-{i}"),
                workspace_hash: "0123456789ab".to_string(),
                first_edit_turn: Some(i),
                edit_count: i,
                ..TurnTelemetry::default()
            };
            seeded.push_str(&serde_json::to_string(&rec).expect("序列化"));
            seeded.push('\n');
            i += 1;
        }
        fs::write(&path, &seeded).expect("写种子文件");
        assert!(fs::metadata(&path).expect("meta").len() > TELEMETRY_ROTATE_BYTES);

        let marker = TurnTelemetry {
            session_id: "newest".to_string(),
            workspace_hash: "0123456789ab".to_string(),
            ..TurnTelemetry::default()
        };
        append_telemetry(&root, &marker).expect("追加成功");

        let size = fs::metadata(&path).expect("meta").len();
        assert!(
            size <= TELEMETRY_ROTATE_BYTES,
            "轮转后必须回落到上限内，实际 {size}"
        );
        assert!(
            size > TELEMETRY_ROTATE_BYTES / 4,
            "既不能无限膨胀，也不能把数据全扔了，实际 {size}"
        );
        // 内容必须是完整 JSON 行，且最新记录在尾部。
        let body = fs::read_to_string(&path).expect("读回");
        let lines: Vec<&str> = body.lines().collect();
        assert!(lines.len() > 10, "保留了最新一半的行");
        for line in &lines {
            serde_json::from_str::<TurnTelemetry>(line).expect("轮转后没有半截行");
        }
        let last: TurnTelemetry =
            serde_json::from_str(lines[lines.len() - 1]).expect("末行可解析");
        assert_eq!(last.session_id, "newest");
        // 头部是较新的种子（旧的已被裁掉）。
        let first: TurnTelemetry = serde_json::from_str(lines[0]).expect("首行可解析");
        assert_ne!(first.session_id, "seed-0");
        let _ = fs::remove_dir_all(&root);
    }
}
