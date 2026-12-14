//! E9：真实大仓长稳压测 —— M9 三路真实 Worktree 并发写 + M11 常驻 LSP 热池。
//!
//! 默认只跑一个毫秒级接口冒烟测试（保证 `worktree` / `lsp_pool` 公共 API 编译通过）。
//! 真实压测默认 `#[ignore]`，因为会克隆 `D:\cc\lunac-master` 并拉起多个真实子进程：
//!
//! ```text
//! cd crates/lunac-core
//! cargo test -j 1 --test e9_worktree_lsp_stress
//! cargo test -j 1 --test e9_worktree_lsp_stress -- --ignored --nocapture --test-threads=1
//! ```
//!
//! 实测口径（全部真实执行，不伪造）：
//!   · M9：`git clone --local --no-hardlinks` 最新 HEAD 到 `%TEMP%\lunac-e9-stress`，
//!     `std::thread::scope` 真并发拉起 `child-1/2/3`，各自修改互不冲突的文件后依次三方
//!     合并；再追加 2 路同文件同行的真冲突，验证 `ConflictReport` 且主仓不被静默覆盖；
//!   · M11：先探测本机 `rust-analyzer` / `typescript-language-server`；两者都不可用时，
//!     用 `lunac_core::lsp_pool::WarmLspPool` 对接一个**真实 Node.js JSON-RPC stdio
//!     诊断子进程**，连续 20 次增量编辑跑热池，再验证 1 次超时非阻塞降级。
//!
//! 环境变量：`LUNAC_E9_SOURCE` 可覆盖被克隆的真实仓库（默认 `D:\cc\lunac-master`）。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::Value;

use lunac_core::lsp_pool::{
    find_on_path, LspLanguage, LspTransport, Recv, WarmLspPool, LIVE_DIAG_BUDGET_MS,
};
use lunac_core::worktree::{WorktreeManager, WorktreeMetricsSnapshot};

// ── 通用小工具 ────────────────────────────────────────────────────

/// 测试临时目录守卫：`clean()` 显式删除；panic 时 Drop 兜底，绝不残留。
struct TempGuard {
    paths: Vec<PathBuf>,
}

impl TempGuard {
    fn new(paths: Vec<PathBuf>) -> Self {
        for path in &paths {
            let _ = fs::remove_dir_all(path);
        }
        Self { paths }
    }

    fn clean(&self) {
        for path in &self.paths {
            let _ = fs::remove_dir_all(path);
        }
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        self.clean();
    }
}

#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn no_window(_cmd: &mut Command) {}

/// 在 `dir` 里跑一条 git 命令，非零退出码返回 stderr。
fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let output = cmd
        .output()
        .map_err(|error| format!("git {} spawn failed: {error}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("git {} failed: {stderr}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `git worktree list --porcelain` 里的 worktree 条目数（主工作区算 1）。
fn worktree_entry_count(repo: &Path) -> usize {
    run_git(repo, &["worktree", "list", "--porcelain"])
        .expect("git worktree list")
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
}

/// `<root>/cache/worktrees` 下残留的工作目录数（点号目录属于内部临时区，不计）。
fn orphan_dir_count(worktrees_root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(worktrees_root) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            !name.starts_with('.')
                && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
        })
        .count()
}

/// `git clone --local --no-hardlinks` 一份真实仓库（跨盘时由 Git 自己复制对象）。
fn clone_local(source: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let source_text = source.to_string_lossy().to_string();
    let target_text = target.to_string_lossy().to_string();
    let mut cmd = Command::new("git");
    cmd.args([
        "clone",
        "--local",
        "--no-hardlinks",
        &source_text,
        &target_text,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    no_window(&mut cmd);
    let output = cmd
        .output()
        .map_err(|error| format!("git clone spawn failed: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git clone failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

fn percentile(samples: &[u64], pct: usize) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let rank = ((sorted.len() - 1) * pct) / 100;
    sorted[rank.min(sorted.len() - 1)]
}

// ── M11：可注入的真实子进程传输（Node.js JSON-RPC stdio 诊断 server）──

/// 一个轻量但**真实**的语言服务器子进程：
///   · 读 `Content-Length` 帧、回 `initialize`、收 `didOpen` / `didChange`；
///   · 扫描全文，每个含 `BROKEN` 的行回一条 Error 诊断（用于验证增量过滤）；
///   · 文本含 `SLOW_DIAGNOSTIC` 时故意延迟 700ms 再 publish（用于超时降级实测）。
const LSP_SERVER_JS: &str = r#"
let buf = Buffer.alloc(0);
function send(msg) {
  const body = JSON.stringify(msg);
  process.stdout.write("Content-Length: " + Buffer.byteLength(body) + "\r\n\r\n" + body);
}
function handle(msg) {
  const method = msg.method || "";
  if (method === "initialize") {
    send({ jsonrpc: "2.0", id: msg.id, result: { capabilities: { textDocumentSync: 1 } } });
    return;
  }
  if (method === "initialized") return;
  if (method === "shutdown") {
    send({ jsonrpc: "2.0", id: msg.id, result: null });
    return;
  }
  if (method === "exit") process.exit(0);
  if (method === "textDocument/didOpen" || method === "textDocument/didChange") {
    const uri = msg.params.textDocument.uri;
    const text = method === "textDocument/didOpen"
      ? msg.params.textDocument.text
      : msg.params.contentChanges[0].text;
    const delay = text.indexOf("SLOW_DIAGNOSTIC") >= 0 ? 700 : 0;
    const diagnostics = [];
    text.split(/\r?\n/).forEach(function (line, index) {
      const broken = line.indexOf("BROKEN");
      if (broken >= 0) {
        diagnostics.push({
          range: { start: { line: index, character: broken }, end: { line: index, character: broken + 6 } },
          severity: 1,
          message: "synthetic type error at line " + (index + 1)
        });
      }
    });
    setTimeout(function () {
      send({ jsonrpc: "2.0", method: "textDocument/publishDiagnostics", params: { uri: uri, diagnostics: diagnostics } });
    }, delay);
  }
}
process.stdin.on("data", function (chunk) {
  buf = Buffer.concat([buf, chunk]);
  for (;;) {
    const headerEnd = buf.indexOf("\r\n\r\n");
    if (headerEnd < 0) break;
    const header = buf.slice(0, headerEnd).toString("ascii");
    const match = /Content-Length:\s*(\d+)/i.exec(header);
    if (!match) { buf = buf.slice(headerEnd + 4); continue; }
    const length = parseInt(match[1], 10);
    if (buf.length < headerEnd + 4 + length) break;
    const body = buf.slice(headerEnd + 4, headerEnd + 4 + length).toString("utf8");
    buf = buf.slice(headerEnd + 4 + length);
    try { handle(JSON.parse(body)); } catch (error) { process.stderr.write(String(error)); }
  }
});
"#;

fn read_frame<R: BufRead>(reader: &mut R) -> std::io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse::<usize>().ok();
        }
    }
    let Some(length) = content_length else {
        return Ok(None);
    };
    if length > 16 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "LSP frame too large",
        ));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice::<Value>(&body)
        .map(Some)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

fn write_frame<W: Write>(writer: &mut W, msg: &Value) -> std::io::Result<()> {
    let body = msg.to_string();
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()
}

struct NodeTransport {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
}

impl NodeTransport {
    fn spawn(program: &Path, workspace: &Path) -> Result<Self, String> {
        let mut cmd = Command::new(program);
        cmd.arg("-e")
            .arg(LSP_SERVER_JS)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // 服务端日志不进测试输出；stdout 必须独占 JSON-RPC。
            .stderr(Stdio::null());
        no_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|error| format!("spawn {}: {error}", program.display()))?;
        let stdin = child.stdin.take().ok_or("LSP stdin 不可用")?;
        let stdout = child.stdout.take().ok_or("LSP stdout 不可用")?;
        let (tx, rx) = mpsc::channel::<Value>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_frame(&mut reader) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, stdin, rx })
    }
}

impl LspTransport for NodeTransport {
    fn send(&mut self, msg: &Value) -> Result<(), String> {
        write_frame(&mut self.stdin, msg).map_err(|error| format!("write: {error}"))
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        match self.rx.recv_timeout(timeout) {
            Ok(msg) => Recv::Msg(msg),
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }
}

impl Drop for NodeTransport {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 探测外部 LSP：既要在 PATH 上，还要 `--version` 真能成功（排除损坏 shim）。
fn probe_external_lsp(name: &str) -> Result<PathBuf, String> {
    let path = find_on_path(name).ok_or_else(|| format!("{name}: not-on-path"))?;
    let mut cmd = Command::new(&path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let output = cmd
        .output()
        .map_err(|error| format!("{name}: spawn-failed: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format!(
            "{}: --version exit={:?} stderr={}",
            path.display(),
            output.status.code(),
            stderr.trim()
        ));
    }
    let joined = format!("{stdout}{stderr}").to_ascii_lowercase();
    if !joined.contains(name) {
        return Err(format!(
            "{}: --version 输出不含服务器名: {}",
            path.display(),
            joined.trim()
        ));
    }
    Ok(path)
}

/// 连续 20 次增量编辑；`strict` 用于脚本化 Node server（断言每轮都拿到本次新诊断）。
fn hot_edit_samples(
    pool: &WarmLspPool,
    workspace: &Path,
    file: &Path,
    initial: &str,
    typescript: bool,
    strict: bool,
) -> Vec<u64> {
    let mut text = initial.to_string();
    let mut samples = Vec::new();
    for index in 0..20 {
        // 每轮之间插入空行 + 注释：上一轮报错行落在本轮 near 窗口（±2 行）之外，
        // 因此每轮都只应命中「本轮新增」的 1 条诊断。
        text.push_str(&format!("\n// ---- incremental edit {index} ----\n"));
        if typescript {
            text.push_str(&format!(
                "export function broken_{index}(): void {{ const value = BROKEN; }}\n"
            ));
        } else {
            text.push_str(&format!("pub fn broken_{index}() {{ BROKEN }}\n"));
        }
        fs::write(file, &text).expect("write incremental edit");
        let line = text.lines().count() as u32;
        let result = pool.live_diagnostics(workspace, file, &text, Some((line, line)));
        if strict {
            assert!(!result.timed_out, "iteration {index}: {result:?}");
            assert_eq!(result.reason, "ok", "iteration {index}: {result:?}");
            assert!(result.errors >= 1, "iteration {index}: {result:?}");
            let block = result.block.as_deref().unwrap_or("");
            assert!(
                block.contains("synthetic type error"),
                "iteration {index}: {block}"
            );
        }
        samples.push(result.latency_ms);
    }
    samples
}

// ── 默认快速冒烟（常规 CI 必跑）────────────────────────────────────

#[test]
fn interfaces_compile_and_defaults_are_fail_open() {
    assert_eq!(LIVE_DIAG_BUDGET_MS, 500);
    assert!(find_on_path("lunac-e9-definitely-missing-lsp").is_none());

    let pool = WarmLspPool::with_factory(Box::new(|_language, _workspace| {
        Err("no-server".to_string())
    }));
    let started = Instant::now();
    let result = pool.live_diagnostics(
        Path::new("D:/lunac-e9-fast"),
        Path::new("D:/lunac-e9-fast/lib.rs"),
        "fn main() {}",
        None,
    );
    assert_eq!(result.reason, "no-server");
    assert!(!result.timed_out);
    assert_eq!(result.errors, 0);
    assert!(result.block.is_none());
    assert!(started.elapsed() < Duration::from_millis(500));

    let state = std::env::temp_dir().join("lunac-e9-fast-state");
    let base = std::env::temp_dir().join("lunac-e9-fast-base");
    let manager = WorktreeManager::new(&state, &base);
    let snapshot: WorktreeMetricsSnapshot = manager.metrics();
    assert_eq!(snapshot, WorktreeMetricsSnapshot::default());
}

// ── M9：真实大仓三路并发写 + 两路真冲突 ────────────────────────────

#[test]
#[ignore = "real-machine E9 stress: clones D:\\cc\\lunac-master and runs real worktree load"]
fn e9_m9_real_worktree_stress() {
    let source = std::env::var_os("LUNAC_E9_SOURCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"D:\cc\lunac-master"));
    assert!(
        source.join(".git").is_dir(),
        "source repo not found: {}",
        source.display()
    );

    let temp = std::env::temp_dir();
    let clone_dir = temp.join("lunac-e9-stress");
    let state_dir = temp.join("lunac-e9-stress-state");
    let conflict_state_dir = temp.join("lunac-e9-stress-conflict-state");
    let guard = TempGuard::new(vec![
        clone_dir.clone(),
        state_dir.clone(),
        conflict_state_dir.clone(),
    ]);

    let clone_started = Instant::now();
    clone_local(&source, &clone_dir).expect("clone real repository");
    let clone_ms = clone_started.elapsed().as_millis();
    let head = run_git(&clone_dir, &["rev-parse", "HEAD"]).expect("HEAD");
    println!(
        "E9-M9 clone source={} clone_ms={clone_ms} head={}",
        source.display(),
        head.trim()
    );

    // ── 1) 三路真并发 create + 各自修改互不冲突的文件 + 并发读取校验 ──
    let manager = WorktreeManager::new(&state_dir, &clone_dir);
    let files = [
        "README.md",
        "docs/AGENT-EXCELLENCE-ROADMAP.md",
        "crates/lunac-core/Cargo.toml",
    ];
    let child_ids = ["child-1", "child-2", "child-3"];
    let phase_started = Instant::now();
    let mut handles = Vec::new();
    std::thread::scope(|scope| {
        let mut joins = Vec::new();
        for index in 0..3 {
            let manager = manager.clone();
            let child_id = child_ids[index].to_string();
            let file = files[index].to_string();
            joins.push(scope.spawn(move || {
                let create_started = Instant::now();
                let handle = manager
                    .create(&child_id)
                    .unwrap_or_else(|error| panic!("create {child_id}: {error}"));
                let create_wall_ms = create_started.elapsed().as_millis();

                let path = handle.path().join(&file);
                let original = fs::read_to_string(&path).expect("read original file");
                let edited = format!(
                    "{original}\n// E9 concurrent marker from {child_id} (child worktree only)\n"
                );
                fs::write(&path, edited).expect("write child file");

                // 并发读取校验：自己的文件 + 同伴的未冲突文件。
                let body = fs::read_to_string(&path).expect("read back child file");
                assert!(body.contains(&format!("E9 concurrent marker from {child_id}")));
                let peer = handle.path().join(files[(index + 1) % 3]);
                let peer_body = fs::read_to_string(&peer).expect("read peer file");
                assert!(!peer_body.is_empty());
                (handle, create_wall_ms)
            }));
        }
        for join in joins {
            handles.push(join.join().expect("concurrent worktree worker"));
        }
    });
    let concurrent_phase_ms = phase_started.elapsed().as_millis();
    let create_snapshot = manager.metrics();
    let create_wall: Vec<u128> = handles.iter().map(|(_, wall)| *wall).collect();
    println!(
        "E9-M9 create concurrent_phase_ms={concurrent_phase_ms} per_child_create_ms={create_wall:?} api_worktree_create_ms={}",
        create_snapshot.worktree_create_ms
    );

    // ── 2) 依次三方合并回主仓，验证 3/3 全部落盘、0 冲突 ──
    let mut merge_ms_total = 0u64;
    let mut applied_total = 0usize;
    let mut merge_clean = 0usize;
    for (handle, _) in &handles {
        let report = handle.merge_to_main();
        merge_ms_total += report.elapsed_ms;
        assert!(report.ok, "merge must be clean: {report:?}");
        assert!(report.conflicts.is_empty(), "unexpected conflict: {report:?}");
        applied_total += report.applied_files.len();
        merge_clean += 1;
        println!(
            "E9-M9 merge child={} ok={} applied={:?} elapsed_ms={}",
            handle.child_id(),
            report.ok,
            report.applied_files,
            report.elapsed_ms
        );
    }
    assert_eq!(merge_clean, 3);
    assert_eq!(applied_total, 3, "3/3 变更必须全部合入");
    for (index, (handle, _)) in handles.iter().enumerate() {
        let body = fs::read_to_string(clone_dir.join(files[index])).expect("merged file");
        assert!(
            body.contains(&format!("E9 concurrent marker from {}", handle.child_id())),
            "{} 未合入",
            files[index]
        );
    }
    println!(
        "E9-M9 merge_summary merges={merge_clean} applied_files={applied_total} merge_ms={merge_ms_total} git_or_lock_conflicts=0"
    );

    // ── 3) 清理 + 0 孤儿残留校验 ──
    let before_cleanup = manager.metrics();
    for (handle, _) in &handles {
        handle.cleanup().expect("cleanup worktree");
    }
    let after_cleanup = manager.metrics();
    let cleanup_ms = after_cleanup
        .worktree_cleanup_ms
        .saturating_sub(before_cleanup.worktree_cleanup_ms);
    let worktrees_root = manager.worktrees_root();
    let dir_orphans = orphan_dir_count(&worktrees_root);
    let reclaimed = manager.reclaim_orphans().expect("reclaim orphans");
    let entries = worktree_entry_count(&clone_dir);
    assert_eq!(entries, 1, "清理后 git worktree list 只应剩主工作区");
    assert_eq!(dir_orphans, 0, "缓存目录不允许残留 worktree 目录");
    assert_eq!(reclaimed, 0, "正常清理后不应需要回收孤儿");
    println!(
        "E9-M9 cleanup worktree_cleanup_ms={cleanup_ms} git_worktree_entries={entries} cache_orphan_dirs={dir_orphans} orphan_worktree_reclaimed={reclaimed} merge_clean_count={} merge_conflict_count={}",
        after_cleanup.merge_clean_count, after_cleanup.merge_conflict_count
    );

    // 还原克隆工作树，给 2 路真冲突压测一个干净 HEAD。
    run_git(&clone_dir, &["reset", "--hard", "HEAD"]).expect("reset clone");
    let status = run_git(&clone_dir, &["status", "--porcelain"]).expect("git status");
    assert!(status.trim().is_empty(), "clone not clean: {status}");

    // ── 4) 两路真冲突：两个 worktree 同时改同一文件同一行 ──
    let conflict_manager = WorktreeManager::new(&conflict_state_dir, &clone_dir);
    let conflict_started = Instant::now();
    let original = fs::read_to_string(clone_dir.join("README.md")).expect("README");
    assert!(original.starts_with("# Lunac"), "unexpected README head");
    let first_text = original.replacen("# Lunac", "# Lunac (E9 child-a)", 1);
    let second_text = original.replacen("# Lunac", "# Lunac (E9 child-b)", 1);

    let (first, second) = std::thread::scope(|scope| {
        let manager_a = conflict_manager.clone();
        let manager_b = conflict_manager.clone();
        let text_a = first_text.clone();
        let text_b = second_text.clone();
        let join_a = scope.spawn(move || {
            let handle = manager_a.create("child-a").expect("create child-a");
            fs::write(handle.path().join("README.md"), &text_a).expect("child-a write");
            handle
        });
        let join_b = scope.spawn(move || {
            let handle = manager_b.create("child-b").expect("create child-b");
            fs::write(handle.path().join("README.md"), &text_b).expect("child-b write");
            handle
        });
        (
            join_a.join().expect("child-a thread"),
            join_b.join().expect("child-b thread"),
        )
    });
    let conflict_phase_ms = conflict_started.elapsed().as_millis();

    let first_report = first.merge_to_main();
    assert!(first_report.ok, "first merge must be clean: {first_report:?}");
    assert!(fs::read_to_string(clone_dir.join("README.md"))
        .expect("main README")
        .contains("# Lunac (E9 child-a)"));

    let second_report = second.merge_to_main();
    assert!(
        !second_report.ok,
        "same-line edits must conflict: {second_report:?}"
    );
    assert_eq!(second_report.conflicts.len(), 1, "{second_report:?}");
    let conflict = &second_report.conflicts[0];
    assert_eq!(conflict.path, "README.md");
    assert_eq!(conflict.reason, "overlapping_edits");
    assert!(
        conflict.conflict_markers.contains("<<<<<<<")
            && conflict.conflict_markers.contains("=======")
            && conflict.conflict_markers.contains(">>>>>>>"),
        "conflict markers missing: {}",
        conflict.conflict_markers
    );
    let merged_main = fs::read_to_string(clone_dir.join("README.md")).expect("main after conflict");
    assert!(merged_main.contains("# Lunac (E9 child-a)"));
    assert!(
        !merged_main.contains("# Lunac (E9 child-b)"),
        "conflict must never silently overwrite main"
    );

    let conflict_before_cleanup = conflict_manager.metrics();
    first.cleanup().expect("cleanup child-a");
    second.cleanup().expect("cleanup child-b");
    let conflict_after_cleanup = conflict_manager.metrics();
    let conflict_cleanup_ms = conflict_after_cleanup
        .worktree_cleanup_ms
        .saturating_sub(conflict_before_cleanup.worktree_cleanup_ms);
    let conflict_dir_orphans = orphan_dir_count(&conflict_manager.worktrees_root());
    let conflict_reclaimed = conflict_manager
        .reclaim_orphans()
        .expect("reclaim conflict orphans");
    let conflict_entries = worktree_entry_count(&clone_dir);
    assert_eq!(conflict_entries, 1);
    assert_eq!(conflict_dir_orphans, 0);
    assert_eq!(conflict_reclaimed, 0);
    println!(
        "E9-M9 conflict phase_ms={conflict_phase_ms} conflict_reason={} markers_len={} reported_paths={} worktree_cleanup_ms={conflict_cleanup_ms} git_worktree_entries={conflict_entries} cache_orphan_dirs={conflict_dir_orphans} orphan_worktree_reclaimed={conflict_reclaimed} merge_conflict_count={}",
        conflict.reason,
        conflict.conflict_markers.len(),
        second_report.conflicts.len(),
        conflict_after_cleanup.merge_conflict_count
    );

    // ── 5) 临时克隆与缓存彻底清理 ──
    drop(first);
    drop(second);
    drop(conflict_manager);
    drop(manager);
    guard.clean();
    assert!(!clone_dir.exists(), "temp clone must be removed");
    assert!(!state_dir.exists(), "state dir must be removed");
    assert!(
        !conflict_state_dir.exists(),
        "conflict state dir must be removed"
    );
    println!("E9-M9 temp_cleanup clone_removed=true state_removed=true");
}

// ── M11：常驻 LSP 池 20 次增量诊断热池压测 ─────────────────────────

#[test]
#[ignore = "real-machine E9 stress: probes real LSP servers or spawns a real JSON-RPC stdio server"]
fn e9_m11_real_lsp_hot_pool_stress() {
    let temp = std::env::temp_dir();
    let root = temp.join("lunac-e9-lsp");
    let guard = TempGuard::new(vec![root.clone()]);
    let workspace = root.join("workspace");
    fs::create_dir_all(workspace.join("src")).expect("lsp workspace");
    let rust_file = workspace.join("src").join("lib.rs");
    fs::write(&rust_file, "pub fn ok() {}\n").expect("seed rust file");

    let rust_analyzer = probe_external_lsp("rust-analyzer");
    let typescript_server = probe_external_lsp("typescript-language-server");
    println!(
        "E9-M11 probe rust-analyzer={:?} typescript-language-server={:?}",
        rust_analyzer.as_ref().map(|path| path.display().to_string()),
        typescript_server
            .as_ref()
            .map(|path| path.display().to_string())
    );

    let rust_usable = rust_analyzer.as_ref().ok().cloned();
    let ts_usable = typescript_server.as_ref().ok().cloned();

    let (
        mode,
        cold_ms,
        samples,
        hot_metrics,
        timeout_ms,
        timeout_timed_out,
        timeout_reason,
        timeout_fallback_count,
    ) = if let Some(server_path) = rust_usable {
            // 本机若真有可用 rust-analyzer：直接对接真实服务器。
            fs::write(
                workspace.join("Cargo.toml"),
                "[package]\nname = \"lunac-e9-lsp-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            )
            .expect("cargo manifest");
            fs::write(&rust_file, "pub fn ok() {}\n").expect("seed rust file");
            let pool = WarmLspPool::new();
            let warm_started = Instant::now();
            pool.warm_up_for(LspLanguage::Rust, &workspace, Duration::from_secs(180))
                .expect("warm real rust-analyzer");
            let cold_ms = warm_started.elapsed().as_millis();
            let samples =
                hot_edit_samples(&pool, &workspace, &rust_file, "pub fn ok() {}\n", false, false);
            let hot_metrics = pool.metrics();
            let text = fs::read_to_string(&rust_file).expect("rust file");
            let timeout_started = Instant::now();
            let timeout_result =
                pool.live_diagnostics_budget(&workspace, &rust_file, &text, None, 1);
            let timeout_ms = timeout_started.elapsed().as_millis();
            let timeout_fallback_count = pool.metrics().lsp_diag_timeout_fallback_count;
            drop(pool);
            (
                format!("rust-analyzer:{}", server_path.display()),
                cold_ms,
                samples,
                hot_metrics,
                timeout_ms,
                timeout_result.timed_out,
                timeout_result.reason,
                timeout_fallback_count,
            )
        } else if let Some(server_path) = ts_usable {
            fs::write(
                workspace.join("package.json"),
                "{\"name\":\"lunac-e9-lsp-probe\",\"version\":\"1.0.0\"}\n",
            )
            .expect("package.json");
            let ts_file = workspace.join("src").join("index.ts");
            fs::write(&ts_file, "export function ok(): void {}\n").expect("seed ts file");
            let pool = WarmLspPool::new();
            let warm_started = Instant::now();
            pool.warm_up_for(
                LspLanguage::TypeScript,
                &workspace,
                Duration::from_secs(180),
            )
            .expect("warm real typescript-language-server");
            let cold_ms = warm_started.elapsed().as_millis();
            let samples = hot_edit_samples(
                &pool,
                &workspace,
                &ts_file,
                "export function ok(): void {}\n",
                true,
                false,
            );
            let hot_metrics = pool.metrics();
            let text = fs::read_to_string(&ts_file).expect("ts file");
            let timeout_started = Instant::now();
            let timeout_result =
                pool.live_diagnostics_budget(&workspace, &ts_file, &text, None, 1);
            let timeout_ms = timeout_started.elapsed().as_millis();
            let timeout_fallback_count = pool.metrics().lsp_diag_timeout_fallback_count;
            drop(pool);
            (
                format!("typescript-language-server:{}", server_path.display()),
                cold_ms,
                samples,
                hot_metrics,
                timeout_ms,
                timeout_result.timed_out,
                timeout_result.reason,
                timeout_fallback_count,
            )
        } else {
            // 本机没有可用的外部 LSP：用真实 Node.js 子进程实现 JSON-RPC stdio server。
            let node = find_on_path("node").expect("node is required for the E9 LSP fallback");
            let node_for_factory = node.clone();
            let pool = WarmLspPool::with_factory(Box::new(move |_language, workspace| {
                NodeTransport::spawn(&node_for_factory, workspace)
                    .map(|transport| Box::new(transport) as Box<dyn LspTransport>)
            }));
            let warm_started = Instant::now();
            pool.warm_up_for(LspLanguage::Rust, &workspace, Duration::from_secs(30))
                .expect("warm node JSON-RPC stdio server");
            let cold_ms = warm_started.elapsed().as_millis();
            let samples =
                hot_edit_samples(&pool, &workspace, &rust_file, "pub fn ok() {}\n", false, true);
            let hot_metrics = pool.metrics();

            // 独立工作区 + 700ms 延迟 publish，验证 100ms 预算下非阻塞降级。
            let slow_workspace = root.join("slow-workspace");
            fs::create_dir_all(slow_workspace.join("src")).expect("slow workspace");
            let slow_file = slow_workspace.join("src").join("lib.rs");
            fs::write(&slow_file, "pub fn slow() {}\n").expect("seed slow file");
            pool.warm_up_for(LspLanguage::Rust, &slow_workspace, Duration::from_secs(30))
                .expect("warm slow node server");
            let slow_text = "pub fn slow() { SLOW_DIAGNOSTIC }\n";
            let timeout_started = Instant::now();
            let timeout_result =
                pool.live_diagnostics_budget(&slow_workspace, &slow_file, slow_text, None, 100);
            let timeout_ms = timeout_started.elapsed().as_millis();
            assert!(timeout_result.timed_out, "{timeout_result:?}");
            assert_eq!(timeout_result.reason, "timeout");
            assert!(
                timeout_ms < 400,
                "timeout fallback must be non-blocking, got {timeout_ms}ms"
            );
            assert_eq!(
                pool.metrics().lsp_diag_timeout_fallback_count,
                1,
                "timeout fallback counter"
            );
            let final_metrics = pool.metrics();
            let timeout_fallback_count = final_metrics.lsp_diag_timeout_fallback_count;
            drop(pool);
            (
                format!("node-stdio-fallback:{}", node.display()),
                cold_ms,
                samples,
                hot_metrics,
                timeout_ms,
                timeout_result.timed_out,
                timeout_result.reason,
                timeout_fallback_count,
            )
        };

    let p50 = percentile(&samples, 50);
    let p95 = percentile(&samples, 95);
    println!(
        "E9-M11 hot_pool mode={mode} cold_start_ms={cold_ms} samples_ms={samples:?} computed_p50_ms={p50} computed_p95_ms={p95}"
    );
    println!(
        "E9-M11 hot_metrics warm_servers={} p50_ms={} p95_ms={} timeout_fallback={} immediate_errors={} builds_saved={}",
        hot_metrics.lsp_warm_servers,
        hot_metrics.lsp_diag_latency_p50_ms,
        hot_metrics.lsp_diag_latency_p95_ms,
        hot_metrics.lsp_diag_timeout_fallback_count,
        hot_metrics.edit_immediate_error_caught_count,
        hot_metrics.full_build_checks_saved
    );
    println!(
        "E9-M11 timeout elapsed_ms={timeout_ms} timed_out={timeout_timed_out} reason={timeout_reason} timeout_fallback_count={timeout_fallback_count}"
    );

    assert_eq!(samples.len(), 20);
    assert_eq!(hot_metrics.lsp_warm_servers, 1);
    assert!(hot_metrics.lsp_diag_latency_p95_ms < LIVE_DIAG_BUDGET_MS);
    assert!(p95 < LIVE_DIAG_BUDGET_MS, "computed p95={p95}ms");
    assert!(timeout_timed_out);
    assert!(timeout_ms < 500);

    guard.clean();
    assert!(!root.exists(), "lsp temp workspace must be removed");
    println!("E9-M11 temp_cleanup workspace_removed=true");
}
