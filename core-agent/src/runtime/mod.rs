// 运行时实现：阶段 1 · 域 D · 切片 D1b —— 自 `core-agent/src/lib.rs` 机械拆出（零行为变更）。
// 子模块各自 `use super::*;` 复用 crate 根的 `use` 别名与全局符号，统一在此 `pub use` 回 crate 根。

use super::*;

mod config;
pub use config::*;

mod cli;
pub use cli::*;

mod cli_entry;
pub use cli_entry::*;

mod history;
pub use history::*;

mod query;
pub(crate) use query::*;

mod turn_helpers;
pub use turn_helpers::*;

#[cfg(test)]
mod tests_a;
#[cfg(test)]
pub use tests_a::*;

#[cfg(test)]
mod tests_b;
#[cfg(test)]
pub use tests_b::*;

#[cfg(test)]
mod tests_c;
#[cfg(test)]
pub use tests_c::*;

#[cfg(test)]
mod tests_d;
#[cfg(test)]
pub use tests_d::*;

#[cfg(test)]
mod tests_e;
#[cfg(test)]
pub use tests_e::*;

#[cfg(test)]
mod tests_f;
#[cfg(test)]
pub use tests_f::*;
