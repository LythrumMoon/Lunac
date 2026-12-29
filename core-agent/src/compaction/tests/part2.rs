// core-agent/src/compaction/tests/part2.rs
//
// 由 compaction/tests.rs `include!` 拼入 `mod tests`；不是独立模块。

    /// 语义分层（S0，第 2 步）：`Drop` **优先丢 L6 噪声、保 L4 失败证据**。
    ///
    /// 造法：head 用户诉求 → 两条噪声 → 一次 `is_error` 的失败尝试 → 尾部。
    /// 若不按层丢，`natural_cut` 会把失败证据一起丢掉；按层丢则边界收缩到失败证据之前。
    #[test]
    fn drop_prefers_noise_over_failed_evidence() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n1"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n2"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Cmd","input":{"command":"cargo test"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","is_error":true,"content":"error: boom"}
            ]}),
            json!({"role":"assistant","content":[{"type":"text","text":"继续"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        // len = 14；natural_cut = 14 - 8 = 6（> 失败证据所在的下标 4）
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(out.dropped > 0, "前面的噪声应当被丢掉：{}", out.dropped);
        assert!(
            history.iter().any(|m| m["content"][0]["is_error"].as_bool() == Some(true)),
            "失败证据（L4）必须留在 history 里，不因体积丢弃"
        );
        assert!(
            !history.iter().any(|m| m["content"][0]["text"].as_str() == Some("n1"))
                && !history.iter().any(|m| m["content"][0]["text"].as_str() == Some("n2")),
            "前面的噪声（L6）应当已被丢掉"
        );
    }



    /// 语义分层（S0）：**L4 不因体积消失** —— 失败证据躺在深处、`natural_cut` 越过它时，
    /// `Drop` 档必须把边界收缩到它之前（保留在 history）。
    #[test]
    fn failed_evidence_survives_compaction() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"把 parse_args 改对"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"先看看"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Cmd","input":{"command":"cargo test --bins"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","is_error":true,
                 "content":"error: cannot find macro parse_args_panics"}
            ]}),
        ];
        // 后面垫足够多的噪声，使 natural_cut 落在失败证据之后（下标 3）。
        for i in 0..(COMPACT_KEEP_TAIL + 4) {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        // len = 16；natural_cut = 8（越过失败证据）
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(
            history.iter().any(|m| m["content"][0]["is_error"].as_bool() == Some(true)),
            "L4 不因体积消失：必须保留在 history（或进摘要 / 索引）"
        );
        assert!(out.dropped > 0, "其余噪声仍应被丢弃：{}", out.dropped);
    }



    /// 语义分层（S0）：**用户诉求（L1）不被丢** —— head 那条 + 中段那条都要活过 `Drop`。
    #[test]
    fn pinned_user_request_survives() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"原始诉求：修渲染层"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n1"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n2"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"n3"}]}),
            json!({"role":"user","content":[{"type":"text","text":"第二个诉求：别动 docs"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        // len = 13；natural_cut = 5（包含中段用户诉求）
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(out.dropped > 0, "前面的噪声应当被丢");
        assert_eq!(
            history[0]["content"][0]["text"].as_str(),
            Some("原始诉求：修渲染层"),
            "head 用户诉求必须保留在 0 号位"
        );
        assert!(
            history
                .iter()
                .any(|m| m["content"][0]["text"].as_str() == Some("第二个诉求：别动 docs")),
            "中段用户诉求（L1）也不因体积丢弃"
        );
    }



    /// 语义分层（S0）：**配对完整** —— 边界恰好落在 `tool_result` 上时必须退到安全的配对边界，
    /// 被丢段不会产生「`tool_result` 无对应 `tool_use`」的孤儿。
    #[test]
    fn drop_does_not_orphan_tool_results() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a1","name":"Read","input":{"file_path":"a"}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a1","content":"A"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a2","name":"Read","input":{"file_path":"b"}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a2","content":"B"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a3","name":"Read","input":{"file_path":"c"}}
            ]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a3","content":"C"}]}),
        ];
        for i in 0..(COMPACT_KEEP_TAIL - 3) {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        // len = 12；natural_cut = 12 - 8 = 4，正好指向 a2 的 tool_result（配对边界用例）
        let mut h = history.clone();
        let out = compact_history(&mut h, Compact::Drop, 100_000);
        assert!(out.dropped > 0, "这个用例必须真的丢过东西，否则没测到配对");
        // 配对完整：history 里任何 tool_result 都必须有对应的 tool_use。
        let uses: std::collections::HashSet<String> = h
            .iter()
            .filter_map(|m| m.get("content").and_then(Value::as_array))
            .flatten()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            .filter_map(|b| b.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        for m in &h {
            let Some(blocks) = m.get("content").and_then(Value::as_array) else {
                continue;
            };
            for b in blocks {
                if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                assert!(uses.contains(id), "tool_result {id} 成了孤儿（无配对 tool_use）");
            }
        }
    }



    /// 白名单是**闭集**：认不出名字的（`None`）一律不瘦 —— 分不清就按「不可重现」处理。
    #[test]
    fn elidable_tool_whitelist_is_closed() {
        for ok in ["Read", "Grep", "Glob", "Cmd", "PowerShell", "WebFetch", "WebSearch"] {
            assert!(elidable_tool(Some(ok)), "{ok} 可重现，应当可瘦");
        }
        for no in ["Agent", "Skill", "TodoWrite", "Remember", "SessionSearch", "mcp__x__y"] {
            assert!(!elidable_tool(Some(no)), "{no} 不可重现，绝不许瘦");
        }
        assert!(!elidable_tool(None), "认不出工具名 ⇒ 保守不瘦");
    }



    /// append-only（P6 全量形态）：折算后不会撞预算 ⇒ **一条消息都不丢**，只把大块换成指针。
    #[test]
    fn append_only_keeps_every_message_when_elision_is_enough() {
        let (mut history, big) = history_for_elide_tool("Read", 30_000, 1_000);
        let len_before = history.len();
        let out = compact_history(&mut history, Compact::AppendOnly, 120_000);
        assert_eq!(out.elided, 1, "可重现大块应被换成指针");
        assert_eq!(out.dropped, 0, "折算后仍有余量 ⇒ 不丢消息");
        assert_eq!(history.len(), len_before, "append-only 不改变消息条数");
        assert_ne!(history[2]["content"][0]["content"], big);
    }



    /// append-only：折算后**仍会撞预算** ⇒ 回落到今天的 `Drop`（层感知 + 护栏都照旧）。
    #[test]
    fn append_only_falls_back_to_drop_when_the_estimate_still_overflows() {
        let (mut history, _) = history_for_elide_tool("Read", 30_000, 1_000);
        let len_before = history.len();
        let out = compact_history(&mut history, Compact::AppendOnly, 5_000_000);
        assert_eq!(out.elided, 1, "回落之前仍先把能瘦的瘦掉");
        assert!(out.dropped > 0, "折算后仍超预算必须丢整条（否则下一请求直接 400）");
        assert!(history.len() < len_before);
    }



    /// append-only 与 `Elide` 的关键差别：**尾部也瘦**（只保最近 2 条）。
    /// 大块落在 `len-3` ⇒ `Elide`（保 8 条）不碰它，append-only 会瘦它。
    #[test]
    fn append_only_elides_inside_the_normal_keep_tail() {
        let big = json!("z".repeat(30_000));
        let build = || {
            let mut h = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
            for i in 0..6 {
                h.push(json!({"role":"assistant","content":[{"type":"text","text":format!("n{i}")}]}));
            }
            h.push(json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"f.txt"}}
            ]}));
            h.push(json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":big.clone()}
            ]}));
            for i in 0..2 {
                h.push(json!({"role":"assistant","content":[{"type":"text","text":format!("d{i}")}]}));
            }
            // len = 11；大块在下标 8 = len-3（在 `Elide` 的保留尾部内、在 append-only 的 2 条外）
            h
        };
        let mut plain = build();
        let out = compact_history(&mut plain, Compact::Elide, 100_000);
        assert_eq!(out.elided, 0, "Elide 保最近 8 条 ⇒ 不碰尾部的大块");
        assert_eq!(plain[8]["content"][0]["content"], big);

        let mut append = build();
        let out = compact_history(&mut append, Compact::AppendOnly, 100_000);
        assert_eq!(out.elided, 1, "append-only 只保最近 2 条 ⇒ 尾部的大块也换成指针");
        assert_ne!(append[8]["content"][0]["content"], big);
        assert_eq!(out.dropped, 0);
    }



    /// append-only 的回落判据是**保守**的：体积未知（`measured == 0`）⇒ 直接回落；
    /// 折算用 4 字符 ≈ 1 token（估少不估多）。
    #[test]
    fn append_only_must_drop_is_conservative() {
        assert!(append_only_must_drop(0, 400_000), "体积未知 ⇒ 回落，不拿 400 赌");
        assert!(!append_only_must_drop(100_000, 0), "100k < 128k ⇒ 不回落");
        assert!(append_only_must_drop(200_000, 0), "200k ≥ 128k ⇒ 必须回落");
        // 省 40 万字 ≈ 10 万 token（4 字/token）⇒ 200k - 100k = 100k < 128k ⇒ 不回落。
        assert!(!append_only_must_drop(200_000, 400_000));
    }



    /// 语义分层（S0）：`classify_message_layer` 是**确定性纯函数**，六层各一例。
    #[test]
    fn layer_classification_covers_every_layer() {
        // L1：用户非合成文本 = 诉求 / 任务目标（保原文）
        let l1 = json!({"role":"user","content":[{"type":"text","text":"帮我把 parse_args 改对"}]});
        assert_eq!(classify_message_layer(&l1, None), Layer::L1);
        // 合成消息（以 `[` 开头）不算「用户的话」⇒ 落 L6
        let synthetic = json!({"role":"user","content":[{"type":"text","text":"[summary of earlier]"}]});
        assert_eq!(classify_message_layer(&synthetic, None), Layer::L6);

        // L2：assistant 的工具调用（工作结论 / 决策）
        let l2 = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"a","name":"Read","input":{"file_path":"x"}}
        ]});
        assert_eq!(classify_message_layer(&l2, Some("Read")), Layer::L2);

        // L3：TodoWrite 的未决待办
        let l3 = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"t","name":"TodoWrite","input":{"todos":[]}}
        ]});
        assert_eq!(classify_message_layer(&l3, Some("TodoWrite")), Layer::L3);

        // L3：TaskPhase 的阶段标题 / 小总结（2026-11-21，长跑里最容易被压缩掉）
        let l3_phase = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"p","name":"TaskPhase","input":{"state":"done","summary":"ok"}}
        ]});
        assert_eq!(
            classify_message_layer(&l3_phase, Some("TaskPhase")),
            Layer::L3
        );

        // L4：`is_error` 的失败证据 —— 即使工具本身可重取（Cmd）也判 L4，**不是** L5
        let l4 = json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"b","is_error":true,"content":"error: boom"}
        ]});
        assert_eq!(classify_message_layer(&l4, Some("Cmd")), Layer::L4);

        // L5：可重取工具的结果（重跑即得）
        let l5 = json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"r","content":"file body"}
        ]});
        assert_eq!(classify_message_layer(&l5, Some("Read")), Layer::L5);
        // 不可重取（Agent / MCP）的结果**不是** L5（照旧不可瘦身）
        assert_eq!(classify_message_layer(&l5, Some("Agent")), Layer::L6);

        // L6：assistant 纯文本 = 纯过程性噪声
        let l6 = json!({"role":"assistant","content":[{"type":"text","text":"好的，我来处理"}]});
        assert_eq!(classify_message_layer(&l6, None), Layer::L6);
    }



    /// 冷缓存档（2026-10-01）：缓存已过期 ⇒ **不走成本模型**，净亏也照瘦；
    /// 但「永不丢整条消息」这条纪律与 `Elide` 一致。
    #[test]
    fn cold_elide_ignores_the_cost_model_and_never_drops() {
        // 与 `elide_is_skipped_when_it_costs_more_than_it_saves` **同一组数据**
        // （省 3000 / 废 2.4 万）：热档判「省小废大」不动手，冷档必须动手 ——
        // 差别只该来自「端点那份缓存还在不在」，不该来自别的地方。
        let (mut history, _) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 0, "热档：省小废大 ⇒ 一个字都不动");

        let (mut history, big) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 1, "冷档：缓存本来就过期了，Δ 的代价是 0 ⇒ 照瘦");
        assert_eq!(out.dropped, 0, "冷档同样永不丢整条消息");
        let text = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(text.starts_with("[已折叠]"), "冷档的定位串形状与热档一致：{text}");
        assert_ne!(history[2]["content"][0]["content"], big);
    }



    /// 判据本体是纯函数：**位置**决定收益（σ）与代价（Δ），钉死四种局面。
    #[test]
    fn worthwhile_elisions_decides_by_positions() {
        let text = |s: &str| json!({"role":"user","content":[{"type":"text","text":s}]});
        let tool = |n: usize| {
            json!({"role":"user","content":[{"type":"tool_result","content":"x".repeat(n)}]})
        };

        // ① 没有候选 → 什么都不做
        let p = worthwhile_elisions(&[text("hi")], &[]);
        assert!(p.picked.is_empty() && p.sigma == 0 && p.delta == 0 && p.net == 0);

        // ② 单候选、后面拖着一大段非候选 ⇒ 净亏：否决，但把数字带出来供日志
        let h = vec![text("hi"), tool(3_000), text(&"z".repeat(50_000))];
        let p = worthwhile_elisions(&h, &[(1, 0, 3_000)]);
        assert!(p.net < 0, "省 3000 废 5 万 ⇒ 净亏：{}", p.net);
        assert!(p.picked.is_empty(), "净亏时不许挑出任何一段");
        assert_eq!(p.sigma, 3_000);
        assert!(p.delta > 50_000, "Δ 要把后缀里那段非候选也算进去：{}", p.delta);

        // ③ 后缀里两条候选：最好的 k 在最靠前 ⇒ k 之后**全瘦**，σ 是后缀候选之和
        let h = vec![text("hi"), tool(3_000), tool(30_000)];
        let p = worthwhile_elisions(&h, &[(1, 0, 3_000), (2, 0, 30_000)]);
        assert!(p.net > 0);
        assert_eq!(p.sigma, 33_000);
        assert_eq!(p.picked.len(), 2);

        // ④ 两条候选中间夹一大段非候选 ⇒ 最优的 k 落在**后面**那条
        let h = vec![text("hi"), tool(3_000), text(&"z".repeat(200_000)), tool(30_000)];
        let p = worthwhile_elisions(&h, &[(1, 0, 3_000), (3, 0, 30_000)]);
        assert_eq!(p.picked, vec![(3, 0, 30_000)], "只挑净收益最大的那一段");
        assert_eq!(p.sigma, 30_000);
        assert!(p.net > 0);
    }



    /// backlog §8.3：丢弃历史时，「当前任务清单」必须活下来（否则模型会跑偏）。
    #[test]
    fn task_snapshot_survives_a_drop() {
        // 历史：用户提问（head，丢弃逻辑刻意保留它）→ TodoWrite → 它的 tool_result → 一堆后续消息。
        // 后续消息要够多，保证 drop 区间 [head, cut) 覆盖到 TodoWrite 那两条。
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"TodoWrite",
                "input":{"todos":[
                    {"content":"改 build-release.ps1","status":"completed","activeForm":"改脚本"},
                    {"content":"继续 docs 未完成任务","status":"in_progress","activeForm":"做任务"}
                ]}
            }]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }

        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0, "Force 档必须真的丢了消息，否则这个用例没测到东西");
        assert!(
            !history.iter().any(has_todo_write),
            "原始 TodoWrite 消息应当已被丢弃 —— 快照是唯一的幸存者"
        );

        let snap = history
            .iter()
            .find(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .map(|t| t.contains(TASK_SNAPSHOT_HEADER))
                    .unwrap_or(false)
            })
            .expect("应当把任务快照钉回历史");
        assert_eq!(snap["role"].as_str(), Some("user"), "快照必须是 user 文本消息（配对结构无关）");
        let text = snap["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("继续 docs 未完成任务"), "快照要带上清单内容：{text}");
        assert!(text.contains("[in_progress]"), "快照要保留状态：{text}");
        assert!(text.contains("[completed]"), "快照要保留状态：{text}");

        // 位置：0 号位仍是那次提问（head 的语义不能被抢走）；快照并进同一条消息的前面，
        // 所以这里断言「那条 user 消息里同时有原始提问与快照」，而不是「快照单独一条」。
        let head_text = history[0]["content"][0]["text"].as_str().unwrap();
        assert_eq!(history[0]["role"], "user");
        assert!(
            head_text.contains("帮我改脚本"),
            "原始提问必须保留在开场那条 user 消息里：{head_text}"
        );
    }



    /// 没丢东西时**不插**快照 —— 原清单还在历史里，插了就是重复。
    #[test]
    fn task_snapshot_is_not_pinned_when_nothing_is_dropped() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"TodoWrite",
                "input":{"todos":[{"content":"a","status":"pending","activeForm":"a"}]}
            }]}),
        ];
        let out = compact_history(&mut history, Compact::Elide, 0);
        assert_eq!(out.dropped, 0);
        assert!(
            !history.iter().any(|m| m["content"][0]["text"]
                .as_str()
                .map(|t| t.contains(TASK_SNAPSHOT_HEADER))
                .unwrap_or(false)),
            "没丢消息时不该插快照"
        );
    }



    /// 取「最近一条」清单；空清单 / 空历史 / 结构不对都返回 None。
    #[test]
    fn task_snapshot_takes_the_latest_list() {
        let older = json!({"role":"assistant","content":[{
            "type":"tool_use","id":"a","name":"TodoWrite",
            "input":{"todos":[{"content":"旧的","status":"pending","activeForm":"旧的"}]}
        }]});
        let newer = json!({"role":"assistant","content":[{
            "type":"tool_use","id":"b","name":"TodoWrite",
            "input":{"todos":[{"content":"新的","status":"in_progress","activeForm":"新的"}]}
        }]});
        let snap = latest_todo_snapshot(&[older, newer]).expect("应当取到快照");
        assert!(snap.contains("新的") && !snap.contains("旧的"), "必须取最近一条：{snap}");

        assert!(latest_todo_snapshot(&[]).is_none(), "空历史没有快照");
        assert!(
            latest_todo_snapshot(&[json!({"role":"assistant","content":[{
                "type":"tool_use","id":"c","name":"TodoWrite","input":{"todos":[]}
            }]})])
            .is_none(),
            "空清单不该产出快照"
        );
    }

    /// 结论索引用例的最小 `Meta`（不碰磁盘 / 网络）。
    fn test_meta() -> conclusions::Meta<'static> {
        conclusions::Meta {
            ts: 1_000,
            scope: tools::MemoryScope::Global,
            turn: 1,
            session_id: "sess-test",
        }
    }

    /// 起一个**只服务一次请求**的本地 HTTP stub，返回 (端点 URL, 收到的请求体)。
    ///
    /// 为什么值得写：摘要压缩唯一真正没被单测覆盖的东西就是**它发出去的 HTTP 形状**
    /// —— 非流式、不带 tools、system 是提示词、messages 是单条 user。真打端点要花钱且不确定，
    /// 而用一个 stub 就能把这些**逐字节断言**下来，且进常规 `cargo test`（零成本、不联网）。
    fn start_stub_server(response_body: String) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let mut reader = std::io::BufReader::new(sock.try_clone().expect("clone sock"));
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 {
                    break;
                }
                let t = line.trim_end().to_string();
                if t.is_empty() {
                    break;
                }
                let lower = t.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_length];
            use std::io::Read as _;
            let _ = reader.read_exact(&mut body);
            let _ = tx.send(String::from_utf8_lossy(&body).to_string());

            use std::io::Write as _;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            let _ = sock.write_all(resp.as_bytes());
            let _ = sock.flush();
        });
        (format!("http://{addr}/v1/messages"), rx)
    }

    /// 多请求桩：按顺序为每个新连接返回一条响应，并把每个请求体发回。
    ///
    /// 单请求桩（上面的 `start_stub_server`）只能验证一次往返；摘要的「触顶重试」需要
    /// 第二个请求，所以单独加这一个，不改既有用例的语义。
    fn start_stub_sequence(responses: Vec<String>) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for response_body in responses {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut reader = std::io::BufReader::new(sock.try_clone().expect("clone sock"));
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                use std::io::Read as _;
                let _ = reader.read_exact(&mut body);
                let _ = tx.send(String::from_utf8_lossy(&body).to_string());

                use std::io::Write as _;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                let _ = sock.write_all(resp.as_bytes());
                let _ = sock.flush();
            }
        });
        (format!("http://{addr}/v1/messages"), rx)
    }



    /// 摘要压缩的**请求形状 + 响应解析**（零成本、不联网）。
    ///
    /// 覆盖：`stream:false` / `max_tokens` / `system` 是提示词 / **不带 tools** / messages 是
    /// 单条 user 且内容是渲染后的原文；以及响应侧 `content[].text` 抽取 + `SUMMARY_HEADER` 前缀。
    #[test]
    fn summary_request_shape_and_response_parsing() {
        let canned = json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [
                {"type": "text", "text": "## Historical Task Snapshot\n继续验证 §8.2"}
            ],
            "usage": {"input_tokens": 100, "output_tokens": 42}
        })
        .to_string();
        let (endpoint, rx) = start_stub_server(canned);
        let cfg = cfg_pointing_at(&endpoint);

        // 造一段够长的被丢历史（必须过 SUMMARY_MIN_INPUT_CHARS）
        let dropped: Vec<Value> = (0..6)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(2_000))
                }]})
            })
            .collect();

        let (out, entries) =
            summarize_dropped(&cfg, &dropped, &test_meta(), None).expect("stub 返回正常时应当拿到摘要");
        assert!(out.starts_with(SUMMARY_HEADER), "摘要必须带固定表头：{out}");
        assert!(
            out.contains("继续验证 §8.2"),
            "必须用响应的 content[].text：{out}"
        );
        assert!(entries.is_empty(), "响应里没有结构化段 ⇒ 结论为空，调用方退到确定性抽取");

        let sent: Value =
            serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).expect("应当收到请求"))
                .expect("请求体是 JSON");
        assert_eq!(sent["stream"], json!(false), "摘要请求必须是非流式");
        assert_eq!(sent["max_tokens"], json!(SUMMARY_MAX_OUTPUT_TOKENS));
        let system = sent["system"].as_str().expect("system 必须是字符串");
        assert!(system.starts_with(SUMMARY_PROMPT), "system 必须以摘要提示词开头");
        assert!(
            system.contains(conclusions::INDEX_BEGIN)
                && system.contains(conclusions::INDEX_END),
            "摘要提示词末尾必须追加结构化结论段指令（否则索引没有模型侧来源）"
        );
        assert!(sent.get("tools").is_none(), "摘要请求不该带 tools");
        assert_eq!(sent["messages"].as_array().map(Vec::len), Some(1));
        assert_eq!(sent["messages"][0]["role"].as_str(), Some("user"));
        let text = sent["messages"][0]["content"][0]["text"]
            .as_str()
            .expect("渲染后的原文要放在 text 块里");
        for kept in ["m5:", "m4:", "m3:"] {
            assert!(text.contains(kept), "送进去的应当是被丢的原文（含 {kept}）");
        }
    }



    /// 输出触顶必须重试一次（2026-11-04）。
    ///
    /// 结构化结论段在输出**末尾**，模型写满 `max_tokens` 时最先被截掉；此前只在「空摘要」
    /// 时重试，于是每次压缩都留下「结构化结论 0 条」而不自知。这条用例同时钉住：
    /// ① 第一次请求用默认上限；② 第二次请求上限翻倍；③ 重试后能解析出结论。
    #[test]
    fn summary_retries_once_when_output_hits_max_tokens() {
        let truncated = json!({
            "id": "m1",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": "## Historical Task Snapshot\n继续验证"}],
            "usage": {"input_tokens": 100, "output_tokens": SUMMARY_MAX_OUTPUT_TOKENS}
        })
        .to_string();
        let ok = json!({
            "id": "m2",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": format!(
                "## Historical Task Snapshot\n继续验证\n\n{}\n[{{\"status\":\"verified\",\"conclusion\":\"缓存命中率已核对\",\"keywords\":[\"cache\"]}}]\n{}",
                conclusions::INDEX_BEGIN, conclusions::INDEX_END
            )}],
            "usage": {"input_tokens": 100, "output_tokens": 200}
        })
        .to_string();

        let (endpoint, rx) = start_stub_sequence(vec![truncated, ok]);
        let cfg = cfg_pointing_at(&endpoint);
        let (out, entries) =
            summarize_dropped(&cfg, &long_dropped(), &test_meta(), None).expect("重试后应当拿到摘要");
        assert!(!out.contains("缓存命中率已核对"), "结构化段不该留在摘要正文：{out}");
        assert_eq!(entries.len(), 1, "重试后结构化结论必须解析出来");

        let first: Value = serde_json::from_str(
            &rx.recv_timeout(Duration::from_secs(5))
                .expect("第一次请求"),
        )
        .expect("请求体是 JSON");
        let second: Value = serde_json::from_str(
            &rx.recv_timeout(Duration::from_secs(5))
                .expect("重试请求"),
        )
        .expect("请求体是 JSON");
        assert_eq!(first["max_tokens"], json!(SUMMARY_MAX_OUTPUT_TOKENS));
        assert_eq!(
            second["max_tokens"],
            json!(SUMMARY_MAX_OUTPUT_TOKENS * 2),
            "触顶后必须把 max_tokens 翻倍再试"
        );
    }



    /// 端点返回非 2xx / 非 JSON / 空摘要时，一律降级为 `None`（不能让整轮对话失败）。
    #[test]
    fn summary_failures_degrade_instead_of_erroring() {
        let meta = test_meta();
        // 非 JSON 的 200
        let (endpoint, _rx) = start_stub_server("not json at all".to_string());
        assert!(summarize_dropped(&cfg_pointing_at(&endpoint), &long_dropped(), &meta, None).is_none());

        // 200 但 content 为空
        let (endpoint, _rx) = start_stub_server(
            json!({"content": [], "usage": {"output_tokens": 0}}).to_string(),
        );
        assert!(summarize_dropped(&cfg_pointing_at(&endpoint), &long_dropped(), &meta, None).is_none());

        // 200 但文本全空白
        let (endpoint, _rx) = start_stub_server(
            json!({"content": [{"type": "text", "text": "   \n  "}]}).to_string(),
        );
        assert!(summarize_dropped(&cfg_pointing_at(&endpoint), &long_dropped(), &meta, None).is_none());

        // 连不上（端口 1）
        assert!(summarize_dropped(&cfg_for_tests(), &long_dropped(), &meta, None).is_none());
    }

    fn long_dropped() -> Vec<Value> {
        (0..6)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(2_000))
                }]})
            })
            .collect()
    }





    /// **真打端点**验「非流式摘要请求被接受」+ 摘要内容符合模板（需要外网 + 真实凭据）。
    ///
    /// 为什么 stub 用例不够：stub 只能证明**我们发出去的形状自洽**，证明不了**真端点接受它**
    /// —— 例如端点是否允许 `stream:false`、是否强制要求 `tools`、是否只认 SSE、`system` 是否被接受。
    /// 这是摘要压缩唯一必须靠真实端点才能验的部分。
    ///
    /// 跑法（沿用 `fallback_scrapers` 的范式：唯一依赖真实凭据的摘要用例，故意不进常规 `cargo test`）：
    ///
    /// ```text
    /// $env:LUNAC_AGENT_BASE_URL="https://api.deepseek.com"
    /// $env:LUNAC_AGENT_TOKEN="sk-..."
    /// $env:LUNAC_AGENT_MODEL="deepseek-flash"
    /// cd core-agent; cargo test summary_compaction_against_the_real_endpoint -- --ignored --nocapture
    /// ```
    ///
    /// 注意：`## Historical Task Snapshot` 里那句 sentinel 是**模型逐字引用**的检查项。
    /// 它偶尔会因模型改写而失败 —— 那是**模型行为**，不是代码 bug；此时改为人工看 `--nocapture` 的打印。
    #[test]
    #[ignore = "需要外网 + 真实凭据：直打 /v1/messages 验非流式摘要请求"]
    fn summary_compaction_against_the_real_endpoint() {
        let cfg = match Cfg::from_env() {
            Ok(c) => c,
            Err(e) => {
                olog!("[summary-live] 跳过：{e}（需要 LUNAC_AGENT_BASE_URL / TOKEN / MODEL）");
                return;
            }
        };

        // 拟真的一段待丢历史：早先的任务描述 + 一次工具调用 + 若干轮往返 + **最后一条用户输入**
        let sentinel = "LUNAC-SENTINEL-8421";
        let mut dropped = vec![
            json!({"role":"user","content":[{"type":"text","text":
                "帮我把渲染层架构决策写进 docs 里，并把优先级调到最高。"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":
                "好，我先读一遍现有规范再动笔。"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"Read",
                "input":{"file_path":"d:/cc/claude-code-cli-master/docs/ai-spec.md"}}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1",
                "content":"（此处是 20000 字规范正文，演示用省略）"}]}),
        ];
        for i in 0..12 {
            dropped.push(json!({"role":"assistant","content":[{"type":"text","text":
                format!("第 {i} 步：核对 §{} 的表述，确认与既定决策一致。{}", i, "内容".repeat(60))}]}));
        }
        dropped.push(json!({"role":"user","content":[{"type":"text","text":format!(
            "先停下。现在改成去验证摘要压缩，记住这个标记 {sentinel}，别丢。"
        )}]}));

        let transcript_len: usize = dropped
            .iter()
            .map(|m| render_one_message_for_summary(m).chars().count())
            .sum();
        assert!(
            transcript_len >= SUMMARY_MIN_INPUT_CHARS,
            "用例自身的输入太短（{transcript_len} 字），改长一点才有意义"
        );

        let (summary, index_entries) =
            summarize_dropped(&cfg, &dropped, &test_meta(), None).expect("真端点应当接受非流式摘要请求");
        olog!(
            "[summary-live] 原文 {transcript_len} 字 → 摘要 {} 字 / 结构化结论 {} 条：\n{summary}",
            summary.chars().count(),
            index_entries.len()
        );

        assert!(summary.starts_with(SUMMARY_HEADER), "必须带固定表头：{summary}");
        assert!(
            summary.contains("## Historical Task Snapshot"),
            "提示词要求首段固定为该标题：{summary}"
        );
        assert!(summary.chars().count() > 80, "摘要不该是空壳：{summary}");
        assert!(
            summary.contains(sentinel),
            "「latest user message WINS」要求逐字留住最后一条用户输入，但摘要里没有 {sentinel}：{summary}"
        );
    }



    /// 被丢弃的消息必须**原样带出来** —— 摘要压缩的输入就是它。
    #[test]
    fn dropped_messages_are_handed_to_the_caller_for_summarising() {
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"好"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0, "Force 档必须真的丢了消息");
        assert_eq!(
            out.dropped_msgs.len(),
            out.dropped,
            "带出来的消息条数必须与 dropped 一致"
        );
        assert!(
            out.dropped_msgs
                .iter()
                .any(|m| m["content"][0]["text"].as_str() == Some("好")),
            "带出来的应当是**被丢掉的那段**（含那条 assistant 消息）"
        );
    }



    /// 纯机械压缩返回 `pinned = 0`；钉了任务快照才为 1。
    ///
    /// 这个计数是回滚锚点 `base` 的修正项 —— 漏掉它，`finish_error` 的
    /// `history.truncate(base)` 会多切掉一条真实历史。
    ///
    /// CMD-028 P1-24：合成文本若能**并进**开场那条 user 消息，就不新插消息（`pinned = 0`），
    /// 因为长度真的没变。这里把两种落点都钉住：先验「合并」，再验「必须新插」。
    #[test]
    fn pinned_counts_the_synthetic_messages_inserted() {
        // 不带 TodoWrite：不应插入任何合成消息
        let mut plain = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            plain.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let out = compact_history(&mut plain, Compact::Force, 0);
        assert_eq!(out.pinned, 0, "没插合成消息时 pinned 必须是 0");

        // 带 TodoWrite：快照文本并进开场那条 user 消息 ⇒ 长度不变 ⇒ pinned == 0
        let mut with_todo = vec![
            json!({"role":"user","content":[{"type":"text","text":"帮我改脚本"}]}),
            json!({"role":"assistant","content":[{
                "type":"tool_use","id":"t1","name":"TodoWrite",
                "input":{"todos":[{"content":"a","status":"pending","activeForm":"a"}]}
            }]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            with_todo.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let len_before = with_todo.len();
        let out = compact_history(&mut with_todo, Compact::Force, 0);
        assert!(out.dropped > 0);
        assert_eq!(
            with_todo.len(),
            len_before - out.dropped + out.pinned,
            "pinned 必须与历史的实际增长量逐字一致（这是 base 修正的唯一依据）"
        );
        // 快照真的在历史里（并进了开场那条 user 消息）
        assert!(
            with_todo.iter().any(|m| m["content"][0]["text"]
                .as_str()
                .map(|t| t.contains(TASK_SNAPSHOT_HEADER))
                .unwrap_or(false)),
            "任务快照必须被钉回历史"
        );
    }



    /// 落点**不是** user 文本消息时必须新插一条（`pinned = 1`），否则合成文本会丢。
    #[test]
    fn pin_inserts_when_the_anchor_message_is_not_mergeable() {
        let text = TASK_SNAPSHOT_HEADER;
        // ① 空历史 ⇒ 插一条
        let mut empty: Vec<Value> = Vec::new();
        assert_eq!(pin_insert(&mut empty, 0, text), PinTarget::Inserted);
        assert_eq!(empty.len(), 1);
        // ② 落点是 assistant ⇒ 不能并（并进 assistant 消息会把合成文本变成「模型说的话」）
        let mut with_asst = vec![json!({"role":"assistant","content":[{"type":"text","text":"x"}]})];
        assert_eq!(pin_insert(&mut with_asst, 0, text), PinTarget::Inserted);
        assert_eq!(with_asst.len(), 2);
        assert_eq!(with_asst[0]["role"], "user");
        // ③ 落点是 tool_result ⇒ 必须新插（并进去会拆坏 tool_use / tool_result 配对）
        let mut with_tr = vec![json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":"ok"}
        ]})];
        assert_eq!(pin_insert(&mut with_tr, 0, text), PinTarget::Inserted);
        assert_eq!(with_tr.len(), 2);
        assert_eq!(with_tr[0]["role"], "user");
        assert!(with_tr[0]["content"][0]["text"].as_str().unwrap().contains(TASK_SNAPSHOT_HEADER));
        // ④ 固定前缀块必须留在 0 号位，合成消息插在它之后
        let ctx = context_block_message("# Background context (fixed for this session)\n- x").unwrap();
        let mut with_ctx = vec![ctx.clone(), json!({"role":"assistant","content":[{"type":"text","text":"a"}]})];
        let idx = leading_fixed_blocks(&with_ctx);
        assert_eq!(idx, 1, "固定块只该占 0 号位");
        assert_eq!(pin_insert(&mut with_ctx, idx, text), PinTarget::Inserted);
        assert_eq!(with_ctx[0], ctx, "固定前缀块必须逐字节不动");
        assert!(with_ctx[1]["content"][0]["text"].as_str().unwrap().contains(TASK_SNAPSHOT_HEADER));
    }



    /// 渲染进摘要的原文：**保留最近的内容**、按时间顺序、总量封顶。
    #[test]
    fn summary_input_keeps_the_newest_and_stays_under_the_cap() {
        let dropped: Vec<Value> = (0..10)
            .map(|i| {
                json!({"role":"assistant","content":[{
                    "type":"text","text":format!("m{i}:{}", "x".repeat(5_000))
                }]})
            })
            .collect();
        let rendered = render_dropped_for_summary(&dropped);

        assert!(
            rendered.chars().count() <= SUMMARY_MAX_INPUT_CHARS,
            "必须封顶在 {SUMMARY_MAX_INPUT_CHARS} 字以内，实际 {}",
            rendered.chars().count()
        );
        // 48k 上限下放得下 9 条（9×~5005 = 45045），应当是被丢段里**最新的**那 9 条
        for kept in ["m9:", "m8:", "m7:", "m6:", "m1:"] {
            assert!(rendered.contains(kept), "应当保留 {kept}");
        }
        assert!(!rendered.contains("m0:"), "超预算时应当丢掉最老的 m0");

        // 时间顺序：老的在前
        let pos = |s: &str| rendered.find(s).unwrap();
        assert!(pos("m6:") < pos("m7:") && pos("m7:") < pos("m8:") && pos("m8:") < pos("m9:"));
    }


