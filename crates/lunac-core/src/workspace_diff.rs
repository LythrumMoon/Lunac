//! Slice F3：`GET /api/workspace/diff` 的真实文件差异计算。
//!
//! 与 `change_review`（会话内 AI 改动的快照对比）不同，这里回答的是
//! 「这个文件相对**基线**到底改了什么」：
//!
//!   1. `git show HEAD:<rel>` —— 仓库基线（最常见的基线来源）；
//!   2. 逐回合检查点快照 —— `change_review` 里该文件最早那份 `.orig`；
//!   3. 两者都拿不到 ⇒ 文件确实是新增（`status: "A"`、`original: ""`）。
//!
//! `modified` 永远是当前磁盘内容。逐行差异复用 `change_review::diff_text`
//! 的 Myers 实现；本模块只负责切 hunk（`git diff -U3` 同口径）、数精确的
//! `additions` / `deletions`、以及定位 `firstChangedLine`（1-based，改动在
//! `modified` 侧的第一行行号 —— 供 Review / 聊天卡片「精准行跳转」用）。
//!
//! **绝不**把「没有基线」伪装成「整份文件全绿」：拿不到基线就是新增。

use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use crate::change_review::{self, DiffLine};

/// 单侧原文的返回上限（字符）。超出即截断并置 `truncated`。
const MAX_TEXT_CHARS: usize = 400_000;
/// hunk 上下文的未改动行数（与 `git diff -U3` 同口径）。
const HUNK_CONTEXT: usize = 3;

/// Windows `CREATE_NO_WINDOW`：GUI 宿主下跑 git 不闪黑框。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn git_command(root: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 从 `start` 往上找第一个含 `.git` 的目录。
fn git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

/// `git show HEAD:<rel>`：拿仓库基线。未跟踪 / 未提交 / 无仓库都返回 `None`。
fn git_show_head(root: &Path, rel: &str) -> Option<String> {
    let out = git_command(root)
        .arg("show")
        .arg(format!("HEAD:{rel}"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// `file` 相对 `root` 的 `/` 分隔写法（越界返回 `None`）。
fn relative_to(root: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(root).ok()?;
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => parts.push("..".to_string()),
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn truncate(text: &str) -> (String, bool) {
    if text.chars().count() <= MAX_TEXT_CHARS {
        return (text.to_string(), false);
    }
    let head: String = text.chars().take(MAX_TEXT_CHARS).collect();
    (head, true)
}

/// 一条差异行的 JSON：缺侧行号直接省略（前端 `oldLine?: number`）。
fn line_json(line: &DiffLine) -> Value {
    let kind = match line.sign {
        '+' => "add",
        '-' => "del",
        _ => "ctx",
    };
    let mut obj = json!({ "kind": kind, "text": line.text });
    if let Some(value) = line.old_line {
        obj["oldLine"] = json!(value);
    }
    if let Some(value) = line.new_line {
        obj["newLine"] = json!(value);
    }
    obj
}

/// `@@ -a,b +c,d @@`：纯增 / 纯删一侧的起始行沿用 git 约定（取前一行行号）。
fn hunk_header(lines: &[DiffLine], start: usize, end: usize) -> String {
    let mut old_start = None;
    let mut new_start = None;
    let mut old_count = 0u32;
    let mut new_count = 0u32;
    for line in &lines[start..end] {
        if let Some(value) = line.old_line {
            if old_start.is_none() {
                old_start = Some(value);
            }
            old_count += 1;
        }
        if let Some(value) = line.new_line {
            if new_start.is_none() {
                new_start = Some(value);
            }
            new_count += 1;
        }
    }
    let fallback = |pick: fn(&DiffLine) -> Option<u32>| -> u32 {
        lines[..start].iter().rev().find_map(pick).unwrap_or(0)
    };
    let old_start = old_start.unwrap_or_else(|| fallback(|line| line.old_line));
    let new_start = new_start.unwrap_or_else(|| fallback(|line| line.new_line));
    format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@")
}

/// 按 `HUNK_CONTEXT` 把完整差异行切成 hunk（相邻改动相距 ≤ 2×context 合并）。
fn build_hunks(lines: &[DiffLine]) -> Vec<Value> {
    let changed: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.sign != ' ')
        .map(|(index, _)| index)
        .collect();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for index in changed {
        let start = index.saturating_sub(HUNK_CONTEXT);
        let end = (index + HUNK_CONTEXT + 1).min(lines.len());
        match ranges.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => ranges.push((start, end)),
        }
    }
    ranges
        .into_iter()
        .map(|(start, end)| {
            json!({
                "header": hunk_header(lines, start, end),
                "lines": lines[start..end].iter().map(line_json).collect::<Vec<Value>>(),
            })
        })
        .collect()
}

/// `modified` 侧第一条被增 / 改 / 删的行号（1-based）。纯删除时返回删除发生处。
fn first_changed_line(lines: &[DiffLine]) -> u32 {
    let mut next_new = 1u32;
    for line in lines {
        match line.sign {
            '+' => return line.new_line.unwrap_or(next_new),
            '-' => return next_new,
            _ => {
                if let Some(value) = line.new_line {
                    next_new = value + 1;
                }
            }
        }
    }
    0
}

/// 计算 `<path>` 相对基线（git HEAD → 检查点快照 → 无）的真实差异。
///
/// `workspace` 为空时退化为「文件自身所在目录当根」。
pub fn diff(workspace: &str, path: &str, session: &str) -> Value {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": "path is required" });
    }
    let raw = PathBuf::from(trimmed);
    let root_buf = if workspace.trim().is_empty() {
        raw.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        PathBuf::from(workspace.trim())
    };
    let file = if raw.is_absolute() {
        raw
    } else {
        root_buf.join(raw)
    };

    let disk = std::fs::read(&file).ok();
    let modified_raw = disk
        .as_ref()
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned());

    // 基线 1：git HEAD。仓库根可能是 workspace 本身，也可能在它的上层。
    let rel = relative_to(&root_buf, &file);
    let git_base = git_root(&root_buf).and_then(|repo| {
        let inner_rel = relative_to(&repo, &file)?;
        git_show_head(&repo, &inner_rel)
    });
    // 基线 2：逐回合检查点快照（会话最早的「改前」原文）。
    let baseline = git_base.or_else(|| change_review::earliest_original(session, trimmed));
    let source = if baseline.is_some() { "baseline" } else { "none" };

    let original_full = baseline.unwrap_or_default();
    let on_disk = modified_raw.is_some();
    let modified_full = modified_raw.unwrap_or_default();

    // 拿不到基线 ⇒ 文件确实是新增（`A`）；有基线但磁盘文件没了 ⇒ 删除（`D`）。
    let status = if baseline_is_absent(&original_full, source) {
        "A"
    } else if !on_disk {
        "D"
    } else {
        "M"
    };

    let (original, truncated_a) = truncate(&original_full);
    let (modified, truncated_b) = truncate(&modified_full);

    let (lines_vec, additions, deletions, diff_truncated) =
        change_review::diff_text(&original_full, &modified_full);
    let first = first_changed_line(&lines_vec);
    let hunks = build_hunks(&lines_vec);

    json!({
        "ok": true,
        "path": file.to_string_lossy(),
        "workspace": root_buf.to_string_lossy(),
        "relativePath": rel,
        "status": status,
        "source": source,
        "original": original,
        "modified": modified,
        "additions": additions,
        "deletions": deletions,
        "firstChangedLine": first,
        "truncated": truncated_a || truncated_b || diff_truncated,
        "hunks": hunks,
    })
}

/// 基线缺失 ⇒ 新增文件（`status: "A"`）。
fn baseline_is_absent(original: &str, source: &str) -> bool {
    source == "none" && original.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::{Mutex, MutexGuard};

    /// 并行的 `git init` 子进程会在临时目录里互相抢锁（本机实测：`error launching git`）。
    /// 这里把用到 git 的用例串起来跑，保证默认并行测试下也稳定。
    static GIT_LOCK: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        GIT_LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("lunac-wsdiff-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git(repo: &Path, args: &[&str]) {
        let mut cmd = std::process::Command::new("git");
        cmd.arg("-C").arg(repo).args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.output().expect("git must be available");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn collect(value: &Value) -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut adds = Vec::new();
        let mut dels = Vec::new();
        let mut ctxs = Vec::new();
        for hunk in value["hunks"].as_array().expect("hunks") {
            for line in hunk["lines"].as_array().expect("hunk lines") {
                let text = line["text"].as_str().unwrap_or("").to_string();
                match line["kind"].as_str().unwrap_or("ctx") {
                    "add" => adds.push(text),
                    "del" => dels.push(text),
                    _ => ctxs.push(text),
                }
            }
        }
        (adds, dels, ctxs)
    }

    /// 真实 git 基线：改 1 行 + 删 1 行 + 增 1 行 ⇒ 精确的 additions / deletions /
    /// `del` 行 / `add` 行 / `firstChangedLine`（绝不是整份文件全绿）。
    #[test]
    fn git_baseline_diff_is_exact_not_all_green() {
        let _guard = serial();
        let repo = temp_dir("git");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "test@lunac.local"]);
        git(&repo, &["config", "user.name", "Lunac Test"]);
        let file = repo.join("demo.txt");
        fs::write(&file, "alpha\nbravo\ncharlie\ndelta\necho\nfoxtrot\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "initial"]);

        // charlie -> CHARLIE（改），echo 删除，末尾新增 golf。
        fs::write(&file, "alpha\nbravo\nCHARLIE\ndelta\nfoxtrot\ngolf\n").unwrap();

        let value = diff(repo.to_str().unwrap(), file.to_str().unwrap(), "");
        assert_eq!(value["ok"], true, "value={value}");
        assert_eq!(value["status"], "M");
        assert_eq!(value["source"], "baseline");
        assert_eq!(value["additions"], 2, "value={value}");
        assert_eq!(value["deletions"], 2, "value={value}");
        // 第一处改动是第 3 行（charlie 被 CHARLIE 取代）。
        assert_eq!(value["firstChangedLine"], 3);
        assert_eq!(value["original"], "alpha\nbravo\ncharlie\ndelta\necho\nfoxtrot\n");
        assert_eq!(value["modified"], "alpha\nbravo\nCHARLIE\ndelta\nfoxtrot\ngolf\n");

        let (adds, dels, ctxs) = collect(&value);
        assert_eq!(adds, vec!["CHARLIE".to_string(), "golf".to_string()]);
        assert_eq!(dels, vec!["charlie".to_string(), "echo".to_string()]);
        assert!(ctxs.contains(&"alpha".to_string()), "ctxs={ctxs:?}");
        assert!(ctxs.contains(&"foxtrot".to_string()), "ctxs={ctxs:?}");
        // 全绿回归守卫：新增行数必须远小于整份文件的行数。
        assert!(adds.len() < 6, "绝不是整份文件全绿：adds={adds:?}");
        assert!(value["hunks"].as_array().map(|h| !h.is_empty()).unwrap_or(false));
        let header = value["hunks"][0]["header"].as_str().unwrap_or("");
        assert!(header.starts_with("@@ -1,"), "header={header}");
    }

    /// 未跟踪的新文件 ⇒ `status: "A"`、`original: ""`、首行即改动行。
    #[test]
    fn untracked_file_is_marked_added_with_empty_original() {
        let _guard = serial();
        let repo = temp_dir("new");
        git(&repo, &["init"]);
        let file = repo.join("fresh.txt");
        fs::write(&file, "line one\nline two\n").unwrap();

        let value = diff(repo.to_str().unwrap(), file.to_str().unwrap(), "");
        assert_eq!(value["ok"], true, "value={value}");
        assert_eq!(value["status"], "A");
        assert_eq!(value["original"], "");
        assert_eq!(value["additions"], 2);
        assert_eq!(value["deletions"], 0);
        assert_eq!(value["firstChangedLine"], 1);
    }

    /// 未改动的已提交文件：0/0、没有 hunk、`firstChangedLine` 为 0。
    #[test]
    fn unchanged_file_has_empty_diff() {
        let _guard = serial();
        let repo = temp_dir("same");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "test@lunac.local"]);
        git(&repo, &["config", "user.name", "Lunac Test"]);
        let file = repo.join("same.txt");
        fs::write(&file, "one\ntwo\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "initial"]);

        let value = diff(repo.to_str().unwrap(), file.to_str().unwrap(), "");
        assert_eq!(value["status"], "M");
        assert_eq!(value["additions"], 0);
        assert_eq!(value["deletions"], 0);
        assert_eq!(value["firstChangedLine"], 0);
        assert_eq!(value["hunks"].as_array().map(Vec::len), Some(0));
    }
}
