// core-agent/src/compaction/tests/part1.rs
//
// 由 compaction/tests.rs `include!` 拼入 `mod tests`；不是独立模块。

    use super::*;
    use crate::conclusions;

    use crate::tests::{cfg_for_tests, cfg_pointing_at};

    // ── CMD-028 P1-24：压缩滞回与回滚锚点 ───────────────────────────



    /// 滞回基准必须是**压缩后**的估计值。
    ///
    /// 两轮的真实形态：第一轮压完（基准 = 压缩后），第二轮体积只涨了一点点 ⇒
    /// **不该**再压一次。若基准误用压缩前的 `measured`，第二轮就要先长回
    /// 「压缩前 + 15%」才允许再压 —— 那正是多轮长会话涨到端点 400 的成因。
    #[test]
    fn compaction_hysteresis_uses_post_compaction_estimate() {
        let budget = max_context_tokens() as f64;
        let frozen = budget * 0.95; // 触发 Drop 档的水位
        let measured = frozen as u64; // 压缩前实测
        // 省下 40% 预算的字符（ASCII 4 字符/token，与 `compaction_estimate` 同口径）
        let freed_chars = (budget * 0.40 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let after = compaction_estimate(measured, TextVolume { chars: freed_chars, cjk: 0 });
        assert!(after < measured, "压缩后的估计值必须低于压缩前");

        // 滞回判据本体（与 `_ =>` 分支里那一行逐字同口径）
        let grew_enough = |m: u64, base: u64| m > base + (budget * COMPACT_MIN_GROWTH) as u64;

        // 第一轮：从 0 起步 ⇒ 必然「长了足够多」
        assert!(grew_enough(measured, 0), "第一次必须允许压");

        // 第二轮：体积回涨到「压缩后 + 5% 预算」，仍低于水位 ⇒ 本来就不该压，
        // 而**即便到达水位**也只该在长够 15% 之后才压。
        let second = after + (budget * 0.05) as u64;
        assert!(!grew_enough(second, after), "压缩后只长 5% 不该再压");

        // 反例：若基准误用压缩前的 `measured`，同一体积要长过「压缩前 + 15%」才允许压 ——
        // 那是整整一个压缩前尺寸的浪费，长会话因此一路涨到 400。
        let would_need = measured + (budget * COMPACT_MIN_GROWTH) as u64;
        assert!(
            would_need > second,
            "旧口径要求体积回到 {would_need}，而实际只有 {second}"
        );
        assert!(
            !grew_enough(second, measured),
            "旧口径（基准 = 压缩前）在这轮会拒绝压缩"
        );
    }



    /// 压缩后的估计体积不能为负（`saturating_sub`），且 0 表示「未知」这一语义不受影响。
    #[test]
    fn compaction_estimate_saturates() {
        assert_eq!(
            compaction_estimate(10, TextVolume { chars: 1_000_000, cjk: 0 }),
            0
        );
        assert_eq!(compaction_estimate(0, TextVolume::default()), 0);
    }



    /// CMD-064：**瘦身必须先于摘要**，且摘要只在瘦身之后仍高于 0.85 时才触发。
    ///
    /// 反例（改造前）：`SUMMARY_RATIO = 0.70` 排在 `ELIDE_RATIO = 0.85` 前面 ⇒ 只要过 70%
    /// 就直接调一次 20s 的摘要、跳过了零成本瘦身；摘要还改写前缀把缓存打到 0%。
    #[test]
    fn elide_runs_before_summarize() {
        assert!(
            ELIDE_RATIO < SUMMARY_RATIO,
            "瘦身水位必须低于摘要水位，否则摘要永远先跑（ELIDE_RATIO={ELIDE_RATIO}, SUMMARY_RATIO={SUMMARY_RATIO}）"
        );
        assert!(ELIDE_RATIO >= 0.70 && ELIDE_RATIO <= 0.75, "瘦身水位应在 0.72 附近");
        // Track 3.1：摘要 / 丢弃水位前移（0.85 → 0.78、0.95 → 0.88），保护 KV Cache。
        assert_eq!(SUMMARY_RATIO, 0.78);
        assert_eq!(DROP_RATIO, 0.88);
        assert!(SUMMARY_RATIO < DROP_RATIO, "摘要水位必须低于丢弃水位");
        // 丢 1–3 条短消息绝不值得一次摘要调用。
        assert!(SUMMARY_MIN_DROPPED_MSGS >= 4);
        // CMD-131B：8_000 → 5_000。实测 12 条 / 5682 字被 8000 一直拦下。
        assert_eq!(SUMMARY_MIN_INPUT_CHARS, 5_000);

        let budget = 100_000f64;
        // 0.75 预算：过瘦身水位、未过摘要水位（0.78）⇒ 只瘦身、不调模型。
        let measured = (budget * 0.75) as u64;
        let ratio = measured as f64 / budget;
        assert!(ratio > ELIDE_RATIO && ratio <= SUMMARY_RATIO);

        // 瘦身省下 15% 预算之后，连瘦身水位都不到了 ⇒ 也不可能进摘要分支。
        let freed_chars = (budget * 0.15 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let after = compaction_estimate(measured, TextVolume { chars: freed_chars, cjk: 0 });
        assert!(
            (after as f64 / budget) < ELIDE_RATIO,
            "瘦身之后应回落到水位以下：{after}"
        );
    }



    /// CMD-069：微压缩的**缓存守卫** —— 只丢几条消息时不做摘要压缩。
    ///
    /// 实测事故（06:32:43Z）：一次只丢 2 条、摘要回退 0 字，却把 98%+ 的前缀缓存
    /// 打到 `prefix=0%`。紧急水位（`DROP_RATIO`）才放行，因为那时不压可能直接 400。
    #[test]
    fn summary_compaction_skips_micro_drops() {
        // 事故形态：2 条 / 0 字正文 ⇒ 跳过。
        assert!(!summary_compaction_worthwhile(2, 0, SUMMARY_RATIO));
        // 条数不够，正文再大也跳过（缓存作废与正文大小无关）。
        // CMD-131B：这条只能在**高水位覆盖档以下**验 —— 0.86 起进了覆盖档，
        // 5 条 / 50000 字是「条数不多但正文很大」，那时该压
        // （见 high_waterline_overrides_the_char_threshold）。
        assert!(!summary_compaction_worthwhile(5, 50_000, SUMMARY_RATIO));
        // CMD-131B：高水位覆盖档下要降到它下面才能验「条数够、正文不够」。
        assert!(!summary_compaction_worthwhile(
            6,
            SUMMARY_MIN_INPUT_CHARS - 1,
            SUMMARY_RATIO
        ));
        // 两个阈值同时满足才放行。
        assert!(summary_compaction_worthwhile(
            SUMMARY_MIN_SUMMARY_DROPPED_MSGS,
            SUMMARY_MIN_INPUT_CHARS,
            SUMMARY_RATIO
        ));
        // 紧急水位不再拦：安全性优先。
        assert!(summary_compaction_worthwhile(2, 0, DROP_RATIO));
        assert!(!summary_compaction_worthwhile(2, 0, DROP_RATIO - 0.01));
    }



    /// CMD-131B：0.90 以上不再被 `SUMMARY_MIN_INPUT_CHARS` 卡住（117 分钟死锁的根因）。
    ///
    /// 一手证据 `agent-2026-12-05.log` 03:40–05:34：连续 39 次
    /// `跳过摘要压缩：可丢 12 条 / 5682 字（阈值 6 条 / 8000 字），水位 0.89 -> 0.95`。
    /// 条数早就够了，只差 2318 字没够着 8000 ⇒ 一次都没压 ⇒ 水位停在 0.89–0.95。
    #[test]
    fn high_waterline_overrides_the_char_threshold() {
        // 实测形态：12 条 / 5682 字。8000 阈值下必然被拒（旧行为），5000 + 高水位下放行。
        assert!(
            summary_compaction_worthwhile(12, 5_682, HIGH_WATERLINE_RATIO),
            "0.90 水位 + 12 条 / 5682 字必须压，否则重演 117 分钟死锁"
        );
        // 高水位以下同一份内容仍走旧算计：5682 > 5000 ⇒ 过（阈值降到 5000 的直接效果）。
        assert!(summary_compaction_worthwhile(12, 5_682, SUMMARY_RATIO));
        // 高水位 + 条数够但正文是纯噪音 ⇒ 仍然拒绝（不放宽到「什么都压」）。
        assert!(!summary_compaction_worthwhile(
            SUMMARY_MIN_DROP_FLOOR_MSGS,
            SUMMARY_MIN_DROP_FLOOR_CHARS - 1,
            HIGH_WATERLINE_RATIO
        ));
        // 高水位 + 正文够但条数不足噪音地板 ⇒ 仍然拒绝。
        assert!(!summary_compaction_worthwhile(
            SUMMARY_MIN_DROP_FLOOR_MSGS - 1,
            900_000,
            HIGH_WATERLINE_RATIO
        ));
        // 刚好踩到噪音地板的两条边都必须放行（判据是 >=，不是 >）。
        assert!(summary_compaction_worthwhile(
            SUMMARY_MIN_DROP_FLOOR_MSGS,
            SUMMARY_MIN_DROP_FLOOR_CHARS,
            HIGH_WATERLINE_RATIO
        ));
    }



    /// Batch V4-2：65% 高水位触发结构化 handoff 卡，且重复调用不刷屏。
    #[test]
    fn handoff_reset_pins_structured_card_at_65_percent() {
        assert!(!handoff_reset_due(0.649));
        assert!(handoff_reset_due(0.65));
        let history = vec![
            json!({"role":"user","content":[{"type":"text","text":"修好 Read 工具并跑单测"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"src/lib.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"r1","content":"fn main() {}"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"src/lib.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"e1","content":"ok"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"c1","name":"PowerShell","input":{"command":"cargo test -j 1"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"c1","content":"exit code: 0\nok"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"TodoWrite","input":{"todos":[
                    {"content":"补回归测试","status":"in_progress"},
                    {"content":"已完成项","status":"completed"}
                ]}}
            ]}),
        ];
        let mut history = history;
        assert!(maybe_handoff_reset(&mut history, 0.65));
        let card = history
            .iter()
            .filter_map(public_text)
            .find(|t| t.contains("<structured-handoff>"))
            .expect("65% 高水位必须钉回结构化 handoff 卡");
        for needle in [
            "objective: 修好 Read 工具并跑单测",
            "- src/lib.rs",
            "- cargo test -j 1",
            "- 补回归测试",
            "<structured-handoff>",
        ] {
            assert!(card.contains(needle), "handoff 卡缺少 {needle:?}:\n{card}");
        }
        assert!(!card.contains("已完成项"), "completed todo 不该进 pending_todos");
        assert!(!maybe_handoff_reset(&mut history, 0.70), "已钉回后重复调用不再插");
    }



    /// Batch V4-2：压缩恢复后边界带结构化 handoff 卡（保留被丢区间里的事实）。
    #[test]
    fn restore_pins_structured_handoff_card_on_drop() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-handoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"修复 grep 紧凑模式"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"src/search.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"e1","content":"ok"}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL * 2 {
            history.push(json!({"role":"assistant","content":[{"type":"text","text":format!("m{i}")}]}));
        }
        let out = compact_history(&mut history, Compact::Force, 0);
        assert!(out.dropped > 0);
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
        let card = history
            .iter()
            .filter_map(public_text)
            .find(|t| t.contains("<structured-handoff>"))
            .expect("压缩边界必须带结构化 handoff 卡");
        assert!(card.contains("objective: 修复 grep 紧凑模式"), "{card}");
        assert!(card.contains("- src/search.rs"), "{card}");
        let _ = std::fs::remove_dir_all(&dir);
    }



    /// CMD-069：预检必须与 `compact_history` 的丢弃边界同口径 —— 只数可丢窗口，
    /// 不含固定前缀、开场 user 文本与保留尾部。
    #[test]
    fn droppable_summary_window_matches_drop_boundary() {
        let user = |t: &str| json!({"role": "user", "content": [{"type": "text", "text": t}]});
        let asst = |t: &str| json!({"role": "assistant", "content": [{"type": "text", "text": t}]});

        // 1 条开场 user + 20 条 assistant ⇒ 保留尾部 8 条，可丢 12 条。
        let mut history = vec![user("任务目标")];
        for i in 0..20 {
            history.push(asst(&format!("结论 {i} {}", "x".repeat(1_000))));
        }
        let (count, chars) = droppable_summary_window(&history);
        assert_eq!(count, 12, "可丢窗口 = 总条数 - 开场 user - 保留尾部");
        assert!(chars >= SUMMARY_MIN_INPUT_CHARS, "20 条大消息的渲染正文应过阈值：{chars}");
        assert!(summary_compaction_worthwhile(count, chars, SUMMARY_RATIO));

        // 1 条开场 user + 10 条 assistant ⇒ 只剩 2 条可丢（事故形态）。
        let mut small = vec![user("任务目标")];
        for _ in 0..10 {
            small.push(asst("ok"));
        }
        let (count, _) = droppable_summary_window(&small);
        assert_eq!(count, 2);
        assert!(!summary_compaction_worthwhile(count, 0, SUMMARY_RATIO));
    }



    /// CJK 感知估计器：ASCII 4 字符/token、CJK 2 字符/token，两侧都保守向上取整。
    #[test]
    fn cjk_aware_estimator_counts_chinese_at_two_chars_per_token() {
        assert_eq!(estimate_tokens_cjk_aware("abcd"), 1);
        assert_eq!(estimate_tokens_cjk_aware("abcde"), 2, "ASCII 必须向上取整");
        assert_eq!(estimate_tokens_cjk_aware("中文"), 1);
        assert_eq!(estimate_tokens_cjk_aware("中文字"), 2, "CJK 必须向上取整");
        // 8 ASCII = 2 token；4 CJK = 2 token。
        assert_eq!(estimate_tokens_cjk_aware("abcdefgh中文中文"), 4);
        assert_eq!(estimate_tokens_cjk_aware(""), 0);

        // 同一批字符数：中文的估计体积必须是英文的 2 倍（保守方向）。
        let ascii = TextVolume::of(&"a".repeat(400));
        let cjk = TextVolume::of(&"中".repeat(400));
        assert_eq!(ascii.tokens(), 100);
        assert_eq!(cjk.tokens(), 200);
        assert_eq!(compaction_estimate(1_000, cjk), 800, "中文会话水位必须准确回落");
        assert_eq!(
            compaction_estimate_with_added(1_000, cjk, ascii),
            900,
            "新注入正文同样按 CJK 感知折算"
        );
    }



    /// CMD-064：摘要 / 结论 / 指针这些**新注入**的正文必须算回压缩后的体积，
    /// 否则水位立刻显示回落，下一轮马上又压一次。
    #[test]
    fn compaction_estimate_accounts_for_injected_text() {
        let budget = max_context_tokens() as f64;
        let measured = (budget * 0.90) as u64;
        let freed_chars = (budget * 0.30 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let added_chars = (budget * 0.10 * APPEND_ONLY_CHARS_PER_TOKEN as f64) as usize;
        let freed = TextVolume { chars: freed_chars, cjk: 0 };
        let added = TextVolume { chars: added_chars, cjk: 0 };
        let plain = compaction_estimate(measured, freed);
        let with_added = compaction_estimate_with_added(measured, freed, added);
        assert!(
            with_added > plain,
            "注入的摘要正文必须抬高压缩后体积（plain={plain}, with_added={with_added}）"
        );
        assert_eq!(with_added - plain, added.tokens());
    }



    /// 回滚锚点：**只有落在 base 之前的那部分丢弃**才让 base 变小。
    ///
    /// 原来无条件 `base - dropped`：本轮自己的消息被 Force 丢掉时，锚点会被拖到上一轮
    /// 中间，`finish_error` 的 `truncate(base)` 于是切掉不该切的历史（base 漂移）。
    #[test]
    fn rollback_anchor_only_moves_for_drops_before_base() {
        // 丢弃区间 [2, 5)，base = 10 ⇒ base 之前被丢了 3 条
        let out = CompactOutcome {
            elided: 0,
            dropped: 3,
            dropped_msgs: Vec::new(),
            elided_msgs: Vec::new(),
            pinned: 0,
            first_dropped: Some(2),
            freed: TextVolume::default(),
        };
        assert_eq!(adjust_rollback_anchor(10, &out), 7);
        // 同样 3 条，但起点在 base 之后（base = 2）⇒ 一条都不该从 base 里扣
        assert_eq!(adjust_rollback_anchor(2, &out), 2);
        // 部分重叠：base = 3、区间 [2,5) ⇒ 只有 1 条在 base 之前
        assert_eq!(adjust_rollback_anchor(3, &out), 2);
        // 没有丢弃 ⇒ 只加 pinned
        let pinned_only = CompactOutcome {
            dropped: 0,
            first_dropped: None,
            pinned: 1,
            ..out
        };
        assert_eq!(adjust_rollback_anchor(5, &pinned_only), 6);
    }



    /// 合成消息最多一条，且历史不出现「连续同角色」（端点会 400）。
    #[test]
    fn compaction_pins_at_most_one_synthetic_message() {
        // 带一条 TodoWrite 让**三路**合成文本都想落位（标记 / 要求快照 / 任务快照）。
        let mut history: Vec<Value> = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "目标：改脚本" }] }),
            json!({ "role": "assistant", "content": [{
                "type": "tool_use", "id": "t1", "name": "TodoWrite",
                "input": { "todos": [{ "content": "a", "status": "in_progress", "activeForm": "a" }] }
            }]}),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }] }),
        ];
        for i in 0..(COMPACT_KEEP_TAIL * 2) {
            history.push(json!({ "role": "assistant", "content": [{ "type": "text", "text": format!("m{i}") }] }));
        }
        // 用 Force 档保证真丢东西
        let out = compact_history(&mut history, Compact::Force, 100_000);
        assert!(out.dropped > 0, "Force 档必须丢消息");
        assert!(out.pinned <= 1, "合成消息最多一条，实得 {}", out.pinned);
        // 开头的合成消息形态正确（纯文本 user），而且没有两条连续的 user
        assert_eq!(history[0]["role"], "user");
        let mut prev = "";
        for m in &history {
            let role = m["role"].as_str().unwrap_or("");
            assert!(
                !(role == "user" && prev == "user"),
                "压缩后不该出现连续两条 user 消息：{history:#?}"
            );
            prev = role;
        }
    }
    // ── 瘦身护栏的纯函数证据（2026-10-24；CMD-085 后只保留确定性部分）──────────
    //
    // 只测 `guard_elision_plan`（纯函数、不碰网络）：它只按「最近仍在被引用的文件」
    // 收缩名单，并按实际体积重算 `sigma` / `net`。

    fn plan_with(picked: Vec<(usize, usize, usize)>, delta: usize) -> ElidePlan {
        let sigma = picked.iter().map(|(_, _, n)| *n).sum();
        ElidePlan {
            sigma,
            delta,
            net: sigma as i128 * ELIDE_PAYBACK_REQUESTS as i128
                - delta as i128 * CACHE_HIT_DISCOUNT as i128,
            picked,
        }
    }

    /// 构造一条 `tool_result` 消息（护栏只看 `content` 字符串）。
    fn tool_result_msg(text: &str) -> Value {
        json!({"role": "user", "content": [{"type": "tool_result", "content": text}]})
    }



    /// 没有命中 ⇒ 逐字段原样（护栏不得改变任何东西）。
    #[test]
    fn guard_is_identity_when_nothing_is_protected() {
        let h = vec![tool_result_msg(&"z".repeat(50_000))];
        let plan = plan_with(vec![(0, 0, 50_000)], 100);
        assert_eq!(guard_elision_plan(plan.clone(), &h), plan);
    }

    /// 构造一条 `tool_use` 消息（护栏靠它拿候选的文件路径）。
    fn tool_use_msg(id: &str, file_path: &str) -> Value {
        json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": file_path}}
        ]})
    }

    /// 构造一条带 `tool_use_id` 的 `tool_result` 消息。
    fn tool_result_for(id: &str, text: &str) -> Value {
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": text}
        ]})
    }



    /// 最近一轮提到过的文件 ⇒ 不瘦身；只提到别的文件 ⇒ 照旧。
    #[test]
    fn guard_protects_files_referenced_in_the_recent_tail() {
        let mut h = vec![
            tool_use_msg("t1", "notes/a.md"),
            tool_result_for("t1", &"x".repeat(50_000)),
            tool_use_msg("t2", "notes/c.md"),
            tool_result_for("t2", &"y".repeat(30_000)),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            h.push(json!({"role": "user", "content": [{"type": "text", "text": format!("继续看 notes/a.md 第 {i} 段")}]}));
        }
        let plan = plan_with(vec![(1, 0, 50_000), (3, 0, 30_000)], 100);
        let out = guard_elision_plan(plan, &h);
        assert_eq!(out.picked, vec![(3, 0, 30_000)], "被引用的 a.md 应保留");
    }



    /// 最近一轮只提到别的文件 ⇒ 逐字段原样。
    #[test]
    fn guard_does_not_protect_unrelated_files() {
        let mut h = vec![
            tool_use_msg("t1", "notes/a.md"),
            tool_result_for("t1", &"x".repeat(50_000)),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            h.push(json!({"role": "user", "content": [{"type": "text", "text": format!("继续看 notes/b.md 第 {i} 段")}]}));
        }
        let plan = plan_with(vec![(1, 0, 50_000)], 100);
        assert_eq!(guard_elision_plan(plan.clone(), &h), plan);
    }

    /// 造一段历史：`tool_chars` 大小的 tool_result 躺在**瘦身范围**里，其后是
    /// `COMPACT_KEEP_TAIL` 条 `tail_chars` 大小的文本消息（都在保留尾部里）。
    ///
    /// 尾部大小是构造「净亏」局面的旋钮：尾部**不是候选**（不在瘦身范围），瘦身也不动它，
    /// 所以它只进 Δ —— `tail_chars × COMPACT_KEEP_TAIL > tool_chars` 就是「省小废大」。
    /// 2026-10-01 起这段历史**必须带工具名**：工具分级瘦身靠 `tool_use_id` 反查
    /// `tool_use.name`，而配不出名字的结果一律不瘦（`elidable_tool(None) == false`）。
    /// 这不是测试的权宜之计 —— 真实历史里端点**硬校验** `tool_use`/`tool_result` 的配对，
    /// 所以造数据必须照真实形态来。副作用：tool_result 的下标从 1 变成 **2**。
    fn history_for_elide(tool_chars: usize, tail_chars: usize) -> (Vec<Value>, Value) {
        history_for_elide_tool("Read", tool_chars, tail_chars)
    }

    // ── CMD-129B：按 Todo 里程碑折叠只读探查块 ────────────────────────

    /// 造一段「一个待办期间」的历史：Read/Grep 的大块 + 一条 Edit 回执 + 一条验证命令。
    fn todo_span_history() -> Vec<Value> {
        vec![
            json!({"role":"user","content":[{"type":"text","text":"做第一件事"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"a.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"r1","content":"R".repeat(9_000)}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"g1","name":"Grep","input":{"pattern":"x"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"g1","content":"G".repeat(8_000)}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"a.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"e1","content":"EDIT-RECEIPT-KEEP-ME"}
            ]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"c1","name":"PowerShell","input":{"command":"cargo test"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"c1","content":"VERIFY-RESULT-KEEP-ME"}
            ]}),
        ]
    }



    /// 只读探查块折成桩；写类回执与验证输出**原样保留**；消息条数与配对不变。
    #[test]
    fn fold_shrinks_read_only_probes_and_keeps_receipts() {
        let mut history = todo_span_history();
        let len_before = history.len();
        let outcome = fold_completed_todo_span(&mut history, 1, len_before, "改标题");

        assert_eq!(outcome.folded_tool_results, 2, "Read + Grep 两条可折叠");
        assert!(outcome.is_effective(), "确实省了字符才算有效折叠");
        assert_eq!(history.len(), len_before, "绝不增删消息（配对不能坏）");

        for (idx, id) in [(2usize, "r1"), (4usize, "g1")] {
            let body = history[idx]["content"][0]["content"].as_str().unwrap();
            assert!(body.starts_with("[里程碑]"), "{id} 应换成里程碑桩");
            assert!(
                body.chars().count() <= TODO_FOLD_STUB_MAX_CHARS,
                "{id} 桩必须 <= {TODO_FOLD_STUB_MAX_CHARS} 字符"
            );
        }
        assert_eq!(
            history[6]["content"][0]["content"].as_str().unwrap(),
            "EDIT-RECEIPT-KEEP-ME"
        );
        assert_eq!(
            history[8]["content"][0]["content"].as_str().unwrap(),
            "VERIFY-RESULT-KEEP-ME"
        );
        assert_eq!(history[1]["content"][0]["name"].as_str().unwrap(), "Read");
        assert_eq!(history[3]["content"][0]["name"].as_str().unwrap(), "Grep");
    }



    /// 区间之外（冻结前缀 / 更早待办）一律不碰。
    #[test]
    fn fold_only_touches_the_given_span() {
        let mut history = vec![
            json!({"role":"system","content":"SYSTEM-PREFIX-KEEP"}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"old","name":"Read","input":{"file_path":"old.rs"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"old","content":"O".repeat(9_000)}
            ]}),
        ];
        history.extend_from_slice(&todo_span_history()[1..]);
        let prefix_before = history[0].to_string();
        let old_block = history[2]["content"][0]["content"]
            .as_str()
            .unwrap()
            .to_string();

        let span_end = history.len();
        let outcome = fold_completed_todo_span(&mut history, 3, span_end, "第二件事");
        assert_eq!(outcome.folded_tool_results, 2);
        assert_eq!(history[0].to_string(), prefix_before, "系统前缀不能动");
        assert_eq!(
            history[2]["content"][0]["content"].as_str().unwrap(),
            old_block,
            "区间外的更早待办块不能动"
        );
    }



    /// 已经折过的不再折（桩里套桩 = 纯浪费），空区间也不产出事件。
    #[test]
    fn fold_is_idempotent_and_ignores_empty_spans() {
        let mut history = todo_span_history();
        let len = history.len();
        let first = fold_completed_todo_span(&mut history, 1, len, "改标题");
        assert_eq!(first.folded_tool_results, 2);
        let second = fold_completed_todo_span(&mut history, 1, len, "改标题");
        assert_eq!(second.folded_tool_results, 0, "已折叠的不再折叠");
        assert!(!second.is_effective());

        let empty = fold_completed_todo_span(&mut history, 5, 5, "x");
        assert!(!empty.is_effective());
    }



    /// 阈值输入只数「可折叠的只读结果」，写类回执与验证输出不计入。
    #[test]
    fn foldable_chars_counts_only_read_only_probes() {
        let history = todo_span_history();
        assert_eq!(
            foldable_chars_since(&history, 0),
            17_000,
            "9k + 8k = 17k；回执 / 验证输出不计"
        );
        assert_eq!(foldable_chars_since(&history, history.len()), 0);
    }



    /// 里程碑桩确定性且带硬上限。
    #[test]
    fn milestone_stub_is_deterministic_and_capped() {
        let a = todo_milestone_stub("改标题", "Read", 9_000);
        let b = todo_milestone_stub("改标题", "Read", 9_000);
        assert_eq!(a, b, "同输入恒同输出");
        assert!(a.chars().count() <= TODO_FOLD_STUB_MAX_CHARS);
        assert!(a.contains("改标题"));
        assert!(!a.contains("重跑"), "桩里不许出现「重跑即可恢复」这类诱导措辞");

        let long = todo_milestone_stub(&"长".repeat(500), "Read", 1);
        assert!(long.chars().count() <= TODO_FOLD_STUB_MAX_CHARS);
    }



    /// 可折叠集合是闭集：写类回执 / 验证命令 / 未知工具都不许折。
    #[test]
    fn foldable_tool_whitelist_is_closed() {
        for ok in ["Read", "Grep", "Glob", "ListDir"] {
            assert!(todo_foldable_tool(Some(ok)), "{ok} 是可重现的只读探查");
        }
        for no in [
            "Edit",
            "Write",
            "ApplyPatch",
            "NotebookEdit",
            "Cmd",
            "PowerShell",
            "Agent",
            "TodoWrite",
        ] {
            assert!(!todo_foldable_tool(Some(no)), "{no} 绝不许折");
        }
        assert!(!todo_foldable_tool(None), "认不出工具名 ⇒ 保守不折");
    }

    /// 同上，但指定工具名 —— 用来钉「哪些工具的结果可瘦」这条纪律。
    fn history_for_elide_tool(
        tool_name: &str,
        tool_chars: usize,
        tail_chars: usize,
    ) -> (Vec<Value>, Value) {
        let big = json!("x".repeat(tool_chars));
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"tu1","name":tool_name,"input":{"file_path":"x"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tu1","content":big.clone()}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"user","content":[
                {"type":"text","text":format!("t{i}:{}", "y".repeat(tail_chars))}
            ]}));
        }
        (history, big)
    }



    /// 成本模型（A15）：**省下的 < 废掉的** ⇒ 一个字都不许动。
    ///
    /// 旧闸门只看「可省体积 ÷ 上下文体积」，看不见**代价的位置** —— 这里刻意造出
    /// 「总量很小、但被改的那条后面拖着一整段」（省 3000 / 废 2.4 万）：旧闸门会放行，
    /// 新模型必须否决 —— 放行就是白废一段前缀缓存（A15 的起因）。
    #[test]
    fn elide_is_skipped_when_it_costs_more_than_it_saves() {
        let (mut history, big) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 0, "省 3000 废 2.4 万 ⇒ 判为省小废大，不该动手");
        assert_eq!(out.dropped, 0, "瘦身档永不丢弃整条消息");
        assert_eq!(history[2]["content"][0]["content"], big, "历史必须逐字节原样保留");
    }



    /// 成本模型：**省下的 > 废掉的** ⇒ 动手。
    #[test]
    fn elide_proceeds_when_it_saves_more_than_it_costs() {
        let (mut history, big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 1);
        assert_ne!(history[2]["content"][0]["content"], big);
        let text = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(text.starts_with("[已折叠]"), "瘦身后要留下事实定位串：{text}");
        assert!(text.contains("Read"), "定位串必须带工具名：{text}");
        assert!(!text.contains("re-run to recover"), "绝不诱导模型重跑：{text}");
    }



    /// CMD-075：被折叠的 `tool_result` 留下的是**事实定位串**（工具名 + 参数），
    /// 不是诱导模型重跑的占位语。范围参数要收成 `path:start-end`。
    #[test]
    fn elided_locator_is_factual_and_never_says_rerun() {
        let locator = elided_locator(
            "Read",
            &json!({"file_path": "pet.rs", "offset": 2730, "limit": 71}),
        );
        assert_eq!(locator, "[已折叠] Read pet.rs:2730-2800");

        let locator = elided_locator("Grep", &json!({"pattern": "Escape", "path": "src"}));
        assert_eq!(locator, "[已折叠] Grep \"Escape\" in src");

        let locator = elided_locator("Grep", &json!({"pattern": "Escape"}));
        assert_eq!(locator, "[已折叠] Grep \"Escape\"");

        let locator = elided_locator("Cmd", &json!({"command": "cargo test --bins"}));
        assert!(locator.starts_with("[已折叠] Cmd cargo test --bins"), "{locator}");
        assert!(!locator.contains("re-run to recover"), "绝不写重跑诱导语：{locator}");
    }



    /// CMD-075：纯机械瘦身（只折叠旧工具结果、没丢消息也没摘要）
    /// ⇒ 不生成任何占位结论，也不该给用户弹 `context_compacted` 卡片。
    #[test]
    fn mechanical_elision_writes_no_placeholder_conclusions_and_no_card() {
        let cfg = cfg_for_tests();
        let dir = std::env::temp_dir().join(format!("lunac-concl-elide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let (mut history, big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert!(out.elided > 0, "这组数据必须真的折叠了工具结果");
        assert_eq!(out.dropped, 0, "Elide 档永不丢整条消息");

        let folded = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(folded.starts_with("[已折叠] Read x"), "原位要留事实定位串：{folded}");
        assert_ne!(history[2]["content"][0]["content"], big);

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
        assert!(restored.summary.is_empty(), "没丢消息就不该有摘要");
        assert!(conclusions::load(&dir, tools::MemoryScope::Global).is_empty(),
            "机械瘦身不得写占位结论");

        let blob = serde_json::to_string(&history).unwrap();
        assert!(!blob.contains("re-run to recover"), "历史里不得出现重跑诱导语");
        assert!(!blob.contains("consulted earlier"), "历史里不得出现占位结论");
        assert!(
            !should_emit_compaction_card(out.elided, out.dropped, None),
            "纯机械瘦身不得弹伪造的结论卡片"
        );
        // 真摘要 / 真丢弃仍要发卡片；手动 0/0 回执也保留。
        assert!(should_emit_compaction_card(2, 3, Some("## Goal\n继续")));
        assert!(should_emit_compaction_card(0, 0, None));

        let _ = std::fs::remove_dir_all(&dir);
    }



    /// 成本模型只动**净收益最大**的那一段：靠前那条大块若「连累的后缀太长」就留着不动。
    ///
    /// 这正是 backlog 候选手段②「瘦身从靠近尾部开始」的自然结果 —— 枚举「最靠前被瘦身的块」
    /// 取净收益最大的 k，不必另加规则。
    #[test]
    fn elide_picks_the_segment_with_the_best_net_gain() {
        // 两条大结果都要**配出工具名**（2026-10-01 起的工具分级，见 history_for_elide 的注）
        let mut history = vec![
            json!({"role":"user","content":[{"type":"text","text":"hi"}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"a1","name":"Read","input":{"file_path":"a"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"a1","content":"a".repeat(3_000)}
            ]}),
            // 中间夹一段**非候选**的大文本：动上面那条要连它一起作废 ⇒ 不划算
            json!({"role":"assistant","content":[{"type":"text","text":"z".repeat(50_000)}]}),
            json!({"role":"assistant","content":[
                {"type":"tool_use","id":"b1","name":"Read","input":{"file_path":"b"}}
            ]}),
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"b1","content":"b".repeat(30_000)}
            ]}),
        ];
        for i in 0..COMPACT_KEEP_TAIL {
            history.push(json!({"role":"user","content":[{"type":"text","text":format!("t{i}")}]}));
        }
        let out = compact_history(&mut history, Compact::Elide, 100_000);
        assert_eq!(out.elided, 1, "只该动净收益更大的那一条（靠后那条）");
        assert_eq!(
            history[2]["content"][0]["content"].as_str().map(str::len),
            Some(3_000),
            "靠前那条要原样留着 —— 动它得连 5 万字一起作废"
        );
        assert!(
            history[5]["content"][0]["content"].as_str().unwrap().starts_with("[已折叠]"),
            "靠后那条（后缀短 ⇒ 净收益胜出）应当被瘦身"
        );
    }



    /// `Drop` / `Force` 是防 400 的安全刚需 —— **不走成本模型**：净亏也照压。
    #[test]
    fn drop_and_force_ignore_the_cost_model() {
        let (mut history, big) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert_eq!(out.elided, 1, "Drop 是水位刚需，不许被成本模型拦下");
        assert_eq!(out.dropped, 0, "砍得动 tool_result 时不必丢整条消息");
        assert_ne!(history[2]["content"][0]["content"], big);

        let (mut history, _) = history_for_elide(3_000, 3_000);
        let out = compact_history(&mut history, Compact::Force, 100_000);
        assert_eq!(out.elided, 1, "Force 是 400 兜底，不许被成本模型拦下");
    }



    /// 工具分级瘦身（2026-10-01）：**只瘦可重现的结果**。
    ///
    /// 三组数据刻意造得完全一样（同体积、同净亏局面），唯一的变量是**工具名** ——
    /// 于是断言失败时能直接读出「是哪一类被判错了」。第三条是对照组：证明前两条
    /// 不是「什么都没发生」（否则一个恒真的 bug 也能让这个用例通过）。
    ///
    /// 用 `ElideCold` 而不是 `Drop` 验证分级本身：冷档**永不丢整条消息**，
    /// 于是「没瘦」只能归因于分级判据，不会与「整条被丢」混在一起
    /// （后者的行为单独由 `drop_still_evicts_what_the_grade_refuses_to_slim` 钉住）。
    #[test]
    fn tool_grade_keeps_subagent_reports_but_slims_reproducible_results() {
        // 子代理报告**不可重现**：子代理的中间过程不进主对话，报告是唯一产物
        let (mut history, big) = history_for_elide_tool("Agent", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 0, "压掉子代理报告 = 永久失忆，代价远高于省下的体积");
        assert_eq!(out.dropped, 0, "冷档永不丢整条消息");
        assert_eq!(history[2]["content"][0]["content"], big, "报告必须逐字节原样留着");

        // MCP 工具同理（`mcp__*` 永远不在白名单里）
        let (mut history, big) = history_for_elide_tool("mcp__github__search", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 0, "MCP 结果同样不可重现");
        assert_eq!(history[2]["content"][0]["content"], big);

        // 同一局面换成 `Read` ⇒ 该瘦
        let (mut history, big) = history_for_elide_tool("Read", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::ElideCold, 100_000);
        assert_eq!(out.elided, 1, "Read 的结果重跑一次就能拿回来，该瘦");
        assert_ne!(history[2]["content"][0]["content"], big);
    }



    /// Summarize 档：**不先瘦身**，直接把旧原文交给摘要模型（否则摘要只看到 [elided]）。
    #[test]
    fn summarize_mode_drops_raw_context_instead_of_eliding_it() {
        let (mut history, big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Summarize, 100_000);
        assert_eq!(out.elided, 0, "Summarize 不能先瘦身");
        assert!(out.dropped > 0, "Summarize 必须丢掉旧消息交给摘要");
        assert!(
            out.dropped_msgs.iter().any(|m| {
                m.to_string().contains("tool_result") && m.to_string().contains(&big.to_string())
            }),
            "被丢原文必须保留完整 tool_result，供摘要模型提取证据"
        );
    }



    /// 压缩的**顺序口径**（§待办 3-16 P1-6）：「先瘦可重取的 tool_result，再（只在瘦不下
    /// 来时）丢整条消息」。`can_drop = (elided == 0)` 那一行就是这条口径的实现 ——
    /// 这次瘦身成功 ⇒ 一条消息都不许丢，否则等于把刚省下来的又白丢一遍。
    #[test]
    fn drop_mode_elides_first_and_only_drops_when_nothing_was_elided() {
        let (mut history, _big) = history_for_elide(30_000, 1_000);
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert!(out.elided > 0, "Drop 档先瘦可重取的大块 tool_result");
        assert_eq!(out.dropped, 0, "瘦下来了就不该再丢整条消息");
        assert!(
            history.iter().any(|m| {
                m["content"][0]["content"]
                    .as_str()
                    .map(|s| s.starts_with("[已折叠]"))
                    .unwrap_or(false)
            }),
            "原位置应换成指针块，而不是把消息删掉"
        );
    }



    /// ⚠️ **已知权衡，如实钉住**（2026-10-01；2026-10-14 补注）：`Drop` 档是 0.95 水位的
    /// **安全刚需** —— 「挤不出来（瘦不动）就丢整条消息」。所以**工具分级（elidable 那一层）
    /// 拦不住丢弃**：不可瘦的结果在 `Drop` 档下仍然可能被整条丢掉。
    ///
    /// 2026-10-14 的语义分层（S0）给 Drop **加了一层按层排序**，但它只保护 **L1 / L4**
    /// （用户诉求 / 失败证据）；`Agent` 报告这类**不可重取批量结果 = L6**，仍属「优先丢弃」
    /// 的层 ⇒ 本用例的结论不变。**写在这里是为了防止以后误以为「子代理报告永不丢」**。
    #[test]
    fn drop_still_evicts_what_the_grade_refuses_to_slim() {
        let (mut history, _) = history_for_elide_tool("Agent", 30_000, 1_000);
        let out = compact_history(&mut history, Compact::Drop, 100_000);
        assert_eq!(out.elided, 0, "分级不许瘦它");
        assert!(out.dropped > 0, "瘦不动 ⇒ Drop 档转而丢整条消息（安全刚需）");
    }


