//! 转发模块（架构解耦切片 D1）。
//!
//! 桌宠语音输入的实现已经整体搬进独立子 crate `lunac-pet`
//! （`crates/lunac-pet/src/asr.rs`），逻辑逐行不变（含 Windows 离线识别的全部单测）。
//! 这里只留一个纯再导出转发层，零风险保住调用路径：
//! `crate::pet_asr::recognize_json()`（`pet.rs` 的语音输入路由）。

pub use lunac_pet::asr::*;
