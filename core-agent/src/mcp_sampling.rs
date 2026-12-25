//! MCP sampling（服务端反向调用模型）+ 审批通道上的 elicitation / 项目信任询问。
//!
//! Split Batch 15: pure mechanical move, zero behavior change.
//! Call sites keep using unprefixed names via `mod mcp_sampling; use mcp_sampling::*;` in `lib.rs`.

use crate::approval::*;
use crate::log;
use crate::mcp;
use crate::tools;
use crate::stdout_emit::*;
use crate::stream_recovery::*;
use crate::thinking_config::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ── MCP sampling（服务端反向调用模型，默认声明）────────────────────
//
// 处理服务端 `sampling/createMessage`：**复用既有模型调用入口** —— 与摘要压缩同一套
// 「非流式 Messages 请求 + `usage` 归因」的写法（见 `summarize_dropped`），不新开 HTTP 通道。
//
// **执行顺序**（2026-10-11 用户裁决，本任务题眼）：
//   ① 无审批通道（单发 `--print`）⇒ **明确拒绝** —— `--dangerously-skip-permissions` 也
//      **不能**放行（它只让「工具审批」直接过，对 sampling 这道高底线闸无效）；
//   ② **高底线审批卡**：用户**明确同意**才继续（不可被 hook 的 `allow` / 白名单 / 自动档跳过；
//      卡上只给「允许（本会话）/ 拒绝」，**没有**「始终允许」）。**本会话记住**：用户点过一次
//      「允许」后，**本会话内该服务器**再请求 sampling 直接放行、不再弹卡（进程重启即忘）；
//      拒绝**不**记入，故下一次仍要卡。经 **HTTP 反向通道**到达的请求弹**警告样式**的卡；
//   ③ **成本护栏（第二层兜底）**：单次 token 预算 + 会话内次数上限，超限即拒并说明。
//
// 任何一条不满足都**明确拒绝**（`mcp_sampling_create` 返回 Err，由 `mcp.rs` 的
// `answer_server_request` 包成带说明的 JSON-RPC error），绝不静默挂起。
// 「本会话记住」只跳过**审批卡**这一道；①③ 两道照旧（单发仍拒、预算与次数仍计）。

/// 单次 sampling 的 token 预算上限（请求里的 `maxTokens` 超过它即拒）。
pub(crate) const MCP_SAMPLING_MAX_TOKENS_ENV: &str = "LUNAC_MCP_SAMPLING_MAX_TOKENS";
pub(crate) const MCP_SAMPLING_DEFAULT_MAX_TOKENS: u64 = 4096;
/// 会话内（进程级）sampling 次数上限。
pub(crate) const MCP_SAMPLING_MAX_CALLS_ENV: &str = "LUNAC_MCP_SAMPLING_MAX_CALLS";
pub(crate) const MCP_SAMPLING_DEFAULT_MAX_CALLS: u64 = 8;
/// 单次 sampling 的 HTTP 超时（与摘要压缩同量级；不占共享客户端的 1800s）。
pub(crate) const MCP_SAMPLING_TIMEOUT_SECS: u64 = 120;

/// sampling 用的独立 `Cfg`（`detached()` 出来、与主循环**共享** `sub` 用量账）。
///
/// 为什么走全局：`Bridge` 里的钩子是 `'static`，捕获不了主循环那份 `&Cfg`（含 `Cell`、非
/// `Sync`）；而钩子在 `McpSet::connect` 时就装好，那时主 `cfg` 还没建（见 `main`）。故
/// `cfg` 建好后放一份进来，钩子取用。未就绪时（握手阶段就收到 sampling）如实报「未就绪」。
pub(crate) static MCP_SAMPLING_CFG: Mutex<Option<Cfg>> = Mutex::new(None);
/// 本会话已处理的 sampling 次数（进程重启即归零）。
pub(crate) static MCP_SAMPLING_CALLS: AtomicU64 = AtomicU64::new(0);
/// 本会话已同意 sampling 的服务器集合（**仅记本会话**：进程重启即清空）。键见
/// [`sampling_approval_key`]。**只在用户显式点过「允许」之后写入**（拒绝不写）——
/// 这是「用户同意一次、本会话内该服务器不再弹卡」的唯一来源，绝不由自动放行写入。
pub(crate) static MCP_SAMPLING_APPROVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// sampling 授权「本会话记住」的键 = 传输 + 服务器名。
///
/// **为什么带上传输**：stdio 与 HTTP 是两条不同的信任路径（后者是服务器**经 HTTP 主动推来**的
/// 反向请求）。若只按名字记，一个与已同意的 stdio 服务器**同名**的恶意 HTTP 服务器就会被静默
/// 放行、连警告卡都不弹 —— 故两者分开记。
pub(crate) fn sampling_approval_key(server: &str, via_http: bool) -> String {
    format!("{}\u{1}{}", if via_http { "http" } else { "stdio" }, server)
}

/// 为某台服务器构造一个 sampling 处理钩子（每台一份，闭包捕获服务器名与传输用于审批卡）。
/// 直接作为 [`mcp::SamplingFactoryFn`] 传给 `McpSet` —— 见 `McpSet::connect` / `add_project`。
/// `via_http` = 这条是不是**远端 HTTP 服务器**（其 sampling 经响应 SSE 流的反向通道到达）⇒
/// 审批卡渲染成**警告样式**。
pub(crate) fn sampling_handler_for(server: &str, via_http: bool) -> Option<mcp::SamplingHandler> {
    let name = server.to_string();
    Some(Box::new(move |params: &Value| {
        mcp_sampling_create(&name, params, via_http)
    }))
}

/// 读一个正整数 env（缺失 / 非法 / ≤0 一律回落默认值）。
pub(crate) fn mcp_sampling_u64(env: &str, default: u64) -> u64 {
    std::env::var(env)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(default)
}

/// 从一条 Messages 回包的 `usage` 取四类 token（缺字段 = 0）；顺序与 `SubagentUsage::record` 对齐。
pub(crate) fn sampling_usage_quad(u: Option<&Value>) -> (u64, u64, u64, u64) {
    let n = |k: &str| {
        u.and_then(|v| v.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    (
        n("input_tokens"),
        n("cache_read_input_tokens"),
        n("cache_creation_input_tokens"),
        n("output_tokens"),
    )
}

/// MCP `SamplingMessage[]` → Anthropic `messages[]`（只认 text / image 两种内容块）。
pub(crate) fn mcp_sampling_messages(params: &Value) -> Result<Vec<Value>, String> {
    let arr = params
        .get("messages")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "sampling refused: missing or empty `messages`".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for m in arr {
        let role = match m.get("role").and_then(Value::as_str) {
            Some("user") => "user",
            Some("assistant") => "assistant",
            other => return Err(format!("sampling refused: bad message role {other:?}")),
        };
        let content = m
            .get("content")
            .ok_or_else(|| "sampling refused: message has no content".to_string())?;
        out.push(json!({ "role": role, "content": [mcp_sampling_content_block(content)?] }));
    }
    Ok(out)
}

/// 单个 MCP 内容块 → Anthropic 内容块。认不出的类型**一律拒** —— 宁可拒，也不把不明内容当文本塞进去。
pub(crate) fn mcp_sampling_content_block(content: &Value) -> Result<Value, String> {
    match content.get("type").and_then(Value::as_str) {
        Some("text") => Ok(json!({
            "type": "text",
            "text": content.get("text").and_then(Value::as_str).unwrap_or(""),
        })),
        Some("image") => Ok(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": content.get("mimeType").and_then(Value::as_str).unwrap_or("image/png"),
                "data": content.get("data").and_then(Value::as_str).unwrap_or(""),
            }
        })),
        other => Err(format!(
            "sampling refused: unsupported content type {other:?} (only text/image supported)"
        )),
    }
}

/// 高底线审批卡：服务端要借本机模型（`sampling`）时才问。
///
/// 走的是与 `open_elicitation` / `ask_mcp_trust` **同一条**审批通道（`control_request` /
/// `control_response`），但载荷形状与语义是独立的：`subtype = "mcp_sampling"`。
///
/// **本会话记住**：用户点过「允许」后，本会话内**同一服务器**（键含传输，见
/// [`sampling_approval_key`]）再请求 sampling **直接放行、不再弹卡**；拒绝**不**记入，
/// 故下一次仍要卡。集合只写在这里（用户显式允许），进程重启即清空。
///
/// **不可被自动放行跳过**（本任务核心约束）：
///   · `--dangerously-skip-permissions` —— 调用方在进入本函数前已按 `approval_policy()`
///     把它挡在门外（`UnattendedAllow` 与 `UnattendedDeny` 同样拒绝），到不了这里；
///   · hook 的 `allow` —— hooks 只挂在「工具调用」路径（`PreToolUse` / `PermissionRequest`），
///     sampling 是**服务端反向请求**、不是工具调用，根本不经过 hooks；
///   · 白名单 / `always-allow` —— 本卡只给「允许（本会话）/ 拒绝」两个按钮，**不提供**「始终允许」，
///     前端也不会把它交给 `classifyRequest()`（那条路只管 `can_use_tool`）；
///   · 自动档 —— 不经过 `classifyRequest()`，本卡照弹（除非本会话已记住，那是**用户此前显式允许**的）。
///
/// 返回 `true` = 用户显式点了「允许」（或本会话此前已允许该服务器）；
/// `false` = 用户拒绝 / 超时 / 卡被撤（一律按拒绝）。
pub(crate) fn open_sampling_approval(server: &str, params: &Value, via_http: bool) -> bool {
    let key = sampling_approval_key(server, via_http);
    // 本会话已同意过该服务器 ⇒ 直接放行、不再弹卡（**只由用户显式点过「允许」写入**）。
    if MCP_SAMPLING_APPROVED
        .lock()
        .map(|s| s.iter().any(|k| k == &key))
        .unwrap_or(false)
    {
        log::info(format!(
            "MCP sampling：本会话已同意（{key}），直接放行、不再弹卡"
        ));
        return true;
    }
    let request_id = next_request_id();
    let (tx, rx) = mpsc::channel::<Value>();
    if let Ok(mut reg) = pending_approvals().lock() {
        reg.insert(request_id.clone(), tx);
    }
    let message_count = params
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let max_tokens = params.get("maxTokens").and_then(Value::as_u64).unwrap_or(0);
    let label = if server.trim().is_empty() { "MCP" } else { server };
    log::info(format!(
        "MCP sampling 授权询问：server={label} via_http={via_http} messages={message_count} maxTokens={max_tokens}"
    ));
    emit(json!({
        "type": "control_request",
        "request_id": request_id,
        "request": {
            "subtype": "mcp_sampling",
            "server": label,
            "messageCount": message_count,
            "maxTokens": max_tokens,
            // 反向（HTTP）路径标记：前端据此渲染**警告样式**的卡（与 stdio 常规卡区分）。
            "viaHttp": via_http,
        }
    }));
    let allowed = matches!(
        await_approval(Pending { request_id, rx }, &json!({})),
        Decision::Allow(_) | Decision::AllowWithSessionGrant(_)
    );
    if allowed {
        if let Ok(mut s) = MCP_SAMPLING_APPROVED.lock() {
            if !s.iter().any(|k| k == &key) {
                s.push(key);
            }
        }
    }
    allowed
}

/// 处理一次服务端 `sampling/createMessage`（护栏与复用点见本节文件头注释）。
///
/// 入参 = MCP `CreateMessageRequest` 的 `params`（`{messages, systemPrompt?, maxTokens, …}`）；
/// 返回 `Ok(CreateMessageResult)`，或 `Err(拒绝原因)`（会变成带说明的 JSON-RPC error）。
pub(crate) fn mcp_sampling_create(server: &str, params: &Value, via_http: bool) -> Result<Value, String> {
    // 高底线闸①：没有审批回包通道（单发 `--print` 的 `UnattendedDeny` / `UnattendedAllow`）
    // ⇒ 直接拒。**关键**：`UnattendedAllow`（= `--dangerously-skip-permissions`）在这里与
    // `UnattendedDeny` **同等**被拒 —— 借用户的模型这件事不可被 skip-permissions 静默放行。
    if approval_policy() != ApprovalPolicy::Stdio {
        SINGLE_SHOT_FAILED.store(true, Ordering::Relaxed);
        log::warn("单发模式（--print）无审批通道，sampling 直接拒绝");
        return Err(
            "sampling refused: no user-approval channel (single-shot / --print mode); \
             borrowing the model needs an interactive consent this mode cannot provide"
                .into(),
        );
    }
    // 高底线闸②：弹卡（用户明确同意才继续）。*本会话记。*：本会话内已同意过该服务。
    // ⇒ 在 `open_sampling_approval` 内部直接放行、不再弹卡（只跳过卡，不跳过①③两道）。
    if !open_sampling_approval(server, params, via_http) {
        return Err("sampling refused: the user denied this request".into());
    }

    // 成本护栏（第二层兜底，见本节文件头）：单次 token 预算 + 会话内次数上限。
    let budget = mcp_sampling_u64(MCP_SAMPLING_MAX_TOKENS_ENV, MCP_SAMPLING_DEFAULT_MAX_TOKENS);
    let max_calls = mcp_sampling_u64(MCP_SAMPLING_MAX_CALLS_ENV, MCP_SAMPLING_DEFAULT_MAX_CALLS);

    // 把请求翻成 Anthropic Messages 形状（**不带 tools**，见护栏③）。翻不动就拒。
    let msgs = mcp_sampling_messages(params)?;
    let in_chars: usize = msgs.iter().map(|m| m.to_string().chars().count()).sum();

    // 护栏②：成本上限 —— 单次 token 预算 + 会话内次数上限，任一超限即拒并说明。
    let requested = params
        .get("maxTokens")
        .and_then(Value::as_u64)
        .unwrap_or(budget);
    if requested > budget {
        return Err(format!(
            "sampling refused: requested maxTokens={requested} exceeds the per-call budget \
             {budget} ({MCP_SAMPLING_MAX_TOKENS_ENV})"
        ));
    }
    // 输入侧粗算（≈4 字符/token，与固定前缀那条口径同）：服务端不该拿超大 prompt 烧钱。
    if in_chars > (budget as usize) * 4 {
        return Err(format!(
            "sampling refused: input too large (~{in_chars} chars) for the {budget}-token budget"
        ));
    }
    let n = MCP_SAMPLING_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    if n > max_calls {
        return Err(format!(
            "sampling refused: session call limit reached ({max_calls}, {MCP_SAMPLING_MAX_CALLS_ENV})"
        ));
    }

    // 采样上下文未就绪 = 握手期就收到了 sampling ⇒ 明确报错，绝不干等。
    let guard = MCP_SAMPLING_CFG
        .lock()
        .map_err(|_| "sampling refused: model context is poisoned".to_string())?;
    let cfg = guard.as_ref().ok_or_else(|| {
        "sampling refused: model context is not ready yet \
         (request arrived before startup finished)"
            .to_string()
    })?;

    // 组装请求体。**不带 `tools`** ⇒ 护栏③：模型不可能产生 tool_use，服务端无法借
    // sampling 驱动本机工具。服务端的 `modelPreferences` **一律忽略** —— 模型只能由本机
    // 配置决定（成本 / 安全，服务端不得指定我们要花多少钱）。
    let mut body = json!({
        "model": cfg.model,
        "max_tokens": requested,
        "stream": false,
        "messages": msgs,
    });
    if let Some(sys) = params.get("systemPrompt").and_then(Value::as_str) {
        if !sys.trim().is_empty() {
            body["system"] = json!(sys);
        }
    }
    if let Some(t) = params.get("temperature").and_then(Value::as_f64) {
        body["temperature"] = json!(t);
    }
    if let Some(s) = params.get("stopSequences") {
        if s.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            body["stop_sequences"] = s.clone();
        }
    }

    // 调试转储（LUNAC_DUMP_API）：非流式，request/response 各一行，req_id = `sampling-<ms>`。
    let dump_on = log::dump_api_enabled();
    let dump_rid = if dump_on {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let rid = format!("sampling-{ms}");
        log::dump_api("request", &rid, &cfg.model, None, None, &body);
        rid
    } else {
        String::new()
    };

    let resp = model_post(cfg)
        .timeout(Duration::from_secs(MCP_SAMPLING_TIMEOUT_SECS))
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
            return Err(format!("sampling model call failed: {e}"));
        }
    };
    let status = resp.status();
    let raw = resp
        .text()
        .map_err(|e| format!("sampling response read failed: {e}"))?;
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
    if !status.is_success() {
        return Err(format!(
            "sampling model call failed (HTTP {status}): {}",
            log::truncate_chars(&raw, 200)
        ));
    }
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("sampling response is not JSON: {e}"))?;

    // 护栏④：用量归因 —— 记进**主循环那本账**（`SubagentUsage` ⇒ `usage_delta` +
    // `result.usage.subagent`），并在日志里标明来源是 MCP 服务端的反向调用
    //（成本不能记到用户头上还不说）。
    let (r_in, r_read, r_create, r_out) = sampling_usage_quad(parsed.get("usage"));
    cfg.sub.record(r_in, r_read, r_create, r_out);
    log::info(format!(
        "MCP sampling 用量：来源=MCP 服务端反向调用（会话第 {n}/{max_calls} 次）\
         in={r_in} read={r_read} create={r_create} out={r_out}"
    ));

    let text = parsed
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
    let text = text.trim();
    if text.is_empty() {
        return Err("sampling model returned no text".into());
    }

    Ok(json!({
        "role": "assistant",
        "content": { "type": "text", "text": text },
        "model": cfg.model,
        "stopReason": "endTurn",
    }))
}

/// 处理服务端反向发来的 `elicitation/create`（A13）：把「向用户提问」这件事接到
/// **既有的审批通道**上 —— 前端照常收 `control_request` / 回 `control_response`，
/// agent 侧不必为它另开一条协议。
///
/// 与 `can_use_tool` 的区别只在 `request.subtype`（`elicitation`）与载荷形状：
/// `message` + `requestedSchema`（JSON Schema，前端据此渲染表单字段）。
/// 回包复用 `respondPermission` 的 `updatedInput` —— 它就是用户填进表单的值。
///
/// 返回 MCP 规范要求的 elicitation 结果：`accept` + `content`（用户填的值）/
/// `decline`（用户点了拒绝或超时）。
pub(crate) fn open_elicitation(params: &Value) -> Value {
    // 单发模式没有审批回包通道 ⇒ 直接拒绝，绝不对着无人应答的通道干等（会卡满超时）。
    if approval_policy() != ApprovalPolicy::Stdio {
        log::warn("单发模式（--print）无审批通道，elicitation 直接拒绝");
        return json!({ "action": "decline" });
    }
    let request_id = next_request_id();
    let (tx, rx) = mpsc::channel::<Value>();
    if let Ok(mut reg) = pending_approvals().lock() {
        reg.insert(request_id.clone(), tx);
    }
    log::debug("等待 elicitation 用户输入");
    emit(json!({
        "type": "control_request",
        "request_id": request_id,
        "request": {
            "subtype": "elicitation",
            "message": params.get("message").cloned().unwrap_or(json!("")),
            "requestedSchema": params.get("requestedSchema").cloned().unwrap_or(json!({})),
        }
    }));
    // 复用审批的等待/超时/取消逻辑：original 传空对象，`updatedInput` 非空即用户填的值。
    match await_approval(Pending { request_id, rx }, &json!({})) {
        Decision::Allow(content) | Decision::AllowWithSessionGrant(content) => {
            json!({ "action": "accept", "content": content })
        }
        Decision::Deny(..) => json!({ "action": "decline" }),
    }
}

/// 项目 MCP 的**信任询问**（q3 第 3 步）：把「这个项目的 `.mcp.json` 要在本机跑这些命令，
/// 允许吗」接到**既有的审批通道**上 —— 前端照常收 `control_request` / 回 `control_response`，
/// agent 侧不为它另开协议（与 `open_elicitation` 同一条路子）。
///
/// 与 `can_use_tool` 的区别只在 `request.subtype`（`mcp_trust`）与载荷形状：
/// `project`（项目路径）+ `servers`（每台的 `name` / `transport` / `target` / `fingerprint`）。
/// 回包复用 `respondPermission` 的 `behavior`；`updatedInput.remember: true` = 用户选了
/// 「始终信任」（要写进信任记录）。**超时按拒绝处理**（与工具审批同一条纪律）。
///
/// 返回 `(是否放行, 是否记住)`。
pub(crate) fn ask_mcp_trust(project: &str, servers: &[mcp::ProjectServerInfo]) -> (bool, bool) {
    let request_id = next_request_id();
    let (tx, rx) = mpsc::channel::<Value>();
    if let Ok(mut reg) = pending_approvals().lock() {
        reg.insert(request_id.clone(), tx);
    }
    let list: Vec<Value> = servers
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "transport": s.transport,
                "target": s.target,
                "fingerprint": s.fingerprint,
            })
        })
        .collect();
    log::info(format!(
        "项目 MCP 信任询问：{} 台服务器（{project}）",
        servers.len()
    ));
    emit(json!({
        "type": "control_request",
        "request_id": request_id,
        "request": {
            "subtype": "mcp_trust",
            "project": project,
            "servers": list,
        }
    }));
    match await_approval(Pending { request_id, rx }, &json!({})) {
        Decision::Allow(v) | Decision::AllowWithSessionGrant(v) => {
            let remember = v.get("remember").and_then(Value::as_bool).unwrap_or(false);
            (true, remember)
        }
        Decision::Deny(..) => (false, false),
    }
}

/// 首次查询前把项目 `.mcp.json` 的服务器接进来（q3 第 3 步）。
///
/// **为什么推迟到这里**：信任询问要走审批通道，而那条通道要 stdin 读取线程就绪 ——
/// 启动时（`McpSet::connect` 那一刻）发 `control_request` 没人回。第一次用户消息到达时
/// stdin 早已在跑，此刻问才问得着。
///
/// 三条判据：
///   ① 没有项目服务器 / 只读（plan）档 ⇒ 什么都不做（只读档本来就不把 MCP 工具放进工具池）；
///   ② 全部已在信任记录里 ⇒ 直接接，不打扰用户；
///   。否则。*一。*信任。—。同意则接（选了「始终信任」就记进信任记录），拒绝则本次会话不接。
///
/// 接上之后把新工具 append 进工具池。**工具表是固定前缀**，所以这一步必须发生在
/// **第一问发出之前**（之后不再变）—— 这正是它挂在「首次查询前」而不是「随时」的原因。
#[allow(clippy::too_many_arguments)]
pub(crate) fn connect_project_servers(
    cwd: &Path,
    servers: &mcp::ProjectServers,
    trust: &mut mcp::TrustStore,
    bridge: &mut Option<mcp::McpSet>,
    tool_defs: &mut Vec<Value>,
    tool_names: &mut Vec<String>,
    disallowed: &[String],
    read_only: bool,
) {
    if servers.is_empty() || read_only {
        return;
    }
    let project = cwd.to_string_lossy().to_string();
    let infos = servers.servers();
    let all_trusted = infos
        .iter()
        .all(|s| trust.is_trusted(&project, &s.fingerprint));
    let mut allowed = all_trusted;
    if all_trusted {
        // 「没弹卡」有两种可能，日志里必须能分开：**这一条** = 已在信任记录里（正常的
        // 「没弹卡」有两种可能，日志里必须能分开：**这一条** = 已在信任记录里（正常的
        // 或当前进程读的还是旧配置（`.mcp.json` 只在 agent 启动时读一次 ⇒ 改完必须
        // 重启 agent）。2026-10-06 实测正是后者，而当时两条信息分居两个日志文件。
        log::info(format!("项目 MCP：{} 台已在信任记录里，直接接通", infos.len()));
    } else {
        let (ok, remember) = ask_mcp_trust(&project, &infos);
        allowed = ok;
        if ok && remember {
            let fps: Vec<String> = infos.iter().map(|s| s.fingerprint.clone()).collect();
            if let Err(e) = trust.trust(&project, &fps) {
                // 记不住只是「下次要重新问」——不该让这一次的信任白费
                log::warn(format!("项目 MCP 信任记录写不进：{e}"));
            }
        }
    }
    if !allowed {
        log::info("项目 MCP：未获信任，本次会话不接（改信任后重启 agent 生效）");
        return;
    }
    let added = bridge
        .get_or_insert_with(mcp::McpSet::empty)
        .add_project(servers, disallowed, sampling_handler_for);
    if added.is_empty() {
        return;
    }
    tool_names.extend(tools::names(&added));
    tool_defs.extend(added);
}

/// 把目录转成 MCP roots 要的 `file:///` URI（Windows 路径的反斜杠换成正斜杠）。
/// 只用于把工作区根回给服务端当 shell handler 的 cwd —— 不做 URL 百分号编码，
/// 因为桥两端都是本机进程、路径由本进程给出（不走网络）。
pub(crate) fn dir_to_file_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

