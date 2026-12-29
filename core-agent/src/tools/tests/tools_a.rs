// core-agent/src/tools/tests/tools_a.rs
//
// 单测：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 用例体与断言一字未改；缩进保持原样以避免触碰多行字符串字面量内容。

use super::*;

    /// CMD-051：`Agent` 暴露三个可选的「专职子代理」字段，且都不在原 required 里
    /// （老调用方只给 `description` + `prompt`，行为不变）。
    #[test]
    fn agent_schema_exposes_specialist_fields_as_optional() {
        let all = defs(&[]);
        let agent = all
            .iter()
            .find(|d| d["name"] == "Agent")
            .expect("Agent 必须在内置工具表里");
        assert_eq!(
            agent.pointer("/input_schema/required"),
            Some(&json!(["description", "prompt"])),
            "三个新字段都不能进 required（向后兼容）"
        );
        let props = agent
            .pointer("/input_schema/properties")
            .and_then(Value::as_object)
            .expect("Agent 必须有 properties");
        for field in ["name", "system_prompt", "allowed_tools"] {
            assert!(props.contains_key(field), "缺字段 {field}");
        }
        assert_eq!(props["name"]["type"], "string");
        assert_eq!(props["system_prompt"]["type"], "string");
        assert_eq!(props["allowed_tools"]["type"], "array");
        assert_eq!(props["allowed_tools"]["items"]["type"], "string");
        let name_doc = props["name"]["description"].as_str().unwrap_or("");
        assert!(
            name_doc.contains("reuse") && name_doc.contains("session"),
            "模型得知道同名可以自动复用：{name_doc}"
        );
        let prompt_doc = props["system_prompt"]["description"].as_str().unwrap_or("");
        assert!(
            prompt_doc.contains("AFTER") && prompt_doc.contains("4000"),
            "专属提示词必须写清「拼在基础规则之后」与上限：{prompt_doc}"
        );
        let tools_doc = props["allowed_tools"]["description"].as_str().unwrap_or("");
        assert!(
            tools_doc.contains("intersected") && tools_doc.contains("never add"),
            "工具白名单必须写清「只能收窄」：{tools_doc}"
        );
    }

    /// `Agent`（A1 子代理）必须注册进内置工具表，且能被 `--disallowedTools` 正常裁掉。
    /// 这条顺带钉住「内置工具总数」—— 数量真的变了就该有人来这里改数字，而不是悄悄漂移。
    #[test]
    fn agent_tool_is_registered_and_filterable() {
        let all = defs(&[]);
        let total = all.len();
        assert!(
            names(&all).contains(&"Agent".to_string()),
            "Agent 必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"PetControl".to_string()),
            "PetControl（桌宠动作）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"NotebookEdit".to_string()),
            "NotebookEdit（notebook 编辑）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"EnterWorktree".to_string())
                && names(&all).contains(&"ExitWorktree".to_string()),
            "EnterWorktree / ExitWorktree（worktree，2026-10-11）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"SendUserFile".to_string())
                && names(&all).contains(&"PushNotification".to_string()),
            "SendUserFile / PushNotification（agent→用户呈递，2026-10-11）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"MemorySearch".to_string()),
            "MemorySearch（长期记忆只读检索，2026-10-17）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"CronCreate".to_string())
                && names(&all).contains(&"CronDelete".to_string())
                && names(&all).contains(&"CronList".to_string()),
            "CronCreate / CronDelete / CronList（定时任务，2026-10-17 阶段 1）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"TaskEnqueue".to_string())
                && names(&all).contains(&"TaskList".to_string())
                && names(&all).contains(&"TaskCancel".to_string()),
            "TaskEnqueue / TaskList / TaskCancel（通用任务队列，2026-10-22）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"LSP".to_string()),
            "LSP（语言服务器诊断，2026-10-23）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"WebBrowser".to_string()),
            "WebBrowser（无头浏览器渲染，2026-10-23）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ImageMeasure".to_string()),
            "ImageMeasure（确定性像素测量，2026-10-30）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"OcrImage".to_string()),
            "OcrImage（系统自带 WinRT OCR，CMD-113）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ImageAnnotate".to_string()),
            "ImageAnnotate（按规格 JSON 绘图，2026-10-30）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"Preview".to_string()),
            "Preview（预览窗标签，2026-11-14）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"Screenshot".to_string()),
            "Screenshot（抓屏到临时 PNG，§待办 3-28.5）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ImageDiff".to_string()),
            "ImageDiff（golden 图逐像素比对，§待办 3-28.5）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"TaskPhase".to_string()),
            "TaskPhase（任务分节锚点，2026-11-21）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ApplyPatch".to_string()),
            "ApplyPatch（多文件原子补丁，CMD-040）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"SandboxExec".to_string()),
            "SandboxExec（内核沙箱命令执行，CMD-040）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ComputerUse".to_string()),
            "ComputerUse（后台浏览器操作，CMD-041）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"SetWorkspace".to_string()),
            "SetWorkspace（审批后切换工作区，2026-12-01）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"DesktopUi".to_string()),
            "DesktopUi（UIA 语义手，CMD-093）必须在内置工具表里"
        );
        // M2：默认再 +3 件代码符号工具（CodeOutline / FindSymbol / ReadSymbol）。
        // Wave 3 P-TERM-1：再 +5 件持久会话工具（TerminalStart/Write/Read/Resize/Stop）——
        // 它们只进注册表供 ToolGateway 查找，不改变 CleanCore 顶层冻结数组。
        // Wave 4 P-M4-DIFFUSE-1：再 +1 件 `SemanticSearch`（同样只进注册表 / ToolGateway）。
        let expected_total = if code_symbols_on() { 54 } else { 51 };
        assert_eq!(
            total, expected_total,
            "内置工具应为 {expected_total} 件（M1 基线 45 + 3 件代码符号 + 5 件 PTY 会话工具 + 1 件 SemanticSearch）"
        );
        if code_symbols_on() {
            for name in ["CodeOutline", "FindSymbol", "ReadSymbol"] {
                assert!(
                    names(&all).contains(&name.to_string()),
                    "{name} 必须在默认工具表里"
                );
            }
        }

        let cut = defs(&["Agent".to_string()]);
        assert!(
            !names(&cut).contains(&"Agent".to_string()),
            "disallowed 必须能裁掉 Agent"
        );
        assert_eq!(cut.len(), total - 1);
        // MemorySearch 也走同一条过滤（§待办 3-9 B 项：必须可被 --disallowedTools 裁掉）。
        let cut = defs(&["MemorySearch".to_string()]);
        assert!(
            !names(&cut).contains(&"MemorySearch".to_string()),
            "disallowed 必须能裁掉 MemorySearch"
        );
        assert_eq!(cut.len(), total - 1);
        // CronList 走同一条过滤（阶段 0：必须能被 `--disallowedTools` 裁掉）。
        let cut = defs(&["CronList".to_string()]);
        assert!(
            !names(&cut).contains(&"CronList".to_string()),
            "disallowed 必须能裁掉 CronList"
        );
        assert_eq!(cut.len(), total - 1);
        // CronCreate / CronDelete（阶段 1）：同样必须可被 `--disallowedTools` 裁掉
        // （cron 单发进程就靠它防「cron 再建 cron」）。
        for tool in ["CronCreate", "CronDelete"] {
            let cut = defs(&[tool.to_string()]);
            assert!(
                !names(&cut).contains(&tool.to_string()),
                "disallowed 必须能裁掉 {tool}"
            );
            assert_eq!(cut.len(), total - 1);
        }
    }

    /// `CronList`（2026-10-17 阶段 0）的口径：
    ///   · 只读、免审批、只读档放行（不是「问了再做」）；
    ///   · `prompt` 只回前 200 字符 + `promptChars` 原长度；
    ///   · 定义 / 运行态合并；`includeDisabled` 默认 false；
    ///   · 文件缺失 / 损坏给 `reason`，绝不在解析里 panic。
    #[test]
    fn cron_list_is_read_only_and_merges_state() {
        assert!(!needs_approval("CronList"), "CronList 只读，免审批");
        assert!(!gated_in_read_only("CronList"), "只读档放行");
        assert!(!needs_bridge("CronList"), "CronList 不走 MCP 桥");

        let prompt = "x".repeat(CRON_PROMPT_PREVIEW_CHARS + 37);
        let jobs = vec![
            json!({
                "id": "cron_1", "schedule": { "kind": "every", "everyMinutes": 30 },
                "prompt": prompt, "enabled": true,
            }),
            json!({
                "id": "cron_2", "schedule": { "kind": "daily", "at": "09:05" },
                "prompt": "off", "enabled": false,
            }),
        ];
        let state = json!({
            "jobs": {
                "cron_1": {
                    "lastRunAt": 1234, "lastStatus": "ok",
                    "nextRunAt": 9999, "nextRunAtLocal": "2026-10-18 09:00",
                    "runCount": 3, "failureCount": 1,
                    "consecutiveFailures": 0, "autoDisabled": false,
                    "lastSummary": "done", "lastError": "",
                }
            }
        });

        let only_enabled = cron_merge_jobs(jobs.clone(), &state, false);
        assert_eq!(only_enabled.len(), 1, "默认不返回 disabled job");
        let first = &only_enabled[0];
        assert_eq!(first["prompt"].as_str().unwrap().chars().count(), 200);
        assert_eq!(
            first["promptChars"].as_u64().unwrap(),
            (CRON_PROMPT_PREVIEW_CHARS + 37) as u64
        );
        assert_eq!(first["promptTruncated"], json!(true));
        assert_eq!(first["runCount"], json!(3));
        assert_eq!(first["failureCount"], json!(1));
        assert_eq!(first["lastStatus"], json!("ok"));
        assert_eq!(first["nextRunAt"], json!(9999), "必须带宿主的 nextRunAt");
        assert_eq!(first["nextRunAtLocal"], json!("2026-10-18 09:00"));

        let all = cron_merge_jobs(jobs, &state, true);
        assert_eq!(all.len(), 2, "includeDisabled=true 返回全部");
        assert_eq!(all[1]["lastStatus"], json!("never"));
        assert_eq!(all[1]["runCount"], json!(0));

        // 定义文件缺失 / 损坏 ⇒ 明确 reason，不 panic。
        let dir = std::env::temp_dir().join(format!("lunac-cron-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(fs::read_to_string(dir.join("cron.json")).is_err());
        let _ = fs::write(dir.join("cron.json"), "{not json");
        match read_cron_file(&dir.join("cron.json")) {
            CronFile::Invalid(_) => {}
            _ => panic!("损坏的 cron.json 必须归类为 invalid"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 阶段 1 的审批 / 档位契约：
    ///   · `CronCreate` 必须在审批集合里（持续成本 + 写盘）；
    ///   · `CronDelete` 免审批（幂等删本地定义）；
    ///   · 两件在只读档都**不放行**（由 `write_blocked` 直接拒）；
    ///   · 都不进只读并行白名单；schema 钉住必填 `schedule` / `prompt`。
    #[test]
    fn cron_create_and_delete_match_the_approval_contract() {
        assert!(needs_approval("CronCreate"), "CronCreate 必须审批");
        assert!(!needs_approval("CronDelete"), "CronDelete 免审批（幂等）");
        assert!(!gated_in_read_only("CronCreate"));
        assert!(!gated_in_read_only("CronDelete"));
        assert!(!parallel_safe("CronCreate") && !parallel_safe("CronDelete"));

        let all = defs(&[]);
        let create = all
            .iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("CronCreate"))
            .expect("CronCreate 必须在 defs() 里");
        let req = create
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(req.contains(&json!("schedule")) && req.contains(&json!("prompt")));

        let del = all
            .iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("CronDelete"))
            .expect("CronDelete 必须在 defs() 里");
        assert!(del
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .map(|r| r.contains(&json!("id")))
            .unwrap_or(false));
    }

    /// 阶段 1 的阈值（用户已裁定）：最小间隔 15 分钟、最大 1440；daily 只认严格 `HH:MM`。
    #[test]
    fn cron_schedule_validation_enforces_phase_one_limits() {
        assert!(cron_validate_schedule(&json!({"kind":"every","everyMinutes":14})).is_err());
        assert!(cron_validate_schedule(&json!({"kind":"every","everyMinutes":1441})).is_err());
        assert_eq!(
            cron_validate_schedule(&json!({"kind":"every","everyMinutes":15})).unwrap(),
            json!({"kind":"every","everyMinutes":15})
        );

        for bad in ["9:05", "09:5", "24:00", "09:60", "0905", ""] {
            assert!(
                cron_validate_schedule(&json!({"kind":"daily","at":bad})).is_err(),
                "非法 HH:MM 必须被拒: {bad:?}"
            );
        }
        assert_eq!(
            cron_validate_schedule(&json!({"kind":"daily","at":"09:05"})).unwrap(),
            json!({"kind":"daily","at":"09:05"})
        );
        assert!(cron_validate_schedule(&json!({"kind":"cron","expr":"* * * * *"})).is_err());
    }

    /// id 规则与宿主同款：`cron_` + 8 位小写十六进制。
    #[test]
    fn cron_ids_use_the_shared_shape() {
        let id = cron_new_id();
        assert!(id.starts_with("cron_"), "id={id}");
        let hex = id.strip_prefix("cron_").unwrap();
        assert_eq!(hex.len(), 8, "id={id}");
        assert!(
            hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "id={id}"
        );
        assert_ne!(cron_new_id(), id, "同一进程内连续生成不得重复");
    }

    /// 定义文件损坏时 `CronCreate` / `CronDelete` 的底层读取必须报错（拒绝静默覆盖）。
    #[test]
    fn cron_read_defs_refuses_to_overwrite_corrupt_files() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-cron-corrupt-{}-{}",
            std::process::id(),
            cron_now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cron.json"), "{not json").unwrap();
        assert!(cron_read_defs(&dir, true).is_err(), "损坏文件必须拒绝改写");
        // 裸数组按正式形态归一，内容不丢。
        fs::write(dir.join("cron.json"), r#"[{"id":"cron_1"}]"#).unwrap();
        let root = cron_read_defs(&dir, true).unwrap().unwrap();
        assert_eq!(root["jobs"][0]["id"], json!("cron_1"));
        assert_eq!(root["version"], json!(1));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `TaskEnqueue` / `TaskList` 的口径：id 前缀、预览截断、完成态过滤、审批档位。
    #[test]
    fn task_ids_and_list_view_keep_the_queue_contract() {
        let id = task_new_id();
        assert!(id.starts_with("task_"), "id={id}");
        assert_eq!(id.len(), "task_".len() + 8, "id={id}");
        assert_ne!(task_new_id(), id, "同一进程内连续生成不得重复");

        let long = "x".repeat(TASK_PREVIEW_CHARS + 5);
        let items = vec![
            json!({"id":"task_1","status":"pending","prompt":long}),
            json!({"id":"task_2","status":"done","prompt":"short"}),
        ];
        let all = task_list_view(items.clone(), true);
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0]["prompt"].as_str().unwrap().chars().count(),
            TASK_PREVIEW_CHARS
        );
        assert_eq!(all[0]["promptChars"], json!(TASK_PREVIEW_CHARS + 5));
        assert_eq!(all[0]["promptTruncated"], json!(true));

        let active = task_list_view(items, false);
        assert_eq!(active.len(), 1, "完成态默认被过滤");
        assert_eq!(active[0]["id"], json!("task_1"));

        assert!(needs_approval("TaskEnqueue"), "入队会产生后台 API 成本");
        assert!(!needs_approval("TaskList"));
        assert!(!needs_approval("TaskCancel"));
    }

    /// 队列文件：缺失按空队列、损坏拒绝覆盖、裸数组按正式形态归一。
    #[test]
    fn task_queue_read_normalizes_and_refuses_corruption() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-task-queue-{}-{}",
            std::process::id(),
            cron_now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let empty = task_read_queue(&dir, true).unwrap().expect("缺失按空队列");
        assert_eq!(empty["items"], json!([]));

        fs::write(dir.join("queue.json"), "{not json").unwrap();
        assert!(task_read_queue(&dir, true).is_err(), "损坏文件必须拒绝改写");

        fs::write(dir.join("queue.json"), r#"[{"id":"task_1"}]"#).unwrap();
        let root = task_read_queue(&dir, true).unwrap().unwrap();
        assert_eq!(root["items"][0]["id"], json!("task_1"));
        assert_eq!(root["version"], json!(1));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `normalize_url`（2026-11-21 长跑修正）：公网 http→https；本机 / 私网保持 http。
    #[test]
    fn normalize_url_keeps_local_http_and_upgrades_public_hosts() {
        assert_eq!(
            normalize_url("http://127.0.0.1:18080/x").unwrap(),
            "http://127.0.0.1:18080/x"
        );
        assert_eq!(
            normalize_url("http://localhost:3000/").unwrap(),
            "http://localhost:3000/"
        );
        assert_eq!(
            normalize_url("http://192.168.1.5/a").unwrap(),
            "http://192.168.1.5/a"
        );
        assert_eq!(
            normalize_url("http://10.0.0.2").unwrap(),
            "http://10.0.0.2"
        );
        assert_eq!(
            normalize_url("http://example.com/a").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            normalize_url("https://127.0.0.1").unwrap(),
            "https://127.0.0.1"
        );
    }

    /// `Edit` 失败时给的最近似行提示（减少整文件重读）。
    #[test]
    fn edit_hint_points_at_the_closest_line() {
        let text = "alpha\n  let value = compute();\nomega\n";
        let (line, snippet) =
            nearest_line_hint(text, "nope\nlet  value = compute();\nmore").unwrap();
        assert_eq!(line, 2);
        assert!(snippet.contains("let value = compute();"), "{snippet}");
        assert!(nearest_line_hint(text, "nothing like this at all").is_none());
    }

    /// 提示的退档：`old` 里一行 >= 8 字都没有时（`fn f() {` 这种短签名），
    /// 以前直接 `None`，模型拿不到任何线索；现在退到「最长且 >= 3 字」的行。
    #[test]
    fn edit_hint_falls_back_to_short_lines() {
        let text = "fn f() {\n    body();\n}\n";
        let (line, snippet) = nearest_line_hint(text, "fn f()\nx = 1")
            .expect("所有行都短于 8 字时也必须给出提示");
        assert_eq!(line, 1);
        assert!(snippet.contains("fn f()"), "{snippet}");

        // 只有纯符号行（`}` / `);`）时仍返回 None —— 它们几乎命中任意一行，等于误导
        assert!(nearest_line_hint(text, "}\n)").is_none());
    }

    /// `Glob` 的目录模式（2026-11-21）：模式以 `/`（或 `\`）结尾 ⇒ 调用方要的是目录。
    /// 以前 `p.is_file()` 无条件成立，`*/` 一律回 `No files matched`。
    #[test]
    fn glob_matches_directories_when_pattern_ends_with_slash() {
        let dir = std::env::temp_dir().join(format!("lunac-glob-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("README.md"), "x").unwrap();
        let ctx = test_ctx();
        let base = dir.to_str().unwrap();

        let out = glob(&ctx, &json!({ "pattern": "*/", "path": base })).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "只该命中两个目录：{out}");
        assert!(lines.iter().any(|l| l.ends_with("src")), "{out}");
        assert!(lines.iter().any(|l| l.ends_with("tests")), "{out}");
        assert!(!out.contains("README.md"), "目录模式不该列文件：{out}");

        // 反斜杠形态同样被当成目录模式
        let out = glob(&ctx, &json!({ "pattern": "*\\", "path": base })).unwrap();
        assert_eq!(out.lines().count(), 2, "{out}");

        // 不带结尾分隔符 ⇒ 仍是原来的「只列文件」口径（调用方 100% 兼容）
        let files = glob(&ctx, &json!({ "pattern": "*", "path": base })).unwrap();
        let names: Vec<&str> = files.lines().collect();
        assert_eq!(names.len(), 1, "非目录模式只列文件：{files}");
        assert!(names[0].ends_with("README.md"), "{files}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// `Glob` 的两件输出纪律（2026-11-21）：① 分隔符统一成原生形态（Windows 上以前会
    /// 吐出 `D:/cc\lunac-master\LICENSE` 这种混合路径）；② 到 `MAX_ENTRIES` 后**说出来**
    /// 被截断了，而不是静默 `break`。
    #[test]
    fn glob_normalizes_separators_and_reports_truncation() {
        let dir = std::env::temp_dir().join(format!("lunac-glob-trunc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let total = MAX_ENTRIES + 5;
        for i in 0..total {
            fs::write(dir.join(format!("f{i:03}.txt")), "x").unwrap();
        }
        let ctx = test_ctx();
        let out = glob(&ctx, &json!({ "pattern": "*.txt", "path": dir.to_str().unwrap() })).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), MAX_ENTRIES + 1, "200 条 + 一行截断提示");
        assert!(
            lines[MAX_ENTRIES].contains(&format!("truncated at {MAX_ENTRIES}")),
            "末行必须是截断提示：{out}"
        );

        let native_root = dir.display().to_string();
        for line in &lines[..MAX_ENTRIES] {
            assert!(
                line.starts_with(&native_root),
                "命中路径应当是 `<base><原生分隔符><文件名>`：{line} vs {native_root}"
            );
            if std::path::MAIN_SEPARATOR == '/' {
                assert!(!line.contains('\\'), "不该混入反斜杠：{line}");
            } else {
                assert!(!line.contains('/'), "不该混入正斜杠：{line}");
            }
        }

        // 未截断的正常匹配：一条一行，且照样是原生分隔符
        let one = glob(&ctx, &json!({ "pattern": "f001.txt", "path": dir.to_str().unwrap() }))
            .unwrap();
        assert_eq!(one.lines().count(), 1, "{one}");
        assert_eq!(one, dir.join("f001.txt").display().to_string());

        let _ = fs::remove_dir_all(&dir);
    }

    /// `Edit` 的 CRLF 兼容（2026-11-21）：`Read` 用 `str::lines()` 渲染（`\r` 被吃掉），
    /// 调用方给的多行 `old_string` 必然是 LF；目标是 CRLF 文件时以前恒回
    /// `old_string not found`。修好后既命中，**也保留文件原有行尾**。
    #[test]
    fn edit_matches_lf_old_string_against_crlf_file_and_preserves_crlf() {
        let dir = std::env::temp_dir().join(format!("lunac-edit-crlf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.rs");
        fs::write(&file, "fn a() {\r\n    one();\r\n}\r\n").unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let receipt = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "fn a() {\n    one();\n}",
                "new_string": "fn a() {\n    one();\n    extra();\n}",
            }),
        )
        .expect("LF 形态的 old_string 应当能命中 CRLF 文件");
        assert!(receipt.contains("replaced 1 occurrence"), "{receipt}");

        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("    extra();\r\n"), "新内容要落盘：{after:?}");
        let bare_lf = after
            .match_indices('\n')
            .filter(|(i, _)| *i == 0 || after.as_bytes()[i - 1] != b'\r')
            .count();
        assert_eq!(bare_lf, 0, "编辑后不该出现裸 LF（行尾必须保持 CRLF）：{after:?}");

        // 同样的 CRLF 重试也要守住「多处命中先报歧义」的旧口径
        fs::write(&file, "fn a() {\r\n}\r\nfn a() {\r\n}\r\n").unwrap();
        let why = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "fn a() {\n}",
                "new_string": "fn a() {\n    body();\n}",
            }),
        )
        .expect_err("两处命中且没开 replace_all 必须报歧义");
        assert!(why.contains("2 times"), "错误要说清命中次数：{why}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 2：`Edit` 批量 `edits[]` —— 全部预检通过后一次落盘；任一项未命中整批失败且
    /// **零落盘**（文件字节与 mtime 都不变）。
    #[test]
    fn edit_batch_array_applies_atomically_and_rolls_back_on_miss() {
        let dir = std::env::temp_dir().join(format!("lunac-edit-batch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lib.rs");
        let original = "fn a() { one(); }\nfn b() { two(); }\nfn c() { three(); }\n";
        fs::write(&file, original).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        // ① 三项都命中 ⇒ 一次写盘，三处全改。
        let receipt = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "edits": [
                    { "old_string": "one();", "new_string": "one_v2();" },
                    { "old_string": "two();", "new_string": "two_v2();" },
                    { "old_string": "three();", "new_string": "three_v2();" }
                ],
            }),
        )
        .expect("三项都命中应批量成功");
        assert!(receipt.contains("3 occurrence(s) across 3 edit(s)"), "{receipt}");
        let after_ok = fs::read_to_string(&file).unwrap();
        assert_eq!(
            after_ok,
            "fn a() { one_v2(); }\nfn b() { two_v2(); }\nfn c() { three_v2(); }\n"
        );

        // ② 第 2 项未命中 ⇒ 整批失败，第 1 项的修改也不得落盘。
        let why = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "edits": [
                    { "old_string": "one_v2();", "new_string": "one_v3();" },
                    { "old_string": "MISSING_HERE();", "new_string": "x();" }
                ],
            }),
        )
        .expect_err("有一项未命中整批必须失败");
        assert!(why.contains("edits[1]"), "错误要指到具体下标：{why}");
        assert!(why.contains("no file was written"), "要说明零落盘：{why}");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            after_ok,
            "批量失败后文件必须保持原样（零落盘）"
        );

        // ③ 歧义项（命中 2 次且没开 replace_all）同样整批失败。
        fs::write(&file, "dup();\ndup();\n").unwrap();
        let why = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "edits": [
                    { "old_string": "dup();", "new_string": "one();" }
                ],
            }),
        )
        .expect_err("多处命中且未开 replace_all 必须报歧义");
        assert!(why.contains("2 times"), "{why}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "dup();\ndup();\n");

        // ④ `replace_all` 在批量项里照常生效。
        let receipt = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "edits": [
                    { "old_string": "dup();", "new_string": "one();", "replace_all": true }
                ],
            }),
        )
        .expect("replace_all=true 应替换每一处");
        assert!(receipt.contains("2 occurrence(s)"), "{receipt}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "one();\none();\n");

        // ⑤ `edits[]` 与单点 old_string/new_string 不能混用（schema 明确禁止）。
        let why = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "one();",
                "new_string": "two();",
                "edits": [{ "old_string": "one();", "new_string": "three();" }],
            }),
        )
        .expect_err("混用两种形态必须报错");
        assert!(why.contains("cannot be combined"), "{why}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "one();\none();\n");

        let _ = fs::remove_dir_all(&dir);
    }

    // ── M9：FileReadLedger 文件乐观锁 ─────────────────────────────

    fn ledger_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-m9-ledger-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ledger_ctx(dir: &Path) -> Ctx {
        let mut ctx = test_ctx();
        ctx.cwd = dir.to_path_buf();
        ctx
    }

    fn envelope(error: &str) -> Value {
        serde_json::from_str(error)
            .unwrap_or_else(|parse| panic!("expected structured JSON envelope, got {error:?}: {parse}"))
    }

    /// M9 验收：Read → 外部脚本改文件 → Edit 必须 100% 返回 `FILE_STALE_CONFLICT`
    /// 且外部内容原样保留（0 次静默覆盖）。
    #[test]
    fn read_ledger_rejects_edit_after_external_modification() {
        let dir = ledger_dir("stale-edit");
        let file = dir.join("main.rs");
        fs::write(&file, "fn target() {\n    let value = 1;\n}\n").unwrap();

        let ctx = ledger_ctx(&dir);
        let read_out = read(
            &ctx,
            &json!({ "file_path": file.to_str().unwrap() }),
        )
        .expect("read");
        assert!(read_out.contains("let value = 1;"), "{read_out}");
        assert!(
            ctx.read_ledger
                .lock()
                .unwrap()
                .get(&canonical_cache_path(&file))
                .is_some(),
            "Read 必须往乐观锁账本里记一条"
        );

        // 模拟外部脚本 / 另一个子代理悄悄改盘（不经过本会话的写类工具）。
        let external = "fn target() {\n    let value = 7; // external writer\n}\n";
        fs::write(&file, external).unwrap();

        let error = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "let value = 1;",
                "new_string": "let value = 42;",
            }),
        )
        .expect_err("外部修改后 Edit 必须被拦截");
        let value = envelope(&error);
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["error_code"], json!(FILE_STALE_CONFLICT));
        assert_eq!(value["recoverable"], json!(true));
        let hint = value["hint"].as_str().unwrap_or_default();
        assert!(hint.contains("Read"), "hint 必须指引先重读：{hint}");
        assert!(
            value["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("recorded_sha256="),
            "detail 要带记录 / 当前 sha：{value}"
        );

        let after = fs::read_to_string(&file).unwrap();
        assert_eq!(after, external, "外部修改必须原样保留（绝不能被覆盖）");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 读取后未发生外部修改时 Edit 正常通过；写成功后账本自动刷新，
    /// 连续 Edit 不会因为「自己刚写的 sha」被误判成外部修改。
    #[test]
    fn read_ledger_refreshes_after_successful_edit() {
        let dir = ledger_dir("refresh");
        let file = dir.join("main.rs");
        fs::write(&file, "fn target() {\n    let value = 1;\n}\n").unwrap();
        let ctx = ledger_ctx(&dir);
        read(&ctx, &json!({ "file_path": file.to_str().unwrap() })).expect("read");

        edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "let value = 1;",
                "new_string": "let value = 42;",
            }),
        )
        .expect("未变更时应允许 Edit");
        assert!(fs::read_to_string(&file).unwrap().contains("let value = 42;"));

        edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "let value = 42;",
                "new_string": "let value = 43;",
            }),
        )
        .expect("写后账本必须刷新，连续 Edit 不应误报 stale");
        assert!(fs::read_to_string(&file).unwrap().contains("let value = 43;"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `Write` / `ApplyPatch` 与 `Edit` 共用同一个乐观锁：任一文件 stale ⇒ 整份操作拒绝，
    /// 磁盘保持外部写入的内容。
    #[test]
    fn read_ledger_rejects_stale_write_and_apply_patch() {
        let dir = ledger_dir("stale-others");
        let file = dir.join("notes.txt");
        fs::write(&file, "alpha\nbeta\n").unwrap();
        let ctx = ledger_ctx(&dir);
        read(&ctx, &json!({ "file_path": file.to_str().unwrap() })).expect("read");
        fs::write(&file, "alpha\nexternal\n").unwrap();

        let error = write(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "content": "alpha\noverwritten\n",
            }),
        )
        .expect_err("Write 覆盖 stale 文件必须被拦截");
        assert_eq!(envelope(&error)["error_code"], json!(FILE_STALE_CONFLICT));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "alpha\nexternal\n",
            "外部内容必须保留"
        );

        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n-beta\n+gamma\n*** End Patch\n",
            file.display()
        );
        let error = apply_patch(&ctx, &json!({ "patch": patch }))
            .expect_err("ApplyPatch 命中 stale 文件必须整份拒绝");
        assert_eq!(envelope(&error)["error_code"], json!(FILE_STALE_CONFLICT));
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("external"), "外部内容必须保留：{after:?}");
        assert!(!after.contains("gamma"), "补丁不得落盘：{after:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 结构化错误信封的字段契约（M9）：`{ok,error_code,recoverable,hint,detail}`。
    #[test]
    fn structured_error_envelope_has_the_documented_fields() {
        let error = tool_error_envelope("SAMPLE_CODE", true, "do the next thing", "detail text");
        let value = envelope(&error);
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["error_code"], json!("SAMPLE_CODE"));
        assert_eq!(value["recoverable"], json!(true));
        assert_eq!(value["hint"], json!("do the next thing"));
        assert_eq!(value["detail"], json!("detail text"));
    }

    ///   · 在 `defs()` 里（无条件注册，与 `Edit` 同族）；
    ///   · **要审批**（写盘）、不进只读并行白名单、只读档不放行；
    ///   · schema 钉住 Claude Code 口径（`notebook_path` + `new_source` 必填）。
    #[test]
    fn notebook_edit_tool_is_registered_and_gated() {
        let all = defs(&[]);
        assert!(names(&all).contains(&"NotebookEdit".to_string()));
        assert!(needs_approval("NotebookEdit"), "写盘要审批");
        assert!(!parallel_safe("NotebookEdit"), "写盘不进只读并行白名单");
        assert!(!gated_in_read_only("NotebookEdit"), "只读档不放行");

        let t = all
            .iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("NotebookEdit"))
            .expect("NotebookEdit 必须在 defs() 里");
        let req = t
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(req.contains(&json!("notebook_path")) && req.contains(&json!("new_source")));

        // 只读档：直接拒，且措辞指向「去设置里改档位」（file 未读就拒，故路径不存在也无妨）
        let mut ctx = test_ctx();
        ctx.read_only = true;
        let why = notebook_edit(&ctx, &json!({ "notebook_path": "x.ipynb", "new_source": "" }))
            .expect_err("只读档必须拒");
        assert!(why.contains("settings"), "拒因应指向去设置里改档位：{why}");
    }

    /// `EnterWorktree` / `ExitWorktree`（2026-10-11）的口径：
    ///   · 都在 `defs()` 里（无条件注册）；
    ///   · 都按**写类**归类（`needs_approval` 真、不进只读并行白名单、不进 `gated_in_read_only`）；
    ///   · 只读档下由 `run()` 的分派闸直接拒（不碰 git）；
    ///   · `effective_cwd` 在未进 worktree 时 = `cwd`、进了 = worktree 路径；
    ///   · `ExitWorktree` 未进入就调用 ⇒ 清晰报错。
    #[test]
    fn worktree_tools_are_registered_and_gated() {
        let all = defs(&[]);
        for n in ["EnterWorktree", "ExitWorktree"] {
            assert!(names(&all).contains(&n.to_string()), "{n} 必须在 defs() 里");
            assert!(needs_approval(n), "{n} 改仓库状态，按写类要审批");
            assert!(!parallel_safe(n), "{n} 改共享的有效工作目录，必须串行");
            assert!(!gated_in_read_only(n), "{n} 只读档该直接拒（不是问了再做）");
        }

        // 只读档：`run()` 的分派闸直接拒（不会走到 git），措辞指向去设置里改档位。
        let mut ro = test_ctx();
        ro.read_only = true;
        let why = run(&ro, "EnterWorktree", &json!({ "name": "wt1" }))
            .expect_err("只读档必须拒 EnterWorktree");
        assert!(why.contains("settings"), "拒因应指向去设置里改档位：{why}");
        let why = run(&ro, "ExitWorktree", &json!({}))
            .expect_err("只读档必须拒 ExitWorktree");
        assert!(why.contains("settings"), "拒因应指向去设置里改档位：{why}");

        // 有效工作目录：默认 = cwd；置覆盖后 = worktree 路径。
        let ctx = test_ctx();
        assert_eq!(effective_cwd(&ctx), ctx.cwd);
        *ctx.worktree.lock().unwrap() = Some(PathBuf::from("C:/x/wt"));
        assert_eq!(effective_cwd(&ctx), PathBuf::from("C:/x/wt"));

        // 未进入就退出 ⇒ 清晰报错、状态不变。
        let plain = test_ctx();
        let why = exit_worktree(&plain).expect_err("不在 worktree 里退出必须报错");
        assert!(why.contains("Not currently inside a worktree"), "{why}");
        assert!(effective_cwd(&plain) == plain.cwd, "报错后状态不变");

        // 已在 worktree 里再进 ⇒ 报错要求先退出（不碰 git）。
        let inwt = test_ctx();
        *inwt.worktree.lock().unwrap() = Some(PathBuf::from("C:/x/wt"));
        let why = enter_worktree(&inwt, &json!({ "name": "other" }))
            .expect_err("已在 worktree 里再进必须报错");
        assert!(why.contains("Already inside a worktree"), "{why}");

        // 名称非法 / 空 ⇒ 在碰 git 之前就报错。
        let c = test_ctx();
        assert!(enter_worktree(&c, &json!({ "name": "" })).is_err());
        assert!(enter_worktree(&c, &json!({ "name": "../escape" })).is_err());
    }
