//! M2 对话主链路：拉起 `agent.exe`（core-agent）并用 stream-json 通信。
//!
//! 协议与 v1 **完全一致**（docs/flutter-migration.md §一 规则 2：不改 agent 协议）：
//!   · 参数：`--print --verbose --input-format stream-json --output-format stream-json
//!     --include-partial-messages --permission-prompt-tool stdio --permission-mode acceptEdits
//!     --add-dir <cwd> .`
//!     （`--print` 与 `--input-format stream-json` 同时存在时仍是常驻模式）；
//!   · stdin：每行一条 JSON（`user` / `control_response` / `set_history` / `pause` …）；
//!   · stdout：每行一条 JSON 事件（`system/*` / `stream_event` / `assistant` / `user` /
//!     `tool_output` / `usage_delta` / `result` / `control_request` / `control_cancel_request`）；
//!     非 `{` 开头的调试行丢弃；
//!   · 凭据与端点来自 `<exe 根>/config/ai.json`（与 v1 同一份），注入
//!     `LUNAC_AGENT_BASE_URL` / `LUNAC_AGENT_TOKEN` / `LUNAC_AGENT_MODEL`。
//!
//! 与 Dart 的边界：本文件只做进程与行缓冲；事件语义（文本增量 / 工具卡 / 审批卡）由
//! Dart 侧的 `chat_model.dart` 解释。Dart 用 `lunac_agent_poll` 取事件（20–50ms 一次，
//! 队列空时只是一次 Mutex 读，不产生 IO）。

mod config;
mod launch;
mod process;
mod routing;
mod slots;

pub use config::*;
pub use launch::*;
pub use process::*;
pub use routing::*;
pub use slots::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;
