//! 桌宠领域的独立子 crate（架构解耦切片 D1）。
//!
//! 只装「桌宠自己的逻辑」：主动搭话引擎（`proactive`）与语音输入（`asr`）。
//! 它们**不依赖 `lunac-core`**（不反向依赖宿主），因此改桌宠逻辑时只需要重编
//! 本 crate + 宿主这一个链接步骤；静态 rlib 合入，零运行时开销。
//!
//! 反向依赖靠两个口子打破：
//!   · 共享几何类型 [`NormalizedRect`] 落在本 crate 里，宿主的
//!     `screen_diff::NormalizedRect` 改成它的再导出（`pub use`），调用方路径不变；
//!   · 感知引擎的勿扰度由宿主在初始化时注入（`proactive::register_dnd_probe`），
//!     本 crate 只认一个 `fn() -> bool` 钩子，不知道感知引擎长什么样。
//!
//! 对外路径口径：`lunac_core::pet_proactive::*` / `lunac_core::pet_asr::*`
//! 由宿主的转发模块 100% 保留，外部调用方无需改动。

pub mod asr;
pub mod proactive;

/// 归一化矩形（`0.0..=1.0`，左上角为原点）。
///
/// 原本定义在 `lunac-core::screen_diff`，D1 切片后上移到这里：`proactive` 的
/// 主动事件（`ProactiveEvent::roi`）要用它，而桌宠 crate 不许反向依赖宿主。
/// 字段 / derive 与原定义逐字一致，宿主侧 `screen_diff::NormalizedRect`
/// 变成纯再导出，所有调用方路径不变。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
