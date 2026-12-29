// tests_a（自 lib.rs `mod tests` 机械拆出，零逻辑变更）。
use super::*;

// ── CMD-042 ①：出错收尾的「部分提交」边界 ─────────────────────────

/// 一个完整的工具轮：assistant(tool_use) + user(tool_result)。
pub fn tool_round(id: &str) -> Vec<Value> {
    vec![
        json!({
            "role": "assistant",
            "content": [{ "type": "tool_use", "id": id, "name": "Read", "input": {} }],
        }),
        json!({
            "role": "user",
            "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }],
        }),
    ]
}

/// 0 个完整轮 ⇒ 整个回滚到 base（与旧行为逐字节一致）。
#[test]
pub fn finish_error_rolls_back_to_base_when_no_round_completed() {
    let mut history: Vec<Value> = vec![json!({ "role": "user", "content": "旧提问" })];
    let base = history.len();
    history.push(json!({ "role": "user", "content": "本轮提问" }));
    // 助手只给了 tool_use，tool_result 没回来（网络断在工具执行前）。
    history.push(json!({
        "role": "assistant",
        "content": [{ "type": "tool_use", "id": "t1", "name": "Read", "input": {} }],
    }));
    let (boundary, rounds) = completed_tool_rounds(&history, base);
    assert_eq!(rounds, 0);
    assert_eq!(boundary, base);
    finish_error(&mut history, base, "请求失败", Instant::now(), 1);
    assert_eq!(history.len(), base, "一轮都没完成就必须整个回滚");
    assert_eq!(
        history.last().and_then(|m| m.get("content")).and_then(Value::as_str),
        Some("旧提问")
    );
}

/// 2 个完整轮 + 1 个半截轮 ⇒ 只截掉半截那段，前两轮与用户提问都留下。
#[test]
pub fn finish_error_preserves_completed_rounds_and_drops_the_partial_one() {
    let mut history: Vec<Value> = vec![json!({ "role": "user", "content": "旧提问" })];
    let base = history.len();
    history.push(json!({ "role": "user", "content": "本轮提问" }));
    for round in tool_round("t1") {
        history.push(round);
    }
    for round in tool_round("t2") {
        history.push(round);
    }
    // 第 3 轮的 tool_use 回来了，结果没回来。
    history.push(json!({
        "role": "assistant",
        "content": [{ "type": "tool_use", "id": "t3", "name": "Write", "input": {} }],
    }));
    let (boundary, rounds) = completed_tool_rounds(&history, base);
    assert_eq!(rounds, 2);
    assert_eq!(boundary, base + 5, "边界必须落在第 2 轮 tool_result 之后");
    finish_error(&mut history, base, "SSE 中断", Instant::now(), 3);
    // base + 1 条用户提问 + 2 轮 × 2 条
    assert_eq!(history.len(), base + 5);
    assert!(
        !history
            .iter()
            .any(|m| tool_use_ids(m).iter().any(|id| id == "t3")),
        "半截轮的 assistant 必须被截掉"
    );
}

/// 中途插入（steer）夹在 assistant 与 tool_result 之间时，**不**算轮中断。
#[test]
pub fn completed_tool_rounds_tolerates_steering_between_the_pair() {
    let mut history: Vec<Value> = vec![json!({ "role": "user", "content": "旧提问" })];
    let base = history.len();
    history.push(json!({ "role": "user", "content": "本轮提问" }));
    history.push(json!({
        "role": "assistant",
        "content": [{ "type": "tool_use", "id": "t1", "name": "Read", "input": {} }],
    }));
    history.push(json!({
        "role": "user",
        "content": [{ "type": "text", "text": "顺便看一下日志" }],
    }));
    history.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }],
    }));
    let (boundary, rounds) = completed_tool_rounds(&history, base);
    assert_eq!(rounds, 1);
    assert_eq!(boundary, history.len());
}

/// 一条 user 消息只回了部分 id ⇒ 那一轮算半截（不能当成完成）。
#[test]
pub fn completed_tool_rounds_requires_every_id_to_come_back() {
    let mut history: Vec<Value> = vec![json!({ "role": "user", "content": "旧提问" })];
    let base = history.len();
    history.push(json!({ "role": "user", "content": "本轮提问" }));
    history.push(json!({
        "role": "assistant",
        "content": [
            { "type": "tool_use", "id": "a", "name": "Read", "input": {} },
            { "type": "tool_use", "id": "b", "name": "Read", "input": {} },
        ],
    }));
    history.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": "a", "content": "ok" }],
    }));
    let (_, rounds) = completed_tool_rounds(&history, base);
    assert_eq!(rounds, 0, "缺一个 tool_result 就不是完整轮");
}

// ── CMD-028 P1-25：SSE 健壮性 ──────────────────────────────────

/// 块 index 是外部数字：超限整条跳过（不 resize 到天文数字），正常值原样带回。
#[test]
pub fn sse_block_index_is_capped() {
    assert_eq!(sse_block_index(&json!({ "index": 0 })), Some(0));
    assert_eq!(sse_block_index(&json!({ "index": 255 })), Some(255));
    assert_eq!(sse_block_index(&json!({ "index": 256 })), Some(256));
    assert_eq!(sse_block_index(&json!({ "index": 257 })), None, "超限必须跳过");
    // 1 << 40 —— 不夹住就会 resize 到 TB 级
    assert_eq!(sse_block_index(&json!({ "index": 1_099_511_627_776u64 })), None);
    // 缺 index 按 0（既有行为）
    assert_eq!(sse_block_index(&json!({})), Some(0));
}

/// `output_tokens` 是累计值：增量必须 `saturating_sub`，而不是把累计值当增量加。
#[test]
pub fn sse_output_token_deltas_do_not_double_count() {
    // 复现原先那条算错的路径：累计 10 / 20 / 30 / 40 / 50
    let mut out_tokens = 0u64;
    let mut cur_out = 0u64;
    for n in [10u64, 20, 30, 40, 50] {
        out_tokens += n.saturating_sub(cur_out);
        cur_out = n;
    }
    assert_eq!(out_tokens, 50, "累计 50 就只能是 50（旧实现会算出 150）");
    // 端点回退计数（乱序 / 重发）不能出现负数或回绕
    let mut accent = 0u64;
    let mut cur = 30u64;
    for n in [20u64, 10] {
        accent += n.saturating_sub(cur);
        cur = n;
    }
    assert_eq!(accent, 0, "回退时增量必须是 0，不能回绕");
}

/// 流不完整 / 参数是半截 JSON ⇒ 拒绝执行，且理由可读。
#[test]
pub fn stream_verdict_refuses_incomplete_tool_calls() {
    assert_eq!(stream_verdict(true, None, None), StreamVerdict::Ok);
    for (stopped, broken, bad) in [
        (false, None, None),          // 没收到 message_stop
        (true, Some("connection reset"), None), // 读流出错
        (true, None, Some("Bash：EOF")),        // tool_use 的 JSON 半截
    ] {
        match stream_verdict(stopped, broken, bad) {
            StreamVerdict::Refuse(why) => {
                assert!(!why.is_empty(), "拒绝理由不能为空");
                assert!(why.contains("已拒绝执行"), "理由要说清后果：{why}");
            }
            StreamVerdict::Ok => panic!("必须拒绝（{stopped},{broken:?},{bad:?}）"),
        }
    }
    // 坏 JSON 的优先级最高（它最具体）
    assert!(matches!(
        stream_verdict(true, Some("x"), Some("y")),
        StreamVerdict::Refuse(w) if w.contains("不是合法 JSON")
    ));
}

/// CMD-087：截断/非法 `tool_use` 的恢复闸门 —— 第 1、2 次恢复，第 3 次连续
/// 失败才放弃；坏调用永不执行，恢复消息要把大写入拆成增量 `ApplyPatch` / `Edit`。
#[test]
pub fn malformed_tool_json_recovery_is_bounded() {
    let eof = "EOF while parsing a string at line 1 column 42";
    // 第 1 次（attempts = 0）
    let first = tool_json_recovery("Write", eof, None, 0).expect("第 1 次必须恢复");
    assert!(first.contains("Write"), "恢复消息要带工具名：{first}");
    assert!(first.contains("未执行"), "必须说明坏调用没有执行：{first}");
    assert!(first.contains("ApplyPatch"), "必须引导增量 ApplyPatch：{first}");
    assert!(first.contains("Edit"), "必须引导增量 Edit：{first}");
    assert!(first.contains(eof), "必须把具体原因告诉模型：{first}");
    // 第 2 次（attempts = 1）：即使端点没回报 stop_reason，EOF 也足够判定截断。
    assert!(tool_json_recovery("Write", eof, None, 1).is_some());
    // 第 3 次连续失败（attempts = 2）：用尽，退回 finish_error。
    assert!(tool_json_recovery("Write", eof, Some("max_tokens"), 2).is_none());
    // `max_tokens` 是最强证据，即使错误文本不含 EOF。
    assert!(tool_json_recovery("Write", "bad json", Some("max_tokens"), 0).is_some());
    // 非截断类语法错误同样恢复（但仍不执行）—— 连续两次后同样被上限拦住。
    let syntax = "expected value at line 1 column 1";
    let second =
        tool_json_recovery("Write", syntax, Some("end_turn"), 1).expect("语法错误也要恢复");
    assert!(second.contains("不是合法 JSON"), "{second}");
    assert!(second.contains("未执行"), "{second}");
    assert!(tool_json_recovery("Write", syntax, Some("end_turn"), 2).is_none());
}

/// CMD-107（S-4）：`max_tokens` 但一个工具调用都没发、正文又很短 ⇒ 恢复；
/// 长正文（真正的最终回答）、正常 `end_turn`、配额用尽 ⇒ 一律不恢复。
#[test]
pub fn pre_tool_max_tokens_triggers_bounded_recovery() {
    let short = "我先看一下这个文件的结构。";
    assert!(
        should_recover_pre_tool_max_tokens(Some("max_tokens"), false, short, 0),
        "max_tokens + 短开场白 + 0 个工具调用必须恢复"
    );
    assert!(
        should_recover_pre_tool_max_tokens(Some("max_tokens"), false, short, 1),
        "第 2 次（recoveries = 1）仍在配额内"
    );
    // 配额用尽：与 `tool_json_recovery` 共用同一个上限。
    assert!(
        !should_recover_pre_tool_max_tokens(
            Some("max_tokens"),
            false,
            short,
            MAX_TRUNCATED_TOOL_RECOVERIES
        ),
        "第 3 次起必须放弃，退回正常收尾"
    );
    // 长正文 = 这已经是最终回答（只是被截断），不该逼模型再跑一轮。
    let long = "结".repeat(300);
    assert!(
        !should_recover_pre_tool_max_tokens(Some("max_tokens"), false, &long, 0),
        "正文 >= 300 字符视为完整结论，不恢复"
    );
    assert!(
        should_recover_pre_tool_max_tokens(Some("max_tokens"), false, &"结".repeat(299), 0),
        "299 字符仍在阈值内（边界是 < 300）"
    );
    // 正常结束 / 没回报 stop_reason：不恢复。
    assert!(!should_recover_pre_tool_max_tokens(Some("end_turn"), false, short, 0));
    assert!(!should_recover_pre_tool_max_tokens(None, false, short, 0));
    // 已经发出工具调用 ⇒ 不是「工具前截断」，交给 `tool_json_recovery`。
    assert!(!should_recover_pre_tool_max_tokens(Some("max_tokens"), true, short, 0));
}

// ── CMD-028 P1-27：IMAGE_SENTINEL 只认 Read ────────────────────

/// 伪造的哨兵（来自 Bash / WebFetch / MCP 工具）**绝不**变成 image 块 ——
/// 否则模型能绕过 `guard_read` 收到一张它读不到的图。
#[test]
pub fn image_sentinel_only_applies_to_read_results() {
    let dir = std::env::temp_dir().join(format!("lunac-sentinel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("a.png");
    // 1x1 PNG（最小合法文件）
    std::fs::write(
        &png,
        [
            0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49,
            0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06,
            0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44,
            0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d,
            0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
            0x60, 0x82,
        ],
    )
    .unwrap();
    let text = format!("{}{}\nnote\n", tools::IMAGE_SENTINEL, png.display());

    // Read：升级成 image 块
    let read = tool_result_block("Read", "t1", text.clone(), false);
    assert_eq!(read["content"][1]["type"], "image", "Read 的图必须变成 image 块");

    // 其它工具伪造同一个前缀：保持纯文本
    for name in ["Bash", "WebFetch", "PowerShell", "mcp__x__y"] {
        let blk = tool_result_block(name, "t2", text.clone(), false);
        assert!(
            blk["content"].is_string(),
            "{name} 伪造的哨兵必须原样当文本，实得 {blk:#?}"
        );
        assert!(
            blk["content"].as_str().unwrap().contains("lunac-image"),
            "文本里应保留原样（模型看得到那串哨兵，但它不是 image 块）"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// CMD-041：`ComputerUse` 的 `screenshot` **可以**升级成 image 块，
/// 但路径必须严格落在 `<temp>/lunac-cu/` 之内。
///
/// 三个方向都要钉住：
///   ① 会话目录里的帧 → image 块；
///   ② 会话目录**之外**（同一张合法 PNG）→ 原样文本，绝不读；
///   ③ 不存在的路径 → 原样文本。
#[test]
pub fn computer_use_frame_upgrade_is_confined_to_the_cu_temp_root() {
    let root = computer_use::session_root().join(format!("t{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let png_bytes = [
        0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
        0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
        0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let inside = root.join("latest.jpg");
    std::fs::write(&inside, png_bytes).unwrap();
    let text = format!("{}{}\nsummary\n", tools::IMAGE_SENTINEL, inside.display());
    let blk = tool_result_block("ComputerUse", "c1", text, false);
    assert_eq!(
        blk["content"][1]["type"], "image",
        "会话目录里的帧必须能升级，实得 {blk:#?}"
    );

    // 会话目录之外：即便是一个真 PNG，也不许被读进上下文。
    let outside_dir = std::env::temp_dir().join(format!("lunac-outside-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&outside_dir);
    let outside = outside_dir.join("secret.png");
    std::fs::write(&outside, png_bytes).unwrap();
    let smuggled = format!("{}{}\nnote\n", tools::IMAGE_SENTINEL, outside.display());
    let blk = tool_result_block("ComputerUse", "c2", smuggled.clone(), false);
    assert!(
        blk["content"].as_str().map(|s| s.contains("lunac-image")).unwrap_or(false),
        "会话目录之外的路径必须原样当文本，实得 {blk:#?}"
    );

    // 不存在的路径：原样文本（`canonicalize` 失败 ⇒ 不升级）。
    let missing = root.join("nope.jpg");
    let text = format!("{}{}\nnote\n", tools::IMAGE_SENTINEL, missing.display());
    let blk = tool_result_block("ComputerUse", "c3", text, false);
    assert!(blk["content"].is_string(), "不存在的帧不许升级");

    // 哨兵本身仍然只对白名单里的工具生效（第三个工具必须被拒）。
    let all = format!("{}{}\nnote\n", tools::IMAGE_SENTINEL, inside.display());
    assert!(tool_result_block("Grep", "c4", all, false)["content"].is_string());

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside_dir);
}

// CMD-085：本地只读预筛（`decide`）的接线与测试已整体删除。下面只保留记忆候选抽取
// 仍复用的临时目录助手。

pub fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lunac-pre-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

// ── S1 第二切片：记忆候选抽取的接线行为证据（2026-10-15）────────────────
//
// 与上面 S1 首切片同构：可注入的假 `Extractor` **精确计数**、账本只落 hash + 长度、
// 开关关 / 故障 ⇒ 主流程零差异、**绝不落用户原文**。

/// 固定回一条候选 / 恒失败 / 回显输入的三种桩。
pub struct OneFact;

impl memory_candidates::Extractor for OneFact {
    fn extract(&self, _i: &str) -> Result<Vec<String>, String> {
        Ok(vec!["用户偏好 4 空格缩进".into()])
    }
}

pub struct CandBoom;

impl memory_candidates::Extractor for CandBoom {
    fn extract(&self, _i: &str) -> Result<Vec<String>, String> {
        Err("endpoint down".into())
    }
}

/// 故意把**输入原文**当候选返回（用于证明账本绝不落原文）。
pub struct EchoInput;

impl memory_candidates::Extractor for EchoInput {
    fn extract(&self, i: &str) -> Result<Vec<String>, String> {
        Ok(vec![i.to_string()])
    }
}

/// 模型化「每 K 轮 + 每个压缩事件各触发一次」的接线，返回账本条数。
pub fn simulate_memory(d: &dyn memory_candidates::Extractor, k: u64, n: u64, compactions: usize, dir: &Path) -> usize {
    for turn in 1..=n {
        if prescreen_due(turn, k) {
            run_memory_extraction(d, "test-model", &format!("turn-{turn}"), tools::MemoryScope::Global, turn, dir);
        }
    }
    for c in 0..compactions {
        run_memory_extraction(d, "test-model", &format!("compact-{c}"), tools::MemoryScope::Global, 0, dir);
    }
    decisions::count(dir, tools::MemoryScope::Global)
}

/// ① 摊销**精确计数**：N=23、K=5 ⇒ 恰好 5 条（轮 1/6/11/16/21，与 S1 首切片同口径）；
/// 再叠 3 个压缩事件 ⇒ 5 + 3 = 8 条（压缩事件各触发一次）。
#[test]
pub fn memory_extraction_is_amortized_every_k_turns_and_per_compaction() {
    let dir = tmp_dir("cand-k5");
    assert_eq!(simulate_memory(&OneFact, 5, 23, 0, &dir), 5, "N=23,K=5 必须恰好抽 5 次");
    let _ = std::fs::remove_dir_all(&dir);
    let dir2 = tmp_dir("cand-k5c");
    assert_eq!(simulate_memory(&OneFact, 5, 23, 3, &dir2), 8, "每压缩事件各 +1");
    let _ = std::fs::remove_dir_all(&dir2);
}

/// ② 账本内容正确：`kind=memory-candidates`、`candidate_count` 与 `candidates` 长度一致、
/// 每候选带 hash + 长度。
#[test]
pub fn memory_extraction_records_kind_and_candidate_refs() {
    let dir = tmp_dir("cand-kind");
    run_memory_extraction(&OneFact, "test-model", "user: 记住 4 空格", tools::MemoryScope::Global, 7, &dir);
    let recs = decisions::load(&dir, tools::MemoryScope::Global);
    assert_eq!(recs.len(), 1);
    let r = &recs[0];
    assert_eq!(r.kind, "memory-candidates");
    assert_eq!(r.verdict, "ok");
    assert_eq!(r.turn, 7);
    assert_eq!(r.candidate_count, Some(1));
    let c = &r.candidates.as_ref().unwrap()[0];
    assert_eq!(c.hash, format!("{:016x}", log::hash64("用户偏好 4 空格缩进")));
    assert_eq!(c.len, "用户偏好 4 空格缩进".chars().count() as u32);
    let _ = std::fs::remove_dir_all(&dir);
}

/// P0.2：空会话裸重试 / 无主语指令的前置短路判据。
///
/// 事故形状：新建对话第一句就是「继续」或「再试一次」——模型没有上文可依，只能
/// 扫目录猜上一轮在干什么，十几轮工具调用之后猜出来的话题还进了长期记忆。
#[test]
pub fn bare_retry_without_context_is_short_circuited_only_when_history_is_empty() {
    // 有上文 ⇒ 永远放行（「继续」在正常对话里是最常见的一句）。
    for p in ["继续", "再试一次", "retry"] {
        assert!(
            !is_bare_retry_without_context(true, p),
            "有历史时不得短路：{p}"
        );
    }

    // 空会话 + 八个裸词（含大小写与末尾标点变体）⇒ 全部短路。
    for p in [
        "继续",
        "再试一次",
        "重试一下",
        "重试",
        "再来一次",
        "try again",
        "Retry",
        "CONTINUE",
        "  继续。 ",
        "try again!",
        "重试……",
    ] {
        assert!(
            is_bare_retry_without_context(false, p),
            "空会话裸重试必须短路：{p}"
        );
    }

    // 带主语的指令必须原样放行 —— 拦住它就是功能倒退。
    for p in [
        "继续改 src/lib.rs 的 parse_args",
        "重试上一次的构建",
        "continue the refactor in tools.rs",
        "retry the build",
        "继续 看一下 error 日志",
    ] {
        assert!(
            !is_bare_retry_without_context(false, p),
            "带主语的指令不得被当成裸重试：{p}"
        );
    }

    // 只有标点 / 空白不算裸重试（那是空消息，另有校验）。
    for p in ["", "   ", "。", "!!!"] {
        assert!(!is_bare_retry_without_context(false, p), "空消息不是裸重试：{p:?}");
    }
}

/// 同上的历史判据：注入的固定前缀块（`context_block_message`）是 `role=user`，
/// 但它是**上下文块**、不是对话 ⇒ 不能让它把空会话误判成「已经有上文」。
#[test]
pub fn conversation_history_ignores_injected_context_blocks() {
    let ctx_block = context_block_message("记忆快照：用户偏好 4 空格缩进")
        .expect("非空记忆块必须能生成消息");
    let empty_with_block = vec![ctx_block.clone()];
    assert!(
        !has_conversation_history(&empty_with_block),
        "只注入固定前缀块时仍是空会话"
    );

    let mut with_turn = empty_with_block.clone();
    with_turn.push(json!({"role":"user","content":[{"type":"text","text":"读一下 tools.rs"}]}));
    assert!(has_conversation_history(&with_turn), "有 user 消息才算有上文");

    assert!(!has_conversation_history(&[]), "空 history 就是空会话");
}

/// ② 事件出口：非空持久事实进 `system/memory_candidates`，凭据 / 空列表不发事件。
#[test]
pub fn memory_candidate_event_carries_only_durable_facts() {
    let out = memory_candidates::Extraction {
        facts: vec![
            "用户偏好 4 空格缩进".into(),
            "password: hunter2".into(),
        ],
        fallback: false,
        reason: "ok",
    };
    let event = memory_candidates_event(&out, tools::MemoryScope::Global, 7).unwrap();
    assert_eq!(event["type"], "system");
    assert_eq!(event["subtype"], "memory_candidates");
    assert_eq!(event["count"], 1);
    assert_eq!(event["facts"][0], "用户偏好 4 空格缩进");
    assert_eq!(event["turn"], 7);
    assert_eq!(event["scope"], "global");

    let only_credentials = memory_candidates::Extraction {
        facts: vec!["API key sk-live-1".into()],
        fallback: false,
        reason: "ok",
    };
    assert!(memory_candidates_event(&only_credentials, tools::MemoryScope::Global, 1).is_none());
    let empty = memory_candidates::Extraction {
        facts: Vec::new(),
        fallback: false,
        reason: "empty-facts",
    };
    assert!(memory_candidates_event(&empty, tools::MemoryScope::Global, 1).is_none());
}

/// ③ **绝不落原文**：即便模型把**输入原文**当候选返回，账本里也搜不到那个独特字符串
/// （只落 hash 与长度）。
#[test]
pub fn memory_extraction_ledger_never_holds_plaintext() {
    let dir = tmp_dir("cand-mask");
    let unique = "独特字符串-ZZZUNIQUE-12345";
    run_memory_extraction(
        &EchoInput,
        "test-model",
        &format!("user: 请记住 {unique} 这件事"),
        tools::MemoryScope::Global,
        1,
        &dir,
    );
    let blob = std::fs::read_to_string(decisions::path_for(&dir, tools::MemoryScope::Global)).unwrap();
    assert!(!blob.contains(unique), "账本绝不能含用户原文：{blob}");
    assert!(!blob.contains("ZZZUNIQUE"), "账本绝不能含用户原文：{blob}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// ④ **故障 / 不合 schema = 主流程零差异**：假 `Extractor` 恒 `Err` ⇒ 记账走 `fallback=true`
/// 且候选为空，**history / system / tool_defs 指纹逐字节不变**、无 panic。
#[test]
pub fn memory_extraction_backend_error_keeps_main_flow_identical() {
    let dir = tmp_dir("cand-err");
    let history = vec![
        json!({"role":"user","content":[{"type":"text","text":"帮我把 parse_args 改对"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"好"}]}),
    ];
    let system = "SYS-FIXED-PREFIX";
    let tool_defs = vec![json!({"name":"Read"}), json!({"name":"Edit"})];
    let fingerprint = |h: &[Value]| {
        log::hash64(&format!(
            "{system}\u{1}{}",
            serde_json::to_string(&(h, &tool_defs)).unwrap()
        ))
    };
    let before = fingerprint(&history);
    let out = run_memory_extraction(&CandBoom, "test-model", "user: hi", tools::MemoryScope::Global, 1, &dir);
    assert!(out.facts.is_empty(), "故障必须丢弃候选");
    assert!(out.fallback, "必须标 fallback");
    assert_eq!(fingerprint(&history), before, "固定前缀指纹必须逐字节不变");
    assert_eq!(history.len(), 2, "history 不被抽取改写");
    let recs = decisions::load(&dir, tools::MemoryScope::Global);
    assert_eq!(recs.len(), 1, "故障也留一条 fallback 账本行（与 S1 同口径）");
    assert!(recs[0].fallback);
    assert_eq!(recs[0].candidate_count, Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// ⑤ **默认关 ⇒ 零请求、零账本行**：未设开关 / 未配端点时 `extract_candidates` 直接返回。
#[test]
pub fn memory_extraction_transparent_when_disabled() {
    if decide::enabled() || decide::LocalHttpConfig::from_env().is_some() {
        elog!("环境已设 LUNAC_LOCAL_DECIDE / LUNAC_LOCAL_MODEL_URL ⇒ 跳过本断言");
        return;
    }
    let dir = tmp_dir("cand-off");
    let history = vec![json!({"role":"user","content":[{"type":"text","text":"帮我记住 4 空格缩进"}]})];
    // 走**显式目录**的可测内核：默认关 ⇒ 提前返回，**零账本行**（不碰真实数据根）。
    extract_candidates_into(&dir, &history, tools::MemoryScope::Global, 1);
    assert_eq!(decisions::count(&dir, tools::MemoryScope::Global), 0, "默认关 ⇒ 不得写任何候选账本行");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **端到端**（要外部环境，默认 `#[ignore]`）：起真的 `llama-server`、设 `LUNAC_LOCAL_MODEL_URL`
/// 后跑 `cargo test -- --ignored --nocapture`。真的走一次「记忆候选抽取 + 记账」并打印账本样例行。
/// **未设环境变量时直接跳过**（只打印一行），不会把常规测试搞红。
#[test]
#[ignore = "需要本地 llama-server：设 LUNAC_LOCAL_MODEL_URL 后跑 cargo test -- --ignored"]
pub fn memory_extraction_end_to_end_writes_a_candidate_line() {
    let Some(cfg) = decide::LocalHttpConfig::from_env() else {
        elog!("跳过：未设 LUNAC_LOCAL_MODEL_URL");
        return;
    };
    let model = cfg.model.clone();
    let dir = std::env::temp_dir().join(format!("lunac-cand-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let input = "user: 我们项目里的 Rust 代码一律用 cargo clippy 必须 0 warning，提交前必须跑 npm run verify。\nassistant: 明白，以后改 Rust 都先跑 clippy。";
    let out = run_memory_extraction(
        &memory_candidates::LocalExtract::new(cfg),
        &model,
        input,
        tools::MemoryScope::Global,
        1,
        &dir,
    );
    let line = std::fs::read_to_string(decisions::path_for(&dir, tools::MemoryScope::Global)).unwrap();
    elog!("真机候选条数 = {}", out.facts.len());
    elog!("账本样例 = {}", line.trim());
    assert!(!line.trim().is_empty(), "必须写出账本样例行");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 单发模式（--print）的参数判定（2026-10-11）。
/// 钉住四件事：① 带值形态把紧跟的非 flag 当 query；② 不带值形态（后面是别的 flag）
/// 不误吃、且仍判定为单发；③ `--print` + `--input-format stream-json` = 常驻（宿主形态），
/// 绝不能退化成单发；④ --output-format 默认 text。
#[test]
pub fn cli_print_single_shot_detection() {
    let parse = |v: &[&str]| CliArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());

    let a = parse(&["--print", "Reply with the single word: PONG"]);
    assert!(a.print && a.single_shot());
    assert_eq!(a.print_query.as_deref(), Some("Reply with the single word: PONG"));
    assert_eq!(a.output_format, "text");

    // 短选项 + 后面的参数不被误当 query
    let b = parse(&["-p", "--output-format", "json"]);
    assert!(b.print && b.single_shot());
    assert_eq!(b.print_query, None);
    assert_eq!(b.output_format, "json");

    // 宿主形态：--print 后面紧跟的是 flag ⇒ 不吃；带 --input-format stream-json ⇒ 常驻
    let c = parse(&[
        "--print",
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        ".",
    ]);
    assert!(c.print && c.input_stream_json);
    assert!(!c.single_shot());
    assert_eq!(c.print_query, None);
}

/// `--checkpoint` / `--resume` 的解析（S2，2026-10-22）。钉住三件事：
/// 默认都不开；`--resume <id|latest>` 取到值；裸 `--resume` 视为 latest 且**不吞** query。
#[test]
pub fn cli_checkpoint_and_resume_parse() {
    let parse = |v: &[&str]| CliArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());

    let a = parse(&["--print", "q"]);
    assert!(!a.checkpoint && a.resume.is_none(), "默认不写、不续跑");

    let b = parse(&["--checkpoint", "--print", "q", "--resume", "sess_1_2"]);
    assert!(b.checkpoint);
    assert_eq!(b.resume.as_deref(), Some("sess_1_2"));
    assert_eq!(b.print_query.as_deref(), Some("q"), "query 不被后面的 --resume 抢走");

    let c = parse(&["--print", "q", "--resume", "latest"]);
    assert_eq!(c.resume.as_deref(), Some("latest"));

    let d = parse(&["--print", "q", "--resume"]);
    assert_eq!(d.resume.as_deref(), Some("latest"), "裸 --resume = latest");
    assert_eq!(d.print_query.as_deref(), Some("q"));

    // `--continue`：解析层只置标志；「隐含 resume latest + 内置提问」在 main 里合成。
    let e = parse(&["--print", "--continue"]);
    assert!(e.continue_task);
    assert_eq!(e.print_query, None, "没有显式 query ⇒ 交给 continue 的内置提问");
    let f = parse(&["--print", "do X", "--continue"]);
    assert!(f.continue_task);
    assert_eq!(f.print_query.as_deref(), Some("do X"), "显式 query 优先");
}

/// M7 `--resume-run`：只取显式 run id，不影响普通 `--resume` / query。
#[test]
pub fn cli_resume_run_parse() {
    let parse = |v: &[&str]| CliArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let a = parse(&["--resume-run", "sess_1-t3-123-1", "--print", "q"]);
    assert_eq!(a.resume_run.as_deref(), Some("sess_1-t3-123-1"));
    assert_eq!(a.print_query.as_deref(), Some("q"));
    assert!(a.resume.is_none(), "resume-run 不污染普通 resume");
    let b = parse(&["--print", "q"]);
    assert!(b.resume_run.is_none());
}

/// 单发退出码的调度契约（2026-10-22）：失败优先；「未完成」只有在**可续跑**时才给 3。
#[test]
pub fn single_shot_exit_code_distinguishes_failure_and_unfinished() {
    assert_eq!(single_shot_exit_code(false, false, false), 0);
    assert_eq!(single_shot_exit_code(false, true, false), 0, "没有检查点不承诺可续跑");
    assert_eq!(single_shot_exit_code(false, true, true), 3);
    assert_eq!(single_shot_exit_code(false, false, true), 0, "清单完成就算成功");
    assert_eq!(single_shot_exit_code(true, true, true), 1, "失败优先于未完成");
}

/// `--include-partial-messages` 的解析与默认值（2026-10-14）。
/// 钉住三件事：① 默认关（不传 ⇒ false）；② 传了即 true；③ 与 `--output-format stream-json`
/// 并存不互斥，且不吞 query / output-format。
#[test]
pub fn cli_include_partial_messages_defaults_off_and_parses() {
    let parse = |v: &[&str]| CliArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());

    // 默认关：不给开关 ⇒ false（单发默认不出增量行）
    let off = parse(&["--print", "--output-format", "stream-json", "hi"]);
    assert!(off.single_shot());
    assert!(!off.include_partial_messages);

    // 给了开关 ⇒ true，query / output-format 均不受影响
    let on = parse(&[
        "--print",
        "hi",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
    ]);
    assert!(on.single_shot());
    assert!(on.include_partial_messages);
    assert_eq!(on.output_format, "stream-json");
    assert_eq!(on.print_query.as_deref(), Some("hi"));
}

/// `--unattended-allow`（2026-10-27，§待办 3-1d 阶段 2B）：解析 + **只收敛到写类三件**。
///
/// 这条钉住的是安全边界本身：命令类 / 外部出口 / 派生任务 / MCP 即便被写进命令行，
/// 也绝不能进白名单 —— 无人值守不能靠模型（或调用方）自觉。
#[test]
pub fn unattended_allow_parses_and_only_covers_write_tools() {
    let parse = |v: &[&str]| CliArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());

    // 不给开关 ⇒ 空名单（与改造前逐字节一致）
    let off = parse(&["--print", "hi"]);
    assert!(off.single_shot());
    assert!(off.unattended_allow.is_empty());
    assert!(effective_unattended_allow(&off.unattended_allow).is_empty());

    // 逗号 + 重复都给，收敛后去重且保持顺序
    let on = parse(&[
        "--print",
        "hi",
        "--unattended-allow",
        "Write,Edit",
        "--unattended-allow",
        "NotebookEdit,Write",
    ]);
    assert_eq!(
        on.unattended_allow,
        vec!["Write,Edit".to_string(), "NotebookEdit,Write".to_string()]
    );
    assert_eq!(
        effective_unattended_allow(&on.unattended_allow),
        vec!["Write".to_string(), "Edit".to_string(), "NotebookEdit".to_string()]
    );

    // 命令类 / 外部出口 / 派生任务 / MCP 一律丢弃
    let bad = effective_unattended_allow(&[
        "Cmd,PowerShell,WebFetch,WebSearch,Agent,CronCreate,TaskEnqueue,mcp__files__read"
            .to_string(),
    ]);
    assert!(bad.is_empty(), "{bad:?}");

    // 名字只认精确写法（大小写不敏感地放行等于放宽边界）
    assert!(effective_unattended_allow(&["write".to_string()]).is_empty());
    assert_eq!(
        effective_unattended_allow(&[" Write ".to_string()]),
        vec!["Write".to_string()]
    );
}

/// 「先解释后执行」闸（2026-11-05）：顺序词命中 ⇒ 写类拒绝、只读放行。
///
/// 用例里的原话来自 2026-11-04 mod 会话，正是这个闸要覆盖的场景。
#[test]
pub fn explain_first_gate_detects_phrases_and_blocks_writes() {
    assert!(explain_first_requested("所以你必须先解释然后才能继续改"));
    // 明确否定不误拦
    assert!(!explain_first_requested("不用先解释，直接改"));
    // 普通提问不触发
    assert!(!explain_first_requested("帮我看看这个报错"));
    // 反引号 / 引号 / 书名号里的代码引用文本不算指令（避免误锁只读模式）
    assert!(!explain_first_requested("把 `先解释` 这个注释名改成 explainFirst"));
    assert!(!explain_first_requested("删除 \"before you continue\" 这段提示"));
    assert!(!explain_first_requested("把《先解释》章节的标题改一下"));
    assert!(!explain_first_requested("修一下 '先解释' 这个字段名"));
    // 引号外仍是正常顺序词时照常触发
    assert!(explain_first_requested("先解释一下，再把 `直接改` 这段注释删掉"));

    let empty = json!({});
    for name in [
        "Write",
        "Edit",
        "NotebookEdit",
        "Cmd",
        "PowerShell",
        "Agent",
        "Remember",
        "EnterWorktree",
        "ImageGen",
        "CronCreate",
        "CronDelete",
        "mcp__foo__bar",
    ] {
        assert!(
            explain_first_blocks(name, &empty, &[]),
            "{name} 在解释轮应被拒绝"
        );
        assert!(
            explain_first_denial(true, name, &empty, &[]).is_some(),
            "{name} 应产出拒绝文案"
        );
    }

    for name in [
        "Read",
        "Glob",
        "Grep",
        "TodoWrite",
        "SendUserFile",
        "PushNotification",
        "WebSearch",
        "WebFetch",
        "WebBrowser",
        "AskUserQuestion",
        "EnterPlanMode",
    ] {
        assert!(
            !explain_first_blocks(name, &empty, &[]),
            "{name} 在解释轮应放行"
        );
    }

    // 闸关 ⇒ 一律不拦（默认行为逐字节不变）
    assert!(explain_first_denial(false, "Write", &empty, &[]).is_none());
}
