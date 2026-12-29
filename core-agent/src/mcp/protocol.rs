// core-agent/src/mcp/protocol.rs
// 线上协议装配件：`answer_server_request`、`write_line`、`unwrap_result`、`read_http_response`、`SseDecoder` / `parse_sse`，以及 `Bridge` 的 `Drop`。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::io::Write;
use std::process::ChildStdin;
use std::sync::atomic::{Ordering};

use serde_json::{json, Value};

use super::*;


impl Drop for Bridge {
    fn drop(&mut self) {
        match &mut self.kind {
            // stdio 那条是子进程，退出时一并收掉
            Kind::Stdio { child, .. } => {
                // `tree` 的 `Drop` 先按整棵树收（`npx` 底下的 `node` 孙进程）。
                // 字段声明顺序保证 `tree` 在 `child` 之后 drop —— 但这里要的是**先**收树，
                // 所以显式调一次 `kill_all()`，随后 `child.kill()` 是兜底。
                let _ = child.kill();
                let _ = child.wait();
                // 注意：`tree` 仍在结构体里，它的 `Drop` 会再收一次（幂等：job 已空 / pid 已退）。
            }
            // HTTP 反向通道：置 stop ⇒ 流线程不再重连、退避 sleep 尽快醒；处理线程因 tx
            // 随本结构体一起被 drop 而退出。**正在阻塞的 GET 读**由进程退出收尾（reqwest
            // blocking 无「按读超时」可设）—— 进程退出即终止全部线程，**不留孤儿**。
            Kind::Http(h) => {
                if let Some(rc) = &h.reverse {
                    rc.stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

/// 应答一条**服务端反向请求**，返回要写回的一整条 JSON-RPC 消息。
///
/// 调用点：stdio 桥的就地循环（`Bridge::request`）、HTTP 反向处理线程（`start_reverse_channel`）。
///
/// · `roots/list`          —— 回工作区根（`roots` 空则回空数组，规范允许）
/// · `elicitation/create`  —— 交给宿主钩子弹卡；没有钩子就回 `cancel`（工具因此不执行）
/// · `sampling/createMessage` —— 交给宿主钩子反向调模型（**默认声明**，执行前走高底线审批卡）；
///   没有钩子或钩子拒绝时，回一条**带说明**的 JSON-RPC error（明确拒绝，绝不静默挂起）
/// · 其余方法              —— 回 `-32601 Method not found`
pub(super) fn answer_server_request(
    method: &str,
    id: Value,
    params: Option<&Value>,
    roots: &[String],
    elicit: &mut Option<ElicitHandler>,
    sampling: &mut Option<SamplingHandler>,
) -> Value {
    match method {
        "roots/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "roots": roots.iter().map(|u| json!({ "uri": u })).collect::<Vec<_>>()
            }
        }),
        "elicitation/create" => {
            let result = match elicit.as_mut() {
                Some(f) => f(params.unwrap_or(&Value::Null)),
                None => json!({ "action": "cancel" }),
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        "sampling/createMessage" => match sampling.as_mut() {
            Some(f) => match f(params.unwrap_or(&Value::Null)) {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                // 已识别但在闸上被拒（关闭 / 超预算 / 超次数 / 调用失败）—— 用 server-error
                // 码区间，附上可读原因，服务端据此能区分「不支持」与「本次被拒」。
                Err(why) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": why }
                }),
            },
            None => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": "sampling/createMessage refused: this bridge has no sampling \
                                handler installed"
                }
            }),
        },
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    }
}

pub(super) fn write_line(stdin: &mut ChildStdin, msg: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .map_err(|e| format!("写 MCP stdin 失败: {e}"))?;
    stdin
        .flush()
        .map_err(|e| format!("flush MCP stdin 失败: {e}"))
}

/// 从一条 JSON-RPC 回包里取 `result`，`error` 转成可读的 Err。
pub(super) fn unwrap_result(method: &str, msg: &Value) -> Result<Value, String> {
    if let Some(err) = msg.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
        let text = err.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(format!("MCP {method} 报错 {code}: {text}"));
    }
    msg.get("result")
        .cloned()
        .ok_or_else(|| format!("MCP {method} 回包既无 result 也无 error"))
}

/// 读一次 HTTP 回包：`Mcp-Session-Id` 头 + 两种 body 形态（`application/json` 一条消息 /
/// `text/event-stream` 若干条消息）。抽成自由函数是为了让「重新发送」那条路能复用。
pub(super) fn read_http_response(
    resp: reqwest::blocking::Response,
) -> Result<(Option<Value>, Option<String>), String> {
    let status = resp.status();
    let session = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = resp.text().map_err(|e| format!("读回包失败: {e}"))?;
    if !status.is_success() {
        // 截断响应体：别把一整页 HTML 灌进日志与错误文本
        let snip: String = text.chars().take(200).collect();
        return Err(format!("HTTP {} {}", status.as_u16(), snip.trim()));
    }
    if text.trim().is_empty() {
        return Ok((None, session)); // 通知型（202 Accepted）没有 body
    }
    if ctype.contains("text/event-stream") {
        return Ok((parse_sse(&text), session));
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => Ok((Some(v), session)),
        Err(e) => Err(format!("回包不是合法 JSON（{e}）")),
    }
}

/// SSE 逐行解码器（增量读用）。
///
/// 三处共用同一套口径：`Bridge::read_http_sse`（POST 响应流的增量读）、`read_stream`
/// （GET 独立流的常驻读）、`parse_sse`（缓冲读）。
///
/// **心跳容忍**（本任务工程件之一）：SSE 注释行（`:` 开头，keep-alive 常这么发）/ `event:` /
/// `id:` / `retry:` 一律**忽略**；空行才是「一个事件结束」。注释行因此**不算事件、也不会让
/// 读取循环退出**。`data:` 行按行累积（一个事件的若干 `data:` 要拼成一份负载）。
pub(super) struct SseDecoder {
    pub(super) data: Vec<String>,
}

impl SseDecoder {
    pub(super) fn new() -> Self {
        Self { data: Vec::new() }
    }

    /// 喂一行（可含行尾 `\r\n`）。空行 = 事件结束 ⇒ 返回解析出的 JSON（无 `data` 则 `None`）。
    pub(super) fn feed_line(&mut self, line: &str) -> Option<Value> {
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            return flush_sse(&mut self.data);
        }
        if let Some(rest) = t.strip_prefix("data:") {
            self.data
                .push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        }
        None
    }

    /// 流结束（EOF）时收尾残留事件。
    pub(super) fn finish(&mut self) -> Option<Value> {
        flush_sse(&mut self.data)
    }
}

/// 解析 SSE 文本，返回**第一条带 `id` 的消息**（服务端通知没有 id，跳过）。
///
/// SSE 的事件以空行分隔，一个事件的若干条 `data:` 行要**按行拼**成一份负载
/// （规范如此；把每个 `data:` 行都当独立 JSON 会在多行负载上解析失败）。
pub(super) fn parse_sse(text: &str) -> Option<Value> {
    let mut dec = SseDecoder::new();
    for line in text.lines() {
        if let Some(v) = dec.feed_line(line) {
            if v.get("id").is_some_and(|i| !i.is_null()) {
                return Some(v);
            }
        }
    }
    dec.finish()
        .filter(|v| v.get("id").is_some_and(|i| !i.is_null()))
}

/// 把累积的 `data:` 行拼成一份负载并解析成 JSON（空 / 非法 = `None`）。
/// `parse_sse`（缓冲读）与 `SseDecoder`（增量读）共用同一套拼装口径。
pub(super) fn flush_sse(data: &mut Vec<String>) -> Option<Value> {
    if data.is_empty() {
        return None;
    }
    let payload = data.join("\n");
    data.clear();
    serde_json::from_str::<Value>(&payload).ok()
}
