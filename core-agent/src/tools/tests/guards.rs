// core-agent/src/tools/tests/guards.rs
//
// 单测：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 用例体与断言一字未改；缩进保持原样以避免触碰多行字符串字面量内容。

use super::*;


    /// 落盘文件名必须同时带**毫秒 + pid + 进程内序号**。
    ///
    /// 三个 agent 进程（main / pet / side）共用同一个 `temp/tool-outputs`，各自的
    /// 进程内序号都从 0 开始、毫秒也常撞：没有 pid 时后写的文件会覆盖前一个会话的
    /// 输出，模型读到的就是「别人的工具结果」。
    ///
    /// 这里只验**纯函数**（不落盘、不改环境变量）：改 `LUNAC_LOG_DIR` 会污染同进程
    /// 其它并行测试的落点，之前那样写过一次就直接把 `apply_budget` 的测试带红了。
    #[test]
    fn spill_filename_carries_pid_and_sequence() {
        let pid = std::process::id().to_string();
        let first = spill_file_name(1_700_000_000_000, 0, "Read");
        let second = spill_file_name(1_700_000_000_000, 1, "Read");
        assert_ne!(first, second, "同一毫秒的两次落盘不许撞名");

        let parts: Vec<&str> = first.split('-').collect();
        assert_eq!(parts.len(), 4, "文件名要是 {{millis}}-{{pid}}-{{seq}}-{{name}}.txt: {first}");
        assert_eq!(parts[0], "1700000000000", "第一段是毫秒");
        assert_eq!(parts[1], pid, "第二段必须是本进程 pid");
        assert_eq!(parts[2], "0", "第三段是进程内序号");
        assert_eq!(parts[3], "Read.txt");

        // 工具名里的非法字符照旧过滤（MCP 工具名形如 `mcp__x`）。
        assert_eq!(
            spill_file_name(1, 2, "mcp__x/y"),
            format!("1-{pid}-2-mcp__x_y.txt")
        );
    }

    // ── CMD-028 P0-6：Windows 大小写不敏感路径守卫 ──────────────────

    /// 三条都要钉住：大小写、`\\?\` 前缀、组件边界（`D:\a\bc` 不属于 `D:\a\b`）。
    ///
    /// 这是**门禁**，不是格式化：误判的两个方向都有实际后果 ——
    /// 判「不在」会把该放行的拒掉，判「在」会放越界写。
    #[test]
    fn path_is_within_is_case_insensitive_and_prefix_safe() {
        let root = Path::new(r"D:\Work\Proj");
        // ① 大小写：NTFS 是大小写不敏感的
        assert!(path_is_within(Path::new(r"D:\WORK\PROJ\src\a.rs"), root));
        assert!(path_is_within(Path::new(r"d:\work\proj"), root), "根自身也算在内");
        // ② 扩展长度前缀（canonicalize 在 Windows 上就返回这个形态）
        assert!(path_is_within(Path::new(r"\\?\D:\Work\Proj\x.txt"), root));
        assert!(
            path_is_within(Path::new(r"D:\Work\Proj\x.txt"), Path::new(r"\\?\D:\Work\Proj")),
            "反向（根带前缀、路径不带）同样要成立"
        );
        // ③ 组件边界：`Proj2` / `ProjX` 不是子树
        assert!(!path_is_within(Path::new(r"D:\Work\Proj2\a.rs"), root));
        assert!(!path_is_within(Path::new(r"D:\Work\ProjX"), root));
        // ④ 空根 = 没配 ⇒ 一律不认（否则「没配」会变成「全放行」）
        assert!(!path_is_within(Path::new(r"D:\Work\Proj\a"), Path::new("")));
        // ⑤ 反斜杠 / 正斜杠混写归一后仍要成立
        assert!(path_is_within(Path::new("D:/Work/Proj/a.rs"), root));
    }

    /// `deny_read_dirs` 的判据必须与 `guard()` **同源**（同一个 `path_is_within`）。
    /// 原来两边各自 `starts_with`，`D:\ws\PetModels` vs `d:\ws\petmodels\model.json`
    /// 就是一次完整的绕过。
    #[test]
    fn deny_read_dirs_is_case_insensitive() {
        let deny = vec![
            PathBuf::from(r"D:\ws\PetModels"),
            PathBuf::from(r"D:\ws\Secrets"),
        ];
        let hit = in_deny_read_dirs(&deny, Path::new(r"d:\WS\petmodels\a\model.model3.json"));
        assert!(hit.is_some(), "禁读目录必须大小写不敏感地命中");
        assert!(in_deny_read_dirs(&deny, Path::new(r"D:\WS\SECRETS\k.txt")).is_some());
        assert!(in_deny_read_dirs(&deny, Path::new(r"D:\ws\PetModelsX\k.txt")).is_none());
        assert!(in_deny_read_dirs(&deny, Path::new(r"D:\ws\other\k.txt")).is_none());
        // 空目录项被跳过，不产生「全命中」
        assert!(in_deny_read_dirs(&[PathBuf::from("")], Path::new(r"D:\a\b")).is_none());
    }

    /// `guard()` 在工作区锁定下用同一套判据。
    #[test]
    fn guard_accepts_case_variants_of_the_workspace() {
        let mut ctx = test_ctx();
        ctx.locked = true;
        ctx.cwd = PathBuf::from(r"D:\Work\Proj");
        assert!(guard(&ctx, Path::new(r"d:\work\proj\src\lib.rs")).is_ok());
        assert!(guard(&ctx, Path::new(r"D:\Work\Elsewhere\a.rs")).is_err());
        // `--add-dir` 同样大小写不敏感
        ctx.add_dirs = vec![PathBuf::from(r"D:\Shared")];
        assert!(guard(&ctx, Path::new(r"d:\shared\a.rs")).is_ok());
        // 未锁定 ⇒ 一律放行（默认档位，行为不变）
        ctx.locked = false;
        assert!(guard(&ctx, Path::new(r"D:\anywhere\a.rs")).is_ok());
    }

    // ── CMD-028 P0-7：Glob / Grep 边界 ─────────────────────────────

    /// `..` 逃出搜索根：必须拒绝，且**不是**只靠「拼出来的字符串以 base 开头」判。
    #[test]
    fn glob_rejects_patterns_that_escape_the_root() {
        let mut ctx = test_ctx();
        ctx.cwd = std::env::temp_dir();
        ctx.locked = true;
        let err = glob(&ctx, &json!({ "pattern": "../../**/*.rs" })).unwrap_err();
        assert!(err.contains("escapes the search root"), "实得：{err}");
        // 绝对模式指向 workspace 之外
        let err = glob(&ctx, &json!({ "pattern": r"C:\Windows\**\*.exe" })).unwrap_err();
        assert!(err.contains("Access denied") || err.contains("escapes"), "实得：{err}");
    }

    /// deny 目录里的文件**不进** Glob 的结果（逐条出口复判）。
    #[test]
    fn glob_skips_deny_dirs_and_says_so() {
        let dir = std::env::temp_dir().join(format!("lunac-glob-deny-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let secret = dir.join("private");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("key.txt"), "x").unwrap();
        fs::write(dir.join("open.txt"), "y").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        ctx.deny_read_dirs = vec![secret.clone()];
        let out = glob(&ctx, &json!({ "pattern": "**/*.txt" })).unwrap();
        assert!(out.contains("open.txt"), "正常文件必须出现：{out}");
        assert!(!out.contains("key.txt"), "禁读目录里的文件不该出现：{out}");
        assert!(out.contains("禁读目录"), "跳过必须说出来：{out}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `walk` 在**下沉之前**剪掉 deny 子树：否则一棵巨大 deny 目录会把
    /// `MAX_ENTRIES * 5` 的名额吃光，合法目录里的文件一个都扫不到。
    #[test]
    fn walk_prunes_deny_subtrees_before_descending() {
        let dir = std::env::temp_dir().join(format!("lunac-walk-deny-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let blocked = dir.join("blocked");
        fs::create_dir_all(blocked.join("deep")).unwrap();
        for i in 0..20 {
            fs::write(blocked.join("deep").join(format!("f{i}.txt")), "x").unwrap();
        }
        fs::write(dir.join("ok.txt"), "y").unwrap();

        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let mut pruned_deny = 0usize;
        walk(
            &dir,
            0,
            &mut files,
            &mut dirs,
            std::slice::from_ref(&blocked),
            &mut pruned_deny,
        );
        assert_eq!(files.len(), 1, "只该看到 ok.txt：{files:?}");
        assert_eq!(pruned_deny, 1, "整棵被剪掉的禁读子树要计数");
        assert!(
            !dirs.iter().any(|d| d.ends_with("blocked") || d.ends_with("deep")),
            "被剪掉的子树不该出现在扫描目录表里：{dirs:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// E8：大工作区默认根下必须跳过 `backups` / `_attic` / `toolchains` / `node_modules` /
    /// `target` / `dist` / `build` / `.cache` / `.next` / `__pycache__` / `.git`；但用户把
    /// `path` 显式指进其中时仍能搜到（备份排查是真实需求，不能一刀切封死）。
    #[test]
    fn grep_and_glob_skip_high_noise_dirs_unless_path_is_explicit() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-e8-noise-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        let noise = [
            "backups",
            "_attic",
            "toolchains",
            "node_modules",
            "target",
            "dist",
            "build",
            ".cache",
            ".next",
            "__pycache__",
            ".git",
        ];
        for (i, name) in noise.iter().enumerate() {
            let sub = dir.join(name).join("nested");
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join(format!("noise{i}.ts")), "needle\n").unwrap();
            fs::write(sub.join(format!("noise{i}.js")), "needle\n").unwrap();
        }
        // 需求书里的四个固定夹具：备份 / 归档 / 依赖 / 真源码。
        fs::create_dir_all(dir.join("backups")).unwrap();
        fs::write(dir.join("backups").join("old.ts"), "needle\n").unwrap();
        fs::create_dir_all(dir.join("_attic")).unwrap();
        fs::write(dir.join("_attic").join("legacy.ts"), "needle\n").unwrap();
        fs::create_dir_all(dir.join("node_modules").join("pkg")).unwrap();
        fs::write(
            dir.join("node_modules").join("pkg").join("index.js"),
            "needle\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src").join("real.ts"), "needle\n").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        // 默认根（无 path）：只命中 src/real.ts。
        let grep_out = grep(&ctx, &json!({ "pattern": "needle" })).unwrap();
        assert!(grep_out.contains("real.ts"), "正常源码必须命中：{grep_out}");
        for skipped in ["old.ts", "legacy.ts", "index.js"] {
            assert!(
                !grep_out.contains(skipped),
                "默认 Grep 不得搜出 {skipped}：{grep_out}"
            );
        }
        for name in noise {
            assert!(
                !grep_out.contains(&format!("{name}{}", std::path::MAIN_SEPARATOR)),
                "默认 Grep 不得扫进 {name}：{grep_out}"
            );
        }
        let glob_out = glob(&ctx, &json!({ "pattern": "**/*.ts" })).unwrap();
        assert!(glob_out.contains("real.ts"), "正常源码必须命中：{glob_out}");
        for skipped in ["old.ts", "legacy.ts"] {
            assert!(
                !glob_out.contains(skipped),
                "默认 Glob 不得列出 {skipped}：{glob_out}"
            );
        }
        for name in noise {
            assert!(
                !glob_out.contains(&format!("{name}{}", std::path::MAIN_SEPARATOR)),
                "默认 Glob 不得扫进 {name}：{glob_out}"
            );
        }
        // `node_modules/pkg/index.js` 这种真实重目录同样被跳过。
        assert!(
            !glob(&ctx, &json!({ "pattern": "**/*.js" }))
                .unwrap()
                .contains("index.js"),
            "默认 Glob 不得列出 node_modules 里的文件"
        );

        // 显式 path 指进噪声目录：必须允许搜索（否则备份/工具链排障无从下手）。
        let backups = dir.join("backups");
        let explicit = grep(
            &ctx,
            &json!({ "pattern": "needle", "path": backups.display().to_string() }),
        )
        .unwrap();
        assert!(explicit.contains("old.ts"), "显式 path 必须能搜备份：{explicit}");
        let explicit_glob = glob(
            &ctx,
            &json!({ "pattern": "**/*.ts", "path": backups.display().to_string() }),
        )
        .unwrap();
        assert!(
            explicit_glob.contains("old.ts"),
            "显式 path 必须能列备份：{explicit_glob}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// E8：工具链目录 `rc=5` 受限时，失败命令尾部必须出现一行事实提示；成功的普通命令
    /// 不附加（避免每轮刷噪音）；没有受限目录时也绝不附加。
    #[test]
    fn toolchain_blocked_hint_only_on_failure_with_blocked_dirs() {
        let blocked = vec![
            PathBuf::from(r"C:\Program Files\nodejs"),
            PathBuf::from(r"D:\Git\cmd"),
        ];
        let failed = "exit code: 1\n'node' is not recognized as an internal or external command";
        let hint = toolchain_blocked_hint(failed, Some(1), &blocked)
            .expect("失败且存在受限目录时必须给出提示");
        assert!(hint.contains("[sandbox-hint]"), "{hint}");
        assert!(hint.contains("Program Files"), "要写出受限目录：{hint}");
        assert!(hint.contains("electron.exe"), "要明确禁止绕行：{hint}");
        assert!(hint.contains("node/npm/git"), "要给出正确的下一步：{hint}");

        // 退出码 0 且输出正常：即使有受限目录也不附加。
        assert!(toolchain_blocked_hint("exit code: 0\nhello", Some(0), &blocked).is_none());
        // 命令失败但根本没有受限目录：不凭空甩锅给沙箱。
        assert!(toolchain_blocked_hint(failed, Some(1), &[]).is_none());
        // 输出里出现命令未找到（即使退出码为 0）也算受限事实。
        assert!(
            toolchain_blocked_hint("CommandNotFoundException: git", Some(0), &blocked).is_some()
        );
    }

    /// 截断必须**说出来**（原来 `break` 之后什么都不说，模型以为「就这么多命中」）。
    #[test]
    fn grep_reports_truncation() {
        let dir = std::env::temp_dir().join(format!("lunac-grep-trunc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut body = String::new();
        for _ in 0..(MAX_ENTRIES + 50) {
            body.push_str("needle line\n");
        }
        fs::write(dir.join("big.txt"), body).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        let out = grep(&ctx, &json!({ "pattern": "needle", "path": dir.display().to_string() }))
            .unwrap();
        assert!(out.contains("truncated at"), "截断必须可见：{}", &out[out.len().saturating_sub(200)..]);
        let _ = fs::remove_dir_all(&dir);
    }

    // ── CMD-028 P1-27：只读档闸门 ─────────────────────────────────

    /// `SourceDiagnose` 会向来源站点发真实请求 ⇒ 只读档 / 计划相位必须问一次。
    #[test]
    fn source_diagnose_is_gated_in_read_only() {
        assert!(gated_in_read_only("SourceDiagnose"));
        assert!(gated_in_read_only("WebFetch"));
        // 纯本地只读工具不该被闸住（否则计划相位就没法看代码了）
        assert!(!gated_in_read_only("Read"));
        assert!(!gated_in_read_only("Grep"));
    }

    /// CMD-041：`ComputerUse` 的审批 / 档位契约。
    ///
    ///   · 要审批：它起真浏览器访问真网址、还会点按钮 / 打字（外部出口 + 真实操作）；
    ///   · 只读档仍要问（与 `WebBrowser` 同一列）：计划相位不许静默把请求打出去；
    ///   · 不进 `parallel_safe`：一个会话页面上的动作顺序有意义（点完再输入 ≠ 反过来），
    ///     而且它共享一条 CDP 连接。
    #[test]
    fn computer_use_approval_and_gating() {
        assert!(needs_approval("ComputerUse"), "ComputerUse 必须审批");
        assert!(gated_in_read_only("ComputerUse"), "只读档 / 计划相位也要问");
        assert!(!parallel_safe("ComputerUse"), "会话内的动作顺序有意义，必须串行");
        // 同族的 `WebBrowser` 保持原判据（别因为新工具改旧行为）。
        assert!(needs_approval("WebBrowser"));
        assert!(gated_in_read_only("WebBrowser"));
    }

    /// SetWorkspace（2026-12-01）：切换边界必须审批；只读档也要问；不能并行。
    #[test]
    fn set_workspace_approval_and_gating() {
        assert!(needs_approval("SetWorkspace"), "切换工作区必须审批");
        assert!(gated_in_read_only("SetWorkspace"), "只读档也要看到这张卡");
        assert!(!parallel_safe("SetWorkspace"), "切换是全局状态，必须串行");
    }

    // ── CMD-028 P1-28：UTF-8 BOM 与二进制判定 ─────────────────────

    /// `.ps1` / `.nsi` 的 BOM 必须保留（PowerShell 5.1 靠它判编码，丢了就中文乱码）；
    /// 没有 BOM 但含非 ASCII 时要**补一个**。
    #[test]
    fn write_preserves_bom_for_ps1_and_nsi() {
        let ps1 = Path::new("setup.ps1");
        let with_bom = "\u{feff}Write-Host '中文'\n".to_string();
        assert_eq!(
            normalize_write_content(ps1, &with_bom).unwrap(),
            with_bom,
            "带 BOM 的 .ps1 必须原样保留"
        );
        let out = normalize_write_content(ps1, "Write-Host '中文'\n").unwrap();
        assert!(out.starts_with('\u{feff}'), "无 BOM 的含非 ASCII .ps1 必须补 BOM");
        // 纯 ASCII 的 .ps1 不该被强行加 BOM（保持逐字节兼容）
        assert_eq!(
            normalize_write_content(ps1, "Write-Host 'hi'\n").unwrap(),
            "Write-Host 'hi'\n"
        );
        // .nsi 同理
        let nsi = Path::new("installer.nsi");
        assert_eq!(
            normalize_write_content(nsi, "\u{feff}Name \"安装\"\n").unwrap(),
            format!("\u{feff}Name \"安装\"\n")
        );
        // 其它扩展名仍然一律去 BOM（既有行为）
        assert_eq!(
            normalize_write_content(Path::new("a.rs"), "\u{feff}fn main() {}\n").unwrap(),
            "fn main() {}\n"
        );
        // .cmd 的非 ASCII 内容仍然拒绝
        assert!(normalize_write_content(Path::new("run.cmd"), "echo 你好").is_err());
    }

    /// UTF-16LE 文本不能被判成二进制（`Set-Content -Encoding Unicode` 的默认产物）。
    #[test]
    fn utf16_text_is_not_binary() {
        // "hello world" 的 UTF-16LE（无 BOM）
        let le: Vec<u8> = "hello world"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert!(!is_binary(&le), "UTF-16LE 是文本");
        let with_bom: Vec<u8> = std::iter::once(0xFFu8)
            .chain(std::iter::once(0xFE))
            .chain(le.iter().copied())
            .collect();
        assert!(!is_binary(&with_bom));
        assert_eq!(detect_text_encoding(&with_bom), TextEncoding::Utf16Le);
        assert_eq!(decode_utf16(&with_bom, false), "hello world");
        // 高偏移处的 NUL 不再让整文件被判二进制（原来是 8KB 采样内的单个 NUL）
        let mut mostly_text = vec![b'a'; 9000];
        mostly_text.push(0);
        assert!(!is_binary(&mostly_text), "零星 NUL 不该一票否决");
        // 真二进制仍然要判出来：大量控制字节（真二进制绝不会是「零星几个」）
        assert!(is_binary(&[0x01u8, 0x02, 0x03, 0x04].repeat(1024)));
        // 全 NUL 的二进制（稀疏文件头部 / 零填充）同样要判出来
        assert!(is_binary(&[0u8; 4096]));
    }

    /// 原子写：写完内容完整、同目录里不留临时文件。
    #[test]
    fn write_atomic_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("lunac-write-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.txt");
        fs::write(&target, "old-content").unwrap();
        write_atomic(&target, b"new-content").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new-content");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件必须被 rename 掉：{leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `run_git` 必须清掉继承式 `GIT_*`：否则 `EnterWorktree` 会在**另一个仓**里动手。
    ///
    /// 断言的是「结果不再指向那个被塞进来的仓」，而不是「一定返回 `dir` 的路径」——
    /// 后者取决于父进程 `GIT_DIR` 的形状（git 对 `GIT_DIR` + `env_remove` 的组合有
    /// 自己的一套行为），而**本函数要保证的只是前者**：外部环境不能决定动哪个仓。
    #[test]
    fn run_git_ignores_inherited_git_dir() {
        let dir = std::env::temp_dir().join(format!("lunac-git-env-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|o| !o.status.success())
            .unwrap_or(true)
        {
            let _ = fs::remove_dir_all(&dir);
            return; // 环境里没有 git ⇒ 这条用例无从验证（不假装通过）
        }
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        if status.map(|s| !s.success()).unwrap_or(true) {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        // 父进程环境里塞一个指向别处的 GIT_DIR。/ 内部就是「清掉 GIT_*」的 断言。
        let elsewhere = std::env::temp_dir().join(format!("lunac-git-other-{}", std::process::id()));
        std::env::set_var("GIT_DIR", &elsewhere);
        let out = run_git(&dir, &["rev-parse", "--show-toplevel"]);
        std::env::remove_var("GIT_DIR");
        let elsewhere_s = elsewhere.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
        match out {
            // 清掉了 ⇒ 不会拿到那个外部目录（可能报错、也可能返回 dir，两者都合格）
            Ok(top) => assert!(
                !top.to_ascii_lowercase().replace('/', "\\").starts_with(&elsewhere_s),
                "必须无视继承来的 GIT_DIR，实得 {top}"
            ),
            // 报错也算「没有跟着 GIT_DIR 走」（本用例的判据是「不被外部环境劫持」）
            Err(e) => assert!(
                !e.to_ascii_lowercase().replace('/', "\\").contains(&elsewhere_s),
                "错误信息里不该出现那个外部目录：{e}"
            ),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// `AskUserQuestion` 的工具描述必须要求「先给一段可见上下文」（2026-11-03，§待办 1-10）。
    ///
    /// 工具描述是模型唯一能看到的调用纪律；措辞丢了，就等于没这条规则 —— 用户又会只看到
    /// 一张孤立的提问卡。
    #[test]
    fn ask_user_question_requires_a_visible_summary_first() {
        let tools = defs(&[]);
        let ask = tools
            .iter()
            .find(|tool| tool.get("name").and_then(|value| value.as_str()) == Some("AskUserQuestion"))
            .expect("AskUserQuestion 必须在默认工具集里");
        let description = ask
            .get("description")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        assert!(
            description.contains("Before calling it"),
            "描述里没写「调用之前先输出一段上下文」"
        );
        assert!(
            description.contains("visible reply"),
            "没要求写进可见正文（thinking 块默认收起，用户看不到）"
        );
    }


    // ── Wave 2 P-CLEAN-1：冻结前缀 ToolGateway ─────────────────────

    #[test]
    fn tool_gateway_schema_is_frozen_and_minimal() {
        let def = tool_gateway_def();
        assert_eq!(def["name"], "ToolGateway");
        let props = &def["input_schema"]["properties"];
        // Slice U1-B：`op` 新增 `search`（延迟工具检索）。
        assert_eq!(props["op"]["enum"], json!(["search", "help", "call"]));
        assert_eq!(props["tool"]["type"], "string");
        assert_eq!(props["query"]["type"], "string");
        assert_eq!(props["args"]["type"], "object");
        assert_eq!(def["input_schema"]["required"], json!(["op"]));
    }

    /// Slice U1-B：`op="search"` 必须能按关键词找到延迟工具，且带参数名。
    #[test]
    fn tool_gateway_search_finds_deferred_tools() {
        let ctx = test_ctx();
        let shots = run(&ctx, "ToolGateway", &json!({ "op": "search", "query": "截图" }))
            .expect("search must succeed");
        assert!(shots.contains("Screenshot"), "{shots}");
        assert!(
            shots.contains("ToolGateway(op=\"call\""),
            "必须告诉模型怎么接着调：{shots}"
        );
        assert!(shots.contains("params:"), "必须带顶层参数名：{shots}");

        let cron = run(&ctx, "ToolGateway", &json!({ "op": "search", "query": "cron" }))
            .expect("search must succeed");
        assert!(cron.contains("CronCreate"), "{cron}");

        // 空 query 是可纠正的错误文本（不是 panic / 空串）。
        let empty = run(&ctx, "ToolGateway", &json!({ "op": "search" }))
            .expect("empty query must be a readable note");
        assert!(empty.contains("requires a non-empty"), "{empty}");
        // 未知 op 的文案提一下 search。
        let bad = run(&ctx, "ToolGateway", &json!({ "op": "bogus", "tool": "Read" }))
            .expect_err("unknown op must fail");
        assert!(bad.contains("search"), "{bad}");
    }

    #[test]
    fn tool_gateway_help_looks_up_the_full_registry() {
        let read = tool_gateway_help("Read").expect("Read must be in the registry");
        assert!(read.contains("Tool: Read"), "{read}");
        assert!(read.contains("file_path"), "{read}");
        let glob = tool_gateway_help(" glob ").expect("case/space-insensitive lookup");
        assert!(glob.contains("Tool: Glob"), "{glob}");
        assert!(tool_gateway_help("ToolGateway").unwrap().contains("op"));
        assert!(tool_gateway_help("NoSuchTool").is_none());
    }

    #[test]
    fn tool_gateway_help_and_recursion_are_safe() {
        let ctx = test_ctx();
        let help = run(
            &ctx,
            "ToolGateway",
            &json!({ "op": "help", "tool": "Glob" }),
        )
        .expect("help must succeed");
        assert!(help.contains("Tool: Glob"), "{help}");

        let recursive = run(
            &ctx,
            "ToolGateway",
            &json!({ "op": "call", "tool": "ToolGateway", "args": {} }),
        )
        .expect_err("recursive gateway calls must be rejected");
        assert!(recursive.contains("recursive"), "{recursive}");

        let bad_args = run(
            &ctx,
            "ToolGateway",
            &json!({ "op": "call", "tool": "Read", "args": "nope" }),
        )
        .expect_err("args must be an object");
        assert!(bad_args.contains("JSON object"), "{bad_args}");
    }

    // ── Wave 3 P-TERM-1：PTY 会话工具只走 ToolGateway ───────────────

    #[test]
    fn terminal_tools_are_gateway_only_and_reachable() {
        let pty_tools = [
            "TerminalStart",
            "TerminalWrite",
            "TerminalRead",
            "TerminalResize",
            "TerminalStop",
        ];
        let all = names(&defs(&[]));
        for name in pty_tools {
            assert!(
                all.contains(&name.to_string()),
                "{name} must be in the tool registry so ToolGateway can find it"
            );
            assert!(
                tool_gateway_help(name).is_some(),
                "ToolGateway(op=help) must expose {name}"
            );
            assert!(
                !crate::harness::CLEAN_CORE_TOOL_NAMES.contains(&name),
                "{name} must NOT bloat the frozen CleanCore top-level array"
            );
        }
        // Command-shaped actions require the approval gate.
        for name in ["TerminalStart", "TerminalWrite", "TerminalStop"] {
            assert!(needs_approval(name), "{name} must require approval");
            assert!(gated_in_read_only(name), "{name} must ask in read-only mode");
        }
        assert!(!needs_approval("TerminalRead"));
        assert!(!needs_approval("TerminalResize"));

        let mut clean = defs(&[]);
        crate::harness::ToolProfile::CleanCore.retain(&mut clean);
        let clean_names = names(&clean);
        for name in pty_tools {
            assert!(
                !clean_names.contains(&name.to_string()),
                "{name} leaked into CleanCore's frozen prefix"
            );
        }
    }

    // ── Wave 4 P-M4-DIFFUSE-1：SemanticSearch 只走 ToolGateway ──────

    #[test]
    fn semantic_search_tool_schema_help_and_gateway_dispatch() {
        let all = defs(&[]);
        let def = all
            .iter()
            .find(|def| def["name"] == "SemanticSearch")
            .expect("SemanticSearch must be in the built-in registry");
        assert_eq!(def["input_schema"]["required"], json!(["query"]));
        assert_eq!(
            def["input_schema"]["properties"]["source"]["enum"],
            json!(["code", "memory", "image"])
        );
        assert_eq!(
            def["input_schema"]["properties"]["limit"]["type"],
            "integer"
        );
        assert!(
            tool_gateway_help("SemanticSearch").is_some(),
            "ToolGateway(op=help) must expose SemanticSearch"
        );
        assert!(
            !crate::harness::CLEAN_CORE_TOOL_NAMES.contains(&"SemanticSearch"),
            "SemanticSearch must NOT bloat the frozen CleanCore top-level array"
        );
        let mut clean = defs(&[]);
        crate::harness::ToolProfile::CleanCore.retain(&mut clean);
        assert!(
            !names(&clean).contains(&"SemanticSearch".to_string()),
            "SemanticSearch leaked into CleanCore's frozen prefix"
        );

        // daemon 环境变量未设置：ToolGateway(op=call) 必须真正落到 SemanticSearch，
        // 并返回结构化提示（而不是 "Unknown tool" 或网络错误）。
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let saved_port = std::env::var("LUNAC_DAEMON_PORT").ok();
        let saved_token = std::env::var("LUNAC_DAEMON_TOKEN").ok();
        std::env::remove_var("LUNAC_DAEMON_PORT");
        std::env::remove_var("LUNAC_DAEMON_TOKEN");
        let ctx = test_ctx();
        let out = run(
            &ctx,
            "ToolGateway",
            &json!({
                "op": "call",
                "tool": "SemanticSearch",
                "args": { "query": "音频防爆音平滑" }
            }),
        )
        .expect("ToolGateway call must reach SemanticSearch");
        restore_env("LUNAC_DAEMON_PORT", saved_port);
        restore_env("LUNAC_DAEMON_TOKEN", saved_token);
        assert!(out.contains("daemon_env_unset"), "{out}");
        assert!(out.contains("LUNAC_DAEMON_PORT"), "{out}");

        // 参数校验：source 只接受 code / memory / image。
        let bad = semantic_search_with_daemon(
            &json!({ "query": "x", "source": "bogus" }),
            None,
            None,
        )
        .expect_err("bogus source must be rejected");
        assert!(bad.contains("source"), "{bad}");
        // `source = "image"` 必须通过校验（与 code / memory 并列），
        // 随后才因 daemon 环境变量未设置返回结构化提示。
        let image = semantic_search_with_daemon(
            &json!({ "query": "mascot-cat", "source": "image" }),
            None,
            None,
        )
        .expect("source=image must be accepted");
        assert!(image.contains("daemon_env_unset"), "{image}");
    }

    fn restore_env(name: &str, value: Option<String>) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn terminal_line_editor_and_ansi_snapshot_are_clean() {
        let mut line = String::new();
        assert_eq!(agent_line_input(&mut line, "abc\u{7f}d\r"), "abd\r\n");
        assert_eq!(agent_line_input(&mut line, "echo hi\n"), "echo hi\r\n");
        assert_eq!(
            strip_ansi("\u{1b}[31mred\u{1b}[0m 中文\r\n"),
            "red 中文\r\n"
        );
    }

    // ── R4：AI 写契约与自动审批零越界 ──────────────────────────────

    #[test]
    fn r4_write_guard_blocks_sensitive_paths_and_workspace_escape() {
        let dir = std::env::temp_dir().join(format!("lunac-r4-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        assert!(
            r4_guard_write(&ctx, "Write", &dir.join("ok.txt")).is_ok(),
            "绑定工作区内的普通写必须放行"
        );
        let outside = dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lunac-r4-outside.txt");
        // 界外写 = AskAlways：审批闸会强制问人；执行侧在“已批准”的前提下放行。
        let preflight = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": outside.to_string_lossy() }),
        );
        assert!(
            matches!(preflight, R4Preflight::Ask(_)),
            "工作区外写必须进入人工确认，实际 {preflight:?}"
        );
        assert!(
            r4_guard_write(&ctx, "Write", &outside).is_ok(),
            "执行侧只拦 Deny；Ask 由审批闸负责"
        );

        #[cfg(windows)]
        for target in [Path::new(r"C:\Windows\System32\drivers\etc\hosts")] {
            let why = r4_guard_write(&ctx, "Write", target)
                .expect_err("不可覆盖敏感路径必须拒");
            assert!(why.contains("r4:hard-protected"), "{target:?}: {why}");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r4_preflight_asks_outside_and_denies_credentials() {
        let dir = std::env::temp_dir().join(format!("lunac-r4-preflight-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let inside = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": dir.join("ok.txt").to_string_lossy() }),
        );
        assert_eq!(inside, R4Preflight::Allow, "工作区内写必须放行");

        let outside = dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lunac-r4-preflight-outside.txt");
        let ask = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": outside.to_string_lossy() }),
        );
        assert!(matches!(ask, R4Preflight::Ask(_)), "{ask:?}");

        let deny = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
        );
        assert!(matches!(deny, R4Preflight::Deny(_)), "{deny:?}");

        // 2026-12-24 语义：工作区外的**只读**命令/路径读取放行（不再弹卡），
        // 写入类才 Ask；`bypass_sandbox` 无论读写一律强制人工确认。
        let outside_cmd = r4_preflight(&ctx, "Cmd", &json!({ "command": "dir D:\\" }));
        assert_eq!(
            outside_cmd,
            R4Preflight::Allow,
            "out-of-workspace read-only command stays allowed: {outside_cmd:?}"
        );
        let outside_ps = r4_preflight(&ctx, "PowerShell", &json!({ "command": "Get-ChildItem D:\\" }));
        assert_eq!(
            outside_ps,
            R4Preflight::Allow,
            "out-of-workspace read-only PowerShell stays allowed: {outside_ps:?}"
        );
        // 界外写仍必须走审批卡，且带 outside_workspace 标注。
        let R4Preflight::Ask(reason) = &ask else {
            panic!("界外写应进审批卡：{ask:?}");
        };
        let reason = reason.clone();
        assert!(
            r4_ask_is_outside_workspace(&reason),
            "outside_workspace marker missing: {reason}"
        );
        let outside_cmd_bypass = r4_preflight(
            &ctx,
            "Cmd",
            &json!({ "command": "dir D:\\", "bypass_sandbox": true }),
        );
        assert!(
            matches!(outside_cmd_bypass, R4Preflight::Ask(_)),
            "bypass_sandbox must still force a human card: {outside_cmd_bypass:?}"
        );
        // 凭据（系统 hive）读也必须硬拒；`hosts` 是只读白名单，不再算凭据。
        let credential_cmd = r4_preflight(
            &ctx,
            "Cmd",
            &json!({ "command": r"type C:\Windows\System32\config\SAM" }),
        );
        assert!(matches!(credential_cmd, R4Preflight::Deny(_)), "{credential_cmd:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// E8.5：敏感硬红线（`config\` / `Modules\` / `.ssh`）在**任何档位**
    /// （含 `bypassPermissions`）一律硬拦截 —— 连审批卡都不弹。
    #[test]
    fn e85_sensitive_redlines_deny_in_every_tier() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("e85-redline");
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        fs::create_dir_all(root.join("Modules")).unwrap();
        let _env = RootEnv::set(&root);
        let ctx = test_ctx();

        let config = root.join("config").join("ai").join("ai.json");
        let modules = root.join("Modules").join("plugin.dll");
        for path in [&config, &modules] {
            assert!(
                sensitive_hard_redline(path).is_some(),
                "{} 必须命中敏感硬红线",
                path.display()
            );
            assert!(
                r4_guard_write(&ctx, "Write", path).is_err(),
                "执行侧必须硬拒 {}",
                path.display()
            );
            for bypass in [false, true] {
                let write = r4_preflight_with_tier(
                    &ctx,
                    "Write",
                    &json!({ "file_path": path.to_string_lossy() }),
                    bypass,
                );
                assert!(
                    matches!(write, R4Preflight::Deny(_)),
                    "bypass={bypass} 写入 {} 必须 Deny，实际 {write:?}",
                    path.display()
                );
                let read = r4_preflight_with_tier(
                    &ctx,
                    "Read",
                    &json!({ "file_path": path.to_string_lossy() }),
                    bypass,
                );
                assert!(
                    matches!(read, R4Preflight::Deny(_)),
                    "bypass={bypass} 读取 {} 必须 Deny，实际 {read:?}",
                    path.display()
                );
            }
        }

        // 用户 `.ssh`：红线独立于安装根，任何档位都拒。
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let key = PathBuf::from(profile).join(".ssh").join("id_rsa");
            assert!(sensitive_hard_redline(&key).is_some(), ".ssh 必须命中红线");
            let denied = r4_preflight_with_tier(
                &ctx,
                "Write",
                &json!({ "file_path": key.to_string_lossy() }),
                true,
            );
            assert!(matches!(denied, R4Preflight::Deny(_)), "{denied:?}");
        }

        let _ = fs::remove_dir_all(&root);
    }
