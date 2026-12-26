//! 删会话时的级联清理（Batch 2 · 需求 3）。
//!
//! 为什么单开一个模块：`chat_history.rs` 已经 2100+ 行，删会话的 4 处残留与主删除路径
//! （SQLite `sessions` / `library::remove_session` / `mind_graph::detach_prefix`）是**并列**
//! 的清理项，不是它的内部实现。抽出来后既能独立单测（不需要真会话行），也不会把老文件
//! 往 1500 行红线推。
//!
//! 四条硬口径：
//!   · **id 安全校验**：含 `..`、`/`、`\`、驱动器冒号或空串的 id 一律拒绝清理
//!     （`join("")` 拿到的是父目录本身，删它等于删掉整棵残留根）；
//!   · **不存在静默忽略**（`NotFound` 不告警）；
//!   · **失败只打日志，不阻断主删除**（删会话本身已经在 SQLite 里成功了）；
//!   · 覆盖**新旧两套落点**（见 [`session_artifact_dirs`] / [`session_artifact_paths`]）。

use std::path::{Path, PathBuf};

/// 会话 id 是否安全到可以直接拼进路径（不允许任何分隔符 / 上级跳转 / 冒号 / 空串）。
pub fn is_safe_session_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && !trimmed.contains("..")
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.contains(':')
        && !trimmed.chars().any(char::is_control)
}

/// 与 `core-agent/src/prompt_layout.rs::safe_segment` 同口径的会话段
/// （turn 双快照 / tool-outputs / subagent 镜像目录都用它拼路径）。
fn safe_segment(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    if out.is_empty() {
        out.push_str("unnamed");
    }
    out
}

/// 与 `core-agent/src/checkpoint.rs::sanitize` 同口径的会话段（会话检查点文件名用）。
fn checkpoint_segment(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

/// 该会话需要清理的目录清单（先算清楚再动手，便于单测与日志）。
///
/// 覆盖 4 类残留 + 旧迁移路径：
///   1. `<root>/cache/checkpoints/<id>`（回合双快照实际落点，见 core-agent checkpoint.rs）
///      ＋ `<root>/state/checkpoints/<id>`（若旧版按会话建过子目录）；
///   2. `<root>/cache/tool-outputs/<id>`（超长工具输出落盘）；
///      以及逐槽隔离目录 `<root>/cache/tool-outputs/agent-<slot>/<id>`（见 [`session_artifact_paths`]）；
///   3. turn-journal：与 `chat.db` **同一个 SQLite 库**，不是目录 ⇒ 见 [`purge_journal_rows`]；
///   4. subagent 侧会话级镜像目录（引擎启用会话隔离时的落点，不存在就跳过）。
pub fn session_artifact_dirs(root: &Path, id: &str) -> Vec<PathBuf> {
    let safe = safe_segment(id);
    vec![
        crate::paths::cache_dir(root)
            .join("checkpoints")
            .join(&safe),
        crate::paths::checkpoints_dir(root).join(id),
        root.join("plugin-data")
            .join("ai")
            .join("tasks")
            .join("sessions")
            .join(id),
        crate::paths::tool_outputs_dir(root).join(&safe),
        crate::paths::cache_dir(root)
            .join("subagent-sessions")
            .join(&safe),
    ]
}

/// 会话检查点 JSON 文件里的会话段：`<13 位毫秒时间戳>-<session>.json`。
///
/// 必须按**第一个 `-`**切（session id 自己可能带 `-`，如 `m8-rewind-session`），
/// 不能只做后缀匹配 —— 否则删会话 `b` 会误删会话 `a-b` 的检查点。
fn checkpoint_file_belongs_to(name: &str, session_segment: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    let Some((stamp, session)) = stem.split_once('-') else {
        return false;
    };
    !stamp.is_empty()
        && stamp.chars().all(|ch| ch.is_ascii_digit())
        && session == session_segment
}

fn push_checkpoint_files_in(dir: &Path, session_segment: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if path.is_file() && checkpoint_file_belongs_to(name, session_segment) {
            out.push(path);
        }
    }
}

/// `<root>/state/checkpoints` 与 `<root>/plugin-data/ai/tasks/sessions`（含 `agent-<slot>`
/// 一层子目录）里属于该会话的检查点文件。
///
/// `core-agent/src/checkpoint.rs` 把这些会话检查点写成 `<ts>-<session>.json` 平铺文件，
/// 不是 `<id>/` 目录；只删目录会留下它们，重启 `--resume` 仍能捞到已删会话。
pub fn session_checkpoint_files(root: &Path, id: &str) -> Vec<PathBuf> {
    let segment = checkpoint_segment(id);
    let mut out = Vec::new();
    for base in [
        crate::paths::checkpoints_dir(root),
        root.join("plugin-data")
            .join("ai")
            .join("tasks")
            .join("sessions"),
    ] {
        push_checkpoint_files_in(&base, &segment, &mut out);
        let Ok(entries) = std::fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                push_checkpoint_files_in(&path, &segment, &mut out);
            }
        }
    }
    out
}

/// 一次清理真正要删的全部路径：目录清单 + 会话检查点文件 + 逐槽 tool-outputs 子目录。
pub fn session_artifact_paths(root: &Path, id: &str) -> Vec<PathBuf> {
    let mut paths = session_artifact_dirs(root, id);
    paths.extend(session_checkpoint_files(root, id));
    let safe = safe_segment(id);
    let tool_outputs = crate::paths::tool_outputs_dir(root);
    if let Ok(entries) = std::fs::read_dir(&tool_outputs) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if path.is_dir() && name.starts_with("agent-") {
                let slot_session = path.join(&safe);
                if slot_session.exists() {
                    paths.push(slot_session);
                }
            }
        }
    }
    paths
}

/// 安全删掉一批路径（目录 / 文件都吃），返回成功清掉的条数。
///
/// 不存在静默跳过；真失败只 `eprintln!` 记日志 —— 删会话已经成功，清理残留是尽力而为。
pub fn purge_paths(paths: &[PathBuf]) -> usize {
    let mut removed = 0usize;
    for path in paths {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        let result = if meta.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        match result {
            Ok(()) => removed += 1,
            // 竞态下别的线程已经删掉 ⇒ 不算失败。
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!(
                "[lunac-history] 清理会话残留失败（{}）: {error}",
                path.display()
            ),
        }
    }
    removed
}

/// 清掉 `turn-journal` 里该 session 的 `turn_runs` 行（`state/chat.db` 同一个库）。
///
/// `turn_events` / `turn_tools` 通过 `run_id` 关联，先删子表再删主表。
/// 库里还没有 journal 表（老库 / 未跑过带 journal 的回合）时静默返回 0。
pub fn purge_journal_rows(root: &Path, id: &str) -> Result<usize, String> {
    let db = crate::chat_history::db_path(root);
    if !db.exists() {
        return Ok(0);
    }
    let conn = rusqlite::Connection::open(&db)
        .map_err(|e| format!("打开 {} 清理 journal 失败: {e}", db.display()))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let mut removed = 0usize;
    let run_ids: Vec<String> = {
        let Ok(mut stmt) = conn.prepare("SELECT run_id FROM turn_runs WHERE session_id = ?1")
        else {
            // journal 表还不存在 ⇒ 没东西可清。
            return Ok(0);
        };
        stmt.query_map(rusqlite::params![id], |row| row.get::<_, String>(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    };
    for run_id in &run_ids {
        for table in ["turn_events", "turn_tools"] {
            let sql = format!("DELETE FROM {table} WHERE run_id = ?1");
            if let Ok(rows) = conn.execute(&sql, rusqlite::params![run_id]) {
                removed += rows;
            }
        }
    }
    if let Ok(rows) = conn.execute(
        "DELETE FROM turn_runs WHERE session_id = ?1",
        rusqlite::params![id],
    ) {
        removed += rows;
    }
    Ok(removed)
}

/// 一次删会话的完整残留清理：4 类目录 / 文件 + journal 行。
///
/// 返回 `(清掉的路径数, 清掉的 journal 行数)`，供测试断言与日志使用。
pub fn purge_session_artifacts(root: &Path, id: &str) -> (usize, usize) {
    if !is_safe_session_id(id) {
        eprintln!("[lunac-history] 拒绝清理不安全的会话 id（{id:?}）");
        return (0, 0);
    }
    let paths = session_artifact_paths(root, id);
    let removed_paths = purge_paths(&paths);
    let removed_rows = match purge_journal_rows(root, id) {
        Ok(rows) => rows,
        Err(reason) => {
            eprintln!("[lunac-history] 清理 turn-journal 失败（{id}）: {reason}");
            0
        }
    };
    (removed_paths, removed_rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-chat-cascade-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn unsafe_ids_are_rejected() {
        for bad in ["", "  ", "..", "a/../../etc", "sess/1", "sess\\1", "c:evil"] {
            assert!(!is_safe_session_id(bad), "{bad:?} 不该被允许拼进删路径");
        }
        assert!(is_safe_session_id("sess_20208_1798222080451"));
        assert!(is_safe_session_id("abc-123"));
    }

    #[test]
    fn rejects_unsafe_id_without_touching_disk() {
        let root = temp_root("unsafe");
        let victim = root.join("state").join("checkpoints").join("keep");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("x.json"), "{}").unwrap();
        // `..` 会让 join 指向上级目录，必须被拒。
        assert_eq!(purge_session_artifacts(&root, ".."), (0, 0));
        assert!(victim.join("x.json").exists(), "拒绝后磁盘必须原封不动");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn removes_all_artifact_locations_and_checkpoint_files() {
        let root = temp_root("all4");
        let id = "sess_1_2";
        let dirs = session_artifact_dirs(&root, id);
        assert!(dirs.len() >= 4, "四类残留点都要列出来");
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("leftover.txt"), "x").unwrap();
        }
        // 真正的回合双快照落在 cache/checkpoints/<id>（不是 state/checkpoints/<id>）。
        let snapshot_dir = root.join("cache/checkpoints").join(&id);
        assert!(dirs.contains(&snapshot_dir), "必须包含 cache/checkpoints/<id>");
        // 会话检查点平铺文件：root 与 agent slot 子目录各一份。
        let state_cp = root.join("state/checkpoints");
        let slot_cp = state_cp.join("agent-main");
        std::fs::create_dir_all(&slot_cp).unwrap();
        let root_cp_file = state_cp.join(format!("1700000000000-{id}.json"));
        let slot_cp_file = slot_cp.join(format!("1700000000001-{id}.json"));
        // 别的会话（后缀相同但前缀更长）不得误删。
        let other_cp_file = state_cp.join("1700000000002-other-sess_1_2.json");
        for file in [&root_cp_file, &slot_cp_file, &other_cp_file] {
            std::fs::write(file, "{}").unwrap();
        }
        // 逐槽 tool-outputs 子目录。
        let slot_output = crate::paths::tool_outputs_dir(&root)
            .join("agent-main")
            .join(id);
        std::fs::create_dir_all(&slot_output).unwrap();
        std::fs::write(slot_output.join("spill.log"), "x").unwrap();

        let (paths, _rows) = purge_session_artifacts(&root, id);
        assert!(paths >= dirs.len() + 3, "目录 + 检查点文件 + 逐槽目录都应清掉: {paths}");
        for dir in &dirs {
            assert!(!dir.exists(), "{} 应已删除", dir.display());
        }
        assert!(!root_cp_file.exists(), "root 会话检查点文件应删除");
        assert!(!slot_cp_file.exists(), "agent slot 会话检查点文件应删除");
        assert!(other_cp_file.exists(), "别的会话检查点文件不能误删");
        assert!(!slot_output.exists(), "逐槽 tool-outputs 会话目录应删除");

        // 别人的目录不受影响。
        let other = crate::paths::tool_outputs_dir(&root).join("sess_other");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(purge_session_artifacts(&root, id).0, 0);
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_artifacts_are_silently_ignored() {
        let root = temp_root("missing");
        assert_eq!(purge_session_artifacts(&root, "sess_never_existed"), (0, 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn checkpoint_file_matcher_does_not_confuse_suffix_ids() {
        assert!(checkpoint_file_belongs_to("1700000000000-b.json", "b"));
        assert!(!checkpoint_file_belongs_to("1700000000000-a-b.json", "b"));
        assert!(!checkpoint_file_belongs_to("not-a-stamp-b.json", "b"));
        assert!(!checkpoint_file_belongs_to("1700000000000-b.txt", "b"));
    }

    #[test]
    fn journal_rows_for_the_session_are_deleted() {
        let root = temp_root("journal");
        let journal_db = crate::chat_history::db_path(&root);
        std::fs::create_dir_all(journal_db.parent().unwrap()).unwrap();
        let journal = turn_journal::Journal::open(&journal_db).expect("open journal");
        for (run, session) in [("r1", "sess_a"), ("r2", "sess_a"), ("r3", "sess_b")] {
            journal.begin_run(run, session, 1, "{}").expect("begin");
            journal
                .append_event(run, "running", "tool_begin", "{}")
                .expect("append event");
        }
        // 表结构断言：运行时确实存在 journal 表，避免测试只测到静默分支。
        let conn = rusqlite::Connection::open(&journal_db).unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'turn_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(tables >= 3, "journal tables must exist, got {tables}");
        drop(conn);

        let (_, rows) = purge_session_artifacts(&root, "sess_a");
        assert!(rows > 0, "该会话的 journal 行应被删除");
        assert!(
            journal.run_record("r1").expect("read").is_none(),
            "sess_a 的 run 行必须清掉"
        );
        assert!(
            journal.run_record("r3").expect("read").is_some(),
            "别的会话的行不能动"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
