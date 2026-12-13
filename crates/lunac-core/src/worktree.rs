//! M9：Git Worktree 多写者物理隔离 + 冲突感知三方合并。
//!
//! 设计要点（docs/BACKEND-EVOLUTION-ROADMAP.md §M9）：
//!   · **物理隔离**：每个 `workspace_mode = worktree` 的子代理在
//!     `<root>/cache/worktrees/<child_id>/` 下拿到独立工作副本。Git 工作区用
//!     `git worktree add --detach`；非 Git 目录回退成轻量目录镜像 + 变更集追踪。
//!   · **零黑框**：Windows 上所有 `git` 子进程都带 `CREATE_NO_WINDOW`。
//!   · **冲突感知三方合并**：先做只读预检，把子工作区相对基线（worktree 刚创建时的
//!     HEAD 快照）的变更与主工作区相对同一基线的变更做归一化比较：
//!       - 只有子代理改过的文件 → 直接复制到主工作区；
//!       - 两边都改过、但内容一致 → 视为已收敛；
//!       - 两边都改过、内容不同 → 用 `git merge-file` 做行级三方合并；失败则返回
//!         [`ConflictReport`]，**绝不静默覆盖**。
//!   · **清理**：`git worktree remove --force` + 目录删除；`reclaim_orphans()` 扫描
//!     残留目录（daemon 启动时可调用），并回收 `git worktree list` 里已无主的条目。
//!   · **可观测**：`worktree_create_ms` / `worktree_cleanup_ms` /
//!     `orphan_worktree_reclaimed` / `merge_clean_count` / `merge_conflict_count`
//!     全部经 [`WorktreeMetricsSnapshot`] 暴露。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Windows `CREATE_NO_WINDOW`：GUI 宿主下不闪控制台窗口。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 子代理工作区模式（JSON `snake_case`）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceMode {
    /// 只读调研 / 只读验证：直接共享父会话工作目录，零拷贝。
    #[default]
    Inherit,
    /// 写子代理：独立 worktree / 目录镜像，可自由编辑、编译、跑测试。
    Worktree,
}

/// 实际创建的隔离形态。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeKind {
    /// `git worktree add --detach` 创建的真实 Git 工作树。
    Git,
    /// 非 Git 目录的轻量镜像 + 变更集追踪。
    Mirror,
}

/// M9 指标快照（JSON `camelCase`）。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMetricsSnapshot {
    /// 累计创建耗时（毫秒）。
    pub worktree_create_ms: u64,
    /// 累计清理耗时（毫秒）。
    pub worktree_cleanup_ms: u64,
    /// 已回收的孤儿 worktree 数量。
    pub orphan_worktree_reclaimed: u64,
    /// 无冲突合入次数。
    pub merge_clean_count: u64,
    /// 检出冲突的合并次数。
    pub merge_conflict_count: u64,
}

/// 原子计数器：工作线程（子代理 watcher）与调用方并发读写。
#[derive(Default)]
pub struct WorktreeMetrics {
    create_ms: AtomicU64,
    cleanup_ms: AtomicU64,
    orphans: AtomicU64,
    merge_clean: AtomicU64,
    merge_conflict: AtomicU64,
}

impl WorktreeMetrics {
    fn add(counter: &AtomicU64, value: u64) {
        counter.fetch_add(value, Ordering::Relaxed);
    }

    fn snapshot(&self) -> WorktreeMetricsSnapshot {
        WorktreeMetricsSnapshot {
            worktree_create_ms: self.create_ms.load(Ordering::Relaxed),
            worktree_cleanup_ms: self.cleanup_ms.load(Ordering::Relaxed),
            orphan_worktree_reclaimed: self.orphans.load(Ordering::Relaxed),
            merge_clean_count: self.merge_clean.load(Ordering::Relaxed),
            merge_conflict_count: self.merge_conflict.load(Ordering::Relaxed),
        }
    }
}

/// 一个具体冲突文件的结构化报告。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConflictReport {
    pub child_id: String,
    /// 相对基线根的文件路径（统一 `/` 分隔）。
    pub path: String,
    /// 冲突原因：`overlapping_edits` / `add_add` / `delete_modify` / `binary_or_unmergeable`。
    pub reason: String,
    pub base_sha256: String,
    pub ours_sha256: String,
    pub theirs_sha256: String,
    /// `git merge-file` 输出的冲突标记正文（有界截断）；不可合并时为空。
    pub conflict_markers: String,
}

/// 一次合并的完整结果。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MergeReport {
    pub child_id: String,
    pub worktree_path: String,
    pub ok: bool,
    pub applied_files: Vec<String>,
    pub conflicts: Vec<ConflictReport>,
    pub error: String,
    pub elapsed_ms: u64,
}

/// 三方合并尝试结果。
enum MergeAttempt {
    Clean(Vec<u8>),
    Conflict(Vec<u8>),
    Unsupported,
}

/// 合并预检通过后待执行的文件动作（两阶段：先全部检查，再统一落盘）。
enum FileAction {
    Copy(String),
    Delete(String),
    Write(String, Vec<u8>),
}

/// 一个已创建的隔离工作区。
///
/// `merge_to_main` / `cleanup` 都只需要 `&self`，因此可以从 watcher 线程直接调用。
pub struct WorktreeHandle {
    child_id: String,
    path: PathBuf,
    base: PathBuf,
    root: PathBuf,
    kind: WorktreeKind,
    creation_commit: Option<String>,
    baseline: BTreeMap<String, String>,
    metrics: Arc<WorktreeMetrics>,
    active: Arc<Mutex<BTreeSet<String>>>,
}

impl WorktreeHandle {
    pub fn child_id(&self) -> &str {
        &self.child_id
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn kind(&self) -> WorktreeKind {
        self.kind
    }

    pub fn metrics_snapshot(&self) -> WorktreeMetricsSnapshot {
        self.metrics.snapshot()
    }

    /// 把子工作区的变更合入主工作区。
    ///
    /// 两阶段语义：**先只读预检**（所有冲突都在这一步收集），只要存在任何冲突就
    /// 一个文件都不写回主工作区；全部通过后才统一落盘。
    pub fn merge_to_main(&self) -> MergeReport {
        let started = Instant::now();
        let mut report = MergeReport {
            child_id: self.child_id.clone(),
            worktree_path: self.path.to_string_lossy().to_string(),
            ..Default::default()
        };
        let child = match snapshot_files(&self.path) {
            Ok(files) => files,
            Err(error) => {
                report.error = format!("scan child worktree failed: {error}");
                report.elapsed_ms = started.elapsed().as_millis() as u64;
                return report;
            }
        };
        let main = match snapshot_files(&self.base) {
            Ok(files) => files,
            Err(error) => {
                report.error = format!("scan main workspace failed: {error}");
                report.elapsed_ms = started.elapsed().as_millis() as u64;
                return report;
            }
        };

        let mut keys: BTreeSet<String> = BTreeSet::new();
        keys.extend(self.baseline.keys().cloned());
        keys.extend(child.keys().cloned());
        keys.extend(main.keys().cloned());

        let mut actions: Vec<FileAction> = Vec::new();
        let mut conflicts: Vec<ConflictReport> = Vec::new();

        for rel in keys {
            let base_sha = self.baseline.get(&rel);
            let child_sha = child.get(&rel);
            let main_sha = main.get(&rel);
            if child_sha == base_sha {
                continue; // 子代理没动这个文件。
            }
            if main_sha == base_sha {
                // 主工作区没动：子代理的修改原样合入（新增 / 修改 / 删除）。
                actions.push(match child_sha {
                    Some(_) => FileAction::Copy(rel),
                    None => FileAction::Delete(rel),
                });
                continue;
            }
            if child_sha == main_sha {
                continue; // 两边改成了同一内容：已收敛。
            }
            // 两边都改过且不一致：尝试行级三方合并；失败即结构化冲突。
            let attempt = self.three_way_merge(&rel);
            match attempt {
                Ok(MergeAttempt::Clean(bytes)) => {
                    actions.push(FileAction::Write(rel, bytes));
                }
                Ok(MergeAttempt::Conflict(markers)) => {
                    conflicts.push(self.conflict(
                        &rel,
                        base_sha,
                        main_sha,
                        child_sha,
                        "overlapping_edits",
                        &markers,
                    ));
                }
                Ok(MergeAttempt::Unsupported) => {
                    let (reason, markers) = match (child_sha, main_sha) {
                        (None, Some(_)) => ("delete_modify", Vec::new()),
                        (Some(_), None) => ("delete_modify", Vec::new()),
                        _ => ("binary_or_unmergeable", Vec::new()),
                    };
                    conflicts.push(self.conflict(
                        &rel, base_sha, main_sha, child_sha, reason, &markers,
                    ));
                }
                Err(error) => {
                    let mut conflict = self.conflict(
                        &rel,
                        base_sha,
                        main_sha,
                        child_sha,
                        "merge_command_failed",
                        &[],
                    );
                    conflict.conflict_markers = error;
                    conflicts.push(conflict);
                }
            }
        }

        if !conflicts.is_empty() {
            report.conflicts = conflicts;
            report.ok = false;
            report.elapsed_ms = started.elapsed().as_millis() as u64;
            WorktreeMetrics::add(&self.metrics.merge_conflict, 1);
            return report;
        }

        // 预检全部通过：统一落盘。
        for action in actions {
            let result = self.apply_action(action, &mut report.applied_files);
            if let Err(error) = result {
                report.error = error;
                break;
            }
        }
        report.applied_files.sort();
        report.applied_files.dedup();
        report.ok = report.error.is_empty();
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        if report.ok {
            WorktreeMetrics::add(&self.metrics.merge_clean, 1);
        } else {
            WorktreeMetrics::add(&self.metrics.merge_conflict, 1);
        }
        report
    }

    /// `git worktree remove --force` + 目录兜底删除，并从活跃集合摘除。
    pub fn cleanup(&self) -> Result<(), String> {
        let started = Instant::now();
        if self.kind == WorktreeKind::Git {
            let path = self.path.to_string_lossy().to_string();
            let _ = run_git(&self.base, &["worktree", "remove", "--force", &path]);
        }
        if self.path.exists() {
            fs::remove_dir_all(&self.path)
                .map_err(|error| format!("{}: {error}", self.path.display()))?;
        }
        if self.kind == WorktreeKind::Git {
            let _ = run_git(&self.base, &["worktree", "prune"]);
        }
        if let Ok(mut active) = self.active.lock() {
            active.remove(&sanitize_child_id(&self.child_id));
        }
        WorktreeMetrics::add(
            &self.metrics.cleanup_ms,
            started.elapsed().as_millis() as u64,
        );
        if self.path.exists() {
            return Err(format!(
                "worktree directory still exists after cleanup: {}",
                self.path.display()
            ));
        }
        Ok(())
    }

    /// 把 handle 从「活跃」集合摘除但不删目录（冲突待人工处理时用）。
    pub fn detach(&self) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(&sanitize_child_id(&self.child_id));
        }
    }

    fn conflict(
        &self,
        rel: &str,
        base_sha: Option<&String>,
        main_sha: Option<&String>,
        child_sha: Option<&String>,
        reason: &str,
        markers: &[u8],
    ) -> ConflictReport {
        ConflictReport {
            child_id: self.child_id.clone(),
            path: rel.to_string(),
            reason: reason.to_string(),
            base_sha256: base_sha.cloned().unwrap_or_default(),
            ours_sha256: main_sha.cloned().unwrap_or_default(),
            theirs_sha256: child_sha.cloned().unwrap_or_default(),
            conflict_markers: truncate_text(&String::from_utf8_lossy(markers), 8_000),
        }
    }

    fn apply_action(
        &self,
        action: FileAction,
        applied: &mut Vec<String>,
    ) -> Result<(), String> {
        match action {
            FileAction::Copy(rel) => {
                let bytes = fs::read(self.path.join(rel_from_slash(&rel)))
                    .map_err(|error| format!("read child {rel}: {error}"))?;
                write_atomic(&self.base.join(rel_from_slash(&rel)), &bytes)?;
                applied.push(rel);
            }
            FileAction::Delete(rel) => {
                let target = self.base.join(rel_from_slash(&rel));
                if target.exists() {
                    fs::remove_file(&target)
                        .map_err(|error| format!("delete {}: {error}", target.display()))?;
                }
                applied.push(rel);
            }
            FileAction::Write(rel, bytes) => {
                write_atomic(&self.base.join(rel_from_slash(&rel)), &bytes)?;
                applied.push(rel);
            }
        }
        Ok(())
    }

    fn three_way_merge(&self, rel: &str) -> Result<MergeAttempt, String> {
        let Some(commit) = self.creation_commit.as_deref() else {
            return Ok(MergeAttempt::Unsupported);
        };
        if self.kind != WorktreeKind::Git {
            return Ok(MergeAttempt::Unsupported);
        }
        let base_bytes = match run_git(&self.base, &["show", &format!("{commit}:{rel}")]) {
            Ok(text) => text.into_bytes(),
            // 基线里没有这个文件（add/add）：git merge-file 的三方模型不适用。
            Err(_) => return Ok(MergeAttempt::Unsupported),
        };
        let ours_path = self.base.join(rel_from_slash(rel));
        let theirs_path = self.path.join(rel_from_slash(rel));
        let ours = match fs::read(&ours_path) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(MergeAttempt::Unsupported),
        };
        let theirs = match fs::read(&theirs_path) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(MergeAttempt::Unsupported),
        };
        if ours == theirs {
            return Ok(MergeAttempt::Clean(ours));
        }
        if looks_binary(&ours) || looks_binary(&theirs) || looks_binary(&base_bytes) {
            return Ok(MergeAttempt::Unsupported);
        }

        let work = self
            .root
            .join("cache")
            .join("worktrees")
            .join(".merge")
            .join(format!(
                "{}-{}-{}",
                sanitize_child_id(&self.child_id),
                std::process::id(),
                nanos()
            ));
        fs::create_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))?;
        let ours_file = work.join("ours");
        let base_file = work.join("base");
        let theirs_file = work.join("theirs");
        fs::write(&ours_file, &ours).map_err(|error| error.to_string())?;
        fs::write(&base_file, &base_bytes).map_err(|error| error.to_string())?;
        fs::write(&theirs_file, &theirs).map_err(|error| error.to_string())?;

        let mut cmd = Command::new("git");
        cmd.args(["merge-file", "-p"])
            .arg(&ours_file)
            .arg(&base_file)
            .arg(&theirs_file)
            .current_dir(&self.base)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        strip_git_env(&mut cmd);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let output = cmd
            .output()
            .map_err(|error| format!("git merge-file spawn failed: {error}"))?;
        let _ = fs::remove_dir_all(&work);
        match output.status.code() {
            Some(0) => Ok(MergeAttempt::Clean(output.stdout)),
            Some(1) => Ok(MergeAttempt::Conflict(output.stdout)),
            _ => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                Err(format!("git merge-file failed: {stderr}"))
            }
        }
    }
}

/// Worktree 生命周期管理器。
///
/// 可 `Clone`：同一 root 下的派生实例共享指标与活跃集合（`for_base`），
/// 因此父会话 / watcher 线程各自持有一份也不会把对方的 worktree 当成孤儿。
#[derive(Clone)]
pub struct WorktreeManager {
    root: PathBuf,
    base: PathBuf,
    metrics: Arc<WorktreeMetrics>,
    active: Arc<Mutex<BTreeSet<String>>>,
}

impl WorktreeManager {
    /// `root` = 应用数据根（worktree 落在 `<root>/cache/worktrees`）；
    /// `base` = 主工作区（Git 仓库根或普通目录）。
    pub fn new(root: impl Into<PathBuf>, base: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            base: base.into(),
            metrics: Arc::new(WorktreeMetrics::default()),
            active: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    /// 派生一个 `base` 不同的管理器；指标与活跃集合仍与父管理器共享。
    pub fn for_base(&self, base: impl Into<PathBuf>) -> Self {
        Self {
            root: self.root.clone(),
            base: base.into(),
            metrics: Arc::clone(&self.metrics),
            active: Arc::clone(&self.active),
        }
    }

    pub fn worktrees_root(&self) -> PathBuf {
        self.root.join("cache").join("worktrees")
    }

    pub fn metrics(&self) -> WorktreeMetricsSnapshot {
        self.metrics.snapshot()
    }

    /// 为子代理创建独立工作副本。
    pub fn create(&self, child_id: &str) -> Result<WorktreeHandle, String> {
        let started = Instant::now();
        let safe = sanitize_child_id(child_id);
        if safe.is_empty() {
            return Err("child_id must not be empty".to_string());
        }
        if !self.base.exists() {
            return Err(format!(
                "base workspace does not exist: {}",
                self.base.display()
            ));
        }
        let worktrees_root = self.worktrees_root();
        fs::create_dir_all(&worktrees_root)
            .map_err(|error| format!("{}: {error}", worktrees_root.display()))?;
        let path = worktrees_root.join(&safe);
        if path.exists() {
            fs::remove_dir_all(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }

        let base = fs::canonicalize(&self.base).unwrap_or_else(|_| self.base.clone());
        let mut kind = WorktreeKind::Mirror;
        let mut creation_commit = None;
        let git_ready = run_git(&base, &["rev-parse", "--is-inside-work-tree"])
            .map(|value| value.trim() == "true")
            .unwrap_or(false);
        if git_ready {
            creation_commit = run_git(&base, &["rev-parse", "HEAD"])
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            let path_arg = path.to_string_lossy().to_string();
            if run_git(&base, &["worktree", "add", "--detach", &path_arg, "HEAD"]).is_ok() {
                kind = WorktreeKind::Git;
            }
        }
        if kind == WorktreeKind::Mirror {
            if path.exists() {
                let _ = fs::remove_dir_all(&path);
            }
            mirror_tree(&base, &path, Path::new(""))?;
        }

        // 基线 = worktree 刚创建、子代理还未动手时的完整文件快照。
        let baseline = snapshot_files(&path)?;
        if let Ok(mut active) = self.active.lock() {
            active.insert(safe);
        }
        WorktreeMetrics::add(
            &self.metrics.create_ms,
            started.elapsed().as_millis() as u64,
        );
        Ok(WorktreeHandle {
            child_id: child_id.to_string(),
            path,
            base,
            root: self.root.clone(),
            kind,
            creation_commit,
            baseline,
            metrics: Arc::clone(&self.metrics),
            active: Arc::clone(&self.active),
        })
    }

    /// 扫描 `<root>/cache/worktrees` 下不属于任何活跃 handle 的目录并回收；
    /// 同时清理 `git worktree list` 里已无主的登记项。返回回收数量。
    pub fn reclaim_orphans(&self) -> Result<usize, String> {
        let worktrees_root = self.worktrees_root();
        if !worktrees_root.exists() {
            return Ok(0);
        }
        let active: BTreeSet<String> = self
            .active
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let mut removed = 0usize;
        for entry in fs::read_dir(&worktrees_root)
            .map_err(|error| format!("{}: {error}", worktrees_root.display()))?
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || active.contains(&name) {
                continue;
            }
            let path = entry.path();
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            if run_git(&self.base, &["rev-parse", "--is-inside-work-tree"])
                .map(|value| value.trim() == "true")
                .unwrap_or(false)
            {
                let path_arg = path.to_string_lossy().to_string();
                let _ = run_git(&self.base, &["worktree", "remove", "--force", &path_arg]);
            }
            if path.exists() {
                let _ = fs::remove_dir_all(&path);
            }
            if !path.exists() {
                removed += 1;
            }
        }
        // 主仓库里可能还留着 worktree 元数据（目录已被人手删掉）：prune 掉。
        let _ = run_git(&self.base, &["worktree", "prune"]);
        WorktreeMetrics::add(&self.metrics.orphans, removed as u64);
        Ok(removed)
    }
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn sanitize_child_id(child_id: &str) -> String {
    child_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

fn rel_from_slash(rel: &str) -> PathBuf {
    PathBuf::from(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8_192).any(|byte| *byte == 0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn skip_dir_name(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules")
}

fn skip_rel(rel: &Path) -> bool {
    let normalized = rel.to_string_lossy().replace('\\', "/");
    normalized == "cache/worktrees" || normalized.starts_with("cache/worktrees/")
}

fn mirror_tree(source: &Path, target: &Path, rel: &Path) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|error| format!("{}: {error}", target.display()))?;
    let entries =
        fs::read_dir(source).map_err(|error| format!("{}: {error}", source.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        let child_rel = rel.join(&name);
        let source_path = entry.path();
        let target_path = target.join(&name);
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if file_type.is_dir() {
            if skip_dir_name(&name_text) || skip_rel(&child_rel) {
                continue;
            }
            mirror_tree(&source_path, &target_path, &child_rel)?;
        } else if file_type.is_file() {
            if name_text == ".git" || skip_rel(&child_rel) {
                continue;
            }
            if let Some(parent) = target_path.parent() {
                fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            fs::copy(&source_path, &target_path).map_err(|error| {
                format!(
                    "copy {} -> {}: {error}",
                    source_path.display(),
                    target_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn snapshot_files(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    snapshot_walk(root, root, &mut files)?;
    Ok(files)
}

fn snapshot_walk(
    root: &Path,
    dir: &Path,
    files: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_path_buf();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if file_type.is_dir() {
            if skip_dir_name(&name_text) || skip_rel(&rel) {
                continue;
            }
            snapshot_walk(root, &path, files)?;
        } else if file_type.is_file() {
            if name_text == ".git" || skip_rel(&rel) {
                continue;
            }
            let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            files.insert(
                rel.to_string_lossy().replace('\\', "/"),
                sha256_hex(&bytes),
            );
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".to_string());
    let tmp = path.with_file_name(format!(
        ".{file_name}.{}.{}.m9tmp",
        std::process::id(),
        nanos()
    ));
    let write = || -> Result<(), String> {
        let mut file =
            fs::File::create(&tmp).map_err(|error| format!("{}: {error}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|error| format!("{}: {error}", tmp.display()))?;
        file.sync_all()
            .map_err(|error| format!("{}: {error}", tmp.display()))?;
        Ok(())
    };
    if let Err(error) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(format!("{}: {error}", path.display()))
        }
    }
}

fn strip_git_env(cmd: &mut Command) {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    strip_git_env(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .map_err(|error| format!("git {} spawn failed: {error}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("git {} failed: {stderr}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate_root(tag: &str) -> PathBuf {
        let base = if cfg!(windows) {
            PathBuf::from(r"D:\Lunac-3\m9-gate")
        } else {
            std::env::temp_dir().join("lunac-m9-gate")
        };
        let dir = base.join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create gate root");
        dir
    }

    fn init_git_repo(dir: &Path) {
        run_git(dir, &["init", "-q"]).expect("git init");
        run_git(dir, &["config", "user.email", "m9@lunac.invalid"]).expect("git email");
        run_git(dir, &["config", "user.name", "M9 Gate"]).expect("git name");
        run_git(dir, &["config", "core.autocrlf", "false"]).expect("git autocrlf");
    }

    fn commit_all(dir: &Path, message: &str) {
        run_git(dir, &["add", "-A"]).expect("git add");
        run_git(dir, &["commit", "-q", "-m", message]).expect("git commit");
    }

    fn worktree_entries(repo: &Path) -> usize {
        let list = run_git(repo, &["worktree", "list", "--porcelain"]).expect("git worktree list");
        list.lines()
            .filter(|line| line.starts_with("worktree "))
            .count()
    }

    fn cleanup_gate(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn three_parallel_worktrees_merge_cleanly_and_leave_no_orphans() {
        let dir = gate_root("three-way");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).expect("repo");
        init_git_repo(&repo);
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(repo.join(name), format!("original {name}\n")).expect("seed file");
        }
        commit_all(&repo, "seed");

        let manager = Arc::new(WorktreeManager::new(&dir, &repo));
        let mut workers = Vec::new();
        for index in 0..3 {
            let manager = Arc::clone(&manager);
            workers.push(std::thread::spawn(move || {
                let child_id = format!("child-{index}");
                let handle = manager.create(&child_id).expect("create worktree");
                let name = ["a.txt", "b.txt", "c.txt"][index];
                fs::write(handle.path().join(name), format!("written by {child_id}\n"))
                    .expect("write in worktree");
                handle
            }));
        }
        let handles: Vec<WorktreeHandle> = workers
            .into_iter()
            .map(|worker| worker.join().expect("worker thread"))
            .collect();

        // 合入是串行的（父会话单写者），但三份修改分别来自三个物理隔离工作区。
        let mut applied_total = 0usize;
        for handle in &handles {
            let report = handle.merge_to_main();
            assert!(
                report.ok,
                "clean merge expected for {}: {:?}",
                handle.child_id(),
                report
            );
            assert!(report.conflicts.is_empty());
            applied_total += report.applied_files.len();
        }
        assert_eq!(applied_total, 3, "每个 worktree 恰好合入一个文件");
        for name in ["a.txt", "b.txt", "c.txt"] {
            let body = fs::read_to_string(repo.join(name)).expect("merged file");
            assert!(body.contains("written by"), "{name} 未合入：{body}");
        }

        for handle in handles {
            handle.cleanup().expect("cleanup worktree");
        }
        assert_eq!(
            worktree_entries(&repo),
            1,
            "清理后 git worktree list 只应剩主工作区（0 孤儿）"
        );
        assert_eq!(
            manager.reclaim_orphans().expect("reclaim orphans"),
            0,
            "正常清理后不应再有孤儿目录"
        );
        let metrics = manager.metrics();
        assert!(metrics.merge_clean_count >= 3, "metrics={metrics:?}");
        assert_eq!(metrics.merge_conflict_count, 0, "metrics={metrics:?}");
        assert_eq!(metrics.orphan_worktree_reclaimed, 0, "metrics={metrics:?}");
        println!("M9 three-way metrics: {metrics:?}");
        drop(manager);
        cleanup_gate(&dir);
    }

    #[test]
    fn overlapping_worktree_edits_are_reported_without_overwrite() {
        let dir = gate_root("conflict");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).expect("repo");
        init_git_repo(&repo);
        let source = "pub fn target() {\n    let value = 1;\n    println!(\"{value}\");\n}\n";
        fs::create_dir_all(repo.join("src")).expect("src");
        fs::write(repo.join("src/lib.rs"), source).expect("seed source");
        commit_all(&repo, "seed");

        let manager = WorktreeManager::new(&dir, &repo);
        let first = manager.create("child-first").expect("first worktree");
        let second = manager.create("child-second").expect("second worktree");
        let path = Path::new("src/lib.rs");
        fs::write(
            first.path().join(path),
            source.replace("let value = 1;", "let value = 42;"),
        )
        .expect("first edit");
        fs::write(
            second.path().join(path),
            source.replace("let value = 1;", "let value = 99;"),
        )
        .expect("second edit");

        let first_report = first.merge_to_main();
        assert!(first_report.ok, "first merge must be clean: {first_report:?}");
        assert!(fs::read_to_string(repo.join(path))
            .expect("main")
            .contains("let value = 42;"));

        let second_report = second.merge_to_main();
        assert!(
            !second_report.ok,
            "overlapping edit must be a conflict, got {second_report:?}"
        );
        assert_eq!(second_report.conflicts.len(), 1, "{second_report:?}");
        let conflict = &second_report.conflicts[0];
        assert_eq!(conflict.path, "src/lib.rs");
        assert_eq!(conflict.reason, "overlapping_edits");
        assert!(
            conflict.conflict_markers.contains("<<<<<<<")
                || conflict.conflict_markers.contains("======="),
            "冲突标记缺失：{}",
            conflict.conflict_markers
        );
        // 关键：主工作区仍是第一个子代理的版本，第二个的 99 没有静默覆盖。
        let merged = fs::read_to_string(repo.join(path)).expect("main after conflict");
        assert!(merged.contains("let value = 42;"), "{merged}");
        assert!(!merged.contains("let value = 99;"), "{merged}");

        first.cleanup().expect("cleanup first");
        second.cleanup().expect("cleanup second");
        assert_eq!(worktree_entries(&repo), 1, "冲突处理后同样不留 worktree");
        let metrics = manager.metrics();
        assert!(metrics.merge_conflict_count >= 1, "metrics={metrics:?}");
        println!("M9 conflict metrics: {metrics:?}");
        cleanup_gate(&dir);
    }

    #[test]
    fn non_git_fallback_mirrors_changes_and_cleans_up() {
        let dir = gate_root("mirror");
        let workspace = dir.join("plain");
        fs::create_dir_all(&workspace).expect("plain workspace");
        fs::write(workspace.join("notes.txt"), "before\n").expect("seed");

        let manager = WorktreeManager::new(&dir, &workspace);
        let handle = manager.create("mirror-child").expect("mirror worktree");
        assert_eq!(handle.kind(), WorktreeKind::Mirror);
        assert!(handle.path().join("notes.txt").exists(), "镜像必须带上已有文件");
        fs::write(handle.path().join("notes.txt"), "after\n").expect("edit mirror");
        fs::write(handle.path().join("new.txt"), "created\n").expect("new mirror file");

        let report = handle.merge_to_main();
        assert!(report.ok, "{report:?}");
        assert_eq!(
            fs::read_to_string(workspace.join("notes.txt")).expect("notes"),
            "after\n"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("new.txt")).expect("new"),
            "created\n"
        );
        handle.cleanup().expect("cleanup mirror");
        assert!(!handle.path().exists());
        assert_eq!(manager.reclaim_orphans().expect("reclaim"), 0);
        println!("M9 mirror metrics: {:?}", manager.metrics());
        cleanup_gate(&dir);
    }

    #[test]
    fn reclaim_orphans_removes_stale_worktree_directories() {
        let dir = gate_root("orphans");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).expect("repo");
        init_git_repo(&repo);
        fs::write(repo.join("a.txt"), "a\n").expect("seed");
        commit_all(&repo, "seed");

        let manager = WorktreeManager::new(&dir, &repo);
        let handle = manager.create("orphan-child").expect("worktree");
        // 模拟进程崩溃：目录还在、handle 丢失（不调用 cleanup）。
        assert!(handle.path().exists());
        handle.detach();
        drop(handle);
        let reclaimed = manager.reclaim_orphans().expect("reclaim");
        assert!(reclaimed >= 1, "至少回收一个孤儿目录");
        assert_eq!(worktree_entries(&repo), 1, "git 元数据也要被 prune");
        let metrics = manager.metrics();
        assert!(metrics.orphan_worktree_reclaimed >= 1, "metrics={metrics:?}");
        println!("M9 orphan metrics: {metrics:?}");
        cleanup_gate(&dir);
    }
}
