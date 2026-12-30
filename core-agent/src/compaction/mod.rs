// core-agent/src/compaction/mod.rs
//
// Context compaction subsystem (CMD-087 extraction).
//
// 目录模块（阶段 1 · 域 D · 切片 D3）：原 `compaction.rs` 按内聚性拆成下面这些子模块，
// 全部条目经本文件重新导出，`use compaction::*;` 与 `compaction::X` 路径逐条保持不变。
// 行为、阈值与单测断言均未改动。

use super::*;

mod budget;
mod pet;
mod prompts;
mod types;
mod layers;
mod plan;
mod fold;
mod compact;
mod same_error;
mod summary;
mod handoff;
mod conclusions;
mod trace;

pub(crate) use budget::*;
pub(crate) use pet::*;
pub(crate) use prompts::*;
pub(crate) use types::*;
pub(crate) use layers::*;
pub(crate) use plan::*;
pub(crate) use fold::*;
pub(crate) use compact::*;
pub(crate) use same_error::*;
pub(crate) use summary::*;
pub(crate) use handoff::*;
pub(crate) use conclusions::*;
pub(crate) use trace::*;

#[cfg(test)]
mod tests;
