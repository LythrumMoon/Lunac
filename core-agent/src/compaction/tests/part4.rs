// core-agent/src/compaction/tests/part4.rs
//
// 由 compaction/tests.rs `include!` 拼入 `mod tests`；不是独立模块。
//
// Track 3.1（主 AI 防超窗校准：有效输入预算 / 0.78–0.88 水位 / 400 自适应窗口下调）
// 与 Track 3.2（`LUNAC_PET_SLOT=1` 桌宠 16k–24k 滚动压缩）的单测。

    // ── Track 3.1：有效输入预算 ────────────────────────────────────

    /// 有效输入预算必须先扣掉「输出 + 系统提示词 / 工具 Schema」固定开销，
    /// 并且对极小窗口有安全下限（不能下溢为 0）。
    #[test]
    fn effective_input_budget_reserves_fixed_overhead() {
        // 固定开销落在设计区间 12k–16k。
        assert!(
            EFFECTIVE_INPUT_OVERHEAD_TOKENS >= 12_000
                && EFFECTIVE_INPUT_OVERHEAD_TOKENS <= 16_000,
            "固定开销应在 12_000–16_000，实际 {}",
            EFFECTIVE_INPUT_OVERHEAD_TOKENS
        );
        assert_eq!(
            EFFECTIVE_INPUT_OVERHEAD_TOKENS,
            RESERVED_OUTPUT_TOKENS + RESERVED_PROMPT_SCHEMA_TOKENS
        );
        // 常规窗口：正好扣掉固定开销。
        let total = 128_000u64;
        let eff = effective_input_budget_for(total);
        assert_eq!(eff, total - EFFECTIVE_INPUT_OVERHEAD_TOKENS);
        // 防超窗：实测输入 0.80 × 总窗口 —— 旧口径（分母 = 总窗口）仍在丢弃水位以下，
        // 新口径（分母 = 有效输入预算）已经过了 0.88 丢弃线 ⇒ 会提前压，不会顶穿硬上限。
        let measured = (total as f64 * 0.80) as u64;
        let old_ratio = measured as f64 / total as f64;
        let new_ratio = measured as f64 / eff as f64;
        assert!(old_ratio < DROP_RATIO, "旧口径 {old_ratio} 应低于丢弃水位");
        assert!(
            new_ratio > DROP_RATIO,
            "新口径 {new_ratio} 应已超过丢弃水位（这才是防止 400 的关键）"
        );

        // 极小窗口：永不下溢为 0，也永不超过窗口本身。
        for window in [1u64, 8_000, 16_000, 32_000] {
            let e = effective_input_budget_for(window);
            assert!(e >= 1, "window={window} 的有效预算下溢为 0");
            assert!(e <= window, "window={window} 的有效预算大于窗口");
        }
        // 8k 极小窗口：预留按可用空间收缩，保底 = 下限 8_000 / 2 = 4_000。
        assert_eq!(effective_input_budget_for(8_000), 4_000);
        assert_eq!(effective_input_budget_for(0), 0);

        // 真实会话里的有效输入预算必须落在 (0, 总窗口] 内。
        let live = effective_input_budget();
        assert!(live > 0 && live <= max_context_tokens());
    }

    /// Track 3.1：水位线前移 —— 瘦身 0.72 不动，摘要 0.85 → 0.78，丢弃 0.95 → 0.88。
    #[test]
    fn waterlines_move_forward_to_078_and_088() {
        assert_eq!(ELIDE_RATIO, 0.72);
        assert_eq!(SUMMARY_RATIO, 0.78);
        assert_eq!(DROP_RATIO, 0.88);
        assert!(ELIDE_RATIO < SUMMARY_RATIO, "瘦身必须先于摘要");
        assert!(SUMMARY_RATIO < HIGH_WATERLINE_RATIO, "高水位覆盖档在摘要水位之上");
        assert!(HIGH_WATERLINE_RATIO < DROP_RATIO, "高水位覆盖档在紧急丢弃线之下");
    }

    /// Track 3.1：400 超窗后按 `triggered_tokens × 0.85` 下调会话窗口上限（保底 16_000）。
    #[test]
    fn overflow_400_downgrades_runtime_context_limit() {
        // 128k 窗口 + 触发体积 100k ⇒ 100_000 × 0.85 = 85_000。
        assert_eq!(downgraded_context_limit(128_000, 100_000), 85_000);
        // 取 min：当前上限已经更小时保持不动（只降不升）。
        assert_eq!(downgraded_context_limit(64_000, 100_000), 64_000);
        // 保底 16_000：触发体积再小也不把窗口砍到保底以下。
        assert_eq!(downgraded_context_limit(128_000, 10_000), 16_000);
        assert_eq!(downgraded_context_limit(128_000, 1), 16_000);
        assert_eq!(OVERFLOW_DOWNGRADE_FLOOR_TOKENS, 16_000);
        assert_eq!(OVERFLOW_DOWNGRADE_FACTOR, 0.85);
        // 体积未知（0）⇒ 不动（拿未知数砍窗口只会把宽裕的会话误砍成 16k）。
        assert_eq!(downgraded_context_limit(128_000, 0), 128_000);
        // 当前上限本身就小于保底 ⇒ 不被抬高。
        assert_eq!(downgraded_context_limit(8_000, 1), 8_000);

        // 用当前运行时上限算（不写全局）：结果必须 <= 当前上限，且符合公式。
        let current = max_context_tokens();
        let triggered = current / 2;
        let expected = (((triggered as f64) * OVERFLOW_DOWNGRADE_FACTOR) as u64)
            .max(OVERFLOW_DOWNGRADE_FLOOR_TOKENS);
        assert_eq!(lowered_context_limit(triggered), current.min(expected));
        let recalculated = lowered_context_limit(triggered);
        assert!(recalculated <= current, "自适应下调只能降、不能升");
    }

    // ── Track 3.2：桌宠 16k–24k 专属滚动压缩 ──────────────────────

    fn pet_msg(role: &str, text: &str) -> Value {
        json!({ "role": role, "content": [{ "type": "text", "text": text }] })
    }

    /// 一轮「手动聊天」（用户 + 助手各一条）。
    fn pet_manual_turn(i: usize, body: &str) -> Vec<Value> {
        vec![
            pet_msg("user", &format!("手动聊天 #{i}：{body}")),
            pet_msg("assistant", &format!("回你 #{i}：{body}")),
        ]
    }

    /// 一轮瞬时感知噪音（主动看屏 / 触摸）。
    fn pet_transient_turn(i: usize, touch: bool) -> Vec<Value> {
        let marker = if touch { "[桌宠触摸]" } else { "[桌宠主动看屏]" };
        vec![
            pet_msg(
                "user",
                &format!("{marker} 事件类型: pet_probe 你正在实时陪伴用户 #{i}"),
            ),
            pet_msg("assistant", &format!("（瞬时反应 #{i}）")),
        ]
    }

    fn pet_push(history: &mut Vec<Value>, round: Vec<Value>) {
        history.extend(round);
    }

    fn pet_all_text(history: &[Value]) -> String {
        history
            .iter()
            .map(|m| m.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn pet_slot_flag_is_read_from_env_value() {
        assert!(pet_slot_requested(Some("1")));
        assert!(pet_slot_requested(Some("true")));
        assert!(!pet_slot_requested(Some("0")));
        assert!(!pet_slot_requested(Some("")));
        assert!(!pet_slot_requested(None));
        // 测试进程不设 `LUNAC_PET_SLOT` ⇒ 主 AI 路径不走桌宠分支。
        if std::env::var(PET_SLOT_ENV).is_err() {
            assert!(
                !crate::pet_slot_enabled(),
                "未设 LUNAC_PET_SLOT 时不得启用桌宠分支"
            );
        }
    }

    /// 桌宠水位就是 16k–24k：未过软水位时一个字都不动。
    #[test]
    fn pet_waterlines_are_16k_and_24k_and_idle_below_soft() {
        assert_eq!(PET_SOFT_TOKENS, 16_000);
        assert_eq!(PET_HARD_TOKENS, 24_000);
        assert!(PET_SOFT_TOKENS < PET_HARD_TOKENS);
        assert_eq!(PET_KEEP_MANUAL_ROUNDS, 8);
        assert!(PET_KEEP_RECENT_TRANSIENT >= 1 && PET_KEEP_RECENT_TRANSIENT <= 2);

        let mut history = Vec::new();
        pet_push(&mut history, pet_manual_turn(1, "今天天气不错"));
        pet_push(&mut history, pet_transient_turn(1, false));
        assert!(pet_history_tokens(&history) < PET_SOFT_TOKENS);
        let before = history.clone();
        let out = pet_compact_history(&mut history);
        assert!(!out.moved(), "未过软水位不得改动历史");
        assert_eq!(history, before, "未过软水位历史必须逐字节不变");
    }

    /// 步骤 ①：过旧的瞬时看屏 / 触摸轮次连同助手回复一起丢，只留最近 2 轮。
    #[test]
    fn pet_drops_old_transient_look_and_touch_rounds() {
        let mut history = Vec::new();
        pet_push(&mut history, pet_manual_turn(1, "第一轮手动"));
        pet_push(&mut history, pet_transient_turn(1, false)); // 看屏（旧）
        pet_push(&mut history, pet_transient_turn(2, true)); // 触摸（旧）
        pet_push(&mut history, pet_manual_turn(2, "第二轮手动"));
        pet_push(&mut history, pet_transient_turn(3, false)); // 看屏（留）
        pet_push(&mut history, pet_transient_turn(4, true)); // 触摸（留）
        let tokens_before = pet_history_tokens(&history);

        // 小水位钉住策略：软 = 1 token（必触发），硬 = 极大（不走封顶）。
        let out = pet_compact_history_with_waterlines(&mut history, 1, 1_000_000);
        assert_eq!(out.dropped_transient_rounds, 2, "只丢最旧的 2 轮瞬时感知");
        assert_eq!(out.tokens_before, tokens_before);
        assert!(out.tokens_after < out.tokens_before, "丢完必须变小");
        assert!(out.moved());

        // 最近 2 轮瞬时感知保留（含它们的助手回复）；最旧的 2 轮连回复一起消失。
        let text = pet_all_text(&history);
        assert!(!text.contains("瞬时反应 #1"), "旧看屏轮次必须整轮丢弃");
        assert!(!text.contains("瞬时反应 #2"), "旧触摸轮次必须整轮丢弃");
        assert!(text.contains("瞬时反应 #3"), "最近第 2 轮瞬时必须保留");
        assert!(text.contains("瞬时反应 #4"), "最新瞬时轮必须保留");
        // 手动对话轮一条不少、顺序不变。
        assert!(text.contains("手动聊天 #1"), "手动对话不得被丢");
        assert!(text.contains("手动聊天 #2"), "手动对话不得被丢");
        let manual_order: Vec<usize> = history
            .iter()
            .filter_map(|m| {
                let s = m.to_string();
                ["手动聊天 #1", "手动聊天 #2"]
                    .iter()
                    .position(|k| s.contains(k))
            })
            .collect();
        assert_eq!(manual_order, vec![0, 1], "手动轮次顺序必须保持");
        // 8 轮以内不产生剧情摘要。
        assert!(
            !history.iter().any(is_pet_story_summary_message),
            "手动轮不足 8 轮时不该折叠出剧情摘要"
        );
    }

    /// 步骤 ② + ③：最近 8 轮手动对话原文保护，更早的折叠成一条幂等 `[近期剧情摘要]`。
    #[test]
    fn pet_keeps_recent_8_manual_rounds_and_folds_older_into_summary() {
        let mut history = Vec::new();
        for i in 1..=12 {
            pet_push(&mut history, pet_manual_turn(i, "陪我聊聊今天的事"));
        }
        let before = history.len();
        let out = pet_compact_history_with_waterlines(&mut history, 1, 1_000_000);
        assert_eq!(out.folded_manual_rounds, 4, "12 轮 - 8 轮保护 = 4 轮折叠");
        assert!(out.summary_inserted, "历史前部应新插一条剧情摘要");
        assert_eq!(out.summary_at, 0, "剧情摘要必须位于历史前部");
        // 结构：1 条摘要 + 最近 8 轮 × 2 条 = 17 条。
        assert_eq!(history.len(), 1 + 8 * 2);
        assert!(history.len() < before);

        // 最近 8 轮（#5..#12）原文一字不改地保留。
        let body_text = pet_all_text(&history[1..]);
        for i in 5..=12 {
            assert!(body_text.contains(&format!("手动聊天 #{i}")), "最近 8 轮（#{i}）必须保留原文");
            assert!(body_text.contains(&format!("回你 #{i}")), "最近 8 轮的助手回复必须保留");
        }
        for i in 1..=4 {
            assert!(!body_text.contains(&format!("手动聊天 #{i}：")), "更早的手动轮（#{i}）原文应被折叠");
        }

        // 幂等 `[近期剧情摘要]`：只此一条、≤ 400 字、内容涵盖被折叠的 4 轮。
        let summaries: Vec<&Value> = history
            .iter()
            .filter(|m| is_pet_story_summary_message(m))
            .collect();
        assert_eq!(summaries.len(), 1, "摘要只能有一条");
        let summary_text = first_text_of(summaries[0]);
        assert!(summary_text.starts_with(PET_STORY_SUMMARY_HEADER));
        let body = summary_text
            .strip_prefix(PET_STORY_SUMMARY_HEADER)
            .unwrap_or_default()
            .trim();
        assert!(
            body.chars().count() <= PET_STORY_SUMMARY_MAX_CHARS,
            "剧情摘要正文必须 ≤ 400 字（实际 {}）",
            body.chars().count()
        );
        for i in 1..=4 {
            assert!(body.contains(&format!("#{i}：")), "摘要必须涵盖被折叠的第 {i} 轮");
        }
        assert!(!body.contains("#5："), "被保护的最近 8 轮不该进摘要");
    }

    /// 步骤 ③ 幂等性：再压一次是**就地合并更新**旧摘要，绝不堆叠第二条。
    #[test]
    fn pet_story_summary_is_idempotent_and_merges_in_place() {
        let mut history = Vec::new();
        for i in 1..=12 {
            pet_push(&mut history, pet_manual_turn(i, "陪我聊聊"));
        }
        let first = pet_compact_history_with_waterlines(&mut history, 1, 1_000_000);
        assert!(first.summary_inserted && !first.summary_updated);
        assert_eq!(
            history.iter().filter(|m| is_pet_story_summary_message(m)).count(),
            1
        );

        // 又聊了 4 轮（#13..#16）⇒ 又超软水位 ⇒ 再次滚动压缩。
        for i in 13..=16 {
            pet_push(&mut history, pet_manual_turn(i, "又聊了"));
        }
        let second = pet_compact_history_with_waterlines(&mut history, 1, 1_000_000);
        assert!(second.summary_updated, "已有旧摘要必须就地合并更新");
        assert!(!second.summary_inserted, "不得再插第二条摘要");
        assert_eq!(second.folded_manual_rounds, 4, "这次折叠 #5..#8 四轮");
        assert_eq!(
            history.iter().filter(|m| is_pet_story_summary_message(m)).count(),
            1,
            "历史里永远只有一条剧情摘要"
        );
        let summary_text = first_text_of(
            history
                .iter()
                .find(|m| is_pet_story_summary_message(m))
                .expect("摘要必须还在"),
        );
        let body = summary_text
            .strip_prefix(PET_STORY_SUMMARY_HEADER)
            .unwrap_or_default()
            .trim();
        assert!(body.chars().count() <= PET_STORY_SUMMARY_MAX_CHARS);
        // 旧摘要的剧情仍在（合并不是替换），新折叠的 #5..#8 也在。
        assert!(body.contains("#1："), "旧摘要内容必须保留（就地合并）");
        assert!(body.contains("#8："), "新折叠的轮次必须并进同一条摘要");
        // 最近 8 轮（#9..#16）原文仍在。
        let text = pet_all_text(&history);
        for i in 9..=16 {
            assert!(text.contains(&format!("手动聊天 #{i}")), "最近 8 轮（#{i}）必须保留原文");
        }
    }

    /// 硬水位（24k）保险：仍超硬水位时按单条正文封顶（保留头尾、不丢整轮）。
    #[test]
    fn pet_hard_waterline_caps_single_message_body_without_dropping_rounds() {
        let huge = "聊".repeat(5_000);
        let mut history = vec![
            pet_msg("user", &huge),
            pet_msg("assistant", "好"),
        ];
        let before = pet_history_tokens(&history);
        assert!(before > 700, "夹具必须超过硬水位（实际 {before}）");
        // 软 = 100 / 硬 = 700：只有一个手动轮（≤ 8 轮，无可折叠）⇒ 走封顶保险。
        let out = pet_compact_history_with_waterlines(&mut history, 100, 700);
        assert_eq!(out.trimmed_messages, 1, "只该截断那条超长正文");
        assert_eq!(out.dropped_messages, 0, "不得丢任何一轮（含被保护的最近 8 轮）");
        assert_eq!(history.len(), 2, "轮次结构必须原样保留");
        assert!(
            out.tokens_after <= 700,
            "封顶后必须回落到硬水位以内（实际 {}）",
            out.tokens_after
        );
        assert!(out.tokens_after < out.tokens_before);
        let text = pet_all_text(&history);
        assert!(text.contains("…（已截断）…"), "截断必须留下可见标记");
        assert!(text.contains("好"), "助手回复不得被丢");
    }

    /// 回滚锚点：摘要新插在锚点之前 ⇒ 锚点后移一条；被移除的消息落在锚点前 ⇒ 锚点相应减小。
    #[test]
    fn pet_rollback_anchor_follows_summary_insert_and_removals() {
        let out = PetCompactOutcome {
            removed: vec![0, 1, 2, 3],
            summary_inserted: true,
            inserted_at: 0,
            ..Default::default()
        };
        // base = 6：4 条被删的消息都在它前面 ⇒ 6 - 4 = 2；摘要插在下标 0（<= 2）⇒ +1 = 3。
        assert_eq!(adjust_pet_rollback_anchor(6, &out), 3);
        // 摘要就地更新（不插入）⇒ 只减被删的部分。
        let merged = PetCompactOutcome {
            removed: vec![0, 1],
            summary_updated: true,
            ..Default::default()
        };
        assert_eq!(adjust_pet_rollback_anchor(5, &merged), 3);
        // 什么都没动 ⇒ 锚点不变。
        assert_eq!(adjust_pet_rollback_anchor(4, &PetCompactOutcome::default()), 4);
    }
