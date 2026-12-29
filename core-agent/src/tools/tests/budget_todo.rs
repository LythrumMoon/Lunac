// core-agent/src/tools/tests/budget_todo.rs
//
// 单测：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 用例体与断言一字未改；缩进保持原样以避免触碰多行字符串字面量内容。

use super::*;

    /// `Remember`（A4 长期记忆的写入侧）的口径：**不在 `defs()` 里**（条件注册）、
    /// **必须走桥**、**要审批**（跨会话副作用，比改一个文件更持久）、必须串行。
    ///
    /// 它与 resources 读侧那两件**刻意不同**的一点是「要不要问」—— 那两件是只读，
    /// 这件是写，别为了「统一」把它改成免审批。
    #[test]
    fn remember_is_bridge_only_gated_and_serial() {
        let all = defs(&[]);
        assert!(
            !names(&all).contains(&"Remember".to_string()),
            "Remember 不该出现在 defs() 里：没桥就写不进去，注册了也是必然失败"
        );
        assert!(needs_bridge("Remember"));
        assert!(needs_approval("Remember"), "写长期记忆要用户确认（前端按运行方式决定放不放行）");
        assert!(!gated_in_read_only("Remember"), "只读档不放行 Remember");
        assert!(!parallel_safe("Remember"), "走单线程 stdio 桥，必须串行");

        let t = remember_tool();
        assert_eq!(t.get("name").and_then(Value::as_str), Some("Remember"));
        assert!(t.get("description").and_then(Value::as_str).is_some(), "缺 description");
        let required = t
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(required.contains(&json!("content")), "content 必填");
    }

    /// 桌宠模型数据（CMD-061）：**不在 `defs()` 里**（条件注册）、**必须走桥**、
    /// 审批 / 只读档拦截都**逐 action** 判 —— 只读四条不许写盘，写六条按写类拦。
    #[test]
    fn pet_model_config_is_bridge_only_with_action_level_gating() {
        let all = defs(&[]);
        let name = "PetModelConfig";
        assert!(
            !names(&all).contains(&name.to_string()),
            "{name} 不该出现在 defs() 里：模型目录只有宿主知道，没桥就是必然失败的工具"
        );
        assert!(BRIDGE_TOOLS.contains(&name), "{name} 必须进 BRIDGE_TOOLS");
        assert!(needs_bridge(name), "{name} 必须走 MCP 桥");
        assert!(needs_approval(name), "{name} 有写类 action ⇒ 名字级一律按要问记账");
        assert!(!parallel_safe(name), "{name} 走单线程 stdio 桥，必须串行");

        // 四条只读：免审批（`needs_approval_with` 先用这张表摘出去）+ 只读档放行。
        for action in ["get_aliases", "list_motions", "list_motion_chains", "list_chains"] {
            let input = json!({ "action": action });
            assert!(plugin_read_only_action(name, &input), "{action} 应当只读");
            assert!(!plugin_action_writes(name, &input), "{action} 不该按写类拦");
        }
        // 六条写：与只读表严格互补。
        for action in [
            "set_alias",
            "delete_alias",
            "save_motion_chain",
            "delete_motion_chain",
            "save_chain",
            "delete_chain",
        ] {
            let input = json!({ "action": action, "name": "x", "param_id": "ParamAngleX" });
            assert!(!plugin_read_only_action(name, &input), "{action} 不是只读");
            assert!(plugin_action_writes(name, &input), "{action} 必须按写类拦");
        }
        // 缺 action / 未知 action ⇒ 按写类兜底（猜错的代价必须是「多问一次」）。
        for input in [json!({}), json!({ "action": "nuke" })] {
            assert!(!plugin_read_only_action(name, &input), "{input}");
            assert!(plugin_action_writes(name, &input), "{input}");
        }
        // 别的工具名不因为这张表里多了一行而被误判。
        assert!(!plugin_action_writes("Write", &json!({ "action": "set_alias" })));

        // schema 是一等公民形状：只有 `action` 必填，枚举正好十条。
        let tool = pet_model_config_tool();
        assert_eq!(tool.get("name").and_then(Value::as_str), Some(name));
        assert!(tool.get("description").and_then(Value::as_str).is_some(), "缺 description");
        assert!(tool.get("input_schema").is_some_and(Value::is_object), "缺 input_schema");
        assert_eq!(
            tool.pointer("/input_schema/required").and_then(Value::as_array),
            Some(&vec![json!("action")]),
            "只有 action 必填"
        );
        let actions = tool
            .pointer("/input_schema/properties/action/enum")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(actions.len(), 10, "十种 action：{actions:?}");
        for action in ["get_aliases", "delete_chain"] {
            assert!(actions.contains(&json!(action)), "{action} 应在枚举里");
        }
    }

    /// 插件存储 / 工具链（CMD-052B）：**不在 `defs()` 里**（条件注册）、**必须走桥**、
    /// 审批与只读档拦截都**逐 action** 判，schema 是一等公民形状。
    #[test]
    fn plugin_storage_and_toolchain_are_bridge_tools_with_action_level_gating() {
        let all = defs(&[]);
        for n in ["PluginStorage", "PluginToolchain"] {
            assert!(
                !names(&all).contains(&n.to_string()),
                "{n} 不该出现在 defs() 里：插件桶在宿主侧，没桥就是必然失败的工具"
            );
            assert!(BRIDGE_TOOLS.contains(&n), "{n} 必须进 BRIDGE_TOOLS");
            assert!(needs_bridge(n), "{n} 必须走 MCP 桥");
            assert!(needs_approval(n), "{n} 有写类 action ⇒ 名字级一律按要问记账");
            assert!(!parallel_safe(n), "{n} 走单线程 stdio 桥，必须串行");
        }
        // 只读 action：免审批 + 只读档放行。
        for input in [
            json!({ "action": "list", "plugin_id": "demo.kv" }),
            json!({ "action": "get", "plugin_id": "demo.kv", "key": "theme" }),
        ] {
            assert!(plugin_read_only_action("PluginStorage", &input), "{input}");
            assert!(!plugin_action_writes("PluginStorage", &input), "{input}");
        }
        let status = json!({ "action": "status", "plugin_id": "demo.tc" });
        assert!(plugin_read_only_action("PluginToolchain", &status));
        assert!(!plugin_action_writes("PluginToolchain", &status));
        // 写类 action：只读档直接拒（审批由 main.rs 的 `needs_approval_with` 判）。
        for input in [
            json!({ "action": "set", "plugin_id": "demo.kv", "key": "theme", "value": 1 }),
            json!({ "action": "delete", "plugin_id": "demo.kv", "key": "theme" }),
            json!({ "action": "clear", "plugin_id": "demo.kv" }),
            // 缺 action / 未知 action ⇒ 按写类兜底：猜错的代价必须是「多问一次」。
            json!({ "plugin_id": "demo.kv" }),
            json!({ "action": "nuke", "plugin_id": "demo.kv" }),
        ] {
            assert!(!plugin_read_only_action("PluginStorage", &input), "{input}");
            assert!(plugin_action_writes("PluginStorage", &input), "{input}");
        }
        for action in ["grant", "revoke", "install", "build", "stop"] {
            let input = json!({ "action": action, "plugin_id": "demo.tc" });
            assert!(!plugin_read_only_action("PluginToolchain", &input), "{action}");
            assert!(plugin_action_writes("PluginToolchain", &input), "{action}");
        }
        // 别的工具名永远不落进这张表（那些的拦截在 `tools::run` 那条路上）。
        assert!(!plugin_action_writes("Write", &json!({})));
        assert!(!plugin_action_writes("Read", &json!({})));
        // schema：条件注册用的一等公民形状 + 必填项。
        for (tool, required) in [
            (plugin_storage_tool(), vec!["action", "plugin_id"]),
            (plugin_toolchain_tool(), vec!["action", "plugin_id"]),
        ] {
            assert!(tool.get("name").and_then(Value::as_str).is_some(), "缺 name");
            assert!(
                tool.get("description").and_then(Value::as_str).is_some(),
                "缺 description"
            );
            assert!(
                tool.get("input_schema").is_some_and(Value::is_object),
                "缺 input_schema"
            );
            let got = tool
                .pointer("/input_schema/required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for field in required {
                assert!(got.contains(&json!(field)), "{field} 必填");
            }
        }
        // `purge` 只属于 revoke，且是可选的布尔。
        assert_eq!(
            plugin_toolchain_tool().pointer("/input_schema/properties/purge/type"),
            Some(&json!("boolean"))
        );
    }

    /// 桌宠自我区（2026-10-13 人格地基）两件口径：**不在 `defs()` 里**（条件注册）、
    /// **必须走桥**、必须串行；且**没有任何一件能写核心人格**
    /// —— 桥只给「只追加」两条，合并只能走宿主命令（AI 侧到不了）。
    ///
    /// 「要不要弹卡」（S1b 桌宠人格自举分流）两件**都免交互审批**：
    ///   · `PetGrowth` 在 `tool_dispatch.rs` 的 `pet_self_write_gate` 里已严格限定只在
    ///     `slot == "pet"` 生效、每轮 <= 1 条；无审批弹窗的桌宠对话流里不能被审批闸卡死。
    ///   · `PetPersonaSuggest` **只写一条「建议」**、**不改任何会被注入的内容**，真要生效
    ///     还需用户之后亲手「接受 → 合并」。判据：**只写建议 ≠ 直接改人格**。
    ///   · `Remember` **仍要审批**（写的是跨会话、会被注入以后每一轮的持久记忆）。
    #[test]
    fn pet_self_tools_are_bridge_only_serial_and_append_only() {
        let all = defs(&[]);
        for n in ["PetGrowth", "PetPersonaSuggest"] {
            assert!(!names(&all).contains(&n.to_string()), "{n} 不该出现在 defs() 里（条件注册）");
            assert!(needs_bridge(n), "{n} 必须走 MCP 桥");
            assert!(!gated_in_read_only(n), "{n} 不在「只读档仍要问」那张表里");
            assert!(!parallel_safe(n), "{n} 走单线程 stdio 桥，必须串行");
        }
        // 审批口径：桌宠两件走 `pet_self_write_gate` 自举分流 ⇒ 免交互审批；`Remember` 不变。
        assert!(
            !needs_approval("PetGrowth"),
            "PetGrowth 只在 slot == pet 生效且每轮 <= 1 条 ⇒ 桌宠分流下不弹卡"
        );
        assert!(
            !needs_approval("PetPersonaSuggest"),
            "PetPersonaSuggest 只写「建议」、不改任何注入内容，等用户合并才生效 ⇒ 不弹卡"
        );
        assert!(
            needs_approval("Remember"),
            "Remember 仍写跨会话持久记忆（注入以后每轮）⇒ 保持要审批"
        );
        // schema 是一等公民形状，且**只有 content**（没有「改核心人格」那种入参形态）
        for t in [pet_growth_tool(), persona_suggestion_tool()] {
            assert!(t.get("name").and_then(Value::as_str).is_some(), "缺 name");
            assert!(t.get("description").and_then(Value::as_str).is_some(), "缺 description");
            let required = t
                .pointer("/input_schema/required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            assert_eq!(required, vec![json!("content")], "只应有 content 一个必填项");
        }
        // 「AI 无改核心人格路径」的 agent 侧证据：能到达宿主的工具**恰好**是这些（新增一件
        // 都意味着 AI 多了一条到宿主的路径，必须在这里显式登记）；**没有**任何写人格的一件。
        assert_eq!(
            BRIDGE_TOOLS,
            [
                "SessionSearch",
                "MemorySearch",
                "ResourceHubSearch",
                "SourceInstall",
                "ListMcpResources",
                "ReadMcpResource",
                "ListMcpPrompts",
                "GetMcpPrompt",
                "Remember",
                "PetGrowth",
                "PetPersonaSuggest",
                // CMD-052B：插件存储 / 工具链（写的是插件桶，**不是**人格文件）。
                "PluginStorage",
                "PluginToolchain",
                // CMD-061：桌宠模型数据（写的是模型目录里的旁挂 JSON，**不是**人格文件）。
                "PetModelConfig",
            ],
            "走桥工具清单变更必须显式登记（AI 到宿主的每条路径都在这里）"
        );
    }

    /// 没超预算的结果必须**逐字节原样**回给模型（不许多出任何说明文字、不许碰磁盘）
    #[test]
    fn under_budget_is_untouched() {
        let s = "ok".repeat(1_000); // 2000 字符 < 12k
        assert_eq!(apply_budget("Cmd", s.clone()), s);
    }

    /// Batch 1：`Read` 的内联预算 48k、其余工具 20k（两者都较旧的 32k/12k 放宽，
    /// 减少正常查代码时误折叠）。35k 的 Read 结果必须原样内联；60k 的仍要落盘。
    #[test]
    fn read_budget_is_32k_while_other_tools_stay_at_12k() {
        assert_eq!(spill_threshold("Read"), READ_SPILL_THRESHOLD);
        assert_eq!(spill_threshold("Cmd"), SPILL_THRESHOLD);
        assert_eq!(spill_threshold("Grep"), SPILL_THRESHOLD);
        assert!(READ_SPILL_THRESHOLD > SPILL_THRESHOLD);
        assert_eq!(SPILL_THRESHOLD, 20_000);
        assert_eq!(READ_SPILL_THRESHOLD, 48_000);

        // 15k 输出：Read 与其它工具都逐字原样内联（旧的 12k 档会落盘）。
        let mid = "x".repeat(15_000);
        assert_eq!(apply_budget("Read", mid.clone()), mid);
        assert_eq!(apply_budget("Cmd", mid.clone()), mid, "20k 档也不再误折叠");

        // 35k 的 Read 输出：仍是逐字原样内联，不落盘、不加说明。
        let inline = "x".repeat(35_000);
        assert_eq!(apply_budget("Read", inline.clone()), inline);

        // 同样 15k 之外的 25k 交给别的工具：仍按 20k 收口（预算分流没波及别的工具）。
        let other_src = "x".repeat(25_000);
        let other = apply_budget("Cmd", other_src.clone());
        assert_ne!(other, other_src, "Cmd 的预算不许跟着 Read 一起放宽");
        assert!(other.len() < other_src.len(), "Cmd 超预算必须收口");

        // 60k 的 Read 输出：仍然落盘，预览里带路径，内联体积受控。
        let big = format!("READ_BUDGET_TEST{}", "y".repeat(60_000));
        let out = apply_budget("Read", big.clone());
        assert!(out.contains("output saved to"), "60k 必须落盘");
        assert!(out.chars().count() < READ_SPILL_THRESHOLD, "内联体积仍受控");
        // 清掉本次两次落盘（Cmd 的 25k、Read 的 60k），不留垃圾
        if let Ok(entries) = fs::read_dir(output_dir()) {
            for path in entries.flatten().map(|e| e.path()) {
                if let Ok(text) = fs::read_to_string(&path) {
                    if text == big || text == other_src {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }
    }

    /// 超预算：头尾都留、省略量算得对、多字节字符不许切在半路（切错会 panic）
    #[test]
    fn preview_keeps_head_and_tail_on_char_boundaries() {
        let body: String = "中文😀".chars().cycle().take(20_000).collect();
        let total = body.chars().count();
        let out = preview(&body, total, 42, "[note]");

        let head: String = body.chars().take(INLINE_HEAD_CHARS).collect();
        let tail: String = body.chars().skip(total - INLINE_TAIL_CHARS).collect();
        let omitted = total - INLINE_HEAD_CHARS - INLINE_TAIL_CHARS;

        assert!(out.starts_with(&head), "必须保留头部");
        assert!(out.ends_with("[note]"), "说明必须在最末");
        assert!(out.contains(&tail), "必须保留尾部");
        assert!(out.contains(&format!(
            "{omitted} chars omitted — {total} chars / 42 lines in total"
        )));
        // 内联体积必须真受控：头 + 尾 + 说明（说明约 150 字符）
        assert!(out.chars().count() < SPILL_THRESHOLD, "内联不该超过预算");
    }

    /// 工具名可能带 MCP 前缀/奇怪字符，文件名片段只允许字母数字与 - _
    #[test]
    fn spill_file_name_is_sanitized() {
        assert_eq!(safe_name("mcp__my-tool"), "mcp__my-tool");
        assert_eq!(safe_name("Cmd"), "Cmd");
        assert_eq!(safe_name("a/b:c*d"), "a_b_c_d");
    }

    /// 并行白名单：只读的可以并行；写类 / 命令 / MCP / 交互 / 技能一律串行
    #[test]
    fn only_read_only_tools_may_run_in_parallel() {
        for n in [
            "Read",
            "Glob",
            "Grep",
            "WebSearch",
            "WebFetch",
            "TodoWrite",
            "ImageMeasure",
            // CMD-113：只读一个本地图片 + 纯本地 WinRT 识别 ⇒ 与 ImageMeasure 同级。
            "OcrImage",
        ] {
            assert!(parallel_safe(n), "{n} 应可并行");
        }
        for n in [
            "Write",
            "Edit",
            "Cmd",
            "PowerShell",
            "AskUserQuestion",
            // 写类：会生成一张新 PNG（§待办 3-19 第二步）—— 与 Write 同级，串行。
            "ImageAnnotate",
            // 技能按最坏模式算：fork 会派生能写文件、发 API 的子代理（A5）。
            // A14 的「多子代理并发」同样**不从这里放行** —— 它按入参解析出 fork（见
            // main.rs 的 `subagent_call()`），走 `BatchKind::Subagent` 那条专用批。
            "Skill",
            "mcp__fetch", // MCP 工具名带前缀，副作用未知且共用一条通道
            "Unknown",
        ] {
            assert!(!parallel_safe(n), "{n} 不该并行");
        }
    }

    /// `OcrImage`（CMD-113）：与 `ImageMeasure` **同一档**判据 —— 只读一个用户明确指定的
    /// 本地图片、纯本地 WinRT 识别 ⇒ 已注册、免审批、只读档放行、可并行。
    #[test]
    fn ocr_image_is_read_only_and_needs_no_approval() {
        assert!(
            names(&defs(&[])).contains(&"OcrImage".to_string()),
            "OcrImage 必须在内置工具表里"
        );
        assert!(
            !needs_approval("OcrImage"),
            "只读一个本地图片，与 Read / ImageMeasure 同级 ⇒ 免审批"
        );
        assert!(
            !gated_in_read_only("OcrImage"),
            "只读档放行（不是「问了再做」）"
        );
        assert!(parallel_safe("OcrImage"), "纯本地只读 ⇒ 可并行");
        assert!(!needs_bridge("OcrImage"), "OcrImage 不走 MCP 桥");
    }

    /// 落盘正文必须留在 Read / Grep 能打开的体积内，且切在字符边界上
    #[test]
    fn spill_body_is_byte_capped_on_a_char_boundary() {
        let small = "x".repeat(1_000);
        assert_eq!(capped_body(&small), (small.as_str(), false));

        // 多字节字符铺满：砍点必然落在字符中间，必须回退到边界（否则 panic）
        let big: String = "中".repeat(MAX_SPILL_BYTES); // 3 字节/字 → 远超上限
        let (cut, was_cut) = capped_body(&big);
        assert!(was_cut);
        assert!(cut.len() <= MAX_SPILL_BYTES);
        assert!(cut.len() > MAX_SPILL_BYTES - 4, "只该回退几个字节，不该砍多");
        assert!(big.starts_with(cut));
    }

    /// 真落盘一次（唯一的碰盘测试）：文件写在 output_dir() 下、内容与全文逐字一致、
    /// 预览里给出的路径就是它 —— 也就是模型拿来 Read/Grep 的那条路径。
    #[test]
    fn spill_writes_the_full_body_into_the_output_dir() {
        let body: String = "行\n".repeat(SPILL_THRESHOLD); // 远超内联预算
        let out = apply_budget("Cmd", body.clone());
        let dir = output_dir();

        let path = fs::read_dir(&dir)
            .expect("落盘目录应已在写入前创建")
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.extension().and_then(|e| e.to_str()) == Some("txt")
                    && fs::read_to_string(p).map(|t| t == body).unwrap_or(false)
            })
            .expect("找不到刚落的文件，或文件内容与全文不一致");

        assert!(out.contains(&path.display().to_string()), "预览必须附落盘路径");
        assert!(out.ends_with("]"), "说明必须在最末");
        let _ = fs::remove_file(&path);
    }

    // ── U1-A：Grep 溢出按文件命中分布表 ──────────────────────────────
    /// Windows 盘符路径：`D:\cc\a.rs:10:foo` 的 drive 冒号不得被当成路径／行号分隔。
    #[test]
    fn grep_file_distribution_handles_windows_drive_letters() {
        let raw = "D:\\cc\\a.rs:10:foo\nD:\\cc\\a.rs:22:bar\nD:\\cc\\b.rs:7:baz\n";
        let sum = summarize_grep_file_hits(raw, 15).expect("至少一个文件");
        assert!(sum.starts_with("[Grep file distribution — 2 total files, top 15 by hits]"), "{sum}");
        assert!(sum.contains("\n- D:\\cc\\a.rs: 2 hits"), "{sum}");
        assert!(sum.contains("\n- D:\\cc\\b.rs: 1 hits"), "{sum}");
        // 降序：2 hits 必须在 1 hits 之前。
        let a = sum.find("a.rs").unwrap();
        let b = sum.find("b.rs").unwrap();
        assert!(a < b, "命中多的文件必须排前面: {sum}");
    }

    /// 相对路径（`src/foo.rs:12:...`）同样能统计。
    #[test]
    fn grep_file_distribution_handles_relative_paths() {
        let raw = "src/foo.rs:12:alpha\nsrc/foo.rs:34:beta\nsrc/bar.rs:1:gamma\n";
        let sum = summarize_grep_file_hits(raw, 15).expect("至少一个文件");
        assert!(sum.contains("- src/foo.rs: 2 hits"), "{sum}");
        assert!(sum.contains("- src/bar.rs: 1 hits"), "{sum}");
        // 非命中行（无 `:line:` 形态）不得被当成文件。
        assert_eq!(summarize_grep_file_hits("No matches for foo", 15), None);
        assert_eq!(summarize_grep_file_hits("", 15), None);
    }

    /// 降序 + 同数按路径字典序（稳定、可重现）。
    #[test]
    fn grep_file_distribution_sorts_desc_then_alphabetically() {
        let raw = "z.rs:1:x\na.rs:1:x\nc.rs:1:x\nc.rs:2:x\nb.rs:1:x\nb.rs:2:x\nb.rs:3:x\n";
        let sum = summarize_grep_file_hits(raw, 15).expect("至少一个文件");
        let lines: Vec<&str> = sum.lines().skip(1).collect();
        assert_eq!(
            lines,
            vec![
                "- b.rs: 3 hits",
                "- c.rs: 2 hits",
                "- a.rs: 1 hits",
                "- z.rs: 1 hits",
            ],
            "必须命中降序、同数按字典序"
        );
    }

    /// Top-15 封顶：20 个文件时只列前 15，头部仍报「20 total files」。
    #[test]
    fn grep_file_distribution_caps_at_top_15() {
        let mut raw = String::new();
        for i in 0..20usize {
            // 文件名 f00..f19；命中数 = i + 1 ⇒ 降序就是 f19 在前。
            for _ in 0..=i {
                raw.push_str(&format!("src/f{i:02}.rs:1:hit\n"));
            }
        }
        let sum = summarize_grep_file_hits(&raw, 15).expect("至少一个文件");
        assert!(
            sum.starts_with("[Grep file distribution — 20 total files, top 15 by hits]"),
            "{sum}"
        );
        let listed = sum.lines().skip(1).count();
        assert_eq!(listed, 15, "必须严格封顶 15 条: {sum}");
        assert!(sum.contains("- src/f19.rs: 20 hits"), "{sum}");
        assert!(!sum.contains("src/f00.rs"), "被截掉的不该出现: {sum}");
    }

    /// 溢出的 `Grep` 结果必须把分布表摆在截断预览**正上方**。
    #[test]
    fn overflowing_grep_output_is_prepended_with_the_distribution_table() {
        let mut body = String::new();
        while body.chars().count() <= SPILL_THRESHOLD {
            body.push_str("src/heavy.rs:12:some matched line here\n");
            body.push_str("src/light.rs:13:another match\n");
        }
        let out = apply_budget("Grep", body);
        assert!(
            out.starts_with("[Grep file distribution — 2 total files, top 15 by hits]"),
            "分布表必须顶在最前"
        );
        assert!(out.contains("- src/heavy.rs:"), "{out}");
        // 非 Grep 工具不得被塞分布表。
        let other = apply_budget("Read", "src/x.rs:1:y\n".repeat(SPILL_THRESHOLD));
        assert!(!other.contains("Grep file distribution"), "只有 Grep 才加");
    }

    /// 兜底源**真机联网**验证 —— 手动跑：`cargo test -- --ignored --nocapture`
    /// 为什么不进常规 `cargo test`：依赖外网 + 对方页面结构，离线 / CI 必挂，跑一次还要
    /// 几秒（进程内 1.1s 节流）。但它**必须可一键重跑**：Bing / 百度都没有公开免费的
    /// SERP API，兜底全是抓结果页，**对方一改版就会静默退化成 0 条** —— 只有真跑才看得见。
    ///
    /// 验收口径（2026-09-17 用户定）：**四家付费服务商（bocha / tavily / exa / firecrawl）
    /// 的「成功」路径不验证** —— 预算原因拿不到可用 key，那条路径只保证「请求形状 + 错误
    /// 透传 + 回落」正确（已验）。**只要兜底链在，WebSearch 在未配 key 时就是可用的**，
    /// 这就是本测试要守的东西。
    #[test]
    #[ignore = "需要外网：真抓 Bing RSS / Bing HTML / 百度结果页"]
    fn fallback_scrapers_still_parse_live_pages() {
        let q = "Rust 异步编程";
        let sources: [SearchSource; 3] = [
            ("bing rss", bing_rss_search),
            ("bing html", bing_html_search),
            ("baidu", baidu_search),
        ];

        // 每家只打一次：兜底是「蹭」别人结果页，重复请求容易触发限流（202/429）。
        let mut results: Vec<(&str, Result<usize, String>)> = Vec::new();
        for (name, f) in sources {
            let r = match f(q, 5) {
                Ok(hits) => Ok(hits.len()),
                Err(e) => Err(e),
            };
            results.push((name, r));
        }
        for (name, r) in &results {
            match r {
                Ok(n) => olog!("[fallback-verify] {name}: OK {n} 条"),
                Err(e) => olog!("[fallback-verify] {name}: FAILED {e}"),
            }
        }

        // 「至少一级可用」等价于 `scraped_search()` 能返回结果 —— 那条链就是按顺序取
        // 第一个非空，不必再整个重跑一遍（会平白多三轮请求）。
        assert!(
            results.iter().any(|(_, r)| matches!(r, Ok(n) if *n > 0)),
            "兜底三级全部不可用 ⇒ 未配 key 时 WebSearch 彻底失效：{results:?}"
        );
        // 另外单独钉住 Bing RSS：文档标注它「比抓 HTML 稳得多」（干净 XML、`<link>` 就是
        // 真实 URL），是整条链的**首选**。不单独钉的话，「它挂了但百度还活着」会被上面
        // 那条「至少一级」掩盖过去 —— 结果能用但质量/来源会悄悄降级。
        let rss_ok = results
            .iter()
            .find(|(n, _)| *n == "bing rss")
            .map(|(_, r)| matches!(r, Ok(n) if *n > 0))
            .unwrap_or(false);
        assert!(rss_ok, "Bing RSS 兜底挂了（UA / Accept-Language 失效或对方改版）：{results:?}");
    }

    /// 子目录记忆懒加载的**触发判据**（2026-10-12，§待办 3-1a 子目录级）：
    /// 只认显式路径参数 —— 文件类取父目录、目录类取自身、其余工具与缺参一律 None。
    #[test]
    fn touched_dir_is_derived_only_from_explicit_path_args() {
        let cwd = Path::new(r"D:\ws");
        // Read/Write/Edit（file_path）→ 父目录；相对路径按 cwd 解析
        assert_eq!(
            touched_dir(cwd, "Read", &json!({ "file_path": r"D:\ws\sub\a.txt" })),
            Some(PathBuf::from(r"D:\ws\sub"))
        );
        assert_eq!(
            touched_dir(cwd, "Edit", &json!({ "file_path": r"sub\deep\b.txt" })),
            Some(PathBuf::from(r"D:\ws\sub\deep"))
        );
        // NotebookEdit 的 notebook_path 同理；SendUserFile 的 file_path 同理
        assert_eq!(
            touched_dir(cwd, "NotebookEdit", &json!({ "notebook_path": r"D:\ws\nb\x.ipynb" })),
            Some(PathBuf::from(r"D:\ws\nb"))
        );
        assert_eq!(
            touched_dir(cwd, "SendUserFile", &json!({ "file_path": r"D:\ws\out\report.txt" })),
            Some(PathBuf::from(r"D:\ws\out"))
        );
        // Glob/Grep 的 path 本身是目录
        assert_eq!(
            touched_dir(cwd, "Grep", &json!({ "path": r"D:\ws\sub" })),
            Some(PathBuf::from(r"D:\ws\sub"))
        );
        // `..` 被 normalize 吃掉，不会伪造出一个「更深」的目录
        assert_eq!(
            touched_dir(cwd, "Read", &json!({ "file_path": r"D:\ws\sub\..\a.txt" })),
            Some(PathBuf::from(r"D:\ws"))
        );
        // 缺参 / 空参 / 非字符串 → None
        assert_eq!(touched_dir(cwd, "Read", &json!({})), None);
        assert_eq!(touched_dir(cwd, "Read", &json!({ "file_path": "   " })), None);
        assert_eq!(touched_dir(cwd, "Read", &json!({ "file_path": 5 })), None);
        // 不解析命令行的工具 → None（Cmd/PowerShell 不改「当前触达目录」，见 path_arg_kind 注释）
        assert_eq!(touched_dir(cwd, "Cmd", &json!({ "command": "cd sub && dir" })), None);
        assert_eq!(touched_dir(cwd, "PowerShell", &json!({ "command": "ls" })), None);
        // 工具名不在判据表里 → None
        assert_eq!(touched_dir(cwd, "Agent", &json!({ "file_path": r"D:\ws\sub\x" })), None);
    }

    /// 「够格子目录」的三条判据：在 cwd 内且严格更深 / 任一层不在忽略名单 / 深度不超上限。
    #[test]
    fn eligible_subdir_enforces_boundary_ignores_and_depth() {
        let cwd = Path::new(r"D:\ws");
        // 正例
        assert!(eligible_subdir(cwd, Path::new(r"D:\ws\sub")));
        assert!(eligible_subdir(cwd, Path::new(r"D:\ws\a\b\c")));
        // 边界：cwd 自己、工作区之外、同前缀但不是子目录、父级/盘根
        assert!(!eligible_subdir(cwd, cwd), "cwd 本身不算子目录（那是固定前缀那一层）");
        assert!(!eligible_subdir(cwd, Path::new(r"D:\other\sub")), "工作区之外不算");
        assert!(!eligible_subdir(cwd, Path::new(r"D:\ws-evil")), "同前缀但不是子目录");
        assert!(!eligible_subdir(cwd, Path::new(r"D:\")), "父级/盘根不算");
        // 忽略名单：命中**任一层**即跳过（含其子目录）
        for bad in [
            ".git", "node_modules", "target", "dist", "out", "build", "__pycache__",
        ] {
            assert!(
                !eligible_subdir(cwd, &Path::new(r"D:\ws").join(bad)),
                "{bad} 在忽略名单里"
            );
            assert!(
                !eligible_subdir(cwd, &Path::new(r"D:\ws").join(bad).join("deep")),
                "{bad} 的子目录同样跳过"
            );
        }
        assert!(
            !eligible_subdir(cwd, Path::new(r"D:\ws\Node_Modules")),
            "忽略名单大小写无关"
        );
        // 深度上限：恰好到上限可以、再多一层不行
        let at_max: PathBuf = (1..=MAX_SUBDIR_MEMORY_DEPTH)
            .map(|i| format!("d{i}"))
            .collect();
        let over: PathBuf = (1..=MAX_SUBDIR_MEMORY_DEPTH + 1)
            .map(|i| format!("d{i}"))
            .collect();
        assert!(eligible_subdir(cwd, &Path::new(r"D:\ws").join(at_max)), "恰好到上限可以");
        assert!(!eligible_subdir(cwd, &Path::new(r"D:\ws").join(over)), "超过深度上限要跳过");
    }

    // ── TodoWrite 的任务依赖（§待办 3-22 S3 第一片，2026-10-31）──────

    fn todo_input(items: Value) -> Value {
        json!({ "todos": items })
    }

    /// 就绪 / 阻塞的判定：前置完成 ⇒ Ready；前置未完成 ⇒ Blocked。
    #[test]
    fn todo_dependencies_split_ready_and_blocked() {
        let out = todo_write(&todo_input(json!([
            { "id": "a", "content": "build", "status": "completed", "activeForm": "building" },
            { "id": "b", "content": "test", "status": "pending", "activeForm": "testing", "blocked_by": ["a"] },
            { "id": "c", "content": "ship", "status": "pending", "activeForm": "shipping", "blocked_by": ["b"] }
        ])))
        .expect("依赖关系合法，应通过");
        assert!(out.contains("1. [completed] build (id: a)"), "{out}");
        assert!(out.contains("(id: b; blocked by a)"), "{out}");
        assert!(out.contains("(id: c; blocked by b)"), "{out}");
        assert!(out.contains("Ready: b · Blocked: c"), "{out}");
    }

    /// 不用依赖时回执必须与改造前**逐字一致**（老清单不受影响）。
    #[test]
    fn todo_without_dependencies_keeps_the_old_receipt() {
        let out = todo_write(&todo_input(json!([
            { "content": "build", "status": "pending", "activeForm": "building" }
        ])))
        .unwrap();
        assert_eq!(
            out,
            "Todos have been modified successfully. Keep the list up to date — at most one entry \
             in_progress, and flip an entry to completed as soon as it is done.\n1. [pending] build"
        );
    }

    // ── TaskPhase（2026-11-21）──────────────────────────────────────

    #[test]
    fn task_phase_validates_state_and_text() {
        assert_eq!(
            task_phase(&json!({"state":"start","title":" 第一步 "})).unwrap(),
            "phase started: 第一步"
        );
        assert_eq!(
            task_phase(&json!({"state":"done","summary":"完成"})).unwrap(),
            "phase summary recorded"
        );
        assert!(task_phase(&json!({"state":"start"})).is_err());
        assert!(task_phase(&json!({"state":"done","summary":" "})).is_err());
        assert!(task_phase(&json!({"state":"other"})).is_err());
    }

    /// 依赖环 / 未知 id / 自依赖 / 重复 id 一律报错，不静默丢边。
    #[test]
    fn todo_dependency_errors_are_rejected_with_actionable_messages() {
        let cycle = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a", "blocked_by": ["b"] },
            { "id": "b", "content": "B", "status": "pending", "activeForm": "b", "blocked_by": ["a"] }
        ])))
        .expect_err("环必须拒");
        assert!(cycle.contains("cycle") && cycle.contains("a") && cycle.contains("b"), "{cycle}");

        let unknown = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a", "blocked_by": ["nope"] }
        ])))
        .expect_err("未知 id 必须拒");
        assert!(unknown.contains("nope"), "{unknown}");

        let selfish = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a", "blocked_by": ["a"] }
        ])))
        .expect_err("自依赖必须拒");
        assert!(selfish.contains("itself"), "{selfish}");

        let dup = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a" },
            { "id": "a", "content": "B", "status": "pending", "activeForm": "b" }
        ])))
        .expect_err("重复 id 必须拒");
        assert!(dup.contains("twice"), "{dup}");
    }

    /// 就绪态是**硬约束**（§待办 3-22 分片 3）：前置没完成就不许标 in_progress。
    #[test]
    fn todo_refuses_to_start_a_step_whose_prerequisite_is_unfinished() {
        let err = todo_write(&todo_input(json!([
            { "id": "build", "content": "build", "status": "pending", "activeForm": "building" },
            { "id": "test", "content": "test", "status": "in_progress", "activeForm": "testing",
              "blocked_by": ["build"] }
        ])))
        .expect_err("前置未完成时开工必须拒");
        assert!(err.contains("prerequisite") && err.contains("build"), "{err}");

        // 前置完成后同一份清单就通过了，且 in_progress 的不再混进 Ready/Blocked。
        let ok = todo_write(&todo_input(json!([
            { "id": "build", "content": "build", "status": "completed", "activeForm": "building" },
            { "id": "test", "content": "test", "status": "in_progress", "activeForm": "testing",
              "blocked_by": ["build"] },
            { "id": "ship", "content": "ship", "status": "pending", "activeForm": "shipping",
              "blocked_by": ["test"] }
        ])))
        .expect("前置已完成 ⇒ 允许开工");
        assert!(ok.contains("Ready: none · Blocked: ship"), "{ok}");
    }

    /// 反向保护：把某个前置改回 pending（重新规划）时，**已完成**的条目不受牵连。
    #[test]
    fn todo_completed_entries_are_not_blocked_by_a_reopened_prerequisite() {
        let out = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a" },
            { "id": "b", "content": "B", "status": "completed", "activeForm": "b",
              "blocked_by": ["a"] }
        ])))
        .expect("已完成条目不该因为前置被重开而报错");
        assert!(out.contains("2. [completed] B (id: b; blocked by a)"), "{out}");
    }

    /// 供应商直连搜索（2026-11-05）：模型供应商自己提供搜索 API 时，
    /// **不要求用户再配搜索服务商**，直接复用模型 key。
    ///
    /// 四条判据：① provider=deepseek 命中；② 大小写 / 空格不敏感；
    /// ③ 自定义供应商但端点就是 DeepSeek 也命中；④ 其他供应商 / 空 token 一律不命中
    ///（没有 key 的直连必然失败，不如老实走兜底源）。
    #[test]
    fn vendor_search_prefers_the_model_vendor_when_it_offers_search() {
        assert_eq!(
            SearchProvider::parse("deepseek").map(SearchProvider::name),
            Some("deepseek")
        );

        let (sp, key) =
            vendor_search_target("deepseek", "", "sk-test-1234").expect("DeepSeek 供应商必须命中");
        assert_eq!(sp.name(), "deepseek");
        assert_eq!(key, "sk-test-1234", "直连用的就是模型 key 本身");

        assert!(
            vendor_search_target("  DeepSeek ", "https://api.deepseek.com/anthropic", " k ")
                .is_some(),
            "大小写与空格不能影响判定"
        );
        assert!(
            vendor_search_target("custom", "https://api.deepseek.com", "k").is_some(),
            "自定义供应商填了 DeepSeek 端点也要能直连"
        );
        assert!(
            vendor_search_target("anthropic", "https://api.anthropic.com", "k").is_none(),
            "别家供应商没有这个同 key 搜索 API，不能猜"
        );
        assert!(
            vendor_search_target("deepseek", "", "   ").is_none(),
            "没有 key 的直连必然失败，应直接退回兜底源"
        );
    }

    /// 只读扫描缓存（§待办 1-17 第 6 条）：**同参数 + 文件系统未变 ⇒ 复用**；
    /// 文件内容或目录条目一变 ⇒ 立刻判失效（宁可多扫，也不返回过期结果）。
    #[test]
    fn scan_cache_reuses_only_while_the_stamp_is_current() {
        let root = std::env::temp_dir().join(format!(
            "lunac-scan-cache-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        fs::write(&file, "needle\n").unwrap();

        let key = format!("test\u{1f}{}", root.display());
        let stamp = ScanStamp::capture(std::slice::from_ref(&root), std::slice::from_ref(&file));
        scan_cache_put(key.clone(), "OUT", stamp);
        assert_eq!(scan_cache_get(&key).as_deref(), Some("OUT"), "未变化应命中");

        // 文件内容（长度）变了 ⇒ 失效
        fs::write(&file, "haystack\n").unwrap();
        assert!(scan_cache_get(&key).is_none(), "文件变了必须失效");

        // 目录里新增条目 ⇒ 目录 mtime 变 ⇒ 失效
        let stamp = ScanStamp::capture(std::slice::from_ref(&root), std::slice::from_ref(&file));
        scan_cache_put(key.clone(), "OUT", stamp);
        assert_eq!(scan_cache_get(&key).as_deref(), Some("OUT"));
        thread::sleep(Duration::from_millis(10)); // 避开文件系统时间戳的粗粒度
        fs::write(root.join("new.txt"), "x").unwrap();
        assert!(scan_cache_get(&key).is_none(), "目录新增文件必须失效");

        let _ = fs::remove_dir_all(&root);
    }

    /// Grep 的端到端行为：缓存命中与否，**结果都必须反映当前盘上事实**。
    #[test]
    fn grep_reuses_scan_cache_until_the_tree_changes() {
        let root = std::env::temp_dir().join(format!(
            "lunac-grep-cache-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        fs::write(&file, "needle\n").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = root.clone();
        let input = json!({ "pattern": "needle", "path": root.display().to_string() });

        let first = grep(&ctx, &input).unwrap();
        assert!(first.contains("a.txt:1:needle"), "{first}");
        let second = grep(&ctx, &input).unwrap();
        assert_eq!(first, second, "文件系统没变时结果必须逐字一致");

        // 内容变化 ⇒ 不得返回旧结果
        fs::write(&file, "haystack\n").unwrap();
        assert_eq!(
            grep(&ctx, &input).unwrap(),
            "No matches for needle",
            "文件变了还在吃旧缓存"
        );

        // 目录新增匹配文件 ⇒ 重扫后必须看到
        thread::sleep(Duration::from_millis(10));
        fs::write(root.join("b.txt"), "needle again\n").unwrap();
        let fourth = grep(&ctx, &input).unwrap();
        assert!(fourth.contains("b.txt:1:needle again"), "{fourth}");

        let _ = fs::remove_dir_all(&root);
    }

    /// `PetControl` 的 `chain` 动作（CMD-061）：以前**不认**（模型调了等于白调），
    /// 现在要与 `host.html` 的 `runAiAction` 对齐；其余非法值仍然拒。
    #[test]
    fn pet_control_accepts_the_chain_action() {
        for (action, name) in [
            ("chain", "打招呼"),
            ("motion", "点头"),
            ("hotkey", "Ctrl+Numpad1"),
            ("param", "ParamAngleX"),
            ("expression", "smile"),
            ("artmeshColor", "ArtMesh1"),
        ] {
            assert!(
                pet_control(&json!({ "action": action, "name": name })).is_ok(),
                "{action} 应当被接受"
            );
        }
        // schema 的枚举也得有 chain（否则模型根本不会传它）。
        let all = defs(&[]);
        let at = names(&all)
            .iter()
            .position(|n| n == "PetControl")
            .expect("PetControl 必须在内置工具表里");
        let tool = &all[at];
        let actions = tool
            .pointer("/input_schema/properties/action/enum")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(actions.contains(&json!("chain")), "schema 枚举要含 chain：{actions:?}");
        // 非法 action 仍然拒，并且报错里点名合法值（含 chain）。
        let bad = pet_control(&json!({ "action": "wiggle", "name": "x" })).expect_err("未知 action 必须拒");
        assert!(bad.contains("chain"), "{bad}");
        assert!(pet_control(&json!({ "action": "chain" })).is_err(), "缺 name 必须拒");
    }
