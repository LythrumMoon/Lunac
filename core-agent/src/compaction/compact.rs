// core-agent/src/compaction/compact.rs
//
// 压缩主入口：`compact_history` 与手动压缩 `manual_compact`。

use super::*;

/// 压缩历史。`measured_tokens` = 上一轮实测的上下文体积（0 = 未知），只进日志。
pub(crate) fn compact_history(
    history: &mut Vec<Value>,
    mode: Compact,
    measured_tokens: u64,
) -> CompactOutcome {
    let force = mode == Compact::Force;
    let append_only = mode == Compact::AppendOnly;
    // 尾部保留条数：按 token 预算取（。`compact_keep_tail`）。在**改动历史之前**算一。—。
    //    强制模式下连尾部也瘦（只留最近 2 条）—— 否则尾部若塞了多个超大
    let tail_keep = compact_keep_tail(history);
    //    强制模式下连尾部也瘦（只留最近 2 条）—— 否则尾部若塞了多个超大
    //    强制模式下连尾部也瘦（只留最近 2 条）—— 否则尾部若塞了多个超大
    //    tool_result，光靠「丢弃更老的消息」根本压不下来。
    //    append-only 档同样瘦到只剩 2 条：它**不丢消息**，只能靠瘦尾部把体积让出来。
    let elide_keep = if force || append_only { 2 } else { tail_keep };
    let tail_start = history.len().saturating_sub(elide_keep);

    // ── 工具分级索引（2026-10-01）：`tool_use_id` → 工具名 ──────────────
    // `tool_result` 块自己只带 `tool_use_id`，工具名在**前一条 assistant 消息**的
    // `tool_use` 块里 ⇒ 先扫一遍建索引，才谈得上「哪一类结果可以瘦」。
    // 用 owned `String` 而不是 `&str`：下面要拿 `&mut history`，借用活不到那时。
    let mut tool_names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // 同一趟扫描顺手把入参也存下：瘦身时要把「查过的指针」抄给结论索引（见 `elided_msgs`）。
    let mut tool_inputs: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for msg in history.iter() {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            if let (Some(id), Some(name)) = (
                block.get("id").and_then(Value::as_str),
                block.get("name").and_then(Value::as_str),
            ) {
                tool_names.insert(id.to_string(), name.to_string());
                tool_inputs
                    .insert(id.to_string(), block.get("input").cloned().unwrap_or(Value::Null));
            }
        }
    }

    // 先**只统计**、再由成本模型决定动不动手（推导见 `worthwhile_elisions()`）。
    let mut candidates: Vec<(usize, usize, usize)> = Vec::new();
    for (mi, msg) in history.iter().enumerate().take(tail_start) {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for (bi, block) in blocks.iter().enumerate() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            // 工具分级（2026-10-01）：只瘦**可重现**的结果。`Agent` 子代理的报告
            // 与全部 `mcp__*` 结果都是不可重现的 —— 瘦掉就是永久失忆。
            let tool_name = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.get(id))
                .map(String::as_str);
            // 语义分层（S0，第 1 步）：elide 候选**只限 L5（可重取的原始材料）**。等价于
            // 「可重现工具的结果」，但多一条硬规矩 —— **失败证据（L4）永不瘦身**：`is_error` 的
            // `tool_result` 即使工具本身可重取（如 `Cmd` 报错），也判 L4 而非 L5（`status=failed`
            // 是模型纠错所需的证据，见 `conclusions.rs` 的 Manus 口径）。
            if classify_message_layer(msg, tool_name) != Layer::L5 {
                continue;
            }
            if let Some(Value::String(s)) = block.get("content") {
                let n = s.chars().count();
                if n > ELIDE_TOOL_RESULT_CHARS {
                    candidates.push((mi, bi, n));
                }
            }
        }
    }
    // 成本模型只在**瘦身档**生效（它是可选档：压不压都能跑）。
    // `Drop`（0.95 水位）与 `Force`（400 兜底）是**安全刚需** —— 不压就可能撞上限，
    // 所以这两档照旧无条件瘦，不看收益；Force 还连尾部也瘦（`elide_keep = 2`）。
    let plan = if mode == Compact::Summarize {
        // 软总结：不先瘦身。保留原文（tool_result / 结论 / reasoning digest）给摘要模型。
        ElidePlan { picked: Vec::new(), sigma: 0, delta: 0, net: 0 }
    } else if mode == Compact::Elide {
        let plan = worthwhile_elisions(history, &candidates);
        // 确定性护栏（2026-10-24）：最近仍在被引用的文件不瘦身。
        guard_elision_plan(plan, history)
    } else if append_only {
        // append-only：**不看**成本模型（这一档是「尽量不丢消息」，压得越多越好）。
        // CMD-085：本地事实行护栏已随 `curation` 删除；这一档只保留可重现性分级。
        // 没有成本模型 ⇒ `delta` / `net` 恒 0。
        let sigma: usize = candidates.iter().map(|(_, _, n)| *n).sum();
        ElidePlan { picked: candidates.clone(), sigma, delta: 0, net: 0 }
    } else {
        let sigma: usize = candidates.iter().map(|(_, _, n)| *n).sum();
        ElidePlan { picked: candidates.clone(), sigma, delta: 0, net: 0 }
    };
    let skip_elide = matches!(mode, Compact::Elide | Compact::Summarize)
        && plan.picked.is_empty();

    let mut elided = 0usize;
    let mut elided_chars = 0usize;
    let mut elided_volume = TextVolume::default();
    // 被瘦身的工具调用（合成 tool_use 消息），供结论索引写指针条目（见 `CompactOutcome`）。
    let mut elided_msgs: Vec<Value> = Vec::new();
    if skip_elide {
        // 判为「省小废大」：**一个字都不动**（动了就是白废一段前缀缓存）。
        // 与旧实现的关键差别：旧闸门只看「可省体积占上下文的比例」，看不见代价的
        // 位置 —— 于是「省 2%、废 60%」这种压法也能过闸（A15 的起因）。
        //
        // 数字写成 `sigma=/delta=/net=` 这种 `key=value`（与 A16 的 `请求前缀` 行同风格）：
        // 中文散文给人看，键值给机器取 —— `target\hooktest\e2e-a15.ps1` 就是靠它们
        // 断言的（PS 5.1 脚本是 ANSI，脚本里没法写中文模式串）。
        log::info(format!(
            "跳过瘦身 sigma={} delta={} net={} ctx={} tokens \
             —— 判为省小废大（省下的不比废掉的多），一个字都不动。",
            plan.sigma, plan.delta, plan.net, measured_tokens
        ));
    } else {
        for (mi, bi, n) in &plan.picked {
            let Some(block) = history
                .get_mut(*mi)
                .and_then(|m| m.get_mut("content"))
                .and_then(Value::as_array_mut)
                .and_then(|a| a.get_mut(*bi))
            else {
                continue;
            };
            // 抄下被瘦身的是哪个工具、带什么入参。结论检索的查询串仍要用这些标识符
            // 把相关结论拉回来；但**不再**据此生成占位结论（CMD-075）。
            let locator = if let Some(id) = block.get("tool_use_id").and_then(Value::as_str) {
                let name = tool_names.get(id).cloned();
                let input = tool_inputs.get(id).cloned().unwrap_or(Value::Null);
                if let Some(name) = name.as_deref() {
                    elided_msgs.push(json!({"role": "assistant", "content": [
                        {"type": "tool_use", "id": id, "name": name, "input": input.clone()}
                    ]}));
                }
                name.map(|n| elided_locator(&n, &input))
            } else {
                None
            };
            // 原位只留「原来是什么」的事实定位串，绝不写 `re-run to recover`。
            if let Some(old) = block.get("content").and_then(Value::as_str) {
                elided_volume.push(old);
            }
            block["content"] = json!(locator.unwrap_or_else(|| "[已折叠] tool output".to_string()));
            elided += 1;
            elided_chars += n;
        }
        if mode == Compact::Elide && elided > 0 {
            // 与上面那条「上下文压缩」汇总行配套：这里把**决策依据**也落一行，
            // 事后复盘不必再猜「当时为什么压这一段」（A15 的埋点口径）。
            log::info(format!(
                "瘦身决策 sigma={} delta={} net={} ctx={} tokens —— 省大废小，动手（命中折扣 {}×）",
                elided_chars, plan.delta, plan.net, measured_tokens, CACHE_HIT_DISCOUNT
            ));
        }
        if mode == Compact::ElideCold && elided > 0 {
            // 冷路径没有「判据」可记，只需留痕说明**为什么敢不看代价** ——
            // 事后复盘时它要与 `cache_cold=true` 那条日志配套看。
            log::info(format!(
                "冷缓存微清理：瘦身 {elided} 个可重现工具结果（省 {elided_chars} 字）\
                 —。缓存已过期，此时动历史零额外代价"
            ));
        }
    }

    // ② 丢弃：强制模式，或「已到丢弃水位却挤不出来」（说明体积在对话本身）。
    //    只瘦身档永不丢弃 —— 在 0.85 水位上丢整条消息会把缓存一次性废掉，
    //    而按 0.95 水位多等一会儿完全来得及。
    //    只瘦身档永不丢弃 —— 在 0.85 水位上丢整条消息会把缓存一次性废掉，
    let can_drop = match mode {
        // `ElideCold` 与 `Elide` 同：**永不丢整条消息**。冷缓存只免掉「动历史」的
        // 那笔缓存代价，并不改变「0.85 水位上丢消息会一次性废掉整段前缀」这个判断。
        Compact::Elide | Compact::ElideCold => false,
        Compact::Drop => elided == 0,
        Compact::Summarize => true,
        // append-only：**默认不丢**；只有保守折算后仍会顶到预算才回落（见 `append_only_must_drop`）。
        Compact::AppendOnly => append_only_must_drop(measured_tokens, elided_chars),
        Compact::Force => true,
    };
    let mut dropped = 0usize;
    // 被丢掉区间的起点（= 下面的 `head`；调用方据此修正回滚锚点，见 `CompactOutcome`）。
    let mut first_dropped: Option<usize> = None;
    // 被丢消息的正文体量（只用于 `freed` 。压缩后的体积估计。
    let mut dropped_volume = TextVolume::default();
    // 被丢掉的消息本体（摘要压缩的输入，见 CompactOutcome::dropped_msgs）
    let mut dropped_msgs: Vec<Value> = Vec::new();
    // 任务快照（backlog §8.3）：`TodoWrite` 的清单躺在**历史中段**，而它恰恰是「当前在做什么」
    // 的唯一载体 —— drop 一压就没了，模型随后就会跑偏（这正是 §8.3 要解决的问题）。
    // 所以**在 drain 之前**先把最近一条抄下来（源马上就不存在了），压缩完再钉回历史开头。
    // 只在「被丢的区间里真的含 TodoWrite」时抄 —— 否则与幸存的那份重复，反而干扰模型。
    let mut pinned_task_snapshot: Option<String> = None;
    if can_drop {
        // 固定前缀块 + 开场那条 user 文本消息都要留下：前者是 `history[0]` 的语义
        // （挪动即整段前缀缓存作废），后者是端点的「历史必须以 user 开头」硬要求。
        let anchor = leading_fixed_blocks(history.as_slice());
        let head = if history
            .get(anchor)
            .map(|m| {
                m.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(m)
            })
            .unwrap_or(false)
        {
            anchor + 1
        } else {
            anchor
        };
        let mut cut = history.len().saturating_sub(tail_keep).max(head);
        // 不能以 tool_result 开头（它必须紧跟对应的 tool_use）
        while cut < history.len() && is_tool_result_msg(&history[cut]) {
            cut += 1;
        }
        // 语义分层（S0，第 2 步）：`Drop` 档改「按层丢」—— 把保留层（L1 / L4）钉在保留侧。
        // **只收缩连续段的右边界**（`head..cut` 仍是一段连续区间），不把 drain 打散。
        // `Force`（400 兜底）**不走层感知**：它是「不压就撞上限」的安全刚需，必须能压下去；
        // 其被丢的 L4 仍进摘要 / 索引（`restore_after_compaction`），证据不消失。
        // append-only 的**回落**要走与 `Drop` 完全相同的一套（层感知 + 护栏）：它就是
        // 「今天的 Drop」，不是第三套丢弃策略。
        // 语义分层（S0，第 2 步）：仅无摘要的机械 `Drop` / `AppendOnly` 走层感知钉死边界；
        // `Summarize` 与 `Force` **不走** `layer_aware_drop_cut`：
        //   · 2026-12-05 一手日志实锤：`Summarize` 走层感知会被早期 L1/L4 钉死在「可丢 1 条」，
        //     全天 0 次摘要成功；
        //   · `Summarize` 被丢的 L1/L4 会完整进 9 段结构化摘要 + `pinned_user_contract` +
        //     `conclusions::extract_from_dropped` + `mind.db` 阶段归档，证据不消失且水位一步跌回低位。
        if matches!(mode, Compact::Drop | Compact::AppendOnly) {
            cut = layer_aware_drop_cut(history.as_slice(), &tool_names, head, cut);
        }
        if cut > head {
            if history[head..cut].iter().any(has_todo_write) {
                pinned_task_snapshot = latest_todo_snapshot(history);
            }
            dropped_msgs = history.drain(head..cut).collect();
            dropped = dropped_msgs.len();
            first_dropped = Some(head);
            for msg in &dropped_msgs {
                dropped_volume.merge(message_volume(msg));
            }
        }
    }
    // 用户要求快照：只。*丢过消息**的轮次钉回。
    // 2026-11-15：只。tool_result、没丢消息的轮次**不插消息** —。插在 history 靠前
    // 位置会从这条起作废整段前缀缓存（见下方「副作用」注释），而这类压缩发生得很频繁。
    // 「没丢消息也要重新强调目标」改由每轮贴在用户消息里。`goal_anchor` 承担（尾部，不碰前缀）。
    let pinned_user_contract = if dropped > 0 {
        user_contract_snapshot(&dropped_msgs)
    } else {
        None
    };
    // 固定前缀块占了历史开头几条（通常是 1 条 `context_block_message`；没注入时是 0）。
    // 合成消息只能插在它们**之后** —— 见下面那段的三条约束。
    let pin_index = leading_fixed_blocks(history.as_slice());
    // 历史必须以 user 文本消息开头，否则端点可能拒绝。
    //
    // CMD-028 P1-24：判据必须在**任何插入之前**算 —— 「先插标记、再判 starts_ok」永远判真，
    // 那正是旧实现里 `pinned` 与 `history` 实际增长量对不上的来源之一。
    // 「开头」指的是**第一条真实消息**：`history[0]` 可能是固定上下文块
    // （`context_block_message`），它不是这轮对话的一部分，也不该被动。
    let starts_ok = history
        .get(pin_index)
        .map(|m| m.get("role").and_then(Value::as_str) == Some("user") && !is_tool_result_msg(m))
        .unwrap_or(false);

    // CMD-028 P1-24：**合成消息只有一条**，且落点必须尊重固定前缀。
    //
    // 三条约束，缺一条都会变成回归：
    //   ① `history[0]` 若是固定上下文块（`context_block_message`），**它必须留在 0 号位** ——
    //      那是固定前缀的一部分，挪动等于整段前缀缓存作废（规范 6 / 禁用 45）；
    //   ② 所以落点是 `pin_index`（= 固定块的条数，通常是 1；没有固定块时是 0）；
    //   ③ 若落点正好是**被保留下来的那条开场 user 消息**（`head` 那条刻意不丢的提问），
    //      把合成文本**并进它**的第一段文本，而不是在它前面再插一条 —— 否则会出现
    //      「连续两条 user」这种端点会直接 400 的形态（而我们正是靠这条链兜 400 的）。
    // 旧实现插在 0 号位、且每条合成文本各占一条，两个错都在这段注释里被钉住。
    if pinned_user_contract.is_some() {
        history.retain(|m| !is_user_contract_msg(m));
    }
    let mut pinned_texts: Vec<String> = Vec::new();
    if !starts_ok {
        pinned_texts.push(TRIMMED_MARKER.to_string());
    }
    if let Some(contract) = pinned_user_contract {
        pinned_texts.push(contract);
        log::info("用户要求快照已钉住：压缩丢消息时保住原始目标与中途修改");
    }
    if let Some(snapshot) = pinned_task_snapshot {
        pinned_texts.push(snapshot);
        elog!("[agent] 任务快照已钉住：丢弃历史时保住了当前任务清单（backlog §8.3）");
    }
    let mut pinned = 0usize;
    let mut merged_into_head = false;
    if !pinned_texts.is_empty() {
        let text = pinned_texts.join("\n\n");
        match pin_insert(history, pin_index, &text) {
            PinTarget::Merged => merged_into_head = true,
            PinTarget::Inserted => pinned = 1,
        }
    }
    let _ = merged_into_head;
    if append_only {
        // 落一行「这一档到底做了什么」：瘦了多少、折算后离预算多远、有没有被迫丢消息。
        let freed = (elided_chars / APPEND_ONLY_CHARS_PER_TOKEN) as u64;
        log::info(format!(
            "append-only：瘦身 {elided} 块（省 {elided_chars} 字 ≈ {freed} token），折算后 ~{} / {} ⇒ {}",
            measured_tokens.saturating_sub(freed),
            max_context_tokens(),
            if dropped > 0 {
                format!("仍可能撞上限，回落 Drop 丢 {dropped} 条")
            } else {
                "不丢消息".to_string()
            }
        ));
    }

    if elided > 0 || dropped > 0 {
        // 走 `log::info` 落 agent 日志，**不再用 eprintln**（2026-09-20）：宿主只是把 stderr
        // 以 warn 级**镜像**一份，而这条恰恰是 A 类命中率崩塌的**唯一物证** ——
        // 实测 09-18 那次 elide（瘦身 23 个 tool_result / 省 176101 字）让当轮 `read`
        // 从 108160 掉到 2176，只能靠 lunac 日志的镜像行才找到。落自己的日志更直接。
        log::info(format!(
            "上下文压缩：瘦身 {elided} 个 tool_result（省 {elided_chars} 字），丢弃 {dropped} 条旧消息"
        ));
        // CMD-045：这里**不再**发 `context_compacted`。压缩本体只是「丢了多少」，
        // 而事件现在必须带 `summary` / `sections` / `conclusions` / `pointersCount` ——
        // 那几样要到 `restore_after_compaction` 才算得出来。CMD-045R：手动档与自动档
        // （Drop / AppendOnly / ElideCold / Elide / 预算 Force / 400 兜底）**全部**在
        // `restore_after_compaction` 之后调一次 `compaction_event`，那是唯一事件出口。
    }
    let mut freed = elided_volume;
    freed.merge(dropped_volume);
    CompactOutcome {
        elided,
        dropped,
        dropped_msgs,
        elided_msgs,
        pinned,
        first_dropped,
        freed,
    }
}

/// 手动压缩一次（stdin 输入类型 compact，2026-10-11）。
///
/// **复用自动压缩的同一条路径**（PreCompact hook -> compact_history(Force) -> 摘要压缩）——
/// 它只是 Force 档的第三个调用点（前两个：预算续命、400 兜底），不再抄一份压缩逻辑。
///
/// 护栏：
///   · 空历史：**不**调 compact_history。Force 档会给「开头不是 user 文本消息」的历史插一条
///     TRIMMED_MARKER 合成消息，空历史会因此被无中生有地塞一条 ⇒ 直接回 elided/dropped 均为 0
///     的回执，既不崩也不污染历史。
///   · read_only / plan 档：**允许**压缩。它只改内存里的 history，不写盘、不新增落点；自动路径
///     （预算闸 / 400 兜底）同样不看 read_only ⇒ 这里保持同一语义（PreCompact hook 照发）。
///   · 压不动（elided + dropped 均为 0）：这里回一条 0/0 的完整回执 —— 前端「已请求压缩」
///     的占位一定能收到明确回执。纯机械瘦身（只折叠旧工具结果、没丢消息也没摘要）则静默
///     改历史、不发卡片（CMD-075），免得伪造「沉淀 N 条结论」。
///   · 并发：本函数在**主循环**里调用；跑回合时主循环正阻塞在 run_query ⇒ 压缩期间到达的
///     compact 只会在 stdin 队列里排队、**等本回合收尾后才执行**（不打断流式 / 审批）。选最安全的排队。
///
/// CMD-045（2026-11-24）：
///   · `focus` = `/compact <关注点>` 那段文字，只进摘要请求的提示词（不改段结构）；
///   · `system/context_compacted` **只在本函数里、在 `restore_after_compaction` 之后**发一次，
///     且带全 `summary` / `sections` / `conclusions` / `pointersCount` / `compactedAtMs` ——
///     `compact_history` 已不再自己发事件，所以这里返回的 bool 只表示「是否真压动过」
///     （调用方据此在压缩边界刷新记忆快照，§待办 3-9 C），不再有「补发回执」这条语义。
/// 抽成函数便于单测：空历史 / 压不动两条路径都不联网。
pub(crate) fn manual_compact(
    cfg: &Cfg,
    history: &mut Vec<Value>,
    cwd: &Path,
    scope: tools::MemoryScope,
    focus: Option<&str>,
) -> bool {
    if history.is_empty() {
        log::info("手动压缩：历史为空，无可压缩内容");
        emit(compaction_event(0, 0, None, &[], 0, focus));
        return false;
    }
    fire_plain_hook("PreCompact", cwd, json!({ "trigger": "manual" }));
    let measured = cfg.last_input.get();
    // 记忆候选抽取（S1 第二切片）：压缩事件同样触发一次；**只落账本**、不改压缩行为、不改注入。
    extract_candidates(history, scope, 0);
    let out = compact_history(history, Compact::Force, measured);
    // 摘要压缩 + 结论索引写入 + 检索重注入：与自动路径同款（Force 档丢弃量最大，最值钱）。
    // 返回值里的条数本路径没有回滚锚点 ⇒ 不用；其余几样直接喂事件。
    let restore = restore_after_compaction(
        cfg,
        history,
        &out.dropped_msgs,
        &out.elided_msgs,
        scope,
        0,
        &crate::conclusions::default_dir(),
        focus,
    );
    // last_input 清零（与自动路径一致）：下一次请求重新按实测水位判断。
    cfg.last_input.set(0);
    let moved = out.elided + out.dropped > 0;
    if moved {
        // 只有真压动才推进滞回时钟 —— 「扫了一圈但没动」不该白等一个增长窗口。
        // CMD-028 P1-24：基准取压缩**后**的估计体积（`measured` 在手动压缩前往往已经
        // 归零 / 过时，直接拿它会给出一个偏小的基准，反而更容易反复压）。
        cfg.last_compact
            .set(compaction_estimate(measured, out.freed));
    }
    log::info(format!(
        "手动压缩：瘦身 {} 个 tool_result，丢弃 {} 条旧消息{}",
        out.elided,
        out.dropped,
        if focus.map(str::trim).is_some_and(|f| !f.is_empty()) {
            "（带关注点）"
        } else {
            ""
        }
    ));
    // 唯一一条回执：真摘要 / 真丢弃压缩发完整结构化字段；0/0 也发（前端要明确答复）。
    // 纯机械瘦身（只折叠旧工具结果、没丢消息也没摘要）不发卡片，静默改 history。
    if should_emit_compaction_card(
        out.elided,
        out.dropped,
        (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
    ) {
        emit(compaction_event(
            out.elided,
            out.dropped,
            (!restore.summary.is_empty()).then_some(restore.summary.as_str()),
            &restore.conclusions,
            restore.pointers_count,
            focus,
        ));
    }
    moved
}
