//! Lunac v2 的 Rust 侧薄层（M1：搜索主页面）。
//!
//! 边界（docs/flutter-migration.md §一 双端架构原则）：
//!   · 业务逻辑在 Rust；Dart 只做表现与平台壳；
//!   · 本 crate 承载「内置命令 + 应用 / 文件搜索 + 动作执行」，索引实现来自共享 crate
//!     `lunac-indexer`（与 v1 同一份代码）。
//!
//! ABI 约定：
//!   · 返回的字符串由 Rust 分配，调用方读完后必须调用 `lunac_free_string` 释放；
//!   · 动作返回码：0 = 已执行，1 = 未知动作，2 = 由 UI 处理，3 = 执行失败。


pub mod agent;
pub mod appearance;
pub mod audio_thread;
pub mod auto_start;
// 能力市场 / 铸造厂（CMD-092，Stage 4A）：`abi: 3` 清单 + 原子安装 + 多镜像竞速 +
// 认知图自动挂载。`pub` 是为了让宿主侧测试 / 诊断直接调用安装器。
pub mod capability_pack;
pub mod change_review;
pub mod chat_history;
pub mod chat_store;
// Batch 2：删会话时对 `turn-journal` 行的级联清理（单开模块，避免 chat_history 过 1500 行）。
pub mod chat_cascade;
pub mod chat_settings;
mod child_job;
pub mod clipboard;
pub mod clipboard_history;
mod clipboard_payload;
pub mod convert;
pub mod diagnostics;
pub mod knowledge_base;
pub mod mind_dream;
pub mod preview_inspect;
// Batch 3：全局统一下载中心（后端多线程高速下载 + 市场 / 外部任务聚合）。
pub mod download_hub;
// R3（2026-12-09）：插件级崩溃溯源与分级日志。daemon 需要 `with_plugin_scope`
// 包裹路由分发、`report_at` 记录 Electron 侧崩溃，因此对宿主公开。
pub mod crash;
mod cron;
pub mod hotkey;
pub mod hot_config_cache;
mod image_pattern;
mod library;
// 情景检查点（daemon 的 `/api/mind/checkpoints` 读侧）：只暴露这两个入口，
// `library` 模块本身仍保持私有。
pub use library::{active_checkpoint_catalog, archive_checkpoint};
// 统一认知库（CMD-088）：与 library.rs 共用同一个 SQLite WAL 库，新增
// `mind_nodes` / `mind_edges` / `mind_proposals`。`pub` 是为了让慢循环 / FFI
// 之外的宿主侧调用也能直接使用这些 API。
pub mod mind_graph;
// Stage 5.1（CMD-095）：量化 int8 向量引擎 + 混合检索 RRF + 离线慢循环蒸馏。
// 纯跨平台 Rust，零新增 crate；`pub` 便于宿主侧诊断 / 回填统计。
pub mod mind_embed;
// M4.1（2026-12-09）：可选外部向量后端（ONNX Runtime / llama.cpp）+ 内置 n-gram 组合器。
pub mod embed_backends;
// Batch C（BE-3）：统一错误语义分类 + 中文化映射的唯一出口；daemon 路由层直接使用。
pub mod error_localize;
// M10: deterministic 15-task eval harness (manifest: `evals/core-15.json`).
pub mod eval_harness;
// M4（2026-12-09）：本地语义检索与 `mind.db` 长期记忆向量化。
// 索引落在 `<root>/cache/index/semantic-index.db`（可重建缓存），
// 推理复用 `mind_embed`，AST 切片复用 M2 的 `lunac-indexer`。
pub mod semantic_index;
// R3（2026-12-09）：日志分级（logs/app/ 与 logs/plugins/<id>/）与线程局部
// `PLUGIN_SCOPE` 的唯一实现；daemon 路由层直接使用。
pub mod log;
// M11（2026-12-13）：MCP 懒加载 supervisor 的探针数据源（`GET /api/core/mcp/metrics`）。
// agent 侧 supervisor 把快照写到 `<root>/state/mcp-metrics.json`，daemon 路由只读它，
// 进程内没有快照时退回本模块的原子计数（全 0）。
pub mod mcp_bridge;
// M11（2026-12-13）：按工作区复用的常驻 LSP 池 + 500ms 增量诊断闭环。
// 自动发现 PATH 上的 rust-analyzer / typescript-language-server，未安装时零报错降级。
pub mod lsp_pool;
pub mod mcp_config;
mod media_lib;
pub mod memo;
mod memory;
// 模型连通性探测：AI 设置弹窗的「连通测试」按钮，只做 8 秒轻量探测。
pub mod model_probe;
// 安装目录布局（CMD-047A）：六个顶层桶的唯一真相源 + 一次性无损迁移。
mod migration;
// 全局键鼠钩子：`lunac-daemon` 的桌宠路由要读键鼠活跃度（打字避让），对宿主公开。
pub mod mouse_hook;
pub mod music;
mod music_online;
mod music_spotify;
mod native_proxy;

/// 自研代理引擎（TUN / Wintun / 延迟探针）对 daemon 的最小转出接口。
///
/// `native_proxy` 保持私有：这里只把 daemon 路由需要的几条纯读 / 动作
/// 入口显式转出，不把整个模块（Node / EngineConfig 等内部类型）变成公开 API。
pub mod proxy_native {
    use std::path::Path;

    use crate::native_proxy;

    /// TUN / Wintun 状态（驱动是否安装、是否已提权、会话是否在跑）。
    pub fn tun_status_json(root: &Path) -> String {
        native_proxy::tun_status_json(root)
    }

    /// 安装 `wintun.dll`（下载 + 校验 + 解包），只写文件不改状态。
    pub fn tun_install_driver_json(root: &Path) -> String {
        native_proxy::tun_install_driver_json(root)
    }

    /// 开启 TUN 会话。
    pub fn tun_start_json(root: &Path) -> String {
        native_proxy::tun_start_json(root)
    }

    /// 关闭 TUN 会话（幂等）。
    pub fn tun_stop_json() -> String {
        native_proxy::tun_stop_json()
    }

    /// 以管理员身份重启本程序（UAC 弹窗）。
    pub fn relaunch_elevated_json() -> String {
        native_proxy::relaunch_elevated_json()
    }

    /// 节点延迟：经该节点对固定明文目标发探针，量首个响应字节。
    pub fn delay_json(index: usize) -> String {
        native_proxy::delay_json(index)
    }
}

pub mod ocr;
// Plan A·P2（2026-12-13）：`lunac.pet.json` 单文件读写 / 迁移从 `pet.rs` 搬到同级模块
// （纯机械搬运，零逻辑改动）；`pet.rs` 用 `pub use crate::pet_model_file::*;` 转发，
// 公开路径 `lunac_core::pet::*` 100% 不变。
mod pet_model_file;
pub mod pet;
pub mod pet_proactive;
// Slice B1：桌宠活体主动反应感知引擎（低功耗感知线程 + 64 条行为状态板 +
// 情感调制 + 零空闲转折触发的 64×36 抓屏配额）。
pub mod pet_perception;
mod pet_asr;
pub mod pet_voice;
mod plan_archive;
// 本地播放器（`music` 路由的 `play/pause/...` 直接复用同一套 rodio + 调音链）。
pub mod player;
// 安装目录布局（CMD-047A）：六个顶层桶的唯一真相源，其余模块一律从 `paths::*` 取路径。
pub mod paths;
// Strategy 1：安装器只排队，首次启动后由守护进程异步下载上游扩展。
pub mod pending_install;
pub mod plugin_market;
// 插件存储（v1 `plugin_kv` 的 v2 等价物，docs/todo.md §M5z-补69）：
// `<exe 根>/ModuleData/plugins/<id>/kv.json`，配额 + 原子写。
mod plugin_kv;
mod plugin_host;
mod plugin_runtime;
// 插件开发工具链（轨道 H，docs/todo.md §M5z-补69）：授权账本 + 安装 + 构建 + 停止。
mod plugin_toolchain;
mod proxy;
pub mod recency;
pub mod resource_hub;
// 后台 ComputerUse 会话的宿主侧视图（CMD-041，2026-12-30）：只**读**
// `<temp>/lunac-cu/<id>/` 下的 latest.json / latest.jpg，并**写** control.json 与
// control_queue.jsonl。写那些文件的是 agent 进程，本模块不持有任何 CDP 连接。
pub mod computer_use;
// Phase 8 · Wave P8-1 系统 A：零空闲增量帧差分哨兵。64×36 灰度指纹 + 脏区包围盒 +
// 隐私黑名单 + 事件驱动抓帧门控（空闲态 0% CPU / 0 帧抓取）。
pub mod screen_diff;
// M5（2026-12-09）：细粒度权限策略引擎 + Windows Job Object 进程沙箱。
// 全部判定在宿主 Rust 层硬执行，审计日志追加到 `<root>/logs/security-audit.jsonl`。
pub mod policy;
pub mod sandbox;
// 独立于 `sandbox`（预览区）的 OS 级执行隔离：Job Object 内存 / 进程数 / 超时三闸。
pub mod sandbox_win;
mod security_ledger;
// 会话轨迹导出（docs/todo.md §待办 3-28.12）：会话 → NDJSON 事件行（脱敏 + 截断）。
pub mod session_export;
pub mod settings;
mod single_instance;
pub mod skills_admin;
// 技能安装前的安全闸（docs/todo.md §待办 3-28.9）：注入 / 凭据 / 危险命令的启发式扫描。
mod skill_scan;
// M3：父子 Subagent 异步编排与事件驱动唤醒（受控并发 / 深度 / 超时 / 级联强杀）。
pub mod subagent;
// M9：Git Worktree 多写者物理隔离 + 冲突感知三方合并 + 孤儿回收。
pub mod worktree;
pub mod system_catalog;
// F3：`GET /api/workspace/diff` 的真实文件差异（git HEAD / 检查点基线 → 逐行 Myers）。
pub mod workspace_diff;
// 通用后台任务队列（docs/todo.md §待办 3-28.16 ①，2026-11-16）：重建 v1 丢失的
// `task_queue.rs` —— worker 只读档单发 agent，契约与 core-agent 的 TaskEnqueue 一致。
mod task_queue;
pub mod terminal;
mod translate;
pub mod tuning;
// 全局 / 内部音频总开关（VB-Cable 虚拟声卡 + 系统回环 DSP 桥 + 驱动包下载器）：
// 与 `tuning` 共用同一条 `ChainRuntime`，但采集源是系统输出而不是本地播放器。
pub mod global_audio;
/// 默认播放设备接管（Windows `IPolicyConfig`）。
pub mod audio_endpoint;
// 独立麦克风链控制面（A2–A4）：音效板 / 声纹录入 / 变声配置 + 输入输出
// 虚拟通道冲突检测。DSP 本体在 `tuning_engine::voice_dsp`。
pub mod mic_pipeline;
mod tuning_probe;
pub mod usage;
mod vscode_bridge;
pub(crate) mod zipvoice_capi;

// 域 D7b：本文件的其余实现（内置命令目录 + C ABI 导出 + FFI 护栏 + 单元测试）
// 已拆到 `core_mod/`，这里只保留模块入口与对外导出。
mod core_mod;
pub use core_mod::*;
