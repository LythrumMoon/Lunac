// core-agent/src/tools/mod.rs
// 内置工具：Read / Write / Edit / NotebookEdit / Cmd / PowerShell / Glob / Grep / WebSearch / WebFetch / AskUserQuestion / TodoWrite / RepoMap / CronCreate / CronDelete / CronList
//
// 工具名保持 PascalCase —— 前端 main.ts 对 "Cmd" / "PowerShell" 有专门的
// 命令展示与危险命令分类分支（agentToolArgsDelta / classifyRequest /
// findLastCmdGroup），改名会破坏既有 UI 契约。
//
// **2026-10-05 改名（用户要求）**：原 `Bash` 改名成 `Cmd` —— 它在 Windows 上本来就是
// `cmd /C`（见 `cmd()`），叫 `Bash` 是误导。旧名**不再注册** ⇒ 用户 `hooks.json` 里写
// `"matcher": "Bash"` 的钩子、以及 `--disallowedTools Bash` 都会失效，需改成 `Cmd`。
//
// 权限策略（P1 无审批通道，按启动参数静态裁决；P2 接入 can_use_tool 后
// 改为「先问前端，再执行」）：
//   · --permission-mode plan      → 只读：Write / Edit / Cmd / PowerShell 直接拒绝
//   · 其余档位（默认 acceptEdits）→ 内置工具全开
//   · LUNAC_WORKSPACE_LOCKED=1    → 文件类工具限制在工作区内，越界拒绝
//   · --dangerously-skip-permissions → 忽略工作区锁
//
// 本文件为 Lunac 自研实现，不派生自任何第三方源码。

#[cfg(test)]
use std::collections::HashMap;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::ChildStdin;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::time::Duration;
#[cfg(test)]
use std::time::Instant;

#[cfg(test)]
use serde_json::{json, Value};

mod ctx;
mod policy;

pub(crate) use ctx::*;
pub(crate) use policy::*;

// ── 已搬出：WebSearch / SemanticSearch / 兜底抓取链 ─────────────────
//
// Batch 5（纯机械搬运，零行为变更）：实现见 `tools_web.rs` 与 `tools_web_scrape.rs`。
// 下面这条重导出让 `tools.rs` 内部与 `crate::tools::*` 的调用方一字未改。
pub(crate) use crate::tools_web::*;

// ── 工具 schema 定义已拆到独立模块（Batch 6）──────────────────────
// schema 正文在 tools_schema_core / tools_schema_ext / tools_schema_bridge，
// 这里只做再导出 —— `crate::tools::*` 的全部调用方一处都不用改。

pub use crate::tools_schema_bridge::{
    canonical_bridge_tool, needs_bridge, remember_tool, run_script_tool, pet_growth_tool,
    sticker_search_tool, persona_suggestion_tool, list_resources_tool, read_resource_tool,
    list_prompts_tool, get_prompt_tool, plugin_storage_tool, plugin_toolchain_tool,
    pet_model_config_tool, tool_gateway_def, tool_gateway_help,
};
/// `tool_gateway_search` 定义在本文件下方（`pub fn`），`tool_dispatch` 走
/// `tools::tool_gateway_search` 调用，无需再导出。
/// `BRIDGE_TOOLS` 的 crate 内引用都走 `tools_schema_bridge` 自己，这里保留同名再导出
/// 只是让 `crate::tools::BRIDGE_TOOLS` 这条旧路径继续可用（故显式允许未使用导入）。
#[allow(unused_imports)]
pub use crate::tools_schema_bridge::BRIDGE_TOOLS;

/// 内置工具的 schema 表；`disallowed`（来自 `--disallowedTools`）里的
/// 名字不进入请求体 —— 数组更短，也少一轮缓存失效。
pub use crate::tools_schema_ext::{defs, names};


// ── 已搬出（Batch 8）：Read / CodeOutline / FindSymbol / ReadSymbol 与
// Write / Edit / NotebookEdit ＋ 分片写锁 ──────────────────────────
//
// 纯机械搬运，零行为变更：实现见 `tools_read.rs`、`tools_edit.rs`。这两条重导出让
// `tools.rs` 内部与 `crate::tools::*` 的所有调用方一字未改。
pub(crate) use crate::tools_edit::*;
pub(crate) use crate::tools_read::*;

// -- moved out (Batch 10): Shell / ApplyPatch, Terminal*, SandboxExec --
//
// Pure mechanical move, zero behavior change: implementations live in tools_shell.rs,
// tools_terminal.rs, tools_sandbox.rs. These re-exports keep every caller inside tools.rs and
// crate::tools::* (main.rs / harness / subagents / tests) byte-for-byte untouched.
pub(crate) use crate::tools_shell::*;
pub(crate) use crate::tools_terminal::*;
pub(crate) use crate::tools_sandbox::*;

// ── 已搬出（Batch 9）：Glob/Grep、WebFetch、Worktree ─────────────────
//
// Batch 9（纯机械搬运，零行为变更）：实现见 `tools_search.rs`、`tools_fetch.rs`、
// `tools_worktree.rs`。下面这几条重导出让 `tools.rs` 内部与 `crate::tools::*`
// 的调用方一字未改。
pub(crate) use crate::tools_fetch::{
    clip_line, decode_entities, html_to_text, inline_text, normalize_url, truncate_chars, webfetch,
    MAX_LINE_CHARS,
};
pub(crate) use crate::tools_search::{glob, grep, scan_cache_get, scan_cache_put, ScanStamp};
pub(crate) use crate::tools_worktree::{
    decode_utf16, detect_text_encoding, enter_worktree, exit_worktree, is_binary, set_workspace,
    TextEncoding,
};
// 仅测试引用：`tools::tests` 里还在用，非测试构建下不该出现（否则 unused import 警告）

// -- moved out (Batch 11): path resolution / out-of-workspace guard / deny-read dirs +
// AskUserQuestion / TodoWrite / TaskPhase / PetControl / Preview / SendUserFile /
// PushNotification --
//
// Pure mechanical move, zero behavior change: implementations live in tools_path.rs,
// tools_ui.rs. These re-exports keep every caller inside tools.rs and crate::tools::*
// byte-for-byte untouched.
pub(crate) use crate::tools_path::*;
pub(crate) use crate::tools_ui::*;

#[cfg(test)]
pub(crate) use crate::tools_fetch::MAX_GREP_LINE_CHARS;
#[cfg(test)]
pub(crate) use crate::tools_worktree::{run_git, walk, worktree_dir_name};
#[cfg(test)]
use std::time::SystemTime;


// ── 已搬出：RepoMap ＋ 输出内联预算 / 落盘 ＋ 输出与 worktree 目录 ──────────
//
// Batch 7（纯机械搬运，零行为变更）：实现见 `tools_repomap.rs`。
// 下面这条重导出让 `tools.rs` 内部与 `crate::tools::*` 的调用方一字未改。
pub(crate) use crate::tools_repomap::*;

// ── 已搬出：CronCreate / CronDelete / CronList ──────────────────────────
//
// Batch 7（纯机械搬运，零行为变更）：实现见 `tools_cron.rs`。
pub(crate) use crate::tools_cron::*;

// ── 已搬出：TaskEnqueue / TaskList / TaskCancel ─────────────────────────
//
// Batch 7（纯机械搬运，零行为变更）：实现见 `tools_tasks.rs`。
pub(crate) use crate::tools_tasks::*;

#[cfg(test)]
mod tests;
