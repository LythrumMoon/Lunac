//! Fork skill / background review fork / memory-candidate extraction
//! (moved verbatim out of `lib.rs`).
//!
//! Split Batch 16: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod fork_review; use fork_review::*;` in `lib.rs`.

use super::*;

// ── fork 技能的实现（A5，2026-09-20）────────────────────────────────
//
// 技能有两种模式（frontmatter 的 `context: fork`）：inline 把正文注入主对话让主循环照做，
// fork 则**派一个子代理去执行**、只把报告带回来。判据与执行路径都抄旧 CLI
// （`core/skills/loadSkillsDir.ts` 的 `executionContext`、`core/tools/SkillTool/SkillTool.ts`
// 的 `executeForkedSkill()`）。

/// fork 技能能不能跑。
///
/// **只读档 / 计划相位一律拒绝** —— 与 `Agent` 同理，而且理由更强：技能正文是**用户装的**、
/// 里面可以写任意 `Cmd`，放它出去等于把「只读」这个承诺交给第三方的 md 文件去守。
/// （inline 技能不看这道闸：它只把 md 正文交回主循环，与 `Read` 同级。）
pub(crate) fn fork_skill_allows(tctx: &tools::Ctx) -> Result<(), String> {
    match tools::write_blocked(tctx, "fork skills") {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// 按 `allowed-tools` 从子代理工具集里挑出这次 fork 能用的工具。
///
/// **同一份判。*服务两条路径（§待。3-28.10 ②）。
///   · fork 技能（`run_forked_skill`）—。单条技能；
/// `mcp__*` 弄进来 —— 那三类已被 `subagent_tool_defs()` 剔除，**判据只有一处**。
///
/// 白名单为空 = 不限制；非空但一个都没匹配上 = **一件也不给**（fail-closed：白名单写错时
/// 宁可让子代理只靠推理，也不能悄悄放开成全集）。*只在传入。defs 里挑**，所以技能无法。
/// `mcp__*` 弄进来 —— 那三类已被 `subagent_tool_defs()` 剔除，**判据只有一处**。
pub(crate) fn allowed_tools_subset(skills: &[&skills::Skill], defs: &[Value]) -> Vec<Value> {
    let mut allowed: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut declared = false;
    for skill in skills {
        if skill.allowed_tools.is_empty() {
            continue;
        }
        declared = true;
        allowed.extend(skill.allowed_tools.iter().map(String::as_str));
    }
    if !declared {
        return defs.to_vec();
    }
    defs.iter()
        .filter(|d| {
            let name = d.get("name").and_then(Value::as_str).unwrap_or("");
            allowed.contains(name)
        })
        .cloned()
        .collect()
}

pub(crate) fn fork_skill_tools(skill: &skills::Skill, subagent_defs: &[Value]) -> Vec<Value> {
    allowed_tools_subset(&[skill], subagent_defs)
}

/// `Skill` 工具的 **fork 特判**：派子代理执行技能，返回它的报告。
///
/// 与 `run_agent_tool` 共用 `run_subagent()` + `ForkSpec` —— 这正是 A4 当初把八个差异收进
/// 结构体的回报：第三个调用方只多出「工具集来自技能自己」这一项。四点差异：
///   · 工具集 = `fork_skill_tools()`（技能 frontmatter 的 `allowed-tools`）；
///   · 任务 = **技能正文**（`$ARGUMENTS` 已替换），前置一句「照它做完并报告」；
///   · `emit_progress = true`：这是**用户/模型主动发起**的，进度必须回前端。
///     与 A4 的后台复盘相反 —— 那个是无人值守，发进度会让状态栏停在错的文案上；
///   · `ask_permission` 随前端运行方式：技能里写 `Cmd` / `Write` 时，子代理内部**逐次**
///     再走 `can_use_tool`，**不是「批了技能就等于批了它要做的一切」**（同 `Agent`）。
///
/// `emit_subtask = true`（E1 扩展，2026-10-16）：内部过程（思考 / 工具 / 命令）同样转发 —— fork
/// 技能没有 `Agent` 卡，前端在保留的 `.subtask-panel` 行里展开查看（复用与 `Agent` 框格同一套渲染）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_forked_skill(
    cfg: &Cfg,
    tctx: &tools::Ctx,
    subagent_defs: &[Value],
    skill_list: &[skills::Skill],
    subagent_system: &str,
    ask_permission: bool,
    skill: &skills::Skill,
    input: &Value,
    denied: Option<&str>,
) -> (String, bool) {
    if let Some(msg) = denied {
        return (format!("User denied this tool call: {msg}"), true);
    }
    if let Err(e) = fork_skill_allows(tctx) {
        return (format!("[{e}]"), true);
    }

    let args = input.get("args").and_then(Value::as_str).unwrap_or("");
    // 子代理看不到主对话，也看不到主对话里那份技能清单 —— 自带的脚本 / 参考资料必须
    // 跟着任务说明一起给它，否则「技能写了要用 scripts/x.py」它只会去猜路径。
    let task = format!("{}{}", skills::instruction(skill, args), skills::resources_note(skill));
    let defs = fork_skill_tools(skill, subagent_defs);
    if !skill.allowed_tools.is_empty() && defs.is_empty() {
        log::warn(format!(
            "fork 技能 {} 的 allowed-tools（{}）在内置工具里一个都没匹配上 —— 子代理将无工具可用",
            skill.key,
            skill.allowed_tools.join(", ")
        ));
    }

    let task_id = format!("skill-{}", TASK_SEQ.fetch_add(1, Ordering::Relaxed) + 1);
    // §待办 3-28.10 。技能级记忆：只在宿主开关打开时读。/ 生效。
    // 注入点在这里（fork 子代理自己的 system），主对话前缀一个字都不动。
    let skill_memory_on = skills::skill_memory_enabled();
    let memory_text = if skill_memory_on {
        skills::skill_memory_text(&skill.key)
    } else {
        None
    };
    let fork_system = match &memory_text {
        Some(text) => {
            log::info(format!(
        "fork 技能 {} 注入技能级记忆 {} 字符",
                skill.key,
                text.chars().count()
            ));
            format!("{subagent_system}{}", render_skill_memory(&skill.key, text))
        }
        None => subagent_system.to_string(),
    };
    // 同一个开关决。`Remember` 写哪一份：技。fork 里写技能命名空间，不污染全局。
    let fork_ctx_storage;
    let fork_ctx = if skill_memory_on {
        fork_ctx_storage = {
            let mut ctx = tctx.clone();
            ctx.skill_scope = Some(skill.key.clone());
            ctx
        };
        &fork_ctx_storage
    } else {
        tctx
    };
    emit(json!({
        "type": "system", "subtype": "task_started",
        "task_id": task_id, "description": skill.key,
    }));
    log::info(format!(
        "fork 技能 {} 启动（工具 {} 件：{}）",
        skill.key,
        defs.len(),
        defs.iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(",")
    ));

    let started = Instant::now();
    // 技能记忆要写到宿主（`lunac/memory_write`）⇒ **只在开开关时**自建一条短命桥。
    // 与复。fork 同一模式；关开关时行为与改造前逐字节一致（不连、不 spawn）。
    let mut skill_bridge = if skill_memory_on {
        connect_memory_bridge()
    } else {
        None
    };
    let out = run_subagent(
        cfg,
        fork_ctx,
        &ForkSpec {
            task_id: &task_id,
            system: &fork_system,
            defs: &defs,
            // 子代理能读**其它技能**（组合很自然）；fork 技能的递归由 `skills::run()`
            // 的 fork 守卫挡住 —— 那里会明确回「不能在 inline 路径加载」。
            skills: skill_list,
            ask_permission,
            max_rounds: MAX_SUBAGENT_ROUNDS,
            soft_rounds: subagent_role::DEFAULT_SOFT_ROUNDS,
            // fork 技能不分角色 ⇒ 跟随父代理的思考档。
            thinking: None,
            budget_tokens: SUBAGENT_BUDGET_TOKENS,
            emit_progress: true,
            // fork 技能的内部过程**也转发**（E1 扩展，2026-10-16）：它没有 `Agent` 卡，前端在保留的
            // `.subtask-panel` 行里可展开查看（复用与 `Agent` 框格同一套块渲染）。
            emit_subtask: FORK_SKILL_EMIT_SUBTASK,
            // fork 技能与 `Agent` 会合进同一个并发批 ⇒ 同样登记，否则会出现
            // 「Agent 看得见 fork 技能、fork 技能看不见 Agent」的不对称。
            peer: Some(skill.key.as_str()),
            // fork 技能跑在本次工具调用里，但同样是**前台**派活 ⇒ 回合级停止键要能收住它
            // （CMD-038，与 `Agent` 那条同源）。
            cancel: Some(turn_cancel_handle()),
            // fork 技能是「用户看得见的一次派活」⇒ 记子代理账，不记复盘账。
            usage: UsageKind::Subagent,
            // fork 技能不带专职字段：事件形状与改造前逐字节一致。
            event_meta: Value::Null,
        },
        skill_bridge.as_mut(),
        &format!("Execute this skill end to end, then report the result.\n\n{task}"),
        // fork 技能不是「同一角色的重复派发」⇒ 不接常驻会话，行为与改造前一致。
        &[],
    );
    emit(task_done_event(
        &task_id,
        &out,
        started.elapsed().as_millis() as u64,
        &Value::Null,
    ));
    let ms = started.elapsed().as_millis();
    match out {
        Ok(SubagentOutcome { text, .. }) => {
            log::info(format!(
                "fork 技能 {} 完成（{ms}ms，报告 {} 字）",
                skill.key,
                text.chars().count()
            ));
            let clipped = clip_report(&text, SUBAGENT_REPORT_CHARS);
            // 措辞要**与 inline 明确区分**：inline 回的是「照着做的指令」，
            // 这里回的是「已经做完了，这是结果」。含糊的话模型会把报告当指令再执行一遍。
            (
                format!(
                    "Skill \"{}\" ran in sub-agent [{task_id}] — the work is DONE; \
                     this is its report:\n\n{clipped}",
                    skill.key
                ),
                false,
            )
        }
        Err(e) => {
            log::warn(format!("fork 技能 {} 失败（{ms}ms）: {e}", skill.key));
            (
                format!("Skill \"{}\" failed in sub-agent [{task_id}]: {e}", skill.key),
                true,
            )
        }
    }
}

// ── 后台复盘 fork 的实现（A4）──────────────────────────────────────
//
// 装配在 main() 的提问循环里（触发判定 + spawn/join），判断与落盘在这里。

/// 当前时间（epoch 秒）。只用 std（本 crate 不引 chrono）。
pub(crate) fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 「上次复盘时间」的持久化落点：`<exe 根>\temp\review-last`（单行 epoch 秒）。
///
/// 选型理由（2026-10-11 方案 B）——「跨进程重启」这一条决定了必须落盘：
///   · **不写进 MEMORY.md**：那是给模型看的记忆正文（进固定前缀），塞时间戳既污染记忆、
///     又让每次变化都动摇上下文块的缓存前缀；
///   · **不新增宿主通道**：memory 桥只有 memory_read / memory_write 两个方法，为一条时间戳
///     加方法要同时动宿主与协议；让宿主 spawn 时注入「上次时间」则要求宿主知道复盘何时跑过
/// 读不出来 / 解析失败一律当作「从未复盘」—— 宁可多复盘一次，也不要因为读到脏数据而永不复盘。
///   · agent 本就往 `<exe 根>\temp\` 写自己的东西（images / logs 都从 log_dir 的父目录派生，
///     见 image_dir），这条沿用同一推导：零新增依赖、零宿主改动、不碰 ModuleData。
/// 读不出来 / 解析失败一律当作「从未复盘」—— 宁可多复盘一次，也不要因为读到脏数据而永不复盘。
pub(crate) fn review_state_path() -> PathBuf {
    if let Ok(root) = std::env::var("LUNAC_ROOT_DIR") {
        let root = root.trim();
        if !root.is_empty() {
            return PathBuf::from(root)
                .join("state")
                .join("apps")
                .join("ai")
                .join("review-last");
        }
    }
    crate::log::log_dir()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
        .join("review-last")
}

pub(crate) fn load_last_review_ts() -> Option<i64> {
    let text = std::fs::read_to_string(review_state_path()).ok()?;
    text.trim().parse::<i64>().ok()
}

pub(crate) fn save_last_review_ts(ts: i64) {
    let path = review_state_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, format!("{ts}\n")) {
        // 写不进去只是「下次可能重复复盘一次」，不该影响主流程（同记忆读取失败的纪律）。
        log::warn(format!("写复盘时间戳失败（下次可能重复复盘一次）: {e}"));
    }
}

/// 现在该不该复盘（纯函数，便于单测）：四个条件**全满足**才为真。
///
///   · `enabled` —— 写侧可用（没桥 / 记忆关 / Remember 被黑名单裁掉时为假：复盘写不进
///     任何东西，只会白烧一次 API）；
///   · `fired_per_scope` —— 「每会话 ≤ 1 次」的配额，**按作用域各一份**（数组下标见
///     `MemoryScope::index`）。本函数只看**本轮 `scope` 那一份**；
///   · `last_ts` —— 上次复盘时间（epoch 秒；None = 从未）。**两侧共享同一个值**（30 分钟
///     时间闸不按作用域拆）：任一作用域刚复盘过，另一侧 30 分钟内也不跑，防总成本翻倍；
///   · `now_ts` —— 当前时间（epoch 秒）。
///
/// 第 4 个条件（「本轮确实完成了一次用户提问」）由**调用点**保证 —— 本函数只在 user 分支、
/// run_query 返回之后被调用，不会在一次提问的工具轮中途触发。
/// 时钟回拨（now_ts < last_ts）用 saturating_sub 得到 0，恒 < 间隔 ⇒ 当作「还没到时间」，
/// 走安全侧（宁可少复盘，不要时钟一乱就狂调模型）。
pub(crate) fn should_review(
    enabled: bool,
    fired_per_scope: [bool; 2],
    last_ts: Option<i64>,
    now_ts: i64,
    scope: tools::MemoryScope,
) -> bool {
    enabled
        && !fired_per_scope[scope.index()]
        && last_ts.is_none_or(|t| now_ts.saturating_sub(t) >= REVIEW_MIN_GAP_SECS)
}

/// 把最近的对话压成给复盘看的快照：`角色: 文本` 若干行，**从最早处**丢到 `max_chars` 内。
///
/// 三条取舍：
///   · 工具调用只留一行摘要（名字 + 入参摘要），工具结果只留前 300 字 —— 复盘要判的是
///     「有没有值得长期留着的事实」，不是复核这一次干了什么；
///   · 从**最早**处丢：最近的几轮才是判据，开头那句「帮我改个 bug」对记忆没有价值；
///   · 只认 `text` / `tool_use` / `tool_result` 三类块，其余（thinking 等）不进去。
pub(crate) fn review_transcript(history: &[Value], max_chars: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for msg in history {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            match b.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if !t.is_empty() {
                        lines.push(format!("{role}: {t}"));
                    }
                }
                "tool_use" => {
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = b
                        .get("input")
                        .map(tools::summarize_args)
                        .unwrap_or_default();
                    lines.push(format!("{role} → {name}({args})"));
                }
                "tool_result" => {
                    let t = b.get("content").and_then(Value::as_str).unwrap_or("").trim();
                    if !t.is_empty() {
                        lines.push(format!(
                            "tool result: {}",
                            crate::log::truncate_chars(t, 300)
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    let mut keep: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in lines.iter().rev() {
        let n = line.chars().count() + 1;
        if used + n > max_chars {
            break;
        }
        used += n;
        keep.push(line);
    }
    keep.reverse();
    keep.join("\n")
}

/// 复盘的**用户消息**：当前记忆 + 对话快照 + 指令。
///
/// 「当前记忆」放进用户消息而不是系统提示词：系统提示词要**跨次复盘逐字节相同**
/// （同一种 fork 共享一段前缀，规则 18），而记忆每次都不同。
///
/// 2026-10-11（方案甲）：指令段升级为结构化抽取口径（分类写在这里、禁写清单在两个提示词
/// 里各写一份）；出口 NOTHING_TO_REMEMBER 与 REVIEW_MAX_ITEMS 两条上限语义不变。
pub(crate) fn review_prompt(transcript: &str, memory: &str) -> String {
    let memory = memory.trim();
    let memory = if memory.is_empty() {
        "(nothing yet)"
    } else {
        memory
    };
    format!(
        "The conversation below just finished. Extract what, if anything, is worth keeping in \
         long-term memory, then act.\n\n\
         ## Long-term memory right now\n{memory}\n\n\
         ## The conversation (oldest first; tool calls and results are trimmed)\n{transcript}\n\n\
         ## Your task\nSave at most {REVIEW_MAX_ITEMS} durable facts that match the categories in \
         your instructions, with the `Remember` tool, one per call.\n\
         Never write credentials (API keys, tokens, passwords, private keys, connection strings): \
         if the conversation contains any, leave them out entirely — not even partially.\n\
         If nothing qualifies, reply exactly `NOTHING_TO_REMEMBER` and call no tool — no \
         explanation, no step list, no summary of the conversation."
    )
}

/// 一次复盘的输入。**全部在主线程备齐**（快照、配置副本、工具集、桥的 spec），
/// 线程里不再碰主循环的任何状态 —— 这也是为什么 `Cfg` 要在外面 `detached()` 一份。
pub(crate) struct ReviewJob {
    /// 独立副本：线程不能借 `&Cfg`（它含 `Cell`，不是 `Sync`）
    cfg: Cfg,
    tctx: tools::Ctx,
    defs: Vec<Value>,
    skills: Vec<skills::Skill>,
    system: String,
    ask_permission: bool,
    /// 复盘**自己那条**桥的 spec（`--mcp-server` 的原样值）。`None` = 没有桥，
    /// 那 `Remember` 也不在 `defs` 里（启动时就没注册），复盘只剩「判断」这一半。
    bridge_spec: Option<String>,
    task_id: String,
    prompt: String,
}

/// 复盘线程体：连自己那条桥 → 跑 `run_subagent` 的骨架 → 返回它自己那行结论。
pub(crate) fn run_review_fork(job: ReviewJob) -> Result<String, String> {
    // **为什么复盘要自己连一条桥**：主循环那条 `&mut McpSet` 归主线程所有，跨线程借用
    // 做不到；而复盘要写的 `Remember` 走的是桥上的 `lunac/memory_write` —— 那是长期记忆
    // **唯一**的写入通道（不给 agent 侧另开一条私有文件通道，避免两套真相源）。
    // 代价：多起一个 `lunac.exe --mcp-server` 子进程（握完手就退出），只在每 N 轮一次。
    //
    // **只连 stdio 那条**（`&[]` 远端服务器）：复盘只用到 `lunac/memory_write`，
    // 为它去连一批远端服务器是纯浪费（而且那些服务器根本没有这个方法）。
    let mut bridge = match job.bridge_spec.as_deref() {
        Some(spec) => {
            let set = mcp::McpSet::connect(Some(spec), &[], &[], Vec::new(), None, sampling_handler_for);
            if set.has_lunac() {
                Some(set)
            } else {
                log::warn("复盘 fork 的 MCP 桥没连上（只剩判断，写不进记忆）");
                None
            }
        }
        None => None,
    };
    run_subagent(
        &job.cfg,
        &job.tctx,
        &ForkSpec {
            task_id: &job.task_id,
            system: &job.system,
            defs: &job.defs,
            skills: &job.skills,
            ask_permission: job.ask_permission,
            max_rounds: MAX_REVIEW_ROUNDS,
            // 复盘沿用旧行为：倒数第二轮收口（4 轮 ⇒ 第 3 轮）。
            soft_rounds: MAX_REVIEW_ROUNDS.saturating_sub(1),
            // 复盘不分角色，跟随父代理的思考档。
            thinking: None,
            budget_tokens: REVIEW_BUDGET_TOKENS,
            // 不回前端进度：复盘在提问之间跑，前端没有恢复状态栏的时机（见字段注释）
            emit_progress: false,
            // 静默不变量：复盘 fork 一个 `task_event` 都不发（无人值守的后台过程）
            emit_subtask: REVIEW_EMIT_SUBTASK,
            // 复盘不登记为 peer：它在提问之间单独跑、没有兄弟，也不该出现在别人的列表里
            peer: None,
            // 复盘在提问之间跑（主循环此时不在 `run_query` 里，`TURN_CANCEL` 已清），
            // 没有「用户终止」这回事（CMD-038 只覆盖前台）。
            cancel: None,
            // 后台复盘单独记一本账（§待办 3-16 P2-8）。
            usage: UsageKind::Review,
            // 复盘是静默 fork：不带任何专职字段。
            event_meta: Value::Null,
        },
        bridge.as_mut(),
        &job.prompt,
        // 后台复盘每次都从零跑（它自己就是「无条件重读一遍」的语义）。
        &[],
    )
    // 复盘只把最终文本交给调用方（`join_review` 只记日志）：`partial` 对复盘无消费者，
    // 撞墙的日志已在 `run_subagent` 内按 `review-*` 的 task_id 落过。
    .map(|o| o.text)
}

/// 复盘 fork 的**启动期常量部分**：工具集 / 技能 / 系统提示词 / 审批开关 / 桥的 spec /
/// 写侧可用性。每一样都在启动时算好后复用 —— 提问循环里只补「这一次的工作面」
/// 写侧可用性。每一样都在启动时算好后复用 —— 提问循环里只补「这一次的工作面」
pub(crate) struct ReviewSetup {
    pub(crate) defs: Vec<Value>,
    pub(crate) skills: Vec<skills::Skill>,
    pub(crate) system: String,
    pub(crate) ask_permission: bool,
    /// `--mcp-server` 的原样值：复盘用它连**自己那条**桥（见 `run_review_fork`）
    pub(crate) bridge_spec: Option<String>,
    /// 写侧是否可用（= remember_on）；假 ⇒ 不跑复盘（见装配处注释）
    pub(crate) enabled: bool,
}

impl ReviewSetup {
    /// 装配一次复盘并派到后台线程。`None` = 这次没派（配置副本建不出来）。
    ///
    /// `memory` 由调用方在主线程读好（`fetch_memory`）—— 线程不碰主循环那条桥。
    pub(crate) fn spawn(
        &self,
        cfg: &Cfg,
        tctx: &tools::Ctx,
        history: &[Value],
        memory: &str,
        seq: u64,
    ) -> Option<thread::JoinHandle<Result<String, String>>> {
        let cfg = match cfg.detached() {
            Ok(c) => c,
            Err(e) => {
                log::warn(format!("后台复盘跳过：{e}"));
                return None;
            }
        };
        let transcript = review_transcript(history, REVIEW_TRANSCRIPT_CHARS);
        if transcript.trim().is_empty() {
            log::info("后台复盘跳过：对话快照为空");
            return None;
        }
        let job = ReviewJob {
            cfg,
            tctx: tctx.clone(),
            defs: self.defs.clone(),
            skills: self.skills.clone(),
            system: self.system.clone(),
            ask_permission: self.ask_permission,
            bridge_spec: self.bridge_spec.clone(),
            task_id: format!("review-{seq}"),
            prompt: review_prompt(&transcript, memory),
        };
        log::info(format!("后台复盘 {} 启动（快照 {} 字）", job.task_id, transcript.chars().count()));
        Some(thread::spawn(move || run_review_fork(job)))
    }
}

/// 收一次后台复盘：结论只进日志 —— 它的**产物是记忆文件本身**，不往主对话里塞任何东西
/// （往主对话塞就等于「复盘改了用户看得见的上下文」，与「后台」这个前提冲突）。
pub(crate) fn join_review(handle: thread::JoinHandle<Result<String, String>>) {
    match handle.join() {
        Ok(Ok(text)) => {
            let trimmed = text.trim();
            // 空转（无新增。*只写一行计。*，不把模型那句正文转录进。—。复盘绝大多数
            // 轮次都是空转，日志里该一眼看出「这次没写记忆」（2026-10-27，§待办 3-16 P0-3）。
            if trimmed.contains("NOTHING_TO_REMEMBER") {
                log::info("后台复盘完成：无新增（计数行 · 未写记忆）");
            } else {
                let head = trimmed.lines().next().unwrap_or("").trim().to_string();
                log::info(format!(
                    "后台复盘完成：{}",
                    crate::log::truncate_chars(&head, 200)
                ));
            }
        }
        Ok(Err(e)) => log::warn(format!("后台复盘失败：{e}")),
        Err(_) => log::warn("后台复盘线程 panic（已忽略，不影响主对话）"),
    }
}

/// 该收就收：**跑完了**才 join，还在跑就原样交还。
///
/// 为什么不无条件 join：`REQUEST_TIMEOUT_SECS` 是 30 分钟，一次卡住的复盘会把用户的
/// **下一次提问**一起卡在 `join` 上。而复盘是后台事务，没道理让它决定前台时延 ——
/// 用户该问就问，复盘在背后写完自己结束（它的写盘与主对话没有共享状态：
/// `ReviewJob` 全是克隆出来的）。不 join 也不会有两条复盘并发：`pending` 非空就不再派。
pub(crate) fn collect_review(
    pending: &mut Option<thread::JoinHandle<Result<String, String>>>,
) -> bool {
    let Some(h) = pending.as_ref() else {
        return false;
    };
    if !h.is_finished() {
        return false;
    }
    let h = pending.take().expect("上面刚判过是 Some");
    join_review(h);
    true
}

// ── 摊销口径（CMD-085 保留）──────────────────────────────────────────
//
// 本地预筛 / 改写 / 安全预筛 / 能力路由 / 冷启动预热都已随各自的负收益模块删除；
// 只有**记忆候选抽取**仍复用这套摊销口径（每 K 轮 + 压缩事件），所以保留这个纯函数。

/// 是否本轮该做「每 K 轮」触发：**第 1 轮** + 之后每 K 轮一次。
///
/// 口径 `(turn - 1) % K == 0`（`turn` 从 1 起，即 `question_seq`）。K=1 ⇒ 退化为每轮；
/// K ≥ 轮数 ⇒ 只在首轮触发一次（第 2..K 轮的 `(turn-1) < K` 恒不整除）。
pub(crate) fn prescreen_due(turn: u64, k: u64) -> bool {
    k > 0 && turn >= 1 && (turn - 1).is_multiple_of(k)
}

// ── 记忆候选抽取的接线（S1 第二切片，2026-10-15）──────────────────────
//
// 语义见 `memory_candidates.rs` 头注释。三条铁律（与 S1 首切片同源）：
//   · **只落账本**：候选只写决策账本，**绝不**写 `MEMORY.md` / **绝不**改 history / `system` /
//     上下文块 / **不做任何注入** ⇒ **开关开与关，可见行为逐字节不变**（只有账本多一种 `kind`）；
//   · **默认关 / 未配端点 / 故障 ⇒ 与不接线逐字节一致**（fail-open 落在 `memory_candidates::extract`）；
//   · **摊销 = 每 K 轮 + 压缩事件**：复用 `decide::amortize_k()` / `prescreen_due` 与既有接线点，
//     **不新造计时器、不新开账本**（docs/forbidden.md §禁用 62）。

/// 喂给本地抽取的回合快照上限（字符）。**硬上限**：本地 4B 的 prefill / 上下文都吃紧，
/// 比复盘快照（`REVIEW_TRANSCRIPT_CHARS` = 6000）更短；history→文本复用 `review_transcript`
/// （**同一套机制**，不另写一份 history 序列化）。
pub(crate) const CANDIDATE_TRANSCRIPT_CHARS: usize = 4_000;

/// 记忆候选事件的纯构造函数（可单测，不碰 stdout）。
///
/// 只有**非空且通过凭据闸门**的事实才发事件；事件携带蒸馏后的短句原文（供慢循环
/// 巩固成提案），账本仍只落 hash + 长度。
pub(crate) fn memory_candidates_event(
    out: &memory_candidates::Extraction,
    scope: tools::MemoryScope,
    turn: u64,
) -> Option<Value> {
    if out.facts.is_empty() {
        return None;
    }
    let facts = memory_candidates::durable_facts_for_event(&out.facts);
    if facts.is_empty() {
        return None;
    }
    Some(json!({
        "type": "system",
        "subtype": "memory_candidates",
        "facts": facts,
        "count": facts.len(),
        "scope": scope.as_str(),
        "turn": turn,
    }))
}

/// 一次记忆候选抽取：跑抽取 + 记账，**永远返回结果**（可注入 extractor，便于单测）。
///
/// **账本只落引用、事件只落蒸馏事实**：每候选在账本里只换算成 `hash` + `len`
/// （见 `decisions::CandidateRef`）；输入只留 `hash`（`log::hash64`）。非空事实经
/// [`memory_candidates_event`] 走 `system/memory_candidates` 事件，凭据一律过滤。
pub(crate) fn run_memory_extraction(
    e: &dyn memory_candidates::Extractor,
    model: &str,
    input: &str,
    scope: tools::MemoryScope,
    turn: u64,
    dir: &Path,
) -> memory_candidates::Extraction {
    let t0 = Instant::now();
    let out = memory_candidates::extract(e, input);
    let latency_ms = t0.elapsed().as_millis() as u64;
    let verdict = if out.fallback {
        "fallback"
    } else if out.facts.is_empty() {
        "empty"
    } else {
        "ok"
    };
    let candidates: Vec<decisions::CandidateRef> = out
        .facts
        .iter()
        .map(|f| decisions::CandidateRef {
            hash: format!("{:016x}", log::hash64(f)),
            len: f.chars().count() as u32,
        })
        .collect();
    let rec = decisions::DecideRecord {
        ts: now_epoch_secs(),
        kind: "memory-candidates".to_string(),
        input_hash: format!("{:016x}", log::hash64(input)),
        verdict: verdict.to_string(),
        latency_ms,
        model: model.to_string(),
        reason: out.reason.to_string(),
        fallback: out.fallback,
        scope: scope.as_str().to_string(),
        turn,
        session_id: session_id().to_string(),
        candidate_count: Some(candidates.len() as u32),
        candidates: Some(candidates),
        tool: None,
    };
    decisions::append(dir, scope, &rec);
    if let Some(event) = memory_candidates_event(&out, scope, turn) {
        emit(event);
    }
    out
}

/// 生产入口：**开关关 / 未配端点 ⇒ 不做任何事**（零请求、零账本行）。
///
/// 单发（`--print`）不在调用点触发：进程马上退出、白等一次本地调用（同理见复盘）。
/// 本函数自身**同步**执行（与 S1 预筛同款）—— 单次消耗由 [`memory_candidates::LOCAL_EXTRACT_TIMEOUT`]
/// 兜底（抽取比判定慢一个量级，用的是**更宽但仍硬**的独立上限，理由见该常量）。
pub(crate) fn extract_candidates(history: &[Value], scope: tools::MemoryScope, turn: u64) {
    extract_candidates_into(&decisions::default_dir(), history, scope, turn);
}

/// [`extract_candidates`] 的可测内核（账本目录**显式传入**，便于单测断言「默认关 ⇒ 零账本行」）。
pub(crate) fn extract_candidates_into(dir: &Path, history: &[Value], scope: tools::MemoryScope, turn: u64) {
    if !decide::enabled() {
        return;
    }
    let Some(cfg) = decide::LocalHttpConfig::from_env() else {
        return;
    };
    let model = cfg.model.clone();
    let input = review_transcript(history, CANDIDATE_TRANSCRIPT_CHARS);
    // 经 `ChannelGated` 包一层：本地模型通道（判定 / 抽取 / 预热**共用**）忙时**立即 busy-skip**、
    // 绝不排队（抽取上限 5s 比判定 1.5s 宽，真排队时两条都等到超时 ⇒ 双双 fail-open）。
    let _ = run_memory_extraction(
        &memory_candidates::ChannelGated::new(memory_candidates::LocalExtract::new(cfg)),
        &model,
        &input,
        scope,
        turn,
        dir,
    );
}
