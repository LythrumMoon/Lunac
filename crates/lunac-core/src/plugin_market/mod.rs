//! 插件市场（v2）：拉远端索引 / 下载 https zip / sha256 / 解压到 `<exe 根>/extensions/market/<id>` / 卸载。
//!
//! 落点由 `paths::plugins_dir` 统一给出（CMD-091：`extensions/market/`）；v1 的 `Modules/`
//! 只作为只读回退。
//! 校验判据也照搬 v1 `app/src-tauri/src/plugin_market.rs`（这里只保留市场本身需要的那部分）：
//!   · 只收 https，且拒绝 loopback / 内网字面量 —— 请求由宿主代发，不能变成绕过 CSP 的旁路；
//!   · 压缩包（32MB）与解压后总量（192MB）都有上限（zip bomb）；
//!   · 逐条拒绝绝对路径 / `..` / 空段 / 超长路径（路径穿越）；
//!   · `id` 只允许安全字符（它直接当目录名）；
//!   · 同 id 视为「重装 / 升级」：旧目录先改名备份，落盘任一步失败就搬回来；
//!   · 先解到 `.staging-*` 再改名进正式目录，失败即清理。
//!
//! **与 v1 的差异（如实登记）**：
//!   · 依赖支持 `file` / `archive`（zip / 7z，按魔数识别）/ `npm` 三种形态，与 v1 同口径；
//!   · 下载可**暂停 / 继续 / 断点续传**：半截文件放 `<root>/cache/downloads/*.part` +
//!     `.part.json`，重发 `Range` / `If-Range` 接上；关面板 / 强杀应用后仍能接着下
//!     （v1 `fetch_resumable` 的移植，见 `docs/todo.md` §待办 3-18）；
//!   · **缓存优先**：完整下载通过校验后留在 `<root>/cache/downloads/<tag>.download`
//!     （同名 `.json` 记录大小），重试时命中缓存就不再发请求；
//!   · 安装进度不再走事件推送（v2 没有插件事件总线）：`install_state()` 给一份快照，
//!     Dart 侧 500ms 轮询 —— 语义与 v1 `plugin_install_state` 完全一致。
//!
//! 安全边界与 v1 同口径：这里防的是**事故**（写坏路径、把盘塞满），不是防恶意 ——
//! 插件是用户自己选择安装的可执行代码，装上就等同本机权限。

mod types;
mod validate;
mod manifest;
mod install;
mod lifecycle;
mod registry;
mod state;
mod download;

pub use types::*;
pub use validate::*;
pub use manifest::*;
pub use install::*;
pub use lifecycle::*;
pub use registry::*;
pub use state::*;
pub use download::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;
