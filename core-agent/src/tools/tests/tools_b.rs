// core-agent/src/tools/tests/tools_b.rs
//
// 单测：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 用例体与断言一字未改；缩进保持原样以避免触碰多行字符串字面量内容。

use super::*;

    /// worktree 目录名带**仓库前缀**（防跨仓库撞名，2026-10-11）：`<仓库目录名>-<name>`；
    /// 仓库根末段取不到时回退 `repo`。分支名不加前缀（分支是每仓库独立的 ref）。
    /// SetWorkspace（2026-12-01）：切换后 effective_cwd / guard 都跟着走；
    /// worktree 内拒绝切换（worktree 优先级更高）。
    #[test]
    fn set_workspace_switches_effective_cwd_and_guard() {
        let base = std::env::temp_dir().join(format!(
            "lunac-set-workspace-{}",
            std::process::id()
        ));
        let from = base.join("from");
        let to = base.join("to");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = from.clone();
        ctx.locked = true;

        let text = set_workspace(&ctx, &json!({ "path": to.display().to_string() })).unwrap();
        assert!(text.contains("Workspace switched"), "{text}");
        let real_to = strip_verbatim(&to.canonicalize().unwrap());
        assert_eq!(effective_cwd(&ctx), real_to, "相对路径必须解析到新工作区");
        assert!(guard(&ctx, &real_to.join("a.txt")).is_ok(), "新工作区可写");
        assert!(guard(&ctx, &from.join("b.txt")).is_err(), "旧工作区不再放行");

        // 即使原进程是「未锁」档，模型主动切过去后也必须收边界。
        ctx.locked = false;
        assert!(
            guard(&ctx, &from.join("c.txt")).is_err(),
            "SetWorkspace 之后未锁档也要收边界"
        );
        ctx.locked = true;

        // 已在目标目录：不重复切换，明确报错。
        let again = set_workspace(&ctx, &json!({ "path": real_to.display().to_string() }))
            .expect_err("同一目录应报 already");
        assert!(again.contains("Already working"), "{again}");

        // worktree 内：拒绝（否则看起来像切了、实际仍用 worktree）。
        *ctx.worktree.lock().unwrap() = Some(from.clone());
        let why = set_workspace(&ctx, &json!({ "path": real_to.display().to_string() }))
            .expect_err("worktree 内必须拒绝");
        assert!(why.contains("ExitWorktree"), "{why}");

        // 不存在的目录：拒绝，且状态不变。
        *ctx.worktree.lock().unwrap() = None;
        let before = effective_cwd(&ctx);
        let missing = set_workspace(&ctx, &json!({ "path": base.join("nope").display().to_string() }))
            .expect_err("不存在的目录必须拒绝");
        assert!(missing.contains("does not exist"), "{missing}");
        assert_eq!(effective_cwd(&ctx), before);

        let _ = fs::remove_dir_all(&base);
    }

    /// CMD-064：`SetWorkspace` 不许切到盘符根 / 应用数据目录 / 读禁目录 ——
    /// 否则「批准切换」等于把后续写入的边界挪到凭据或整盘上。
    #[test]
    fn set_workspace_rejects_sensitive_targets() {
        let base = std::env::temp_dir().join(format!(
            "lunac-set-workspace-deny-{}",
            std::process::id()
        ));
        let from = base.join("from");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&from).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = from.clone();
        ctx.locked = true;

        #[cfg(windows)]
        {
            let why = set_workspace(&ctx, &json!({ "path": r"D:\" }))
                .expect_err("盘符根必须拒绝");
            assert!(why.contains("drive root"), "{why}");
        }

        for reserved in ["config", "Modules", "plugins", "plugin-data"] {
            let dir = base.join(reserved).join("proj");
            fs::create_dir_all(&dir).unwrap();
            let why = set_workspace(&ctx, &json!({ "path": dir.display().to_string() }))
                .expect_err("保留目录必须拒绝");
            assert!(why.contains("reserved"), "{why}");
        }

        let blocked = base.join("secret");
        fs::create_dir_all(&blocked).unwrap();
        ctx.deny_read_dirs = vec![blocked.clone()];
        let why = set_workspace(&ctx, &json!({ "path": blocked.display().to_string() }))
            .expect_err("读禁目录必须拒绝");
        assert!(why.contains("read-blocked"), "{why}");
        assert!(
            ctx.workspace.lock().unwrap().is_none(),
            "被拒绝时工作区状态必须不变"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn worktree_dir_name_prefixes_the_repo() {
        assert_eq!(worktree_dir_name("D:/a/b/myproj", "wt1"), "myproj-wt1");
        assert_eq!(
            worktree_dir_name(r"D:\x\repo-name", "feat/one"),
            "repo-name-feat/one"
        );
        // 末段取不到（空 / 根）⇒ 回退 `repo`
        assert_eq!(worktree_dir_name("", "wt"), "repo-wt");
        assert_eq!(worktree_dir_name("/", "wt"), "repo-wt");
    }

    /// `SendUserFile`（2026-10-11）：路径处理与 `Read` 同源、返回**可读的元信息**；
    /// 不存在的文件 / 目录都要**报错**（绝不静默成功）。
    #[test]
    fn send_user_file_reports_metadata_and_errors() {
        let dir = std::env::temp_dir().join(format!("lunac-userfile-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("report.txt");
        fs::write(&file, "hello world\n").unwrap();

        let ctx = test_ctx();
        let (receipt, payload) = send_user_file(
            &ctx,
            &json!({ "file_path": file.to_str().unwrap() }),
        )
        .expect("存在的文件应当成功");
        assert!(receipt.contains("Presented"), "回执应说明已呈递：{receipt}");
        assert_eq!(payload["kind"], json!("text"));
        assert_eq!(payload["name"], json!("report.txt"));
        assert_eq!(payload["size"], json!(12));
        // 未要求预览 ⇒ 不带 preview 字段（大文件 / 二进制默认不塞内容）
        assert!(payload.get("preview").is_none(), "默认不应有 preview：{payload}");

        // 分类：按扩展名
        let img = dir.join("pic.png");
        fs::write(&img, [0x89u8, 0x50, 0x4E, 0x47]).unwrap();
        let (_, ip) = send_user_file(&ctx, &json!({ "file_path": img.to_str().unwrap() })).unwrap();
        assert_eq!(ip["kind"], json!("image"));

        // 不存在的文件 ⇒ 可读错误（含路径），**不是** Ok
        let missing = dir.join("nope.txt");
        let err = send_user_file(&ctx, &json!({ "file_path": missing.to_str().unwrap() }))
            .expect_err("不存在的文件必须报错");
        assert!(err.contains("nope.txt"), "错误里应能看出是哪个文件：{err}");

        // 目录 ⇒ 明确拒绝（本工具只递单个文件）
        let err = send_user_file(&ctx, &json!({ "file_path": dir.to_str().unwrap() }))
            .expect_err("目录必须被拒");
        assert!(err.contains("is a directory"), "应当说明是目录：{err}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// 编码闸（2026-11-05，§待办 1-17 第 5 条）：
    /// ① 写入一律剥掉 UTF-8 BOM；② `.cmd` / `.bat` 含非 ASCII 直接拒绝且不落盘。
    #[test]
    fn write_strips_bom_and_refuses_non_ascii_cmd() {
        let dir = std::env::temp_dir().join(format!("lunac-encoding-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let txt = dir.join("note.txt");
        write(
            &ctx,
            &json!({ "file_path": txt.to_str().unwrap(), "content": "\u{feff}hello\n" }),
        )
        .expect("普通文本应写入");
        let bytes = fs::read(&txt).unwrap();
        assert!(
            !bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "写入必须剥掉 UTF-8 BOM"
        );

        let cmd = dir.join("run.cmd");
        let err = write(
            &ctx,
            &json!({
                "file_path": cmd.to_str().unwrap(),
                "content": "@echo off\necho 你好\n"
            }),
        )
        .expect_err("含中文的 .cmd 必须拒绝");
        assert!(err.contains("non-ASCII"), "错误要说明原因：{err}");
        assert!(!cmd.exists(), "被拒绝时不得落盘");

        write(
            &ctx,
            &json!({
                "file_path": cmd.to_str().unwrap(),
                "content": "@echo off\r\nnode \"%~dp0run.mjs\" %*\r\n"
            }),
        )
        .expect("纯 ASCII 的 .cmd 应允许");

        let _ = fs::remove_dir_all(&dir);
    }

    /// `SendUserFile` 的可选预览**严格有界**：文本被截断到字符上限，二进制 / 图片**永不**带正文。
    #[test]
    fn send_user_file_preview_is_bounded_and_binary_excluded() {
        let dir = std::env::temp_dir().join(format!("lunac-userfile-prev-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let big = dir.join("big.txt");
        let text: String = "x".repeat(FILE_PREVIEW_CHARS + 500);
        fs::write(&big, &text).unwrap();

        let ctx = test_ctx();
        let (_, payload) = send_user_file(
            &ctx,
            &json!({ "file_path": big.to_str().unwrap(), "preview": true }),
        )
        .unwrap();
        let prev = payload["preview"].as_str().expect("文本应带预览");
        assert_eq!(prev.chars().count(), FILE_PREVIEW_CHARS, "预览必须截断到上限");

        // 二进制（.png）：即使 preview=true 也不给正文
        let bin = dir.join("blob.png");
        fs::write(&bin, vec![0u8; 64]).unwrap();
        let (_, payload) =
            send_user_file(&ctx, &json!({ "file_path": bin.to_str().unwrap(), "preview": true }))
                .unwrap();
        assert!(payload.get("preview").is_none(), "二进制不应带预览：{payload}");
        assert_eq!(payload["kind"], json!("image"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// `PushNotification` 的节流判据（纯函数）：间隔内要等、到点即放行。
    #[test]
    fn push_notification_wait_ms_is_a_pure_gate() {
        let t = Instant::now();
        assert!(push_notification_wait_ms(t, None).is_none(), "首次一定放行");
        assert_eq!(
            push_notification_wait_ms(t, Some(t - Duration::from_millis(1))),
            Some(PUSH_NOTIFICATION_MIN_INTERVAL_MS - 1),
            "刚发过应当要等剩余时间"
        );
        assert!(
            push_notification_wait_ms(t, Some(t - Duration::from_millis(PUSH_NOTIFICATION_MIN_INTERVAL_MS as u64)))
                .is_none(),
            "到点即放行"
        );
    }

    /// `PushNotification`：首次成功且标题/正文被截断，**紧接着的第二次被节流拒绝**（防刷屏）。
    /// 用 `LAST_PUSH_NOTIFICATION` 复位保证这条断言与其他单测互不影响。
    #[test]
    fn push_notification_throttles_and_truncates() {
        if let Ok(mut g) = LAST_PUSH_NOTIFICATION.lock() {
            *g = None;
        }
        let long_title = "T".repeat(PUSH_TITLE_MAX_CHARS + 50);
        let long_body = "B".repeat(PUSH_BODY_MAX_CHARS + 50);
        let (receipt, payload) = push_notification(
            &json!({ "title": long_title, "body": long_body }),
        )
        .expect("首次通知应当成功");
        assert_eq!(payload["title"].as_str().unwrap().chars().count(), PUSH_TITLE_MAX_CHARS);
        assert_eq!(payload["body"].as_str().unwrap().chars().count(), PUSH_BODY_MAX_CHARS);
        assert!(receipt.contains("Notification sent"), "回执：{receipt}");

        // 紧接着再来一条 ⇒ 被节流（同一次测试内，无并发干扰）
        let err = push_notification(&json!({ "title": "again", "body": "again" }))
            .expect_err("间隔内第二次必须被拒");
        assert!(err.contains("rate-limited"), "应当说明被节流：{err}");

        // 空标题 / 空正文也要拒
        if let Ok(mut g) = LAST_PUSH_NOTIFICATION.lock() {
            *g = None;
        }
        assert!(push_notification(&json!({ "title": "", "body": "x" })).is_err());
        assert!(push_notification(&json!({ "title": "x", "body": "  " })).is_err());
        if let Ok(mut g) = LAST_PUSH_NOTIFICATION.lock() {
            *g = None;
        }
    }

    /// `NotebookEdit` 必须**只动目标 cell**，并保住 `nbformat` / `metadata` / 其它 cell，
    /// 缩进沿用原文件（避免整文件 diff 噪声）。
    #[test]
    fn notebook_edit_replaces_only_the_target_cell() {
        let dir = std::env::temp_dir().join(format!("lunac-nbedit-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("nb.ipynb");
        // 手写一份 Jupyter 落盘风格（indent=1、sort_keys）的 fixture
        let original = [
            "{",
            " \"cells\": [",
            "  {",
            "   \"cell_type\": \"code\",",
            "   \"execution_count\": null,",
            "   \"id\": \"keep-me\",",
            "   \"metadata\": {},",
            "   \"outputs\": [],",
            "   \"source\": [",
            "    \"print(1)\\n\"",
            "   ]",
            "  },",
            "  {",
            "   \"cell_type\": \"markdown\",",
            "   \"id\": \"edit-me\",",
            "   \"metadata\": {},",
            "   \"source\": [",
            "    \"old\\n\"",
            "   ]",
            "  }",
            " ],",
            " \"metadata\": {},",
            " \"nbformat\": 4,",
            " \"nbformat_minor\": 5",
            "}",
            "",
        ]
        .join("\n");
        fs::write(&path, &original).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        let out = notebook_edit(
            &ctx,
            &json!({
                "notebook_path": path.to_str().unwrap(),
                "cell_id": "edit-me",
                "new_source": "line1\nline2\n"
            }),
        )
        .expect("NotebookEdit 应当成功");
        assert!(out.contains("Replaced"), "回执应说明做了什么：{out}");

        let after = fs::read_to_string(&path).unwrap();
        let doc: Value = serde_json::from_str(&after).unwrap();
        // 目标 cell 变了
        assert_eq!(doc.pointer("/cells/1/source"), Some(&json!(["line1\n", "line2\n"])));
        assert_eq!(
            doc.pointer("/cells/1/cell_type").and_then(Value::as_str),
            Some("markdown")
        );
        // 其它 cell / 顶层字段原样
        assert_eq!(doc.pointer("/cells/0/source"), Some(&json!(["print(1)\n"])));
        assert_eq!(doc.pointer("/cells/0/id").and_then(Value::as_str), Some("keep-me"));
        assert_eq!(doc.pointer("/cells/0/execution_count"), Some(&Value::Null));
        assert_eq!(doc.pointer("/nbformat"), Some(&json!(4)));
        assert_eq!(doc.pointer("/metadata"), Some(&json!({})));
        // 风格：缩进沿用 1 空格、末尾换行保留、未改动的 cell 逐字节不变
        assert!(after.contains("\n \"cells\": [\n"), "缩进应沿用原文件：{after}");
        assert!(after.ends_with("}\n"), "末尾换行应保留");
        assert!(
            after.contains("    \"print(1)\\n\"\n"),
            "未改动 cell 应逐字节不变：{after}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// `NotebookEdit` 的 insert / delete 两档：结构、id、其它 cell 同样保住。
    #[test]
    fn notebook_edit_inserts_and_deletes_cells() {
        let dir = std::env::temp_dir().join(format!("lunac-nbedit-id-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("nb.ipynb");
        let original = [
            "{",
            " \"cells\": [",
            "  {",
            "   \"cell_type\": \"code\",",
            "   \"execution_count\": null,",
            "   \"id\": \"c0\",",
            "   \"metadata\": {},",
            "   \"outputs\": [],",
            "   \"source\": [",
            "    \"a\"",
            "   ]",
            "  }",
            " ],",
            " \"metadata\": {},",
            " \"nbformat\": 4,",
            " \"nbformat_minor\": 5",
            "}",
            "",
        ]
        .join("\n");
        fs::write(&path, &original).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        // insert：在 index 0 插一个 markdown cell（用 id 的 notebook ⇒ 新 cell 也要带 id）
        notebook_edit(
            &ctx,
            &json!({
                "notebook_path": path.to_str().unwrap(),
                "cell_type": "markdown",
                "cell_number": 0,
                "new_source": "# Title",
                "edit_mode": "insert"
            }),
        )
        .expect("insert 应当成功");
        let doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            doc.pointer("/cells/0/cell_type").and_then(Value::as_str),
            Some("markdown")
        );
        assert_eq!(doc.pointer("/cells/0/source"), Some(&json!(["# Title"])));
        assert!(
            doc.pointer("/cells/0/id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
            "用 id 的 notebook，新 cell 必须带 id"
        );
        assert_eq!(
            doc.pointer("/cells/1/id").and_then(Value::as_str),
            Some("c0"),
            "原 cell 后移且不变"
        );

        // delete：按 id 删掉 c0
        notebook_edit(
            &ctx,
            &json!({ "notebook_path": path.to_str().unwrap(), "cell_id": "c0", "edit_mode": "delete" }),
        )
        .expect("delete 应当成功");
        let doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            doc.pointer("/cells").and_then(Value::as_array).map(|a| a.len()),
            Some(1)
        );
        assert_eq!(
            doc.pointer("/cells/0/cell_type").and_then(Value::as_str),
            Some("markdown")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// `NotebookEdit` 的错误必须清晰、不崩：缺文件 / 非 notebook / 找不到 cell / 参数非法。
    #[test]
    fn notebook_edit_reports_clear_errors() {
        let dir = std::env::temp_dir().join(format!("lunac-nbedit-err-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let missing = dir.join("nope.ipynb");
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": missing.to_str().unwrap(), "new_source": "" }),
        )
        .expect_err("缺文件要报错");
        assert!(why.contains("nope.ipynb"), "{why}");

        let bad = dir.join("bad.ipynb");
        fs::write(&bad, "not json").unwrap();
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": bad.to_str().unwrap(), "new_source": "" }),
        )
        .expect_err("非法 JSON 要报错");
        assert!(why.contains("not a valid notebook"), "{why}");

        let empty = dir.join("empty.json");
        fs::write(&empty, "{\"foo\": 1}").unwrap();
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": empty.to_str().unwrap(), "new_source": "x" }),
        )
        .expect_err("没有 cells 要报错");
        assert!(why.contains("cells"), "{why}");

        let nb = dir.join("ok.ipynb");
        fs::write(
            &nb,
            "{\n \"cells\": [],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}\n",
        )
        .unwrap();
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": nb.to_str().unwrap(), "cell_id": "ghost", "new_source": "x" }),
        )
        .expect_err("找不到 cell 要报错");
        assert!(why.contains("ghost"), "{why}");

        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": nb.to_str().unwrap(), "new_source": "x", "edit_mode": "rename" }),
        )
        .expect_err("非法 edit_mode 要报错");
        assert!(why.contains("edit_mode"), "{why}");

        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": nb.to_str().unwrap(), "new_source": "x", "edit_mode": "insert" }),
        )
        .expect_err("insert 缺 cell_type 要报错");
        assert!(why.contains("cell_type"), "{why}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// 多代理通信两件（A13，2026-10-05）的口径：
    ///   · 都在 `defs()` 里（无条件注册 —— 与 `Agent` 同族，模型要先看得到才可能在
    ///     子代理里用；子代理工具集由 `subagent_tool_defs()` 从主池推导 ⇒ 必须在主池里）；
    ///   · **都免审批**（只读写进程内的 peer 登记处，不碰本机、不发请求）；
    ///   · `ListPeers` 并行（纯读）、`SendMessage` 串行（改共享收件箱）；
    ///   · 都能被 `--disallowedTools` 裁掉；
    ///   · 都**不在** `gated_in_read_only` 里（只读档放行，与 `SessionSearch` 同级）。
    #[test]
    fn peer_tools_are_registered_and_ungated() {
        let all = defs(&[]);
        let ns = names(&all);
        for n in ["ListPeers", "SendMessage"] {
            assert!(ns.contains(&n.to_string()), "{n} 必须在内置工具表里");
            assert!(!needs_approval(n), "{n} 免审批（只读/纯内存，无本机副作用）");
            assert!(!gated_in_read_only(n), "{n} 只读档放行");
            assert!(!needs_bridge(n), "{n} 不走桥");
            let cut = defs(&[n.to_string()]);
            assert!(!names(&cut).contains(&n.to_string()), "disallowed 必须能裁掉 {n}");
        }
        assert!(parallel_safe("ListPeers"), "ListPeers 是纯读，进只读并行白名单");
        assert!(!parallel_safe("SendMessage"), "SendMessage 改共享收件箱，不并行");
    }

    /// 计划相位两件（A7）的口径：
    ///   · 都在 `defs()` 里（**无条件注册** —— 计划相位是运行期才翻转的，工具表却是
    ///     请求体里的固定前缀，事后没法增删，所以只能靠执行侧硬拒）；
    ///   · `EnterPlanMode` **免审批**（比 TodoWrite 还轻）、`ExitPlanMode` **要审批**
    ///     （那张卡就是它的产品）；
    ///   · 都不并行（前者改全局标志，后者等人回答）；
    ///   · 都能被 `--disallowedTools` 裁掉（不想让模型自作主张进计划模式的用户可以关）。
    #[test]
    fn plan_mode_tools_are_registered_and_gated() {
        let all = defs(&[]);
        for n in ["EnterPlanMode", "ExitPlanMode"] {
            assert!(
                names(&all).contains(&n.to_string()),
                "{n} 必须无条件注册：现在不放行只说明「此刻不在计划相位」，而不是这件工具不存在"
            );
            assert!(!parallel_safe(n), "{n} 必须串行");
            let cut = defs(&[n.to_string()]);
            assert_eq!(cut.len(), all.len() - 1, "disallowed 必须能裁掉 {n}");
        }
        assert!(
            !needs_approval("EnterPlanMode"),
            "进入计划模式只改一个进程内标志，不值得弹卡"
        );
        assert!(
            needs_approval("ExitPlanMode"),
            "批准计划必须过审批卡 —— 卡上那份计划是用户唯一的决策依据"
        );
        // 只读档不是「仍需审批」那一类：只读档下计划相位**退出也没意义**
        //（写类工具被用户档位永久拒绝），所以 `ExitPlanMode` 在只读档是被**拒**的，
        // 与这三件「照常放行、只补审批」的工具不同。
        assert!(!gated_in_read_only("ExitPlanMode"), "只读档不放行退出计划模式");
        assert!(!gated_in_read_only("EnterPlanMode"), "它本来就不问，不属这张表");
    }

    /// `write_blocked()` 是「写类能不能做」的唯一出口（2026-09-20 A7）：
    /// 两档的**拒因措辞必须分开**（用户该做的动作不同），放行时返回 `None`。
    #[test]
    fn write_blocked_names_the_action_the_user_must_take() {
        let mut ctx = test_ctx();
        assert_eq!(write_blocked(&ctx, "Write"), None, "默认档位下写类放行");

        ctx.plan_phase.store(true, Ordering::Relaxed);
        let why = write_blocked(&ctx, "Write").expect("计划相位必须拦住写类");
        assert!(
            why.contains("ExitPlanMode") && why.contains("approve"),
            "计划相位的拒因要指向「出计划、等批准」，实际是：{why}"
        );
        assert!(
            !why.contains("settings"),
            "别把计划相位说成「去改设置」——用户改设置也解不开它"
        );

        ctx.plan_phase.store(false, Ordering::Relaxed);
        ctx.read_only = true;
        let why = write_blocked(&ctx, "Cmd").expect("只读档必须拦住写类");
        assert!(
            why.contains("settings") && why.contains("project"),
            "只读档的拒因要指向「去设置里改档位」，实际是：{why}"
        );
        assert!(
            !why.contains("ExitPlanMode"),
            "只读档下批准计划也解不开写类的封锁，不能把模型引到那儿去"
        );

        // 两档同时成立时，报**用户档位**那条 —— 它是更硬的那道闸（计划相位解开了也没用）
        ctx.plan_phase.store(true, Ordering::Relaxed);
        let why = write_blocked(&ctx, "Edit").expect("两档叠加仍是拒");
        assert!(why.contains("settings"), "两档叠加时应报只读档，实际是：{why}");
    }

    /// 技能目录是工作区锁下**唯一**的放行例外（2026-10-06，q3 第 5 步）——
    /// 用户要「AI 运行时自建 skill，动手前提醒」，而锁下硬拒会让它连问都问不到。
    /// 四条判据：① 目录内放行；② **同前缀但不是子目录**（`skills-evil`）不放行；
    /// ③ `..` 绕过被 `normalize` 挡掉；④ 空 root 等于不开这道口子。
    #[test]
    fn skills_dir_is_the_only_workspace_lock_exception() {
        let root = Path::new(r"D:\lunac\skills");
        assert!(path_is_within(
            &normalize(Path::new(r"D:\lunac\skills\pomodoro\SKILL.md")),
            root
        ));
        assert!(path_is_within(&normalize(root), root), "目录本身也算在内");
        assert!(
            !path_is_within(
                &normalize(Path::new(r"D:\lunac\skills-evil\x.md")),
                root
            ),
            "同前缀但不是子目录 ⇒ 必须拒（按组件比，不是字符串前缀）"
        );
        assert!(
            !path_is_within(
                &normalize(Path::new(r"D:\lunac\skills\..\config\ai.json")),
                root
            ),
            "`..` 绕出 skills 之后不能还算是技能目录（resolve 已经 normalize 过）"
        );
        assert!(
            !path_is_within(&normalize(Path::new(r"D:\lunac\config\ai.json")), root),
            "完全不相干的路径不能过"
        );
        assert!(
            !path_is_within(Path::new(r"D:\lunac\skills\x.md"), Path::new("")),
            "没配技能目录 ⇒ 不开这道口子"
        );
    }

    /// 读禁目录（2026-10-13，桌宠模型目录保护）：**只拦读、独立于工作区锁**。
    /// ① 未配工作区（`locked=false`）+ deny 命中 ⇒ 读类被拒；
    /// ② deny 只影响读类（写类仍走 `guard`，放行）；
    /// ③ 不相干目录 / 同前缀非子目录（`petmodels-evil`）不误伤；空列表恒放行。
    #[test]
    fn guard_denies_read_in_deny_list_even_when_unlocked() {
        let mut ctx = test_ctx();
        ctx.deny_read_dirs = vec![PathBuf::from(r"D:\ws\petmodels")];
        assert!(!ctx.locked, "本用例刻意不配工作区锁");
        assert!(
            guard_read(&ctx, Path::new(r"D:\ws\petmodels\a\m.model3.json")).is_err(),
            "读禁目录内的文件必须拒读"
        );
        assert!(guard_read(&ctx, Path::new(r"D:\ws\petmodels")).is_err(), "目录本身也拒");
    }

    #[test]
    fn guard_does_not_deny_writes_for_read_only_deny() {
        let mut ctx = test_ctx();
        ctx.deny_read_dirs = vec![PathBuf::from(r"D:\ws\petmodels")];
        // 写类走 `guard`，不受读禁目录影响
        assert!(
            guard(&ctx, Path::new(r"D:\ws\petmodels\a.model3.json")).is_ok(),
            "读禁目录不该拦写类"
        );
    }

    #[test]
    fn guard_allow_when_dir_not_denied() {
        let mut ctx = test_ctx();
        ctx.deny_read_dirs = vec![PathBuf::from(r"D:\ws\petmodels")];
        assert!(guard_read(&ctx, Path::new(r"D:\ws\other\x.txt")).is_ok());
        assert!(
            guard_read(&ctx, Path::new(r"D:\ws\petmodels-evil\x.txt")).is_ok(),
            "同前缀但不是子目录 ⇒ 不误伤（按组件比）"
        );
        let empty = test_ctx();
        assert!(guard_read(&empty, Path::new(r"D:\ws\petmodels\x")).is_ok(), "空列表恒放行");
    }

    /// `LUNAC_DENY_READ_DIRS` 解析口径：`;` 分隔、忽略空白项、只收绝对路径。
    #[test]
    fn parse_deny_read_dirs_ignores_empty_and_relative() {
        assert!(parse_deny_read_dirs("").is_empty());
        assert!(parse_deny_read_dirs("   ").is_empty());
        assert!(parse_deny_read_dirs(" ; ; ").is_empty());
        assert_eq!(
            parse_deny_read_dirs(r"D:\a; D:\b ;; .\rel; rel\x"),
            vec![PathBuf::from(r"D:\a"), PathBuf::from(r"D:\b")],
            "相对路径（.\\rel / rel\\x）应被丢弃，绝对路径保留"
        );
    }

    /// `RepoMap`（2026-10-14）的注册 / 分档口径：在 `defs()` 里、**免审批**、只读档放行、
    /// 可被 `--disallowedTools` 裁掉；同时钉住「只读、不写盘」这一条 —— 不进写类。
    #[test]
    fn repo_map_tool_is_registered_and_ungated() {
        let all = defs(&[]);
        assert!(names(&all).contains(&"RepoMap".to_string()), "RepoMap 必须在内置工具表里");
        assert!(!needs_approval("RepoMap"), "只读本地文件，与 Read / Grep 同级 ⇒ 免审批");
        assert!(!gated_in_read_only("RepoMap"), "只读档放行");
        assert!(!needs_bridge("RepoMap"), "不走桥");
        let cut = defs(&["RepoMap".to_string()]);
        assert!(!names(&cut).contains(&"RepoMap".to_string()), "disallowed 必须能裁掉 RepoMap");
        assert_eq!(cut.len(), all.len() - 1);
    }

    /// `RepoMap` 的正则符号抽取：覆盖常见形态（Rust / TS / Python），且**行首注释与
    /// 行中字符串里的声明样式文本不被误捞**（精度边界的下限保证）。
    #[test]
    fn repo_map_extracts_common_symbols_and_suppresses_false_positives() {
        let rust = "pub fn alpha() {}\nstruct Beta;\nenum Gamma {}\ntrait Delta {}\nimpl Beta {}\nmod eps {}\n";
        let got = extract_symbols(rust, "rs");
        for n in ["alpha", "Beta", "Gamma", "Delta", "eps"] {
            assert!(got.contains(&n.to_string()), "Rust 应抽到 {n}：{got:?}");
        }

        let ts = "export function gamma() {}\nclass Delta {}\ninterface Epsilon {}\n\
                  const zeta = () => {};\nconst eta = (a) => a;\nconst theta = () => a;\n";
        let got = extract_symbols(ts, "ts");
        for n in ["gamma", "Delta", "Epsilon", "zeta", "eta", "theta"] {
            assert!(got.contains(&n.to_string()), "TS 应抽到 {n}：{got:?}");
        }

        let py = "def theta():\n    pass\nclass Iota:\n    pass\n";
        let got = extract_symbols(py, "py");
        assert!(got.contains(&"theta".to_string()) && got.contains(&"Iota".to_string()), "{got:?}");

        // 抑制误捞：注释行 / 字符串里的声明样式文本都不抽
        let noisy = "// fn commented_out\n/* fn also_commented\n * fn block_comment\n */\n\
                     let s = \"fn inside_string\";\nfn real_one() {}\n";
        let got = extract_symbols(noisy, "rs");
        assert!(got.contains(&"real_one".to_string()), "真实声明必须抽到：{got:?}");
        for bad in ["commented_out", "also_commented", "block_comment", "inside_string"] {
            assert!(!got.contains(&bad.to_string()), "{bad} 是误捞，不该出现：{got:?}");
        }
    }

    /// `RepoMap` 的**预算裁剪**：超预算必须截断，且输出绝不超预算；预算充足时全量输出。
    #[test]
    fn repo_map_render_trims_to_budget() {
        let entries: Vec<RepoEntry> = (0..50)
            .map(|i| RepoEntry {
                rel: format!("dir{}/file_{i}.rs", i),
                symbols: vec![format!("sym_{i}")],
            })
            .collect();
        let (text, shown) = render_repo_map(&entries, "[repo-map] header", 200);
        assert!(shown < entries.len(), "超预算必须截断：shown={shown}");
        assert!(
            text.chars().count() <= 200,
            "输出不得超预算：{}",
            text.chars().count()
        );

        let (full, all) = render_repo_map(&entries, "h", 100_000);
        assert_eq!(all, entries.len(), "预算充足时应全量输出");
        assert!(full.contains("dir0/file_0.rs"));
    }

    /// S2-P2：微型 RepoMap 严格封顶在 `max_tokens × 3` 字符以内（默认 800 token ≈ 2,400 字符），
    /// 只扫顶层源码目录（`target` / 隐藏目录跳过），空目录返回 `None`。
    #[test]
    fn micro_repo_map_respects_token_budget_and_empty_dir_is_none() {
        let root = std::env::temp_dir().join(format!("lunac-micro-map-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        for i in 0..80 {
            fs::write(
                root.join("src").join(format!("module_{i}.rs")),
                format!(
                    "pub fn exported_symbol_{i}() {{}}\npub struct Struct{i} {{ pub field: u32 }}\n"
                ),
            )
            .unwrap();
        }
        fs::write(
            root.join("target").join("generated.rs"),
            "pub fn build_product_symbol() {}\n",
        )
        .unwrap();

        let map = build_micro_repo_map(&root, MICRO_REPO_MAP_MAX_TOKENS)
            .expect("非空工作区应产出微型 RepoMap");
        assert!(
            map.chars().count() <= MICRO_REPO_MAP_MAX_TOKENS * MICRO_REPO_MAP_CHARS_PER_TOKEN,
            "微型 RepoMap 超预算：{} 字符",
            map.chars().count()
        );
        assert!(map.contains("src/module_0.rs: exported_symbol_0"), "{map}");
        assert!(
            !map.contains("target/generated.rs"),
            "构建产物目录必须跳过：{map}"
        );
        // 更小的预算同样严格封顶；空目录 / 零预算优雅返回 None。
        let tiny = build_micro_repo_map(&root, 32).expect("小预算也应产出");
        assert!(tiny.chars().count() <= 32 * MICRO_REPO_MAP_CHARS_PER_TOKEN);
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(build_micro_repo_map(&empty, MICRO_REPO_MAP_MAX_TOKENS).is_none());
        assert!(build_micro_repo_map(&root, 0).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// **安全项：deny 不被绕过** —— 在 `deny_read_dirs` 内造一个目录 + 源文件，
    /// 断言骨架里**不出现**该目录的文件 / 符号，而正常目录的照常出现。
    /// 这是「RepoMap 不得成为读禁目录后门」的验收点（策略级过滤，见 forbidden.md §禁用 1.1）。
    #[test]
    fn repo_map_skips_deny_read_dirs() {
        let root = std::env::temp_dir().join(format!("lunac-repomap-deny-{}", std::process::id()));
        let ok_dir = root.join("src");
        let deny_dir = root.join("secret");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&ok_dir).unwrap();
        fs::create_dir_all(&deny_dir).unwrap();
        fs::write(ok_dir.join("good.rs"), "pub fn visible_symbol() {}\n").unwrap();
        fs::write(deny_dir.join("hidden.rs"), "pub fn hidden_symbol() {}\n").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = root.clone();
        ctx.deny_read_dirs = vec![deny_dir.clone()];
        let out = repo_map(&ctx, &json!({})).expect("扫描应成功");

        assert!(out.contains("visible_symbol"), "正常目录的符号应在骨架里：{out}");
        assert!(out.contains("good.rs"), "正常文件应出现：{out}");
        assert!(!out.contains("hidden_symbol"), "deny 目录里的符号绝不能出现：{out}");
        assert!(!out.contains("hidden.rs"), "deny 目录里的文件绝不能出现：{out}");

        let _ = fs::remove_dir_all(&root);
    }

    /// `Agent` 的审批 / 并行 / 只读三条口径（A1 约束③；**A14 起「并行」一条已改**）：
    /// 要问（派生的是能写文件的代理）、**不进只读并行白名单**、只读档不放行。
    ///
    /// 关于第二条：A14 让「同一轮里的多个子代理」并发跑（上限 `SUBAGENT_PARALLELISM = 3`），
    /// 但那条路走的是 main.rs 的 `BatchKind::Subagent`（每线程一份 `detached` 的 `Cfg`），
    /// **刻意不并入 `parallel_safe` 这张只读白名单** —— 白名单里全是「不写盘、不发请求」的
    /// 纯读工具，而子代理两样都干。合进去会让「只读批」这个前提失效。
    #[test]
    fn agent_is_gated_and_serial() {
        assert!(needs_approval("Agent"), "派子代理这个决定要用户确认");
        assert!(!parallel_safe("Agent"), "子代理不走只读并行白名单（并发另有 BatchKind::Subagent）");
        assert!(!gated_in_read_only("Agent"), "只读档不放行 Agent");
    }

    /// 走桥的只读两族（A3 resources / A13 prompts）口径：**不在 `defs()` 里**（条件注册）、
    /// **必须走桥**、免审批、必须串行。
    #[test]
    fn mcp_read_side_tools_are_bridge_only_and_conditional() {
        let all = defs(&[]);
        for n in [
            "ListMcpResources",
            "ReadMcpResource",
            "ListMcpPrompts",
            "GetMcpPrompt",
        ] {
            assert!(
                !names(&all).contains(&n.to_string()),
                "{n} 不该出现在 defs() 里：它是条件注册的（用户没有工具文件时，它在固定前缀里纯占位）"
            );
            assert!(needs_bridge(n), "{n} 必须走 MCP 桥");
            assert!(!needs_approval(n), "{n} 只读本机自己的文件，与 Read 同级");
            assert!(!parallel_safe(n), "{n} 走单线程 stdio 桥，必须串行");
        }
        // CMD-071：旧名（带 `Tool` 后缀）仍被识别并归一化到规范名 —— 老会话 / 老提示词
        // 调 `*Tool` 时既不会被当成「未知工具」，也不会把别名重新塞回工具表。
        for (old, new) in [
            ("ListMcpResourcesTool", "ListMcpResources"),
            ("ReadMcpResourceTool", "ReadMcpResource"),
            ("ListMcpPromptsTool", "ListMcpPrompts"),
            ("GetMcpPromptTool", "GetMcpPrompt"),
        ] {
            assert_eq!(canonical_bridge_tool(old), new);
            assert!(needs_bridge(old), "旧名 {old} 必须继续命中桥");
        }
        assert_eq!(canonical_bridge_tool("Read"), "Read", "非桥工具原样返回");
        // 条件注册用的 schema 必须是一等公民形状
        for t in [
            list_resources_tool(),
            read_resource_tool(),
            list_prompts_tool(),
            get_prompt_tool(),
        ] {
            assert!(t.get("name").and_then(Value::as_str).is_some(), "缺 name");
            assert!(t.get("description").and_then(Value::as_str).is_some(), "缺 description");
            assert!(t.get("input_schema").is_some_and(Value::is_object), "缺 input_schema");
        }
        // `SessionSearch` / `MemorySearch` 是「走桥但在 defs() 里」的两个 —— 两边都要成立
        assert!(names(&all).contains(&"SessionSearch".to_string()));
        assert!(needs_bridge("SessionSearch"));
        assert!(names(&all).contains(&"MemorySearch".to_string()));
        assert!(needs_bridge("MemorySearch"));
        assert!(!needs_approval("MemorySearch"), "MemorySearch 只读长期记忆，与 Read 同级");
        assert!(!gated_in_read_only("MemorySearch"), "只读档放行（同 SessionSearch）");
        assert!(!parallel_safe("MemorySearch"), "走单线程 stdio 桥，必须串行");
        // 反向：普通内置工具不得被误判成走桥
        assert!(!needs_bridge("Read") && !needs_bridge("Agent"));
    }

    /// CMD-071：MCP 读侧工具改名后，**别名分发**必须继续工作。
    ///
    /// 四个规范名是工具表 / `system/init` 里唯一出现的名字；旧的 `*Tool` 只在分发层
    /// 归一化（`canonical_bridge_tool`），因此老会话、老提示词和用户脚本无需改写。
    #[test]
    fn legacy_mcp_tool_names_dispatch_to_canonical_names() {
        for (old, new) in [
            ("ListMcpResourcesTool", "ListMcpResources"),
            ("ReadMcpResourceTool", "ReadMcpResource"),
            ("ListMcpPromptsTool", "ListMcpPrompts"),
            ("GetMcpPromptTool", "GetMcpPrompt"),
        ] {
            assert_eq!(canonical_bridge_tool(old), new, "旧名必须归一化: {old}");
            assert!(needs_bridge(old), "旧名必须仍能进入桥分发: {old}");
            // 规范名本身保持在桥清单 / 工具 schema 里，别名不会反向污染。
            assert!(BRIDGE_TOOLS.contains(&new));
        }
        let schema_names: Vec<String> = [
            list_resources_tool(),
            read_resource_tool(),
            list_prompts_tool(),
            get_prompt_tool(),
        ]
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
        assert_eq!(
            schema_names,
            vec![
                "ListMcpResources",
                "ReadMcpResource",
                "ListMcpPrompts",
                "GetMcpPrompt",
            ],
            "schema 只暴露去掉 Tool 后缀的规范名"
        );
    }
