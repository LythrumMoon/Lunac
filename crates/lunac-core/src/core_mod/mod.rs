//! 域 D7b：`lib.rs` 内联实现的落地模块（目录 / FFI 护栏 / C ABI 导出 / 单元测试）。
//!
//! `lib.rs` 只保留 crate 级 `mod` 声明与 `mod core_mod; pub use core_mod::*;`；
//! 这里的每个子文件都用 `use super::*;` 复用同一套全局 import。

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Once;

use serde_json::json;

// 拆分前这些实现都写在 `lib.rs` 根模块里，模块名（`recency` / `settings` /
// `plugin_market` / `system_catalog` …）直接就能解析；搬进 `core_mod/` 之后
// 子文件统一用 `use super::*;` 取用，这里把 crate 根的名字整份带进作用域。
use crate::*;

mod catalog;
mod ffi_support;
mod ffi_01_agent_chat;
mod ffi_02_chat_mcp;
mod ffi_03_mcp_music;
mod ffi_04_media_market;
mod ffi_05_market_sandbox;
mod ffi_06_chat_add;
mod ffi_07_remove_run;
mod ffi_08_record_pet;
mod ffi_09_pet_mcp;
#[cfg(test)]
mod tests;

// FFI 导出 / 目录 / 支撑层一律转出到 crate 根（`pub(crate)` 的辅助项只到 crate 内）；
// 测试模块不转出。
pub use catalog::*;
pub use ffi_support::*;
pub use ffi_01_agent_chat::*;
pub use ffi_02_chat_mcp::*;
pub use ffi_03_mcp_music::*;
pub use ffi_04_media_market::*;
pub use ffi_05_market_sandbox::*;
pub use ffi_06_chat_add::*;
pub use ffi_07_remove_run::*;
pub use ffi_08_record_pet::*;
pub use ffi_09_pet_mcp::*;

