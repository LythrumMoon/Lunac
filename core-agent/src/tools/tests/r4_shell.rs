// core-agent/src/tools/tests/r4_shell.rs
//
// 单测：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 用例体与断言一字未改；缩进保持原样以避免触碰多行字符串字面量内容。

use super::*;

    /// E8.5：常规工作区外路径不再在执行阶段死锁在硬拒 ——
    /// 预检发 `Ask`（审批卡标注 `outside_workspace`），用户批准后 `Write` / `Read`
    /// 正常通过；完全放行档预检直接 `Allow`。`guard` 的默认严格语义保持不变。
    #[test]
    fn e85_outside_workspace_ask_then_approval_passes() {
        let base = std::env::temp_dir().join(format!("lunac-e85-outside-{}", std::process::id()));
        let ws = base.join("ws");
        let outside = base.join("outside");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        let target = outside.join("report.txt");
        let target_json = json!({ "file_path": target.to_string_lossy() });

        // 1) 默认档：预检发 Ask，并标注这是界外路径（前端 ApprovalDock 据此提示）。
        let ask = r4_preflight_with_tier(&ctx, "Write", &target_json, false);
        let reason = match &ask {
            R4Preflight::Ask(reason) => reason.clone(),
            other => panic!("界外写必须进审批，实际 {other:?}"),
        };
        assert!(r4_ask_is_outside_workspace(&reason), "{reason}");
        // Batch 2-3：非敏感的工作区外**只读**直接放行（不再弹无意义的跨目录只读卡）。
        let read_allow = r4_preflight_with_tier(&ctx, "Read", &target_json, false);
        assert_eq!(read_allow, R4Preflight::Allow, "{read_allow:?}");

        // 2) 执行阶段不再硬拒：审批通过后 write / read 都正常。
        let wrote = write(
            &ctx,
            &json!({ "file_path": target.to_string_lossy(), "content": "e85-ok" }),
        )
        .expect("审批通过后界外写必须落盘");
        assert!(wrote.contains("report.txt"), "{wrote}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "e85-ok");
        let text = read(&ctx, &target_json).expect("审批通过后界外读必须成功");
        assert!(text.contains("e85-ok"), "{text}");

        // 3) 完全放行档：常规界外路径直接放行（敏感红线 / 危险命令仍是 Deny）。
        assert_eq!(
            r4_preflight_with_tier(&ctx, "Write", &target_json, true),
            R4Preflight::Allow
        );
        assert_eq!(
            r4_preflight_with_tier(&ctx, "Read", &target_json, true),
            R4Preflight::Allow
        );

        // 4) 工作区内的默认严格校验不受影响：`guard` 照旧拒绝逃逸目录。
        assert!(guard(&ctx, &ws.join("inside.txt")).is_ok());
        assert!(
            guard(&ctx, &outside.join("other.txt")).is_err(),
            "guard 的严格语义必须保持不变"
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// Batch 2-3：**非敏感的工作区外只读直接放行**（`Read` / `Glob` / `Grep` 不再每张弹卡，
    /// 长期任务不被打断）；但两道不可逾越的硬红线仍在：敏感密钥目录（`config\` / `Modules\` /
    /// `.ssh`）与 `state\` / 系统 hosts 无论哪个档位都是 `Deny`，非敏感的界外**写入**仍是 `Ask`。
    #[test]
    fn outside_read_is_allowed_but_sensitive_redlines_still_deny() {
        // `r4_preflight_with_tier` 会读 `permissions.json`（按 `LUNAC_ROOT_DIR`）⇒ 与改
        // env 的用例串行（`ENV_TEST_LOCK`），避免并行时读到对方摆的权限表。
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("outside-read");
        // 工作区与界外目录都落在**安装根之外**（放在安装树里的话，写入会被
        // `r4:immutable:install-tree` 判成 Deny，验不到「常规界外写 = Ask」）。
        let base = std::env::temp_dir().join(format!("lunac-outside-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("elsewhere");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        fs::create_dir_all(root.join("Modules")).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        let outside_file = outside.join("notes.md");
        fs::write(&outside_file, "hello").unwrap();
        // 非敏感界外只读：默认档与放行档都是 Allow（零弹卡）。
        for tier in [false, true] {
            for (tool, input) in [
                ("Read", json!({ "file_path": outside_file.to_string_lossy() })),
                ("Glob", json!({ "path": outside.to_string_lossy() })),
                ("Grep", json!({ "path": outside.to_string_lossy(), "pattern": "hello" })),
            ] {
                let verdict = r4_preflight_with_tier(&ctx, tool, &input, tier);
                assert_eq!(
                    verdict,
                    R4Preflight::Allow,
                    "tier={tier} 非敏感界外只读 {tool} 必须直接放行，实际 {verdict:?}"
                );
            }
        }

        // 界外**写入**：默认档仍走人工确认（带 outside_workspace 标注），完全放行档才直放。
        let write_input = json!({ "file_path": outside.join("out.txt").to_string_lossy() });
        let ask = r4_preflight_with_tier(&ctx, "Write", &write_input, false);
        match &ask {
            R4Preflight::Ask(reason) => assert!(r4_ask_is_outside_workspace(reason), "{reason}"),
            other => panic!("界外写默认档必须 Ask，实际 {other:?}"),
        }
        assert_eq!(
            r4_preflight_with_tier(&ctx, "Write", &write_input, true),
            R4Preflight::Allow,
            "完全放行档下常规界外写直接放行"
        );

        // 硬红线 ①：敏感密钥目录 —— 读与写、两个档位，一律 Deny（连卡都不弹）。
        let secrets = [
            root.join("config").join("ai").join("ai.json"),
            root.join("Modules").join("plugin.dll"),
        ];
        for path in &secrets {
            for tier in [false, true] {
                for (tool, input) in [
                    ("Read", json!({ "file_path": path.to_string_lossy() })),
                    ("Glob", json!({ "path": path.parent().unwrap().to_string_lossy() })),
                    ("Grep", json!({ "path": path.parent().unwrap().to_string_lossy(), "pattern": "key" })),
                    ("Write", json!({ "file_path": path.to_string_lossy() })),
                ] {
                    let verdict = r4_preflight_with_tier(&ctx, tool, &input, tier);
                    assert!(
                        matches!(verdict, R4Preflight::Deny(_)),
                        "tier={tier} 敏感红线 {tool} {} 必须 Deny，实际 {verdict:?}",
                        path.display()
                    );
                }
            }
        }

        // 硬红线 ②：宿主独占 `state\` 仍是 Deny（界外只读的放行不得漏到它）。
        // `hosts` 依 `r4-zones` 语义是**只读**白名单：读 Allow、写 Deny。
        for tier in [false, true] {
            let state = r4_preflight_with_tier(
                &ctx,
                "Read",
                &json!({ "file_path": root.join("state").join("chat.db").to_string_lossy() }),
                tier,
            );
            assert!(matches!(state, R4Preflight::Deny(_)), "tier={tier}: {state:?}");
            let hosts_read = r4_preflight_with_tier(
                &ctx,
                "Read",
                &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
                tier,
            );
            assert_eq!(
                hosts_read,
                R4Preflight::Allow,
                "tier={tier}: hosts 读取是只读白名单"
            );
            let hosts_write = r4_preflight_with_tier(
                &ctx,
                "Write",
                &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
                tier,
            );
            assert!(
                matches!(hosts_write, R4Preflight::Deny(_)),
                "tier={tier}: hosts 写入必须 Deny, 实际 {hosts_write:?}"
            );
        }

        // 硬红线 ③：`CMD_BLACKLIST` 与毁灭命令在任何档位依旧 Deny（越权命令绝不自动放行）。
        fs::write(
            root.join("config").join("permissions.json"),
            r#"{ "commandBlacklist": ["rm -rf"] }"#,
        )
        .unwrap();
        for tier in [false, true] {
            let blacklisted = r4_preflight_with_tier(
                &ctx,
                "Cmd",
                &json!({ "command": "rm -rf /tmp/x" }),
                tier,
            );
            assert!(matches!(blacklisted, R4Preflight::Deny(_)), "tier={tier}: {blacklisted:?}");
            let dangerous = r4_preflight_with_tier(
                &ctx,
                "Cmd",
                &json!({ "command": r"Remove-Item -Recurse -Force C:\Windows\System32" }),
                tier,
            );
            assert!(matches!(dangerous, R4Preflight::Deny(_)), "tier={tier}: {dangerous:?}");
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }


    /// A-R4-1：预检必须覆盖只读工具、网络工具与 SandboxExec，不只写类工具。
    #[test]
    fn r4_preflight_covers_read_network_mcp_and_sandbox_exec() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("preflight-all");
        let ws = root.join("workspace").join("default");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        // 默认工作区内写 / 读：零误拦。
        assert_eq!(
            r4_preflight(
                &ctx,
                "Write",
                &json!({ "file_path": ws.join("a.md").to_string_lossy() })
            ),
            R4Preflight::Allow
        );
        assert_eq!(
            r4_preflight(
                &ctx,
                "Read",
                &json!({ "file_path": ws.join("a.md").to_string_lossy() })
            ),
            R4Preflight::Allow
        );

        // state/ 与凭据：读也硬拒（以前只有写类过预检）。
        let state_read = r4_preflight(
            &ctx,
            "Read",
            &json!({ "file_path": root.join("state").join("chat.db").to_string_lossy() }),
        );
        assert!(matches!(state_read, R4Preflight::Deny(_)), "{state_read:?}");
        let state_glob = r4_preflight(
            &ctx,
            "Glob",
            &json!({ "path": root.join("state").to_string_lossy() }),
        );
        assert!(matches!(state_glob, R4Preflight::Deny(_)), "{state_glob:?}");
        // `r4-zones` 的既定语义：hosts 是**只读**白名单（读 Allow / 写 Deny）。
        let hosts = r4_preflight(
            &ctx,
            "Read",
            &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
        );
        assert_eq!(hosts, R4Preflight::Allow, "hosts 读取是只读白名单：{hosts:?}");
        let hosts_write = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
        );
        assert!(
            matches!(hosts_write, R4Preflight::Deny(_)),
            "hosts 写入必须硬拒：{hosts_write:?}"
        );

        // 没有 permissions.json 时网络工具不新增误拦。
        let fetch_ok = r4_preflight(
            &ctx,
            "WebFetch",
            &json!({ "url": "https://example.com/doc" }),
        );
        assert_eq!(fetch_ok, R4Preflight::Allow);

        fs::write(
            root.join("config").join("permissions.json"),
            r#"{
                "outsideRead": "deny",
                "outsideWrite": "deny",
                "networkMode": "deny_all"
            }"#,
        )
        .unwrap();

        let fetch_denied = r4_preflight(
            &ctx,
            "WebFetch",
            &json!({ "url": "https://example.com/doc" }),
        );
        assert!(matches!(fetch_denied, R4Preflight::Deny(_)), "{fetch_denied:?}");
        let search_denied =
            r4_preflight(&ctx, "WebSearch", &json!({ "query": "anything" }));
        assert!(matches!(search_denied, R4Preflight::Deny(_)), "{search_denied:?}");
        let mcp_denied = r4_preflight(
            &ctx,
            "mcp__demo__fetch",
            &json!({ "url": "https://example.com/x" }),
        );
        assert!(matches!(mcp_denied, R4Preflight::Deny(_)), "{mcp_denied:?}");
        let cu_denied = r4_preflight(
            &ctx,
            "ComputerUse",
            &json!({ "action": "navigate", "url": "https://example.com/" }),
        );
        assert!(matches!(cu_denied, R4Preflight::Deny(_)), "{cu_denied:?}");

        let outside = std::env::temp_dir().join(format!(
            "lunac-r4-outside-write-{}.txt",
            std::process::id()
        ));
        let outside_write = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": outside.to_string_lossy() }),
        );
        assert!(matches!(outside_write, R4Preflight::Deny(_)), "{outside_write:?}");

        // 项目级 protected_paths 可以收紧工作区内部路径。
        let project_dir = ws.join(".lunac");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            project_dir.join("permissions.json"),
            format!(
                r#"{{"protectedPaths":["{}"]}}"#,
                ws.join("secret.txt").to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        let protected = r4_preflight(
            &ctx,
            "Read",
            &json!({ "file_path": ws.join("secret.txt").to_string_lossy() }),
        );
        assert!(matches!(protected, R4Preflight::Deny(_)), "{protected:?}");

        // SandboxExec：危险命令硬拒；full-access / network / bypass 都需要人工确认。
        let dangerous = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": r"Remove-Item -Recurse -Force C:\Windows\System32" }),
        );
        assert!(matches!(dangerous, R4Preflight::Deny(_)), "{dangerous:?}");
        // Batch 2：`full-access` / `network` 是旧 AppContainer 残留，默认 `JobOnly`
        // 档下不再产生审批卡；只有 `bypass_sandbox` 仍强制人工确认。
        let full = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": "dir", "mode": "full-access" }),
        );
        assert!(
            matches!(full, R4Preflight::Allow),
            "默认 JobOnly 下 full-access 不该弹卡：{full:?}"
        );
        let bypass = r4_preflight(
            &ctx,
            "Cmd",
            &json!({ "command": "dir", "bypass_sandbox": true }),
        );
        assert!(matches!(bypass, R4Preflight::Ask(_)), "{bypass:?}");
        let network = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": "ping example.com", "network": true }),
        );
        assert!(
            matches!(network, R4Preflight::Allow),
            "默认 JobOnly 下 network 不该弹卡：{network:?}"
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_file(&outside);
    }

    /// M5 `permissions.json` 两层合并：项目级默认只能收紧，global `allowRelax` 才放宽。
    #[test]
    fn permissions_json_merges_global_and_project_conservatively() {
        let root = r4_test_root("permissions-merge");
        let global = root.join("config").join("permissions.json");
        let project = root.join(".lunac").join("permissions.json");
        fs::create_dir_all(global.parent().unwrap()).unwrap();
        fs::create_dir_all(project.parent().unwrap()).unwrap();
        fs::write(
            &global,
            r#"{
                "allowRelax": false,
                "outsideRead": "allow",
                "outsideWrite": "deny",
                "networkMode": "allowlist",
                "networkAllowDomains": ["example.com"],
                "commandWhitelist": ["cargo test"],
                "commandBlacklist": ["curl evil"],
                "protectedPaths": ["C:\\global-secret"]
            }"#,
        )
        .unwrap();
        fs::write(
            &project,
            r#"{
                "outsideRead": "allow",
                "outsideWrite": "allow",
                "networkMode": "allow_all",
                "networkAllowDomains": ["evil.com"],
                "commandWhitelist": ["python"],
                "commandBlacklist": ["rm -rf"],
                "protectedPaths": ["C:\\project-secret"]
            }"#,
        )
        .unwrap();

        let merged =
            r4_merge_permissions(r4_read_policy_file(&global), r4_read_policy_file(&project))
                .expect("permissions.json present");
        assert_eq!(merged.outside_read, Some(r4_zones::Access::Allow));
        assert_eq!(
            merged.outside_write,
            Some(r4_zones::Access::Deny),
            "project cannot relax outsideWrite without allowRelax"
        );
        assert_eq!(merged.network_mode, Some(R4NetworkMode::Allowlist));
        assert!(!merged.network_allow_domains.iter().any(|d| d == "evil.com"));
        assert!(merged.command_whitelist.iter().any(|c| c == "cargo test"));
        assert!(!merged.command_whitelist.iter().any(|c| c == "python"));
        assert!(merged.command_blacklist.iter().any(|c| c == "curl evil"));
        assert!(merged.command_blacklist.iter().any(|c| c == "rm -rf"));
        assert!(merged.protected_paths.iter().any(|p| p == "C:\\global-secret"));
        assert!(merged.protected_paths.iter().any(|p| p == "C:\\project-secret"));

        fs::write(
            &global,
            r#"{
                "allowRelax": true,
                "outsideRead": "allow",
                "outsideWrite": "deny",
                "networkMode": "allowlist",
                "networkAllowDomains": ["example.com"],
                "commandWhitelist": ["cargo test"],
                "commandBlacklist": ["curl evil"],
                "protectedPaths": ["C:\\global-secret"]
            }"#,
        )
        .unwrap();
        let relaxed =
            r4_merge_permissions(r4_read_policy_file(&global), r4_read_policy_file(&project))
                .expect("permissions.json present");
        assert_eq!(relaxed.outside_write, Some(r4_zones::Access::Allow));
        assert_eq!(relaxed.network_mode, Some(R4NetworkMode::AllowAll));
        assert!(relaxed.network_allow_domains.iter().any(|d| d == "evil.com"));
        assert!(relaxed.command_whitelist.iter().any(|c| c == "python"));

        let _ = fs::remove_dir_all(&root);
    }

    /// Batch 24·M1#3：`job_only` 降级警告**每进程只播一次**；之后成功调用不再重复，
    /// 失败调用仍保留一句短提醒（错误现场必须看得到「这一跑没有内核隔离」）。
    #[test]
    fn job_only_warning_emits_full_once_then_quiet_on_success() {
        use crate::sandbox_win::{claim_warning_once, degradation_warning, SandboxLevel};
        use std::sync::atomic::AtomicBool;

        // 自带局部标志：不与其它用例抢进程级 static。
        let flag = AtomicBool::new(false);

        // ① 第一次：完整多行降级警告。
        let first = claim_warning_once(&flag);
        assert!(first, "第一次必须认领到首播名额");
        let full = degradation_warning(SandboxLevel::JobOnly, false, first)
            .expect("第一次必须给出完整警告");
        assert!(full.contains("degraded: job_only"), "{full}");
        assert!(full.contains("NO kernel filesystem or network isolation"), "{full}");
        assert!(full.contains("Do not call this run sandboxed"), "{full}");

        // ② 第二次且成功（exit=0）：什么都不说。
        let second = claim_warning_once(&flag);
        assert!(!second, "第二次不得再认领");
        assert!(
            degradation_warning(SandboxLevel::JobOnly, false, second).is_none(),
            "成功调用不得重复降级警告"
        );

        // ③ 之后失败（exit != 0）：仍保留短提醒，便于诊断。
        let third = claim_warning_once(&flag);
        assert!(!third);
        let short = degradation_warning(SandboxLevel::JobOnly, true, third)
            .expect("失败调用必须保留短提醒");
        assert!(short.contains("degraded: job_only"), "{short}");
        assert!(
            !short.contains("Do not call this run sandboxed"),
            "短提醒不该再贴整段：{short}"
        );

        // ④ 真内核隔离档（appcontainer）压根没有降级警告要节流。
        assert!(degradation_warning(SandboxLevel::AppContainer, true, true).is_none());
        assert!(degradation_warning(SandboxLevel::AppContainer, true, false).is_none());
    }

    /// 统一分发内核的安全闸 + 诚实降级提示只出现在 tool_result 尾部。
    #[test]
    fn dispatch_gate_denies_state_and_degradation_note_lives_in_result_tail() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("dispatch-gate");
        let ws = root.join("workspace").join("default");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        let _env = RootEnv::set(&root);
        let mut ctx = test_ctx();
        ctx.cwd = ws;
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ctx.cwd.clone())));

        let err = run(
            &ctx,
            "Read",
            &json!({ "file_path": root.join("state").join("chat.db").to_string_lossy() }),
        )
        .expect_err("tools::run must deny state/ before touching disk");
        assert!(err.contains("SecurityGuard denied"), "{err}");
        assert!(err.contains("state-host-only"), "{err}");

        assert!(sandbox_degradation_tail(crate::sandbox_win::SandboxLevel::AppContainer).is_none());
        let restricted =
            sandbox_degradation_tail(crate::sandbox_win::SandboxLevel::RestrictedToken)
                .expect("restricted must be reported");
        assert!(restricted.contains("NOT kernel-blocked"), "{restricted}");
        let job = sandbox_degradation_tail(crate::sandbox_win::SandboxLevel::JobOnly)
            .expect("job-only must be reported");
        assert!(job.contains("NO kernel filesystem"), "{job}");
        assert!(job.contains("degraded"), "{job}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r4_command_guard_hard_rejects_dangerous_commands() {
        let ctx = test_ctx();
        for command in [
            r"Remove-Item -Recurse -Force C:\Windows\System32",
            r"format D: /fs:ntfs",
            r"diskpart",
            r"runas /user:Administrator cmd.exe",
            r"mimikatz",
            r"type C:\Windows\System32\config\SAM",
        ] {
            let why = r4_guard_command(&ctx, "Cmd", command)
                .expect_err("高危命令/凭据读取必须在宿主层硬拒");
            assert!(why.contains("SecurityGuard denied"), "{command}: {why}");
        }
        r4_guard_command(&ctx, "Cmd", "git status").expect("普通开发命令不该被 R4 误拦");
        r4_guard_command(&ctx, "PowerShell", "cargo test -j 1")
            .expect("普通开发命令不该被 R4 误拦");
    }

    // ── CMD-053：回合级取消（`turn_cancel`）────────────────────────────

    /// `is_stopped()` 必须**同时**看两个意图源：命令卡停止键（`stop`）与回合级暂停
    /// （`turn_cancel`）。
    ///
    /// 退化形态很具体：只读 `stop` 时，用户按的是会话级暂停 —— 那条登记若是刚好在
    /// 「插入 `SHELL_CONTROLS`」与「`run_shell` 第一拍」之间存在，命令就再也看不见
    /// 「用户已经停了」，前端一路停在「正在停止…」。
    #[test]
    fn shell_control_is_stopped_honors_turn_cancel() {
        let turn = Arc::new(AtomicBool::new(false));
        let ctl = ShellControl {
            tool_use_id: "t-turn".into(),
            turn_cancel: Some(Arc::clone(&turn)),
            ..Default::default()
        };
        assert!(!ctl.is_stopped(), "两个标志都没置位时必须放行");

        // 只置回合取消位：`stop == false` 也必须立刻判定为「该收手」。
        turn.store(true, Ordering::Relaxed);
        assert!(!ctl.stop.load(Ordering::Relaxed), "这条用例的前提：stop 尚未置位");
        assert!(ctl.is_stopped(), "turn_cancel 置位必须立刻生效（不看 stop）");
        turn.store(false, Ordering::Relaxed);

        // 只置命令卡停止键：既有行为不许回退。
        ctl.stop.store(true, Ordering::Relaxed);
        assert!(ctl.is_stopped(), "单条命令的停止键照旧生效");

        // 没装取消位（单测 / 子代理 / 后台复盘）时只看 `stop`，行为与改造前一致。
        let bare = ShellControl::new("t-bare");
        assert!(!bare.is_stopped());
        assert!(bare.turn_cancel.is_none(), "默认必须不装回合取消位");
    }

    /// `run_shell` 装了控制块 + 回合取消位之后，`turn_cancel` 一置位就必须**立刻**
    /// 杀掉子进程并如实回一句「用户停了」，而不是等满 timeout。
    #[test]
    fn run_shell_exits_promptly_when_turn_cancel_is_set() {
        let turn = Arc::new(AtomicBool::new(false));
        let ctl = Arc::new(ShellControl {
            tool_use_id: "t-run".into(),
            turn_cancel: Some(Arc::clone(&turn)),
            ..Default::default()
        });
        let mut ctx = test_ctx();
        ctx.shell_control = Some(Arc::clone(&ctl));

        // 一个保证跑得比测试长的命令（Windows 上没有 sleep 命令，`ping` 是最稳的等待）。
        #[cfg(windows)]
        let mut cmd = {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("cmd");
            c.raw_arg("/C").raw_arg("ping -n 30 127.0.0.1 > nul");
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.arg("-c").arg("sleep 30");
            c
        };

        let t0 = Instant::now();
        let ticker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            turn.store(true, Ordering::Relaxed);
        });
        let out = run_shell(&ctx, &mut cmd, 60_000, "cancel-probe").expect("被停也是一份结果");
        ticker.join().unwrap();
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_secs(10),
            "回合取消必须立刻结束命令，实测 {elapsed:?}（timeout 是 60s）"
        );
        assert!(
            out.contains("stopped by the user"),
            "结果文本要如实说「用户停了」，实测: {out}"
        );
    }

    /// CMD-116 S-5：睡等检测器 —— 认得出「拿睡等去等别的东西」，且不误伤普通命令。
    #[test]
    fn sleep_poll_detector_catches_start_sleep_and_allows_normal_commands() {
        for poll in [
            "Start-Sleep -Seconds 120; Select-String -Path foo.log -Pattern ok",
            "  start-sleep -s 30",
            "sleep 30",
            "timeout /t 60",
            "ping -n 60 127.0.0.1",
            "Start-Sleep -Milliseconds 15000",
            "echo start; Start-Sleep -Seconds 20; echo done",
        ] {
            assert!(is_long_sleep_poll_command(poll), "该拦住却放行了: {poll}");
        }
        for normal in ["cargo test", "Get-Content foo.log", "git status", "timeout 30 cargo test"] {
            assert!(!is_long_sleep_poll_command(normal), "普通命令被误伤: {normal}");
        }
    }

    /// CMD-116 S-5：转后台那条回执必须点名禁止的等待手段，否则模型照样去 `Start-Sleep`。
    #[test]
    fn background_handoff_message_forbids_sleep_polling() {
        // 与 `run_shell` 里那条 `format!` 同源（id 是唯一变量），故直接在源码里核对原文：
        // 这不依赖环境，也能挡住「有人把这段话删回去」。
        let src = concat!(include_str!("../mod.rs"), include_str!("../ctx.rs"), include_str!("../policy.rs"));
        let at = src
            .find("Command moved to the background (id={id})")
            .expect("转后台回执的原文必须在");
        let tail: String = src[at..].chars().take(600).collect();
        assert!(tail.contains("Start-Sleep"), "回执必须点名 Start-Sleep: {tail}");
        assert!(tail.contains("NEVER"), "回执的口气必须是明确的禁止: {tail}");
        assert!(tail.contains("yield your turn"), "回执要给出替代动作: {tail}");
    }

    /// Windows 的 `Cmd` 一律先切 UTF-8 代码页，避免内建命令输出按 GBK 编码后
    /// 被宿主当成 UTF-8 解码成一片替换字符。前缀只加在本进程，原命令逐字节保留。
    #[test]
    fn cmd_prefixes_utf8_code_page_without_changing_the_command() {
        let command = "echo 中文";
        let wrapped = cmd_with_utf8_code_page(command);
        if cfg!(windows) {
            assert_eq!(wrapped, "chcp 65001>nul & echo 中文");
            assert!(wrapped.ends_with(command), "原命令必须原样保留在末尾");
        } else {
            assert_eq!(wrapped, command);
        }
    }

    /// CMD-068：`Cmd` 子进程不许看到宿主的 `LUNAC_AI_CONFIG` / `LUNAC_AGENT_TOKEN`。
    ///
    /// 退化形态很具体：子进程拿到 `LUNAC_AI_CONFIG` ⇒ 它跑的任何 `cargo test` / 脚本里的
    /// 旧二进制都会把 `sk-new` 写进**用户真实**的 `config/ai.json`，退出对话后才被发现。
    #[cfg(windows)]
    #[test]
    fn cmd_strips_host_private_env_vars() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config_marker = "cmd068-cmd-ai-config-marker";
        let token_marker = "cmd068-cmd-token-marker";
        std::env::set_var("LUNAC_AI_CONFIG", config_marker);
        std::env::set_var("LUNAC_AGENT_TOKEN", token_marker);
        let out = cmd(
            &test_ctx(),
            &json!({
                "command": "echo CONFIG=[%LUNAC_AI_CONFIG%] TOKEN=[%LUNAC_AGENT_TOKEN%]",
                "timeout": 30_000,
            }),
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        std::env::remove_var("LUNAC_AGENT_TOKEN");
        let out = out.expect("Cmd should run");
        assert!(!out.contains(config_marker), "LUNAC_AI_CONFIG leaked to Cmd: {out}");
        assert!(!out.contains(token_marker), "LUNAC_AGENT_TOKEN leaked to Cmd: {out}");
    }

    /// CMD-068：`PowerShell` 子进程同样不许继承那两个宿主私有变量。
    #[cfg(windows)]
    #[test]
    fn powershell_strips_host_private_env_vars() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config_marker = "cmd068-ps-ai-config-marker";
        let token_marker = "cmd068-ps-token-marker";
        std::env::set_var("LUNAC_AI_CONFIG", config_marker);
        std::env::set_var("LUNAC_AGENT_TOKEN", token_marker);
        let out = powershell(
            &test_ctx(),
            &json!({
                // 变量存在就打印 LEAKED（记得把两个值也打出来，便于定位是哪一条漏了）。
                "command": "if ($env:LUNAC_AI_CONFIG -or $env:LUNAC_AGENT_TOKEN) { 'LEAKED ' + $env:LUNAC_AI_CONFIG + ' ' + $env:LUNAC_AGENT_TOKEN } else { 'CLEAN' }",
                "timeout": 30_000,
            }),
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        std::env::remove_var("LUNAC_AGENT_TOKEN");
        let out = out.expect("PowerShell should run");
        assert!(
            out.contains("CLEAN"),
            "PowerShell 子进程应当看不到宿主私有变量，实测: {out}"
        );
        assert!(!out.contains("LEAKED"), "宿主私有变量漏进 PowerShell: {out}");
        assert!(!out.contains(config_marker), "LUNAC_AI_CONFIG leaked to PowerShell: {out}");
        assert!(!out.contains(token_marker), "LUNAC_AGENT_TOKEN leaked to PowerShell: {out}");
    }

    /// `join_within` 是「不无限等管道 EOF」的那把闸（2026-10-03）。三条都要钉住：
    /// ① 线程很快结束时**如实拿到它的输出**；② 线程迟迟不结束时在宽限期附近返回空串
    ///（绝不阻塞到线程结束）——这正是「detached 常驻进程攥着管道」的形态；
    /// ③ `None` 直接空串（子进程退出后才转后台时可能已经丢了一个读线程）。
    #[test]
    fn join_within_bounds_the_wait_and_keeps_fast_results() {
        let fast = thread::spawn(|| "done".to_string());
        assert_eq!(join_within(Some(fast), Duration::from_secs(1)), "done");

        let slow = thread::spawn(|| {
            thread::sleep(Duration::from_secs(5));
            "late".to_string()
        });
        let t0 = Instant::now();
        let got = join_within(Some(slow), Duration::from_millis(100));
        let dt = t0.elapsed();
        assert_eq!(got, "", "宽限期内没结束应当返回空串");
        assert!(dt < Duration::from_secs(2), "只该等宽限期，实际等了 {dt:?}");

        assert_eq!(join_within(None, Duration::from_millis(10)), "");
    }

    /// 实时输出（2026-09-30）：管道分片把多字节字符劈成两半时，**不许**吐替换字符 ——
    /// 半截字符要留到下一片（`Utf8Carry`）。劈开的地方在真实场景里必然发生：一次
    /// `read` 只拿 8192 字节，中文输出随时会落在字符中间。
    #[test]
    fn utf8_carry_never_splits_a_character() {
        let bytes = "进度：50%".as_bytes();
        // 在「进」这个 3 字节字符的中间切开
        let (a, b) = bytes.split_at(4);
        let mut carry = Utf8Carry::default();
        let first = carry.push(a);
        assert!(!first.contains('\u{FFFD}'), "第一片不许出现替换字符：{first:?}");
        let second = carry.push(b);
        assert_eq!(format!("{first}{second}"), "进度：50%");
        assert_eq!(carry.flush(), "");

        // 收尾：真的收不全的残字节由 flush 兜住（宁可吐替换字符也不能把它丢掉）
        let mut carry = Utf8Carry::default();
        let _ = carry.push(&"进".as_bytes()[..1]);
        assert_eq!(carry.flush().chars().next(), Some('\u{FFFD}'));
    }

    /// Windows 下 `Cmd` **必须用 `raw_arg` 原样拼命令行**。
    ///
    /// `Command::arg` 会按 MSVC 的引号规则把参数里的 `"` 转义成 `\"`，而 `cmd /C`
    /// 的引号语义是 `cmd` 自己解释的、**不认这个转义** ⇒ 命令含空格 + 引号时整条变形
    /// （`echo "a b"` 会原样吐出 `\"a b\"`，多一层的反斜杠直接进了结果）。
    /// 这是 A9 在 hooks 上踩到的坑，复查后确认 `Cmd` 同样中招。
    ///
    /// **`PowerShell` 实测不受影响**（它的解析器认 `\"`）—— 所以那边刻意**不**改成
    /// `raw_arg`：改它就得自己重新拼一遍完整命令行，白白引入新风险。这条断言一并钉住，
    /// 防止以后有人为了「两处写法一致」把它改坏。
    #[cfg(windows)]
    #[test]
    fn quoted_shell_arguments_survive_the_command_line() {
        let ctx = test_ctx();

        let out = cmd(&ctx, &json!({ "command": "echo \"a b\"" })).expect("Cmd 应当能跑");
        assert!(out.contains("a b"), "Cmd 的引号参数被改写：{out}");
        assert!(!out.contains("\\\""), "Cmd 的输出里出现了 MSVC 转义痕迹：{out}");

        let out = powershell(&ctx, &json!({ "command": "Write-Output \"a b\"" }))
            .expect("PowerShell 应当能跑");
        assert!(out.contains("a b"), "PowerShell 的引号参数被改写：{out}");
        assert!(
            !out.contains("\\\""),
            "PowerShell 的输出里出现了 MSVC 转义痕迹：{out}"
        );
    }

    /// P0.1：AppContainer 下 PowerShell 的工作目录会漂到 `C:\`，所以脚本自带一条
    /// `Set-Location`。cwd 含空格 / 单引号时必须按 PowerShell 字面量规则转义，
    /// 否则模型拿到的相对路径解析点是错的（表现为「文件明明在，全部 ENOENT」）。
    #[test]
    fn powershell_set_location_escapes_spaces_and_single_quotes() {
        // 空路径：不生成前缀（不瞎写一条 `Set-Location ''`）。
        assert_eq!(powershell_set_location_prefix(Path::new("")), "");

        let plain = powershell_set_location_prefix(Path::new(r"D:\cc\lunac-master"));
        assert!(
            plain.contains("Set-Location -LiteralPath 'D:\\cc\\lunac-master'"),
            "普通路径要原样进单引号字面量：{plain}"
        );
        assert!(plain.contains("-ErrorAction SilentlyContinue"), "失败不许中断用户命令：{plain}");
        assert!(plain.ends_with(';'), "前缀必须以分号收尾才不吞掉用户命令：{plain}");

        // 空格：单引号字面量不需要额外转义，空格必须原样保留（不能被引号规则吃掉）。
        let spaced = powershell_set_location_prefix(Path::new(r"D:\cc\my project\src dir"));
        assert!(
            spaced.contains("-LiteralPath 'D:\\cc\\my project\\src dir'"),
            "含空格的路径必须整体落在同一个单引号字面量里：{spaced}"
        );

        // 单引号：PowerShell 单引号字面量里唯一的转义规则就是 `''`。
        let quoted = powershell_set_location_prefix(Path::new(r"D:\cc\Bob's workspace\it's here"));
        assert!(
            quoted.contains("-LiteralPath 'D:\\cc\\Bob''s workspace\\it''s here'"),
            "每个单引号都必须倍写成两个：{quoted}"
        );
        assert!(!quoted.contains("Bob's"), "落单的单引号会让整条脚本语法错误：{quoted}");
    }

    /// 同上，但钉住「前缀真的进了 `-EncodedCommand` 解出来的脚本」——
    /// 只测辅助函数会漏掉「忘了接上去」这一类回归。
    #[test]
    fn powershell_encoded_command_carries_the_working_directory() {
        use base64::Engine as _;
        let encoded = powershell_encoded_command("Get-Location", Path::new(r"D:\cc\Bob's ws"));
        let b64 = encoded
            .rsplit(' ')
            .next()
            .expect("命令行末尾是 base64 脚本");
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("必须是合法 base64");
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let script = String::from_utf16(&units).expect("必须是 UTF-16LE 脚本");
        assert!(
            script.contains("-LiteralPath 'D:\\cc\\Bob''s ws'"),
            "Set-Location 前缀没进编码脚本：{script}"
        );
        assert!(script.ends_with(";Get-Location"), "用户命令必须在最后原样收尾：{script}");
    }
