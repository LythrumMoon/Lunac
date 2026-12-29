// core-agent/src/mcp/set.rs
// `McpSet`：宿主 stdio 桥 + N 台远端服务器的集合视图（有没有工具 / 调哪个工具），内部按工具名路由。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::time::{Duration};

use serde_json::{Value};

use super::*;


// ── 多连接集合（宿主 stdio 桥 + N 台远端服务器）──────────────────────

/// 上层只认这一个东西：有没有工具、调哪个工具。
pub struct McpSet {
    pub(super) bridges: Vec<Bridge>,
}

impl McpSet {
    /// 连宿主那条 stdio 桥（`spec` 为 `None` 则跳过）+ 配置里的每台远端服务器。
    /// **逐台尽力而为**：任何一台连不上都只记一行，其余照常。
    ///
    /// `roots` / `elicit`（A13）只交给**宿主那条 stdio 桥** —— 服务端要用它们准备 shell
    /// handler 的 cwd 与 elicitation 弹卡。远端 HTTP 服务器用不上（也不声明这两项能力）。
    /// `sampling`（`sampling` 工厂，**默认开**）对**每一台**服务器都构造一份钩子并声明该能力；
    /// 工厂的第二个入参 = `via_http`（stdio 传 `false`、HTTP 传 `true`），供审批卡区分
    /// 「常规卡 / 反向警告卡」—— 见 [`SamplingFactoryFn`] 与文件头「反向通道」。
    pub fn connect(
        spec: Option<&str>,
        servers: &[ServerConfig],
        disallowed: &[String],
        roots: Vec<String>,
        elicit: Option<ElicitHandler>,
        sampling: SamplingFactoryFn,
    ) -> McpSet {
        let mut bridges: Vec<Bridge> = Vec::new();
        let mut taken: Vec<String> = Vec::new();
        if let Some(spec) = spec {
            let s = sampling(SAMPLING_HOST_LABEL, false);
            match Bridge::connect_stdio(spec, disallowed, &taken, roots, elicit, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    bridges.push(b);
                }
                Err(e) => elog!("[agent] MCP 桥未接通（继续用内置工具）: {e}"),
            }
        }
        for cfg in servers {
            let s = sampling(&cfg.name, true);
            match Bridge::connect_http(cfg, disallowed, &taken, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    elog!(
                        "[agent] MCP 远端服务器 {} 已接通（工具 {} 个）",
                        cfg.name,
                        b.defs().len()
                    );
                    bridges.push(b);
                }
                Err(e) => elog!("[agent] MCP 远端服务器 {e} 未接通（跳过）"),
            }
        }
        McpSet { bridges }
    }

    /// 空集合（启动时一条连接都没成时的形态；`add_project` 可以在它上面增量挂）。
    pub fn empty() -> Self {
        McpSet {
            bridges: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bridges.is_empty()
    }

    /// 连上**项目** `.mcp.json` 的服务器，返回**新接进来的工具定义**（调用方 append 进工具池）。
    ///
    /// 与 [`Self::connect`] 分开的理由见 q3 第 3 步：项目服务器要先过**信任门**，而信任
    /// 询问要在 stdin 就绪之后才发得出去（启动时发没人回）⇒ 这一步推迟到**首次查询前**。
    /// 逐台尽力而为，单台失败只记一行、不影响其余（与 `connect` 同一条纪律）。
    pub fn add_project(
        &mut self,
        servers: &ProjectServers,
        disallowed: &[String],
        sampling: SamplingFactoryFn,
    ) -> Vec<Value> {
        // 跨服务器去重的「已占用工具名」从**现有连接**起算 —— 项目工具与宿主工具重名时，
        // 宿主那份在前、优先（与 `connect` 里 stdio 桥在前同理）。
        let mut taken: Vec<String> = self.bridges.iter().flat_map(|b| b.names.keys().cloned()).collect();
        let mut added: Vec<Value> = Vec::new();
        for cfg in &servers.stdio {
            let s = sampling(&cfg.name, false);
            match Bridge::connect_stdio_server(cfg, disallowed, &taken, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    elog!(
                        "[agent] 项目 MCP（stdio）{} 已接通（工具 {} 个）",
                        cfg.name,
                        b.defs().len()
                    );
                    added.extend(b.defs().iter().cloned());
                    self.bridges.push(b);
                }
                Err(e) => elog!("[agent] 项目 MCP（stdio）{e} 未接通（跳过）"),
            }
        }
        for cfg in &servers.http {
            let s = sampling(&cfg.name, true);
            match Bridge::connect_http(cfg, disallowed, &taken, s) {
                Ok(b) => {
                    taken.extend(b.names.keys().cloned());
                    elog!(
                        "[agent] 项目 MCP（http）{} 已接通（工具 {} 个）",
                        cfg.name,
                        b.defs().len()
                    );
                    added.extend(b.defs().iter().cloned());
                    self.bridges.push(b);
                }
                Err(e) => elog!("[agent] 项目 MCP（http）{e} 未接通（跳过）"),
            }
        }
        added
    }

    /// 有没有连上**宿主那条 stdio 桥**。`lunac/*` 自定义方法与 `tools\*.json` 的用户工具
    /// 都只在它那边 —— 「`Remember` 该不该注册 / 索引该不该注入」必须看这个，而不是
    /// 「集合空不空」（只配了远端服务器时集合非空，但那些方法必然失败）。
    pub fn has_lunac(&self) -> bool {
        self.bridges.iter().any(|b| b.is_lunac())
    }

    /// 全部连接的工具定义（按连接顺序拼接，**连接顺序是稳定的**：stdio 在前，
    /// 远端按配置里的先后）。顺序即前缀 —— 别在渲染时再排序，那会与已发出的缓存对不上。
    pub fn defs(&self) -> Vec<Value> {
        self.bridges.iter().flat_map(|b| b.defs().iter().cloned()).collect()
    }

    /// M11：紧凑目录（一行一件）。按名字排序保证跨机器可复现。
    pub fn catalog(&self) -> McpCatalog {
        let catalog = McpCatalog::from_defs(&self.defs());
        record_catalog(
            catalog.len() as u64,
            catalog.schema_tokens_saved(),
        );
        catalog
    }

    /// M11：`ToolGateway(op="help", tool="mcp" | "mcp:<name>")` 的后端。
    /// `"mcp"` 回紧凑目录；具体名字回完整 JSON Schema。命中不到返回 `None`。
    pub fn gateway_help(&self, target: &str) -> Option<String> {
        let catalog = self.catalog();
        let help = catalog.help_text(target);
        if help.is_some() && !target.trim().eq_ignore_ascii_case("mcp") {
            record_hydrated();
        }
        help
    }

    /// M11：`ToolGateway(op="call", tool="mcp:<name>", args)` 的后端。
    /// 30 s 硬超时 + 超时计数；与直接调用共用同一条桥。
    pub fn gateway_call(&mut self, target: &str, args: &Value) -> Result<String, String> {
        let def_name = resolve_def_name(target);
        let result = self.call_with_timeout(&def_name, args, SUPERVISOR_CALL_TIMEOUT);
        match &result {
            Ok(_) => record_hydrated(),
            Err(error) if is_timeout_error(error) => record_call_timeout(),
            Err(_) => {}
        }
        result
    }

    /// 调用一个工具：按名字路由到拥有它的那条连接。**M11 起 30 s 硬上限**。
    pub fn call(&mut self, name: &str, input: &Value) -> Result<String, String> {
        self.call_with_timeout(name, input, SUPERVISOR_CALL_TIMEOUT)
    }

    /// 与 [`Self::call`] 相同，但允许调用方收紧超时（supervisor / 测试用）。
    pub fn call_with_timeout(
        &mut self,
        name: &str,
        input: &Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let Some(b) = self.bridges.iter_mut().find(|b| b.owns(name)) else {
            return Err(format!("未知 MCP 工具: {name}"));
        };
        let result = b.call_with_timeout(name, input, timeout);
        if let Err(error) = &result {
            if is_timeout_error(error) {
                record_call_timeout();
            }
        }
        result
    }

    /// `lunac/*` 自定义方法只在宿主那条 stdio 桥上 —— 远端服务器没有它们。
    pub(super) fn lunac(&mut self) -> Result<&mut Bridge, String> {
        self.bridges
            .iter_mut()
            .find(|b| b.is_lunac())
            .ok_or_else(|| "MCP bridge is not connected".to_string())
    }

    pub fn history_search(&mut self, params: &Value) -> Result<String, String> {
        self.lunac()?.history_search(params)
    }

    pub fn memory_read(&mut self, scope: &str) -> Result<String, String> {
        self.lunac()?.memory_read(scope)
    }

    pub fn memory_write(
        &mut self,
        content: &str,
        replace: bool,
        scope: &str,
        skill: Option<&str>,
        page: Option<&str>,
    ) -> Result<String, String> {
        self.lunac()?.memory_write(content, replace, scope, skill, page)
    }

    pub fn pet_growth_read(&mut self) -> Result<String, String> {
        self.lunac()?.pet_growth_read()
    }

    pub fn pet_growth_write(&mut self, content: &str) -> Result<String, String> {
        self.lunac()?.pet_growth_write(content)
    }

    pub fn persona_suggestion_write(&mut self, content: &str) -> Result<String, String> {
        self.lunac()?.persona_suggestion_write(content)
    }

    pub fn resource_hub_sources(&mut self) -> Result<String, String> {
        self.lunac()?.resource_hub_sources()
    }

    pub fn resource_hub_install(&mut self, source: &Value, force: bool) -> Result<String, String> {
        self.lunac()?.resource_hub_install(source, force)
    }

    /// 插件存储（CMD-052B）：`lunac/*` 自定义方法只在宿主那条桥上。
    pub fn plugin_storage(&mut self, params: &Value) -> Result<String, String> {
        self.lunac()?.plugin_storage(params)
    }

    /// 插件工具链（CMD-052B）：同 [`McpSet::plugin_storage`]，只在宿主桥上。
    pub fn plugin_toolchain(&mut self, params: &Value) -> Result<String, String> {
        self.lunac()?.plugin_toolchain(params)
    }

    /// 桌宠模型数据（CMD-061）：同 [`McpSet::plugin_storage`]，只在宿主桥上。
    pub fn pet_model_data(&mut self, params: Value) -> Result<String, String> {
        self.lunac()?.pet_model_data(params)
    }

    /// resources 读侧走**宿主那条桥**：用户工具定义（`tools\*.json`）在那边，
    /// 远端服务器的 resources 今天不列给模型（`ReadMcpResourceTool` 是围绕
    /// 「用户自己的工具清单」设计的）。
    pub fn list_resources(&mut self) -> Result<String, String> {
        self.lunac()?.list_resources()
    }

    pub fn read_resource(&mut self, uri: &str) -> Result<String, String> {
        self.lunac()?.read_resource(uri)
    }

    /// prompts 读侧同样走**宿主那条桥**（模板在 `<exe 根>\prompts\*.md`，只有它那边有）。
    pub fn list_prompts(&mut self) -> Result<String, String> {
        self.lunac()?.list_prompts()
    }

    pub fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<String, String> {
        self.lunac()?.get_prompt(name, arguments)
    }
}

/// `mcp__<清洗后的原名>`，重名追加 `_2`。
/// 前缀必须稳定（前端「始终允许」白名单按完整名字记），清洗规则改动等于废掉用户白名单。
pub(super) fn unique_name(taken: &[String], raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(MAX_RAW_NAME)
        .collect();
    let mut name = format!("{PREFIX}{cleaned}");
    let mut n = 2;
    while taken.iter().any(|t| t == &name) {
        name = format!("{PREFIX}{cleaned}_{n}");
        n += 1;
    }
    if cleaned != raw {
        elog!("[agent] MCP 工具名 {raw} → {name}（含非法字符或超长）");
    }
    name
}

/// MCP 的 `content` 是 block 数组（`[{type:"text",text:"…"}]`），
/// 非文本块（image 等）退化成 JSON 文本，至少让模型看得见有东西。
pub(super) fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| {
                b.get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| b.to_string())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}
