//! M3：父子 Subagent 异步编排与事件驱动唤醒。
//!
//! 设计要点（docs/BACKEND-EVOLUTION-ROADMAP.md §M3）：
//!   · **硬护栏**：`MAX_DEPTH = 1`、每父会话 `MAX_CONCURRENT_CHILDREN = 3`、
//!     默认超时 180s、摘要截断 `<= 4000` 字符、超时 / 父会话停止 / 删除时按进程树级联强杀。
//!   · **零轮询**：子进程退出靠阻塞读 stdout 管道 + `Child::wait()`；超时靠
//!     `Condvar::wait_timeout` 等每子进程的完成标志。没有 `sleep` 轮询循环。
//!   · **零黑框**：所有 Windows 辅助进程（`taskkill`）与子代理都带
//!     `CREATE_NO_WINDOW`（`0x0800_0000`）。
//!   · **可观测**：每次状态迁移追加一行 JSONL 到
//!     `<root>/logs/subagent-trace.jsonl`，并通过 `metrics()` 暴露计数。
//!
//! 父会话的事件队列由 [`SubagentRegistry::drain_parent_events`] 排空；daemon 的
//! `GET /api/agent/subagents/events` 直接消费它。

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::worktree::{
    MergeReport, WorktreeHandle, WorktreeManager, WorktreeMetricsSnapshot,
};

/// M9：子代理工作区模式在 `subagent` 侧的公开入口。
///
/// 定义只有一份（[`crate::worktree::WorkspaceMode`]）；这里 re-export 是为了让
/// daemon / 宿主不必同时依赖两个模块路径。
pub use crate::worktree::WorkspaceMode;

/// 最大嵌套深度：子代理**不能再派子代理**（工具面里已移除 `Agent`）。
pub const MAX_DEPTH: u32 = 1;
/// 每个父会话同时存活的子代理上限。
pub const MAX_CONCURRENT_CHILDREN: usize = 3;
/// 子代理默认超时（秒）。
pub const DEFAULT_TIMEOUT_SECS: u64 = 180;
/// 推送给父会话的摘要上限（字符数，UTF-8 安全）。
pub const MAX_SUMMARY_CHARS: usize = 4000;

/// Windows `CREATE_NO_WINDOW`：GUI 宿主下不闪控制台窗口。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 子代理生命周期状态（JSON `snake_case`）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubagentState {
    Running,
    Completed,
    Failed,
    Timeout,
    Killed,
}

/// 子代理能力档位（JSON `snake_case`）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubagentProfile {
    /// 只读调研：不允许改盘 / 执行副作用命令。
    ReadonlyResearch,
    /// 编码工人：可读写工作区。
    #[default]
    CodingWorker,
}

/// 派生子代理的请求（JSON `camelCase`）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSpawnRequest {
    #[serde(default)]
    pub parent_session_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub profile: SubagentProfile,
    #[serde(default)]
    pub workdir: Option<String>,
    /// M9：`inherit`（默认，共享父工作目录）或 `worktree`（独立物理隔离副本）。
    #[serde(default)]
    pub workspace_mode: WorkspaceMode,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub budget_tokens: Option<u64>,
    /// 当前会话已有的嵌套深度；父会话 = 0，子代理内部 = 1。
    #[serde(default)]
    pub depth: u32,
    #[serde(default)]
    pub model_override: Option<String>,
}

/// 一个子代理的完整状态快照（JSON `camelCase`）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRecord {
    pub child_id: String,
    pub parent_session_id: String,
    pub role: String,
    pub profile: SubagentProfile,
    pub workspace_mode: WorkspaceMode,
    pub pid: u32,
    pub state: SubagentState,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
    pub elapsed_ms: u64,
    pub timeout_secs: u64,
    pub budget_tokens: u64,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub error: String,
    /// M9：`workspace_mode = worktree` 时的隔离副本绝对路径；否则为空串。
    pub worktree_path: String,
}

/// 编排层指标（JSON `camelCase`）。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMetrics {
    pub active_count: usize,
    pub total_spawned: u64,
    pub completed_count: u64,
    pub failed_count: u64,
    pub timeout_count: u64,
    pub killed_count: u64,
    pub max_concurrent_observed: usize,
    pub children: Vec<SubagentRecord>,
}

/// 推送给父会话的终态事件（JSON `camelCase`）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEvent {
    pub event_type: String,
    pub ts_ms: u64,
    pub parent_session_id: String,
    pub child_id: String,
    pub role: String,
    pub pid: u32,
    pub state: SubagentState,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub error: String,
}

/// 每个子进程内部共享的完成信号（超时线程与 watcher 线程的会合点）。
struct ChildShared {
    done: Mutex<bool>,
    done_cv: Condvar,
    /// 终态只允许一个线程认领（watcher / timeout / kill 三选一）。
    finished: AtomicBool,
}

struct ChildEntry {
    record: SubagentRecord,
    shared: Arc<ChildShared>,
}

#[derive(Default)]
struct RegistryInner {
    children: BTreeMap<String, ChildEntry>,
    events: BTreeMap<String, Vec<SubagentEvent>>,
    /// M9：每个 worktree 子代理的隔离副本句柄（终态收口时合并 / 清理）。
    worktrees: BTreeMap<String, WorktreeHandle>,
    /// M9：同一注册表共享的 worktree 管理器（root 固定，base 由请求的 workdir 派生）。
    worktree_manager: Option<WorktreeManager>,
    total_spawned: u64,
    completed_count: u64,
    failed_count: u64,
    timeout_count: u64,
    killed_count: u64,
    max_concurrent_observed: usize,
    peak_by_parent: BTreeMap<String, usize>,
}

/// 受控子代理注册表。
///
/// 全局单例见 [`global`]；单测可以 `SubagentRegistry::new()` 构造隔离实例，
/// 避免测试之间共享子进程与计数。
pub struct SubagentRegistry {
    core: Arc<RegistryCore>,
}

struct RegistryCore {
    inner: Mutex<RegistryInner>,
    events_cv: Condvar,
}

impl Default for SubagentRegistry {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL: OnceLock<SubagentRegistry> = OnceLock::new();
static NEXT_CHILD_SEQ: AtomicU64 = AtomicU64::new(1);

/// 全局注册表（daemon 路由与父会话共用的唯一实例）。
pub fn global() -> &'static SubagentRegistry {
    GLOBAL.get_or_init(SubagentRegistry::new)
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 安全截断到 [`MAX_SUMMARY_CHARS`] 个字符（按 `char`，绝不切坏 UTF-8）。
fn truncate_summary(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(MAX_SUMMARY_CHARS).collect();
    if chars.next().is_some() {
        // 超出上限：保留 3999 个字符 + 省略号，总长仍 <= 4000。
        out.pop();
        out.push('…');
    }
    out
}

/// 递归深度护栏；`LUNAC_SUBAGENT_DEPTH` 用于宿主进程被 agent 反向拉起时兜底。
fn check_depth(req: &SubagentSpawnRequest) -> Result<(), String> {
    if req.depth >= MAX_DEPTH || env_depth_reached() {
        return Err(format!(
            "max subagent recursion depth ({MAX_DEPTH}) reached"
        ));
    }
    Ok(())
}

fn env_depth_reached() -> bool {
    std::env::var("LUNAC_SUBAGENT_DEPTH")
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .map(|depth| depth >= MAX_DEPTH)
        .unwrap_or(false)
}

fn event_type_for(state: SubagentState) -> &'static str {
    match state {
        SubagentState::Running => "subagent_spawn",
        SubagentState::Completed | SubagentState::Failed => "subagent_complete",
        SubagentState::Timeout => "subagent_timeout",
        SubagentState::Killed => "subagent_killed",
    }
}

/// 追加一行状态机轨迹到 `<root>/logs/subagent-trace.jsonl`。
///
/// 失败只忽略：可观测性不能反过来把 spawn 弄失败。
fn append_trace(root: &Path, event_type: &str, record: &SubagentRecord) {
    let dir = crate::paths::logs_dir(root);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("subagent-trace.jsonl");
    let line = serde_json::json!({
        "type": event_type,
        "tsMs": now_millis(),
        "childId": record.child_id,
        "parentSessionId": record.parent_session_id,
        "role": record.role,
        "profile": record.profile,
        "workspaceMode": record.workspace_mode,
        "worktreePath": record.worktree_path,
        "pid": record.pid,
        "state": record.state,
        "elapsedMs": record.elapsed_ms,
        "timeoutSecs": record.timeout_secs,
        "budgetTokens": record.budget_tokens,
        "exitCode": record.exit_code,
        "summary": record.summary,
        "error": record.error,
    })
    .to_string();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// M9：把一次 worktree 合并结果追加到 `logs/subagent-trace.jsonl`。
///
/// 冲突正文只记 path / reason / sha 与（有界截断的）标记数，绝不把整份文件灌进日志。
fn append_worktree_trace(root: &Path, report: &MergeReport) {
    let dir = crate::paths::logs_dir(root);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("subagent-trace.jsonl");
    let conflicts: Vec<serde_json::Value> = report
        .conflicts
        .iter()
        .map(|conflict| {
            serde_json::json!({
                "path": conflict.path,
                "reason": conflict.reason,
                "baseSha256": conflict.base_sha256,
                "oursSha256": conflict.ours_sha256,
                "theirsSha256": conflict.theirs_sha256,
            })
        })
        .collect();
    let line = serde_json::json!({
        "type": "worktree_merge",
        "tsMs": now_millis(),
        "childId": report.child_id,
        "worktreePath": report.worktree_path,
        "ok": report.ok,
        "appliedFiles": report.applied_files,
        "conflicts": conflicts,
        "elapsedMs": report.elapsed_ms,
        "error": report.error,
    })
    .to_string();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// 进程树强杀：Windows 用 `taskkill /PID <pid> /T /F`（带 `CREATE_NO_WINDOW`）。
///
/// `taskkill` 负责整棵进程树（agent.exe 自己又拉起工具子进程时不会留下孤儿）；
/// 之后用 `WaitForSingleObject` 阻塞等它真的消失，避免「接口返回了进程还在」。
fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // CREATE_NO_WINDOW：GUI 宿主下强杀子代理不许闪黑框。
        cmd.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.status();
        // `taskkill /T` 收整棵树；若根进程仍赖着，再用 TerminateProcess 兜底强杀。
        if !winproc::wait_dead(pid, 1500) {
            winproc::terminate(pid);
            let _ = winproc::wait_dead(pid, 1500);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 终态收口：更新记录、计数、父会话事件与 JSONL 轨迹。
///
/// 由 watcher / timeout / kill 三处调用，但 `ChildShared::finished` 保证只收口一次；
/// 这里再检查 `record.state == Running` 作为第二道保险。
fn finalize(
    core: &RegistryCore,
    root: &Path,
    child_id: &str,
    state: SubagentState,
    summary: String,
    error: String,
    exit_code: Option<i32>,
) {
    let (record, signal, worktree) = {
        let mut guard = match core.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(entry) = guard.children.get_mut(child_id) else {
            return;
        };
        if entry.record.state != SubagentState::Running {
            return;
        }
        let finished_at = now_millis();
        entry.record.state = state;
        entry.record.finished_at_ms = finished_at;
        entry.record.elapsed_ms = finished_at.saturating_sub(entry.record.started_at_ms);
        entry.record.exit_code = exit_code;
        entry.record.summary = truncate_summary(&summary);
        entry.record.error = error;
        let record = entry.record.clone();
        let signal = Arc::clone(&entry.shared);
        // M9：worktree 句柄在锁内摘除，真正的合并 / 清理放到锁外（git 子进程很慢）。
        let worktree = guard.worktrees.remove(child_id);
        // 到这里 `entry` 的可变借用已结束，可以安全更新其它字段。
        match state {
            SubagentState::Completed => guard.completed_count += 1,
            SubagentState::Failed => guard.failed_count += 1,
            SubagentState::Timeout => guard.timeout_count += 1,
            SubagentState::Killed => guard.killed_count += 1,
            SubagentState::Running => {}
        }
        let event = SubagentEvent {
            event_type: event_type_for(state).to_string(),
            ts_ms: finished_at,
            parent_session_id: record.parent_session_id.clone(),
            child_id: record.child_id.clone(),
            role: record.role.clone(),
            pid: record.pid,
            state,
            elapsed_ms: record.elapsed_ms,
            exit_code: record.exit_code,
            summary: record.summary.clone(),
            error: record.error.clone(),
        };
        guard
            .events
            .entry(record.parent_session_id.clone())
            .or_default()
            .push(event);
        (record, signal, worktree)
    };

    // M9：完成态先做冲突感知合并；无冲突才自动清理。冲突副本留给父代理消解，
    // 由 `reclaim_orphan_worktrees` 在确认后回收（绝不静默覆盖主工作区）。
    //
    // 注意：这段必须在 `done` / `events_cv` 通知之前完成 —— 父会话收到 Completed
    // 事件时，worktree 目录与主工作区合并结果应已经是最终状态。
    if let Some(worktree) = worktree {
        if state == SubagentState::Completed {
            let report = worktree.merge_to_main();
            append_worktree_trace(root, &report);
            if report.ok {
                let _ = worktree.cleanup();
            } else {
                worktree.detach();
            }
        } else {
            let _ = worktree.cleanup();
        }
    }
    // 先放注册表锁，再锁每子进程的 done（避免锁序反转）。
    if let Ok(mut done) = signal.done.lock() {
        *done = true;
    }
    signal.done_cv.notify_all();
    core.events_cv.notify_all();
    append_trace(root, event_type_for(state), &record);
}

impl SubagentRegistry {
    /// 构造隔离实例（单测用；生产走 [`global`]）。
    pub fn new() -> Self {
        Self {
            core: Arc::new(RegistryCore {
                inner: Mutex::new(RegistryInner::default()),
                events_cv: Condvar::new(),
            }),
        }
    }

    fn check_capacity(&self, parent_session_id: &str) -> Result<(), String> {
        let guard = match self.core.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let active = guard
            .children
            .values()
            .filter(|entry| {
                entry.record.parent_session_id == parent_session_id
                    && entry.record.state == SubagentState::Running
            })
            .count();
        if active >= MAX_CONCURRENT_CHILDREN {
            return Err(format!(
                "max concurrent subagents ({MAX_CONCURRENT_CHILDREN}) reached for parent session"
            ));
        }
        Ok(())
    }

    /// 派生一个真正的 `agent.exe` 子代理。
    pub fn spawn_agent(
        &self,
        root: &Path,
        req: SubagentSpawnRequest,
    ) -> Result<SubagentRecord, String> {
        // 深度护栏最先判：没有 agent.exe / 配置也必须是「深度拒绝」而不是别的错误。
        check_depth(&req)?;

        let override_bin = std::env::var("LUNAC_AGENT_BIN")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let spec = crate::agent::launch_spec(root).ok();
        // R1（2026-12-09）：`LUNAC_AGENT_BIN` 显式覆盖仍指向独立 `agent.exe`；
        // 否则复用 `launch_spec` 的单文件多模式解析（daemon 自身 + `--agent`）。
        let (exe, self_agent) = match override_bin {
            Some(bin) => (bin, false),
            None => match &spec {
                Some(spec) => (spec.exe.clone(), spec.self_agent),
                None => {
                    let target = crate::agent::resolve_agent_spawn(root).ok_or_else(|| {
                        "找不到 agent.exe（先运行 scripts\\build-core.ps1 构建，或设置 LUNAC_AGENT_BIN）"
                            .to_string()
                    })?;
                    (target.exe, target.self_mode)
                }
            },
        };

        let mut cmd = Command::new(&exe);
        // R1（2026-12-09）：仍然是**独立 OS 子进程**；`--agent` 只是让同一份二进制
        // 进入 agent 模式，Job Object 强杀 / OOM 隔离 / 进程树清理完全不变。
        if self_agent {
            cmd.arg("--agent");
        }
        cmd.args([
            "--print",
            "--dangerously-skip-permissions",
            "--output-format",
            "stream-json",
        ]);
        if req.profile == SubagentProfile::ReadonlyResearch {
            // 只读调研：即使模型想动手，也把这些工具从请求体里彻底摘掉。
            cmd.args(["--permission-mode", "plan", "--disallowedTools"]);
            cmd.args([
                "Write",
                "Edit",
                "ApplyPatch",
                "NotebookEdit",
                "Cmd",
                "PowerShell",
                "SandboxExec",
                "Agent",
                "CronCreate",
                "CronDelete",
                "TaskEnqueue",
            ]);
        }
        if let Some(spec) = &spec {
            cmd.current_dir(&spec.workdir);
            for (key, value) in &spec.env {
                cmd.env(key, value);
            }
        } else {
            cmd.current_dir(root);
        }
        if let Some(workdir) = req.workdir.as_deref().map(str::trim) {
            if !workdir.is_empty() {
                cmd.current_dir(workdir);
            }
        }
        if let Some(model) = req.model_override.as_deref().map(str::trim) {
            if !model.is_empty() {
                cmd.env("LUNAC_AGENT_MODEL", model);
            }
        }
        self.spawn_command(root, req, cmd)
    }

    /// 可测试的派生入口：调用方给出完整 [`Command`]（快速确定性子进程），
    /// 仍经过全部护栏、事件、超时与级联强杀逻辑。
    pub fn spawn_command(
        &self,
        root: &Path,
        req: SubagentSpawnRequest,
        mut cmd: Command,
    ) -> Result<SubagentRecord, String> {
        check_depth(&req)?;
        if req.parent_session_id.trim().is_empty() {
            return Err("parentSessionId is required".to_string());
        }
        // 容量预检在真正 spawn 前先做一次，避免无谓地拉起进程。
        self.check_capacity(&req.parent_session_id)?;

        let prompt = match req.profile {
            SubagentProfile::ReadonlyResearch => format!(
                "[read-only research subagent] Do not modify files, do not run destructive commands; \
                 report findings and file paths only.\n\n{}",
                req.prompt
            ),
            SubagentProfile::CodingWorker => req.prompt.clone(),
        };
        let timeout_secs = req
            .timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .max(1);
        let budget_tokens = req.budget_tokens.unwrap_or(0);

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 子代理强制带“下一层已是终点”的标记 + 编码工具面；只读档再补只读开关。
        cmd.env("LUNAC_SUBAGENT_DEPTH", "1")
            .env("LUNAC_TOOL_PROFILE", "coding_core")
            .env("LUNAC_ROOT_DIR", root)
            .env("LUNAC_AI_CONFIG", crate::paths::ai_config_path(root))
            .env("LUNAC_LOG_DIR", crate::paths::logs_dir(root));
        if req.profile == SubagentProfile::ReadonlyResearch {
            cmd.env("LUNAC_READONLY", "1");
        }
        if let Some(model) = req.model_override.as_deref().map(str::trim) {
            if !model.is_empty() {
                cmd.env("LUNAC_AGENT_MODEL", model);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW：子代理 / 测试命令都不闪控制台。
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let started_at_ms = now_millis();
        let seq = NEXT_CHILD_SEQ.fetch_add(1, Ordering::Relaxed);
        let child_id = format!("sub-{started_at_ms}-{seq}");
        // M9：写子代理先拿到独立物理副本，再把子进程的 cwd 切进去。只读 / 调研
        // 子代理保持 `inherit`，零拷贝开销。
        let mut worktree_handle = None;
        if req.workspace_mode == WorkspaceMode::Worktree {
            let base = req
                .workdir
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| root.to_path_buf());
            let manager = {
                let mut guard = match self.core.inner.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if guard.worktree_manager.is_none() {
                    guard.worktree_manager = Some(WorktreeManager::new(
                        root.to_path_buf(),
                        root.to_path_buf(),
                    ));
                }
                guard
                    .worktree_manager
                    .as_ref()
                    .expect("worktree manager initialized above")
                    .for_base(&base)
            };
            let handle = manager.create(&child_id)?;
            cmd.current_dir(handle.path());
            cmd.env("LUNAC_WORKTREE_DIR", handle.path());
            worktree_handle = Some(handle);
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some(handle) = worktree_handle.take() {
                    let _ = handle.cleanup();
                }
                return Err(format!("启动子代理失败: {error}"));
            }
        };
        let pid = child.id();
        let job = crate::child_job::scoped(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let record = SubagentRecord {
            child_id: child_id.clone(),
            parent_session_id: req.parent_session_id.clone(),
            role: req.role.clone(),
            profile: req.profile,
            workspace_mode: req.workspace_mode,
            pid,
            state: SubagentState::Running,
            started_at_ms,
            finished_at_ms: 0,
            elapsed_ms: 0,
            timeout_secs,
            budget_tokens,
            exit_code: None,
            summary: String::new(),
            error: String::new(),
            worktree_path: worktree_handle
                .as_ref()
                .map(|handle| handle.path().to_string_lossy().to_string())
                .unwrap_or_default(),
        };
        let shared = Arc::new(ChildShared {
            done: Mutex::new(false),
            done_cv: Condvar::new(),
            finished: AtomicBool::new(false),
        });

        // 在锁内占位，保证并发 spawn 时容量检查与插入是一个原子步。
        {
            let mut guard = match self.core.inner.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let active = guard
                .children
                .values()
                .filter(|entry| {
                    entry.record.parent_session_id == req.parent_session_id
                        && entry.record.state == SubagentState::Running
                })
                .count();
            if active >= MAX_CONCURRENT_CHILDREN {
                drop(guard);
                kill_process_tree(pid);
                if let Some(handle) = worktree_handle.take() {
                    let _ = handle.cleanup();
                }
                return Err(format!(
                    "max concurrent subagents ({MAX_CONCURRENT_CHILDREN}) reached for parent session"
                ));
            }
            guard.total_spawned += 1;
            let active_total = active + 1;
            if active_total > guard.max_concurrent_observed {
                guard.max_concurrent_observed = active_total;
            }
            let parent_peak = active + 1;
            let peak = guard
                .peak_by_parent
                .entry(req.parent_session_id.clone())
                .or_insert(0);
            if parent_peak > *peak {
                *peak = parent_peak;
            }
            guard.children.insert(
                child_id.clone(),
                ChildEntry {
                    record: record.clone(),
                    shared: Arc::clone(&shared),
                },
            );
            if let Some(handle) = worktree_handle.take() {
                guard.worktrees.insert(child_id.clone(), handle);
            }
        }
        append_trace(root, "subagent_spawn", &record);

        // stdin：独立线程写入并立刻关闭（`--print` 读到 EOF 才开始跑）。
        if let Some(mut stdin) = stdin {
            std::thread::spawn(move || {
                let _ = stdin.write_all(prompt.as_bytes());
                let _ = stdin.flush();
                // drop(stdin) 即关闭管道 → 子进程 EOF。
            });
        }

        // stdout / 进程退出：阻塞读 + `wait()`（无轮询）。
        let watcher_core = Arc::clone(&self.core);
        let watcher_shared = Arc::clone(&shared);
        let watcher_root = root.to_path_buf();
        let watcher_child_id = child_id.clone();
        let stdout = stdout;
        std::thread::spawn(move || {
            // stderr 只保留最后一小段，失败时写进 `error` 便于排查。
            let stderr_tail = Arc::new(Mutex::new(String::new()));
            let mut stderr_handle = None;
            if let Some(stderr) = stderr {
                let tail = Arc::clone(&stderr_tail);
                stderr_handle = Some(std::thread::spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let mut raw = Vec::new();
                    loop {
                        raw.clear();
                        match reader.read_until(b'\n', &mut raw) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let line =
                                    String::from_utf8_lossy(&raw).trim().to_string();
                                if !line.is_empty() {
                                    if let Ok(mut guard) = tail.lock() {
                                        *guard = truncate_summary(&line);
                                    }
                                }
                            }
                        }
                    }
                }));
            }

            let mut result_text: Option<String> = None;
            let mut reported_error = false;
            let mut tail_lines: Vec<String> = Vec::new();

            if let Some(stdout) = stdout {
                let mut reader = BufReader::new(stdout);
                let mut raw = Vec::new();
                loop {
                    raw.clear();
                    match reader.read_until(b'\n', &mut raw) {
                        Ok(0) => break,
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&raw).trim().to_string();
                            if line.is_empty() {
                                continue;
                            }
                            if let Some((text, is_error)) = result_line(&line) {
                                reported_error = is_error;
                                if !text.trim().is_empty() {
                                    result_text = Some(text);
                                }
                            }
                            tail_lines.push(line);
                            if tail_lines.len() > 40 {
                                tail_lines.remove(0);
                            }
                        }
                        Err(_) => break,
                    }
                }
            }

            // stdout 已 EOF；阻塞等进程真正退出（`wait()`，绝不 sleep 轮询）。
            let exit_code = child.wait().ok().and_then(|status| status.code());
            // 进程退出后 stderr 管道也会 EOF：join 保证下面读到的是完整尾巴。
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            // 超时 / 强杀线程可能已经收口：让它们赢，避免二次写终态。
            if watcher_shared.finished.swap(true, Ordering::SeqCst) {
                return;
            }
            // 进程已退出；job 再 drop 会顺手收掉可能残留的孙进程。
            drop(job);

            let fallback = tail_lines.join("\n");
            let summary = result_text
                .filter(|text| !text.trim().is_empty())
                .unwrap_or(fallback);
            let stderr_text = stderr_tail
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default();

            let (state, error) = if exit_code == Some(0) && !reported_error {
                (SubagentState::Completed, String::new())
            } else {
                let code = exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                let error = if stderr_text.is_empty() {
                    format!("exit code {code}")
                } else {
                    format!("exit code {code}: {stderr_text}")
                };
                (SubagentState::Failed, error)
            };
            finalize(
                &watcher_core,
                &watcher_root,
                &watcher_child_id,
                state,
                summary,
                error,
                exit_code,
            );
        });

        // 超时看门狗：`Condvar::wait_timeout` 等完成标志，零 busy-polling。
        {
            let timeout_core = Arc::clone(&self.core);
            let timeout_shared = Arc::clone(&shared);
            let timeout_root = root.to_path_buf();
            let timeout_child_id = child_id.clone();
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(timeout_secs);
                let mut done = match timeout_shared.done.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let timed_out = loop {
                    if *done {
                        break false;
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        break true;
                    }
                    done = match timeout_shared.done_cv.wait_timeout(done, deadline - now) {
                        Ok((guard, _)) => guard,
                        Err(poisoned) => poisoned.into_inner().0,
                    };
                };
                drop(done);
                if !timed_out {
                    return;
                }
                // watcher 刚好先完成时让它赢；不再重复杀 / 记账。
                if timeout_shared.finished.swap(true, Ordering::SeqCst) {
                    return;
                }
                kill_process_tree(pid);
                finalize(
                    &timeout_core,
                    &timeout_root,
                    &timeout_child_id,
                    SubagentState::Timeout,
                    String::new(),
                    format!("timeout after {timeout_secs}s; process tree killed"),
                    None,
                );
            });
        }

        Ok(record)
    }

    /// 强杀单个子代理（进程树），返回本次是否真的命中了一个 Running 子代理。
    pub fn kill_child(&self, root: &Path, child_id: &str) -> bool {
        let target = {
            let guard = match self.core.inner.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.children.get(child_id).and_then(|entry| {
                (entry.record.state == SubagentState::Running)
                    .then(|| (entry.record.pid, Arc::clone(&entry.shared)))
            })
        };
        let Some((pid, shared)) = target else {
            return false;
        };
        if shared.finished.swap(true, Ordering::SeqCst) {
            return false;
        }
        kill_process_tree(pid);
        finalize(
            &self.core,
            root,
            child_id,
            SubagentState::Killed,
            String::new(),
            "killed by parent".to_string(),
            None,
        );
        true
    }

    /// 级联强杀某个父会话下所有 Running 子代理，返回强杀数量。
    pub fn kill_children_for_parent(&self, root: &Path, parent_session_id: &str) -> usize {
        let targets: Vec<(String, u32, Arc<ChildShared>)> = {
            let guard = match self.core.inner.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard
                .children
                .values()
                .filter(|entry| {
                    entry.record.parent_session_id == parent_session_id
                        && entry.record.state == SubagentState::Running
                })
                .map(|entry| {
                    (
                        entry.record.child_id.clone(),
                        entry.record.pid,
                        Arc::clone(&entry.shared),
                    )
                })
                .collect()
        };
        let mut killed = 0usize;
        for (child_id, pid, shared) in targets {
            if shared.finished.swap(true, Ordering::SeqCst) {
                continue;
            }
            kill_process_tree(pid);
            finalize(
                &self.core,
                root,
                &child_id,
                SubagentState::Killed,
                String::new(),
                "parent session stopped".to_string(),
                None,
            );
            killed += 1;
        }
        killed
    }

    /// 当前 / 历史指标；`parent_session_id = Some(..)` 时只统计该父会话。
    pub fn metrics(&self, parent_session_id: Option<&str>) -> SubagentMetrics {
        let guard = match self.core.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut children: Vec<SubagentRecord> = guard
            .children
            .values()
            .filter(|entry| {
                parent_session_id
                    .map(|parent| entry.record.parent_session_id == parent)
                    .unwrap_or(true)
            })
            .map(|entry| entry.record.clone())
            .collect();
        children.sort_by(|a, b| a.started_at_ms.cmp(&b.started_at_ms));

        let count = |state: SubagentState| -> u64 {
            children
                .iter()
                .filter(|record| record.state == state)
                .count() as u64
        };
        let active_count = count(SubagentState::Running) as usize;
        match parent_session_id {
            Some(parent) => SubagentMetrics {
                active_count,
                total_spawned: children.len() as u64,
                completed_count: count(SubagentState::Completed),
                failed_count: count(SubagentState::Failed),
                timeout_count: count(SubagentState::Timeout),
                killed_count: count(SubagentState::Killed),
                max_concurrent_observed: guard
                    .peak_by_parent
                    .get(parent)
                    .copied()
                    .unwrap_or(0),
                children,
            },
            None => SubagentMetrics {
                active_count,
                total_spawned: guard.total_spawned,
                completed_count: guard.completed_count,
                failed_count: guard.failed_count,
                timeout_count: guard.timeout_count,
                killed_count: guard.killed_count,
                max_concurrent_observed: guard.max_concurrent_observed,
                children,
            },
        }
    }

    /// 取走（并清空）某个父会话的终态事件。
    pub fn drain_parent_events(&self, parent_session_id: &str) -> Vec<SubagentEvent> {
        let mut guard = match self.core.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .events
            .remove(parent_session_id)
            .unwrap_or_default()
    }

    /// M9：worktree 指标快照（未创建过写子代理时全 0）。
    pub fn worktree_metrics(&self) -> WorktreeMetricsSnapshot {
        let guard = match self.core.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .worktree_manager
            .as_ref()
            .map(WorktreeManager::metrics)
            .unwrap_or_default()
    }

    /// M9：扫描并回收 `<root>/cache/worktrees` 下的孤儿目录。
    ///
    /// daemon 启动或父代理确认冲突已解决后调用；返回本次回收数量。
    pub fn reclaim_orphan_worktrees(&self, root: &Path) -> Result<usize, String> {
        let manager = {
            let mut guard = match self.core.inner.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if guard.worktree_manager.is_none() {
                guard.worktree_manager = Some(WorktreeManager::new(
                    root.to_path_buf(),
                    root.to_path_buf(),
                ));
            }
            guard
                .worktree_manager
                .as_ref()
                .expect("worktree manager initialized above")
                .clone()
        };
        manager.reclaim_orphans()
    }

    /// 阻塞等待父会话的下一条终态事件（`Condvar` 唤醒，**不轮询 sleep**）。
    ///
    /// 超时返回空 Vec；有事件则等价于一次 [`drain_parent_events`]。
    pub fn wait_parent_events(
        &self,
        parent_session_id: &str,
        timeout: Duration,
    ) -> Vec<SubagentEvent> {
        let mut guard = match self.core.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let deadline = Instant::now() + timeout;
        loop {
            let ready = guard
                .events
                .get(parent_session_id)
                .is_some_and(|events| !events.is_empty());
            if ready {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (next, _) = match self.core.events_cv.wait_timeout(guard, deadline - now) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next;
        }
        guard
            .events
            .remove(parent_session_id)
            .unwrap_or_default()
    }
}

/// 从 stream-json 的 `type:"result"` 行取最终文本与错误标记。
fn result_line(line: &str) -> Option<(String, bool)> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("type").and_then(serde_json::Value::as_str) != Some("result") {
        return None;
    }
    let text = value
        .get("result")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_error = value
        .get("is_error")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Some((text, is_error))
}

#[cfg(windows)]
mod winproc {
    //! 最小的进程存活查询：`WaitForSingleObject` 阻塞等待，不轮询。

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const SYNCHRONIZE: u32 = 0x0010_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> isize;
        fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
        fn TerminateProcess(handle: isize, exit_code: u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    /// 等待进程消失（返回 `true`）或超时（返回 `false`）。
    pub fn wait_dead(pid: u32, timeout_ms: u32) -> bool {
        unsafe {
            let handle = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                0,
                pid,
            );
            if handle == 0 {
                // 打不开通常意味着进程已经不存在。
                return true;
            }
            let result = WaitForSingleObject(handle, timeout_ms);
            CloseHandle(handle);
            result == 0 // WAIT_OBJECT_0
        }
    }

    /// 直接 `TerminateProcess`（`Child::kill()` 的 OS 级等价物）。
    pub fn terminate(pid: u32) {
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid);
            if handle != 0 {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-subagent-{tag}-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    fn request(parent: &str, depth: u32, timeout_secs: u64) -> SubagentSpawnRequest {
        SubagentSpawnRequest {
            parent_session_id: parent.to_string(),
            role: "worker".to_string(),
            prompt: "do the thing".to_string(),
            profile: SubagentProfile::CodingWorker,
            workdir: None,
            workspace_mode: WorkspaceMode::Inherit,
            timeout_secs: Some(timeout_secs),
            budget_tokens: Some(10_000),
            depth,
            model_override: None,
        }
    }

    fn echo_command(text: &str) -> Command {
        let mut cmd = Command::new("cmd");
        cmd.args(["/c", "echo", text]);
        cmd
    }

    fn hang_command() -> Command {
        // `ping -n 60 127.0.0.1` 约 59 秒；本地回环永远可达。
        let mut cmd = Command::new("cmd");
        cmd.args(["/c", "ping", "-n", "60", "127.0.0.1"]);
        cmd
    }

    #[cfg(windows)]
    fn assert_dead(pid: u32, context: &str) {
        assert!(
            winproc::wait_dead(pid, 5000),
            "{context}: child pid {pid} is still alive (orphan process)"
        );
    }

    #[test]
    fn worktree_workspace_mode_runs_in_isolation_and_cleans_up() {
        let registry = SubagentRegistry::new();
        let root = temp_root("worktree-mode");
        let base = root.join("base");
        std::fs::create_dir_all(&base).expect("base workspace");
        std::fs::write(base.join("seed.txt"), "seed\n").expect("seed file");

        let mut req = request("parent-worktree", 0, 30);
        req.workspace_mode = WorkspaceMode::Worktree;
        req.workdir = Some(base.to_string_lossy().to_string());
        let record = registry
            .spawn_command(&root, req, echo_command("worktree ok"))
            .expect("worktree child should spawn");
        assert_eq!(record.workspace_mode, WorkspaceMode::Worktree);
        assert!(
            record.worktree_path.contains("cache"),
            "worktree must live under <root>/cache/worktrees: {}",
            record.worktree_path
        );
        let worktree_path = PathBuf::from(&record.worktree_path);
        assert!(worktree_path.exists(), "worktree must exist while running");

        let events = registry.wait_parent_events("parent-worktree", Duration::from_secs(20));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].state, SubagentState::Completed);
        // 无冲突合并后自动清理：不留下孤儿目录。
        assert!(
            !worktree_path.exists(),
            "clean completion must remove the worktree: {}",
            worktree_path.display()
        );
        assert_eq!(
            registry.reclaim_orphan_worktrees(&root).expect("reclaim"),
            0
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_recursion_at_depth_one() {
        let registry = SubagentRegistry::new();
        let root = temp_root("depth");
        let req = request("parent-depth", MAX_DEPTH, 30);
        let error = registry
            .spawn_command(&root, req, echo_command("never"))
            .expect_err("depth 1 must be rejected");
        assert!(
            error.contains("max subagent recursion depth (1) reached"),
            "unexpected error: {error}"
        );
        let metrics = registry.metrics(Some("parent-depth"));
        assert_eq!(metrics.total_spawned, 0, "rejected spawn must not be recorded");
        assert_eq!(metrics.children.len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enforces_max_concurrent_children() {
        let registry = SubagentRegistry::new();
        let root = temp_root("concurrent");
        let parent = "parent-concurrent";
        let mut pids = Vec::new();
        for _ in 0..MAX_CONCURRENT_CHILDREN {
            let record = registry
                .spawn_command(&root, request(parent, 0, 60), hang_command())
                .expect("first three children should spawn");
            pids.push(record.pid);
        }
        let error = registry
            .spawn_command(&root, request(parent, 0, 60), hang_command())
            .expect_err("fourth child must be rejected");
        assert!(
            error.contains("max concurrent subagents (3) reached for parent session"),
            "unexpected error: {error}"
        );

        let metrics = registry.metrics(Some(parent));
        assert_eq!(metrics.active_count, MAX_CONCURRENT_CHILDREN);
        assert_eq!(metrics.total_spawned, MAX_CONCURRENT_CHILDREN as u64);
        assert!(
            metrics.max_concurrent_observed >= MAX_CONCURRENT_CHILDREN,
            "peak concurrency not observed: {}",
            metrics.max_concurrent_observed
        );

        let killed = registry.kill_children_for_parent(&root, parent);
        assert_eq!(killed, MAX_CONCURRENT_CHILDREN);
        #[cfg(windows)]
        for pid in pids {
            assert_dead(pid, "concurrency cleanup");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn completion_event_is_delivered_and_summary_is_truncated() {
        let registry = SubagentRegistry::new();
        let root = temp_root("complete");
        let parent = "parent-complete";
        let long = "a".repeat(5000);
        let record = registry
            .spawn_command(&root, request(parent, 0, 60), echo_command(&long))
            .expect("echo child should spawn");

        // 事件驱动唤醒：没有就阻塞在 Condvar 上，绝不 sleep 轮询。
        let events = registry.wait_parent_events(parent, Duration::from_secs(20));
        assert_eq!(events.len(), 1, "exactly one completion event");
        let event = &events[0];
        assert_eq!(event.child_id, record.child_id);
        assert_eq!(event.event_type, "subagent_complete");
        assert_eq!(event.state, SubagentState::Completed);
        assert_eq!(event.exit_code, Some(0));
        assert!(
            event.summary.chars().count() <= MAX_SUMMARY_CHARS,
            "summary over cap: {} chars",
            event.summary.chars().count()
        );
        assert!(
            event.summary.chars().count() > MAX_SUMMARY_CHARS - 100,
            "long stdout should exercise truncation: {} chars",
            event.summary.chars().count()
        );

        // 队列已排空，第二次 drain 不会再吐同一条事件。
        assert!(registry.drain_parent_events(parent).is_empty());

        let metrics = registry.metrics(Some(parent));
        assert_eq!(metrics.active_count, 0);
        assert_eq!(metrics.completed_count, 1);
        assert_eq!(metrics.total_spawned, 1);

        // UTF-8 安全：按字符截断，绝不切坏多字节边界。
        let chinese = "中".repeat(5000);
        let truncated = truncate_summary(&chinese);
        assert_eq!(truncated.chars().count(), MAX_SUMMARY_CHARS);
        assert!(truncated.ends_with('…'));
        assert!(truncated.chars().all(|ch| ch == '中' || ch == '…'));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn timeout_watchdog_kills_hung_child() {
        let registry = SubagentRegistry::new();
        let root = temp_root("timeout");
        let parent = "parent-timeout";
        let record = registry
            .spawn_command(&root, request(parent, 0, 1), hang_command())
            .expect("hung child should spawn");

        let events = registry.wait_parent_events(parent, Duration::from_secs(15));
        assert_eq!(events.len(), 1, "timeout must emit one event");
        let event = &events[0];
        assert_eq!(event.child_id, record.child_id);
        assert_eq!(event.event_type, "subagent_timeout");
        assert_eq!(event.state, SubagentState::Timeout);
        assert!(
            event.error.contains("timeout"),
            "timeout error missing: {}",
            event.error
        );

        let metrics = registry.metrics(Some(parent));
        assert_eq!(metrics.timeout_count, 1);
        assert_eq!(metrics.active_count, 0);
        #[cfg(windows)]
        assert_dead(record.pid, "timeout watchdog");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cascade_kill_terminates_all_running_children() {
        let registry = SubagentRegistry::new();
        let root = temp_root("cascade");
        let parent = "parent-cascade";
        let mut pids = Vec::new();
        let mut child_ids = Vec::new();
        for _ in 0..3 {
            let record = registry
                .spawn_command(&root, request(parent, 0, 60), hang_command())
                .expect("cascade child should spawn");
            pids.push(record.pid);
            child_ids.push(record.child_id);
        }
        assert_eq!(registry.metrics(Some(parent)).active_count, 3);

        let killed = registry.kill_children_for_parent(&root, parent);
        assert_eq!(killed, 3, "all three children must be cascade-killed");

        let events = registry.drain_parent_events(parent);
        assert_eq!(events.len(), 3);
        for event in &events {
            assert_eq!(event.event_type, "subagent_killed");
            assert_eq!(event.state, SubagentState::Killed);
        }
        for child_id in &child_ids {
            assert!(
                events.iter().any(|event| &event.child_id == child_id),
                "missing kill event for {child_id}"
            );
        }
        let metrics = registry.metrics(Some(parent));
        assert_eq!(metrics.killed_count, 3);
        assert_eq!(metrics.active_count, 0);
        #[cfg(windows)]
        for pid in pids {
            assert_dead(pid, "cascade kill");
        }

        // 已终态的子代理不会再被强杀 / 重复计数。
        assert_eq!(registry.kill_children_for_parent(&root, parent), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
