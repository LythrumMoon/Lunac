// core-agent/src/mcp/metrics.rs
// M11 观测快照：`McpMetrics` 计数、`state\mcp-metrics.json` 落盘、`record_*` 入口（daemon 的 `/api/core/mcp/metrics` 读同一份）。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::sync::atomic::{Ordering};

use serde_json::{json, Value};

/// 快照文件名（daemon 的 `GET /api/core/mcp/metrics` 读它）。
pub(super) const MCP_METRICS_FILE: &str = "mcp-metrics.json";

/// 与 `lunac_core::mcp_bridge::McpMetrics` 同名的跨进程线上契约。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpMetrics {
    pub mcp_total_tools: u64,
    pub mcp_hydrated_tools: u64,
    pub mcp_schema_tokens_saved: u64,
    pub mcp_server_restart_count: u64,
    pub mcp_call_timeout_count: u64,
}

pub(super) static MCP_TOTAL_TOOLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) static MCP_HYDRATED_TOOLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) static MCP_SCHEMA_TOKENS_SAVED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(super) static MCP_SERVER_RESTART_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(super) static MCP_CALL_TIMEOUT_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub fn metrics() -> McpMetrics {
    McpMetrics {
        mcp_total_tools: MCP_TOTAL_TOOLS.load(Ordering::Relaxed),
        mcp_hydrated_tools: MCP_HYDRATED_TOOLS.load(Ordering::Relaxed),
        mcp_schema_tokens_saved: MCP_SCHEMA_TOKENS_SAVED.load(Ordering::Relaxed),
        mcp_server_restart_count: MCP_SERVER_RESTART_COUNT.load(Ordering::Relaxed),
        mcp_call_timeout_count: MCP_CALL_TIMEOUT_COUNT.load(Ordering::Relaxed),
    }
}

pub fn metrics_json() -> Value {
    serde_json::to_value(metrics()).unwrap_or_else(|_| json!({}))
}

/// 把快照写到 `<root>/state/mcp-metrics.json`（daemon 路由读同一份）。
/// 写失败只忽略 —— 探针是观测，不该反过来影响工具调用。
pub fn persist_metrics() {
    let Some(root) = crate::install_root_dir() else {
        return;
    };
    let path = root.join("state").join(MCP_METRICS_FILE);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&metrics()) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn record_catalog(total_tools: u64, tokens_saved: u64) {
    MCP_TOTAL_TOOLS.store(total_tools, Ordering::Relaxed);
    MCP_SCHEMA_TOKENS_SAVED.store(tokens_saved, Ordering::Relaxed);
    persist_metrics();
}

pub fn record_hydrated() {
    MCP_HYDRATED_TOOLS.fetch_add(1, Ordering::Relaxed);
    persist_metrics();
}

pub fn record_restart() {
    MCP_SERVER_RESTART_COUNT.fetch_add(1, Ordering::Relaxed);
    persist_metrics();
}

pub fn record_call_timeout() {
    MCP_CALL_TIMEOUT_COUNT.fetch_add(1, Ordering::Relaxed);
    persist_metrics();
}
