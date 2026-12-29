// core-agent/src/mcp/catalog.rs
// M11 冻结前缀目录：`GATEWAY_PREFIX` 命名空间、`McpCatalog` 紧凑目录 / `help` 还原、token 估算与 `mcp:` → `mcp__` 归一。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use serde_json::{json, Value};

use super::*;


// ── M11：冻结前缀懒加载目录 + MCP Supervisor ───────────────────────
//
// 两道硬约束（roadmap §11.2）：
//   ① **顶层 `tools` 数组冻结**：外部 MCP 工具只以「一行目录」出现在
//      `ToolGateway(op="help", tool="mcp")` 的 tool_result 里，完整 JSON Schema
//      与调用结果都落在对话尾部，绝不改写请求前缀；
//   ② **单服务器故障隔离**：懒启动 / 空闲休眠 / 指数退避重启 / 并发信号量 /
//      30 s 硬超时，任何一台崩溃都不能拖死主会话。

/// ToolGateway 里 MCP 工具的命名空间（`mcp:<去前缀的工具名>`）。
pub const GATEWAY_PREFIX: &str = "mcp:";

/// 字符数 ÷ 4 的确定性 token 估算（与 `lib.rs` 固定前缀自检同一口径）。
pub(super) fn estimate_tokens(text: &str) -> u64 {
    ((text.chars().count() as u64) + 3) / 4
}

/// 一条紧凑目录条目：完整 schema 只在 `help` 命中时才出现。
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    /// ToolGateway 里的名字（`mcp:<去前缀原名>`）。
    pub gateway_name: String,
    /// 桥内部真实名字（`mcp__<原名>`，调用时用）。
    pub def_name: String,
    pub description: String,
    pub schema: Value,
}

/// 外部 MCP 工具的紧凑目录。**顶层 tools 数组不包含任何一项**。
#[derive(Debug, Clone, Default)]
pub struct McpCatalog {
    pub(super) entries: Vec<CatalogEntry>,
}

impl McpCatalog {
    pub fn from_defs(defs: &[Value]) -> Self {
        let mut entries: Vec<CatalogEntry> = defs
            .iter()
            .filter_map(|def| {
                let def_name = def.get("name").and_then(Value::as_str)?.to_string();
                let bare = def_name.strip_prefix(PREFIX).unwrap_or(&def_name);
                let description = def
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace(['\r', '\n'], " ");
                let description = crate::log::truncate_chars(description.trim(), 160);
                let schema = def
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(CatalogEntry {
                    gateway_name: format!("{GATEWAY_PREFIX}{bare}"),
                    def_name,
                    description,
                    schema,
                })
            })
            .collect();
        entries.sort_by(|a, b| a.gateway_name.cmp(&b.gateway_name));
        Self { entries }
    }

    pub fn from_set(set: &McpSet) -> Self {
        Self::from_defs(&set.defs())
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 一行一件（模型可见的紧凑目录正文）。
    pub fn catalog_text(&self) -> String {
        let mut out = format!(
            "MCP catalog ({} tool(s)). Read a full schema with ToolGateway(op=\"help\", \
             tool=\"mcp:<name>\"), then run it with ToolGateway(op=\"call\", tool=\"mcp:<name>\", \
             args={{...}}).\n",
            self.entries.len()
        );
        for entry in &self.entries {
            let name = entry
                .gateway_name
                .strip_prefix(GATEWAY_PREFIX)
                .unwrap_or(&entry.gateway_name);
            out.push_str(&format!("- {}: {}\n", name, entry.description));
        }
        out
    }

    /// 解析 `mcp:<name>` / 裸 `mcp__<name>` / 去前缀名字。
    pub fn resolve(&self, target: &str) -> Option<&CatalogEntry> {
        let trimmed = target.trim();
        let normalized = normalize_gateway_name(trimmed);
        self.entries.iter().find(|entry| {
            entry.gateway_name == normalized
                || entry.def_name == trimmed
                || entry.gateway_name == trimmed
        })
    }

    /// `help` 的返回：完整 JSON Schema（模型据此构造 args）。
    pub fn help_text(&self, target: &str) -> Option<String> {
        let trimmed = target.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("mcp") || trimmed == GATEWAY_PREFIX {
            return Some(self.catalog_text());
        }
        let entry = self.resolve(trimmed)?;
        Some(format!(
            "Tool: {}\nServer tool: {}\nDescription: {}\nInput schema (JSON):\n{}",
            entry.gateway_name,
            entry.def_name,
            if entry.description.is_empty() {
                "(none)"
            } else {
                &entry.description
            },
            serde_json::to_string_pretty(&entry.schema).unwrap_or_else(|_| entry.schema.to_string())
        ))
    }

    /// 全量注入（每件工具都带完整 schema）的估算 token。
    pub fn full_schema_tokens(&self) -> u64 {
        self.entries
            .iter()
            .map(|entry| {
                estimate_tokens(
                    &json!({
                        "name": entry.def_name,
                        "description": entry.description,
                        "input_schema": entry.schema,
                    })
                    .to_string(),
                )
            })
            .sum()
    }

    /// 紧凑目录的估算 token。
    pub fn catalog_tokens(&self) -> u64 {
        estimate_tokens(&self.catalog_text())
    }

    pub fn schema_tokens_saved(&self) -> u64 {
        self.full_schema_tokens()
            .saturating_sub(self.catalog_tokens())
    }

    /// 省下的比例（0–1000‰）；测试门禁要求 ≥ 600。
    pub fn reduction_permille(&self) -> u64 {
        let full = self.full_schema_tokens();
        if full == 0 {
            return 0;
        }
        self.schema_tokens_saved().saturating_mul(1000) / full
    }
}

pub(super) fn normalize_gateway_name(target: &str) -> String {
    let bare = target
        .trim()
        .strip_prefix(GATEWAY_PREFIX)
        .unwrap_or(target.trim())
        .strip_prefix(PREFIX)
        .unwrap_or(target.trim().strip_prefix(GATEWAY_PREFIX).unwrap_or(target.trim()));
    format!("{GATEWAY_PREFIX}{bare}")
}

/// ToolGateway 目标 → 桥内部工具名。
pub fn resolve_def_name(target: &str) -> String {
    let trimmed = target.trim();
    let bare = trimmed
        .strip_prefix(GATEWAY_PREFIX)
        .unwrap_or(trimmed)
        .strip_prefix(PREFIX)
        .unwrap_or(trimmed.strip_prefix(GATEWAY_PREFIX).unwrap_or(trimmed));
    format!("{PREFIX}{bare}")
}
