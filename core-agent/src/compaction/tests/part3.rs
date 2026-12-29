// core-agent/src/compaction/tests/part3.rs
//
// 由 compaction/tests.rs `include!` 拼入 `mod tests`；不是独立模块。

    /// 工具调用在摘要输入里只留骨架（名字 + 截断的入参），空消息直接跳过。
    #[test]
    fn summary_input_skeletonises_tools_and_skips_empty_messages() {
        let long = "y".repeat(5_000);
        let msg = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"t1","name":"Cmd","input":{"command": long}},
            {"type":"tool_result","tool_use_id":"t1","content": long},
        ]});
        let rendered = render_one_message_for_summary(&msg);
        assert!(rendered.starts_with("assistant: [tool_use Cmd]"), "{rendered}");
        assert!(rendered.contains("[tool_result]"));
        assert!(
            rendered.chars().count()
                < RENDER_TOOL_INPUT_CHARS + RENDER_TOOL_RESULT_CHARS + 60,
            "工具入参 / 结果都必须截断，实际 {} 字",
            rendered.chars().count()
        );

        assert_eq!(render_one_message_for_summary(&json!({"role":"user","content":[]})), "");
        assert_eq!(render_one_message_for_summary(&json!({"role":"user"})), "");
    }



    /// 没有可丢 / 可瘦的内容时，`restore_after_compaction` 一条网络请求都不发、一条合成消息都不插。
    #[test]
    fn restore_does_nothing_when_nothing_was_dropped_or_elided() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-nop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut history = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
        let restored = restore_after_compaction(
            &cfg,
            &mut history,
            &[],
            &[],
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );
        assert_eq!(restored.added, 0, "无丢无瘦 ⇒ 不插合成消息、不发请求");
        assert!(restored.summary.is_empty());
        assert_eq!(restored.pointers_count, 0);
        assert_eq!(history.len(), 1, "不该改动历史");
        let _ = std::fs::remove_dir_all(&dir);
    }



    /// 内容太短时跳过 —— 不值得为一点点东西花一次调用（单轮成本上限的一道闸）。
    #[test]
    fn tiny_dropped_regions_are_not_summarised() {
        let cfg = cfg_for_tests();
        let small = vec![json!({"role":"assistant","content":[{"type":"text","text":"很短"}]})];
        assert!(
            summarize_dropped(&cfg, &small, &test_meta(), None).is_none(),
            "低于 SUMMARY_MIN_INPUT_CHARS 时不该调模型"
        );
    }

    /// 造一段「Force 档必然 drain 掉中段的结论 / 失败尝试 / 文件指针」的历史。
    fn history_with_droppable_conclusions() -> Vec<Value> {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"把 core-agent 的 parse_args 改对，文件在 src/main.rs"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Cmd","input":{"command":"cargo test --bins"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","is_error":true,"content":"error: cannot find macro parse_args_panics"}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("tail{i}")}]}));
        }
        history
    }



    /// **端到端（写入 + 检索 + 注入）**：触发一次真实压缩 ⇒ 索引出现条目（**失败那条带 `reason`**、
    /// 指针字段正确），压缩后检索命中并把结论块注入到可变层。
    ///
    /// 走**确定性路径**（dropped 不足 `SUMMARY_MIN_INPUT_CHARS` ⇒ 摘要调用被跳过、不联网）。
    #[test]
    fn compaction_writes_index_and_reinjects_conclusions() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut history = history_with_droppable_conclusions();
        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0, "Force 档必须真的丢了中段");

        let restored = restore_after_compaction(
            &cfg,
            &mut history,
            &out.dropped_msgs,
            &out.elided_msgs,
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );
        assert!(restored.added >= 1, "至少要把摘要 / 兜底清单钉回");

        let entries = conclusions::load(&dir, tools::MemoryScope::Global);
        let failed = entries
            .iter()
            .find(|e| e.status == conclusions::STATUS_FAILED)
            .expect("失败尝试必须进索引（不得删 —— Manus：保留纠错证据）");
        assert!(!failed.reason.is_empty(), "失败条目必须带 reason");
        assert!(
            failed.reason.contains("parse_args_panics"),
            "reason 应当是错误文本：{}",
            failed.reason
        );
        assert!(
            entries.iter().any(|e| e
                .refs
                .iter()
                .any(|r| r.kind == "command" && r.value.contains("cargo test"))),
            "失败的 Cmd 要留 command 指针"
        );

        // 检索 + 注入：历史里出现结论块（可变层，紧随摘要之后，不在 0 号位）。
        let injected = history
            .iter()
            .position(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(conclusions::INJECT_HEADER))
                    .unwrap_or(false)
            })
            .expect("压缩后必须检索并注入结论块");
        assert!(injected >= 1, "注入块不能在 0 号位（那是 head / 固定上下文块）");

        // ③ 指针回注（§待办 3-16 P1-7）：被丢区间里的**可重跑**调用要列出来，
        // 且排在结论索引之后（[摘要][结论][指针] 的固定顺序）。
        let pointers = history
            .iter()
            .position(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(ptrblock::HEADER))
                    .unwrap_or(false)
            })
            .expect("被丢区间含可重跑调用 ⇒ 必须回注指针块");
        assert!(pointers > injected, "指针块必须排在结论索引之后");
        let text = history[pointers]["content"][0]["text"].as_str().unwrap_or("");
        assert!(
            text.contains("Cmd cargo test --bins (re-runnable)"),
            "指针块要带上原命令：{text}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }



    /// **前缀不变量**：压缩 + 结论注入**只动可变层（history）** —— `system` 提示词（固定前缀）与
    /// 历史开头的固定上下文块逐字节不变（`code-standards.md` §规范 6 / `forbidden.md` §禁用 45）。
    #[test]
    fn compaction_and_injection_leave_the_fixed_prefix_untouched() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // 历史开头放一条固定上下文块（模拟 `context_block_message` 注入的那条）。
        let ctx = context_block_message(
            "# Background context (fixed for this session)\n- prefers tabs",
        )
        .unwrap();
        let mut history = vec![ctx.clone()];
        history.extend(history_with_droppable_conclusions());
        let system_before = SYSTEM_PROMPT.to_string();

        let out = compact_history(&mut history, Compact::Force, 0);
        let _ = restore_after_compaction(
            &cfg,
            &mut history,
            &out.dropped_msgs,
            &out.elided_msgs,
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );

        // ① `system` 提示词（真的固定前缀）逐字节不变 —— 本函数根本不接收它，这里把意图钉住。
        assert_eq!(SYSTEM_PROMPT, system_before);
        // ② 历史开头那条固定上下文块逐字节不变（压缩保留 head；注入块不占 0 号位）。
        assert_eq!(history[0], ctx, "history[0] 必须是原样的固定上下文块");
        // ③ 结论块是可变层里的**独立 user 消息**（带固定表头）。
        let injected = history
            .iter()
            .find(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(conclusions::INJECT_HEADER))
                    .unwrap_or(false)
            })
            .expect("结论块必须注入");
        assert_eq!(injected["role"].as_str(), Some("user"), "注入块是可变层的 user 文本消息");

        // ④ 语义分层（S0）的 `Drop` 档也走一遍：前缀不变量必须一样成立。
        //    造一段「噪声 ×3 → 用户诉求(L1) → 失败证据(L4) → 尾部」的历史，Drop 只丢噪声。
        let mut h2 = vec![ctx.clone()];
        for i in 0..3 {
            h2.push(json!({"role":"assistant","content":[{"type":"text","text":format!("noise{i}")}]}));
        }
        h2.push(json!({"role":"user","content":[{"type":"text","text":"继续修 parse_args"}]}));
        h2.push(json!({"role":"assistant","content":[
            {"type":"tool_use","id":"b9","name":"Cmd","input":{"command":"cargo test"}}
        ]}));
        h2.push(json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"b9","is_error":true,"content":"error: boom"}
        ]}));
        for i in 0..COMPACT_KEEP_TAIL {
            h2.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        let drop_out = compact_history(&mut h2, Compact::Drop, 0);
        assert!(drop_out.dropped > 0, "Drop 档应当丢掉了噪声");
        assert_eq!(SYSTEM_PROMPT, system_before);
        assert_eq!(h2[0], ctx, "Drop 档下 history[0] 仍必须是原样的固定上下文块");
        assert!(
            h2.iter().any(|m| m["content"][0]["is_error"].as_bool() == Some(true)),
            "Drop 档下失败证据（L4）仍在（前缀不变量与保证据同时成立）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }



    /// **零新增调用**：压缩时结构化的结论提取**复用摘要那一次调用** —— 同一份模型响应既产出钉回
    /// 历史的摘要，又产出进索引的结论；全程**只有一次** API 请求。
    #[test]
    fn structured_conclusions_reuse_the_single_summary_call() {
        let body = format!(
            "## Historical Task Snapshot\n继续改 parse_args\n\n{}\n\
             [{{\"status\":\"failed\",\"conclusion\":\"试了 cargo test 不行\",\"reason\":\"cannot find macro\",\"keywords\":[\"parse_args\"],\"refs\":[{{\"kind\":\"file\",\"value\":\"src/main.rs\"}}]}}]\n{}",
            conclusions::INDEX_BEGIN,
            conclusions::INDEX_END
        );
        let canned =
            json!({"content":[{"type":"text","text":body}],"usage":{"output_tokens":10}}).to_string();
        let (endpoint, rx) = start_stub_server(canned);
        let cfg = cfg_pointing_at(&endpoint);
        let dir = std::env::temp_dir().join(format!("lunac-concl-call-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // dropped 要够长（>= `SUMMARY_MIN_INPUT_CHARS`）才触发那一次调用。
        let dropped: Vec<Value> = (0..6)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(2_000))
                }]})
            })
            .collect();
        let mut history = vec![json!({"role":"user","content":[{"type":"text","text":"继续"}]})];

        let _ = restore_after_compaction(
            &cfg,
            &mut history,
            &dropped,
            &[],
            tools::MemoryScope::Global,
            1,
            &dir,
            None,
        );

        // ① 摘要钉回（来自这次调用）
        assert!(
            history
                .iter()
                .any(|m| m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.starts_with(SUMMARY_HEADER))
                    .unwrap_or(false)),
            "摘要必须钉回"
        );
        // ② 结构化结论落进索引 —— **同一份响应既产摘要又产结论 = 复用那一次调用**
        let entries = conclusions::load(&dir, tools::MemoryScope::Global);
        assert!(
            entries.iter().any(|e| e.status == conclusions::STATUS_FAILED
                && e.refs.iter().any(|r| r.value == "src/main.rs")),
            "结构化段必须进索引（否则模型侧结论提取没接上）"
        );
        // ③ 那一次请求确实发生（stub 只服务一次 ⇒ 它就是全部模型调用）
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok(), "必须发出且只发一次摘要请求");

        let _ = std::fs::remove_dir_all(&dir);
    }



    /// `set_history` 钉回压缩摘要（CMD-045）：插在下标 1（紧跟第一条用户消息之后），
    /// 且**重复恢复不得钉成多份**。
    ///
    /// 去重那条判据曾经写成 `message.to_string().contains(summary)` —— JSON 序列化把换行
    /// 转义成 `\n`，五段摘要永远匹配不上，每次恢复都多钉一条。这条测试盯的就是它。
    #[test]
    fn set_history_pins_the_compaction_summary_once() {
        let summary = "## Goal\n补 chat.db 快照\n## Relevant Files\n- chat_history.rs";
        let mut history = vec![
            normalize_history(vec![json!({"role":"user","content":"旧问题"})])
                .pop()
                .unwrap(),
        ];
        // 与分支里同款的判据 + 插入（抽成闭包，等价于跑两次 set_history）。
        let pin = |history: &mut Vec<Value>| {
            let already = history.iter().take(3).any(|m| {
                m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| {
                        blocks.iter().any(|b| {
                            b.get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|t| t.trim() == summary)
                        })
                    })
            });
            if !already {
                history.insert(
                    1.min(history.len()),
                    json!({ "role": "user", "content": [{ "type": "text", "text": summary }] }),
                );
            }
        };
        pin(&mut history);
        pin(&mut history);
        assert_eq!(history.len(), 2, "第二次恢复不该再钉一条：{history:?}");
        assert_eq!(history[1]["content"][0]["text"], summary);
    }



    /// 空历史手动压缩：必须发一条 elided/dropped 均为 0 的完整 context_compacted，
    /// 且**不得**被塞进 TRIMMED_MARKER 之类的合成消息（Force 档对空历史会做那件事）。
    #[test]
    fn manual_compact_on_empty_history_receipts_zero_without_pollution() {
        let cfg = cfg_for_tests();
        let mut history: Vec<Value> = Vec::new();
        let compacted = manual_compact(
            &cfg,
            &mut history,
            &std::env::temp_dir(),
            tools::MemoryScope::Global,
            None,
        );
        assert!(!compacted, "空历史不算压动过（不该触发记忆快照刷新）");
        assert!(history.is_empty(), "空历史不得被插进合成消息");
    }



    /// 无可压缩内容时的手动压缩：历史逐字节不变，但仍发 0/0 回执
    /// （CMD-045：事件现在是 `compaction_event`，压不动也发，且五段字段齐全）。
    #[test]
    fn manual_compact_receipts_zero_when_nothing_to_compress() {
        let cfg = cfg_for_tests();
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"hello"}]}),
        ];
        let before = history.clone();
        let compacted = manual_compact(
            &cfg,
            &mut history,
            &std::env::temp_dir(),
            tools::MemoryScope::Global,
            None,
        );
        assert!(!compacted, "没压动就不该触发记忆快照刷新");
        assert_eq!(history, before, "没有可压缩内容时历史必须逐字节不变");
        let ev = compaction_event(0, 0, None, &[], 0, None);
        assert_eq!(ev["type"], "system");
        assert_eq!(ev["subtype"], "context_compacted");
        assert_eq!(ev["elided"], 0);
        assert_eq!(ev["dropped"], 0);
        assert_eq!(ev["summary"], "");
        assert_eq!(ev["sections"], json!({}));
        assert_eq!(ev["pointersCount"], 0);
        assert!(
            ev.get("focus").is_none(),
            "没带关注点时必须**不写** focus 字段，前端据此区分「未提供」与「空字符串」"
        );
    }



    /// CMD-045：五段解析 —— 模型按 `SUMMARY_PROMPT` 回的五段必须被切进五个键。
    ///
    /// 判据是「一段都不能丢」：认不出的标题、开头的正文都并进 `goal`，
    /// 五段全空才返回空对象（前端据此退回整段渲染）。
    #[test]
    fn parse_compaction_sections_splits_all_five_headings() {
        let summary = "\
前言：这是一段压缩摘要。
## Goal
把 chat.db 里的压缩快照补回来
## Instructions
- 不要动 docs/gemini-command.md
- 提交前跑 flutter analyze
## Discoveries
`chat_history.rs` 的 trim_session 把未知字段整段丢了。
## Accomplished
已加 compaction 快照的保留逻辑。
剩下：Dart 侧回灌。
## Relevant Files
app-flutter/rust/src/chat_history.rs — 落盘裁剪
chat_panel.dart — 事件渲染";
        let sections = parse_compaction_sections(summary);
        assert_eq!(
            sections["goal"].as_str().unwrap_or("").lines().last(),
            Some("把 chat.db 里的压缩快照补回来"),
            "前言要并进 goal，不能丢"
        );
        assert!(
            sections["instructions"].as_str().unwrap_or("").contains("flutter analyze"),
            "instructions 必须保住用户约束原文"
        );
        assert!(sections["discoveries"].as_str().unwrap_or("").contains("trim_session"));
        let accomplished = sections["accomplished"].as_str().unwrap_or("");
        assert!(accomplished.contains("compaction") && accomplished.contains("剩下"));
        assert!(sections["relevantFiles"].as_str().unwrap_or("").contains("chat_panel.dart"));
    }



    /// 九段摘要（2026-12-01）：新增的推理摘要 / 失败尝试 / 下一步 / 覆盖范围
    /// 必须各自成段，不能被并进上一段。
    #[test]
    fn parse_compaction_sections_splits_all_nine_headings() {
        let summary = "\
## Goal
修好压缩链路
## Instructions
- 跑 cargo test
## Discoveries
软压缩在 70% 触发
## Reasoning digest
- 选择先摘要后丢弃，避免摘要只看到 elided
## Attempts and failures
- 直接回灌 thinking 会 400
## Accomplished
- 九段提示词已落地
## Relevant Files
core-agent/src/main.rs
## Open questions and next step
- 下一轮跑 E2E
## Coverage
- 已读 core-agent；app-flutter 未读";
        let sections = parse_compaction_sections(summary);
        assert_eq!(sections["goal"], "修好压缩链路");
        assert_eq!(sections["instructions"], "- 跑 cargo test");
        assert_eq!(sections["discoveries"], "软压缩在 70% 触发");
        assert!(sections["reasoningDigest"].as_str().unwrap_or("").contains("elided"));
        assert!(sections["attempts"].as_str().unwrap_or("").contains("400"));
        assert!(sections["accomplished"].as_str().unwrap_or("").contains("九段"));
        assert!(sections["relevantFiles"].as_str().unwrap_or("").contains("main.rs"));
        assert!(sections["nextStep"].as_str().unwrap_or("").contains("E2E"));
        assert!(sections["coverage"].as_str().unwrap_or("").contains("app-flutter"));
        assert_eq!(
            sections.as_object().map(|o| o.len()),
            Some(9),
            "九个标题都必须产出独立段"
        );
    }



    /// 旧四段标题（老会话里钉回历史的摘要就是这个形态）也要解析出来 ——
    /// 否则升级后老会话的压缩卡片会退化成整段铺开。
    #[test]
    fn parse_compaction_sections_accepts_legacy_four_section_headings() {
        let legacy = "\
## Historical Task Snapshot
改对 parse_args
## What Was Done
改了 src/main.rs
## Decisions And Constraints
跑 cargo test 再提交
## Pending
补单测";
        let sections = parse_compaction_sections(legacy);
        assert_eq!(sections["goal"], "改对 parse_args");
        assert_eq!(sections["accomplished"], "改了 src/main.rs\n补单测");
        assert_eq!(sections["instructions"], "跑 cargo test 再提交");
        assert!(sections.get("discoveries").is_none(), "没有对应段的标题不该凭空造段");
    }



    /// 认不出的 `##` 标题不许吃掉它后面的正文：并进上一段，正文一字不少。
    #[test]
    fn parse_compaction_sections_keeps_unknown_headings_inline() {
        let sections = parse_compaction_sections(
            "## Goal\nA\n## Next Steps\n先读 chat_history.rs\n## Relevant Files\n- x.rs",
        );
        let goal = sections["goal"].as_str().unwrap_or("");
        assert!(goal.starts_with('A'), "{goal}");
        assert!(goal.contains("## Next Steps"), "未知标题要原样保留：{goal}");
        assert!(goal.contains("先读 chat_history.rs"), "未知段的正文不能丢：{goal}");
        assert_eq!(sections["relevantFiles"], "- x.rs");
    }



    #[test]
    fn parse_compaction_sections_returns_empty_object_for_empty_summary() {
        assert_eq!(parse_compaction_sections(""), json!({}));
        assert_eq!(parse_compaction_sections("   \n  "), json!({}));
    }



    /// `/compact <关注点>` 的 focus 只改提示词的倾向段，**不改九段结构**。
    #[test]
    fn focus_is_appended_to_the_summary_prompt() {
        let with = summary_system_prompt(Some("滚动位置"));
        assert!(with.starts_with(SUMMARY_PROMPT), "九段提示词本身不能被替换");
        assert!(with.contains("滚动位置"), "关注点必须真的进提示词");
        assert!(with.contains("nine headings"), "仍要求九段结构");
        // 空 / 纯空白的 focus 等于没给（不能往提示词里塞一句空话）。
        let plain = format!("{SUMMARY_PROMPT}{}", summary_index_instruction());
        assert_eq!(summary_system_prompt(None), plain);
        assert_eq!(summary_system_prompt(Some("   ")), plain);
    }



    /// 兜底清单（模型摘要失败 / 关闭时那条路）也必须是五段形态 —— 前端只认这一套。
    #[test]
    fn fallback_digest_emits_the_five_sections() {
        let dropped = vec![
            json!({"role":"user","content":[{"type":"text","text":"先读 chat_history.rs"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a1","name":"Read","input":{}},
                {"type":"text","text":"读完了"},
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"a1","content":"fn trim_session(..)"},
                {"type":"text","text":"再改 chat_panel.dart"},
            ]}),
        ];
        let digest = fallback_digest_of_dropped(&dropped);
        let sections = parse_compaction_sections(&digest);
        assert_eq!(
            sections["goal"].as_str().unwrap_or("").lines().next(),
            Some("再改 chat_panel.dart"),
            "最新那条用户消息 = 当前任务（latest wins）"
        );
        assert!(sections.get("instructions").is_some(), "五段必须齐全，缺的写 (none)");
        assert!(sections.get("discoveries").is_some());
        assert!(sections.get("accomplished").is_some());
        let files = sections["relevantFiles"].as_str().unwrap_or("");
        assert!(files.contains("Read"), "用过的工具要列出来供重跑：{files}");
        assert!(digest.contains("先读 chat_history.rs"), "更早的提问也要留：{digest}");
    }



    /// 压缩事件必须带全前端要的那几样（CMD-045）。
    #[test]
    fn compaction_event_carries_the_full_payload() {
        let summary = "## Goal\n补 chat.db 快照\n## Relevant Files\n- chat_history.rs";
        let event = compaction_event(3, 7, Some(summary), &["结论一".to_string()], 2, None);
        assert_eq!(event["type"], "system");
        assert_eq!(event["subtype"], "context_compacted");
        assert_eq!(event["elided"], 3);
        assert_eq!(event["dropped"], 7);
        assert_eq!(event["summary"], summary);
        assert_eq!(event["sections"]["goal"], "补 chat.db 快照");
        assert_eq!(event["conclusions"][0], "结论一");
        assert_eq!(event["pointersCount"], 2);
        assert!(event["compactedAtMs"].as_i64().unwrap_or(0) > 0, "时间戳要真实");
    }



    /// `focus` 只在**非空**时进事件；`None` 与全空白都必须省略该字段（CMD-045R）。
    #[test]
    fn compaction_event_carries_focus_only_when_provided() {
        let with_focus = compaction_event(
            1,
            2,
            Some("## Goal\n只补日志"),
            &[],
            0,
            Some("  只补日志  "),
        );
        assert_eq!(
            with_focus["focus"], "只补日志",
            "带关注点时写 trim 后的原文"
        );
        for empty in [None, Some(""), Some("   ")] {
            let event = compaction_event(0, 0, None, &[], 0, empty);
            assert!(
                event.get("focus").is_none(),
                "focus={empty:?} 时不得写 focus 字段"
            );
        }
    }



    /// CMD-071：trace 索引行必须是 `[T<start>-T<end>] <title> | #<tag>` 形状，且一段
    /// 用户请求对应一行、标签来自该段用过的工具。
    #[test]
    fn trace_index_lines_use_the_documented_shape() {
        let dropped = vec![
            json!({"role":"user","content":[{"type":"text","text":"修复登录接口"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Read","input":{}},
                {"type":"tool_use","id":"t2","name":"Edit","input":{}},
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"改好了"}]}),
            json!({"role":"user","content":[{"type":"text","text":"再补一个测试"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t3","name":"Write","input":{}},
            ]}),
        ];
        let lines = trace_index_lines(&dropped);
        assert_eq!(lines.len(), 2, "每段用户请求一行: {lines:?}");
        assert!(lines[0].starts_with("[T1-T2] 修复登录接口"), "{:?}", lines[0]);
        assert!(lines[0].contains("| #Read #Edit"), "{:?}", lines[0]);
        assert!(lines[1].starts_with("[T3-T3] 再补一个测试"), "{:?}", lines[1]);
        assert!(lines[1].contains("| #Write"), "{:?}", lines[1]);
        // 已有模型 trace 段时不得重复追加。
        let once = with_trace_index("## Goal\nx\n\n## Trace index\n[T1-T1] y".into(), &dropped);
        assert_eq!(once.matches(TRACE_INDEX_HEADER).count(), 1);
        // 没有用户请求（纯合成消息）⇒ 不生成 trace 索引。
        assert!(trace_index_lines(&[json!({"role":"user","content":[{"type":"text","text":"[summary of earlier conversation]"}]})]).is_empty());
    }

    /// S2-P2：压缩历史里的 Read / ReadSymbol / CodeOutline 记录必须留下
    /// `file::symbol [Lstart-Lend]` / `file [Lstart-Lend]` 锚点，且小节幂等。
    #[test]
    fn code_anchors_keep_read_symbol_line_spans() {
        let dropped = vec![
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"src/audio.rs","offset":10,"limit":20}},
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"r1","content":"10\tfn a() {}\n11\t}\n12\tfn b() {}"},
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"r2","name":"ReadSymbol","input":{"path":"src/audio.rs","symbol":"recover"}},
                {"type":"tool_use","id":"r3","name":"CodeOutline","input":{"path":"src/win.ts"}},
                {"type":"tool_use","id":"r4","name":"Read","input":{"file_path":"src/bad.rs"}},
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"r2","content":"fn recover [L40-L55] src/audio.rs\n40\tfn recover() {}"},
                {"type":"tool_result","tool_use_id":"r3","content":"fn step [L3-L9] sig\nclass Win [L11-L30] sig"},
                {"type":"tool_result","tool_use_id":"r4","is_error":true,"content":"No such file"},
            ]}),
        ];
        let anchors = read_code_anchors(&dropped);
        assert!(
            anchors.contains(&"src/audio.rs [L10-L12]".to_string()),
            "{anchors:?}"
        );
        assert!(
            anchors.contains(&"src/audio.rs::recover [L40-L55]".to_string()),
            "{anchors:?}"
        );
        assert!(
            anchors.contains(&"src/win.ts [L3-L30]".to_string()),
            "{anchors:?}"
        );
        assert!(
            !anchors.iter().any(|a| a.contains("bad.rs")),
            "失败结果不得成锚点: {anchors:?}"
        );

        let summary = with_code_anchors("## Goal\n修复音频".to_string(), &dropped);
        assert!(summary.contains(CODE_ANCHOR_HEADER), "{summary}");
        assert!(
            summary.contains("src/audio.rs::recover [L40-L55]"),
            "{summary}"
        );
        assert!(summary.contains("勿重复重读"), "{summary}");
        // 幂等：已有小节不再追加。
        let again = with_code_anchors(summary.clone(), &dropped);
        assert_eq!(again.matches(CODE_ANCHOR_HEADER).count(), 1);
        // 没有代码探查 ⇒ 不写空小节。
        assert_eq!(with_code_anchors("## Goal\nx".into(), &[]), "## Goal\nx");
    }



    /// 结构化摘要提示词必须包含 reasoning / failures / coverage，而不只是五个旧段。
    #[test]
    fn compaction_summary_prompt_covers_reasoning_and_coverage() {
        let prompt = summary_system_prompt(None);
        for heading in [
            "## Goal",
            "## Instructions",
            "## Discoveries",
            "## Reasoning digest",
            "## Attempts and failures",
            "## Accomplished",
            "## Relevant Files",
            "## Open questions and next step",
            "## Coverage",
        ] {
            assert!(prompt.contains(heading), "摘要提示词缺少 {heading}");
        }
    }



    /// 2026-12-05 一手实测回归（死锁陷阱 #1）：
    /// 多轮会话早期存在第 2 条用户消息（L1）与早期工具报错（L4 `is_error=true`）时，
    /// `droppable_summary_window` 与 `Compact::Summarize` 绝不能被钉死在「可丢 1 条」！
    #[test]
    fn summarize_does_not_deadlock_on_early_l1_user_or_l4_error() {
        let mut history: Vec<Value> = vec![
            json!({"role":"user","content":[{"type":"text","text":"初始任务 CMD-129"}]}),
            json!({"role":"assistant","content":[{"type":"tool_use","id":"e1","name":"PowerShell","input":{"command":"broken"}}]}),
            // 早期 L4 失败证据（原本会立刻钉死 layer_aware_drop_cut！）
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"e1","is_error":true,"content":"error 448: untrusted mount point"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"遇到挂载点报错，继续尝试"}]}),
            // 早期第 2 条用户消息（L1，原本同样会钉死 layer_aware_drop_cut！）
            json!({"role":"user","content":[{"type":"text","text":"请不要删除产出条，只删除 Review"}]}),
        ];
        for i in 0..18 {
            let id = format!("t{i}");
            history.push(json!({"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Read","input":{"path":format!("src/f{i}.rs")}}]}));
            history.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"x".repeat(400)}]}));
        }

        let (droppable, chars) = droppable_summary_window(&history);
        assert!(
            droppable >= 25,
            "多轮含 L1/L4 历史必须能整段折叠，不能被钉死在 1 条，实际 droppable={droppable}"
        );
        assert!(chars >= SUMMARY_MIN_INPUT_CHARS, "rendered chars={chars}");

        let out = compact_history(&mut history, Compact::Summarize, 115_000);
        assert!(
            out.dropped >= 25,
            "Summarize 必须真正排空前段历史让水位回落，实际 dropped={}",
            out.dropped
        );
        // 验证早期 L4 报错仍在 dropped_msgs 中（供摘要与 conclusions 抽取，证据不丢失）
        assert!(
            out.dropped_msgs.iter().any(|m| m.to_string().contains("untrusted mount point")),
            "被折叠的 L4 失败证据必须交给摘要/结论抽取层"
        );
        // 验证尾部保持精瘦，水位一步跌回低位
        assert!(history.len() <= COMPACT_KEEP_TAIL + 4, "after len={}", history.len());
    }



    /// 2026-12-05 一手实测回归（死循环陷阱 #2）：
    /// 对应 `[171..184]` 连续 14 轮命中同一个 `untrusted mount point` 报错：
    /// 第 3 轮触发切换策略提示，第 6 轮触发交还控制权，中间成功一轮立刻清零。
    #[test]
    fn same_error_loop_breaks_at_3_and_handbacks_at_6() {
        let mut fp: Option<String> = None;
        let mut streak: usize = 0;

        let err_r1 = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a1","is_error":true,"content":"Error 448 at 19:52:01: untrusted mount point (.plugin_symlinks)"}]})];
        let err_r2 = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a2","is_error":true,"content":"Error 448 at 19:52:19: untrusted mount point (.plugin_symlinks)"}]})];

        let f1 = extract_last_error_fingerprint(&err_r1);
        let f2 = extract_last_error_fingerprint(&err_r2);
        assert!(f1.is_some());
        assert_eq!(f1, f2, "去掉时间戳/数字后同类报错必须归一化到同一指纹");

        let mut actions = Vec::new();
        for _ in 0..6 {
            let (nfp, ns, act) = same_error_loop_progress(fp.as_deref(), streak, f1.as_deref());
            fp = nfp;
            streak = ns;
            actions.push(act);
        }
        assert_eq!(
            actions,
            vec![
                SameErrorAction::None,
                SameErrorAction::None,
                SameErrorAction::PivotHint,
                SameErrorAction::None,
                SameErrorAction::None,
                SameErrorAction::Handback,
            ]
        );

        // 成功一轮（无报错）立刻清零
        let (nfp, ns, act) = same_error_loop_progress(fp.as_deref(), streak, None);
        assert!(nfp.is_none());
        assert_eq!(ns, 0);
        assert_eq!(act, SameErrorAction::None);
    }

    // ── Batch 24 · M1 #1：滚动折叠 `fold_stale_tool_results` ──────────────

    /// 造一条 `tool_result` 的 user 消息（Anthropic 线格式）。
    fn fold_tr_msg(id: &str, body: &str, is_error: bool) -> Value {
        let mut blk = json!({"type":"tool_result","tool_use_id":id,"content":body});
        if is_error {
            blk["is_error"] = json!(true);
        }
        json!({"role":"user","content":[blk]})
    }

    /// 造一条配对的 assistant `tool_use` 消息。
    fn fold_tu_msg(id: &str, name: &str) -> Value {
        json!({"role":"assistant","content":[{"type":"tool_use","id":id,"name":name,"input":{}}]})
    }



    #[test]
    fn fold_stale_tool_results_recent_messages_untouched() {
        // 10 条 = 5 轮；keep_recent=6 ⇒ 只有前 4 条（= 前 2 轮）允许被折。
        let big = format!("first line\n{}", "x".repeat(5_000));
        let mut h: Vec<Value> = Vec::new();
        for i in 0..3 {
            h.push(fold_tu_msg(&format!("u{i}"), "Read"));
            h.push(fold_tr_msg(&format!("u{i}"), &big, false));
        }
        // 尾部 4 条（2 轮）再压 2 条凑满 10 条 —— 它们必须一字不改。
        for i in 3..5 {
            h.push(fold_tu_msg(&format!("u{i}"), "Read"));
            h.push(fold_tr_msg(&format!("u{i}"), &big, false));
        }
        assert_eq!(h.len(), 10);
        let tail_before: Vec<Value> = h[4..].to_vec();

        let n = fold_stale_tool_results(&mut h, 6, 2_000);
        // 前 4 条里恰好 2 个 tool_result 被折。
        assert_eq!(n, 2);
        assert_eq!(h.len(), 10, "折叠绝不增删消息（保配对）");
        assert_eq!(h[4..].to_vec(), tail_before, "最近 keep_recent 条一字不动");
        // 折叠后每条旧 tool_result 都变一行指针。
        let folded = h[1]["content"][0]["content"].as_str().unwrap();
        assert!(folded.starts_with(FOLD_PREFIX));
        assert!(!folded.contains('\n'), "折叠后必须是单行");
        assert!(folded.contains("first line"));
    }



    #[test]
    fn fold_stale_tool_results_error_untouched() {
        let big = format!("boom\n{}", "e".repeat(5_000));
        let mut h = vec![
            fold_tu_msg("e1", "Cmd"),
            fold_tr_msg("e1", &big, true),
            fold_tu_msg("u2", "Read"),
            fold_tr_msg("u2", &big, false),
            fold_tu_msg("u3", "Read"),
            fold_tr_msg("u3", "ok", false),
        ];
        let n = fold_stale_tool_results(&mut h, 2, 2_000);
        assert_eq!(n, 1, "只有非错误的大块被折");
        assert_eq!(
            h[1]["content"][0]["content"].as_str().unwrap(),
            big.as_str(),
            "is_error 的失败证据永不折叠"
        );
        assert!(h[3]["content"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with(FOLD_PREFIX));
        // 短文本不动。
        assert_eq!(h[5]["content"][0]["content"].as_str().unwrap(), "ok");
    }



    #[test]
    fn fold_stale_tool_results_keeps_tool_use_id() {
        let big = "  Lorem ipsum dolor\n".to_string() + &"y".repeat(4_000);
        let mut h = vec![
            fold_tu_msg("toolu_abc", "Read"),
            fold_tr_msg("toolu_abc", &big, false),
            fold_tu_msg("toolu_tail", "Read"),
            fold_tr_msg("toolu_tail", "tiny", false),
        ];
        let n = fold_stale_tool_results(&mut h, 2, 2_000);
        assert_eq!(n, 1);
        let blk = &h[1]["content"][0];
        assert_eq!(blk["tool_use_id"].as_str(), Some("toolu_abc"), "配对 id 保留");
        assert_eq!(blk["type"].as_str(), Some("tool_result"));
        let pointer = blk["content"].as_str().unwrap();
        assert_eq!(
            pointer,
            format!(
                "[folded old tool result ({} chars): Lorem ipsum dolor]",
                big.chars().count()
            )
        );
        // 指针长度受控（首行预览 <= 120 字符）。
        assert!(pointer.chars().count() < 200);
    }



    #[test]
    fn fold_stale_tool_results_is_idempotent() {
        let big = "header\n".to_string() + &"z".repeat(4_000);
        let mut h = vec![
            fold_tu_msg("a", "Read"),
            fold_tr_msg("a", &big, false),
            fold_tu_msg("b", "Read"),
            fold_tr_msg("b", &big, false),
        ];
        let first = fold_stale_tool_results(&mut h, 0, 2_000);
        assert_eq!(first, 2);
        let snapshot = h.clone();
        let second = fold_stale_tool_results(&mut h, 0, 2_000);
        assert_eq!(second, 0, "已折叠的不得再折");
        assert_eq!(h, snapshot, "第二次调用必须零改动");
    }



    /// Batch 1：旧 `Read` 结果的折叠摘要必须带「文件路径 + 行号区间」，
    /// 否则模型不知道被折掉的是哪一段 ⇒ 反复重读同一文件（59 轮死亡螺旋）。
    #[test]
    fn fold_stale_read_result_keeps_path_and_line_span() {
        let body: String = (300..500)
            .map(|n| format!("{n}\tconst line_{n} = {n};"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut h = vec![
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"tu_read","name":"Read",
                "input":{"file_path":"src/petWindow.ts","offset":300,"limit":200}
            }]}),
            fold_tr_msg("tu_read", &body, false),
            fold_tu_msg("tu_tail", "Read"),
            fold_tr_msg("tu_tail", "tiny", false),
        ];
        let n = fold_stale_tool_results(&mut h, 2, 2_000);
        assert_eq!(n, 1);
        let pointer = h[1]["content"][0]["content"].as_str().unwrap();
        assert!(pointer.starts_with(FOLD_PREFIX), "仍是一行指针：{pointer}");
        assert!(pointer.contains("src/petWindow.ts"), "必须保留文件路径：{pointer}");
        assert!(pointer.contains("#L300-499"), "必须保留行号区间：{pointer}");
        assert!(pointer.contains("offset/limit"), "必须给出窄行段重读指引：{pointer}");
        assert!(!pointer.contains('\n'), "折叠后必须是单行");
        // 幂等：已折叠的不再折。
        let snapshot = h.clone();
        assert_eq!(fold_stale_tool_results(&mut h, 2, 2_000), 0);
        assert_eq!(h, snapshot);
    }



    /// Batch 1：尾部保留条数从 12 提到 24（≈ 12 轮），别把刚读过的原文提前折掉。
    #[test]
    fn fold_keep_recent_msgs_is_24() {
        assert_eq!(FOLD_KEEP_RECENT_MSGS, 24);
        assert!(FOLD_KEEP_RECENT_MSGS >= 24, "至少保护最近 12 轮读取结果");
    }
