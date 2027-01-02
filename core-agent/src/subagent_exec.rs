//! `run_subagent` main loop (moved verbatim out of `lib.rs`).
//! Split Batch 17: pure mechanical move out of `lib.rs`, zero behavior change.
//!
//! Call sites keep using unprefixed names via `use subagent_*::*;` in `lib.rs`.

use super::*;

/// 跑一个子代理，返回它的产出（`Err` = 整条链路失败）。
///
/// **走非流式**（`stream: false`）：主对话只要结果，中间过程不进 UI，一次取回整包
/// 还能省掉一整套 SSE 解析分支。代价是子代理内部没有逐字流式 —— 这是刻意的。
///
/// 与主循环的关系：**工具审批照做**（传 `spec.ask_permission`）—— `<Agent>` 本身的调用
/// 已经让用户批过一次，但那是「批准派一个子代理」，不是「预先批准它接下来要做的
/// 每一件事」；子代理内部的写操作仍逐次走 `can_use_tool`。
///
/// `bridge` 由调用方给（2026-09-20，A4 起本函数被**后台复盘 fork** 复用）：
/// `Agent` 工具传 `None`（子代理不接桥，见约束⑤的邻居）；复盘 fork 传**它自己那条**桥
/// —— 它只有一个方法要用：`Remember` 背后的 `lunac/memory_write`。
///
/// `resumed`：角色常驻带进来的旧会话（§待办 3-22 分片 4）。传空切片 = 旧行为逐字节不变
/// （fork 技能与后台复盘都传空 —— 它们不是「同一角色的重复派发」）。
pub(crate) fn run_subagent(
    cfg: &Cfg,
    tctx: &tools::Ctx,
    spec: &ForkSpec,
    mut bridge: Option<&mut mcp::McpSet>,
    prompt: &str,
    resumed: &[Value],
) -> Result<SubagentOutcome, String> {
    let task_id = spec.task_id;
    let max_rounds = spec.max_rounds;
    let soft_rounds = spec.soft_rounds.min(max_rounds);
    let budget_tokens = spec.budget_tokens;
    // 多代理通信（A13，2026-10-05）：把本线程标记为「正在跑 <task_id>」——
    // `ListPeers` / `SendMessage` 靠它认出「我是谁」（主循环线程上为 `None` = 主代理）。
    // guard 在返回时还原：串行批里子代理就跑在主线程上，必须还原成「主代理」，
    // 否则主循环后续调用 ListPeers 会把自己当成某个已结束的子代理。
    let _me = peers::enter(task_id);
    // 登记为存活 peer（`spec.peer` 为 `None` 时不登记，见字段注释）。登记点放在**这里**
    // 而不是各调用方：`Agent` 与 fork 技能会合进同一个并发批（A14），两者都必须登记，
    // 否则会出现「A 看得见 B、B 却看不见 A」的不对称。
    let _peer_reg = spec.peer.map(|desc| {
        peers::bus().register(task_id, desc);
        PeerReg(task_id.to_string())
    });
    // 写类档位直接拒绝（只读档 / 计划相位）：子代理会写文件、跑命令 —— 它靠这个干活。
    // 派生出去的子代理**共享同一份 `plan_phase`**（`Arc`），所以这里拒的是「派出去」
    // 这个动作本身；它内部的每次写操作各自也还会再被拦一次（`tools::run` 那一层）。
    if let Some(why) = tools::write_blocked(tctx, "Agent") {
        return Err(why);
    }
    let mut history: Vec<Value> = subagent_seed_history(resumed, prompt);
    let mut spent: u64 = 0;
    let mut last_text = String::new();
    // 收口提示只注入一次（轮数倒数第二 **或** 预算到 80%，先到者生效）。
    let mut hinted = false;
    // 撞预算后的**纯报告轮**：请求里不带 tools，只让模型把已有结论写完。
    let mut report_only = false;
    // 上下文超限只压缩一次（2026-11-15，见下面。400 分支）。
    let mut compacted_context = false;
    // 内部过程转发器（仅「用户可见的 `Agent` 工具调用」为 `Some`；复盘 / fork 技能为 `None`
    // ⇒ 全程一个 `task_event` 都不发，静默不变量）。
    let mut fwd = subtask_forwarder(spec.emit_subtask);
    // 后台子代理的取消点（§待办 3-28.7）：每轮开头、每次工具执行前各看一次。
    // 只看标志、不做抢。—。正在飞的那一。HTTP 请求会先自然结束（最。`REQUEST_TIMEOUT_SECS`）。
    let cancelled = || {
        spec.cancel
            .as_ref()
            .map(|flag| flag.load(Ordering::Relaxed))
            .unwrap_or(false)
    };
    // 本次 fork 里**已发出的工具进度条数**（CMD-042 ③）：`task_progress.step` 逐次 +1，
    // 让前端能显示「第 N 步」而不是永远一个「子任务运行中」。
    let mut progress_steps: u64 = 0;

    // 子代理同样启用 EditVerifyGate，防止改完 .rs/.ts/.tsx 未验证就直接交回主代理。
    let mut sub_verify_gate = edit_verify::EditVerifyGate::new();

    for round in 1..=max_rounds {
        if cancelled() {
            log::warn(format!("子代理 {task_id} 被用户终止（第 {round} 轮开始前）"));
            return Err(format!(
                "已被用户终止（后台子代理 {task_id}，第 {round} 轮开始前）",
            ));
        }
        // CMD-042 ③：轮首也发一条 —— 模型那一轮可能要跑十几秒，中间没有任何事件，
        // 前端看上去就是卡住了。`tool` 空串 = 「这一轮在思考」，不是工具执行。
        if spec.emit_progress && round > 1 {
            emit(with_meta(
                json!({
                    "type": "system", "subtype": "task_progress",
                    "task_id": task_id, "round": round, "tool": "",
                    "step": progress_steps,
                }),
                &spec.event_meta,
            ));
        }
        // 收口提示（2026-10-16 / 2026-10-24 / CMD-084）：**软收口轮**（explore 6 /
        // 实现类 10）**或** 预算到 80% 时注入一次；复盘 fork 的软收口 = 倒数第二轮。
        // 落点纪律同 `TURN_BUDGET_HINT`：拼进已有 `tool_result` 内部，不动消息条数。
        if !hinted
            && (subagent_soft_wrap_due(round, soft_rounds)
                || subagent_wrap_hint_due(round, max_rounds)
                || subagent_budget_wrap_due(spent, budget_tokens))
            && append_hint_to_last_tool_result(&mut history, SUBAGENT_WRAP_HINT)
        {
            hinted = true;
        }
        // 多代理通信（A13，2026-10-05）：先把兄弟投来的消息读进本子代理的 history
        // （每轮取一次，取走即清空）再发请求，这样本轮就能看到它。按 §11 规则 54 的口径，
        // 消息只进**本子代理**的 history，绝不回灌主对话 —— 通道只存在于兄弟之间。
        for (from, content) in peers::bus().drain(task_id) {
            log::info(format!(
                "子代理 {task_id} 收到 {from} 的消息（{} 字）",
                content.chars().count()
            ));
            history.push(json!({
                "role": "user",
                "content": [{ "type": "text", "text": format!("[message from {from}]\n{content}") }],
            }));
        }
        // 生成参数与主循环**同源**（2026-09-20 复查修）。原先这里是「固定
        // `max_tokens: 4096` + 完全不发 `thinking`」，两个后果都不对：
        //   ① 端点**不发该字段 ≠ 关思考**（实测默认就是开的，见 ai-spec §3.5），而思考
        //      文本算在 `max_tokens` 里 ⇒ 4096 很容易被思考吃光，报告被截断成
        //      `(subagent … finished without writing a report)`；
        //   ② 用户显式关掉思考（`LUNAC_THINKING=off`）时子代理却照旧思考 —— 开关失效。
        // 直接复用 `cfg.thinking`：里面存的是主循环**已经跑通并缓存**的形态（400 降级
        // 的结果），所以子代理不必再走一遍降级链 —— 能派子代理，说明主请求至少成功过一次。
        // CMD-084：`spec.thinking` 有值时优先（explore 只读子代理已按父档降级）。
        let plan = spec.thinking.unwrap_or_else(|| cfg.thinking.get());
        let mut body = json!({
            "model": cfg.model,
            "max_tokens": request_max_tokens(&cfg.model, &cfg.endpoint, plan),
            "stream": false,
            "system": spec.system,
            "messages": history,
        });
        // 与主循环同样的守卫：`tools: []` 在部分端点是非法参数；工具被
        // `--disallowedTools` 全裁掉时就是这个形态（子代理只剩「直接答」一条路）。
        // 纯报告轮**刻意不带 tools** —— 这是「撞预算后必须交完整报告」的硬保证。
        if !spec.defs.is_empty() && !report_only {
            body["tools"] = json!(spec.defs);
        }
        if let Some(t) = plan.to_json() {
            body["thinking"] = t;
        }
        // 调试转储（LUNAC_DUMP_API）：子代理非流式，request/response 各一行。
        // req_id = sub-<task_id>-r<round> —— 子代理用量落在 result.usage.subagent.requests[]
        // （那是个扁平列表、按完成顺序排，按下标对不准），req_id 自带 task_id 与轮次更精确。
        let dump_on = log::dump_api_enabled();
        let dump_rid = if dump_on {
            let rid = format!("sub-{task_id}-r{round}");
            log::dump_api("request", &rid, &cfg.model, None, None, &body);
            rid
        } else {
            String::new()
        };
        // 子代理请求的瞬时失败重试。026-11-15）：子代理动辄跑 20 轮、每轮都烧钱。
        // 一次瞬。429 / 5xx 丢掉整单等于前面所有轮次的 token 全部白费。只。
        // `retryable_status` 与网络层错误重试，次数比主循环更小（子代理不是关键路径）。
        const SUBAGENT_MAX_RETRIES: usize = 2;
        let mut sub_attempt = 0usize;
        let (status, raw) = loop {
            let sent = model_post(cfg)
                .header("authorization", format!("Bearer {}", cfg.token))
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .json(&body)
                .send();
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    if sub_attempt < SUBAGENT_MAX_RETRIES {
                        sub_attempt += 1;
                        let delay = retry_delay_ms(sub_attempt, None);
                        log::warn(format!(
                            "子代理 {task_id} 请求发送失败（{e}），{delay}ms 后重试（第 {sub_attempt} 次）"
                        ));
                        // CMD-053：退避也必须可取消 —— 用户按停之后不许再等满这一拍
                        // 再撞一次请求（那正是「点了停止还在重试」的来源）。
                        if sleep_or_cancel(std::time::Duration::from_millis(delay)) {
                            log::info("TURN_CANCEL：子代理退避重试被用户停止");
                            return Err("子代理请求被用户停止".into());
                        }
                        continue;
                    }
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
                    return Err(format!("子代理请求发送失。 {e}"));
                }
            };
            let status = resp.status();
            // CMD-028 P1-24：`Retry-After` 在子代理这条路上原本被完全忽略（三处
            // `retry_delay_ms(…, None)`）。端点在对我们限流时会明确说「等 N 秒」，
            // 我们却按 1s / 2s 撞回去 —— 这既是白烧重试次数，也让限流窗更长。
            // 与主循环同源：解析成功的秒数交给 `retry_delay_ms`（它自带上限夹取）。
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let raw = match resp.text() {
                Ok(raw) => raw,
                Err(e) => {
                    if sub_attempt < SUBAGENT_MAX_RETRIES {
                        sub_attempt += 1;
                        let delay = retry_delay_ms(sub_attempt, None);
                        log::warn(format!(
                            "子代。{task_id} 响应读取失败（{e}），{delay}ms 后重试（。{sub_attempt} 次）"
                        ));
                        if sleep_or_cancel(std::time::Duration::from_millis(delay)) {
                            log::info("TURN_CANCEL：子代理读重试被用户停止");
                            return Err("子代理响应读取被用户停止".into());
                        }
                        continue;
                    }
                    return Err(format!("子代理响应读取失败: {e}"));
                }
            };
            if dump_on {
                log::dump_api(
                    "response",
                    &dump_rid,
                    &cfg.model,
                    Some(status.as_u16()),
                    None,
                    &Value::String(raw.clone()),
                );
            }
            if !status.is_success() && retryable_status(status.as_u16())
                && sub_attempt < SUBAGENT_MAX_RETRIES {
                    sub_attempt += 1;
                    let delay = retry_delay_ms(sub_attempt, retry_after);
                    log::warn(format!(
                        "子代理 {task_id} 收到 HTTP {status}（可重试），{delay}ms 后重试（第 {sub_attempt} 次）"
                    ));
                    if sleep_or_cancel(std::time::Duration::from_millis(delay)) {
                        log::info("TURN_CANCEL：子代理 HTTP 退避被用户停止");
                        return Err("子代理请求被用户停止".into());
                    }
                    continue;
                }
            break (status, raw);
        };
        // 端点回报上下文超。压缩一次后重试。026-11-15）。子代理一。20 轮、每轮都。
        // tool_result，比主循环更容易撞端点上下文上限；原实现直接整单失败，前面轮次的
        // token 全白花。只压缩一次：第二次仍 400 就按真实错误返回。
        if status == 400 && !compacted_context && context_related_error(&raw) {
            compacted_context = true;
            // CMD-028 P1-24：**先发 PreCompact，再压缩**。
            //
            // 原顺序是「压缩 → fire_plain_hook(PreCompact)」，与这个名字正好相反：
            // hook 的语义是「我要压缩了，你有机会先做点什么」（写盘 / 清理），拿到的是
            // 压缩**前**的现场。放在压缩之后，hook 看到的是已经瘦过的历史，任何依赖
            // 「丢了多少」的钩子都拿不到正确信息。
            // 主循环那条路本来就是「先 hook 再压」，这里与它对齐。
            crate::fire_plain_hook("PreCompact", &tctx.cwd, json!({ "trigger": "subagent" }));
            let out = compact_history(&mut history, Compact::Force, 0);
            log::warn(format!(
                "子代理 {task_id} 端点回报上下文超限，压缩 {} 条后重试",
                out.dropped
            ));
            continue;
        }
        if !status.is_success() {
            return Err(format!(
                "子代理请求失败（HTTP {status}）: {}",
                crate::log::truncate_chars(&raw, 400)
            ));
        }
        let parsed: Value =
            serde_json::from_str(&raw).map_err(|e| format!("子代理响应不是合法 JSON: {e}"))?;

        // 用量累计：命中缓存的也算真实吞吐（它同样占预算，只是单价低）
        if let Some(u) = parsed.get("usage") {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            let (r_in, r_out, r_read, r_create) = (
                n("input_tokens"),
                n("output_tokens"),
                n("cache_read_input_tokens"),
                n("cache_creation_input_tokens"),
            );
            spent += subagent_usage_units(r_in, r_out, r_read, r_create);
            // 同时记进**主循环那本账**（2026-09-29）：子代理的 token 平台照收钱，
            // 此前却完全没进 `result.usage` ⇒ 本地用量日志与账单对不上。
            // 2026-10-27 起按 `spec.usage` 分账（子代理 / 复盘各一本）。
            match spec.usage {
                UsageKind::Subagent => cfg.sub.record(r_in, r_read, r_create, r_out),
                UsageKind::Review => cfg.review.record(r_in, r_read, r_create, r_out),
            }
        }

        // 拆包：只要 text 与 tool_use —— thinking 等块**不回灌**（回灌会 400，
        // 同主循环的规矩），但文本块要 push 回 history，否则端点看不到自己说过的话。
        let mut blocks: Vec<Value> = Vec::new();
        let mut calls: Vec<(String, String, Value)> = Vec::new();
        // 转发给前端的展示块（含 thinking —— history 不放它，但「让用户看到思考」要它）。
        // 形状与主循环的 `display` 同构，前端可复用同一套块渲染。
        let mut display: Vec<Value> = Vec::new();
        if let Some(arr) = parsed.get("content").and_then(Value::as_array) {
            for b in arr {
                match b.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(t) = b.get("text").and_then(Value::as_str) {
                            if !t.trim().is_empty() {
                                last_text = t.to_string();
                                display.push(json!({ "type": "text", "text": t }));
                            }
                        }
                        blocks.push(b.clone());
                    }
                    "thinking" => {
                        if let Some(t) = b.get("thinking").and_then(Value::as_str) {
                            if !t.is_empty() {
                                display.push(json!({ "type": "thinking", "thinking": t }));
                            }
                        }
                    }
                    "tool_use" => {
                        let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                        let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                        let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
                        blocks.push(b.clone());
                        display.push(json!({
                            "type": "tool_use", "id": id, "name": name, "input": input.clone(),
                        }));
                        calls.push((id, name, input));
                    }
                    _ => {}
                }
            }
        }
        if !blocks.is_empty() {
            history.push(json!({ "role": "assistant", "content": blocks }));
        }

        // 内部过程转发：本轮的助手消息（思考 / 文本 / 工具调用）按发生顺序发出。
        // **只 emit，不进任何 history** —— 主对话前缀缓存不变量因此不受影响。
        if let Some(f) = fwd.as_mut() {
            f.send(task_id, "assistant", &display);
        }

        if calls.is_empty() {
            // 子代理改完 .rs/.ts/.tsx 却尚未运行任何验证命令时，在预算与轮次允许下提醒一次，
            // 防止未验证的代码直接回交主代理造成返工。
            if !report_only && round < max_rounds && spent < budget_tokens {
                if let Some(reminder) = sub_verify_gate.reminder() {
                    sub_verify_gate.mark_reminded();
                    history.push(json!({
                        "role": "user",
                        "content": [{ "type": "text", "text": reminder }],
                    }));
                    continue;
                }
            }
            let raw = if last_text.trim().is_empty() {
                format!("(subagent {task_id} finished without writing a report)")
            } else {
                last_text
            };
            // 纯报告轮 = 预算撞墙后的收尾：报告本身是完整的，但任务是被预算截断的，
            // 因此 `partial` 仍为真（日志 / 前端据此提示「部分完成」）。
            let text = if report_only {
                format!(
                    "[subagent {task_id}: budget reached at round {round}; final report]\n\n{raw}"
                )
            } else {
                raw
            };
            return Ok(SubagentOutcome {
                text,
                partial: report_only,
                spent,
                history,
            });
        }

        // 预算闸门。*先检查再执行下一批工。*，把「已经烧掉多少」如实算进去。
        // 撞墙不再直接返回上一条 `last_text`（那是 134–345 字的残片）：给每个未执行的
        // tool_use 补一条 `tool_result`（保持协议合法），然后进入**纯报告轮**。
        if spent > budget_tokens {
            // 撞墙要能被看见（2026-10-16）：日志留痕 + `task_done.partial`（见调用方）。
            log::warn(subagent_wall_note(task_id, "budget", budget_tokens, round, spent));
            let skipped: Vec<Value> = calls
                .iter()
                .map(|(id, _, _)| {
                    json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": SUBAGENT_BUDGET_SKIP,
                        "is_error": true,
                    })
                })
                .collect();
            history.push(json!({ "role": "user", "content": skipped }));
            if report_only {
                // 理论上不可达（纯报告轮不带 tools），但别让异常输入变成死循环。
                return Ok(SubagentOutcome {
                    text: last_text,
                    partial: true,
                    spent,
                    history,
                });
            }
            report_only = true;
            continue;
        }

        // 工具串行执行（子代理里不做只读并行：收益小于「多一层并发状态」的复杂度）
        let mut results: Vec<Value> = Vec::with_capacity(calls.len());
        for (id, name, input) in &calls {
            // 取消点②：每件工具执行前 —。撞在「一。5 个写操作」中间也不会一路写到底。
            if cancelled() {
                log::warn(format!(
                    "子代理 {task_id} 被用户终止（第 {round} 轮，工具 {name} 执行前）"
                ));
                return Err(format!(
                    "已被用户终止（后台子代理 {task_id}，第 {round} 轮，工具 {name} 之前）",
                ));
            }
            if spec.emit_progress {
                // CMD-042 ③：带上**步号**（1、2、3…）与轮号。前端拿它做「第 N 步：Cmd」，
                // 否则连跑 20 轮时用户只看得出「还在跑」，看不出走到哪儿了。
                progress_steps += 1;
                emit(with_meta(
                    json!({
                        "type": "system", "subtype": "task_progress",
                        "task_id": task_id, "round": round, "tool": name,
                        "step": progress_steps,
                        "total": calls.len(),
                    }),
                    &spec.event_meta,
                ));
            }
            // hooks（A9）：子代理里的每次工具调用**同样**过 PreToolUse / PermissionRequest
            // —— 「派代理」那一次批准只覆盖派人这个动作，不覆盖它内部每次写操作（规则 14）。
            //
            // CMD-028 P1-24：审批卡返回的 `updatedInput` 必须生效。原来这里写的是
            // `Decision::Allow(_) => None`，把返回值直接丢掉 —— 用户在卡片里「允许并修改」
            // 填的值不落地，实际执行的仍是模型原来的参数（与主循环 `Input::Approve`
            // 那条路不一致）。现在非空对象**覆盖**原参数，空对象 = 「用原参数」。
            let mut effective_input: Option<Value> = None;
            let denied = match hook_tool_gate("PreToolUse", &tctx.cwd, name, id, input) {
                HookGate::Deny(r) => Some(format!("Denied by PreToolUse hook: {r}")),
                gate => {
                    // R4 预检先于审批：Deny 不弹卡；Ask 强制人工确认（auto 档也不例外）。
                    let r4 = tools::r4_preflight(&tctx, name, input);
                    let force_user_confirmation = matches!(r4, tools::R4Preflight::Ask(_));
                    let outside_workspace = matches!(
                        &r4,
                        tools::R4Preflight::Ask(reason)
                            if tools::r4_ask_is_outside_workspace(reason)
                    );
                    if let tools::R4Preflight::Deny(reason) = &r4 {
                        Some(reason.clone())
                    } else {
                        let allowed = matches!(gate, HookGate::Allow)
                            && !hook_allow_needs_card(name, input)
                            && !force_user_confirmation;
                        let mode_allows_write =
                            !tctx.read_only || tools::gated_in_read_only(name);
                        let session_granted =
                            tools::session_grant_covers_call(&tctx, name, input);
                        let needs_card = !session_granted
                            && ((tools::needs_approval(name) && mode_allows_write)
                                || (force_user_confirmation && mode_allows_write));
                        if !allowed && needs_card {
                            match approval_policy() {
                                // 单发 + 用户显式点名的写类工具（阶段 2B）：放行；但凭据扫描
                                // 命中（`hook_allow_needs_card`）或 R4 Ask 时照旧拒绝 —— 无人
                                // 值守绝不能把「写了密钥 / 越界」这件事静默放过去。
                                ApprovalPolicy::UnattendedDeny
                                    if unattended_allows(name)
                                        && !hook_allow_needs_card(name, input)
                                        && !force_user_confirmation =>
                                {
                                    None
                                }
                                ApprovalPolicy::UnattendedDeny => Some(unattended_deny_reason(name)),
                                ApprovalPolicy::UnattendedAllow if force_user_confirmation => {
                                    Some(format!(
                                        "SecurityGuard requires user confirmation for {name}, and this \
                                         channel has no approval UI. Run it from the desktop app."
                                    ))
                                }
                                ApprovalPolicy::UnattendedAllow => None,
                                ApprovalPolicy::Stdio if spec.ask_permission => {
                                    match hook_tool_gate(
                                        "PermissionRequest",
                                        &tctx.cwd,
                                        name,
                                        id,
                                        input,
                                    ) {
                                        HookGate::Deny(r) => {
                                            Some(format!("Denied by PermissionRequest hook: {r}"))
                                        }
                                        HookGate::Allow
                                            if !hook_allow_needs_card(name, input)
                                                && !force_user_confirmation => None,
                                        // 第二模型预审（§待。3-28.14）：子代理里的每次写操作
                                        // 与主循环同一条闸 —。deny / escalate，永。allow。
                                        _ => match second_review::gate(name, input) {
                                            Some(reason) => Some(reason),
                                            None => match await_approval(
                                                open_approval(
                                                    name,
                                                    id,
                                                    input,
                                                    Some(task_id),
                                                    force_user_confirmation,
                                                    outside_workspace,
                                                ),
                                                input,
                                            ) {
                                                Decision::Allow(v)
                                                    if v.is_object()
                                                        && v.as_object()
                                                            .map(|o| !o.is_empty())
                                                            .unwrap_or(false) =>
                                                {
                                                    log::info(format!(
                                                        "子代理审批：用户修改了 {name} 的入参，按修改后的参数执行"
                                                    ));
                                                    effective_input = Some(v);
                                                    None
                                                }
                                                Decision::AllowWithSessionGrant(v) => {
                                                    tools::grant_session_outside_for_call(
                                                        tctx, name, input,
                                                    );
                                                    log::info(format!(
                                                        "子代理审批：本次会话允许 {name} 访问工作区外目标目录"
                                                    ));
                                                    if v.is_object()
                                                        && v.as_object()
                                                            .map(|o| !o.is_empty())
                                                            .unwrap_or(false)
                                                    {
                                                        effective_input = Some(v);
                                                    }
                                                    None
                                                }
                                                Decision::Allow(_) => None,
                                                Decision::Deny(msg, _) => Some(msg),
                                            },
                                        },
                                    }
                                }
                                ApprovalPolicy::Stdio => None,
                            }
                        } else {
                            None
                        }
                    }
                }
            };
            let eff = effective_input.as_ref().unwrap_or(input);
            let (text, is_error) = run_one_tool(
                tctx,
                // `Agent` 工具传的是 `None`（子代理不接桥：桥是单线程 stdio 通道，主循环还
                // 持有它）；复盘 fork 传的是**它自己那条桥**（见 `run_review_fork`），
                // 所以这里不能写死。
                bridge.as_deref_mut(),
                spec.skills,
                id,
                name,
                // 审批卡改过的参数优先（见上面 `effective_input` 的注释）。
                eff,
                denied.as_deref(),
            );
            if !is_error {
                match name.as_str() {
                    "Write" | "Edit" => {
                        if let Some(p) = eff.get("file_path").and_then(Value::as_str) {
                            sub_verify_gate.note_write(p);
                        }
                    }
                    "ApplyPatch" => {
                        if let Some(patch_str) = eff.get("patch").and_then(Value::as_str) {
                            if let Ok(parsed) = apply_patch::parse(patch_str) {
                                for p in parsed.paths() {
                                    sub_verify_gate.note_write(&p);
                                }
                            }
                        }
                    }
                    "PowerShell" | "Cmd" | "SandboxExec" => {
                        if let Some(cmd) = eff.get("command").and_then(Value::as_str) {
                            sub_verify_gate.note_command(cmd, true);
                        }
                    }
                    _ => {}
                }
            }
            results.push(tool_result_block(name, id, text, is_error));
        }
        // 内部过程转发：本轮的工具结果按调用顺序发出（在写回子代理 history **之前**借用，
        // 之后 `results` 被 move 进 json!）。同样只 emit、不进主对话。
        if let Some(f) = fwd.as_mut() {
            f.send(task_id, "user", &results);
        }
        history.push(json!({ "role": "user", "content": results }));
    }

    // 打满轮数上限：撞墙要能被看见（2026-10-16）—— 日志留痕 + `task_done.partial`（见调用方）。
    log::warn(subagent_wall_note(task_id, "rounds", max_rounds as u64, max_rounds, spent));
    Ok(SubagentOutcome {
        text: format!(
            "[subagent {task_id}: hit its {max_rounds}-round ceiling; partial report \
             follows]\n\n{last_text}"
        ),
        partial: true,
        spent,
        history,
    })
}
