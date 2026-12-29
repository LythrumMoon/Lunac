// core-agent/src/compaction/summary.rs
//
// 被丢消息的渲染、摘要调用（`summarize_dropped`）与压缩后回填（`restore_after_compaction`）。

use super::*;

/// 摘要压缩是否启用（backlog §8.2）。默认开，只有显式关才关。
pub(crate) fn summary_compact_enabled() -> bool {
    match std::env::var(SUMMARY_COMPACT_ENV) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

// CMD-069：`thinking_digest()` 已删除。它曾把 thinking 压成 `[reasoning digest ...]`
// 的普通 text 块回灌 history，模型会模仿自己上一轮的 assistant 文本，把该标记与
// 英文内心独白直接吐进用户可见回复。thinking 块现在只进 `display`（前端折叠展示）。

/// 把一条历史消息渲染成摘要模型看得懂的纯文本。工具调用只留「做了什么」的骨架
/// （名字 + 关键入参），工具结果按需截断 —— 摘要是压缩，不是搬运。
pub(crate) fn render_one_message_for_summary(msg: &Value) -> String {
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("?");
    let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for b in blocks {
        match b.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
            }
            "tool_use" => {
                let name = b.get("name").and_then(Value::as_str).unwrap_or("?");
                let input = b
                    .get("input")
                    .map(|i| i.to_string())
                    .unwrap_or_default()
                    .chars()
                    .take(RENDER_TOOL_INPUT_CHARS)
                    .collect::<String>();
                parts.push(format!("[tool_use {name}] {input}"));
            }
            "tool_result" => {
                // `content` 可能是字符串，也可能是块数组（Read 读到图片时是
                // `[text, image]`，见 `tool_result_block`）—— 图片只渲染成 `[image]`，
                // 不把 base64 灌进摘要输入（既没用又极贵）。
                let raw = b.get("content");
                let joined = match raw {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(arr)) => arr
                        .iter()
                        .map(|x| match x.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                x.get("text").and_then(Value::as_str).unwrap_or("").to_string()
                            }
                            Some("image") => "[image]".to_string(),
                            _ => String::new(),
                        })
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                };
                let t = joined
                    .trim()
                    .chars()
                    .take(RENDER_TOOL_RESULT_CHARS)
                    .collect::<String>();
                if !t.is_empty() {
                    parts.push(format!("[tool_result] {t}"));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("{role}: {}", parts.join("\n"))
}

/// 送进摘要模型的单条工具入参 / 结果上限（字符）
pub(crate) const RENDER_TOOL_INPUT_CHARS: usize = 400;

pub(crate) const RENDER_TOOL_RESULT_CHARS: usize = 600;

/// 把将被丢弃的消息渲染成摘要输入，**总量封顶在 `SUMMARY_MAX_INPUT_CHARS`**。
///
/// 从**最近的往老的**取：被丢区间里越靠近现在的内容越相关，预算不够时优先保它；
/// 最后再翻转回时间顺序（模型读起来才是顺的）。
pub(crate) fn render_dropped_for_summary(dropped: &[Value]) -> String {
    let mut chosen: Vec<String> = Vec::new();
    let mut budget = SUMMARY_MAX_INPUT_CHARS;
    for msg in dropped.iter().rev() {
        let line = render_one_message_for_summary(msg);
        let n = line.chars().count();
        if line.is_empty() {
            continue;
        }
        if n > budget {
            // 单条就超预算：不再往前找（再老的更不重要），保留已选的即可
            break;
        }
        budget -= n;
        chosen.push(line);
    }
    chosen.reverse();
    chosen.join("\n\n")
}

/// 调模型把被丢弃的历史压成摘要（backlog §8.2）。
///
/// **失败一律返回 `None`，绝不把错误往上抛** —— 摘要压缩是「锦上添花」，它失败时必须
/// 让调用方照旧走纯机械压缩，而不是让整轮对话挂掉（对照规则 25 的瞬时失败处理思路）。
/// 摘要请求的 system 提示 = 九段提示词 + 结构化结论段指令 + （可选）用户点名的关注点。
///
/// `/compact <关注点>`（CMD-045）只影响这一次摘要的**倾向**（哪一段多写、哪些标识符必须留住），
/// **不改段结构** —— 前端靠九段结构渲染折叠卡片，结构一变卡片就退化成一整块文本。
/// focus 截到 300 字：它只是一句话的倾向，不是第二份任务说明书。
pub(crate) fn summary_system_prompt(focus: Option<&str>) -> String {
    let mut prompt = format!("{SUMMARY_PROMPT}{}", summary_index_instruction());
    if let Some(focus) = focus.map(str::trim).filter(|f| !f.is_empty()) {
        let focus: String = focus.chars().take(300).collect();
        prompt.push_str(&format!(
            "\n\nThe user asked for this compaction to focus on: {focus}\n\
             Keep the same nine headings, but put the details about \"{focus}\" first inside \
             ## Discoveries / ## Reasoning digest / ## Attempts and failures / ## Accomplished \
             and make sure every identifier related to it is kept."
        ));
    }
    prompt
}

pub(crate) fn summarize_dropped(
    cfg: &Cfg,
    dropped: &[Value],
    meta: &crate::conclusions::Meta,
    focus: Option<&str>,
) -> Option<(String, Vec<crate::conclusions::Conclusion>)> {
    let transcript = render_dropped_for_summary(dropped);
    // 不值得为一点点内容花一次调用
    if dropped.len() < SUMMARY_MIN_DROPPED_MSGS {
        elog!(
            "[agent] 跳过摘要压缩：被丢消息仅 {} 条 < 阈值 {SUMMARY_MIN_DROPPED_MSGS} 条",
            dropped.len()
        );
        return None;
    }
    if transcript.chars().count() < SUMMARY_MIN_INPUT_CHARS {
        elog!(
            "[agent] 跳过摘要压缩：被丢内容仅 {} 字 < 阈值 {SUMMARY_MIN_INPUT_CHARS} 字",
            transcript.chars().count()
        );
        return None;
    }
    // 摘要提示。= 原摘要指。+ 结构化结论段指令。*同一次调用产出两。*，零新增请求）。
    let system_prompt = summary_system_prompt(focus);
    let mut body = json!({
        "model": cfg.model,
        "max_tokens": SUMMARY_MAX_OUTPUT_TOKENS,
        // **非流式**：摘要是内部产物，不必往前端流 —— 也不该占用 stream_event 通道
        "stream": false,
        "system": system_prompt,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": transcript }] }],
        // 2026-11-02：摘要**必须关思考**。不关时端点默认就思考，1024 的输出额度会被
        // 思考吃光 ⇒ 返回空摘要（2026-11-01 实测 8/49 次）。DeepSeek 认 disabled；
        // 不认该字段的兼容层会在下面按 400 去掉它重试一次。
        "thinking": { "type": "disabled" },
    });
    let started = Instant::now();
    // 调试转储（LUNAC_DUMP_API）：摘要请求非流式，request/response 各一行。摘要用量本就
    // 不落任何账，req_id 用时间戳生成、仅供人工区分（不与 usage 明细对应）。
    let dump_on = log::dump_api_enabled();
    let dump_rid = if dump_on {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("summarize-{ms}")
    } else {
        String::new()
    };
    // 一次摘要最多三次尝试（三条互斥的重试理由，各自只放一次）：
    //   ① 端点不接受 `thinking=disabled` ⇒ 去掉该字段；
    //   ② 返回空摘要 ⇒ max_tokens 翻倍；
    //   ③ 输出触顶（out_tokens == max_tokens）⇒ 结构化结论段在输出末尾，极可能被截断 ⇒ 翻倍重试。
    // ③ 是 2026-11-04 补的：实测 3 次摘要压缩全部「结构化结论 0 条」且输出恰好 1024 tokens，
    // 模型根本没机会写到末尾的 JSON 段；此前只在「空摘要」时重试，截断完全看不见。
    // 2026-12：初始额度提到 6144；触顶后仍翻倍到 12288（绝不拿同一个上限重试）。
    let mut max_tokens = SUMMARY_MAX_OUTPUT_TOKENS;
    let mut retried_thinking = false;
    let mut retried_empty = false;
    let mut retried_truncation = false;
    let (text, out_tokens) = loop {
        body["max_tokens"] = json!(max_tokens);
        if dump_on {
            log::dump_api("request", &dump_rid, &cfg.model, None, None, &body);
        }
        let resp = model_post(cfg)
            // 单请求覆盖超时：共享客户端是 1800s（给流式主请求），摘要不能占用那么久
            .timeout(Duration::from_secs(SUMMARY_TIMEOUT_SECS))
            .header("authorization", format!("Bearer {}", cfg.token))
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send();
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                if dump_on {
                    log::dump_api(
                        "response",
                        &dump_rid,
                        &cfg.model,
                        None,
                        Some(&e.to_string()),
                        &Value::Null,
                    );
                }
                log::warn(format!("摘要压缩失败（网络层）：{e}"));
                return None;
            }
        };
        let status = resp.status();
        if !status.is_success() {
            let detail: String = resp
                .text()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(200)
                .collect();
            if dump_on {
                log::dump_api(
                    "response",
                    &dump_rid,
                    &cfg.model,
                    Some(status.as_u16()),
                    None,
                    &Value::String(detail.clone()),
                );
            }
            if status == 400 && thinking_related_error(&detail) && !retried_thinking {
                retried_thinking = true;
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("thinking");
                }
                log::warn("摘要压缩：端点不接受 thinking=disabled，去掉该字段重试一次");
                continue;
            }
            log::warn(format!("摘要压缩失败：HTTP {status} {detail}"));
            return None;
        }
        let v: Value = match resp.json() {
            Ok(v) => v,
            Err(e) => {
                log::warn(format!("摘要压缩失败（响应不是 JSON）：{e}"));
                return None;
            }
        };
        if dump_on {
            log::dump_api("response", &dump_rid, &cfg.model, Some(status.as_u16()), None, &v);
        }
        let text = v
            .get("content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let out_tokens = v
            .get("usage")
            .and_then(|u| u.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if text.trim().is_empty() {
            if !retried_empty {
                retried_empty = true;
                max_tokens = max_tokens.saturating_mul(2);
                log::warn("摘要压缩：模型返回空摘要，max_tokens 翻倍重试一次");
                continue;
            }
            log::warn("摘要压缩失败：模型返回空摘要");
            return None;
        }
        // 触顶判定（2026-11-04）：结构化结论段在输出**末尾**，模型恰好写满 max_tokens 时
        // 它最先被截掉。不判这一条，日志只会留下「结构化结论 0 条」，看起来像模型没照做。
        // `>=` 而不是 `==`：有的兼容层会把 output_tokens 报得比请求上限略大。
        if out_tokens >= u64::from(max_tokens) && !retried_truncation {
            retried_truncation = true;
            let prev = max_tokens;
            max_tokens = max_tokens.saturating_mul(2);
            log::warn(format!(
                "摘要压缩：输出触顶（{out_tokens}/{prev} tokens）⇒ max_tokens 提到 {max_tokens} 重试一次"
            ));
            continue;
        }
        break (text, out_tokens);
    };
    let text = text.trim();
    // 切出结构化结论段：摘要正文里**不留**它（钉回历史的只有摘要）。拿不到段 ⇒ 结论为空，
    // 调用方退到确定性抽取（见 `restore_after_compaction`）。
    let (summary, entries) = crate::conclusions::parse_model_block(text, meta);
    if summary.is_empty() {
        log::warn("摘要压缩失败：模型返回空摘要（去掉结构化段后为空）");
        return None;
    }
    // 「0 条」不能只留一行 INFO（2026-11-04）：它意味着模型侧的结论索引这一轮完全缺位，
    // 调用方会退到确定性抽取（能力更弱）。让它在日志里显眼，才能发现截断复发。
    if entries.is_empty() {
        log::warn(
            "摘要压缩：结构化结论 0 条（模型未按标记输出，或重试后仍被截断）—— 本轮退到确定性抽取",
        );
    }
    log::info(format!(
        "摘要压缩：{} 条旧消息 / {} 字 → 摘要 {} 字 / 结构化结论 {} 条（输出 {out_tokens} tokens，耗时 {}ms）",
        dropped.len(),
        transcript.chars().count(),
        summary.chars().count(),
        entries.len(),
        started.elapsed().as_millis()
    ));
    Some((format!("{SUMMARY_HEADER}\n{}", with_trace_index(summary, dropped)), entries))
}

/// 压缩后的收尾：摘要钉回 + **可恢复结论索引**写入 + 检索并重注入。
///
/// 2026-11-24（CMD-045）：返回 [`CompactionRestore`]（条数 + 这次真正定下来的摘要 / 结论 /
/// 指针条数），而不是裸的 `usize`。原因很直接：`system/context_compacted` 现在要带
/// `summary` / `sections` / `conclusions` / `pointersCount`，这些值**只有这里**知道 ——
/// 由 `compact_history` 发事件时它们还没算出来，所以事件只能在这之后发（且只发一次）。
///
/// 与任务快照同一个位置策略 —— 合成消息**插在第一条之后**，不抢「开头那条用户提问」的位置。
/// 三者同时存在时的顺序是 [摘要][结论索引][任务快照]：摘要 = 「过去发生了什么」，结论索引 =
/// 「可复用的结论」，任务快照 = 「现在要做什么」，读起来正好由远及近。
/// **全部落在可变层（history），绝不进 system / 固定前缀**（见 `forbidden.md` §禁用 45）。
///
/// 四件事都只在这里做（**单一入口**，被 Drop / Force 四个调用点复用，见 §禁用 62）：
///   ① 摘要（或确定性兜底清单）。**2026-10-10 起拿不到模型摘要也必须退到
///      `fallback_digest_of_dropped`**：`compact_history` 是先 drain 再让模型写摘要，原先模型
///      摘要失败就 `return false` ⇒ 被丢的几十条永久没有顶替物，模型手里只剩「开头那条最早的
///      提问」+ 尾部，于是把**最早那个诉求**当成当前任务往下做（用户报障原话：「只要压缩上下文
///      直接回到了上一次人格修改」）。
///      提问」+ 尾部，于是把**最早那个诉求**当成当前任务往下做（用户报障原话：「只要压缩上下文
///      抽取。**失败条目不删**（Manus「Keep the Wrong
///      Stuff In」：删掉失败会移除模型纠错所需的证据）—— 用 `status=failed` + `reason` 标注。
///      CMD-075：机械瘦身不再写「consulted earlier」占位结论，定位信息留在被折叠块原位。
///   ③ 检索 + 重注入：按「最近诉求 + 任务快照关键词 + 被丢区间标识符」查询，重排后取 top-N，
///      拼成一段注入到**紧随压缩摘要之后**（可变层，避开 lost-in-the-middle）。
///   ④ 指针回注（2026-10-27，§待办 3-16 P1-7）：被丢区间里的**可重跑**调用（Read / Grep /
///      Glob / Cmd / PowerShell / WebFetch / WebSearch）列成 `[elided pointers]`，让模型
///      知道「怎么再查一遍」而不只是「查过什么」。只对 `dropped` 做（瘦身档参数还在原位）。
///
/// 返回**插入的合成消息条数**（摘要 0/1 + 结论块 0/1 + 指针块 0/1）—— 调用方拿它修正回滚锚点 `base`。
/// 参数虽多，但都是不同来源的既存状态；拆 struct 会掩盖「谁可变、谁借用」这些关键信息。
#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_after_compaction(
    cfg: &Cfg,
    history: &mut Vec<Value>,
    dropped: &[Value],
    elided: &[Value],
    scope: tools::MemoryScope,
    turn: u64,
    dir: &Path,
    focus: Option<&str>,
) -> CompactionRestore {
    let meta = crate::conclusions::Meta {
        ts: now_epoch_secs(),
        scope,
        turn,
        session_id: session_id(),
    };
    let handoff_card: Option<String> = if dropped.is_empty() {
        None
    } else {
        let snapshot = handoff_snapshot_from_slices(&[dropped, history.as_slice()]);
        (!snapshot.is_empty()).then(|| crate::handoff_reset::render_handoff_card(&snapshot))
    };
    let mut entries: Vec<crate::conclusions::Conclusion> = Vec::new();
    let mut summary_text: Option<String> = None;
    if !dropped.is_empty() {
        let (text, model_entries) = if summary_compact_enabled() {
            match summarize_dropped(cfg, dropped, &meta, focus) {
                Some((s, e)) => (s, Some(e)),
                None => {
                    let d = fallback_digest_of_dropped(dropped);
                    log::warn(format!(
                        "摘要压缩不可用（模型摘要失败 / 输入过短）⇒ 退到确定性兜底清单（{} 字），\
                         保证被丢弃的 {} 条有顶替物",
                        d.chars().count(),
                        dropped.len()
                    ));
                    (d, None)
                }
            }
        } else {
            (fallback_digest_of_dropped(dropped), None)
        };
        if !text.trim().is_empty() {
            // S2-P2：压缩保真 —— 把「已读代码锚点」小节钉在摘要末尾（幂等）。
            // 模型摘要与兜底清单走同一个出口，两条路径都带锚点。
            summary_text = Some(with_code_anchors(text, dropped));
        }
        // 优先用模型结构化段；拿不到（或段为空）⇒ 确定性抽取（**兜底路径也写索引**）。
        entries = match model_entries {
            Some(e) if !e.is_empty() => e,
            _ => crate::conclusions::extract_from_dropped(dropped, &meta),
        };
    }
    // CMD-075：机械瘦身**不再**生成「consulted earlier (result elided; re-run to recover)」
    // 这类占位结论 —— 它们零事实价值、会污染「沉淀 N 条结论」列表，还会诱导模型反复重读。
    // 真正的结论只来自摘要（模型结构化段）与被丢弃消息的确定性抽取。
    crate::conclusions::append(dir, scope, &entries);

    let mut added = 0usize;
    let mut added_volume = TextVolume::default();
    if let Some(text) = summary_text.as_deref() {
        history.insert(
            1.min(history.len()),
            json!({ "role": "user", "content": [{ "type": "text", "text": text }] }),
        );
        added += 1;
        added_volume.push(text);
    }
    let mut pointers_count = 0usize;
    // 检索 + 重注入：只在**真的丢了内容**（Drop / Force）时做 —— Elide / ElideCold 不丢整条，
    // 无「结论被丢」可言，也就没有重注入的必要（用户裁决：检索时机 = 压缩完成后 Drop/Force）。
    if !dropped.is_empty() {
        let query = build_conclusion_query(history, dropped, elided);
        let picked = crate::conclusions::retrieve(
            dir,
            scope,
            &query,
            meta.ts,
            CONCLUSIONS_MAX_ITEMS,
            CONCLUSIONS_INJECT_CHARS,
        );
        let block = crate::conclusions::render_injection(&picked);
        if !block.is_empty() {
            // 紧随摘要之后（没有摘要时紧随 head 之后）。
            let at = (if added > 0 { 2usize } else { 1usize }).min(history.len());
            history.insert(
                at,
                json!({ "role": "user", "content": [{ "type": "text", "text": block }] }),
            );
            log::info(format!(
                "结论索引注入：{} 条 / {} 字，落在可变层（紧随压缩摘要之后）",
                picked.len(),
                block.chars().count()
            ));
            added += 1;
            added_volume.push(&block);
        }
    }
    // ③ 指针回注（2026-10-27，§待办 3-16 P1-7）：把**被丢掉**的可重跑调用列成
    // `[elided pointers]`。只在 `dropped` 非空时做 —— 瘦身档的结果原位只剩一个占位符，
    // 参数与工具名都还在，模型自己看得到，再列一遍只是白占预算。
    if !dropped.is_empty() {
        let calls = collect_pointer_calls(dropped);
        if !calls.is_empty() {
            let recent = recent_user_requests(history, 2);
            let pointers = ptrblock::render_pointers(&calls, &recent, PTRBLOCK_MAX_CHARS);
            if !pointers.is_empty() {
                let at = (1 + added).min(history.len());
                history.insert(
                    at,
                    json!({ "role": "user", "content": [{ "type": "text", "text": pointers }] }),
                );
                log::info(format!(
                    "指针回注：{} 条可重跑调用 / {} 字（紧随结论索引，可变层）",
                    pointers.lines().count().saturating_sub(1),
                    pointers.chars().count()
                ));
                added += 1;
                added_volume.push(&pointers);
                pointers_count = calls.len();
            }
        }
    }
    if let Some(card) = handoff_card {
        if let Some(idx) = handoff_message_index(history) {
            replace_handoff_in_message(&mut history[idx], &card);
        } else {
            let at = (1 + added).min(history.len());
            history.insert(at, synthetic_user_message(&card));
            added += 1;
            added_volume.push(&card);
        }
    }
    CompactionRestore {
        added,
        added_volume,
        summary: summary_text.unwrap_or_default(),
        conclusions: entries.iter().map(|e| e.conclusion.clone()).collect(),
        pointers_count,
    }
}

// ── Batch V4-2：结构化 65% handoff 复位 ─────────────────────────────
