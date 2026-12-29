// core-agent/src/tools/tests/read_vision.rs
//
// 单测：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 用例体与断言一字未改；缩进保持原样以避免触碰多行字符串字面量内容。

use super::*;

    /// `Preview`（2026-11-14）：只校验入参、不碰本机 —— 与 `PetControl` 同一纪律。
    #[test]
    fn preview_requires_a_title_and_a_known_kind() {
        assert!(
            preview_tab(&json!({ "title": "预览: 记事本", "kind": "app", "target": "notepad.exe" }))
                .is_ok()
        );
        assert!(preview_tab(&json!({ "title": "工作区", "kind": "workspace" })).is_ok());

        let no_title = preview_tab(&json!({ "kind": "workspace" })).expect_err("缺 title 必须拒");
        assert!(no_title.contains("title"), "{no_title}");

        let bad_kind = preview_tab(&json!({ "title": "x", "kind": "video", "target": "a.mp4" }))
            .expect_err("未知 kind 必须拒");
        assert!(bad_kind.contains("kind"), "{bad_kind}");

        let no_target =
            preview_tab(&json!({ "title": "x", "kind": "file" })).expect_err("file 缺 target 必须拒");
        assert!(no_target.contains("target"), "{no_target}");
    }

    /// 单行封顶（2026-11-15）：短行原样、长行截到阈值并**如实标注丢了多少字符**，
    /// 且必须按字符（不是字节）切 —— 否则中文会被切成非法 UTF-8。
    #[test]
    fn clip_line_truncates_long_lines_by_chars() {
        // 短行 / 恰好等于阈值：一个字符都不动
        assert_eq!(clip_line("short", MAX_GREP_LINE_CHARS), "short");
        let exact = "x".repeat(MAX_GREP_LINE_CHARS);
        assert_eq!(clip_line(&exact, MAX_GREP_LINE_CHARS), exact);

        // 超长 ASCII：截到阈值 + 明确的剩余量
        let long = "a".repeat(MAX_GREP_LINE_CHARS + 40);
        let clipped = clip_line(&long, MAX_GREP_LINE_CHARS);
        assert_eq!(
            clipped,
            format!("{}… (+40 chars)", "a".repeat(MAX_GREP_LINE_CHARS))
        );

        // 中文（多字节）：必须按字符数切，结果仍是合法 UTF-8 且长度按字符计
        let han = "汉".repeat(MAX_LINE_CHARS + 3);
        let clipped = clip_line(&han, MAX_LINE_CHARS);
        assert!(clipped.starts_with(&"汉".repeat(MAX_LINE_CHARS)));
        assert!(clipped.ends_with("… (+3 chars)"), "{clipped}");
        assert_eq!(clipped.chars().filter(|c| *c == '汉').count(), MAX_LINE_CHARS);
    }

    /// 写类工具按路径互斥（2026-11-15）：并行子代理同时「读-改-写」同一文件时不能丢更新。
    /// 这里直接钉住锁的语义：同路径（大小写不同也算）必串行。
    #[test]
    fn write_lock_serializes_read_modify_write_per_path() {
        let dir = std::env::temp_dir().join(format!("lunac-write-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.txt");
        std::fs::write(&path, "").unwrap();

        // 同一路径 → 同一把锁（Windows 大小写不敏感）
        let upper = PathBuf::from(path.to_string_lossy().to_uppercase());
        assert!(
            std::ptr::eq(write_lock_for(&path), write_lock_for(&upper)),
            "大小写不同也必须落在同一把锁上"
        );

        let mut handles = Vec::new();
        for index in 0..8 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let _guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());
                let prev = std::fs::read_to_string(&path).unwrap();
                // 放大「读」与「写」之间的窗口：没有锁时这里必然丢更新。
                std::thread::sleep(std::time::Duration::from_millis(5));
                std::fs::write(&path, format!("{prev}{index}\n")).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 8, "丢更新：{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-100B：多文件 `ApplyPatch` 不能因「不同路径撞进同一分片锁」而自死锁。
    ///
    /// 线上故障形态：64 个分片，补丁按**路径**去重（而不是分片下标），只要两个不同文件
    /// 哈希到同一分片，同一线程就会二次锁同一把 `Mutex` —— 不是报错，是永久 0% CPU 挂死。
    /// 65 个文件由鸽笼原理**必然**产生至少一次分片碰撞，正好复现这条路径。
    /// 整段跑在带超时的看门狗线程里：回归成死锁时测试失败，而不是把整个 `cargo test` 挂住。
    #[test]
    fn apply_patch_multi_file_shard_collision_never_deadlocks() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-apply-patch-shards-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 65 个**不同**的绝对路径：> 64 个分片 ⇒ 鸽笼保证碰撞。
        let files: Vec<PathBuf> = (0..65)
            .map(|index| dir.join(format!("shard-{index:02}.txt")))
            .collect();
        let distinct_shards: std::collections::BTreeSet<usize> =
            files.iter().map(|p| write_lock_shard_index(p)).collect();
        assert!(
            distinct_shards.len() < files.len(),
            "测试前提不成立：65 个路径必须落在少于 65 个分片上"
        );

        // 一份补丁里 Add 全部 65 个文件（原来的 `apply_patch` 会在这里锁到同一分片两次）。
        let mut patch = String::from("*** Begin Patch\n");
        for (index, path) in files.iter().enumerate() {
            patch.push_str(&format!(
                "*** Add File: {}\n+line {index}\n",
                path.display()
            ));
        }
        patch.push_str("*** End Patch\n");
        let input = json!({ "patch": patch });

        let (tx, rx) = std::sync::mpsc::channel();
        let worker_root = dir.clone();
        let worker = std::thread::spawn(move || {
            let mut ctx = test_ctx();
            ctx.cwd = worker_root;
            let _ = tx.send(apply_patch(&ctx, &input));
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("ApplyPatch 自死锁：30s 内没有返回（不同文件撞同一分片锁的回归）");
        worker.join().unwrap();
        result.expect("65 文件补丁必须整体成功");

        // 65 个文件都必须落盘且内容正确 —— 死锁时这里一个都写不出来。
        for (index, path) in files.iter().enumerate() {
            let body = std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("{} 未写入：{e}", path.display()));
            assert_eq!(body, format!("line {index}"), "{} 内容不对", path.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 百度结果块的边界是**字节**偏移，而 `head_chars` 的第二个参数是**字符数**。
    /// 直接把它当字符数用会让 `area` 伸进后面几块：本块缺 `<h3>` 时，
    /// 标题会被配成下一块的结果（中文页面上尤其明显）。
    #[test]
    fn baidu_block_area_stays_inside_its_own_result() {
        let padding = "中文摘要".repeat(40); // 240 字符 ≈ 720 字节
        let html = format!(
            r#"<div class="result c-container" mu="https://a.example/1"><span>{padding}</span></div>"#,
        ) + r#"<div class="result c-container" mu="https://b.example/2"><h3>第二块标题</h3></div>"#;
        let hits = parse_baidu(&html, 10);
        assert_eq!(hits.len(), 2, "hits={}", hits.len());
        assert_eq!(hits[0].url, "https://a.example/1");
        // 本块没有 h3 ⇒ 标题为空；绝不能把下一块的标题配过来。
        assert_eq!(hits[0].title, "", "跨块串标题：{:?}", hits[0].title);
        assert_eq!(hits[1].title, "第二块标题");
    }

    /// CMD-084 P1-3：省略 `limit` 时默认 800 行，显式值仍受 `MAX_READ_LINES` 夹住。
    #[test]
    fn read_defaults_to_800_lines_and_clamps_explicit_limits() {
        assert_eq!(READ_DEFAULT_LINES, 800);
        assert!(READ_DEFAULT_LINES < MAX_READ_LINES);
        // 1,200 行的中等文件：默认窗口覆盖前 800 行（两次读完，而不是十次）。
        assert_eq!(read_window(&json!({}), 1_200), (0, 800));
        assert_eq!(
            read_window(&json!({ "offset": 801 }), 1_200),
            (800, 1_200)
        );
        // 显式 limit 照旧；超过硬上限被夹到 MAX_READ_LINES。
        assert_eq!(
            read_window(&json!({ "offset": 10, "limit": 50 }), 1_200),
            (9, 59)
        );
        assert_eq!(
            read_window(&json!({ "limit": 9_999 }), 10_000),
            (0, MAX_READ_LINES)
        );
        // offset 越界只会得到空窗口，不会越界切片。
        assert_eq!(read_window(&json!({ "offset": 5_000 }), 1_200), (1_200, 1_200));
    }

    /// CMD-084 P1-3 / P1-5 / P0-1：工具描述里的关键纪律必须真的存在。
    #[test]
    fn tool_descriptions_carry_batching_pager_and_parallel_guidance() {
        let all = defs(&[]);
        let desc = |name: &str| {
            all.iter()
                .find(|d| d.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|d| d.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        for name in ["Edit", "ApplyPatch"] {
            let text = desc(name);
            assert!(
                text.contains("2+ edits") && text.contains("ApplyPatch"),
                "{name} 必须提示「同一文件 2+ 处改动优先一次 ApplyPatch」：{text}"
            );
        }
        for name in ["Cmd", "PowerShell"] {
            let text = desc(name);
            assert!(
                text.contains("| more") && text.contains("less"),
                "{name} 必须禁止交互式分页器：{text}"
            );
        }
        let agent = desc("Agent");
        assert!(
            agent.contains("SAME assistant turn")
                && agent.contains("parallel")
                && agent.contains("never serially"),
            "Agent 必须明确「2+ 独立子任务在同一回合并行发出」：{agent}"
        );
        assert!(
            desc("Read").contains("800 lines"),
            "Read 描述应说明默认 800 行"
        );
    }

    /// CMD-119B：`Read` 撞上图片（贴不成 image 块的那种，如 `.bmp`）必须**明确指路**到
    /// `OcrImage` / `ImageMeasure`，而不是把像素按 UTF-8 吐成一屏乱码；真 PNG 仍照旧贴图。
    #[test]
    fn read_points_image_files_to_ocr_and_measure() {
        // Batch 2-1：本用例断言「真 PNG 仍返回贴图哨兵」，而贴图与否取决于
        // `LUNAC_AGENT_MODEL`（非视觉模型走 OcrImage 话术）⇒ 必须与改 env 的用例串行。
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 显式钉成「视觉模型」：机器上真配着 `deepseek-*` 时也能稳定验证贴图那条路。
        let previous_vision = std::env::var_os("LUNAC_MODEL_VISION");
        std::env::set_var("LUNAC_MODEL_VISION", "1");
        let ctx = test_ctx();
        let dir = std::env::temp_dir().join(format!("lunac-cmd119b-read-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("建临时目录");

        // BMP 有确定的 `BM` 魔术字节，但不在「可内联给视觉模型」的那一组里。
        let bmp = dir.join("clip.bmp");
        fs::write(&bmp, b"BM\x36\x00\x00\x00\x00\x00").expect("写 bmp");
        let error = read(&ctx, &json!({ "file_path": bmp.display().to_string() })).unwrap_err();
        assert!(error.contains("OcrImage"), "必须指向 OcrImage：{error}");
        assert!(error.contains("ImageMeasure"), "必须指向 ImageMeasure：{error}");
        assert!(
            error.contains("不能用 Read 按文本读取"),
            "文案没点明「Read 读不了图片」：{error}"
        );

        // 扩展名是图片、内容却不是可内联的那几种（改名 / 下载残留）同样要拒。
        let broken = dir.join("broken.png");
        fs::write(&broken, b"not really a png").expect("写假 png");
        assert!(
            read(&ctx, &json!({ "file_path": broken.display().to_string() }))
                .unwrap_err()
                .contains("OcrImage"),
            "扩展名是图片 ⇒ 一律指路 OcrImage"
        );

        // 行为不变的回归钉：真 PNG 仍走「贴图」那条路（哨兵 + 路径）。
        let png = dir.join("real.png");
        fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).expect("写 png");
        let out = read(&ctx, &json!({ "file_path": png.display().to_string() }))
            .expect("真 PNG 不该被拒（它会被贴成 image 块）");
        assert!(out.starts_with(IMAGE_SENTINEL), "真 PNG 必须仍返回贴图哨兵：{out}");

        match previous_vision {
            Some(value) => std::env::set_var("LUNAC_MODEL_VISION", value),
            None => std::env::remove_var("LUNAC_MODEL_VISION"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 2-1：`model_supports_vision` 的家族判定（已知视觉 ⇒ true，明确纯文本 ⇒ false，
    /// 未知名字保守取 true），以及 `LUNAC_MODEL_VISION=1|0` 的显式覆盖。
    #[test]
    fn vision_model_capability_matrix() {
        // 已知视觉家族
        for model in [
            "claude-3-5-sonnet-20241022",
            "claude-4-sonnet",
            "claude-sonnet-4-5",
            "gpt-4o",
            "gpt-4o-mini",
            "gpt-4.1",
            "gpt-5",
            "gemini-2.5-pro",
            "qwen-vl-max",
            "qwen2.5-vl-72b",
            "glm-4v-plus",
            "openai/gpt-4o",
            "  GPT-4O  ",
        ] {
            assert!(model_supports_vision(model), "{model} 应当支持看图");
        }
        // 明确纯文本（这正是本次报障的那批模型）
        for model in [
            "deepseek-v4.1-flash",
            "deepseek-chat",
            "deepseek-reasoner",
            "deepseek-r1",
            "qwen2.5-coder",
            "qwen2.5-coder-32b-instruct",
            "qwen3-coder",
            "o1-mini",
            "o3-mini",
            "deepseek-ai/DeepSeek-V3",
        ] {
            assert!(!model_supports_vision(model), "{model} 是纯文本模型，不得声称能看图");
        }
        // 未知名字 / 空串：保守沿用旧行为（贴图），不误伤视觉模型。
        assert!(model_supports_vision(""));
        assert!(model_supports_vision("some-new-model-x"));

        // `LUNAC_MODEL_VISION=1|0` 显式覆盖；其余值（含空）一律忽略。
        assert!(model_supports_vision_with_env("deepseek-chat", Some("1")));
        assert!(!model_supports_vision_with_env("gpt-4o", Some("0")));
        assert!(!model_supports_vision_with_env("gpt-4o", Some(" 0 ")));
        assert!(model_supports_vision_with_env("gpt-4o", Some("yes")));
        assert!(!model_supports_vision_with_env("deepseek-chat", Some("")));
        assert!(model_supports_vision_with_env("gpt-4o", None));
    }

    /// Batch 2-1：纯文本模型 `Read` 读图时不得再回一句 `look at it directly` —— 必须说清
    /// 「当前模型看不了图」并给出可直接照抄的 `OcrImage` 调用；视觉模型保持哨兵不变。
    #[test]
    fn read_image_hint_switches_on_model_vision_support() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = test_ctx();
        let dir = std::env::temp_dir().join(format!("lunac-vision-read-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("建临时目录");
        let png = dir.join("shot.png");
        fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3])
            .expect("写 png");
        // `bypass_read_cache`：同一文件要连读三次（纯文本 / 视觉 / 覆盖），不能被
        // 「unchanged since previous Read」短桩截回去。
        let input = json!({ "file_path": png.display().to_string(), "bypass_read_cache": true });

        let previous_model = std::env::var_os("LUNAC_AGENT_MODEL");
        let previous_override = std::env::var_os("LUNAC_MODEL_VISION");
        std::env::remove_var("LUNAC_MODEL_VISION");

        // 纯文本模型：话术改指 OcrImage，绝不出现误导性的 "look at it directly"。
        std::env::set_var("LUNAC_AGENT_MODEL", "deepseek-v4.1-flash");
        let text = read(&ctx, &input).expect("读图片本身不应报错");
        assert!(!text.contains(IMAGE_SENTINEL), "纯文本模型不得收到贴图哨兵：{text}");
        assert!(!text.contains("look at it directly"), "不得再骗模型「已经看见了」：{text}");
        assert!(text.contains("does not support native image viewing"), "{text}");
        assert!(text.contains("deepseek-v4.1-flash"), "要报出当前模型名：{text}");
        assert!(text.contains("OcrImage"), "必须指向 OcrImage：{text}");
        assert!(
            text.contains(&png.display().to_string()),
            "要给模型可照抄的绝对路径：{text}"
        );
        assert!(text.contains("[image image/png,"), "保留媒体类型与体积元信息：{text}");

        // 视觉模型：原行为逐字不变（哨兵 + 提示直接看）。
        std::env::set_var("LUNAC_AGENT_MODEL", "claude-sonnet-4-5");
        let text = read(&ctx, &input).expect("视觉模型读图走原有路径");
        assert!(text.starts_with(IMAGE_SENTINEL), "{text}");
        assert!(text.contains("look at it directly"), "{text}");

        // 显式覆盖优先于模型名：`LUNAC_MODEL_VISION=0` 强制走纯文本话术。
        std::env::set_var("LUNAC_MODEL_VISION", "0");
        let text = read(&ctx, &input).expect("覆盖不影响读文件");
        assert!(text.contains("OcrImage"), "覆盖为 0 时必须指向 OcrImage：{text}");

        match previous_model {
            Some(value) => std::env::set_var("LUNAC_AGENT_MODEL", value),
            None => std::env::remove_var("LUNAC_AGENT_MODEL"),
        }
        match previous_override {
            Some(value) => std::env::set_var("LUNAC_MODEL_VISION", value),
            None => std::env::remove_var("LUNAC_MODEL_VISION"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// CMD-119B：粘进对话的截图落在 Lunac 的剪贴板附件缓存（`cache/media/clipboard/`）、
    /// 天生在工作区之外 —— 读类闸必须放行，否则 `OcrImage` / `ImageMeasure` 连读都读不到；
    /// 但**只有**这个缓存目录（其兄弟目录照旧按工作区边界拒）。
    #[test]
    fn resolve_read_path_allows_clipboard_attachment_cache() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env_root = r4_test_root("clip-redline");
        fs::create_dir_all(env_root.join("config").join("ai")).unwrap();
        let _env = RootEnv::set(&env_root);
        let root = std::env::temp_dir().join(format!("lunac-cmd119b-clip-{}", std::process::id()));
        let mut ctx = test_ctx();
        ctx.cwd = root.join("ws");
        ctx.locked = true;
        fs::create_dir_all(&ctx.cwd).expect("建工作区");

        let shot = root.join("cache").join("media").join("clipboard").join("clip.bmp");
        let resolved = resolve_read_path(&ctx, &shot.display().to_string())
            .expect("剪贴板缓存里的粘贴截图必须可读");
        assert!(resolved.ends_with("clip.bmp"), "解析结果不对：{}", resolved.display());

        // 便携布局 + 大小写混杂 + 正斜杠：同一条口径。
        let portable = root.join("Temp").join("Clipboard").join("paste.png");
        assert!(
            resolve_read_path(&ctx, &portable.display().to_string()).is_ok(),
            "temp/clipboard 与大小写变体必须同样放行"
        );
        assert!(is_clipboard_attachment_path(&shot));
        assert!(
            !is_clipboard_attachment_path(&root.join("cache").join("media").join("clipboard")),
            "缓存目录本身不是一个附件文件"
        );
        assert!(
            !is_clipboard_attachment_path(
                &root.join("cache").join("media").join("clipboard-evil").join("a.bmp")
            ),
            "同前缀兄弟目录不许被误放行"
        );

        // 2026-12-24：常规工作区外只读路径不再因 locked 二次硬拒（敏感红线仍拒）。
        let outside = root.join("cache").join("media").join("assets").join("logo.png");
        assert!(
            resolve_read_path(&ctx, &outside.display().to_string()).is_ok(),
            "非敏感界外只读路径必须可解析"
        );
        let sensitive = env_root.join("config").join("ai").join("ai.json");
        assert!(
            resolve_read_path(&ctx, &sensitive.display().to_string()).is_err(),
            "敏感硬红线读仍然必须拒绝"
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&env_root);
    }

    /// BE-1 P1-5：同一 `(path, offset, limit)` 第二次读只回未变更短桩；
    /// 文件内容变了（长度 / mtime）或显式 bypass 时必须重新返回全文。
    #[test]
    fn repeat_read_returns_unchanged_stub_until_file_changes() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-repeat-read-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("notes.txt");
        fs::write(&target, "one\ntwo\nthree\nfour\n").unwrap();
        let ctx = test_ctx();
        let input = json!({
            "file_path": target.display().to_string(),
            "offset": 1,
            "limit": 10,
        });

        let first = read(&ctx, &input).unwrap();
        assert!(first.contains("1\tone") && first.contains("4\tfour"));

        let second = read(&ctx, &input).unwrap();
        assert!(
            second.starts_with("[unchanged since previous Read in this session"),
            "第二次同窗口读取必须回短桩，实得：{second}"
        );
        assert!(second.contains("4 lines"), "短桩必须带上返回行数：{second}");

        // 显式 bypass：即使签名没变也重新返回全文。
        let mut bypass = input.clone();
        bypass["bypass_read_cache"] = json!(true);
        let bypassed = read(&ctx, &bypass).unwrap();
        assert!(bypassed.contains("1\tone"), "bypass 必须重放全文：{bypassed}");

        // 文件变更后（长度变化即可，不依赖 mtime 精度）必须重新返回全文。
        fs::write(&target, "one\ntwo\nthree\nfour\nfive\n").unwrap();
        let third = read(&ctx, &input).unwrap();
        assert!(
            third.contains("5\tfive"),
            "文件变更后必须重新返回全文：{third}"
        );
        assert!(!third.starts_with("[unchanged"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 24·M1#2：Read 未变更去重的三条硬要求 —— 首次/二次读、写类失效、区间不撞。
    #[test]
    fn read_cache_dedup_first_second_and_invalidation() {
        let dir = std::env::temp_dir().join(format!("lunac-read-dedup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("dedup.txt");
        fs::write(&target, "alpha\nbravo\ncharlie\ndelta\n").unwrap();
        let ctx = test_ctx();
        let input = json!({
            "file_path": target.display().to_string(),
            "offset": 1,
            "limit": 10,
        });

        // ① 第一次读：全文。
        let first = read(&ctx, &input).unwrap();
        assert!(first.contains("1\talpha") && first.contains("4\tdelta"));

        // ② 立即重读同一窗口：未变更短桩（且写明文件长度）。
        let second = read(&ctx, &input).unwrap();
        assert!(
            second.starts_with("[unchanged since previous Read in this session"),
            "第二次同窗口读取必须回短桩，实得：{second}"
        );

        // ③ 写类工具失效后必须重放全文（同一路径、同一窗口）。
        invalidate_read_cache(&ctx, &target);
        let third = read(&ctx, &input).unwrap();
        assert!(
            third.contains("1\talpha"),
            "失效后必须重新返回全文：{third}"
        );
        assert!(!third.starts_with("[unchanged"));

        // ④ 又回到短桩（失效后那次真读刷新了条目）。
        let fourth = read(&ctx, &input).unwrap();
        assert!(fourth.starts_with("[unchanged since previous Read in this session"));

        // ⑤ 不同行区间不撞：读到不同窗口必须拿全文。
        let other = json!({
            "file_path": target.display().to_string(),
            "offset": 3,
            "limit": 2,
        });
        let window = read(&ctx, &other).unwrap();
        assert!(window.contains("3\tcharlie") && window.contains("4\tdelta"));
        assert!(!window.starts_with("[unchanged"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 24·M1#2：短桩的新鲜度窗口 —— 超过 `READ_CACHE_FRESH_TOOL_READS` 次工具读取后
    /// 自动失效，让模型能安全地重读（rolling fold / 压缩可能已经把那次的原文折掉了）。
    #[test]
    fn read_cache_stub_expires_after_freshness_window() {
        let dir = std::env::temp_dir().join(format!("lunac-read-fresh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("fresh.txt");
        fs::write(&target, "one\ntwo\nthree\n").unwrap();
        let ctx = test_ctx();
        let input = json!({
            "file_path": target.display().to_string(),
            "offset": 1,
            "limit": 10,
        });

        let first = read(&ctx, &input).unwrap();
        assert!(first.contains("1\tone"));
        // 新鲜窗口内：短桩。
        assert!(read(&ctx, &input)
            .unwrap()
            .starts_with("[unchanged since previous Read in this session"));

        // 推进会话级读取序号，把条目推到窗口之外。
        let seq_before = current_read_cache_seq(&ctx);
        *ctx.read_seq.lock().unwrap() += READ_CACHE_FRESH_TOOL_READS + 2;
        assert!(current_read_cache_seq(&ctx) > seq_before + READ_CACHE_FRESH_TOOL_READS);

        // 过期 ⇒ 必须重放全文并刷新条目（之后又回到短桩）。
        let refreshed = read(&ctx, &input).unwrap();
        assert!(
            refreshed.contains("1\tone"),
            "过期条目必须重放全文：{refreshed}"
        );
        assert!(!refreshed.starts_with("[unchanged"));
        assert!(read(&ctx, &input)
            .unwrap()
            .starts_with("[unchanged since previous Read in this session"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// BE-1 P1-6：把 >8KB 文件重写成 <512 字节必须被拦；显式 allow_truncate 才放行。
    #[test]
    fn write_blocks_catastrophic_truncation_of_large_file() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-write-truncate-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("large.txt");
        fs::write(&target, "a".repeat(9_000)).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        let path = target.display().to_string();

        let blocked = write(
            &ctx,
            &json!({ "file_path": path, "content": "tiny replacement" }),
        )
        .expect_err("大文件被重写成小载荷必须拒绝");
        assert!(
            blocked.contains("Refusing to overwrite") && blocked.contains("allow_truncate"),
            "错误必须说明拦截原因与放行方式：{blocked}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap().len(), 9_000);

        let allowed = write(
            &ctx,
            &json!({
                "file_path": path,
                "content": "tiny replacement",
                "allow_truncate": true,
            }),
        )
        .expect("显式 allow_truncate 必须放行");
        assert!(allowed.starts_with("Wrote "));
        assert_eq!(fs::read_to_string(&target).unwrap(), "tiny replacement");

        let _ = fs::remove_dir_all(&dir);
    }

    // ── M2（2026-12-08）：代码符号工具 ─────────────────────────────────

    /// `LUNAC_CODE_SYMBOLS` 的解析口径：默认 on，只有明确关闭值才 off。
    #[test]
    fn code_symbols_flag_defaults_on_and_only_clear_off_values_disable() {
        assert!(code_symbols_flag(None));
        assert!(code_symbols_flag(Some("")));
        assert!(code_symbols_flag(Some("on")));
        assert!(code_symbols_flag(Some("1")));
        assert!(code_symbols_flag(Some("typo")));
        for off in ["off", "OFF", "  off  ", "0", "false", "no"] {
            assert!(!code_symbols_flag(Some(off)), "{off} 必须关闭");
        }
    }

    /// 三件都是只读：免审批、只读档放行、可并行，且真的注册进默认工具表。
    #[test]
    fn code_symbol_tools_are_registered_read_only_and_parallel() {
        if !code_symbols_on() {
            return;
        }
        let all = defs(&[]);
        let registered = names(&all);
        for name in ["CodeOutline", "FindSymbol", "ReadSymbol"] {
            assert!(
                registered.iter().any(|n| n == name),
                "{name} 必须注册进默认工具表"
            );
            assert!(!needs_approval(name), "{name} 只读，免审批");
            assert!(!gated_in_read_only(name), "{name} 只读档放行");
            assert!(parallel_safe(name), "{name} 只读，可并行");
        }
    }

    /// 端到端：Outline → Find → ReadSymbol 在临时工作区里真的能跑通。
    #[test]
    fn code_symbol_tools_round_trip_against_a_temp_workspace() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-code-symbol-tools-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lib.rs"),
            "fn alpha() {\n    let x = 1;\n}\n\npub fn beta() {}\n",
        )
        .unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let outline = run(&ctx, "CodeOutline", &json!({ "path": "lib.rs" })).unwrap();
        assert!(outline.contains("function alpha [L1-L3]"), "{outline}");
        assert!(outline.contains("function beta [L5-L5]"), "{outline}");

        let read = run(
            &ctx,
            "ReadSymbol",
            &json!({ "path": "lib.rs", "symbol": "alpha" }),
        )
        .unwrap();
        assert!(read.contains("1\tfn alpha() {"), "{read}");
        assert!(read.contains("3\t}"), "{read}");
        assert!(!read.contains("beta"), "{read}");

        let found = run(&ctx, "FindSymbol", &json!({ "query": "beta" })).unwrap();
        assert!(found.contains("lib.rs:5-5"), "{found}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// Phase 2 回归：Cmd/PowerShell 引用工作区外非敏感路径 ⇒ Ask（不是 Deny）；
    /// 命中 `.ssh` / `config/` 等敏感硬红线时仍严格 Deny。
    #[test]
    fn phase2_outside_command_asks_but_sensitive_redline_denies() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("phase2-cmd-outside");
        let base = std::env::temp_dir().join(format!("lunac-phase2-cmd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("elsewhere");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        fs::write(outside.join("notes.txt"), "hello").unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        let outside_file = outside.join("notes.txt");
        for (tool, command) in [
            ("Cmd", format!("type \"{}\"", outside_file.display())),
            ("PowerShell", format!("Get-Content -LiteralPath '{}'", outside_file.display())),
        ] {
            let verdict = r4_preflight_with_tier(
                &ctx,
                tool,
                &json!({ "command": command }),
                false,
            );
            // 2026-12-24 语义：非敏感**只读**命令不再弹卡（零噪声）。
            assert_eq!(
                verdict,
                R4Preflight::Allow,
                "{tool} 界外非敏感只读命令直接放行: {verdict:?}"
            );
        }
        // 界外**写入**命令仍走审批卡并带 outside_workspace 标注。
        let write_outside = format!("copy \"{}\" \"{}\"", outside_file.display(), outside_file.display());
        let verdict = r4_preflight_with_tier(
            &ctx,
            "Cmd",
            &json!({ "command": write_outside }),
            false,
        );
        assert!(
            matches!(&verdict, R4Preflight::Ask(reason) if r4_ask_is_outside_workspace(reason)),
            "Cmd 界外写命令必须 Ask 并带 outside_workspace: {verdict:?}"
        );

        let sensitive_config = root.join("config").join("ai").join("ai.json");
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let ssh = PathBuf::from(profile).join(".ssh").join("id_rsa");
            for (tool, command) in [
                ("Cmd", format!("type \"{}\"", ssh.display())),
                ("PowerShell", format!("Get-Content '{}'", ssh.display())),
            ] {
                let verdict = r4_preflight_with_tier(
                    &ctx,
                    tool,
                    &json!({ "command": command }),
                    true,
                );
                assert!(
                    matches!(verdict, R4Preflight::Deny(_)),
                    "{tool} .ssh 红线必须 Deny（含 bypass 档）: {verdict:?}"
                );
            }
        }
        let config_cmd = r4_preflight_with_tier(
            &ctx,
            "Cmd",
            &json!({ "command": format!("type \"{}\"", sensitive_config.display()) }),
            true,
        );
        assert!(
            matches!(config_cmd, R4Preflight::Deny(_)),
            "config/ 红线必须 Deny: {config_cmd:?}"
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }

    /// Phase 2 回归：加入 session_allowed_roots 后，后续 Read/Edit/Cmd 不再弹卡，
    /// 且 `guard()` 放行；敏感硬红线不受会话授权放宽。
    #[test]
    fn phase2_session_allowed_roots_grants_read_edit_cmd_and_guard() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("phase2-session-grant");
        let base = std::env::temp_dir().join(format!("lunac-phase2-grant-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("approved-outside");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        let outside_file = outside.join("file.txt");
        fs::write(&outside_file, "hello").unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        // 授权前：界外 Edit/Cmd 都是 Ask，guard 拒绝。
        assert!(matches!(
            r4_preflight_with_tier(
                &ctx,
                "Edit",
                &json!({ "file_path": outside_file.to_string_lossy() }),
                false,
            ),
            R4Preflight::Ask(_)
        ));
        assert!(guard(&ctx, &outside_file).is_err());

        // 模拟审批卡「本次会话允许该目录」：按调用推导父目录并写入白名单。
        grant_session_outside_for_call(
            &ctx,
            "Read",
            &json!({ "file_path": outside_file.to_string_lossy() }),
        );
        assert!(path_in_session_allowed_roots(&ctx, &outside_file));

        // 后续 Read / Edit / Cmd 都直接 Allow，不重复弹卡；guard 也放行。
        for (tool, input) in [
            ("Read", json!({ "file_path": outside_file.to_string_lossy() })),
            ("Edit", json!({ "file_path": outside_file.to_string_lossy() })),
            ("Cmd", json!({ "command": format!("type \"{}\"", outside_file.display()) })),
            ("PowerShell", json!({ "command": format!("Get-Content '{}'", outside_file.display()) })),
        ] {
            let verdict = r4_preflight_with_tier(&ctx, tool, &input, false);
            assert_eq!(
                verdict,
                R4Preflight::Allow,
                "{tool} 命中会话白名单后应直接 Allow，实际 {verdict:?}"
            );
        }
        assert!(guard(&ctx, &outside_file).is_ok());
        assert!(guard(&ctx, &outside.join("new.txt")).is_ok());
        assert!(
            session_grant_covers_call(
                &ctx,
                "Edit",
                &json!({ "file_path": outside_file.to_string_lossy() })
            ),
            "会话白名单应覆盖后续同类 Edit（跳过重复审批卡）"
        );
        assert!(
            session_grant_covers_call(
                &ctx,
                "Cmd",
                &json!({ "command": format!("type \"{}\"", outside_file.display()) })
            ),
            "会话白名单应覆盖后续同类 Cmd"
        );

        // 敏感硬红线仍优先 Deny，不受会话白名单影响。
        let secret = root.join("config").join("ai").join("ai.json");
        grant_session_allowed_root(&ctx, &root.join("config"));
        let denied = r4_preflight_with_tier(
            &ctx,
            "Read",
            &json!({ "file_path": secret.to_string_lossy() }),
            false,
        );
        assert!(
            matches!(denied, R4Preflight::Deny(_)),
            "敏感硬红线必须优先于 session_allowed_roots: {denied:?}"
        );
        assert!(guard(&ctx, &secret).is_err());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }
