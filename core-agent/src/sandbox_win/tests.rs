// core-agent/src/sandbox_win/tests.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。
// ── 测试 ─────────────────────────────────────────────────────────

use std::time::Duration;
#[cfg(test)] use super::acl_cache::{acl_test_lock};
use super::*;

/// 档位字符串契约：schema 里的写法必须能被 `parse` 认回来（否则模型一填就报错）。
#[test]
fn mode_round_trips_through_its_own_string() {
    for mode in [
        SandboxMode::ReadOnly,
        SandboxMode::WorkspaceWrite,
        SandboxMode::FullAccess,
    ] {
        assert_eq!(SandboxMode::parse(mode.as_str()), Some(mode));
    }
    assert_eq!(
        SandboxMode::parse("WORKSPACE-WRITE"),
        Some(SandboxMode::WorkspaceWrite)
    );
    assert_eq!(SandboxMode::parse("nonsense"), None);
    assert_eq!(SandboxMode::default(), SandboxMode::WorkspaceWrite);
}

/// Job Object 的三个资源上限必须与 `crates/lunac-core/src/sandbox_win.rs`
/// 的 `SandboxLimits::default()` 逐值一致（两份模块不许漂移）。
#[test]
fn job_limits_match_the_host_module() {
    assert_eq!(DEFAULT_TIMEOUT_MS, 30_000);
    assert_eq!(DEFAULT_MAX_ACTIVE_PROCESSES, 8);
    let limits = JobLimits::default();
    assert_eq!(limits.max_active_processes, 8);
    assert_eq!(limits.max_memory_bytes, DEFAULT_MAX_MEMORY_BYTES);
}

/// Dogfood-5：Job Object 内存上限必须 >= 4 GiB，否则 Node/V8（`tsc --noEmit`）
/// 和 rustc 会在沙箱**里面**撞上提交内存上限 —— V8 报 Zone OOM、rustc 报
/// `memory allocation of N bytes failed`，看起来像工具链坏了，实际是沙箱太小。
#[test]
fn job_object_memory_limit_is_at_least_four_gib() {
    const FOUR_GIB: u64 = 4 * 1024 * 1024 * 1024;
    assert!(
        DEFAULT_MAX_MEMORY_BYTES >= FOUR_GIB,
        "DEFAULT_MAX_MEMORY_BYTES 必须 >= 4 GiB，实得 {DEFAULT_MAX_MEMORY_BYTES}"
    );
    let limits = JobLimits::default();
    assert!(
        limits.max_memory_bytes >= FOUR_GIB,
        "JobLimits::default().max_memory_bytes 必须 >= 4 GiB，实得 {}",
        limits.max_memory_bytes
    );
    // 仍然要有上限（4 GiB 是余量，不是「不限制」）。
    assert!(limits.max_memory_bytes > 0, "内存上限不许关掉");
    assert!(
        limits.max_memory_bytes >= 512 * 1024 * 1024,
        "不许比旧的 512 MiB 更小"
    );
}

/// 级别字符串：这三个词是**对用户的承诺**，改一个字就等于换了一种说法。
#[test]
fn level_strings_are_the_documented_ones() {
    assert_eq!(SandboxLevel::AppContainer.as_str(), "appcontainer");
    assert_eq!(SandboxLevel::RestrictedToken.as_str(), "restricted_token");
    assert_eq!(SandboxLevel::JobOnly.as_str(), "job_only");
    assert!(!SandboxLevel::JobOnly.is_kernel_confined());
    assert!(SandboxLevel::RestrictedToken.is_kernel_confined());
}

/// E8.5：完全放行档默认走用户态 Job 限额（诚实标注无内核隔离）；
/// 显式 `LUNAC_SANDBOX_STRICT=1` 仍走严格 AppContainer。
#[test]
fn e85_sandbox_policy_bypass_defaults_to_job_only_and_strict_env_wins() {
    for mode in [
        "bypassPermissions",
        "bypass-permissions",
        "bypass_permissions",
        "BYPASSPERMISSIONS",
        "dangerously-skip-permissions",
    ] {
        let policy = ShellSandboxPolicy::resolve(mode, None, None, None);
        assert_eq!(policy, ShellSandboxPolicy::JobOnly, "{mode}");
        assert!(!policy.is_kernel_confined(), "{mode}");
        assert_eq!(policy.level(), SandboxLevel::JobOnly, "{mode}");
    }
    // 自动档（`LUNAC_RUN_MODE=auto`）同一条口径：顺滑直跑，不套 AppContainer。
    assert_eq!(
        ShellSandboxPolicy::resolve("acceptEdits", Some("auto"), None, None),
        ShellSandboxPolicy::JobOnly
    );

    // 显式严格 ⇒ AppContainer（bypass 也不降级）。
    for strict in ["1", "true", "yes", "on", "strict", "appcontainer"] {
        let policy = ShellSandboxPolicy::resolve("bypassPermissions", None, Some(strict), None);
        assert_eq!(policy, ShellSandboxPolicy::StrictKernel, "{strict}");
        assert!(policy.is_kernel_confined(), "{strict}");
        assert_eq!(policy.level(), SandboxLevel::AppContainer, "{strict}");
    }
    // `LUNAC_SANDBOX_MODE=appcontainer|strict` 同样开启严格档。
    for tier in ["appcontainer", "strict"] {
        assert_eq!(
            ShellSandboxPolicy::resolve("bypassPermissions", None, None, Some(tier)),
            ShellSandboxPolicy::StrictKernel,
            "{tier}"
        );
    }

    // Batch A：默认档位（含 acceptEdits / plan / 白名单）统一走 JobOnly。
    for mode in ["", "acceptEdits", "default", "plan", "allowlist"] {
        let policy = ShellSandboxPolicy::resolve(mode, None, None, None);
        assert_eq!(policy, ShellSandboxPolicy::JobOnly, "{mode}");
        assert_eq!(policy.level(), SandboxLevel::JobOnly, "{mode}");
    }
    // 显式 `job-only` 与默认一致，不再需要专门覆盖。
    for mode in ["", "acceptEdits", "plan", "allowlist"] {
        assert_eq!(
            ShellSandboxPolicy::resolve(mode, None, None, Some("job-only")),
            ShellSandboxPolicy::JobOnly,
            "{mode}"
        );
    }
    // 显式 job-only 档也能覆盖默认严格档（供排障 / 兼容回退）。
    assert_eq!(
        ShellSandboxPolicy::resolve("acceptEdits", None, None, Some("job-only")),
        ShellSandboxPolicy::JobOnly
    );
}

/// E8.5：用户态档的横幅必须**如实**写「无内核隔离」——绝不自称沙箱。
#[test]
fn e85_job_only_banner_says_no_kernel_isolation() {
    let banner = ShellSandboxPolicy::JobOnly
        .banner()
        .expect("job-only 必须带横幅");
    assert_eq!(banner, JOB_ONLY_BANNER);
    assert!(banner.contains("job-only"), "{banner}");
    assert!(banner.contains("无内核隔离"), "{banner}");
    assert!(banner.contains("Job 4GiB"), "{banner}");
    assert!(
        ShellSandboxPolicy::StrictKernel.banner().is_none(),
        "严格档不额外加用户态横幅"
    );
}

/// E8.5：强制 `JobOnly` 的沙箱**绝不**报成 AppContainer（哪怕机器上能建容器）。
#[test]
fn e85_forced_job_only_never_reports_appcontainer() {
    let sbx = Sandbox::prepare_forced(
        SandboxSpec {
            mode: SandboxMode::WorkspaceWrite,
            network: false,
            workspace: Some(std::env::temp_dir().join("lunac-sbx-e85-ws")),
            cwd: None,
            temp_dir: std::env::temp_dir().join("lunac-sbx-e85-tmp"),
        },
        SandboxLevel::JobOnly,
    );
    assert_eq!(sbx.level(), SandboxLevel::JobOnly);
    assert!(sbx.reason().is_some(), "必须给出降级原因");
    let note = sbx.honesty_note();
    assert!(note.contains("NO filesystem or network isolation"), "{note}");
    assert!(!note.contains("appcontainer"), "{note}");
}

/// 头部行格式（工具输出第一行）必须逐字符合契约。
#[test]
fn header_format_matches_the_contract() {
    let out = Outcome {
        meta: ExecMeta {
            level: SandboxLevel::AppContainer,
            exit_code: Some(0),
            ..ExecMeta::default()
        },
        ..Outcome::default()
    };
    assert_eq!(
        out.header(SandboxMode::WorkspaceWrite, false),
        "[sandbox: appcontainer | mode=workspace-write | net=off | exit=0]"
    );
}

/// 超时 / 取消 / 无退出码三种收尾，头部行不能都写成 `exit=none`（模型会误判方向）。
#[test]
fn header_distinguishes_timeout_and_cancel() {
    let base = ExecMeta {
        level: SandboxLevel::JobOnly,
        ..ExecMeta::default()
    };
    let timed = Outcome {
        meta: ExecMeta {
            timed_out: true,
            ..base.clone()
        },
        ..Outcome::default()
    };
    assert!(timed.header(SandboxMode::ReadOnly, true).contains("exit=timeout"));
    let cancelled = Outcome {
        meta: ExecMeta {
            stopped: true,
            ..base.clone()
        },
        ..Outcome::default()
    };
    assert!(cancelled.header(SandboxMode::ReadOnly, true).contains("exit=cancelled"));
    let none = Outcome {
        meta: base,
        ..Outcome::default()
    };
    assert!(none.header(SandboxMode::ReadOnly, false).contains("exit=none"));
    assert!(none.header(SandboxMode::ReadOnly, false).contains("net=off"));
}

/// `job_only` 的自述必须**明确说没有隔离** —— 这是「如实汇报」唯一能让用户看见的地方。
#[test]
fn job_only_note_says_there_is_no_isolation() {
    let sbx = Sandbox::prepare(SandboxSpec {
        mode: SandboxMode::FullAccess,
        network: true,
        workspace: None,
        cwd: None,
        temp_dir: std::env::temp_dir().join("lunac-sbx-test-honesty"),
    });
    assert_eq!(sbx.level(), SandboxLevel::JobOnly);
    let note = sbx.honesty_note();
    assert!(note.contains("NO filesystem or network isolation"), "{note}");
}

/// `full-access` 不进内核边界，且**不能**报成 appcontainer（降级必须如实）。
#[test]
fn full_access_is_never_reported_as_confined() {
    let sbx = Sandbox::prepare(SandboxSpec {
        mode: SandboxMode::FullAccess,
        network: true,
        workspace: None,
        cwd: None,
        temp_dir: std::env::temp_dir().join("lunac-sbx-test-full"),
    });
    assert_eq!(sbx.level(), SandboxLevel::JobOnly);
    assert!(sbx.reason().is_some(), "降级必须带原因");
}

/// 非 Windows：不假装支持 —— `exec` 必须明确拒绝而不是静默降级。
#[cfg(not(windows))]
#[test]
fn exec_refuses_on_non_windows() {
    let sbx = Sandbox::prepare(SandboxSpec::new(SandboxMode::ReadOnly, false, None));
    let err = exec(&sbx, "echo hi", None, Duration::from_secs(1), 1024, &NoCancel)
        .expect_err("非 Windows 必须拒绝");
    assert!(err.contains("Windows-only"), "{err}");
}

/// 命令为空直接报错（不要起一个空 shell 等超时）。
#[test]
fn empty_command_is_rejected() {
    let _acl = acl_test_lock();
    let sbx = Sandbox::prepare(SandboxSpec {
        mode: SandboxMode::ReadOnly,
        network: false,
        workspace: None,
        cwd: None,
        temp_dir: std::env::temp_dir().join("lunac-sbx-test-empty"),
    });
    let err = exec(&sbx, "   ", None, Duration::from_secs(1), 1024, &NoCancel)
        .expect_err("空命令必须拒绝");
    assert!(err.contains("must not be empty"), "{err}");
}
