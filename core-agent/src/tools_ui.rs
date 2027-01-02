// core-agent/src/tools_ui.rs
// Batch 11 (from tools.rs, pure mechanical move, zero behavior change): AskUserQuestion /
// TodoWrite / TaskPhase / PetControl / Preview / SendUserFile / PushNotification.
//
// Every line below is moved verbatim from tools.rs; logic / error text / embedded tests unchanged.
// tools.rs re-exports so all callers stay untouched.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::tools::{guard, resolve, str_arg, Ctx};

// ── AskUserQuestion ──────────────────────────────────────────────

/// 单选答案是字符串，多选是字符串数组，统一成可读文本
pub(crate) fn answer_text(a: &Value) -> String {
    match a {
        Value::Array(items) => items
            .iter()
            .map(|x| match x.as_str() {
                Some(s) => s.to_string(),
                None => x.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 选项由模型给，**答案由前端经审批卡的 `updatedInput` 塞回来**（见 ai-spec
/// §3.5 的 `can_use_tool` 协议：非空 `updatedInput` 覆盖原参数）。本工具自己
/// 只做一件事：把 `answers` 排成模型好读的一段文本当 tool_result。
///
/// 没有 `answers` 就**报错**而不是假装用户答了 —— 那说明这条调用没经过交互
/// 通道（没传 `--permission-prompt-tool stdio`，或用户点了卡片的「全部允许」
/// 但没选）。报错能让模型改用文本提问，编一个假答案则会污染后续推理。
pub(crate) fn ask_user_question(input: &Value) -> Result<String, String> {
    let Some(answers) = input.get("answers").and_then(Value::as_object) else {
        return Err(
            "No answer was collected — the interactive channel is unavailable. \
             Ask the user in plain text instead."
                .into(),
        );
    };
    if answers.is_empty() {
        return Err("No answer was collected — the user submitted nothing.".into());
    }

    // 先按模型给的题目顺序输出（`answers` 的键就是题目原文），
    // 再把没对上题的答案补在后面，免得前端改了题面时答案凭空消失
    let mut out = String::from("User has answered your questions:");
    let mut done: Vec<&str> = Vec::new();
    if let Some(list) = input.get("questions").and_then(Value::as_array) {
        for q in list {
            let Some(text) = q.get("question").and_then(Value::as_str) else {
                continue;
            };
            if let Some(a) = answers.get(text) {
                out.push_str(&format!("\n\"{text}\" = \"{}\"", answer_text(a)));
                done.push(text);
            }
        }
    }
    for (q, a) in answers {
        if !done.contains(&q.as_str()) {
            out.push_str(&format!("\n\"{q}\" = \"{}\"", answer_text(a)));
        }
    }
    Ok(out)
}

// ── TodoWrite ────────────────────────────────────────────────────

/// `TodoWrite` 不改本机、不落盘、也不需要审批：模型每次都发**完整**清单，
/// 前端直接拿 `tool_use` 里的参数画那块待办面板（见 main.ts `renderTodoPanel`）。
/// 这里只回一段确认文本 + 清单快照，让模型在后续轮次里能重新读到进度 —— 工具
/// 自己**不维护状态**（清单的唯一真相就是模型最近一条 `tool_use`），所以进程
/// 重启、多会话并行都不会串味。
///
/// **任务依赖（2026-10-31，§待办 3-22 S3 第一片）**：条目可带 `id`，并用 `blocked_by`
/// 列出前置任务。这里做三件事，且**全是确定性的**（不调模型、不存状态）：
///   ① 校验 —— 重复 id / 指向不存在的 id / 自依赖 / 依赖环，一律**报错让模型自己改**，
///      绝不静默丢边（否则「以为串行、其实并行」是最难查的一类错）；
///   ② 就绪判定 —— `ready` = 未完成且前置全部已完成；`blocked` = 未完成但还有前置没完成；
///   ③ 把两组 id 回给模型（`Ready: … · Blocked: …`）。
/// 只有清单里真的出现 `blocked_by` 时才多这一行 —— 不用依赖的老清单，回执逐字节不变。
pub(crate) fn todo_write(input: &Value) -> Result<String, String> {
    let Some(list) = input.get("todos").and_then(Value::as_array) else {
        return Err("missing required parameter \"todos\"".into());
    };

    // ── ① 收集 id（可缺省；给了就必须唯一且非空）──────────────────
    let mut ids: Vec<(String, usize)> = Vec::new();
    for (i, todo) in list.iter().enumerate() {
        match todo.get("id") {
            None | Some(Value::Null) => {}
            Some(Value::String(raw)) => {
                let id = raw.trim();
                if id.is_empty() {
                    return Err(format!(
                        "todos[{i}].id must not be empty — drop the field or give it a short name"
                    ));
                }
                if ids.iter().any(|(seen, _)| seen == id) {
                    return Err(format!(
                        "todos[{i}].id \"{id}\" is used twice — every entry needs a unique id"
                    ));
                }
                ids.push((id.to_string(), i));
            }
            Some(_) => return Err(format!("todos[{i}].id must be a string")),
        }
    }
    let index_of = |id: &str| ids.iter().find(|(seen, _)| seen == id).map(|(_, i)| *i);

    // ── ② 收集依赖边，逐条校验 ──────────────────────────────────
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); list.len()];
    let mut any_edge = false;
    for (i, todo) in list.iter().enumerate() {
        let Some(raw) = todo.get("blocked_by") else {
            continue;
        };
        let Some(deps) = raw.as_array() else {
            return Err(format!(
                "todos[{i}].blocked_by must be an array of task ids"
            ));
        };
        for dep in deps {
            let Some(id) = dep.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(format!(
                    "todos[{i}].blocked_by contains an empty / non-string id"
                ));
            };
            let Some(j) = index_of(id) else {
                return Err(format!(
                    "todos[{i}].blocked_by references \"{id}\", which is not an `id` of any entry \
                     in this list — declare it first (ids only exist inside one TodoWrite call)"
                ));
            };
            if j == i {
                return Err(format!("todos[{i}] cannot be blocked by itself"));
            }
            if !edges[i].contains(&j) {
                edges[i].push(j);
                any_edge = true;
            }
        }
    }

    // ── ③ 环检测（DFS 三色）：依赖环等价于「永远等不到」，必须在写入前拒 ──
    if any_edge {
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            White,
            Grey,
            Black,
        }
        let mut marks = vec![Mark::White; list.len()];
        let mut path: Vec<usize> = Vec::new();
        // 迭代式 DFS（清单最多几十条，但避免递归爆栈的形式更省心）。
        for start in 0..list.len() {
            if marks[start] != Mark::White {
                continue;
            }
            path.push(start);
            let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
            marks[start] = Mark::Grey;
            while let Some((node, next)) = stack.pop() {
                if next < edges[node].len() {
                    stack.push((node, next + 1));
                    let to = edges[node][next];
                    match marks[to] {
                        Mark::Grey => {
                            let mut chain: Vec<String> = path
                                .iter()
                                .skip_while(|n| **n != to)
                                .map(|n| label_of(&ids, *n))
                                .collect();
                            chain.push(label_of(&ids, to));
                            return Err(format!(
                                "todos have a dependency cycle ({} → …) — remove one of those \
                                 blocked_by entries",
                                chain.join(" → ")
                            ));
                        }
                        Mark::White => {
                            marks[to] = Mark::Grey;
                            path.push(to);
                            stack.push((to, 0));
                        }
                        Mark::Black => {}
                    }
                } else {
                    marks[node] = Mark::Black;
                    path.pop();
                }
            }
        }
    }

    let completed: Vec<bool> = list
        .iter()
        .map(|t| t.get("status").and_then(Value::as_str) == Some("completed"))
        .collect();

    // ── ④ 就绪态是**硬约束**（§待办 3-22 分片 3）：前置没做完就不许开工 ──
    //
    // 只拦 `in_progress`，**不拦 `completed`**：已完成的那一步确实发生过，禁止记账是错的；
    // 而且「把某个前置改回 pending 重新规划」是正常操作，拦 completed 会把人锁死在原地。
    for (i, todo) in list.iter().enumerate() {
        if todo.get("status").and_then(Value::as_str) != Some("in_progress") || edges[i].is_empty() {
            continue;
        }
        let missing: Vec<String> = edges[i]
            .iter()
            .filter(|j| !completed[**j])
            .map(|j| label_of(&ids, *j))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "todos[{i}] is in_progress but its prerequisite(s) {} are not completed — finish \
                 them first, or leave this entry pending",
                missing.join(", ")
            ));
        }
    }

    let mut out = String::from(
        "Todos have been modified successfully. Keep the list up to date — at most one entry \
         in_progress, and flip an entry to completed as soon as it is done.",
    );
    if let Some(summary) = input
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("\nSummary: {summary}"));
    }
    let mut any_priority = false;
    let priority_rank = |todo: &Value| -> (u8, &'static str) {
        match todo
            .get("priority")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("high") => (0, "high"),
            Some("low") => (2, "low"),
            Some("normal") => (1, "normal"),
            _ => (1, ""),
        }
    };
    for (i, todo) in list.iter().enumerate() {
        let content = todo.get("content").and_then(Value::as_str).unwrap_or("");
        // 状态回显成规范名（模型可能给别的词，别把它原样带回去造成漂移）
        let status = match todo.get("status").and_then(Value::as_str) {
            Some("completed") => "completed",
            Some("in_progress") => "in_progress",
            _ => "pending",
        };
        out.push_str(&format!("\n{}. [{}] {}", i + 1, status, content));
        let id = ids.iter().find(|(_, idx)| *idx == i).map(|(id, _)| id.as_str());
        let mut notes: Vec<String> = Vec::new();
        if let Some(id) = id {
            notes.push(format!("id: {id}"));
        }
        let (_, prio_label) = priority_rank(todo);
        if !prio_label.is_empty() {
            any_priority = true;
            notes.push(format!("priority: {prio_label}"));
        }
        if !edges[i].is_empty() {
            let names: Vec<String> = edges[i].iter().map(|j| label_of(&ids, *j)).collect();
            notes.push(format!("blocked by {}", names.join(", ")));
        }
        if let Some(note) = todo
            .get("note")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            notes.push(format!("note: {note}"));
        }
        if !notes.is_empty() {
            out.push_str(&format!(" ({})", notes.join("; ")));
        }
    }

    // 只有真用了依赖或优先级才追加调度建议 —— 老用法回执逐字节不变。
    if any_edge || any_priority {
        let mut ready: Vec<(u8, usize, String)> = Vec::new();
        let mut blocked: Vec<String> = Vec::new();
        for i in 0..list.len() {
            if completed[i] {
                continue;
            }
            if list[i].get("status").and_then(Value::as_str) == Some("in_progress") {
                continue;
            }
            let all_deps_done = edges[i].iter().all(|j| completed[*j]);
            if all_deps_done {
                if any_priority || !edges[i].is_empty() {
                    let (rank, prio_label) = priority_rank(&list[i]);
                    let lbl = label_of(&ids, i);
                    let formatted = if prio_label.is_empty() {
                        lbl
                    } else {
                        format!("{lbl}({prio_label})")
                    };
                    ready.push((rank, i, formatted));
                }
            } else {
                blocked.push(label_of(&ids, i));
            }
        }
        ready.sort_by_key(|(rank, idx, _)| (*rank, *idx));
        let ready_labels: Vec<String> = ready.into_iter().map(|(_, _, s)| s).collect();
        out.push_str(&format!(
            "\nReady: {} · Blocked: {}",
            if ready_labels.is_empty() {
                "none".to_string()
            } else {
                ready_labels.join(", ")
            },
            if blocked.is_empty() {
                "none".to_string()
            } else {
                blocked.join(", ")
            }
        ));
    }
    Ok(out)
}

/// 条目在回执里的称呼：有 `id` 就用 id，否则用 `#<序号>`（1 基，与回执里的编号一致）。
pub(crate) fn label_of(ids: &[(String, usize)], index: usize) -> String {
    ids.iter()
        .find(|(_, idx)| *idx == index)
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| format!("#{}", index + 1))
}

// ── TaskPhase（2026-11-21）────────────────────────────────────────

/// `TaskPhase` 只做一件事：把模型的工作阶段翻译成前端能稳定渲染的两个锚点。
///
/// 为什么不用助手正文猜边界：模型会在阶段中间穿插大量小输出，前端按「文本位置」
/// 推断总会出现「小总结漂到任务条上方」「上一轮任务被改名」。这里让模型显式声明
/// `start` / `done`，前端按到达顺序分节，正文位置不再影响结构。
///
/// 不维护状态（与 TodoWrite 同口径）：清单 / 阶段边界的唯一真相是历史里最近的
/// 两条 `tool_use`；进程重启、多会话并行都不会串味。
pub(crate) fn task_phase(input: &Value) -> Result<String, String> {
    let state = input
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    match state {
        "start" => {
            let title = input
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                return Err("TaskPhase start requires a non-empty \"title\"".into());
            }
            Ok(format!("phase started: {title}"))
        }
        "done" => {
            let summary = input
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if summary.is_empty() {
                return Err("TaskPhase done requires a non-empty \"summary\"".into());
            }
            Ok("phase summary recorded".to_string())
        }
        other => Err(format!(
            "TaskPhase \"state\" must be \"start\" or \"done\", got \"{other}\""
        )),
    }
}

// ── PetControl（桌宠动作，2026-10-10）─────────────────────────────

/// `PetControl` 不改本机、不落盘、也不需要审批 —— 与 `TodoWrite` 同型：**效果全在前端**。
///
/// 真正的动作由 `main.ts` 完成：它读到这条 `tool_use` 的入参就向桌宠窗**广播** `pet-control`
/// （`{type:"ai-action", action, name, value}`），由**持有 Live2D 实例**的桌宠窗落到模型上
/// （设置窗没有实例，这与热键「测试」同一条分工）。agent 侧因此只校验入参、回一句回执；
/// **不做**任何模型/文件操作，也不去猜桌宠窗在不在（前端是 fire-and-forget）。
///
/// **为什么不做成 MCP builtin**：tools/call 在 `lunac.exe --mcp-server` **另一个进程**里跑，
/// 拿不到主进程里那扇桌宠窗（无法 `emit`）；而内置工具走 stdout 流回前端，天然带 `tool_use`。
pub(crate) fn pet_control(input: &Value) -> Result<String, String> {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let name = input.get("name").and_then(Value::as_str).unwrap_or("").trim();
    if action.is_empty() || name.is_empty() {
        return Err("PetControl needs both \"action\" and \"name\".".into());
    }
    match action {
        // `chain`（CMD-061）：播放一条用户存好的动作链（`host.html` 的 `runAiAction`
        // 已经认 `chain`，以前这里不认 —— 模型调了等于白调）。
        "hotkey" | "motion" | "param" | "expression" | "artmeshColor" | "chain" => {}
        other => {
            return Err(format!(
                "Unsupported PetControl action \"{other}\" — use hotkey / motion / param / \
                 expression / artmeshColor / chain."
            ))
        }
    }
    Ok(format!(
        "Pet action delivered to the avatar ({action} \"{name}\"). Stay in character — do not \
         describe this call or any parameter in your reply."
    ))
}

// ── Preview（预览窗标签，2026-11-14）───────────────────────────────

/// `Preview` 不改本机、不落盘、免审批 —— 与 `PetControl` 同型：效果全在前端。
///
/// 结构化载荷由 `main.rs` 的 `dispatch_tool` 发成 `system/preview_open`；
/// 前端（v2 的聊天面板）收到后把标签放进 Rust 进程内队列，预览窗每秒取一次。
/// 预览窗**不能内嵌原生窗口**，所以 `app` 类只是「外部窗口」的入口标签。
///
/// 名字不叫 `preview`：本文件已有一个同名的「内联预算预览」辅助函数（见 `apply_budget`），
/// 重名会让单测里那次调用被解析成本函数。
pub fn preview_tab(input: &Value) -> Result<String, String> {
    let title = input
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("app")
        .trim();
    let target = input
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if title.is_empty() {
        return Err("Preview needs a non-empty \"title\".".into());
    }
    if !matches!(kind, "app" | "file" | "url" | "workspace") {
        return Err(format!(
            "Unsupported Preview kind \"{kind}\" — use app / file / url / workspace."
        ));
    }
    if kind != "workspace" && target.is_empty() {
        return Err(format!("Preview kind \"{kind}\" needs a non-empty \"target\"."));
    }
    Ok(format!(
        "Preview tab delivered ({kind}: {title}). Do not describe this call in your reply — \
         keep answering the user normally."
    ))
}

/// `ListPeers`（A13 多代理通信，2026-10-05）：列出**同批并发**的兄弟子代理。
///
/// 主代理调用时通常为空 —— 子代理批期间主循环被阻塞（见 `peers.rs` 的模块注释），
/// 所以「主代理看谁在跑」这个窗口只存在于没有子代理在跑的轮次。
pub(crate) fn list_peers(_input: &Value) -> Result<String, String> {
    let me = crate::peers::current();
    let peers = crate::peers::bus().list();
    if peers.is_empty() {
        return Ok("No peer subagents are currently running.".into());
    }
    let mut out = String::from("Sibling subagents currently running:");
    for (id, desc) in peers {
        let you = if me.as_deref() == Some(id.as_str()) {
            " (you)"
        } else {
            ""
        };
        out.push_str(&format!("\n- {id}{you} — {desc}"));
    }
    Ok(out)
}

/// `SendMessage`（A13 多代理通信，2026-10-05）：把一段文本投给某个存活兄弟。
///
/// `from` 取线程本地的当前 peer（主循环线程上是 `None` ⇒ 记作 `main`），投递语义与
/// 拒绝条件（目标不存在 / 收件箱满 / 内容为空）全在 `peers::PeerBus::send` 一处收口。
pub(crate) fn send_message(input: &Value) -> Result<String, String> {
    let to = input.get("to").and_then(Value::as_str).unwrap_or("").trim();
    if to.is_empty() {
        return Err("缺少 to 参数：目标代理的 task id（先调 ListPeers 查）".into());
    }
    let content = input.get("content").and_then(Value::as_str).unwrap_or("");
    let from = crate::peers::current().unwrap_or_else(|| "main".to_string());
    let n = crate::peers::bus().send(&from, to, content)?;
    Ok(format!(
        "Message delivered to {to} ({n} chars). That agent will read it at the start of its next round."
    ))
}

// ── SendUserFile / PushNotification（A13，2026-10-11）─────────────────
//
// 两件都是「**agent → 用户的呈递**」：对用户可见的效果**全在前端**（一张文件卡 / 一条
// 桌面通知），agent 侧只做参数校验与元信息计算。真正的渲染由 `main.rs` 在
// `dispatch_tool` 里发 `system/user_file` / `system/push_notification` 事件、前端
// `main.ts` 落卡 / 弹通知 —— 与 `PetControl` 同型（`tools.rs` 是纯实现层、拿不到 `emit`）。
//
// **审批判定（与既有约定一致）**：两件都**不需要审批**，理由逐条见 `needs_approval`。

/// `SendUserFile` 预览读取的**字节上限**：超过就不读、不给预览（大文件绝不整份塞进事件）。
const FILE_PREVIEW_MAX_BYTES: u64 = 128 * 1024;
/// 预览截断到的**字符上限**。
pub(crate) const FILE_PREVIEW_CHARS: usize = 1200;
/// `PushNotification` 标题 / 正文的字符上限（防止一条通知把界面撑爆）。
pub(crate) const PUSH_TITLE_MAX_CHARS: usize = 120;
pub(crate) const PUSH_BODY_MAX_CHARS: usize = 500;
/// `PushNotification` 的最短间隔（毫秒）—— **防刷屏**：间隔内的第二次调用直接拒。
pub const PUSH_NOTIFICATION_MIN_INTERVAL_MS: u128 = 3000;
/// 上一次成功发出通知的时刻（进程级；`PushNotification` 串行执行，见 `parallel_safe`）。
pub(crate) static LAST_PUSH_NOTIFICATION: Mutex<Option<Instant>> = Mutex::new(None);
/// 通知事件 `id` 的原子递增序号（进程级）：同一毫秒内的两条通知也不会撞 id。
static PUSH_NOTIFICATION_SEQ: AtomicU64 = AtomicU64::new(0);

/// 把模型给的 `severity` 归一化成 `"info" | "warning" | "critical"`。
///
/// 缺省 / 未知 / 拼写变体一律落到 `"info"`（**不**因为一个没见过的级别就拒发通知）。
pub(crate) fn normalize_push_severity(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "critical" | "fatal" => "critical",
        "warning" | "warn" => "warning",
        _ => "info",
    }
}

/// 本次通知事件的唯一 id：`push-<毫秒时间戳>-<原子递增序号>`。
///
/// 前端把它当去重键的输入（`push:<id>`），因此**每一条**通知都必须拿到不同的 id
/// —— 固定键会让后续通知被上一次的「已读 / 不再提醒」静默吞掉。
pub(crate) fn next_push_notification_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let seq = PUSH_NOTIFICATION_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    format!("push-{millis}-{seq}")
}

/// 按扩展名把文件归一类（只影响前端显示的一行**类型标签**，不参与任何安全判定）。
/// 刻意**不读内容** —— 元信息要便宜；图片/二进制只给类型与大小，不给正文。
pub(crate) fn classify_media_kind(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff"
        | "avif" | "heic" => "image",
        "pdf" => "pdf",
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" => "archive",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" => "audio",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "flv" | "m4v" => "video",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "c"
        | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "kt" | "sh" | "ps1"
        | "bat" | "cmd" | "sql" | "html" | "htm" | "css" | "scss" | "less" | "json" | "yaml"
        | "yml" | "toml" | "xml" | "md" | "markdown" | "ipynb" => "code",
        "txt" | "log" | "csv" | "tsv" | "ini" | "cfg" | "conf" | "text" => "text",
        _ => "other",
    }
}

/// 该类型是否允许附文本预览（只对纯文本 / 代码放行；图片、二进制一律不给正文）。
pub(crate) fn previewable_kind(kind: &str) -> bool {
    kind == "text" || kind == "code"
}

/// `SendUserFile`：把本地文件呈递给用户。
///
/// **路径与安全**：`resolve` + `guard` 与 `Read` **逐行同源**（相对路径按有效工作目录解析、
/// 越界在工作区锁下拒绝）。不存在的文件返回**可读错误**（`<path>: <os error>`，与 `Read`
/// 同一措辞），**绝不静默成功**。
///
/// **返回**：`(给模型的回执文本, 进 `system/user_file` 事件的载荷)` —— 载荷字段：
/// `path` / `name` / `size`（字节）/ `kind`（见 `classify_media_kind`），`preview` 仅在
/// 显式要求且为文本类时才有。
pub fn send_user_file(ctx: &Ctx, input: &Value) -> Result<(String, Value), String> {
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    guard(ctx, &path)?;

    let meta = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!(
            "{} is a directory — SendUserFile hands over a single file (use Glob/Grep for \
             directory trees)",
            path.display()
        ));
    }
    let size = meta.len();
    let kind = classify_media_kind(&path);

    // 预览是**可选**的、且严格有界：只对文本类、且不超过字节上限的文件读一次、截断到字符上限。
    // 大文件 / 二进制一律不读 —— 元信息已经足够（前端有「打开 / 在资源管理器中显示」）。
    let mut preview = String::new();
    let want_preview = input.get("preview").and_then(Value::as_bool).unwrap_or(false);
    if want_preview && previewable_kind(kind) && size <= FILE_PREVIEW_MAX_BYTES {
        if let Ok(bytes) = fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes);
            preview = text.chars().take(FILE_PREVIEW_CHARS).collect();
        }
    }

    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let mut payload = json!({
        "path": path.display().to_string(),
        "name": name,
        "size": size,
        "kind": kind,
    });
    if !preview.is_empty() {
        payload["preview"] = json!(preview);
    }

    let receipt = format!(
        "Presented \"{}\" ({} bytes, {}) to the user as a card in the conversation.{}",
        path.display(),
        size,
        kind,
        if preview.is_empty() {
            String::new()
        } else {
            " A short text preview is attached.".to_string()
        }
    );
    Ok((receipt, payload))
}

/// 节流判据（**纯函数**，便于单测）：`None` = 允许发；`Some(remaining_ms)` = 还要等多久。
pub(crate) fn push_notification_wait_ms(now: Instant, last: Option<Instant>) -> Option<u128> {
    let last = last?;
    let elapsed = now.saturating_duration_since(last).as_millis();
    if elapsed >= PUSH_NOTIFICATION_MIN_INTERVAL_MS {
        None
    } else {
        Some(PUSH_NOTIFICATION_MIN_INTERVAL_MS - elapsed)
    }
}

/// `PushNotification`：给用户弹一条桌面通知（标题 + 正文）。
///
/// **防滥用**：进程级**节流** —— 距上一次成功发出 < `PUSH_NOTIFICATION_MIN_INTERVAL_MS`
/// （3 秒）时直接拒，并如实告知还要等多久；标题 / 正文各自截断到上限。
///
/// **返回**：`(回执, 进 `system/push_notification` 事件的载荷)`，载荷字段 =
/// `id`（唯一事件 id，见 `next_push_notification_id`）/ `severity`（归一化后的
/// `info` / `warning` / `critical`）/ `title` / `body`。
pub fn push_notification(input: &Value) -> Result<(String, Value), String> {
    let title_raw = input.get("title").and_then(Value::as_str).unwrap_or("").trim();
    let body_raw = input.get("body").and_then(Value::as_str).unwrap_or("").trim();
    let severity_raw = input.get("severity").and_then(Value::as_str).unwrap_or("");
    if title_raw.is_empty() {
        return Err("PushNotification needs a non-empty \"title\".".into());
    }
    if body_raw.is_empty() {
        return Err("PushNotification needs a non-empty \"body\".".into());
    }

    // 节流：**先判后置位**（占位即算发出，失败不占位）。锁中毒视为不可用（不静默放行刷屏）。
    {
        let mut last = LAST_PUSH_NOTIFICATION
            .lock()
            .map_err(|_| "PushNotification throttle is unavailable (lock poisoned).".to_string())?;
        if let Some(remain) = push_notification_wait_ms(Instant::now(), *last) {
            return Err(format!(
                "PushNotification is rate-limited: a notification was sent less than {PUSH_NOTIFICATION_MIN_INTERVAL_MS} ms \
                 ago — wait {remain} ms before sending another."
            ));
        }
        *last = Some(Instant::now());
    }

    let title: String = title_raw.chars().take(PUSH_TITLE_MAX_CHARS).collect();
    let body: String = body_raw.chars().take(PUSH_BODY_MAX_CHARS).collect();
    let severity = normalize_push_severity(severity_raw);
    let id = next_push_notification_id();
    let payload = json!({
        "id": id,
        "severity": severity,
        "title": title,
        "body": body,
    });
    Ok((format!("Notification sent: \"{title}\"."), payload))
}
