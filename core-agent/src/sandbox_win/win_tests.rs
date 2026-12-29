// core-agent/src/sandbox_win/win_tests.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。
// Windows 上的**真实执行**测试。单独一个模块是为了能整段 `cfg(windows)` 掉。

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
#[cfg(windows)] use super::policy::{extra_cwd_grant};
use super::restore::{Undo};
#[cfg(windows)] use super::acl_cache::{GrantStatus, cleanup_session_acls_report, session_acl_cache, session_grant};
#[cfg(test)] use super::acl_cache::{acl_test_lock};
use super::*;
use std::sync::atomic::AtomicBool;

fn spec_in(dir: &Path, mode: SandboxMode) -> SandboxSpec {
    SandboxSpec {
        mode,
        network: false,
        workspace: Some(dir.to_path_buf()),
        cwd: None,
        // 每个测试一个独立临时目录：并行跑单测时互不踩。
        temp_dir: dir.join("sbx-tmp"),
    }
}

fn temp_workspace(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lunac-sbx-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

/// P0.1：`cwd` 与 `workspace` 不同时必须额外授一条 ACE（否则容器里进不去那个目录，
/// `lpCurrentDirectory` 落不下去 ⇒ PowerShell 工作目录漂到 `C:\`）。同一条路径或已被
/// workspace 覆盖时不重复授权（`SetNamedSecurityInfoW` 是递归改 DACL，很贵）。
#[test]
fn extra_cwd_grant_covers_only_uncovered_paths() {
    let ws = Path::new(r"D:\cc\ws");
    assert_eq!(
        extra_cwd_grant(Path::new(r"D:\cc\ws"), Some(ws)),
        None,
        "cwd 就是 workspace ⇒ 不必重复授权"
    );
    assert_eq!(
        extra_cwd_grant(Path::new(r"D:\cc\ws\sub"), Some(ws)),
        None,
        "workspace 是 cwd 的祖先 ⇒ 继承 ACE 已覆盖"
    );
    assert_eq!(
        extra_cwd_grant(Path::new(r"D:\cc\other-ws"), Some(ws)),
        Some(PathBuf::from(r"D:\cc\other-ws")),
        "会话工作区覆盖 / worktree 场景必须单独授一条"
    );
    assert_eq!(
        extra_cwd_grant(Path::new(r"D:\cc\ws"), None),
        Some(PathBuf::from(r"D:\cc\ws")),
        "没给 workspace 时 cwd 自己也得进得去"
    );
    assert_eq!(extra_cwd_grant(Path::new(""), Some(ws)), None, "空路径不授权");
}

/// 真跑一次 `cmd /C echo`：输出必须真的抓到，且级别必须是**实际生效**的那一级。
#[test]
fn real_execution_captures_stdout() {
    let _acl = acl_test_lock();
    let dir = temp_workspace("echo");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
    let out = exec(
        &sbx,
        "echo lunac-sbx-ok",
        Some(&dir),
        Duration::from_secs(30),
        512 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    assert!(
        out.stdout.contains("lunac-sbx-ok"),
        "stdout should contain the marker, got {:?} (level={}, note={:?})",
        out.stdout,
        out.meta.level.as_str(),
        sbx.reason()
    );
    assert_eq!(out.meta.exit_code, Some(0));
    assert_eq!(out.meta.level, sbx.level(), "级别必须与准备时一致或如实降级");
    // 头部行必须写得出来，且级别就是实际那一级。
    let header = out.header(SandboxMode::WorkspaceWrite, false);
    assert!(header.contains(out.meta.level.as_str()), "{header}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 超时必须真的收尾（不是「报了超时、进程还在」），且 `exit=timeout`。
///
/// 长命令必须是**纯 cmd 内建**的忙等循环：AppContainer 里 `ping`（回环也算网络）和
/// `waitfor`（DLL 初始化失败，0xC0000142）都会当场退出 —— 那是沙箱的正经行为，
/// 拿它们当「长命令」只会测到退出码，测不到超时。
const LONG_RUNNING: &str = "for /l %i in (1,1,200000000) do @rem";

#[test]
fn timeout_kills_the_sandboxed_process() {
    let _acl = acl_test_lock();
    let dir = temp_workspace("timeout");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
    let started = std::time::Instant::now();
    let out = exec(
        &sbx,
        LONG_RUNNING,
        Some(&dir),
        Duration::from_millis(600),
        64 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    assert!(
        out.meta.timed_out,
        "应当报超时（实际 level={} exit={:?} stopped={} stdout={:?} stderr={:?}）",
        out.meta.level.as_str(),
        out.meta.exit_code,
        out.meta.stopped,
        out.stdout,
        out.stderr
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "超时后必须立刻收尾，实际 {:?}",
        started.elapsed()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户点「停止」（`ShellControl::stop`）必须能打断正在跑的命令。
#[test]
fn stop_flag_terminates_the_run() {
    let _acl = acl_test_lock();
    let dir = temp_workspace("stop");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
    let stop = Arc::new(AtomicBool::new(false));
    let flag = crate::sandbox_win::ShellCancel {
        stop: Arc::clone(&stop),
        turn: Arc::new(AtomicBool::new(false)),
    };
    // 300ms 后置位（另起一条线程，模拟前端点按钮）。
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Relaxed);
    });
    let out = exec(
        &sbx,
        LONG_RUNNING,
        Some(&dir),
        Duration::from_secs(60),
        64 * 1024,
        &flag,
    )
    .expect("sandbox exec");
    assert!(
        out.meta.stopped,
        "应当报「被用户停止」（实际 level={} exit={:?} timed_out={}）",
        out.meta.level.as_str(),
        out.meta.exit_code,
        out.meta.timed_out
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 只读 vs 可写：写文件的结果必须与报出的**级别**自洽。
///
/// `AppContainer` 下只读档必须真的写不进去；降级到 `job_only` 时我们**不假装**能挡住，
/// 所以这条测试在那种机器上只断言「级别如实降级」，不谎称隔离生效。
#[test]
fn read_only_blocks_writes_only_when_the_level_says_so() {
    let _acl = acl_test_lock();
    let dir = temp_workspace("readonly");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::ReadOnly));
    let out = exec(
        &sbx,
        "echo probe> lunac-sbx-probe.txt",
        Some(&dir),
        Duration::from_secs(30),
        64 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    let wrote = dir.join("lunac-sbx-probe.txt").exists();
    if out.meta.level == SandboxLevel::AppContainer {
        assert!(!wrote, "appcontainer + read-only 下不许写进工作区");
    } else {
        // 降级可能是 RestrictedToken（剥离管理员特权，但工作区读写仍可达）或 JobOnly
        // （只有进程树）。两者都必须如实汇报，绝不能冒充 AppContainer —— 但也**不能**
        // 要求它们「不隔离」：RestrictedToken 确实是内核级令牌降权。
        assert!(
            matches!(
                out.meta.level,
                SandboxLevel::RestrictedToken | SandboxLevel::JobOnly
            ),
            "降级级别必须如实汇报（实际 {}）",
            out.meta.level.as_str()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区可写档：底层级别真的给到 appcontainer 时，写必须成功。
#[test]
fn workspace_write_allows_workspace_writes() {
    let _acl = acl_test_lock();
    let dir = temp_workspace("write");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
    let out = exec(
        &sbx,
        "echo probe> lunac-sbx-probe.txt",
        Some(&dir),
        Duration::from_secs(30),
        64 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    if out.meta.level == SandboxLevel::AppContainer {
        assert!(
            dir.join("lunac-sbx-probe.txt").exists(),
            "appcontainer + workspace-write 应当能写工作区（note={:?}）",
            sbx.reason()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// CMD-068：环境块构造器 —— 大小写不敏感地剥掉宿主私有项，保留 `PATH` / `TEMP`,
/// 并以**双 NUL** 结尾。
#[test]
fn environment_block_strips_host_vars_case_insensitively() {
    use std::ffi::OsString;
    let vars = vec![
        (OsString::from("PATH"), OsString::from("C:\\Windows;C:\\Tools")),
        (OsString::from("Temp"), OsString::from("C:\\Temp")),
        (
            OsString::from("LUNAC_AI_CONFIG"),
            OsString::from("C:\\secret\\ai.json"),
        ),
        (OsString::from("lunac_agent_token"), OsString::from("sk-new")),
        (OsString::from("Lunac_Search_Key"), OsString::from("search-key")),
        (
            OsString::from("LUNAC_AGENT_BASE_URL"),
            OsString::from("http://host"),
        ),
        (OsString::from("LUNAC_AGENT_MODEL"), OsString::from("model")),
        (
            OsString::from("LUNAC_AGENT_EXTRA_HEADERS"),
            OsString::from("header"),
        ),
    ];
    let block = win::build_environment_block(vars);
    let text = String::from_utf16_lossy(&block);

    assert!(
        text.contains("PATH=C:\\Windows;C:\\Tools"),
        "普通变量必须保留: {text:?}"
    );
    assert!(text.contains("Temp=C:\\Temp"), "TEMP 大小写原样保留");
    for banned in ["LUNAC_AI_CONFIG", "lunac_agent_token", "Lunac_Search_Key"] {
        assert!(
            !text.contains(banned),
            "宿主私有变量 {banned} 必须被剥掉: {text:?}"
        );
    }
    // 大小写变体一个都不许剩（值也不许出现）。
    let lower = text.to_ascii_lowercase();
    for banned in [
        "lunac_ai_config",
        "lunac_agent_token",
        "lunac_search_key",
        "lunac_agent_base_url",
        "lunac_agent_model",
        "lunac_agent_extra_headers",
    ] {
        assert!(!lower.contains(banned), "{banned} leaked: {text:?}");
    }
    assert!(!text.contains("sk-new"), "值也不许留下");
    // 双 NUL 结尾。
    assert_eq!(block[block.len() - 1], 0, "环境块必须以 NUL 结尾");
    assert_eq!(block[block.len() - 2], 0, "环境块必须是双 NUL 结尾");
}

/// CMD-068：空环境也必须是 `\0\0`（单个 NUL 会让内核读出界）。
#[test]
fn empty_environment_block_is_double_nul_terminated() {
    let block = win::build_environment_block(std::iter::empty());
    assert_eq!(block, vec![0u16, 0u16]);
}

/// CMD-068：真跑一次沙箱命令 —— 子 shell 里必须看不到宿主私有变量。
#[test]
fn sandbox_exec_does_not_leak_host_private_env_vars() {
    let _guard = crate::tools::ENV_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _acl = acl_test_lock();
    let config_marker = "cmd068-sbx-ai-config-marker";
    let token_marker = "cmd068-sbx-token-marker";
    std::env::set_var("LUNAC_AI_CONFIG", config_marker);
    std::env::set_var("LUNAC_AGENT_TOKEN", token_marker);

    let dir = temp_workspace("env");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
    let out = exec(
        &sbx,
        "echo CONFIG=[%LUNAC_AI_CONFIG%] TOKEN=[%LUNAC_AGENT_TOKEN%]",
        Some(&dir),
        Duration::from_secs(30),
        64 * 1024,
        &NoCancel,
    );
    std::env::remove_var("LUNAC_AI_CONFIG");
    std::env::remove_var("LUNAC_AGENT_TOKEN");
    let out = out.expect("sandbox exec");
    assert!(
        !out.stdout.contains(config_marker),
        "LUNAC_AI_CONFIG leaked into the sandbox shell: {:?}",
        out.stdout
    );
    assert!(
        !out.stdout.contains(token_marker),
        "LUNAC_AGENT_TOKEN leaked into the sandbox shell: {:?}",
        out.stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 解码：合法 UTF-8 原样，非法字节必须带明确标注（不许静默变成替换字符）。
#[test]
fn decode_flags_non_utf8_instead_of_faking_it() {
    assert_eq!(win::decode("你好".as_bytes()), "你好");
    let out = win::decode(&[0xB8, 0xE9]);
    assert!(out.contains("not valid UTF-8"), "{out}");
}

/// ACL 授予 → 还原必须真能写回（不留半截权限）。
#[test]
fn grant_then_restore_round_trips() {
    let dir = temp_workspace("acl");
    let (sid, _) = win::app_container().expect("app container sid");
    let undo = win::grant_dir(&dir, &sid, true).expect("grant");
    match undo {
        Undo::RestoreDacl { path, sd } => {
            win::restore_dacl(&path, &sd).expect("restore");
        }
        other => {
            let _ = other;
            panic!("expected a dacl restore action");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ── Dogfood-5：工具链目录只读 + 执行授权 ─────────────────────────────────

/// 造一个假的工具链目录（含 `cargo.exe` / `node.exe` 等签名文件）。
fn fake_toolchain_dir(tag: &str, files: &[&str]) -> PathBuf {
    let dir = temp_workspace(tag);
    for name in files {
        std::fs::write(dir.join(name), b"stub").expect("write stub tool");
    }
    dir
}

/// (a) PATH 上的工具链目录被识别出来，且**只**要求读 + 执行授权。
#[test]
fn toolchain_dirs_are_detected_and_grants_are_read_exec_only() {
    let cargo_bin = fake_toolchain_dir("tc-cargo", &["cargo.exe", "rustc.exe"]);
    let node_bin = fake_toolchain_dir("tc-node", &["node.exe", "npm.cmd", "tsc"]);
    let not_a_toolchain = fake_toolchain_dir("tc-plain", &["readme.txt"]);
    let missing = std::env::temp_dir().join("lunac-sbx-tc-does-not-exist-xyz");

    let path_env = format!(
        "{};{};{};{}",
        cargo_bin.display(),
        not_a_toolchain.display(),
        node_bin.display(),
        missing.display()
    );
    let found = toolchain_read_exec_dirs(&path_env);
    let paths: Vec<PathBuf> = found.iter().map(|d| d.path.clone()).collect();
    assert!(
        paths.contains(&cargo_bin),
        "含 cargo.exe 的目录必须被识别：{paths:?}"
    );
    assert!(
        paths.contains(&node_bin),
        "含 node.exe 的目录必须被识别：{paths:?}"
    );
    assert!(
        !paths.contains(&not_a_toolchain),
        "普通目录不得被授权：{paths:?}"
    );
    assert!(!paths.contains(&missing), "不存在的目录必须跳过：{paths:?}");
    for dir in &found {
        assert_eq!(
            dir.grant,
            ToolchainGrant::Root,
            "PATH 直命中的工具链目录按根授权"
        );
    }

    // 关键断言：授予的访问掩码只有 READ | EXEC，**任何写位都不许出现**。
    let mask = win::file_access(false);
    assert_eq!(mask, win::EXEC | win::READ, "只读档必须是 READ|EXEC");
    assert_eq!(
        mask & win::WRITE_BITS,
        0,
        "工具链目录的授权掩码不得含任何写位（mask={mask:#x}, write={:#x}）",
        win::WRITE_BITS
    );
    // 可写根的掩码必须真的有写位 —— 否则上一条断言毫无意义。
    assert_ne!(
        win::file_access(true) & win::WRITE_BITS,
        0,
        "可写根必须真的带写位"
    );
    // 可写根才拿得到写权限 —— 两者必须是不同的掩码。
    assert_ne!(
        win::file_access(true),
        win::file_access(false),
        "可写根与工具链目录不许共用同一个掩码"
    );

    let _ = std::fs::remove_dir_all(&cargo_bin);
    let _ = std::fs::remove_dir_all(&node_bin);
    let _ = std::fs::remove_dir_all(&not_a_toolchain);
}

/// (a2) 运行时根（`.cargo` / `.rustup` 一类）授权其一级子目录，因为 `cargo.exe`
/// 在 `<root>\bin\`，根目录本身常常连读都读不到。
#[test]
fn runtime_roots_are_granted_through_their_children() {
    let home = temp_workspace("tc-cargo-home");
    let cargo_home = home.join(".cargo");
    std::fs::create_dir_all(cargo_home.join("bin")).expect("cargo bin");
    std::fs::create_dir_all(cargo_home.join("registry")).expect("cargo registry");

    let found = toolchain_read_exec_dirs(&cargo_home.display().to_string());
    assert_eq!(found.len(), 1, "运行时根只出现一次：{found:?}");
    assert_eq!(found[0].path, cargo_home);
    assert_eq!(
        found[0].grant,
        ToolchainGrant::Children,
        ".cargo 必须按子目录授权（cargo.exe 在 .cargo\\bin 里）"
    );
    // 子目录授权同样只读：仍然没有写位。
    assert_eq!(
        win::file_access(false) & win::WRITE_BITS,
        0,
        "运行时根的子目录授权也不许带写位"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// (b) 真机上：工具链目录被授予**读 + 执行**，而在其中写文件必须失败。
///
/// 只在 AppContainer 真的可用时才有意义 —— 降级级别里「写不进去」不是 ACL 的功劳，
/// 断言会变成假阳性，所以那种情况直接跳过（并如实说明）。
#[test]
fn toolchain_dirs_get_read_only_grant_never_write() {
    let _acl = acl_test_lock();
    if !app_container_available() {
        crate::elog!(
            "skip toolchain_dirs_get_read_only_grant_never_write: \
             AppContainer 不可用，ACL 授权无从验证"
        );
        return;
    }
    let tool_root = fake_toolchain_dir("tc-grant", &["cargo.exe"]);
    let (sid, _) = win::app_container().expect("app container sid");
    let undo = win::grant_dir(&tool_root, &sid, false).expect("read/exec grant");

    let dir = temp_workspace("tc-grant-ws");
    let sbx = Sandbox::prepare(SandboxSpec {
        mode: SandboxMode::WorkspaceWrite,
        network: false,
        workspace: Some(dir.clone()),
        cwd: None,
        temp_dir: dir.join("sbx-tmp"),
    });
    assert_eq!(
        sbx.level(),
        SandboxLevel::AppContainer,
        "前提：AppContainer 必须真的生效"
    );

    // 工具链目录只授读 + 执行 ⇒ 往里写必须被内核拒绝。
    let probe = format!(
        "echo probe> \"{}\"",
        tool_root.join("lunac-write-probe.txt").display()
    );
    let out = exec(
        &sbx,
        &probe,
        Some(&dir),
        Duration::from_secs(30),
        64 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    assert!(
        !tool_root.join("lunac-write-probe.txt").exists(),
        "工具链目录只授读 + 执行，写必须被内核拒绝（level={}, stderr={:?}）",
        out.meta.level.as_str(),
        out.stderr
    );
    assert_ne!(out.meta.exit_code, Some(0), "写入工具链目录的命令必须失败");

    match undo {
        Undo::RestoreDacl { path, sd } => {
            win::restore_dacl(&path, &sd).expect("restore toolchain acl");
        }
        other => {
            let _ = other;
            panic!("expected a dacl restore action");
        }
    }
    let _ = std::fs::remove_dir_all(&tool_root);
    let _ = std::fs::remove_dir_all(&dir);
}

/// (c) workspace-write 下，工作区里的写必须成功，而**工作区之外**的写必须被拒。
#[test]
fn workspace_write_still_blocks_writes_outside_the_workspace() {
    let _acl = acl_test_lock();
    if !app_container_available() {
        crate::elog!(
            "skip workspace_write_still_blocks_writes_outside_the_workspace: \
             AppContainer 不可用，工作区外写拦截无从验证"
        );
        return;
    }
    let dir = temp_workspace("outside-ws");
    let outside = temp_workspace("outside-target");
    let sbx = Sandbox::prepare(spec_in(&dir, SandboxMode::WorkspaceWrite));
    assert_eq!(
        sbx.level(),
        SandboxLevel::AppContainer,
        "前提：AppContainer 生效"
    );

    // 工作区内：允许。
    let inside = exec(
        &sbx,
        "echo probe> lunac-sbx-inside.txt",
        Some(&dir),
        Duration::from_secs(30),
        64 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    assert_eq!(
        inside.meta.exit_code,
        Some(0),
        "工作区内写必须成功：{:?}",
        inside.stderr
    );
    assert!(
        dir.join("lunac-sbx-inside.txt").exists(),
        "工作区内文件必须落地"
    );

    // 工作区外（相邻临时目录）：必须被拒。
    let outside_probe = format!(
        "echo probe> \"{}\"",
        outside.join("lunac-sbx-outside.txt").display()
    );
    let out = exec(
        &sbx,
        &outside_probe,
        Some(&dir),
        Duration::from_secs(30),
        64 * 1024,
        &NoCancel,
    )
    .expect("sandbox exec");
    assert!(
        !outside.join("lunac-sbx-outside.txt").exists(),
        "workspace-write 下工作区之外的写必须被内核拒绝（level={}）",
        out.meta.level.as_str()
    );
    assert_ne!(out.meta.exit_code, Some(0), "工作区外写命令必须失败");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
}

// ── P0：会话级 ACL 缓存（大工作区不再每条命令递归改 DACL）──────────────────

/// ① 同一工作区连续两次 prepare：第二次命中缓存、底层 ACL 写入次数不增加；
/// 单条命令的 `Restorer` drop 不还原工作区；`cleanup_session_acls()` 后正确还原
/// 并清空缓存（下一次 prepare 会重新授权一次）。
#[test]
fn session_acl_cache_grants_workspace_once_and_cleanup_restores() {
    let _acl = acl_test_lock();
    // 先把别的用例可能留下的会话缓存清干净（本用例独占全局缓存）。
    let _ = cleanup_session_acls_report();
    if !app_container_available() {
        crate::elog!(
            "skip session_acl_cache_grants_workspace_once_and_cleanup_restores: \
             AppContainer 不可用，会话 ACL 缓存无从验证"
        );
        return;
    }

    let dir = temp_workspace("acl-cache");
    let spec = spec_in(&dir, SandboxMode::WorkspaceWrite);

    // 第一次：真的写一次 DACL，进会话缓存。
    drop(Sandbox::prepare(spec.clone()));
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let grant = cache
            .granted
            .iter()
            .find(|g| g.path == dir)
            .expect("工作区必须进会话缓存");
        assert!(grant.writable, "workspace-write 的缓存必须是可写授权");
        assert_eq!(
            cache.grant_calls.get(&dir).copied().unwrap_or(0),
            1,
            "第一次必须真的调用一次底层 ACL 授予"
        );
    }
    // `drop(Sandbox)` 已经把逐命令 `Restorer` 走完了；工作区仍在缓存里（未被还原）。

    // 第二次：命中缓存，0ms 跳过底层写入。
    drop(Sandbox::prepare(spec.clone()));
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let grant = cache
            .granted
            .iter()
            .find(|g| g.path == dir)
            .expect("第二次之后工作区仍应在缓存里");
        assert!(grant.writable);
        assert_eq!(
            cache.grant_calls.get(&dir).copied().unwrap_or(0),
            1,
            "第二次必须命中缓存，底层 ACL 写入次数不得增加"
        );
    }

    // 进程退出前的统一还原：成功写回、缓存清空。
    let (restored, failed) = cleanup_session_acls_report();
    assert!(restored >= 1, "至少要还原工作区这一条，实得 {restored}");
    assert_eq!(failed, 0, "工作区 DACL 还原不得失败");
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert!(
            !cache.granted.iter().any(|g| g.path == dir),
            "cleanup 之后工作区必须离开缓存（已还原）"
        );
        assert!(cache.failed_ro.is_empty(), "failed_ro 必须一起清空");
        assert!(cache.grant_calls.is_empty(), "调用计数必须一起清空");
    }

    // 还原之后再次 prepare：必须重新授权一次（证明缓存真的被清空、还原点已用掉）。
    drop(Sandbox::prepare(spec.clone()));
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            cache.grant_calls.get(&dir).copied().unwrap_or(0),
            1,
            "cleanup 之后必须重新走一次底层授权"
        );
    }
    let _ = cleanup_session_acls_report();
    let _ = std::fs::remove_dir_all(&dir);
}

/// ② 只读授予失败的目录（没有 WRITE_DAC，`rc=5`）记进 `failed_ro` 后，第二次直接
/// 跳过 —— 不再调用 `SetNamedSecurityInfoW`、不再重复刷 WARN；可写失败不缓存。
#[test]
fn failed_readonly_grant_is_remembered_and_skipped_next_time() {
    let _acl = acl_test_lock();
    let _ = cleanup_session_acls_report();
    let (sid, _) = win::app_container().expect("app container sid");

    // 不存在的路径 ⇒ GetNamedSecurityInfoW 失败，等价于「这个目录没权限改 DACL」。
    let missing_ro = std::env::temp_dir().join(format!(
        "lunac-sbx-missing-ro-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));

    assert_eq!(
        session_grant(&missing_ro, &sid, false),
        GrantStatus::KnownFailure,
        "只读授予失败必须如实归为 KnownFailure"
    );
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert!(
            cache.failed_ro.contains(&missing_ro),
            "失败路径必须记入 failed_ro"
        );
        assert_eq!(
            cache.grant_calls.get(&missing_ro).copied().unwrap_or(0),
            1,
            "第一次失败必须真的尝试过一次"
        );
    }

    // 第二次：直接跳过，不再碰底层 ACL。
    assert_eq!(
        session_grant(&missing_ro, &sid, false),
        GrantStatus::KnownFailure
    );
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            cache.grant_calls.get(&missing_ro).copied().unwrap_or(0),
            1,
            "failed_ro 命中后不得再调用底层 ACL 授予"
        );
    }

    // 可写根失败**不**进 failed_ro：下一次仍要重试（权限可能后来才给到）。
    let missing_rw = missing_ro.with_file_name("lunac-sbx-missing-rw");
    assert_eq!(session_grant(&missing_rw, &sid, true), GrantStatus::Failed);
    assert_eq!(session_grant(&missing_rw, &sid, true), GrantStatus::Failed);
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert!(
            !cache.failed_ro.contains(&missing_rw),
            "可写授予失败不得被负缓存"
        );
        assert_eq!(
            cache.grant_calls.get(&missing_rw).copied().unwrap_or(0),
            2,
            "可写失败必须每次都重试"
        );
    }

    let _ = cleanup_session_acls_report();
    {
        let cache = session_acl_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert!(cache.failed_ro.is_empty(), "cleanup 必须清空 failed_ro");
    }
}

/// E8：`blocked_toolchain_dirs()` 是**只读查询** —— 只回 `failed_ro`（只读授权失败的
/// 工具链目录），可写失败不进来；cleanup 后必须回到空。工具层据此追加 sandbox-hint。
#[cfg(windows)]
#[test]
fn blocked_toolchain_dirs_reports_failed_readonly_grants_only() {
    let _acl = acl_test_lock();
    let _ = cleanup_session_acls_report();
    assert!(
        blocked_toolchain_dirs().is_empty(),
        "cleanup 之后不得残留受限目录"
    );

    let (sid, _) = win::app_container().expect("app container sid");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let missing_ro = std::env::temp_dir().join(format!(
        "lunac-sbx-blocked-ro-{}-{stamp}",
        std::process::id()
    ));
    assert_eq!(
        session_grant(&missing_ro, &sid, false),
        GrantStatus::KnownFailure
    );
    assert_eq!(
        blocked_toolchain_dirs(),
        vec![missing_ro.clone()],
        "只读授予失败的工具链目录必须被查询到"
    );

    // 可写失败不是「工具链只读受限」，不得混进提示。
    let missing_rw = missing_ro.with_file_name("lunac-sbx-blocked-rw");
    assert_eq!(session_grant(&missing_rw, &sid, true), GrantStatus::Failed);
    assert!(
        !blocked_toolchain_dirs().contains(&missing_rw),
        "可写失败不得被当作只读受限目录"
    );

    let _ = cleanup_session_acls_report();
    assert!(
        blocked_toolchain_dirs().is_empty(),
        "cleanup 必须清空受限目录列表"
    );
}
