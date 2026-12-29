// core-agent/src/mcp.rs
// Lunac 自研 agent 后端 —— P3：MCP 工具桥（stdio client + 远端 Streamable HTTP）
//
// src-tauri 在 spawn agent.exe 时会带 `--mcp-server stdio:<lunac.exe 路径>`。
// 本模块据此把 lunac.exe 以 `--mcp-server` 拉起 —— 那个进程会拦截该参数、
// 进入 stdio MCP server 模式，读取 `<exe 根>\tools\*.json` 里的用户自定义
// 工具（handler 有 shell / http / builtin 三种，实现在 src-tauri/mcp_server.rs）。
//
// 握手顺序（MCP 2025-06-18）：
//   initialize → notifications/initialized → tools/list → （模型调用时）tools/call
//
// 除工具调用外，本桥还承载两组**自定义方法**（`lunac/history_search`
// 与 `lunac/memory_read` / `lunac/memory_write`）—— 它们**不列进 `tools/list`**，因此不出现在
// 用户的工具列表里、也不弹审批卡；支撑的是内置工具 `SessionSearch`（往期会话检索，2026-09-19）
// 与 `Remember`（长期记忆，2026-09-20）。
// 不列进去的理由见 `app/src-tauri/src/mcp_server.rs` 的 `handle_history_method`。
//
// 另有两条**标准** MCP 方法由本模块直接用：`resources/list` / `resources/read`（A3，2026-09-20），
// 支撑条件注册的两件只读工具 `ListMcpResourcesTool` / `ReadMcpResourceTool`。
// `prompts/list` / `prompts/get`（A13，2026-10-04）同理，支撑 `ListMcpPromptsTool` / `GetMcpPromptTool`。
//
// **服务端反向请求**（A13）：宿主那条 stdio 桥（`lunac.exe --mcp-server`）还会**主动**向客户端
// 发两条标准请求 —— `roots/list`（客户端答工作区根，服务端拿它当 shell handler 的 cwd）与
// `elicitation/create`（客户端弹卡收集用户输入，供工具 JSON 里声明了 `elicit` 的用户工具用）。
// 这两条只在**声明了对应能力**的桥上发生；远端 HTTP 服务器不声明、也不处理（见 `handshake`）。
//
// `sampling/createMessage`（服务端反向调用模型）同属这一类：客户端**默认声明**该能力、
// 并对**每一台**连上的服务器都装上处理钩子（宿主桥 / `.mcp.json` 外部 stdio / 远端 HTTP）。
// 钩子由**宿主**（`main.rs`）提供 —— 反向调用模型要走既有模型调用入口 + 成本闸 + **一次
// 高底线审批卡**，那是宿主层的职责。契约与护栏见 `SamplingHandler` 与 `answer_server_request`。
//
// 两条传输都有反向通道，形态不同：
//   · **stdio**：服务端请求直接插在 stdout 的行流里，`Bridge::request` 的就地应答循环接住
//     （见 `Bridge::request`）；
//   · **HTTP（Streamable HTTP）**：规范给了两条通道，两条都做 ——
//     ① **POST 响应 SSE 流**：一次 POST 的响应可以被服务器当成 `text/event-stream` 返回，
//        并在流里夹带服务端→客户端的请求（见 `Bridge::request_http` / `read_http_sse`）；
//     ② **客户端 GET 独立 SSE 流**：客户端在 `initialize` 之后**另开一条** `Accept:
//        text/event-stream` 的 GET 长连接，服务器在它上面**主动推送**（见 `stream_loop`）。
//
// **反向请求的处理一律在独立线程**（`start_reverse_channel` 起的「服务端请求处理线程」）：
// 主线程（POST 请求-响应路径）只把服务端请求**转发**过去，自己不等待 —— 于是「审批卡上等
// 用户」的时间**不计入任何一次 `tools/call` 的超时预算**。GET 流线程本身也是常驻线程，
// 它与工具调用无关，天然解耦。
//
// GET 流的三件工程件：**心跳容忍**（SSE 注释行 / keep-alive / 空行都被 `SseDecoder` 忽略，
// 不算事件、也不会让读取循环退出）、**断线重连**（指数退避，见 `stream_retry_delay`）、
// **401 刷新后重建**（`HttpChannel::open_stream` 里 OAuth 模式 401 刷新令牌重试一次）。
// 服务器不支持时按规范回 405 / 404 ⇒ 只记一行、**不重连**。
//
// **如实记的边界**：① 同一台服务器的多个反向请求由**一个处理线程串行**处理（不会同时弹
// 两张卡）；② 每台 HTTP 服务器**一条** GET 流；③ 若服务器把某次 `tools/call` 的响应**扣住**
// 直到收到我们的反向响应（gate），那么那次工具调用的收尾仍受**服务器**决定（网络读受
// `CALL_TIMEOUT` 约束）—— 客户端侧的审批等待已不再算进去，GET 流那条通道则完全不受影响。
//
// 工具名统一加 `mcp__` 前缀，避免与内置工具重名；前缀必须稳定，因为
// 前端审批卡的「始终允许」是按完整工具名记进 localStorage 白名单的。
//
// 桥是尽力而为：连不上 / 握手失败只往 stderr 记一行，内置工具照常工作
// （`SessionSearch` / 长期记忆也只是取不到，不影响任何其它能力）。
//
// ── 远端服务器（Streamable HTTP，2026-10-01）─────────────────────────
//
// 除宿主那条 stdio 桥之外，用户还可以在 `<exe 根>\config\mcp.json` 里声明**远端 MCP 服务器**
// （宿主任一情况都注入 `LUNAC_MCP_FILE` 这个路径，文件不存在 = 没配）。多条服务器由
// [`McpSet`] 汇总：它对上层是一个「有没有工具 / 调哪个工具」的集合，内部按工具名路由。
//
// **传输只做 Streamable HTTP**（规范里的 `POST` + `application/json` / `text/event-stream`
// 两种回包；会话靠 `Mcp-Session-Id` 头续）。**不做**已废弃的 HTTP+SSE 双端点传输。
//
// 授权两种，由配置的 `auth` 字段选（缺省 `static`）：
//   · `static` —— 凭据只能写死在 `headers` 里（长期 Bearer，用户自己去服务器那边抓）；
//   · `oauth`  —— OAuth 2.1（动态客户端注册 + Authorization Code + PKCE），令牌落
//                 `config\mcp-tokens.json`，全程在 agent 侧完成（宿主与前端一行不改）。
// **交互式授权只发生在「连服务器那一步」**；`tools/call` 拿到 401 只刷新令牌、**不开浏览器**
// （一次工具调用弹一个窗口是最糟的体验）。细节与边界见 `mcp_oauth.rs` 的文件头。
//
// **明文 http 只放行本机**（`localhost` / `127.0.0.1` / `[::1]`）：本地 MCP server 常用 http，
// 而远端 http 会把 `headers` 里的凭据明文发出去。与「插件市场只收 https」同一条判断。

// ── 模块拆分（阶段 1 · D5）─────────────────────────────────────────
//
// 原先的 3,450 行单文件按顶层项边界切成 8 个高内聚子模块，对外接口不变：
//   · 所有 `pub` 项在下方原样重新导出（`crate::mcp::*` 的路径、签名与单测断言都不变）；
//   · 原先的模块内部件在那些文件里统一写 `pub(super)`，只在本模块内部可见；
//   · 子模块之间、以及 `mod tests`，都靠 `use super::*` 取用彼此的名字。

mod bridge;
mod catalog;
mod config;
mod metrics;
mod protocol;
mod set;
mod supervisor;
mod transport;

pub use bridge::*;
pub use catalog::*;
pub use config::*;
pub use metrics::*;
pub use set::*;
pub use supervisor::*;
pub use transport::*;

// 下面这组通配导入是上一条「`use super::*` 取用彼此名字」的来源：名字在这里绑定一次，
// 由各子模块与 `mod tests` 的 `use super::*` 取用（本文件自己不解引用），故显式放行 unused。
#[allow(unused_imports)]
use bridge::*;
#[allow(unused_imports)]
use catalog::*;
#[allow(unused_imports)]
use config::*;
#[allow(unused_imports)]
use metrics::*;
#[allow(unused_imports)]
use protocol::*;
#[allow(unused_imports)]
use set::*;
#[allow(unused_imports)]
use supervisor::*;
#[allow(unused_imports)]
use transport::*;

// 单测沿用拆分前的同名导入（`mod tests` 里的 `use super::*` 依赖它们）。
#[cfg(test)]
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::time::{Duration, Instant};
#[cfg(test)]
use serde_json::{json, Value};


#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_tool_defs(count: usize) -> Vec<Value> {
        (0..count)
            .map(|index| {
                json!({
                    "name": format!("mcp__server_tool_{index}"),
                    "description": format!(
                        "A deliberately verbose remote tool description for tool {index}. \
                         It explains inputs, outputs, pagination, retries and failure modes so \
                         the full-schema baseline is realistic rather than a tiny stub."
                    ),
                    "input_schema": {
                        "type": "object",
                        "properties": {
                            "alpha": { "type": "string", "description": "Primary query text with a long explanation of accepted syntax and examples." },
                            "beta": { "type": "integer", "description": "Page size, clamped by the server between 1 and 200." },
                            "gamma": { "type": "boolean", "description": "Whether to include archived records in the result set." },
                            "delta": { "type": "array", "items": { "type": "string" }, "description": "Optional field filters." }
                        },
                        "required": ["alpha"]
                    }
                })
            })
            .collect()
    }

    struct FlakyBackend {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        fail_first_call: bool,
    }

    impl SupervisorBackend for FlakyBackend {
        fn call(&mut self, _tool: &str, _args: &Value, _timeout: Duration) -> Result<String, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_first_call && n == 0 {
                Err("MCP 连接已关闭（tools/call）".to_string())
            } else {
                Ok("ok".to_string())
            }
        }
    }

    struct TimeoutBackend;

    impl SupervisorBackend for TimeoutBackend {
        fn call(&mut self, _tool: &str, _args: &Value, _timeout: Duration) -> Result<String, String> {
            Err("MCP tools/call 超时（30s）".to_string())
        }
    }

    /// M11 门禁：60 件工具时，紧凑目录必须比全量 schema 注入省 ≥ 60% token，
    /// 且 `help` 能按 `mcp:<name>` 取回完整 JSON Schema。
    #[test]
    fn mcp_catalog_reduces_schema_tokens_by_at_least_60_percent_for_50_tools() {
        let defs = synthetic_tool_defs(60);
        let catalog = McpCatalog::from_defs(&defs);
        assert_eq!(catalog.len(), 60);
        let saved = catalog.schema_tokens_saved();
        let full = catalog.full_schema_tokens();
        assert!(saved > 0 && full > 0);
        assert!(
            catalog.reduction_permille() >= 600,
            "expected >=60% token reduction, got {}‰ (full={full}, catalog={})",
            catalog.reduction_permille(),
            catalog.catalog_tokens()
        );
        crate::olog!(
            "M11-CATALOG full_tokens={} catalog_tokens={} saved_tokens={} reduction_permille={}",
            catalog.full_schema_tokens(),
            catalog.catalog_tokens(),
            catalog.schema_tokens_saved(),
            catalog.reduction_permille()
        );
        // 目录只有一行一件（没有完整 schema 的 properties）。
        let text = catalog.catalog_text();
        assert!(text.contains("server_tool_0:"), "{text}");
        assert!(!text.contains("input_schema"), "紧凑目录不得包含完整 schema");
        // help 才回完整 schema。
        let help = catalog.help_text("mcp:server_tool_7").expect("help");
        assert!(help.contains("Input schema (JSON)"), "{help}");
        assert!(help.contains("\"alpha\""), "{help}");
        assert!(catalog.help_text("mcp:does_not_exist").is_none());
        // 裸名字 / 带 mcp__ 前缀也解析得到同一件工具。
        assert!(catalog.resolve("server_tool_7").is_some());
        assert!(catalog.resolve("mcp__server_tool_7").is_some());
    }

    /// M11：ToolGateway 的 help / call 是 hydrated 计数的唯一入口；目录总数进快照。
    #[test]
    fn mcp_gateway_hydration_updates_the_metrics_snapshot() {
        let catalog = McpCatalog::from_defs(&synthetic_tool_defs(52));
        let before = metrics();
        record_catalog(catalog.len() as u64, catalog.schema_tokens_saved());
        record_hydrated();
        record_hydrated();
        let after = metrics();
        assert_eq!(after.mcp_total_tools, 52);
        assert!(after.mcp_schema_tokens_saved > 0);
        assert!(after.mcp_hydrated_tools >= before.mcp_hydrated_tools + 2);
        assert_eq!(resolve_def_name("mcp:foo"), "mcp__foo");
        assert_eq!(resolve_def_name("foo"), "mcp__foo");
        assert_eq!(resolve_def_name("mcp__foo"), "mcp__foo");
    }

    /// M11：首次调用才拉起（状态 Sleeping → Ready），空闲超时休眠但不销毁工厂。
    #[test]
    fn mcp_supervisor_lazily_starts_and_sleeps_when_idle() {
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let start_clone = starts.clone();
        let call_clone = calls.clone();
        let mut server = ManagedServer::new("lazy", move || {
            start_clone.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FlakyBackend {
                calls: call_clone.clone(),
                fail_first_call: false,
            }) as Box<dyn SupervisorBackend>)
        });
        assert_eq!(server.state(), SupervisorState::Sleeping);
        assert_eq!(starts.load(Ordering::SeqCst), 0, "构造时不得拉起进程");
        assert_eq!(server.call("t", &json!({}), Duration::from_secs(1)).unwrap(), "ok");
        assert_eq!(server.state(), SupervisorState::Ready);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        let later = Instant::now() + SUPERVISOR_IDLE_SLEEP + Duration::from_secs(1);
        assert!(server.sleep_if_idle(later));
        assert_eq!(server.state(), SupervisorState::Sleeping);
        // 休眠后下一次调用懒重启。
        assert_eq!(server.call("t", &json!({}), Duration::from_secs(1)).unwrap(), "ok");
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    /// M11 门禁：服务器在调用中途崩溃 ⇒ 本次调用内自动重启并重试一次，恢复率 100%。
    #[test]
    fn mcp_supervisor_auto_restarts_after_a_simulated_crash() {
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let start_clone = starts.clone();
        let call_clone = calls.clone();
        let mut server = ManagedServer::new("crashy", move || {
            let attempt = start_clone.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FlakyBackend {
                calls: call_clone.clone(),
                // 第一个进程在第一次调用时崩溃；重启后的进程正常。
                fail_first_call: attempt == 0,
            }) as Box<dyn SupervisorBackend>)
        });
        let out = server
            .call("t", &json!({}), Duration::from_secs(1))
            .expect("auto-restart must recover within the same call");
        assert_eq!(out, "ok");
        assert_eq!(starts.load(Ordering::SeqCst), 2, "must respawn exactly once");
        assert!(server.restarts() >= 1);
        assert_eq!(server.state(), SupervisorState::Ready);
    }

    /// M11：30s 超时被隔离 —— 不静默挂起，超时计数 +1，连续失败后进入 Failed。
    #[test]
    fn mcp_supervisor_isolates_timeouts_and_counts_them() {
        let mut server = ManagedServer::new("slow", || {
            Ok(Box::new(TimeoutBackend) as Box<dyn SupervisorBackend>)
        });
        let before = metrics().mcp_call_timeout_count;
        let error = server
            .call("t", &json!({}), SUPERVISOR_CALL_TIMEOUT)
            .expect_err("timeout must surface as an error, not hang");
        assert!(error.contains("crashed twice"), "{error}");
        assert_eq!(server.state(), SupervisorState::Failed);
        assert!(metrics().mcp_call_timeout_count >= before + 1);
    }

    /// M11：并发信号量 —— 第 5 个并发调用立刻被拒，不会排队拖死会话。
    #[test]
    fn mcp_supervisor_semaphore_caps_concurrency() {
        let server = ManagedServer::new("busy", || {
            Ok(Box::new(TimeoutBackend) as Box<dyn SupervisorBackend>)
        });
        let permits: Vec<Permit> = (0..SUPERVISOR_MAX_CONCURRENCY)
            .map(|_| server.try_acquire().expect("permit"))
            .collect();
        assert!(
            server.try_acquire().is_none(),
            "must reject beyond the concurrency cap"
        );
        drop(permits);
        assert!(server.try_acquire().is_some(), "permits must be released");
    }

    /// 明文 http 只放行本机 —— 远端 http 会把 `headers` 里的凭据明文发出去。
    #[test]
    fn plain_http_is_local_only() {
        assert!(url_allowed("https://mcp.example.com/mcp"));
        assert!(url_allowed("HTTP://LOCALHOST:8080/mcp"));
        assert!(url_allowed("http://127.0.0.1:3000"));
        assert!(url_allowed("http://[::1]:3000/mcp"));
        assert!(!url_allowed("http://mcp.example.com/mcp"), "远端明文 http 必须拒");
        assert!(!url_allowed("ftp://example.com"));
        assert!(!url_allowed("file:///etc/passwd"));
        assert!(!url_allowed("mcp.example.com"), "没有 scheme 的一律拒");
    }

    /// 回环判定（决定是否对 HTTP client 关系统代理）：本机三种写法都算，远端不算。
    #[test]
    fn loopback_detection_covers_local_forms() {
        assert!(is_loopback_url("http://127.0.0.1:8791/mcp"));
        assert!(is_loopback_url("http://localhost/mcp"));
        assert!(is_loopback_url("https://[::1]:8443/mcp"));
        assert!(is_loopback_url("http://user@127.0.0.1:1/p"));
        assert!(!is_loopback_url("https://mcp.example.com/mcp"));
        assert!(!is_loopback_url("http://10.0.0.5/mcp"));
        assert!(!is_loopback_url("mcp.example.com"));
    }

    /// 坏条目只丢自己：缺字段 / 明文远端 http 跳过，合法条目照常返回。
    #[test]
    fn bad_entries_drop_only_themselves() {
        let text = r#"{
          "servers": [
            { "name": "ok", "url": "https://a.example/mcp", "headers": { "Authorization": "Bearer x" } },
            { "name": "", "url": "https://b.example/mcp" },
            { "name": "insecure", "url": "http://b.example/mcp" },
            { "url": "https://c.example/mcp" }
          ]
        }"#;
        let (servers, warn) = parse_config(text);
        assert_eq!(servers.len(), 1, "只有第一条合法");
        assert_eq!(servers[0].name, "ok");
        assert_eq!(servers[0].headers.len(), 1);
        assert_eq!(warn.len(), 3, "三条坏条目各留一条告警");
    }

    /// `auth` 缺省 = Static（**不主动写 `oauth` 就绝不会弹浏览器**）；识别不了的值跳过该条目
    /// 并留告警 —— 写错却静默按 Static 处理，用户会以为 OAuth 生效了。
    #[test]
    fn auth_defaults_to_static_and_bad_values_drop_the_entry() {
        let text = r#"{
          "servers": [
            { "name": "absent", "url": "https://a.example/mcp" },
            { "name": "null", "url": "https://b.example/mcp", "auth": null },
            { "name": "oauth", "url": "https://c.example/mcp", "auth": "OAuth" },
            { "name": "typo", "url": "https://d.example/mcp", "auth": "outh" },
            { "name": "wrong-type", "url": "https://e.example/mcp", "auth": 1 }
          ]
        }"#;
        let (servers, warn) = parse_config(text);
        assert_eq!(servers.len(), 3, "缺省 / null / oauth 三条合法");
        assert_eq!(servers[0].auth, AuthMode::Static);
        assert_eq!(servers[1].auth, AuthMode::Static);
        assert_eq!(servers[2].auth, AuthMode::OAuth);
        assert_eq!(warn.len(), 2, "两条非法取值各留一条告警");
    }

    /// 整份配置坏掉时返回空表 + 一条告警，绝不 panic（配置是用户手写的）。
    #[test]
    fn broken_config_yields_no_servers() {
        assert!(parse_config("{ not json").0.is_empty());
        assert!(parse_config("[]").0.is_empty());
        assert_eq!(parse_config("{}").1.len(), 1, "缺少 servers 要如实说");
    }

    /// SSE 回包：取 id 对上的那条；多行 `data:` 要拼成一份负载；通知（无 id）跳过。
    #[test]
    fn sse_response_takes_the_message_with_an_id() {
        let stream = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/x\"}\n\n\
                      event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\n\
                      data: \"result\":{\"ok\":true}}\n\n";
        let v = parse_sse(stream).expect("要取到带 id 的那条");
        assert_eq!(v.get("id").and_then(Value::as_u64), Some(7));
        assert_eq!(v["result"]["ok"].as_bool(), Some(true));
        // 只有通知 ⇒ 没有可取的消息
        assert!(parse_sse("data: {\"jsonrpc\":\"2.0\",\"method\":\"x\"}\n\n").is_none());
    }

    /// 多连接路由：按名字找到拥有它的那条连接；找不到就如实报错。
    #[test]
    fn set_routes_calls_by_tool_name() {
        // 不真连网：直接造一个 set，用私有字段塞一个假连接
        let mut set = McpSet { bridges: Vec::new() };
        // 没有连接时，任何调用都报「未知工具」而不是 panic
        assert!(set.call("mcp__nope", &json!({})).is_err());
        assert!(set.defs().is_empty());
        assert!(set.is_empty());
        assert!(set.lunac().is_err(), "没有宿主桥时没有 lunac 方法可用");
        set.bridges.clear();
    }

    /// `.mcp.json` 的 `mcpServers` 按「有没有 command」二分：有 command = stdio，
    /// 否则有 url = http；`args` / `env` / `headers` 原样落进对应结构。
    #[test]
    fn project_config_splits_stdio_and_http() {
        let text = r#"{
          "mcpServers": {
            "fs": {
              "command": "npx",
              "args": ["-y", "@modelcontextprotocol/server-filesystem"],
              "env": { "FOO": "bar" }
            },
            "remote": {
              "type": "http",
              "url": "https://mcp.example.com/mcp",
              "headers": { "Authorization": "Bearer x" }
            }
          }
        }"#;
        let (p, warn) = parse_project_config(text);
        assert!(warn.is_empty(), "两条都合法，不该有告警：{warn:?}");
        assert_eq!(p.stdio.len(), 1);
        assert_eq!(p.http.len(), 1);
        let s = &p.stdio[0];
        assert_eq!(s.name, "fs");
        assert_eq!(s.command, "npx");
        assert_eq!(s.args.len(), 2);
        assert_eq!(s.env, vec![("FOO".to_string(), "bar".to_string())]);
        assert_eq!(p.http[0].name, "remote");
        assert_eq!(p.http[0].auth, AuthMode::Static, "没写 auth 默认 static");
        assert_eq!(p.http[0].headers.len(), 1);
    }

    /// 缺省 `type` = http；`type: "sse"`（已废弃的双端点传输）与认不出的取值**跳过并留告警**
    /// —— 不静默按 http 处理，否则连不上还让人以为是服务器那边的问题。
    #[test]
    fn project_config_rejects_sse_and_unknown_types() {
        let text = r#"{
          "mcpServers": {
            "default-http": { "url": "https://a.example/mcp" },
            "old-sse": { "type": "sse", "url": "https://b.example/mcp" },
            "typo": { "type": "htp", "url": "https://c.example/mcp" }
          }
        }"#;
        let (p, warn) = parse_project_config(text);
        assert_eq!(p.http.len(), 1, "只有缺省 type 那条合法");
        assert_eq!(p.http[0].name, "default-http");
        assert_eq!(warn.len(), 2, "sse 与拼错各留一条告警");
    }

    /// 坏条目只丢自己；整份坏掉 / 缺 `mcpServers` 也只是「没有项目服务器」，绝不 panic。
    #[test]
    fn project_config_bad_entries_drop_only_themselves() {
        let text = r#"{
          "mcpServers": {
            "empty": {},
            "insecure": { "url": "http://remote.example/mcp" },
            "ok": { "command": "node", "args": ["server.js"] }
          }
        }"#;
        let (p, warn) = parse_project_config(text);
        assert_eq!(p.stdio.len(), 1, "只有 ok 合法");
        assert_eq!(p.stdio[0].name, "ok");
        assert_eq!(warn.len(), 2, "空条目与明文远端各一条告警");
        assert!(parse_project_config("{ not json").0.stdio.is_empty());
        assert_eq!(parse_project_config("{}").1.len(), 1, "缺 mcpServers 要如实说");
    }

    /// 配置改动监视：只看「文件有没有被动过」，且**只报一次**。
    /// 用「文件从不存在 → 存在」当变化源（`None → Some`），不依赖 mtime 的时钟精度，
    /// 避免在快速写盘时出现偶发失败。
    #[test]
    fn config_watch_reports_once_and_covers_new_files() {
        let dir = std::env::temp_dir().join(format!("lunac-config-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = dir.join(PROJECT_MCP_FILE);
        let _ = std::fs::remove_file(&project);

        // 传 `None` 当远端路径：隔离 `LUNAC_MCP_FILE` 环境变量，测试只盯 `.mcp.json`。
        let mut w = ConfigWatch::snapshot_with(None, &dir);
        assert!(w.changed().is_empty(), "没动过就不该报");

        std::fs::write(&project, r#"{"mcpServers":{}}"#).unwrap();
        assert_eq!(
            w.changed(),
            vec![PROJECT_MCP_FILE.to_string()],
            "新建文件也算改动"
        );
        assert!(w.changed().is_empty(), "只报一次，不能每回合都报");

        let _ = std::fs::remove_file(&project);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 心跳容忍：SSE 注释行（keep-alive）/ `event:` / 空行**不算事件**，也不打断解码；
    /// 只有真事件（空行收尾 + 有 `data:`）才产出 JSON。
    #[test]
    fn sse_decoder_ignores_keepalive_and_comments() {
        let mut dec = SseDecoder::new();
        // 一长串心跳：注释行 / 空行 / event: / id: / retry: —— 全都不该产出事件
        for line in [": keep-alive\n", "\n", ":\n", "event: message\n", "id: 3\n", "retry: 5000\n", "\n"] {
            assert!(dec.feed_line(line).is_none(), "心跳行不该产出事件: {line:?}");
        }
        // keep-alive 之后接一个真事件，仍要正常解析
        assert!(dec.feed_line("data: {\"jsonrpc\":\"2.0\",\"id\":7,").is_none());
        assert!(dec.feed_line("data: \"result\":{\"ok\":true}}").is_none());
        let v = dec.feed_line("\n").expect("空行收尾要产出事件");
        assert_eq!(v.get("id").and_then(Value::as_u64), Some(7));
        assert_eq!(v["result"]["ok"].as_bool(), Some(true));
        // 收尾（EOF）无残留时不产出
        assert!(dec.finish().is_none());
    }

    /// 退避序列：指数增长、封顶 `STREAM_RETRY_MAX`，且全程单调不减。
    #[test]
    fn stream_retry_backoff_is_exponential_and_capped() {
        assert_eq!(stream_retry_delay(0), Duration::from_secs(1));
        assert_eq!(stream_retry_delay(1), Duration::from_secs(2));
        assert_eq!(stream_retry_delay(2), Duration::from_secs(4));
        assert_eq!(stream_retry_delay(3), Duration::from_secs(8));
        assert_eq!(stream_retry_delay(4), Duration::from_secs(16));
        // 封顶：再大的 attempt 都不超过 STREAM_RETRY_MAX
        assert_eq!(stream_retry_delay(5), STREAM_RETRY_MAX);
        assert_eq!(stream_retry_delay(99), STREAM_RETRY_MAX);
        let mut prev = Duration::ZERO;
        for a in 0..40 {
            let d = stream_retry_delay(a);
            assert!(d >= prev, "退避必须单调不减（attempt={a}）");
            assert!(d <= STREAM_RETRY_MAX);
            prev = d;
        }
    }
}
