//! 审批登记表与 `can_use_tool` 往返（原 `lib.rs` 内联实现）。
//!
//! Plan A·P2（2026-12-13）：**纯机械搬运**，零逻辑改动。调用方一律经 `lib.rs` 的
//! `mod approval; use approval::*;` 解析，路径与签名与搬运前完全一致。

use crate::log;
use crate::{bash_safety, emit, turn_cancelled, APPROVAL_POLL_SLICE};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{mpsc, Mutex, OnceLock};

// ── 权限审批（P2：can_use_tool control 协议）──────────────────────
//
// 协议（前端 app/src/main.ts 与 vscode-extension/src/chatView.ts 都按这个形状解析）：
//   发出：{"type":"control_request","request_id":"…","request":{
//           "subtype":"can_use_tool","tool_name":"Cmd","input":{…},"tool_use_id":"…"}}
//   收回：{"type":"control_response","response":{"subtype":"success",
//           "request_id":"…","response":{"behavior":"allow","updatedInput":{…}}}}
//         behavior=deny 时另带 message / interrupt。
//
// stdin 读取线程负责分发（查询线程此时正阻塞等回包），所以用一个
// request_id → Sender 的登记表把两边接起来。

pub(crate) fn pending_approvals() -> &'static Mutex<HashMap<String, mpsc::Sender<Value>>> {
    static REG: OnceLock<Mutex<HashMap<String, mpsc::Sender<Value>>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// **暂停时正在等审批**。026-11-14）：stdin 线程收到 pause 时把它置位，让本。
/// `result.subtype` 。`paused` 而不。`success`（deny 本身只负责把阻塞解开）。
pub(crate) static PAUSED_AT_APPROVAL: AtomicBool = AtomicBool::new(false);

/// 把「暂停」送进正在等审批的工具调用：逐条。`deny + interrupt`，`await_approval`
/// 会立刻返。整批工具被拒、本轮在回灌结果后收口。
///
/// 返回 false = 当前没有待答审批（pause 照旧进主队列，由轮首 / 轮末安全点处理）。
/// 为什么必须逐条：agent 。*按序**逐个阻塞等回包的，漏一条整批都醒不过来。
pub(crate) fn deny_all_pending_approvals(reason: &str) -> bool {
    let senders: Vec<(String, mpsc::Sender<Value>)> = match pending_approvals().lock() {
        Ok(reg) => reg.iter().map(|(id, tx)| (id.clone(), tx.clone())).collect(),
        Err(_) => return false,
    };
    if senders.is_empty() {
        return false;
    }
    for (request_id, tx) in senders {
        let _ = tx.send(json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": {
                    "behavior": "deny",
                    "message": reason,
                    "interrupt": true,
                    "toolUseID": "",
                },
            },
        }));
    }
    true
}

pub(crate) fn next_request_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    format!("req_{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed))
}

/// 把一条 `control_response` 投递给正在等它的工具调用。
/// 返回 false 表示没有匹配的等待者（交给主循环按普通消息忽略）。
pub(crate) fn route_control_response(msg: &Value) -> bool {
    let Some(req_id) = msg
        .pointer("/response/request_id")
        .and_then(Value::as_str)
    else {
        return false;
    };
    let sender = pending_approvals()
        .lock()
        .ok()
        .and_then(|reg| reg.get(req_id).cloned());
    match sender {
        Some(tx) => {
            let _ = tx.send(msg.clone());
            true
        }
        None => {
            elog!("[agent] 收到无对应请求的 control_response（{req_id}），已忽略");
            false
        }
    }
}

pub(crate) enum Decision {
    /// allow；值为最终输入（前端回 `updatedInput: {}` 表示「用原参数」）
    Allow(Value),
    /// allow + 用户在界外审批卡片上点「本次会话允许该目录」
    AllowWithSessionGrant(Value),
    /// deny：拒绝原因 + 是否中断整轮
    Deny(String, bool),
}

/// 一个已发出、等待回包的审批请求
pub(crate) struct Pending {
    pub(crate) request_id: String,
    pub(crate) rx: mpsc::Receiver<Value>,
}

/// 只登记 + 发请求，不阻塞 —— 一批工具先全部发出，前端才能把连续
/// Cmd 合并成一行（`findLastCmdGroup`）再让用户一次性决定。
///
/// `task_id`（A14）：**来自子代理内部**的审批要标明归属（`task-1` / `skill-2` …），
/// 主循环自己发起的调用传 `None` —— 那时不写该键，前端按普通卡渲染。
/// 理由：A14 起一轮里可能有**多个子代理同时**在等审批，前端拿到一串卡片若不带归属，
/// 用户点「全部允许」就分不清自己放行了谁的命令；批量卡也才有按任务分行/分组的依据。
pub(crate) fn open_approval(
    tool_name: &str,
    tool_use_id: &str,
    input: &Value,
    task_id: Option<&str>,
    force_user_confirmation: bool,
    outside_workspace: bool,
) -> Pending {
    let request_id = next_request_id();
    let (tx, rx) = mpsc::channel::<Value>();
    if let Ok(mut reg) = pending_approvals().lock() {
        reg.insert(request_id.clone(), tx);
    }
    // 降级为 debug（2026-09-19 日志精简）：**每个需要审批的工具调用**都会走到这里，
    // 而它此前走 eprintln ⇒ 宿主 `commands.rs` 把 `[agent stderr]` 以 **warn** 级落盘，
    // 实测占 dev 日志行数的三分之一。审批是否发出在前端卡片上是可见的，
    // 这里只在排查「审批卡住」时才需要 —— 打开 `LUNAC_LOG_LEVEL=debug` 即可。
    // 审批的**结果**（超时 / 用户拒绝）仍是 warn 级，不受影响。
    log::debug(format!("等待审批 {tool_name}"));
    let mut request = json!({
        "subtype": "can_use_tool",
        "tool_name": tool_name,
        "input": input,
        "tool_use_id": tool_use_id,
    });
    // 子代理内部的审批：标明属于哪个子任务（主循环的调用没有这一项）
    if let Some(tid) = task_id {
        request["task_id"] = json!(tid);
    }
    // R4 的 Ask 不能被前端的「自动审批」吞掉；宿主必须为这张卡强制走人工确认。
    if force_user_confirmation {
        request["force_user_confirmation"] = json!(true);
    }
    // E8.5：工作区之外的常规读写走同一张卡，但明确标注「界外路径」——
    // 前端 ApprovalDock 据此显示提示；敏感硬红线不会走到这里（预检直接 Deny）。
    if outside_workspace {
        request["outside_workspace"] = json!(true);
    }
    // 命令类工具附上**执行侧**的静态安全分析（见 bash_safety.rs）：
    // 前端只拿到命令字符串，正则挡不住引号拼接 / 包装器 / 变量 / 串联的后半段。
    // 这里只**上报判定**、不代替前端决策 —— 前端仍是「自动放行 / 弹审批」的唯一决策点。
    if matches!(tool_name, "Cmd" | "PowerShell") {
        if let Some(cmd) = input.get("command").and_then(Value::as_str) {
            let report = bash_safety::analyze(cmd);
            if !report.is_clean() {
                log::warn(format!(
                    "静态安全分析 {tool_name}: dangerous=[{}] opaque=[{}]",
                    report.dangerous.join("、"),
                    report.opaque.join("、"),
                ));
            }
            request["analysis"] = json!({
                "dangerous": report.dangerous,
                "opaque": report.opaque,
                // A10：**可证只读**结论。前端的「白名单」档据此自动放行（取代原先那个
                // 看不见重定向/管道的前缀表）。false 只表示「不给自动放行」，仍然弹卡。
                "readonly": report.readonly,
            });
        }
    }
    // CMD-085：写入内容的本地凭据扫描（`content_safety`）与审批前本地安全预筛
    // （`risk_hint`）已整体删除。审批卡只保留 `bash_safety` 对命令的确定性分析；
    // 写入内容的凭据检查改由用户在前端自行审阅（不再额外发字段）。
    emit(json!({
        "type": "control_request",
        "request_id": request_id,
        "request": request,
    }));
    Pending { request_id, rx }
}

/// 阻塞等回包（**无上限等待**，只在用户按停止 / 通道断开时收手）
///
/// 循环每 [`APPROVAL_POLL_SLICE`] 醒一次：
///   · `Ok(msg)` ⇒ 正常解析 `allow` / `deny`；
///   · `Timeout`  ⇒ 只看 `turn_cancelled()`：用户按了停止 ⇒ 清理登记并返回
///     「用户已停止等待审批」；否则**继续等**（不发请求、0 token、卡片继续挂着）；
///   · `Disconnected` ⇒ 通道没了（宿主退出 / 前端通道被拆），清理并按拒绝收场。
pub(crate) fn await_approval(pending: Pending, original: &Value) -> Decision {
    let mut user_stopped = false;
    let reply = loop {
        // 进循环先看一次：本轮若已被要求停下，一上来就不该继续等。
        if turn_cancelled() {
            user_stopped = true;
            break None;
        }
        match pending.rx.recv_timeout(APPROVAL_POLL_SLICE) {
            Ok(msg) => break Some(msg),
            // 一个片长内没人回包 —— 这不是超时，只是继续等。
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break None,
        }
    };
    if let Ok(mut reg) = pending_approvals().lock() {
        reg.remove(&pending.request_id);
    }

    let Some(msg) = reply else {
        let reason = if user_stopped {
            "用户已停止等待审批"
        } else {
            "审批通道已断开（未收到前端回包）"
        };
        // warn 级落 agent 日志（原来是 eprintln ⇒ 宿主以 warn 级镜像一遍，两处重复）
        log::warn(format!("审批未获答复：{reason}"));
        return Decision::Deny(reason.to_string(), true);
    };

    let inner = &msg["response"]["response"];
    match inner.get("behavior").and_then(Value::as_str).unwrap_or("deny") {
        "allow" => {
            let (mut updated, grant_session) = match inner.get("updatedInput") {
                // 非空对象 = 用户/前端改过参数；空对象 = 按原参数执行
                Some(v)
                    if v.is_object()
                        && v.as_object().map(|o| !o.is_empty()).unwrap_or(false) =>
                {
                    let mut value = v.clone();
                    let grant = crate::tools::consume_session_outside_grant(&mut value);
                    (value, grant)
                }
                _ => (original.clone(), false),
            };
            // 回包只带控制标记时，实际执行仍用原参数。
            if updated
                .as_object()
                .map(|o| o.is_empty())
                .unwrap_or(false)
            {
                updated = original.clone();
            }
            if grant_session {
                Decision::AllowWithSessionGrant(updated)
            } else {
                Decision::Allow(updated)
            }
        }
        _ => {
            log::info("用户在审批卡上拒绝（结果会回灌给模型）");
            Decision::Deny(
                inner
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("User denied this operation")
                    .to_string(),
                inner.get("interrupt").and_then(Value::as_bool).unwrap_or(false),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::cancel_test_guard;
    use crate::{clear_turn_cancel, request_turn_cancel};
    use serde_json::json;
    use std::thread;
    use std::time::{Duration, Instant};

    // ── 审批等待：无上限 + 响应中断（去掉「审批超时（300 秒无响应）」）────────

    /// 造一个已登记的等待者：与 `open_approval` 同形，但不 emit `control_request`
    /// （只在登记表 + 通道上还原「已发出、等回包」那一刻的状态）。
    fn pending_approval_for_test() -> (Pending, mpsc::Sender<Value>) {
        let (tx, rx) = mpsc::channel::<Value>();
        let request_id = next_request_id();
        if let Ok(mut reg) = pending_approvals().lock() {
            reg.insert(request_id.clone(), tx.clone());
        }
        (Pending { request_id, rx }, tx)
    }

    /// 一条 `control_response`（与前端回包同形）。
    fn control_response(request_id: &str, behavior: &str) -> Value {
        json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": { "behavior": behavior, "message": "", "interrupt": false },
            },
        })
    }

    /// 等了**不止一个轮询片**（1.2s > 2 × 500ms）也没有任何超时取消：
    /// 收到 allow 回包后立刻返回 Allow 且用原参数。
    ///
    /// 钉住的就是那个 `Error: 审批超时（300 秒无响应）`：等待必须无上限。
    #[test]
    fn await_approval_waits_without_timeout_until_allow() {
        let _g = cancel_test_guard();
        clear_turn_cancel();
        let (pending, tx) = pending_approval_for_test();
        let request_id = pending.request_id.clone();
        let input = json!({ "command": "echo hi" });
        let req_for_thread = request_id.clone();
        let ticker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(1200));
            let _ = tx.send(control_response(&req_for_thread, "allow"));
        });
        let t0 = Instant::now();
        match await_approval(pending, &input) {
            Decision::Allow(v) => assert_eq!(v, input, "allow + 空 updatedInput ⇒ 按原参数执行"),
            Decision::AllowWithSessionGrant(_) => panic!("无 session grant 标记时不应产生会话授权"),
            Decision::Deny(msg, _) => panic!("必须一直等到 allow，不能超时/取消：{msg}"),
        }
        ticker.join().unwrap();
        assert!(
            t0.elapsed() >= Duration::from_millis(1200),
            "必须真的等到回包，实测 {:?}",
            t0.elapsed()
        );
        assert!(
            !pending_approvals()
                .lock()
                .unwrap()
                .contains_key(&request_id),
            "回包之后必须把登记表里那条清掉"
        );
    }

    /// 用户按停止（`TURN_CANCEL`）必须在一个轮询片内把等待解开，返回 deny + interrupt，
    /// 且登记表清干净，绝不留一张再也等不到回包的卡。
    #[test]
    fn await_approval_yields_to_turn_cancel() {
        let _g = cancel_test_guard();
        clear_turn_cancel();
        let (pending, _tx) = pending_approval_for_test();
        let request_id = pending.request_id.clone();
        let ticker = thread::spawn(|| {
            thread::sleep(Duration::from_millis(120));
            request_turn_cancel();
        });
        let t0 = Instant::now();
        match await_approval(pending, &json!({})) {
            Decision::Deny(msg, interrupt) => {
                assert!(interrupt, "停止等待审批必须连带中断本轮");
                assert!(msg.contains("用户已停止等待审批"), "原因不匹配：{msg}");
            }
            Decision::Allow(_) | Decision::AllowWithSessionGrant(_) => {
                panic!("用户按了停止就不许放行")
            }
        }
        ticker.join().unwrap();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "中断必须在一个轮询片内生效，实测 {:?}",
            t0.elapsed()
        );
        clear_turn_cancel();
        assert!(!pending_approvals()
            .lock()
            .unwrap()
            .contains_key(&request_id));
    }

    /// 回包通道断开（前端通道被拆 / 宿主退出）⇒ 立刻按拒绝收场，不许无限空转。
    #[test]
    fn await_approval_returns_deny_on_disconnect() {
        let _g = cancel_test_guard();
        clear_turn_cancel();
        let (pending, tx) = pending_approval_for_test();
        let request_id = pending.request_id.clone();
        // 登记表里那条也要拔掉：它握着 `tx` 的克隆，不拔通道就永远「活着」。
        if let Ok(mut reg) = pending_approvals().lock() {
            reg.remove(&request_id);
        }
        drop(tx);
        let t0 = Instant::now();
        match await_approval(pending, &json!({})) {
            Decision::Deny(msg, _) => assert!(msg.contains("审批通道已断开"), "{msg}"),
            Decision::Allow(_) | Decision::AllowWithSessionGrant(_) => {
                panic!("通道断开不许当放行")
            }
        }
        assert!(t0.elapsed() < Duration::from_secs(1), "断开必须立刻返回");
    }
}
