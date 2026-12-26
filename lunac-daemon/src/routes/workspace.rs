//! Slice F3：工作区级真实文件差异路由。
//!
//! `GET /api/workspace/diff?path=<file>&workspace=<root>&sessionId=<optional>`
//!
//! 与 `/api/review/diff`（会话内快照对比）互补：这里给出「这个文件相对基线到底改了
//! 什么」的完整真实差异 —— git HEAD（或检查点快照）当 `original`，当前磁盘文件当
//! `modified`，逐行 Myers 差异切成 hunk，并带精确 `additions` / `deletions` /
//! `firstChangedLine`（供 Review 面板与聊天卡片「精准行跳转」）。

use std::path::Path;

use crate::routes::{query_param, Response};

/// `GET /api/workspace/diff`：参数缺失只有 `path` 是硬要求，其余可缺省。
pub fn diff(target: &str) -> Response {
    let Some(path) = query_param(target, "path") else {
        return Response::error("400 Bad Request", "path query parameter is required");
    };
    if path.trim().is_empty() {
        return Response::error("400 Bad Request", "path query parameter is required");
    }
    let workspace = query_param(target, "workspace").unwrap_or_default();
    let session = query_param(target, "sessionId").unwrap_or_default();
    Response::ok(lunac_core::workspace_diff::diff(&workspace, &path, &session))
}

/// `GET /api/workspace/diff` 的路由分发（目前只有这一个动作）。
pub fn dispatch(_root: &Path, method: &str, rest: &str, target: &str, _body: &[u8]) -> Response {
    match (method, rest) {
        ("GET", "diff") => diff(target),
        _ => Response::error("404 Not Found", "unknown workspace action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    /// 并行 `git init` 会互相抢锁；带 git 的用例串行跑。
    static GIT_LOCK: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        GIT_LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn temp_repo(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("lunac-wsroute-{tag}-{}", std::process::id()));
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
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().expect("git must be available");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// 路由返回精确的真实差异（改 1 行 / 删 1 行 / 增 1 行），而不是整份文件全绿。
    #[test]
    fn diff_route_returns_exact_hunks_and_first_changed_line() {
        let _guard = serial();
        let repo = temp_repo("diff");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "test@lunac.local"]);
        git(&repo, &["config", "user.name", "Lunac Test"]);
        let file = repo.join("lib.txt");
        fs::write(&file, "one\ntwo\nthree\nfour\nfive\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "initial"]);
        fs::write(&file, "one\nTWO\nthree\nfive\nsix\n").unwrap();

        let target = format!(
            "/api/workspace/diff?path={}&workspace={}",
            file.to_string_lossy().replace('\\', "%5C"),
            repo.to_string_lossy().replace('\\', "%5C"),
        );
        let response = dispatch(&repo, "GET", "diff", &target, b"");
        assert_eq!(response.status, "200 OK");
        let value: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true, "value={value}");
        assert_eq!(value["status"], "M");
        assert_eq!(value["additions"], 2, "value={value}");
        assert_eq!(value["deletions"], 2, "value={value}");
        assert_eq!(value["firstChangedLine"], 2);

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn diff_route_requires_path() {
        let repo = temp_repo("nopath");
        let response = dispatch(&repo, "GET", "diff", "/api/workspace/diff", b"");
        assert_eq!(response.status, "400 Bad Request");
        let _ = fs::remove_dir_all(&repo);
    }
}
