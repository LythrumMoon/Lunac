//! 统一认知库（Stage 3A，CMD-088）：把 Persona / Episode / Semantic / Procedure /
//! Capability 五种认知模态放进同一张 `Node + Edge` 图里。
//!
//! 存储口径与 `library.rs` 完全一致 —— 同一个 SQLite WAL 库
//! （`crate::library::db_path(root)`），只是新增 `mind_nodes` / `mind_edges` /
//! `mind_proposals` 三张表。`library.rs` 的 `entries` / `session_index` / `meta`
//! 一张都不动，两边可以并存、互不阻塞。
//!
//! 四条硬边界（docs/unified-mind-architecture.md §3.3）在这里是**代码**，不是注释：
//!   1. `EdgeKind` 白名单：只认 6 种有向边，`related_to` 之类的模糊边直接报错；
//!   2. Scope Firewall：`ai` 永远读不到 `pet`，`pet` 永远读不到 `ai` / `project:*`，
//!      `project:A` 永远不会泄进 `project:B`；
//!   3. Privilege Monotonicity：`Procedure -> Capability` 边的目标必须落在调用方
//!      `allowed_tools` 白名单内，边不能用来提权；
//!   4. Edge 级 LTC 衰减：`weight * exp(-elapsed_h / tau_h) * (1 + 0.25 * ln(1 + vc))`
//!      低于 `0.05` 或指向被活跃 `contradicts` 边否定的节点时，遍历当场截断。
//!
//! 慢循环（Titans surprise gate）只写 `mind_proposals`，**绝不**直接改活跃
//! `Persona` / `Procedure`；落库必须经过 `review_proposal_json` 这道
//! Human Sovereignty Gate。

mod consolidate;
mod file_card;
mod maintenance;
mod persona;
mod policy;
mod proposals;
mod retrieve;
mod session;
mod store;
mod text;
mod types;

pub use consolidate::*;
pub use file_card::*;
pub use maintenance::*;
pub use persona::*;
pub use policy::*;
pub use proposals::*;
pub use retrieve::*;
pub use session::*;
pub use store::*;
// `text` 里的辅助函数都是 `pub(super)`：这里只是把它们摊平进 `mind_graph`
// 这一层命名空间（其余子模块用 `use super::*` 取用），没有对外转出的东西。
use self::text::*;
pub use types::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;
