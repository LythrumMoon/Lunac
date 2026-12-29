// core-agent/src/mcp/bridge.rs
// `Bridge`：一条已连接服务器的全部行为（stdio / HTTP 两种传输），握手、`tools/list`、`tools/call`、`resources/*`、`prompts/*`、`lunac/*` 与反向请求发起。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration};

use serde_json::{json, Value};

use super::*;


pub struct Bridge {
    pub(super) kind: Kind,
    pub(super) next_id: u64,
    /// 请求体里的工具名 → MCP 侧原名
    pub(super) names: HashMap<String, String>,
    /// 已转成 Anthropic 工具 schema 的定义，直接并入请求体
    pub(super) defs: Vec<Value>,
    /// 这条是不是**宿主那条 Lunac stdio 服务**（它另带 `lunac/*` 自定义方法）。
    /// 远端服务器为 `false` —— 那些方法只有 Lunac 自己的 server 实现。
    pub(super) lunac: bool,
    /// 服务端 `roots/list` 要回的根（`file:///` URI）。**仅宿主 stdio 桥**填充；
    /// 远端 HTTP 服务器不声明 roots 能力，恒为空。
    pub(super) roots: Vec<String>,
    /// `elicitation/create` 的处理钩子（宿主弹卡）。**仅宿主 stdio 桥**有。
    pub(super) elicit: Option<ElicitHandler>,
    /// `sampling/createMessage` 的处理钩子（反向调用模型）。**默认声明**：每一台连上的
    /// 服务器都装上（宿主桥 / 外部 stdio / 远端 HTTP）；`None` = 接住即明确拒绝
    /// （见 `answer_server_request`）。钩子体含「高底线审批卡 + 成本护栏」。
    pub(super) sampling: Option<SamplingHandler>,
}

impl Bridge {
    /// 连宿主那条 stdio 桥。`spec` 形如 `stdio:<lunac.exe 路径>`。
    /// `disallowed` 来自 `--disallowedTools`：命中的用户工具不接进来。
    ///
    /// `roots` / `elicit`（A13）只对**宿主这条桥**有意义：服务端据此把工作区根当 shell
    /// handler 的 cwd、并在工具声明了 `elicit` 时向用户弹卡收集输入。
    ///
    /// `sampling`（默认 `None`）同属「宿主这条桥才有」的反向请求钩子。
    pub fn connect_stdio(
        spec: &str,
        disallowed: &[String],
        taken: &[String],
        roots: Vec<String>,
        elicit: Option<ElicitHandler>,
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        let exe = spec
            .strip_prefix("stdio:")
            .ok_or_else(|| format!("不支持的 MCP 传输: {spec}"))?
            .trim();
        if exe.is_empty() {
            return Err("MCP server 路径为空".into());
        }
        // 宿主桥的形态是写死的：把同一份 exe 以 `--mcp-server` 拉起。
        let mut cmd = Command::new(exe);
        cmd.arg("--mcp-server");
        Self::connect_stdio_cmd(cmd, exe, true, disallowed, taken, roots, elicit, sampling)
    }

    /// 连一台**普通** stdio MCP 服务器（`.mcp.json` 的 `mcpServers` 条目，q3 第 1 步）。
    ///
    /// 与 [`Self::connect_stdio`] 只差两点：进程怎么起（`command` + `args` + `env`，
    /// 而不是写死的 `--mcp-server`），以及 `lunac: false` —— 它不是 Lunac 自己的 server，
    /// 因此不声明 roots / elicitation 能力、也不发 `lunac/*` 自定义方法。
    ///
    /// `sampling`（默认开）：外部 stdio 服务器**也声明**该能力并装上处理钩子 —— 见
    /// `McpSet::connect` 的说明。
    pub fn connect_stdio_server(
        cfg: &StdioServerConfig,
        disallowed: &[String],
        taken: &[String],
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        let command = cfg.command.trim();
        if command.is_empty() {
            return Err(format!("{}: 缺少 command", cfg.name));
        }
        let mut cmd = Command::new(command);
        cmd.args(&cfg.args);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        Self::connect_stdio_cmd(cmd, &cfg.name, false, disallowed, taken, Vec::new(), None, sampling)
    }

    /// stdio 连接的**内核**：拉起进程、接管道、起读线程、握手。
    ///
    /// `label` 只用于错误信息（宿主桥给 exe 路径，普通服务器给服务器名 —— 用户要能一眼
    /// 看出是哪一台没连上）。`lunac` 决定握手里声明的能力与我们发的自定义方法，见字段注释。
    // 入参都是连接参数的一部分，拆 struct 只会把调用点变长。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn connect_stdio_cmd(
        mut cmd: Command,
        label: &str,
        lunac: bool,
        disallowed: &[String],
        taken: &[String],
        roots: Vec<String>,
        elicit: Option<ElicitHandler>,
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // MCP server 的日志直接并进本进程 stderr（上游会转发到前端/终端）；
            // stdout 必须独占给 JSON-RPC，不能混入任何别的输出。
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("spawn {label}: {e}"))?;
        let stdin = child.stdin.take().ok_or("MCP stdin 不可用")?;
        let stdout = child.stdout.take().ok_or("MCP stdout 不可用")?;
        // CMD-028 P2：MCP 服务器进程同样要挂进进程树 —— `npx @modelcontextprotocol/…`
        // 这类启动方式底下是一个 `node` 孙进程，只关管道不会让它退出（它继续等待、
        // 继续占内存，直到用户自己清理）。`Bridge` 持有 `ProcessTree`，其 `Drop`
        // （关 job 句柄 / taskkill）就发生在断言「桥已断开」的那一刻。
        let tree = crate::process_tree::ProcessTree::attach(&child);

        // 读线程：stdout 每行一条 JSON-RPC 消息 → mpsc，主线程按 id 取用
        let (tx, rx) = mpsc::channel::<Value>();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            // CMD-028 P2：单行长度与总行数双向封顶。
            //   · 服务器写出一行**没有换行**的垃圾（死循环日志、二进制吐到 stdout）时
            //     `lines()` 会一直往缓冲区里攒，直到把内存吃完 —— 这是那条路径的 OOM 面；
            //   · 疯狂刷消息的服务器也会让这条 mpsc 无限增长（主线程按 id 取，取不过来就积压）。
            // 超限即断开这条桥（比让整个 agent 被一个坏服务器拖死好），并在日志里说明原因。
            let mut emitted = 0usize;
            loop {
                let mut buf = Vec::new();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) => break, // EOF
                    Ok(_) => {}
                    Err(_) => break,
                }
                if buf.len() > MCP_MAX_LINE_BYTES {
                    elog!(
                        "[agent] MCP 单行超过 {} 字节，断开这条桥（服务器可能把日志写到了 stdout）",
                        MCP_MAX_LINE_BYTES
                    );
                    break;
                }
                emitted += 1;
                if emitted > MCP_MAX_LINES {
                    elog!(
                        "[agent] MCP 消息超过 {} 条，断开这条桥（服务器在刷屏）",
                        MCP_MAX_LINES
                    );
                    break;
                }
                let line = String::from_utf8_lossy(&buf);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(v) => {
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                    Err(e) => elog!("[agent] MCP 非 JSON 输出（已忽略）: {e}"),
                }
            }
        });

        let mut bridge = Bridge {
            kind: Kind::Stdio { child, stdin, rx, tree },
            next_id: 0,
            names: HashMap::new(),
            defs: Vec::new(),
            lunac,
            roots,
            elicit,
            sampling,
        };
        bridge.handshake(disallowed, taken)?;
        Ok(bridge)
    }

    /// 连一台远端 MCP 服务器（Streamable HTTP）。
    ///
    /// 握手（含 `initialize`、会话 id 就绪）**之后**起反向通道的两条常驻线程 —— 其中之一
    /// 打开客户端 GET 独立 SSE 流（规范：客户端在 `initialized` 之后才用它收服务端主动消息）。
    /// sampling 钩子在这里**移交**给反向处理线程（HTTP 路径不再就地应答，见 `start_reverse_channel`）。
    pub fn connect_http(
        cfg: &ServerConfig,
        disallowed: &[String],
        taken: &[String],
        sampling: Option<SamplingHandler>,
    ) -> Result<Self, String> {
        let mut post_builder = reqwest::blocking::Client::builder().timeout(CALL_TIMEOUT);
        // 长连接 GET 流专用：**不设总超时**（否则流会被 reqwest 按该超时掐断），只给连接超时。
        let mut stream_builder =
            reqwest::blocking::Client::builder().connect_timeout(HANDSHAKE_TIMEOUT);
        if is_loopback_url(&cfg.url) {
            // 回环一律绕过系统代理：reqwest 在 Windows 上会读系统代理却**不认绕过表**
            // ⇒ 到 127.0.0.1 的本地 MCP server 会被系统代理接管（实测返回 502）。
            // 只对回环关代理 —— 远端服务器仍走系统代理（本机代理环境需要它）。
            post_builder = post_builder.no_proxy();
            stream_builder = stream_builder.no_proxy();
        }
        let post = post_builder
            .build()
            .map_err(|e| format!("建 HTTP client 失败: {e}"))?;
        let stream = stream_builder
            .build()
            .map_err(|e| format!("建流 HTTP client 失败: {e}"))?;
        // 交互式授权只在这里发生（连服务器那一步）—— 走到 handshake 时手上必然已有一份令牌
        let oauth = match cfg.auth {
            AuthMode::Static => None,
            AuthMode::OAuth => Some(acquire_oauth(cfg)?),
        };
        let channel = Arc::new(HttpChannel {
            post,
            stream,
            url: cfg.url.clone(),
            headers: cfg.headers.clone(),
            session: Mutex::new(None),
            oauth: Mutex::new(oauth),
        });
        let mut bridge = Bridge {
            kind: Kind::Http(HttpTransport {
                channel: channel.clone(),
                reverse: None,
            }),
            next_id: 0,
            names: HashMap::new(),
            defs: Vec::new(),
            lunac: false,
            // 远端服务器不声明 roots / elicitation 能力（见 `handshake`），也就不会收到
            // 这两条反向请求 —— 这里留空即可。`sampling` 则**声明**（见文件头能力边界说明）。
            roots: Vec::new(),
            elicit: None,
            sampling,
        };
        bridge
            .handshake(disallowed, taken)
            .map_err(|e| format!("{}: {e}", cfg.name))?;
        // 握手后：把 sampling 钩子移交给反向处理线程（HTTP 路径不再就地在 `read_http_sse` 里
        // 等用户 —— 那会把审批耗时算进这次 `tools/call`）。GET 流线程在 `stream_loop` 里自开，
        // 服务器不支持时它自己判停。
        if let Some(handler) = bridge.sampling.take() {
            let rc = start_reverse_channel(channel, handler, cfg.name.clone());
            if let Kind::Http(h) = &mut bridge.kind {
                h.reverse = Some(rc);
            }
        }
        Ok(bridge)
    }

    /// 两种传输共用的握手：initialize → notifications/initialized → tools/list。
    pub(super) fn handshake(&mut self, disallowed: &[String], taken: &[String]) -> Result<(), String> {
        // 能力声明（A13）：只有宿主那条 stdio 桥支持 `roots/list` / `elicitation/create`
        // 这两条反向请求。远端 HTTP 服务器不声明（它们只经 POST 响应 SSE 流 / GET 独立 SSE
        // 流发 sampling，不发这两条），干脆不声明 —— 免得它们发来一条我们答不上的请求。
        //
        // `sampling` 能力**默认声明**：只要装了处理钩子（现在每一台连上的服务器都装）就声明。
        // 服务端据此知道可以反向请求调模型；真正执行前会走一道**高底线审批卡**（见 `main.rs`）。
        // stdio 走行流就地应答；HTTP 走**反向处理线程**（POST 响应流 / GET 独立流都转发过去，
        // 见 `start_reverse_channel`）。
        let mut caps = serde_json::Map::new();
        if self.lunac {
            caps.insert("roots".into(), json!({ "listChanged": false }));
            caps.insert("elicitation".into(), json!({}));
        }
        if self.sampling.is_some() {
            caps.insert("sampling".into(), json!({}));
        }
        let capabilities = Value::Object(caps);
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": capabilities,
                "clientInfo": { "name": "lunac-agent", "version": "0.2.0" },
            }),
            HANDSHAKE_TIMEOUT,
        )?;
        self.notify("notifications/initialized", json!({}))?;
        let listed = self.request("tools/list", json!({}), HANDSHAKE_TIMEOUT)?;
        self.adopt_tools(listed.get("tools"), disallowed, taken);
        Ok(())
    }

    pub fn defs(&self) -> &[Value] {
        &self.defs
    }

    /// 这条连接是不是宿主那条 Lunac stdio 服务（决定 `lunac/*` 自定义方法往哪发）。
    pub fn is_lunac(&self) -> bool {
        self.lunac
    }

    /// 本连接接进来的工具名里有没有 `name`（用于多服务器路由）。
    pub fn owns(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }

    /// 调用一个 MCP 工具，返回给模型看的文本。
    /// 上游 `isError=true` 时转成 Err —— 调用方会包成 is_error 的 tool_result。
    pub fn call(&mut self, name: &str, input: &Value) -> Result<String, String> {
        self.call_with_timeout(name, input, CALL_TIMEOUT)
    }

    /// M11：同一个调用入口，但允许调用方收紧硬超时（supervisor / ToolGateway 用 30 s）。
    /// 超时路径会杀掉 stdio 子进程（下次由 supervisor 懒重启），HTTP 则断开这次请求。
    pub fn call_with_timeout(
        &mut self,
        name: &str,
        input: &Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let raw = self
            .names
            .get(name)
            .cloned()
            .ok_or_else(|| format!("未知 MCP 工具: {name}"))?;
        let res = self.request(
            "tools/call",
            json!({ "name": raw, "arguments": input }),
            timeout,
        )?;
        self.result_text(&res)
    }

    /// 检索往期会话正文 —— `SessionSearch` 工具的后端（同一个自定义方法通道）。
    ///
    /// `params` 里 `query` / `limit` 必有；`tags` / `date` / `session` / `task`
    /// 是 2026-11-20 新增的图书馆索引收窄条件（宿主不认识的旧版本会忽略它们）。
    pub fn history_search(&mut self, params: &Value) -> Result<String, String> {
        let res = self.request("lunac/history_search", params.clone(), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 读长期记忆（A4）—— 启动 / 按轮注入记忆、复盘 fork 开跑前读一次。
    ///
    /// `scope` 决定读哪一份（`global` / `pet`，见 `tools::MemoryScope`）。空记忆（全新安装）
    /// 时服务端返回 `(long-term memory is empty)`，注入侧据此跳过。
    pub fn memory_read(&mut self, scope: &str) -> Result<String, String> {
        let res = self.request("lunac/memory_read", json!({ "scope": scope }), HANDSHAKE_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 写长期记忆（A4）—— `Remember` 工具的后端。
    ///
    /// `scope` 决定写哪一份（`global` / `pet`）；`skill` 只在 `scope="skill"` 时给出
    /// （§待办 3-28.10 ①：技能级命名空间）；`page` = 可选记忆页（§待办 3-24，形状由
    /// **宿主**唯一定义与校验，这里只透传 —— 不在 agent 侧再抄一份规则）；`replace` =
    /// 整体替换（整理合并时用，带 page 时只替换那一页）；默认按条目追加；
    /// 服务端的去重与上限报错都会以 `isError` 回来 ⇒ 这里变成 `Err`，模型看得见原因，可自行改小重写。
    pub fn memory_write(
        &mut self,
        content: &str,
        replace: bool,
        scope: &str,
        skill: Option<&str>,
        page: Option<&str>,
    ) -> Result<String, String> {
        let mut params = json!({ "content": content, "replace": replace, "scope": scope });
        if let Some(skill) = skill {
            params["skill"] = json!(skill);
        }
        if let Some(page) = page {
            params["page"] = json!(page);
        }
        let res = self.request("lunac/memory_write", params, CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 读桌宠成长笔记（人格地基）—— 桌宠轮注入用。空时服务端返回 `(pet growth notes are empty)`。
    pub fn pet_growth_read(&mut self) -> Result<String, String> {
        let res = self.request("lunac/pet_growth_read", json!({}), HANDSHAKE_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 追加一条桌宠成长笔记（人格地基）—— `PetGrowth` 工具的后端，**只追加**（无 replace）。
    /// 服务端的去重与上限报错都会以 `isError` 回来 ⇒ 这里变 `Err`，模型看得见原因可自行改小。
    pub fn pet_growth_write(&mut self, content: &str) -> Result<String, String> {
        let res = self.request(
            "lunac/pet_growth_write",
            json!({ "content": content }),
            CALL_TIMEOUT,
        )?;
        self.result_text(&res)
    }

    /// 追加一条桌宠人格修订建议（人格地基）—— `PetPersonaSuggest` 工具的后端，**只追加**。
    /// ⚠️ 它**改不了核心人格**：合并只能由用户在界面里「接受」（宿主命令），AI 侧到不了。
    pub fn persona_suggestion_write(&mut self, content: &str) -> Result<String, String> {
        let res = self.request(
            "lunac/persona_suggestion_write",
            json!({ "content": content }),
            CALL_TIMEOUT,
        )?;
        self.result_text(&res)
    }

    /// 资源库来源列表（A5，2026-10-18）—— `ResourceHubSearch` 的后端。
    /// 宿主只回文件层数据；RSP 语义校验在插件侧。
    pub fn resource_hub_sources(&mut self) -> Result<String, String> {
        let res = self.request("lunac/resource_hub_sources", json!({}), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 安装一条资源库来源（A5）—— `SourceInstall` 的后端。
    /// `force` = 覆盖同 id 的已有来源；用户审批在 agent 侧先过。
    pub fn resource_hub_install(&mut self, source: &Value, force: bool) -> Result<String, String> {
        let res = self.request(
            "lunac/resource_hub_install",
            json!({ "source": source, "force": force }),
            CALL_TIMEOUT,
        )?;
        self.result_text(&res)
    }

    /// 插件存储（CMD-052B）—— `PluginStorage` 的后端，转发到宿主的 `lunac/plugin_storage`。
    ///
    /// **参数原样透传**（`action` / `plugin_id` / `key` / `value`）：白名单、配额、原子写
    /// 全在宿主 `plugin_kv` 一侧，agent 侧再抄一份只会漂移。
    pub fn plugin_storage(&mut self, params: &Value) -> Result<String, String> {
        let res = self.request("lunac/plugin_storage", params.clone(), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 插件工具链（CMD-052B）—— `PluginToolchain` 的后端，转发到 `lunac/plugin_toolchain`。
    ///
    /// 授权判据 / 进程组 / 审计都在宿主（`plugin_toolchain.rs`）：这里只是一段通道。
    pub fn plugin_toolchain(&mut self, params: &Value) -> Result<String, String> {
        let res = self.request("lunac/plugin_toolchain", params.clone(), CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 桌宠模型数据（CMD-061）—— `PetModelConfig` 的后端，转发到宿主的
    /// `lunac/pet_model_data`。
    ///
    /// 「当前模型目录」只有宿主知道（配置在 `<exe 根>/plugin-data/pet/`），agent 侧连
    /// 路径都算不出来，所以这条路**必须**过桥，不像 `PetControl` 那样只在前端生效。
    pub fn pet_model_data(&mut self, params: Value) -> Result<String, String> {
        let res = self.request("lunac/pet_model_data", params, CALL_TIMEOUT)?;
        self.result_text(&res)
    }

    /// 列出 MCP resources（A3）—— `ListMcpResourcesTool` 的后端。
    ///
    /// 规范回包是 `{resources:[{uri,name,mimeType}]}`，**与 `tools/call` 的 `content`
    /// 形状不同**，所以不能走 `result_text`。这里在客户端把它渲染成一张紧凑的表：
    /// 模型读表比读 JSON 省 token，且 uri 原样给出（`resources/read` 要拿它当参数）。
    pub fn list_resources(&mut self) -> Result<String, String> {
        let res = self.request("resources/list", json!({}), HANDSHAKE_TIMEOUT)?;
        let Some(list) = res.get("resources").and_then(Value::as_array) else {
            return Err("MCP resources/list 回包缺少 resources 数组".into());
        };
        if list.is_empty() {
            return Ok("No MCP resource is available: the user has no custom tool definition \
                       file (`tools\\*.json`) yet."
                .into());
        }
        let mut out = format!("MCP resources ({}):\n", list.len());
        for r in list {
            out.push_str(&format!(
                "- {}  {}  {}\n",
                r.get("name").and_then(Value::as_str).unwrap_or("(unnamed)"),
                r.get("uri").and_then(Value::as_str).unwrap_or("(no uri)"),
                r.get("mimeType").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        out.push_str("\nPass one of these URIs to ReadMcpResourceTool to see the file.\n");
        Ok(out)
    }

    /// 读一个 MCP resource（A3）—— `ReadMcpResourceTool` 的后端。
    ///
    /// 回包形状是 `{contents:[{uri,mimeType,text|blob}]}`（同样不是 `content`）。
    /// `blob`（二进制）只报大小**不渲染 base64** —— 那种内容进上下文既没用又极贵。
    pub fn read_resource(&mut self, uri: &str) -> Result<String, String> {
        let res = self.request("resources/read", json!({ "uri": uri }), CALL_TIMEOUT)?;
        let Some(items) = res.get("contents").and_then(Value::as_array) else {
            return Err("MCP resources/read 回包缺少 contents 数组".into());
        };
        if items.is_empty() {
            return Err(format!("resource {uri} 没有任何内容"));
        }
        let mut out = String::new();
        for c in items {
            out.push_str(&format!(
                "Resource: {}\n",
                c.get("uri").and_then(Value::as_str).unwrap_or(uri)
            ));
            if let Some(m) = c.get("mimeType").and_then(Value::as_str) {
                if !m.is_empty() {
                    out.push_str(&format!("MIME: {m}\n"));
                }
            }
            out.push_str("---\n");
            if let Some(t) = c.get("text").and_then(Value::as_str) {
                out.push_str(t);
                out.push('\n');
            } else if let Some(b) = c.get("blob").and_then(Value::as_str) {
                out.push_str(&format!(
                    "(binary resource: {} base64 chars, not rendered)\n",
                    b.len()
                ));
            } else {
                out.push_str("(empty)\n");
            }
        }
        Ok(out)
    }

    /// 列出 MCP prompts（A13）—— `ListMcpPromptsTool` 的后端。
    ///
    /// 回包 `{prompts:[{name,description}]}`，形状与 resources 不同，同样渲染成紧凑表：
    /// `name` 原样给出（`prompts/get` 要拿它当参数）。
    pub fn list_prompts(&mut self) -> Result<String, String> {
        let res = self.request("prompts/list", json!({}), HANDSHAKE_TIMEOUT)?;
        let Some(list) = res.get("prompts").and_then(Value::as_array) else {
            return Err("MCP prompts/list 回包缺少 prompts 数组".into());
        };
        if list.is_empty() {
            return Ok("No MCP prompt is available: the user has no prompt template \
                       (`prompts\\*.md`) yet."
                .into());
        }
        let mut out = format!("MCP prompts ({}):\n", list.len());
        for p in list {
            out.push_str(&format!(
                "- {}  {}\n",
                p.get("name").and_then(Value::as_str).unwrap_or("(unnamed)"),
                p.get("description").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        out.push_str("\nPass one of these names to GetMcpPromptTool to render it.\n");
        Ok(out)
    }

    /// 取一个 MCP prompt（A13）—— `GetMcpPromptTool` 的后端。
    ///
    /// 回包 `{description, messages:[{role,content:{type:"text",text:…}}]}`：服务端已经
    /// 把 `{{key}}` 模板按 `arguments` 填好，这里只要把各条文本拼给模型即可。
    pub fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<String, String> {
        let res = self.request(
            "prompts/get",
            json!({ "name": name, "arguments": arguments }),
            CALL_TIMEOUT,
        )?;
        let Some(msgs) = res.get("messages").and_then(Value::as_array) else {
            return Err("MCP prompts/get 回包缺少 messages 数组".into());
        };
        let mut out = String::new();
        if let Some(d) = res.get("description").and_then(Value::as_str) {
            if !d.is_empty() {
                out.push_str(&format!("Prompt: {d}\n---\n"));
            }
        }
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            out.push_str(&format!("[{role}]\n"));
            out.push_str(&content_text(m.get("content")));
            out.push('\n');
        }
        Ok(out)
    }

    /// 解析 `{content:[{type:"text",…}], isError}` 形态的回包。
    /// `tools/call` 与上面两个自定义方法共用它 —— 两边的回包形状是刻意做成一样的。
    pub(super) fn result_text(&self, res: &Value) -> Result<String, String> {
        let text = content_text(res.get("content"));
        if res.get("isError").and_then(Value::as_bool).unwrap_or(false) {
            Err(text)
        } else {
            Ok(text)
        }
    }

    /// 把 `tools/list` 的结果转成请求体的工具 schema。
    ///
    /// **按工具名排序后再入列**：`read_dir` 的返回顺序不保证稳定，而 tools
    /// 数组是请求前缀的一部分 —— 顺序一变，端点侧的前缀缓存整段失效。
    ///
    /// `taken` = **别的连接**已经占用的名字（多服务器时由 `McpSet` 逐台累积传进来）；
    /// 不传就会两台服务器各挑出同一个 `mcp__search`，合并后互相覆盖。
    pub(super) fn adopt_tools(&mut self, tools: Option<&Value>, disallowed: &[String], taken: &[String]) {
        let Some(list) = tools.and_then(Value::as_array) else {
            return;
        };
        let mut accepted: Vec<(String, String, Value)> = Vec::new();
        // 已占用的名字（含本批已接受的）—— 名字在循环结束后才写回 self，
        // 所以这里得自己维护一份，否则重名工具会撞车；起步先带上别的连接占用的。
        let mut used: Vec<String> = taken.to_vec();
        used.extend(self.names.keys().cloned());
        for tool in list.iter().take(MAX_TOOLS_PER_SERVER) {
            let Some(raw) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let name = unique_name(&used, raw);
            // 黑名单按原名或带前缀名任一命中即不接入
            if disallowed.iter().any(|d| d == raw || d == &name) {
                elog!("[agent] MCP 工具 {name} 已被 --disallowedTools 禁用");
                continue;
            }
            used.push(name.clone());
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let schema = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            accepted.push((
                name.clone(),
                raw.to_string(),
                json!({ "name": name, "description": description, "input_schema": schema }),
            ));
        }
        if list.len() > MAX_TOOLS_PER_SERVER {
            elog!(
                "[agent] MCP 服务器给了 {} 个工具，只接入前 {MAX_TOOLS_PER_SERVER} 个",
                list.len()
            );
        }
        accepted.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, raw, def) in accepted {
            self.names.insert(name, raw);
            self.defs.push(def);
        }
    }

    pub(super) fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let body = json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        });
        // HTTP 与 stdio 的收发形态完全不同，先分流再借字段（避免同时可变借用 self.kind）。
        if matches!(self.kind, Kind::Http(_)) {
            return self.request_http(method, id, &body, timeout);
        }
        let Kind::Stdio { child, stdin, rx, .. } = &mut self.kind else {
            unreachable!("上面已判过 Http")
        };
        write_line(stdin, &body)?;
        loop {
            match rx.recv_timeout(timeout) {
                Ok(msg) => {
                    // 服务端**反向请求**（A13）：带 `method`（且带 `id`）的不是我们的响应，
                    // 而是服务端主动发来的 —— `roots/list` / `elicitation/create`。
                    // 就地应答后继续等，**不能丢**（丢了 elicitation 会让工具卡死到超时）。
                    if let Some(m) = msg.get("method").and_then(Value::as_str) {
                        if let Some(rid) = msg.get("id").cloned() {
                            let reply = answer_server_request(
                                m,
                                rid,
                                msg.get("params"),
                                &self.roots,
                                &mut self.elicit,
                                &mut self.sampling,
                            );
                            write_line(stdin, &reply)?;
                        }
                        // 无 id 的是通知，按规范丢弃
                        continue;
                    }
                    // 只认自己的 id
                    if msg.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    return unwrap_result(method, &msg);
                }
                Err(RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    return Err(format!("MCP {method} 超时（{}s）", timeout.as_secs()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("MCP 连接已关闭（{method}）"))
                }
            }
        }
    }

    /// 本桥的 HTTP 传输句柄（stdio 桥调用即报错）。
    pub(super) fn http_channel(&self) -> Result<Arc<HttpChannel>, String> {
        match &self.kind {
            Kind::Http(h) => Ok(h.channel.clone()),
            Kind::Stdio { .. } => Err("不是 HTTP 传输".into()),
        }
    }

    /// 把一条**服务端反向请求**转发给反向处理线程（不在这里等待 —— 见 `start_reverse_channel`）。
    ///
    /// 主线程的请求-响应路径（`read_http_sse`）与 GET 流线程都经这里投递；真正执行（审批卡 +
    /// 模型 + 回 POST）在处理线程上，因此「用户在卡上耗多久」与任何一次 `tools/call` 无关。
    pub(super) fn forward_reverse(&self, method: &str, id: Value, params: Option<&Value>) {
        let Kind::Http(h) = &self.kind else {
            return;
        };
        let Some(rc) = &h.reverse else {
            // 没装反向通道（未声明 sampling / 开流那一组没起来）时理论上收不到服务端请求；
            // 真收到就记一行（不静默吞掉），但不阻塞本路径。
            elog!("[agent] MCP：收到服务端请求 {method} 但没有反向通道，已忽略");
            return;
        };
        let _ = rc.tx.send(ReverseJob {
            method: method.to_string(),
            id,
            params: params.cloned(),
        });
    }

    /// Streamable HTTP 的一次请求：POST 出去，回包可能是 `application/json`（一条消息），
    /// 也可能是 `text/event-stream`（SSE 流）。SSE 流里服务器可以夹带**服务端→客户端**请求
    /// （如 `sampling/createMessage`）—— 由 [`Self::dispatch_http_event`] **转发**给反向处理
    /// 线程（不在本路径等待），随后继续读到我们那条 id。见 [`Self::read_http_sse`]。
    pub(super) fn request_http(
        &mut self,
        method: &str,
        id: u64,
        body: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let channel = self.http_channel()?;
        let resp = channel.post_start(body, Some(timeout))?;
        // 会话头先记下（可能正是这一条回包新给的）
        channel.remember_session(&resp);
        let status = resp.status();
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !status.is_success() {
            // 截断响应体：别把一整页 HTML 灌进日志与错误文本
            let text = resp.text().unwrap_or_default();
            let snip: String = text.chars().take(200).collect();
            return Err(format!("HTTP {} {}", status.as_u16(), snip.trim()));
        }
        if ctype.contains("text/event-stream") {
            return self.read_http_sse(resp, method, id);
        }
        let text = resp.text().map_err(|e| format!("读回包失败: {e}"))?;
        if text.trim().is_empty() {
            return Err(format!("MCP {method} 没有返回结果（服务器只回了 202 / 空 body）"));
        }
        let msg: Value =
            serde_json::from_str(&text).map_err(|e| format!("回包不是合法 JSON（{e}）"))?;
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            // JSON 回包里没有我们那条响应（服务器发的是别的消息）
            return Err(format!("MCP {method} 的回包里没有 id={id} 的响应"));
        }
        unwrap_result(method, &msg)
    }

    /// 增量读一条 **SSE**（`text/event-stream`）回包，读到我们那条 id 的响应即返回。
    ///
    /// 途中遇到**服务端反向请求**就**转发**给反向处理线程（见 [`Self::dispatch_http_event`]），
    /// 本路径不等待 —— 于是审批耗时不计入这次调用。心跳（注释行 / 空行）由 `SseDecoder` 忽略。
    pub(super) fn read_http_sse(
        &mut self,
        resp: reqwest::blocking::Response,
        method: &str,
        id: u64,
    ) -> Result<Value, String> {
        let mut reader = BufReader::new(resp);
        let mut dec = SseDecoder::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("读 SSE 失败: {e}"))?;
            // 空行 = 一个事件结束；流结束（n == 0）时也要把残留事件收尾
            let event = if n == 0 {
                dec.finish()
            } else {
                dec.feed_line(&line)
            };
            if let Some(msg) = event {
                if let Some(v) = self.dispatch_http_event(&msg, method, id)? {
                    return Ok(v);
                }
            }
            if n == 0 {
                return Err(format!("MCP {method} 的 SSE 流已结束，未收到 id={id} 的响应"));
            }
        }
    }

    /// 处理一条 SSE 事件：服务端反向请求**转发**给处理线程；命中我们的 id 返回其结果；其余忽略。
    pub(super) fn dispatch_http_event(
        &mut self,
        msg: &Value,
        method: &str,
        id: u64,
    ) -> Result<Option<Value>, String> {
        if let Some(m) = msg.get("method").and_then(Value::as_str) {
            // 服务端反向请求：转发（**不在本路径等待**，见 forward_reverse）
            if let Some(rid) = msg.get("id").cloned() {
                self.forward_reverse(m, rid, msg.get("params"));
            }
            // 无 id 的是通知，按规范丢弃
            return Ok(None);
        }
        if msg.get("id").and_then(Value::as_u64) == Some(id) {
            return Ok(Some(unwrap_result(method, msg)?));
        }
        Ok(None)
    }

    /// 一次 POST 并缓冲读回包。返回 `(响应消息, 服务器新给的 session id)`。
    /// `timeout = None` 时用 client 自带的超时（通知那条路）。
    ///
    /// 用于**不需要**增量反向读取的 POST（通知）；请求-响应主路径走 [`Self::request_http`]。
    pub(super) fn http_post(
        &mut self,
        body: &Value,
        timeout: Option<Duration>,
    ) -> Result<(Option<Value>, Option<String>), String> {
        let resp = self.http_channel()?.post_start(body, timeout)?;
        read_http_response(resp)
    }

    pub(super) fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let body = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        if matches!(self.kind, Kind::Http(_)) {
            // 通知没有 id，服务器按规范回 202；拿不到 body 是**正常**的，不报错。
            self.http_post(&body, Some(HANDSHAKE_TIMEOUT))?;
            return Ok(());
        }
        let Kind::Stdio { stdin, .. } = &mut self.kind else {
            unreachable!()
        };
        write_line(stdin, &body)
    }
}
