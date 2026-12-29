//! 转发模块（架构解耦切片 D1）。
//!
//! 主动搭话引擎的实现已经整体搬进独立子 crate `lunac-pet`
//! （`crates/lunac-pet/src/proactive.rs`），逻辑逐行不变。这里只留一个纯再导出
//! 转发层，目的是**零风险保住模块路径**：
//!   · `lunac_core::pet_proactive::*`（外部调用方 / FFI 层）一字不用改；
//!   · `crate::pet_proactive::*`（宿主内部）同样照旧。
//!
//! 勿扰状态由 `pet_perception` 在感知运行时初始化时注入探针
//! （`lunac_pet::proactive::register_dnd_probe`），因此本 crate 与桌宠 crate
//! 之间没有反向依赖。

pub use lunac_pet::proactive::*;
