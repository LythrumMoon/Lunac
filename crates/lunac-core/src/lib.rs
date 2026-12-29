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

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Once;

use serde_json::json;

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

/// ABI 版本：Dart 侧启动时校验，避免 DLL 与 Dart 代码错配时静默读错内存。
const ABI_VERSION: u32 = 2;

/// 单次搜索最多返回的条数（界面最多显示 5 行，其余在列表里滚动）。
const MAX_RESULTS: usize = 12;
/// 简要搜索里应用占的上限（空查询只取最近打开的 5 个，v1 `search_apps` 同口径）。
const MAX_APP_HITS: usize = 6;
/// 简要搜索里已安装插件占的上限（与 v1 的插件段同口径）。
const MAX_PLUGIN_HITS: usize = 6;
/// 简要搜索里应用候选的取数上限（CMD-056）：先取这么多条，按最近打开时间重排，
/// 再截到 [`MAX_APP_HITS`] —— 否则最近打开的应用在相关性排到第 7 位就被丢掉了。
const APP_RECENCY_CANDIDATES: usize = 24;

/// 一条内置命令 / 目录动作。
struct Entry {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    kind: &'static str,
    /// 额外可匹配的关键词（空格分隔），让中英文都能搜到同一条目。
    keywords: &'static str,
}

const CATALOG: &[Entry] = &[
    Entry {
        id: "web-home",
        title: "Web 搜索",
        subtitle: "在浏览器中打开搜索首页",
        kind: "web",
        keywords: "web google bing baidu search 搜索 网页 浏览器",
    },
    Entry {
        id: "ai",
        title: "AI 对话",
        subtitle: "与 Lunac 助手对话",
        kind: "command",
        keywords: "ai chat 对话 助手 assistant",
    },
    Entry {
        id: "settings",
        title: "设置",
        subtitle: "打开 Lunac 设置（M3 接入）",
        kind: "command",
        keywords: "settings 设置 配置 config",
    },
    Entry {
        id: "clipboard-history",
        title: "剪贴板历史",
        subtitle: "最近复制过的文本与文件",
        kind: "command",
        keywords: "clipboard history paste 剪贴板 剪切板 历史 粘贴 复制",
    },
    Entry {
        id: "memo",
        title: "备忘录",
        subtitle: "本地快速记录（可设检索标识）",
        kind: "command",
        keywords: "memo note notes 备忘 备忘录 笔记 记录",
    },
    Entry {
        id: "quick-launch",
        title: "快捷启动",
        subtitle: "打开自定义文件与程序",
        kind: "command",
        keywords: "launch open run start custom app file path 启动 打开 运行 自定义 快捷 启动器 快速启动 程序 文件 路径",
    },
    Entry {
        id: "translate",
        title: "翻译",
        subtitle: "翻译与查词",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/translate.ts:64-67` 的关键词一致。
        keywords: "translate translation dict dictionary meaning word 翻译 词典 字典 查词 释义 译文 中英",
    },
    Entry {
        id: "convert",
        title: "文件转换",
        subtitle: "图片 / 音频 / 视频 / PDF 格式转换",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/convert.ts:470` 的关键词一致。
        keywords: "convert conversion format transcode ffmpeg libreoffice pdf 转换 格式 转码 提取音频 图片转换 视频转换 音频转换",
    },
    Entry {
        id: "ocr",
        title: "OCR 文字识别",
        subtitle: "图片文字识别（PaddleOCR · 离线高精度）",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/ocr.ts:172-177` 的关键词一致。
        keywords: "ocr 识别 文字识别 图像识别 图片转文字 截图识别 图识字 文字提取",
    },
    Entry {
        id: "music",
        // 标题与 v1 插件清单 `app/plugin-dist/music/lunac-plugin.json` 的 `name` 一致。
        title: "音乐",
        // v1 的 Spotify 在线库在 v2 未接入；歌词已接在线（LRCLIB → 网易云兜底）。
        subtitle: "本地媒体库 · 在线歌词（LRCLIB / 网易云）",
        kind: "command",
        keywords: "music 音乐 歌词 lyrics lrc 本地 媒体库 歌曲 播放 spotify lrclib",
    },
    Entry {
        id: "tool-editor",
        title: "工具编辑器",
        subtitle: "管理 AI Agent 自定义工具（MCP 桥）",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/tool-editor.ts:264` 的关键词一致。
        keywords: "tool tools 工具 mcp agent skill 插件 扩展 工具编辑器 自定义工具",
    },
    Entry {
        id: "proxy",
        title: "代理",
        subtitle: "Windows 系统代理开关（本地服务 / 内核未接入）",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/proxy.ts:1000` 的关键词一致。
        keywords: "proxy 代理 系统代理 梯子 vpn socks5 http proxy 订阅 节点",
    },
    Entry {
        id: "pet",
        title: "桌宠",
        subtitle: "独立透明置顶的桌面形象窗（图片或 Live2D 模型）",
        kind: "command",
        // 与 v1 `<Modules>\pet\lunac-plugin.json` 的 keywords 一致。
        keywords: "pet 桌宠 宠物 桌面宠物 live2d 看板娘 吉祥物 desktop pet",
    },
    Entry {
        id: "open-exe-dir",
        title: "打开应用目录",
        subtitle: "Lunac 可执行文件所在目录",
        kind: "folder",
        keywords: "open folder exe dir 目录 应用 位置",
    },
    Entry {
        id: "open-downloads",
        title: "打开下载文件夹",
        subtitle: "用户下载目录",
        kind: "folder",
        keywords: "downloads 下载 目录 folder",
    },
    Entry {
        id: "quit",
        title: "退出 Lunac",
        subtitle: "关闭应用",
        kind: "command",
        keywords: "quit exit 退出 关闭 close",
    },
];

/// 返回 agent 状态（NUL 结尾的 UTF-8 静态串）。
///
/// 调用方只读，**不得 free**：指针指向静态内存，生命周期 = 进程。
/// M2 起真实运行态请用 `lunac_agent_running`（本函数只保留给启动日志的探针）。
#[no_mangle]
pub extern "C" fn lunac_agent_status() -> *const c_char {
    ffi_const_str_guard("lunac_agent_status", || {
        static STATUS: &[u8] = b"agent: ready (see lunac_agent_running)\0";
        STATUS.as_ptr().cast()
    })
}

/// 当前 C ABI 版本（Dart 侧据此判断库与代码是否配套）。
#[no_mangle]
pub extern "C" fn lunac_abi_version() -> u32 {
    ffi_u32_guard("lunac_abi_version", || ABI_VERSION)
}

/// 初始化宿主日志（幂等）：`<exe 根>\temp\logs\lunac-YYYY-MM-DD.log`。
///
/// 不调也会在第一次 `lunac_log_write` 时自动初始化；Dart 在 `main()` 里显式调一次，
/// 可以让「启动早期」的异常也落盘（见 `log.rs` 的开关与级别）。
#[no_mangle]
pub extern "C" fn lunac_log_init() {
    ffi_void_guard("lunac_log_init", || {
        // CMD-056：日志目录本身也在六桶布局里（`cache/logs`），先把迁移跑完再 init ——
        // 否则首启的第一批日志会落在旧 `temp/logs`。
        ensure_data_root();
        log::init("lunac");
        // 闪退日志与正常日志分开：panic hook + Windows 未处理异常（minidump）。
        crash::install_hooks();
        crash::write_start_marker("host start");
    })
}

/// 写一条宿主日志。`level`：1=error 2=warn 3=info 4=debug（其余按 info）。
///
/// `msg` 为 NUL 结尾的 UTF-8；**不返回**字符串，调用方无需 free。
// 导出的 FFI 入口：裸指针由 Dart 侧传入，这里已按 `is_null()` 判过，且签名不能改。
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[no_mangle]
pub extern "C" fn lunac_log_write(level: u32, msg: *const c_char) {
    ffi_void_guard("lunac_log_write", || {
        if msg.is_null() {
            return;
        }
        let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy().to_string();
        let level = match level {
            1 => log::Level::Error,
            2 => log::Level::Warn,
            4 => log::Level::Debug,
            _ => log::Level::Info,
        };
        log::log(level, text);
    })
}

/// 写一条**闪退日志**（Dart 未捕获异常用）。返回文件路径，调用方负责
/// `lunac_free_string`；空串 = 写不进去。
///
/// 与 `lunac_log_write` 分开的原因：崩溃现场要单独成文件、长期保留，
/// 不与按日期滚动的正常日志混在一起（见 `crash.rs`）。
#[no_mangle]
pub extern "C" fn lunac_crash_log(kind: *const c_char, detail: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_crash_log", || {
        let kind = if kind.is_null() {
            "dart".to_string()
        } else {
            read_arg(kind)
        };
        let detail = if detail.is_null() {
            String::new()
        } else {
            read_arg(detail)
        };
        let kind = {
            let trimmed = kind.trim();
            if trimmed.is_empty() { "dart" } else { trimmed }
        };
        to_c_string(crash::write(kind, &detail))
    })
}

/// 正常退出：清掉「session.marker」，下次启动就不会误报 `unclean-exit`；
/// 同时把所有终端会话干净关掉（子进程不留在后台）。
#[no_mangle]
pub extern "C" fn lunac_log_shutdown() {
    ffi_void_guard("lunac_log_shutdown", || {
        // CMD-076 Item 1：桌宠 / 控制台开着时先快速收尾（0ms 隐藏 + 最多等 400ms），
        // 否则 WebView2 的窗口线程会把 `ExitProcess` 拖住。
        pet::shutdown();
        crash::clear_start_marker();
        terminal::shutdown();
    });
}

/// 通用「文本是否命中查询」：英文包含 / 英文子序列 + 拼音全拼 / 首字母 / 模糊。
///
/// 给 Dart 侧的本地列表筛选复用（音乐曲库等），口径与启动器一致：
///   · 英文：`set` 命中 Settings，`stg` 也命中（子序列）；
///   · 中文：`yy` / `yinyue` / `yyue` 命中「音乐」。
/// 空查询 = 全部命中（1）。返回 1 命中 / 0 不命中。
#[no_mangle]
pub extern "C" fn lunac_text_match(text: *const c_char, query: *const c_char) -> i32 {
    ffi_i32_guard("lunac_text_match", || {
        let text = read_arg(text).to_lowercase();
        let query = read_arg(query).trim().to_lowercase();
        if query.is_empty() {
            return 1;
        }
        if text.contains(&query) {
            return 1;
        }
        if is_fuzzy_query(&query) && subsequence_match(&text, &query) {
            return 1;
        }
        if pinyin_match(&text, &query) {
            return 1;
        }
        0
    })
}

/// 启动常驻 agent（M2；幂等）。返回空串 = 已启动 / 已在运行；否则是可读的失败原因。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_start() -> *mut c_char {
    ffi_str_guard("lunac_agent_start", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("无法定位可执行文件目录".to_string());
        };
        match agent::start(&root) {
            Ok(()) => to_c_string(String::new()),
            Err(reason) => to_c_string(reason),
        }
    })
}

/// 停掉 agent（退出应用时调用；UI 关闭对话面板不调）。
#[no_mangle]
pub extern "C" fn lunac_agent_stop() {
    ffi_void_guard("lunac_agent_stop", agent::stop);
}

/// agent 是否在运行（1 = 是）。
#[no_mangle]
pub extern "C" fn lunac_agent_running() -> i32 {
    ffi_i32_guard("lunac_agent_running", || {
        if agent::running() {
            1
        } else {
            0
        }
    })
}

// ── VSCode 扩展的本机 HTTP / SSE 桥（v1 `agent_server.rs`，2026-11-15 移植）────────
//
// 三个端点与 v1 逐条一致（`/health` / `/agent/start` / `/agent/message` / `/agent/stream`），
// 共用**同一个** agent 进程。桥本身只有在 `start` 成功后才占端口；失败原因是给人看的。

/// 起桥（幂等）。返回 JSON：`ok` / `addr` / `running` / `error`。
#[no_mangle]
pub extern "C" fn lunac_vscode_bridge_start() -> *mut c_char {
    ffi_str_guard("lunac_vscode_bridge_start", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "addr": vscode_bridge::BRIDGE_ADDR, "running": false,
                        "error": "无法定位可执行文件目录" })
                .to_string(),
            );
        };
        let payload = match vscode_bridge::start(root) {
            Ok(()) => json!({ "ok": true, "addr": vscode_bridge::BRIDGE_ADDR,
                              "running": vscode_bridge::running(), "error": "" }),
            Err(reason) => json!({ "ok": false, "addr": vscode_bridge::BRIDGE_ADDR,
                                   "running": vscode_bridge::running(), "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 桥的诊断状态（不阻塞）。JSON：`running` / `addr` / `subscribers`。
#[no_mangle]
pub extern "C" fn lunac_vscode_bridge_status() -> *mut c_char {
    ffi_str_guard("lunac_vscode_bridge_status", || {
        to_c_string(
            json!({
                "running": vscode_bridge::running(),
                "addr": vscode_bridge::BRIDGE_ADDR,
                "subscribers": vscode_bridge::subscriber_count(),
                "evicted": vscode_bridge::evicted_count(),
            })
            .to_string(),
        )
    })
}

/// 停桥（幂等；只关监听与 SSE，不杀 agent）。
#[no_mangle]
pub extern "C" fn lunac_vscode_bridge_stop() {
    ffi_void_guard("lunac_vscode_bridge_stop", vscode_bridge::stop);
}

/// 计划留档（§待办 3-28.3）：`<exe 根>/ModuleData/plans/plan-<时间>.json`。
///
/// 返回 JSON：`{"ok":true,"path":"…"}` 或 `{"ok":false,"error":"…"}`。
/// 三份文本都由 Dart 侧给（原始计划 / 改后计划 / 备注）；本函数只负责落盘与命名。
#[no_mangle]
pub extern "C" fn lunac_plan_archive(
    original: *const c_char,
    edited: *const c_char,
    note: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plan_archive", || {
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "error": "拿不到程序目录" }).to_string());
        };
        match plan_archive::archive(&root, &read_arg(original), &read_arg(edited), &read_arg(note)) {
            Ok(path) => to_c_string(
                json!({ "ok": true, "path": path.to_string_lossy() }).to_string(),
            ),
            Err(error) => to_c_string(json!({ "ok": false, "error": error }).to_string()),
        }
    })
}

/// 往 agent 的 stdin 写一行 JSON（Rust 补换行并 flush）。
///
/// 返回 0 = 已写入，1 = agent 未启动，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_agent_send(line: *const c_char) -> i32 {
    ffi_i32_guard("lunac_agent_send", || {
        match agent::send(&read_arg(line)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-agent] send: {reason}");
                if reason.contains("未启动") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 取一条待处理的 stream-json 事件（没有则空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_poll() -> *mut c_char {
    ffi_str_guard("lunac_agent_poll", || {
        to_c_string(agent::poll().unwrap_or_default())
    })
}

// ── 多槽位 agent（CMD-046：`main` / `pet` / `side`）──────────────────────────
//
// 每个槽位是一条独立的 agent.exe 进程 + 独立事件队列，槽之间没有共享状态，
// 所以桌宠聊天与侧对话可以跟主对话**同时**跑，不会互相偷事件。
// 槽位名只认 main / pet / side，其余一律归一成 main（乱码不该让 agent 起不来）。

/// 启动某个槽位的常驻 agent（幂等）。返回空串 = 已启动 / 已在运行，否则是可读原因。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_start(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_agent_slot_start", || {
        ensure_data_root();
        let name = read_arg(slot);
        let Some(root) = exe_dir() else {
            return to_c_string("无法定位可执行文件目录".to_string());
        };
        match agent::start_slot(&root, &name) {
            Ok(()) => to_c_string(String::new()),
            Err(reason) => to_c_string(reason),
        }
    })
}

/// 停掉某个槽位的 agent（幂等；没启动也算成功）。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_stop(slot: *const c_char) {
    ffi_void_guard("lunac_agent_slot_stop", || {
        agent::stop_slot(&read_arg(slot));
    })
}

/// 停掉**所有**槽位的 agent（应用退出时调用）。
#[no_mangle]
pub extern "C" fn lunac_agent_stop_all() {
    ffi_void_guard("lunac_agent_stop_all", agent::stop_all_slots);
}

/// 某个槽位是否在运行（1 = 是）。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_running(slot: *const c_char) -> i32 {
    ffi_i32_guard("lunac_agent_slot_running", || {
        if agent::running_slot(&read_arg(slot)) {
            1
        } else {
            0
        }
    })
}

/// 往某个槽位的 stdin 写一行 JSON。0 = 已写入，1 = 未启动，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_send(slot: *const c_char, line: *const c_char) -> i32 {
    ffi_i32_guard("lunac_agent_slot_send", || {
        match agent::send_slot(&read_arg(slot), &read_arg(line)) {
            Ok(()) => 0,
            Err(reason) => {
                // 只进日志：`forbidden.md` §59（原始错误不上界面）。
                crate::log::warn(format!("agent slot send: {reason}"));
                if reason.contains("未启动") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 取走某个槽位的一条待处理事件（没有则空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_poll(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_agent_slot_poll", || {
        to_c_string(agent::poll_slot(&read_arg(slot)).unwrap_or_default())
    })
}

/// 读 AI 配置（设置面板「AI 模型」用）：返回 JSON 对象字符串，没有配置时为 `{}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ai_config() -> *mut c_char {
    ffi_str_guard("lunac_ai_config", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("{}".to_string());
        };
        to_c_string(
            serde_json::to_string(&agent::config_value(&root)).unwrap_or_else(|_| "{}".to_string()),
        )
    })
}

/// 保存 AI 配置（与现有文件合并，不覆盖未编辑的键）。
///
/// 返回 0 = 已保存，1 = JSON 非法，2 = 写失败。
/// 保存后需要重启 agent 才生效（对话面板的「新对话」会重新拉起）。
#[no_mangle]
pub extern "C" fn lunac_set_ai_config(json: *const c_char) -> i32 {
    ffi_i32_guard("lunac_set_ai_config", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return 1;
        };
        if value.as_object().is_none() {
            return 1;
        }
        match agent::save_config(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-agent] 保存 AI 配置失败: {reason}");
                2
            }
        }
    })
}

/// 预热应用 / 文件索引（幂等；Rust 侧起后台线程扫描，本函数立即返回）。
#[no_mangle]
pub extern "C" fn lunac_index_init() {
    ffi_void_guard("lunac_index_init", ensure_indexer);
}

// ── 对话「更多设置」（v1 localStorage 的 v2 对应物）────────────────────

/// 读对话设置快照：`thinking` / `runMode` / `profile` / `toolBlacklist` /
/// `toolCandidates` / `persona` / `personaMaxChars` / `workspace`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_chat_settings() -> *mut c_char {
    ffi_str_guard("lunac_chat_settings", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("{}".to_string());
        };
        to_c_string(chat_settings::snapshot_json(&root))
    })
}

/// 合并写入对话设置（只覆盖传入的键），返回 `{"ok":bool,"error":"…"}`。
///
/// 保存后需要重启 agent 才生效（与 v1 `set_security_profile` / `set_thinking_mode` 一致）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_chat_set_settings(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_chat_set_settings", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "设置格式非法" }).to_string(),
            );
        };
        match chat_settings::save_patch(&root, &value) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 保存人格（空文本 = 恢复内置人格）。返回 `{"ok":bool,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_persona(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_set_persona", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        match chat_settings::save_persona(&root, &read_arg(text)) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读多预设人格库（`config/personas.json`）。首次读取会播种 3 条起始预设并迁移
/// 旧的 `persona.md` / `pet-persona.md`。返回 `{activeAiId,activePetId,personas:[...]}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_personas_get() -> *mut c_char {
    ffi_str_guard("lunac_personas_get", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("{}".to_string());
        };
        to_c_string(chat_settings::personas_json(&root))
    })
}

/// 保存人格库（整体替换 `personas` 或就地切换 `activeAiId` / `activePetId`）。
/// 返回保存后的 JSON；非法输入返回 `{"ok":false,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_personas_save(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_personas_save", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "人格库格式非法" }).to_string(),
            );
        };
        match chat_settings::save_personas(&root, &value) {
            Ok(saved) => to_c_string(saved),
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 激活一条人格：`{"scope":"ai"|"pet","id":"…"}`（也接受 `activeAiId` / `activePetId`）。
/// 返回保存后的 JSON；作用域不符 / 未知 id 返回 `{"ok":false,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_personas_activate(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_personas_activate", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "激活参数格式非法" }).to_string(),
            );
        };
        match chat_settings::activate_persona(&root, &value) {
            Ok(saved) => to_c_string(saved),
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 读对话历史（JSON 数组字符串；没有历史时为 `[]`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_chat_history() -> *mut c_char {
    ffi_str_guard("lunac_chat_history", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(chat_history::load_json(&root))
    })
}

/// 写入 / 覆盖一条会话（按 `id`）。
///
/// 返回 0 = 已保存，1 = JSON 非法 / 缺 id，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_chat_history_save(session: *const c_char) -> i32 {
    ffi_i32_guard("lunac_chat_history_save", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(session)) else {
            return 1;
        };
        match chat_history::upsert(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-history] 保存失败: {reason}");
                if reason.contains("id") || reason.contains("对象") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 删除一条会话；不存在也算成功。
///
/// 返回 0 = 已处理，1 = id 为空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_chat_history_delete(id: *const c_char) -> i32 {
    ffi_i32_guard("lunac_chat_history_delete", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let id = read_arg(id);
        if id.trim().is_empty() {
            return 1;
        }
        match chat_history::delete(&root, id.trim()) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-history] 删除失败: {reason}");
                2
            }
        }
    })
}

/// 历史列表元数据（JSON 数组：id / title / createdAt / updatedAt / messageCount）。
///
/// 只读，不含 `messages` / `steps`；点开某条历史时再走 `lunac_chat_history_session`。
#[no_mangle]
pub extern "C" fn lunac_chat_history_meta() -> *mut c_char {
    ffi_str_guard("lunac_chat_history_meta", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(chat_history::list_meta_json(&root))
    })
}

/// 按 id 取完整会话（JSON；不存在 = `null`）。
#[no_mangle]
pub extern "C" fn lunac_chat_history_session(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_chat_history_session", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("null".to_string());
        };
        to_c_string(chat_history::session_json(&root, read_arg(id).trim()))
    })
}

/// 检索库体量快照（JSON：`{ok, entries, sessions, tasks, dbBytes, error}`）。
///
/// 只读；设置页 / 日志用它判断索引是否膨胀、是否需要重建。
#[no_mangle]
pub extern "C" fn lunac_library_stats() -> *mut c_char {
    ffi_str_guard("lunac_library_stats", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        match library::stats(&root) {
            Ok(stats) => {
                let mut value = stats.to_json();
                value["ok"] = serde_json::json!(true);
                to_c_string(value.to_string())
            }
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 认知库体量快照（JSON：`{ok,nodes,edges,proposals,pendingProposals,error}`）。
///
/// 只读；慢循环与设置页用它判断统一认知库是否需要维护。
#[no_mangle]
pub extern "C" fn lunac_mind_stats() -> *mut c_char {
    ffi_str_guard("lunac_mind_stats", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(mind_graph::stats_json(&root))
    })
}

/// 单次多跳认知检索：入参 JSON `{text,scope,project,allowedTools,limit}`。
///
/// 返回 `{ok,primary_nodes,linked_nodes,elapsed_ms,error}`；四条边界不变量
/// （边白名单 / Scope Firewall / 权限单调 / LTC 衰减）都在 `mind_graph` 里执行。
#[no_mangle]
pub extern "C" fn lunac_mind_query(req_json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_mind_query", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        let query = match mind_graph::MindQuery::from_json(&read_arg(req_json)) {
            Ok(query) => query,
            Err(reason) => {
                return to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        };
        match mind_graph::retrieve(&root, &query) {
            Ok(recall) => {
                let mut value = recall.to_json();
                value["ok"] = serde_json::json!(true);
                value["error"] = serde_json::json!("");
                to_c_string(value.to_string())
            }
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 待审提案列表：`status` 为空 / `all` 返回全部，否则按 `pending|approved|rejected` 过滤。
#[no_mangle]
pub extern "C" fn lunac_mind_proposals_list(status: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_mind_proposals_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(mind_graph::list_proposals_json(&root, &read_arg(status)))
    })
}

/// Human Sovereignty Gate：审批一条提案（`approve != 0` 原子晋升，否则拒绝）。
#[no_mangle]
pub extern "C" fn lunac_mind_proposal_review(id: *const c_char, approve: i32) -> *mut c_char {
    ffi_str_guard("lunac_mind_proposal_review", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(mind_graph::review_proposal_json(&root, &read_arg(id), approve != 0))
    })
}

/// 向量覆盖率快照（JSON：`{total_nodes,embedded_nodes,model,dim,backend}`）。
///
/// 只读；用于慢循环自检与设置页判断混合检索是否真的生效。
#[no_mangle]
pub extern "C" fn lunac_mind_embed_stats() -> *mut c_char {
    ffi_str_guard("lunac_mind_embed_stats", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({
                    "total_nodes": 0,
                    "embedded_nodes": 0,
                    "model": mind_embed::active_model(),
                    "dim": mind_embed::active_dim(),
                    "backend": mind_embed::backend_name(),
                })
                .to_string(),
            );
        };
        match mind_graph::embedding_stats_json(&root) {
            Ok(value) => to_c_string(value.to_string()),
            Err(reason) => to_c_string(
                json!({
                    "total_nodes": 0,
                    "embedded_nodes": 0,
                    "model": mind_embed::active_model(),
                    "dim": mind_embed::active_dim(),
                    "backend": mind_embed::backend_name(),
                    "error": reason,
                })
                .to_string(),
            ),
        }
    })
}

/// 回填 / 刷新 `mind_embeddings`：`{ok,reindexed,error}`。
///
/// 只补缺失或模型过期的节点，已有同模型向量不重复编码。
#[no_mangle]
pub extern "C" fn lunac_mind_reindex_embeddings() -> *mut c_char {
    ffi_str_guard("lunac_mind_reindex_embeddings", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "reindexed": 0, "error": "无法定位数据目录" }).to_string(),
            );
        };
        match mind_graph::reindex_embeddings(&root) {
            Ok(count) => to_c_string(json!({ "ok": true, "reindexed": count, "error": "" }).to_string()),
            Err(reason) => {
                to_c_string(json!({ "ok": false, "reindexed": 0, "error": reason }).to_string())
            }
        }
    })
}

/// 列出 `extensions/market/` 与 `extensions/local/` 下所有合法的 `capability-pack.json`。
///
/// 返回 `{ok,packs,error}`；每个包带完整清单字段 + `bucket` / `target_dir`。
#[no_mangle]
pub extern "C" fn lunac_packs_list() -> *mut c_char {
    ffi_str_guard("lunac_packs_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "packs": [], "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(capability_pack::list_packs_json(&root))
    })
}

/// 从本地目录原子安装一个能力包：入参是包目录（内含 `capability-pack.json`）。
///
/// 返回 `{ok,id,name,version,source,scope,target_dir,nodes_mounted,edges_mounted,error}`。
#[no_mangle]
pub extern "C" fn lunac_pack_install_local(dir_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pack_install_local", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        let source = read_arg(dir_path);
        let source = source.trim();
        if source.is_empty() {
            return to_c_string(json!({ "ok": false, "error": "能力包目录不能为空" }).to_string());
        }
        match capability_pack::install_pack_from_dir(&root, std::path::Path::new(source)) {
            Ok(receipt) => {
                let mut value = receipt.to_json();
                value["ok"] = json!(true);
                value["error"] = json!("");
                to_c_string(value.to_string())
            }
            Err(reason) => {
                to_c_string(json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 原子卸载一个能力包：摘掉 `pack:<id>:` 全部节点 / 边并删除安装目录。
///
/// 返回 `{ok,id,nodes_removed,edges_removed,dirs_removed,error}`。
#[no_mangle]
pub extern "C" fn lunac_pack_uninstall(pack_id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pack_uninstall", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        match capability_pack::uninstall_pack(&root, read_arg(pack_id).trim()) {
            Ok(receipt) => {
                let mut value = receipt.to_json();
                value["ok"] = json!(true);
                value["error"] = json!("");
                to_c_string(value.to_string())
            }
            Err(reason) => {
                to_c_string(json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 多镜像竞速：入参 JSON 数组（或 `{"urls":[...]}`），3 秒/镜像有界并行 HEAD。
///
/// 返回 `{ok,results:[{url,latency_ms,ok}],error}`，最快的健康镜像排在最前。
#[no_mangle]
pub extern "C" fn lunac_pack_race_mirrors(urls_json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pack_race_mirrors", || {
        to_c_string(capability_pack::race_mirrors_json(&read_arg(urls_json)))
    })
}

/// 系统强调色与深 / 浅色偏好（JSON：`accent` / `dark` / `source`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_system_theme() -> *mut c_char {
    ffi_str_guard("lunac_system_theme", || {
        to_c_string(appearance::system_theme_json())
    })
}

/// 已安装的主题包（JSON 数组；`<exe 根>/themes` 不存在 = `[]`，本函数不创建目录）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_themes() -> *mut c_char {
    ffi_str_guard("lunac_themes", || {
        // CMD-056：主题目录由迁移搬到 `runtime/themes`，读之前必须先把迁移跑完。
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::themes_json(&root))
    })
}

/// 主题目录（**不存在则创建**；「打开主题目录」入口用）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_themes_dir() -> *mut c_char {
    ffi_str_guard("lunac_themes_dir", || {
        // CMD-056：同上，先迁移再回报（本函数会**创建**目录，更要在正确的桶里建）。
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::themes_dir(&root))
    })
}

/// 当前主题 id（`config/appearance.json` 的 `themeId`；缺文件 = `default`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_appearance_theme() -> *mut c_char {
    ffi_str_guard("lunac_appearance_theme", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::theme_id(&root))
    })
}

/// 写主题 id（未知 id 收回到 `default`），返回 `{"ok":bool,"themeId":"…","error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_appearance_theme(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_set_appearance_theme", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match appearance::set_theme_id(&root, &read_arg(id)) {
            Ok(actual) => to_c_string(
                serde_json::json!({ "ok": true, "themeId": actual, "error": "" }).to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "themeId": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 外观配置快照（`config/appearance.json` 的合并结果，JSON 对象）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_appearance_config() -> *mut c_char {
    ffi_str_guard("lunac_appearance_config", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::config_json(&root))
    })
}

/// 合并写入外观配置（只覆盖传入的键），返回 `{"ok":bool,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_appearance_config(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_set_appearance_config", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "配置格式非法" }).to_string(),
            );
        };
        match appearance::save_config_patch(&root, &value) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 弹出系统文件对话框选背景图，返回选中的绝对路径（取消 / 失败 = 空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_appearance_pick_bg() -> *mut c_char {
    ffi_str_guard("lunac_appearance_pick_bg", || {
        to_c_string(appearance::pick_bg_image())
    })
}

/// 开机自启状态（JSON：`enabled` / `mechanism` / `stale` / `dev` / `supported`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_auto_start_info() -> *mut c_char {
    ffi_str_guard("lunac_auto_start_info", || {
        to_c_string(auto_start::info_json())
    })
}

/// 开启 / 关闭开机自启（`enabled` 非 0 = 开启）。
///
/// 返回空串 = 已生效；否则是**一句人话原因**（开发构建 / 权限不足 / 用户取消等），
/// 调用方据此把开关弹回原状态并显示原因。
#[no_mangle]
pub extern "C" fn lunac_auto_start_set(enabled: i32) -> *mut c_char {
    ffi_str_guard("lunac_auto_start_set", || {
        match auto_start::set_enabled(enabled != 0) {
            Ok(()) => to_c_string(String::new()),
            Err(reason) => {
                eprintln!("[lunac-autostart] 失败: {reason}");
                to_c_string(reason)
            }
        }
    })
}

/// 提权子进程入口（Dart `main()` 在建窗之前调用，随后以返回值作为退出码）。
#[no_mangle]
pub extern "C" fn lunac_auto_start_elevated(action: *const c_char) -> i32 {
    ffi_i32_guard("lunac_auto_start_elevated", || {
        auto_start::handle_elevated(&read_arg(action))
    })
}

/// 读剪贴板历史（JSON 数组；字段与 v1 相同：`clip_type` / `text` / `file_paths` / `time`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_history", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(clipboard_history::load_json(&root))
    })
}

/// 记一条剪贴板历史（去重 → 置顶 → 最多 30 条；空串 / 超长静默忽略）。
///
/// 返回 0 = 已处理，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history_append(text: *const c_char) -> i32 {
    ffi_i32_guard("lunac_clipboard_history_append", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match clipboard_history::append(&root, &read_arg(text)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-clip] 记录失败: {reason}");
                2
            }
        }
    })
}

/// 把一条已存在的记录提到最前（面板点击复制后调用）。
///
/// 返回 0 = 已处理，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history_promote(text: *const c_char) -> i32 {
    ffi_i32_guard("lunac_clipboard_history_promote", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match clipboard_history::promote(&root, &read_arg(text)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-clip] 置顶失败: {reason}");
                2
            }
        }
    })
}

/// 清空剪贴板历史（调用方负责二次确认）。
///
/// 返回 0 = 已清空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history_clear() -> i32 {
    ffi_i32_guard("lunac_clipboard_history_clear", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match clipboard_history::clear(&root) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-clip] 清空失败: {reason}");
                2
            }
        }
    })
}

/// 读全部备忘录（JSON 数组；字段同 v1：`id` / `text` / `tag` / `images` / `ts`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_memo_list() -> *mut c_char {
    ffi_str_guard("lunac_memo_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(memo::load_json(&root))
    })
}

/// 整体保存备忘录（清空全部 / 批量写入）。
///
/// 返回 0 = 已保存，1 = JSON 不是数组，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_save(entries: *const c_char) -> i32 {
    ffi_i32_guard("lunac_memo_save", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(entries)) else {
            return 1;
        };
        match memo::save_json(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 保存失败: {reason}");
                if reason.contains("数组") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 新增 / 覆盖一条备忘录（按 `id`；新条目插到最前）。
///
/// 返回 0 = 已保存，1 = 缺 id / text，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_upsert(entry: *const c_char) -> i32 {
    ffi_i32_guard("lunac_memo_upsert", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(entry)) else {
            return 1;
        };
        match memo::upsert(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 写入失败: {reason}");
                if reason.contains("缺") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 删除一条备忘录；不存在也算成功。返回 0 = 已处理，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_delete(id: *const c_char) -> i32 {
    ffi_i32_guard("lunac_memo_delete", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match memo::delete(&root, &read_arg(id)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 删除失败: {reason}");
                2
            }
        }
    })
}

/// 清空全部备忘录（调用方负责二次确认）。返回 0 = 已清空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_clear() -> i32 {
    ffi_i32_guard("lunac_memo_clear", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match memo::clear(&root) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 清空失败: {reason}");
                2
            }
        }
    })
}

/// 把剪贴板里的图片存进某条备忘录的图片目录（返回它的绝对路径）。
///
/// 入参 = 备忘录 id；返回 JSON：`{ "ok": bool, "path": "…", "error": "…" }`。
/// 图片统一落成 24 位 BMP（避免 32 位 DIB 的 alpha 让 Flutter 当成全透明）。
/// 面板负责再把 `path` 追加进该条目的 `images` 后写盘。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_memo_add_clipboard_image(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_memo_add_clipboard_image", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "path": "", "error": "找不到数据根目录" }).to_string(),
            );
        };
        match memo::save_clipboard_image(&root, &read_arg(id)) {
            Ok(path) => to_c_string(json!({ "ok": true, "path": path, "error": "" }).to_string()),
            Err(reason) => {
                eprintln!("[lunac-memo] 粘贴图片失败: {reason}");
                to_c_string(json!({ "ok": false, "path": "", "error": reason }).to_string())
            }
        }
    })
}

/// 读全部自定义工具定义（`<exe 根>/tools/*.json`，v1 `list_tool_files` 的同口径）。
///
/// 返回 JSON：`{ "entries": [...], "error": "…" }`；坏 JSON / 缺字段只把那一份标成
/// `valid: false`，目录读不了时 `entries` 为空并给出原因，**不 panic**。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_mcp_config() -> *mut c_char {
    ffi_str_guard("lunac_mcp_config", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(mcp_config::load_json(&root))
    })
}

/// 写入一条工具定义 / 删除一条（v1 `save_tool_file` / `delete_tool_file` 的等价物）。
///
/// 入参 JSON：`{ "action": "save", "filename"?, "content" }` 或
/// `{ "action": "delete", "filename" }`。返回 JSON：`{ "ok": bool, "error": "…" }`。
/// 写盘用临时文件 + rename；文件名只允许 `tools` 目录下的裸 `.json`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_mcp_config_save(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_mcp_config_save", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let result = match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => mcp_config::save_json(&root, &value),
            Err(e) => Err(format!("请求不是合法 JSON：{e}")),
        };
        match result {
            Ok(()) => to_c_string(json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => {
                eprintln!("[lunac-tools] 保存失败: {reason}");
                to_c_string(json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 远端 MCP 组入口（§待办 3-31 ①）：返回 `<exe 根>/config/mcp.json` 的绝对路径，
/// 文件不存在就先落一份空模板 `{"servers": []}`（已存在则一个字节都不动）。
///
/// 返回 `{ ok, path, error }`；界面拿到路径后交给系统默认编辑器打开。
#[no_mangle]
pub extern "C" fn lunac_mcp_config_file() -> *mut c_char {
    ffi_str_guard("lunac_mcp_config_file", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match mcp_config::ensure_remote_file(&root) {
            Ok(path) => to_c_string(
                json!({ "ok": true, "path": path.to_string_lossy(), "error": "" }).to_string(),
            ),
            Err(reason) => {
                eprintln!("[lunac-tools] 准备 mcp.json 失败: {reason}");
                to_c_string(json!({ "ok": false, "path": "", "error": reason }).to_string())
            }
        }
    })
}

/// 列出 `<exe 根>/skills` 下的技能（v1「设置 · AI · 技能」组的读半边）。
///
/// 返回 JSON：`{ "entries": [...], "error": "…" }`；`entries[]` 字段
/// `key` / `name` / `description` / `fork` / `bytes` / `valid`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_skills() -> *mut c_char {
    ffi_str_guard("lunac_skills", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::list_json(&root))
    })
}

/// 读一份技能的 `SKILL.md` 原文：入参是 key，返回 `{ ok, key, content, error }`。
#[no_mangle]
pub extern "C" fn lunac_skills_read(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_read", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::read_json(&root, &read_arg(key)))
    })
}

/// 写入 / 覆盖一份技能：入参 `{ "key": "…", "content": "…" }`，返回 `{ ok, key, error }`。
///
/// `key` 只允许 `[A-Za-z0-9_-]`；写入走临时文件 + rename。
#[no_mangle]
pub extern "C" fn lunac_skills_save(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_save", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(skills_admin::save_json(&root, &value)),
            Err(error) => to_c_string(
                json!({ "ok": false, "key": "", "error": format!("请求不是合法 JSON：{error}") })
                    .to_string(),
            ),
        }
    })
}

/// 扫一份技能正文（安装前的安全闸，§待办 3-28.9）：入参是 `SKILL.md` 原文，
///
/// 返回 `{ risk: "safe"|"warn"|"danger", bytes, findings:[{code,severity,line,excerpt,why}] }`。
/// 判定只有这一处（安装流程与界面上的「检查」按钮共用）。
#[no_mangle]
pub extern "C" fn lunac_skill_scan(content: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skill_scan", || {
        to_c_string(skill_scan::scan_json(&read_arg(content)))
    })
}

/// 删除一份技能（整个 `skills/<key>` 目录）：入参是 key，返回 `{ ok, key, error }`。
#[no_mangle]
pub extern "C" fn lunac_skills_delete(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_delete", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::delete_json(&root, &read_arg(key)))
    })
}

/// 「精选」技能索引 + 与已装技能的比对（§待办 3-28.9 ①）。
///
/// 返回 `{ ok, version, updated, entries[], error }`；每条 `status` 是
/// `installed` / `outdated` / `missing`。清单来自随包分发的 `skills/curated.json`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_skills_curated() -> *mut c_char {
    ffi_str_guard("lunac_skills_curated", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::curated_json(&root))
    })
}

/// 从「精选」安装 / 修复一份技能：入参 `{ key, overwrite, acceptScan, acceptPermissions }`。
///
/// 与 URL 安装走**同一条**安装闸（哈希 / 危险扫描 / 权限 diff / 审计），只是来源换成
/// 随包只读镜像（不联网）。回执形状与 `lunac_skills_install` 完全一致。
#[no_mangle]
pub extern "C" fn lunac_skills_install_curated(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_install_curated", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(skills_admin::install_curated_json(&root, &value)),
            Err(error) => to_c_string(
                json!({ "ok": false, "key": "", "error": format!("请求不是合法 JSON：{error}") })
                    .to_string(),
            ),
        }
    })
}

/// 从 raw URL 安装一份技能：入参 `{ "key": "…", "url": "https://…", "overwrite": bool }`。
///
/// 返回 `{ ok, key, bytes, name, exists, scan, scanBlocked, error }`；`exists=true` 表示同名
/// 技能已存在、等用户确认覆盖后再带 `overwrite=true` 重发。只收 `https://`，下载时就地卡
/// 128 KiB。**安装前过安全扫描**（`skill_scan`）：命中 `danger` 时回 `scanBlocked=true`
/// 且不落盘，用户看过检查结果后带 `acceptScan=true` 重发才装。
#[no_mangle]
pub extern "C" fn lunac_skills_install(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_install", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(skills_admin::install_json(&root, &value)),
            Err(error) => to_c_string(
                json!({
                    "ok": false,
                    "key": "",
                    "bytes": 0,
                    "name": "",
                    "exists": false,
                    "error": format!("请求不是合法 JSON：{error}"),
                })
                .to_string(),
            ),
        }
    })
}

/// 读取一份工具定义的原始 JSON 文本（v1 `read_tool_file`）。
///
/// 返回 JSON：`{ "ok": bool, "content": "…", "error": "…" }`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_tool_read(filename: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tool_read", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(mcp_config::read_file_json(&root, &read_arg(filename)))
    })
}

/// 翻译词典底座（缓存 → MyMemory + 有道）。
///
/// 返回 JSON 字符串：成功时字段与 v1 `TranslateResult` 一致
/// （`text` / `from` / `to` / `source` / `cached` / `translation` / `phonetic` /
/// `explains` / `examples[]`）；失败时是 `{"error": "…"}`（空输入 / 超长 / 网络组件不可用）。
/// 联网失败按 v1 口径降级为 `source: "none"`，**不会 panic**。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_translate_lookup(
    text: *const c_char,
    from: *const c_char,
    to: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_translate_lookup", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match translate::lookup(&root, &read_arg(text), &read_arg(from), &read_arg(to)) {
            Ok(result) => to_c_string(serde_json::to_string(&result).unwrap_or_else(|_| {
                r#"{"error":"译文序列化失败"}"#.to_string()
            })),
            Err(reason) => {
                eprintln!("[lunac-translate] 词典查询失败: {reason}");
                to_c_string(translate_error_json(&reason))
            }
        }
    })
}

/// 翻译模型补漏（**会花钱**，只在用户点按钮时调用；复用 `config/ai.json`）。
///
/// 返回形状与 [`lunac_translate_lookup`] 相同；失败时 `{"error": "…"}`，
/// 文案只说「哪一步没成 + 用户能做什么」。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_translate_ai(
    text: *const c_char,
    from: *const c_char,
    to: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_translate_ai", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match translate::ai(&root, &read_arg(text), &read_arg(from), &read_arg(to)) {
            Ok(result) => to_c_string(serde_json::to_string(&result).unwrap_or_else(|_| {
                r#"{"error":"译文序列化失败"}"#.to_string()
            })),
            Err(reason) => {
                eprintln!("[lunac-translate] AI 补漏失败: {reason}");
                to_c_string(translate_error_json(&reason))
            }
        }
    })
}

/// 文件转换计划：`kind` / `targets[]` / `error` / `engine` / `engineFound`（JSON 对象）。
///
/// `kind` = image / audio / video / pdf / unknown；`targets` 已去掉源扩展名本身；
/// 后缀不支持时 `targets` 为空且 `error` 是一句人话；找不到引擎不算不能转，
/// 只把 `engineFound` 置 false（面板据此禁用按钮并显示装法）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_plan(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_convert_plan", || {
        let plan = convert::plan(&read_arg(path));
        to_c_string(serde_json::to_string(&plan).unwrap_or_else(|_| {
            r#"{"kind":"unknown","targets":[],"error":"转换计划序列化失败","engine":"","engineFound":false}"#
                .to_string()
        }))
    })
}

/// 执行一次文件转换：`ok` / `outputPath` / `error`（JSON 对象）。
///
/// 阻塞到子进程结束（分钟级），Dart 侧必须放进后台 isolate；
/// 失败不 panic，`error` 里带引擎 stderr 摘要（最多 500 字符）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_run(
    src: *const c_char,
    target: *const c_char,
    out_dir: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_convert_run", || {
        match convert::run(&read_arg(src), &read_arg(target), &read_arg(out_dir)) {
            Ok(output) => to_c_string(
                serde_json::json!({ "ok": true, "outputPath": output, "error": "" }).to_string(),
            ),
            Err(reason) => {
                eprintln!("[lunac-convert] 转换失败: {reason}");
                to_c_string(
                    serde_json::json!({ "ok": false, "outputPath": "", "error": reason }).to_string(),
                )
            }
        }
    })
}

/// 当前转换进度：`running` / `percent`（`-1` = 不知道总时长）/ `totalMs` / `cancelled`。
///
/// Dart 侧每 300ms 轮询一次（C ABI 没有事件总线）；只读内存状态，不阻塞。
#[no_mangle]
pub extern "C" fn lunac_convert_progress() -> *mut c_char {
    ffi_str_guard("lunac_convert_progress", || {
        to_c_string(convert::progress_json())
    })
}

/// 取消当前转换（按 pid 杀 ffmpeg 进程树 + 删半成品）。没有在跑时是 no-op。
#[no_mangle]
pub extern "C" fn lunac_convert_cancel() -> *mut c_char {
    ffi_str_guard("lunac_convert_cancel", || {
        match convert::cancel() {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 按页签弹多选文件框（v1 转换窗口的「点击输入框选文件」）。
///
/// 入参是页签 kind（`pdf` / `video` / `extract` / `audio`）；返回 JSON 数组。
/// 取消 = 空数组。返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_pick_files(kind: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_convert_pick_files", || {
        let files = convert::pick_inputs(&read_arg(kind));
        to_c_string(serde_json::to_string(&files).unwrap_or_else(|_| "[]".to_string()))
    })
}

/// 弹系统的「选择文件夹」对话框（转换保存目录）。返回路径字符串；取消 = 空串。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_pick_out_dir() -> *mut c_char {
    ffi_str_guard("lunac_convert_pick_out_dir", || {
        to_c_string(convert::pick_out_dir())
    })
}

/// OCR 引擎状态：`installed` / `enginePath` / `searchPaths`（JSON 对象字符串）。
///
/// 面板据此决定「开始识别」是否可用，并在未安装时列出搜索过的路径。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_status() -> *mut c_char {
    ffi_str_guard("lunac_ocr_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(ocr::status_json(&root))
    })
}

/// OCR 单图识别：起 PaddleOCR-json 子进程，返回 `text` / `lines[]` / `error`。
///
/// `text` = 按行合并的结果；`error` 为空 = 成功（可能图里没有文字）。
/// 失败不 panic，只把「哪一步没成 + 用户能做什么」放进 `error`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_image(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_ocr_image", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match ocr::recognize_image(&root, read_arg(path).trim(), "chs") {
            Ok(lines) => to_c_string(
                serde_json::json!({
                    "text": lines.join("\n"),
                    "lines": lines,
                    "error": serde_json::Value::Null,
                })
                .to_string(),
            ),
            Err(reason) => {
                eprintln!("[lunac-ocr] 识别失败: {reason}");
                to_c_string(
                    serde_json::json!({
                        "text": "",
                        "lines": Vec::<String>::new(),
                        "error": reason,
                    })
                    .to_string(),
                )
            }
        }
    })
}

/// OCR「选择文件」：系统单选框（图片过滤）。返回路径；取消 = 空串。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_pick_image() -> *mut c_char {
    ffi_str_guard("lunac_ocr_pick_image", || {
        to_c_string(ocr::pick_image())
    })
}

/// OCR「截屏识别」：拉起系统截图浮层并等剪贴板出现新图（阻塞，最长 `timeout_ms`）。
///
/// 返回 JSON：`{"path":"...","error":""}`。要等用户框选，Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_capture_screen(timeout_ms: u64) -> *mut c_char {
    ffi_str_guard("lunac_ocr_capture_screen", || {
        let timeout = std::time::Duration::from_millis(timeout_ms.clamp(5_000, 120_000));
        to_c_string(ocr::capture_screen(timeout))
    })
}

/// 本地音乐：添加 / 移除曲库目录 + 选择目录。
///
/// v1 的「本地音乐」用 `media_lib.rs` 的 `roots` 表管理曲库（`<exe 根>/ModuleData/music/media.db`）；
/// v2 的读写实现已在 `music.rs`，这里只是把它交给面板（此前没有入口）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_add_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_add_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match music::add_root(&root, &read_arg(path)) {
            Ok(normalized) => {
                to_c_string(json!({ "ok": true, "path": normalized, "error": "" }).to_string())
            }
            Err(reason) => to_c_string(json!({ "ok": false, "path": "", "error": reason }).to_string()),
        }
    })
}

/// 移除曲库目录（幂等）。返回 JSON：`{ ok, error }`。
#[no_mangle]
pub extern "C" fn lunac_music_remove_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_remove_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match music::remove_root(&root, &read_arg(path)) {
            Ok(()) => to_c_string(json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 弹系统的「选择文件夹」（曲库目录）。取消 = 空串。
#[no_mangle]
pub extern "C" fn lunac_music_pick_root() -> *mut c_char {
    ffi_str_guard("lunac_music_pick_root", || {
        to_c_string(convert::pick_dir_with_title("选择音乐曲库目录"))
    })
}

/// 弹系统的「选择文件夹」（AI 工作区）。取消 = 空串。
///
/// 与曲库目录共用 `convert::pick_dir_with_title`（同一个 shell32 手写 ABI）——
/// 不为了选目录再抄一份对话框代码（`forbidden.md` §禁用 62）。
#[no_mangle]
pub extern "C" fn lunac_pick_workspace() -> *mut c_char {
    ffi_str_guard("lunac_pick_workspace", || {
        to_c_string(convert::pick_dir_with_title("选择工作区目录"))
    })
}

/// 工作区指纹（命令类产出识别，§待办 3-28.13 ②）。返回
/// `{ok, truncated, entries:{相对路径:"大小:改动ms"}}`；抓帧只看元数据、不读内容。
#[no_mangle]
pub extern "C" fn lunac_workspace_fingerprint() -> *mut c_char {
    ffi_str_guard("lunac_workspace_fingerprint", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::workspace_fingerprint_json(&root))
    })
}

/// 本地音乐媒体库（JSON：`tracks[]` / `roots[]` / `error`）。
///
/// 扫描 v1 用户添加过的曲库目录（`<exe 根>\ModuleData\music\media.db` 的 `roots` 表）
/// 与系统音乐目录；曲目含标题 / 艺术家 / 专辑 / 时长 / 路径 / 缓存封面绝对路径。
/// 可能耗秒级（读标签），Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_library() -> *mut c_char {
    ffi_str_guard("lunac_music_library", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music::library_json(&root))
    })
}

/// 同名 `.lrc` 歌词（JSON：`lines[]`（`timeMs` / `text`）/ `error`）。
///
/// 入参是**音频文件路径**；同目录同名 `.lrc` 存在时解析，不存在时 `lines` 为空
/// 且 `error` 为 null（面板显示「未找到歌词」）。编码容错见 `music::decode_lyrics_bytes`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_lyrics(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_lyrics", || {
        to_c_string(music::lyrics_json(&read_arg(path)))
    })
}

/// 在线歌词（LRCLIB → LRCLIB 搜索 → 网易云兜底，与 v1 三级口径一致）。
///
/// 入参 JSON：`{"title":"…","artist":"…","album":"…","duration":238.0}`（专辑 / 时长可省）。
/// 返回 JSON：`found / instrumental / source / track / artist / album / duration /
/// lines[]（timeMs, text，直接复用本地 LRC 的时间轴口径）/ plain / error`。
///
/// 会**发网络请求**（超时 8s）：Dart 侧在 worker isolate 里调，不冻 UI。
/// 三级全落空是 `found:false` + `error:null` —— 那是「没找到歌词」，不是错误。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_lyrics_online(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_lyrics_online", || {
        to_c_string(music_online::online_lyrics_json(&read_arg(json)))
    })
}

/// Spotify 在线库状态：是否已连接 / 账号名 / 429 硬闸 / 回调地址。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_state() -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_state", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::state_json(&root))
    })
}

/// 开始 Spotify 授权（PKCE）：起环回回调 + 打开浏览器，立即返回授权链接。
///
/// 结果由面板轮询 `lunac_music_spotify_state` 的 `connected` / `pending` 得到。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_connect() -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_connect", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::connect_json(&root))
    })
}

/// 断开 Spotify（清空本地令牌；`config/music.json` 里的其它键保留）。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_disconnect() -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_disconnect", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::disconnect_json(&root))
    })
}

/// Spotify Web API 通用调用：`{action, …}` → `{ok, error, data}`。
///
/// `action`：`status` / `playlists` / `playlist_tracks` / `queue` / `liked` / `devices` /
/// `search` / `control` / `play` / `transfer` / `resume`。
/// **会发网络请求**（超时 15s）：Dart 侧在 worker isolate 里调。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_call(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_call", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::call_json(&root, &read_arg(json)))
    })
}

/// 保存「自己的 Client ID / 回调端口」：入参 `{clientId?, port?}` → `{ok,error}`。
///
/// 两个字段都是可选的（缺省 = 别动）；换 Client ID 或端口会清掉旧令牌。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_config(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_config", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "参数不是合法 JSON" }).to_string(),
            );
        };
        let client_id = value.get("clientId").and_then(|v| v.as_str());
        let port = match value.get("port") {
            None | Some(serde_json::Value::Null) => None,
            Some(item) => match item.as_u64().and_then(|n| u16::try_from(n).ok()) {
                Some(n) => Some(n),
                None => {
                    return to_c_string(
                        serde_json::json!({ "ok": false, "error": "端口不合法（要 1024–65535）" })
                            .to_string(),
                    )
                }
            },
        };
        match music_spotify::save_settings(&root, client_id, port) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "error": reason }).to_string(),
            ),
        }
    })
}

/// 自定义队列（`config/music-queues.json`）：`queues[]` / `error`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_queues() -> *mut c_char {
    ffi_str_guard("lunac_music_queues", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music::queues_json(&root))
    })
}

/// 覆盖写全部自定义队列（入参 `{"queues":[{id,name,paths}]}`）。
///
/// 返回 `{ok,error,queues[]}`（收敛后的队列回给面板直接采用）。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_save_queues(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_save_queues", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match music::save_queues(&root, &read_arg(json)) {
            Ok(queues) => to_c_string(
                serde_json::json!({ "ok": true, "error": "", "queues": queues }).to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "error": reason, "queues": [] }).to_string(),
            ),
        }
    })
}

/// 导入 `.m3u/.m3u8/.pls`：返回 `{ok,canceled,name,paths[],error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_import_playlist() -> *mut c_char {
    ffi_str_guard("lunac_music_import_playlist", || {
        to_c_string(music::import_playlist_json())
    })
}

/// 解析应用内选择器选中的播放列表路径：返回 `{ok,canceled,name,paths[],error}`。
#[no_mangle]
pub extern "C" fn lunac_music_import_playlist_path(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_import_playlist_path", || {
        to_c_string(music::import_playlist_path_json(&read_arg(path)))
    })
}

/// 弹出多选框选音频文件（新建队列）：返回 `{ok,paths[],error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_pick_files() -> *mut c_char {
    ffi_str_guard("lunac_music_pick_files", || {
        to_c_string(music::pick_audio_files_json())
    })
}

// ── 本地媒体库的 v1 形态（SQLite + 后台扫描线程，`media_lib.rs`）──
//
// 面板打开时只查库（不重新解析几千个文件的标签）；扫描是后台线程 + 进度轮询；
// 删曲目连索引与封面缓存一起删。库文件与表结构**与 v1 同一份**。

/// 曲库目录列表（含每个目录的曲目数与「目录还在不在」）：`{ok,error,roots[]}`。
#[no_mangle]
pub extern "C" fn lunac_media_roots() -> *mut c_char {
    ffi_str_guard("lunac_media_roots", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::roots_json(&root))
    })
}

/// 添加曲库目录（**不立刻扫描**）：`{ok,error,roots[]}`。
#[no_mangle]
pub extern "C" fn lunac_media_add_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_add_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::add_root_json(&root, &read_arg(path)))
    })
}

/// 移除曲库目录（连同它的曲目）；扫描进行中拒绝（`ERR_SCAN_RUNNING`）。
#[no_mangle]
pub extern "C" fn lunac_media_remove_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_remove_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::remove_root_json(&root, &read_arg(path)))
    })
}

/// 开始扫描（后台线程，立刻返回）。入参空串 = 扫全部。
#[no_mangle]
pub extern "C" fn lunac_media_scan_start(root_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_scan_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::scan_start_json(&root, &read_arg(root_path)))
    })
}

/// 扫描进度（界面 500ms 轮询一次；不扫时拿到上一次的结果）。
#[no_mangle]
pub extern "C" fn lunac_media_scan_status() -> *mut c_char {
    ffi_str_guard("lunac_media_scan_status", || {
        to_c_string(media_lib::scan_status_json())
    })
}

/// 查曲目：`{ok,error,total,items[]}`（`total` 不受 `limit` 影响）。
#[no_mangle]
pub extern "C" fn lunac_media_tracks(
    root_path: *const c_char,
    query: *const c_char,
    limit: i32,
) -> *mut c_char {
    ffi_str_guard("lunac_media_tracks", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let limit = if limit <= 0 { 1000 } else { limit as u32 };
        to_c_string(media_lib::tracks_json(
            &root,
            &read_arg(root_path),
            &read_arg(query),
            limit,
        ))
    })
}

/// 从库里删除单个文件（磁盘文件 + 索引 + 封面缓存）：`{ok,error}`。
#[no_mangle]
pub extern "C" fn lunac_media_delete_file(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_delete_file", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::delete_file_json(&root, &read_arg(path)))
    })
}

/// 弹「打开」选一份播放列表（`.m3u/.m3u8/.pls`）：`{ok,path}`（空串 = 取消）。
#[no_mangle]
pub extern "C" fn lunac_media_pick_playlist() -> *mut c_char {
    ffi_str_guard("lunac_media_pick_playlist", || {
        to_c_string(media_lib::pick_playlist_json())
    })
}

/// 读一份播放列表文件的曲目（**不入库**）：`{ok,error,name,total,items[]}`。
#[no_mangle]
pub extern "C" fn lunac_media_playlist(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_playlist", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::playlist_json(&root, &read_arg(path)))
    })
}

// ── 调音（v1 `player.rs` 的控制面；DSP 内核直接用 `tuning-engine`）──────────
//
// 全部返回 `{ok, error, data}`；`data` 是同一份 `TuningDto`（含频响曲线）。
// `data` 里字段为 camelCase（`preampDb` / `bassDb` / `filter.freq_hz` 除外 ——
// 滤波器段与磁盘 / 引擎同形，保持 snake_case，避免三层各翻一次）。

/// 读调音状态（配置 + 用户预设 + 频响曲线）。
#[no_mangle]
pub extern "C" fn lunac_tuning_get() -> *mut c_char {
    ffi_str_guard("lunac_tuning_get", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::get_json(&root))
    })
}

/// 只改总开关（不重置链）。`enabled != 0` = 开。
#[no_mangle]
pub extern "C" fn lunac_tuning_set_enabled(enabled: i32) -> *mut c_char {
    ffi_str_guard("lunac_tuning_set_enabled", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::set_enabled_json(&root, enabled != 0))
    })
}

/// 整条链重置成某条预设，并设置开关（v1 `player_tuning_set`）。
#[no_mangle]
pub extern "C" fn lunac_tuning_set_preset(enabled: i32, preset: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_set_preset", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::set_preset_json(&root, enabled != 0, &read_arg(preset)))
    })
}

/// 把一条预设整条展开进来（开关不动）。
#[no_mangle]
pub extern "C" fn lunac_tuning_apply_preset(preset: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_apply_preset", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::apply_preset_json(&root, &read_arg(preset)))
    })
}

/// 覆盖整条链（入参 camelCase JSON，`preset` 变 `custom`；合法性由引擎校验）。
#[no_mangle]
pub extern "C" fn lunac_tuning_set_chain(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_set_chain", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::set_chain_json(&root, &read_arg(json)))
    })
}

/// 把当前链存成用户预设（`overwrite != 0` 才允许覆盖同名）。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_save(name: *const c_char, overwrite: i32) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_save", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_save_json(&root, &read_arg(name), overwrite != 0))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_preset_delete(name: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_delete", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_delete_json(&root, &read_arg(name)))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_preset_rename(from: *const c_char, to: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_rename", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_rename_json(&root, &read_arg(from), &read_arg(to)))
    })
}

/// 导入预设文件（**导入即应用**）。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_import(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_import", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_import_json(&root, &read_arg(path)))
    })
}

/// 导出当前链到预设文件。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_export(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_export", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_export_json(&root, &read_arg(path)))
    })
}

/// A / B 两槽各自有没有快照。
#[no_mangle]
pub extern "C" fn lunac_tuning_ab_state() -> *mut c_char {
    ffi_str_guard("lunac_tuning_ab_state", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::ab_state_json(&root))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_ab_save(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_ab_save", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::ab_save_json(&root, &read_arg(slot)))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_ab_apply(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_ab_apply", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::ab_apply_json(&root, &read_arg(slot)))
    })
}

/// 弹「打开」选一个预设文件：`{ok,canceled,path,error}`（取消不是错误）。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_pick() -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_pick", || {
        to_c_string(tuning::pick_preset_json())
    })
}

/// 弹「另存为」选导出位置：`{ok,canceled,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_pick_save() -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_pick_save", || {
        to_c_string(tuning::pick_export_json())
    })
}

/// 弹「打开」选卷积脉冲响应（WAV）：`{ok,canceled,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_tuning_pick_ir() -> *mut c_char {
    ffi_str_guard("lunac_tuning_pick_ir", || {
        to_c_string(tuning::pick_ir_json())
    })
}

/// **实时测量**一次「最终送到硬件的频响」（WASAPI 回环，约 6 秒，**会出声**）。
///
/// 结果 `data`：`{sampleRate,freqs,db,chainDb,refDb,coverage,elapsedMs}`
/// （`chainDb` = 仅自身链，**这条**才该跟合成曲线对齐）。
/// 这是阻塞调用（两趟各 ~2 秒）⇒ Dart 侧必须放 `Isolate.run`。
#[no_mangle]
pub extern "C" fn lunac_tuning_measure() -> *mut c_char {
    ffi_str_guard("lunac_tuning_measure", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match tuning_probe::measure(&root) {
            Ok(data) => to_c_string(
                serde_json::json!({ "ok": true, "error": "", "data": data }).to_string(),
            ),
            Err(error) => to_c_string(
                serde_json::json!({ "ok": false, "error": error, "data": null }).to_string(),
            ),
        }
    })
}

// ── 本地播放（v1 `player.rs` 的出声层；DSP 链挂在解码后、出声前）──
//
// 全部返回 `{ok, error, data}`，`data` 是同一份 `PlayerDto`
// （`active/playing/path/positionMs/durationMs/volume/video`）。
// 之前 v2 用 Dart 的 `just_audio` 出声 —— 那是**架构级缺口**：
// 调音链必须改样本流，样本在 Rust 侧才拿得到（见 player.rs 文件头）。

/// 播放一个本地文件（会先停掉上一首；调音链按当前配置自动挂上）。
///
/// `autoplay != 0` = 装好就开声；`0` = 装好但停在首帧（面板自己再 `resume`）。
#[no_mangle]
pub extern "C" fn lunac_player_play(path: *const c_char, autoplay: i32) -> *mut c_char {
    ffi_str_guard("lunac_player_play", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(player::play_json(&root, &read_arg(path), autoplay != 0))
    })
}

#[no_mangle]
pub extern "C" fn lunac_player_pause() -> *mut c_char {
    ffi_str_guard("lunac_player_pause", || {
        to_c_string(player::pause_json())
    })
}

#[no_mangle]
pub extern "C" fn lunac_player_resume() -> *mut c_char {
    ffi_str_guard("lunac_player_resume", || {
        to_c_string(player::resume_json())
    })
}

#[no_mangle]
pub extern "C" fn lunac_player_stop() -> *mut c_char {
    ffi_str_guard("lunac_player_stop", || {
        to_c_string(player::stop_json())
    })
}

/// 拖动进度（毫秒；越界由 `rodio` 饱和到 `[0, duration]`）。
///
/// seek 会顺带**复位调音链的滤波器状态**（否则旧样本的尾音会拖进新位置）。
#[no_mangle]
pub extern "C" fn lunac_player_seek(position_ms: u64) -> *mut c_char {
    ffi_str_guard("lunac_player_seek", || {
        to_c_string(player::seek_json(position_ms))
    })
}

/// 音量（0..1，越界夹紧并记住，下一首沿用）。
#[no_mangle]
pub extern "C" fn lunac_player_volume(value: f64) -> *mut c_char {
    ffi_str_guard("lunac_player_volume", || {
        to_c_string(player::volume_json(value as f32))
    })
}

/// 当前播放状态（面板轮询进度用；没有会话时也返回 `data`，只是 `active=false`）。
#[no_mangle]
pub extern "C" fn lunac_player_status() -> *mut c_char {
    ffi_str_guard("lunac_player_status", || {
        to_c_string(player::status_json())
    })
}

/// 代理状态：系统代理（是否开启 / 地址）/ 本地服务（未接入 / 端口）/ mihomo 内核
/// （是否可用 / 搜索路径）。JSON 对象字符串。
///
/// 本函数只**读**系统代理，不改任何设置。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_status() -> *mut c_char {
    ffi_str_guard("lunac_proxy_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::status_json(&root))
    })
}

/// 开关 Windows 系统代理：`enabled != 0` = 开启（`server` 只在开启时使用）。
///
/// 返回 JSON：`ok` / `error` / `system`（失败时 `system` 仍是实际状态）。
/// 首次开启会备份系统原值，关闭时还原；没有备份时关闭是**空操作**并给出原因。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
/// 启动时修复「系统代理还指着本机、引擎却已经没了」的残留（避免所有网站连不上）。
#[no_mangle]
pub extern "C" fn lunac_proxy_repair_stale() -> *mut c_char {
    ffi_str_guard("lunac_proxy_repair_stale", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::repair_stale_local(&root))
    })
}

/// TUN 状态：驱动是否安装、是否已提权、会话是否在跑、会话端口与出站接口。
///
/// 纯读：不加载 DLL、不改任何全局状态 —— 面板每次刷新都会调它。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_status() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(native_proxy::tun_status_json(&root))
    })
}

/// 开启 TUN 模式（需要管理员权限 + `wintun.dll` + 引擎已在跑）。
/// 返回 `{ok, error}`；失败原因直接可展示。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_start() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(native_proxy::tun_start_json(&root))
    })
}

/// 关闭 TUN 模式（幂等；同时清掉残留的 /1 路由并把出站绑定归零）。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_stop() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_stop", || {
        to_c_string(native_proxy::tun_stop_json())
    })
}

/// 安装 `wintun.dll`（下载官方包 → 校验 SHA-256 → 解包 → 原子写入）。
///
/// 这条会走网络，耗时可达数十秒，Dart 侧**必须**放在 isolate 里调（见 `isolate_jobs.dart`）。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_install_driver() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_install_driver", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(native_proxy::tun_install_driver_json(&root))
    })
}

/// 以管理员身份重启本程序（UAC 弹窗）；用户点「否」时回 `{ok:false, error}` 而不是崩溃。
#[no_mangle]
pub extern "C" fn lunac_proxy_relaunch_elevated() -> *mut c_char {
    ffi_str_guard("lunac_proxy_relaunch_elevated", || {
        to_c_string(native_proxy::relaunch_elevated_json())
    })
}

/// 强制关闭系统代理（不依赖备份；引擎起不来时的兜底）。
#[no_mangle]
pub extern "C" fn lunac_proxy_force_disable() -> *mut c_char {
    ffi_str_guard("lunac_proxy_force_disable", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::force_disable_local(&root))
    })
}

/// 拉取订阅地址（http / https）并返回正文 JSON：`{ok, error, text}`。
///
/// 面板的「订阅链接」输入走这一条 FFI，而不是在 Dart 里自己发 HTTP：
/// 代理设置、UA、超时、重定向与回环绕行都与规则集拉取保持同一套口径。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_fetch_subscription(url: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_fetch_subscription", || {
        let url = read_arg(url);
        to_c_string(proxy::fetch_subscription_json(&url))
    })
}

#[no_mangle]
pub extern "C" fn lunac_proxy_system_set(enabled: i32, server: *const c_char) -> *mut c_char {    ffi_str_guard("lunac_proxy_system_set", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::set_system_json(&root, enabled != 0, &read_arg(server)))
    })
}

/// 启动自研代理引擎。入参 JSON：
/// `{"links":["ss://…","trojan://…"], "port":7890, "active":0, "mode":"rule",
///   "ruleMode":"blacklist", "ruleDomains":["baidu.com"], "rules":["MATCH,PROXY"]}`
/// （`links` 也可换成 `subscription` = 整段 base64 订阅）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_start(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_start", || {
        ensure_data_root();
        to_c_string(native_proxy::start_json(&read_arg(json)))
    })
}

/// 停止自研代理引擎。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_stop() -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_stop", || {
        ensure_data_root();
        to_c_string(native_proxy::stop_json())
    })
}

/// 自研代理引擎状态（运行 / 端口 / 节点 / 跳过原因）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_status() -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_status", || {
        ensure_data_root();
        to_c_string(native_proxy::status_json())
    })
}

/// 切换节点（运行中即刻生效）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_select(index: u32) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_select", || {
        ensure_data_root();
        to_c_string(native_proxy::select_json(index as usize))
    })
}

/// 节点时延（重建期为 TCP 连通耗时；`scope:"tcp"` 如实标注）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_delay(index: u32) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_delay", || {
        ensure_data_root();
        to_c_string(native_proxy::delay_json(index as usize))
    })
}

/// 节点清单（面板展示用）。
#[no_mangle]
pub extern "C" fn lunac_proxy_nodes() -> *mut c_char {
    ffi_str_guard("lunac_proxy_nodes", || {
        ensure_data_root();
        to_c_string(native_proxy::proxies_json())
    })
}

/// 最近 `limit` 条请求日志（JSON 数组，按时间正序；面板每 2s 取 200 条）。
///
/// 每条：`{"host":"…","port":443,"route":"node|direct|rejected","detail":"订阅 · 香港 01"}`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_requests(limit: u32) -> *mut c_char {
    ffi_str_guard("lunac_proxy_requests", || {
        ensure_data_root();
        let limit = if limit == 0 { 200 } else { limit as usize };
        to_c_string(native_proxy::requests_json(limit))
    })
}

/// 切换模式（`rule` 规则模式 / `global` 全局代理）。运行中即刻生效。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_mode(mode: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_mode", || {
        ensure_data_root();
        to_c_string(native_proxy::set_mode_json(&read_arg(mode)))
    })
}

/// 出口地区（经当前节点取 `ipinfo.io/country`；失败如实报错）。
/// JSON：`{"ok":true,"country":"JP","error":""}`。
#[no_mangle]
pub extern "C" fn lunac_proxy_exit_info() -> *mut c_char {
    ffi_str_guard("lunac_proxy_exit_info", || {
        ensure_data_root();
        to_c_string(native_proxy::exit_json())
    })
}

/// 自定义服务器字段 → 分享链接（面板的「服务器导入 → 自定义服务器」用）。
/// 入参 JSON：`{"kind":"ss|trojan|vless","name":…,"server":…,"port":…,
/// "password":…,"method":…,"uuid":…}`；返回 `{"ok","link","name","kind","error"}`。
#[no_mangle]
pub extern "C" fn lunac_proxy_custom_link(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_custom_link", || {
        ensure_data_root();
        to_c_string(native_proxy::build_custom_link_json(&read_arg(json)))
    })
}

/// 已装插件清单（扫 `<exe 根>/Modules`）。JSON：`entries[]` / `dir` / `error`。
///
/// 坏包也会列出来（`valid: false` + `error` 原样带回）—— 否则用户只会看到插件
/// 「莫名其妙消失」。返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_market_installed() -> *mut c_char {
    ffi_str_guard("lunac_market_installed", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let entries = plugin_market::list_installed(&dir);
        to_c_string(
            json!({
                "entries": entries,
                "dir": dir.to_string_lossy(),
                "error": "",
            })
            .to_string(),
        )
    })
}

/// 远端插件索引（https，只读；按 `config/plugins/registry.json` 走镜像回退）。
///
/// JSON：`entries[]` / `error`。走网络，Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_market_index() -> *mut c_char {
    ffi_str_guard("lunac_market_index", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let payload = match plugin_market::fetch_index_with_config(&root) {
            Ok(entries) => json!({ "entries": entries, "error": "" }),
            Err(reason) => json!({ "entries": [], "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 从 https zip 安装插件（同 id = 重装 / 升级，失败回滚）。
///
/// 入参：`url`（必须公网 https）、`sha256`（空 = 不校验）。返回 JSON：
/// `ok` / `id` / `error`。走网络 + 解压，Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_market_install(url: *const c_char, sha256: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_install", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let payload = match plugin_market::install_from_url(
            &read_arg(url),
            &read_arg(sha256),
            &dir,
        ) {
            Ok(id) => json!({ "ok": true, "id": id, "error": "" }),
            Err(reason) => json!({ "ok": false, "id": "", "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 卸载插件（递归删插件目录）。返回 JSON：`ok` / `id` / `error` / `revoked`。
///
/// 先收 sidecar / 构建 / 插件窗口，再吊销 sidecar 信任 ——「装过又删掉」不该留下可用授权。
#[no_mangle]
pub extern "C" fn lunac_market_uninstall(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_uninstall", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let id_text = read_arg(id);
        let payload = match plugin_market::uninstall(&id_text, &dir) {
            Ok(()) => {
                // 信任吊销失败不该让「已经删掉了」变成失败：如实带回 revoked 字段。
                let revoked = match plugin_runtime::revoke_trust(&root, &id_text) {
                    Ok(n) => json!({ "ok": true, "removed": n, "error": "" }),
                    Err(reason) => json!({ "ok": false, "removed": 0, "error": reason }),
                };
                json!({ "ok": true, "id": id_text, "revoked": revoked, "error": "" })
            }
            Err(reason) => json!({ "ok": false, "id": id_text, "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 启用 / 停用插件（`enabled != 0` = 启用）。返回 JSON：`ok` / `id` / `enabled` / `error`。
///
/// 停用会立刻收掉该插件的 sidecar、构建与插件窗口（「已停用」不该还有进程在跑）。
/// 状态落在 `<exe 根>/config/plugins/state.json`。
#[no_mangle]
pub extern "C" fn lunac_market_set_enabled(id: *const c_char, enabled: i32) -> *mut c_char {
    ffi_str_guard("lunac_market_set_enabled", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let id_text = read_arg(id);
        let payload = match plugin_market::set_enabled(&id_text, enabled != 0, &dir) {
            Ok(state) => json!({
                "ok": true,
                "id": id_text,
                "enabled": state,
                "error": "",
            }),
            Err(reason) => json!({
                "ok": false,
                "id": id_text,
                "enabled": false,
                "error": reason,
            }),
        };
        to_c_string(payload.to_string())
    })
}

/// 从本地目录安装插件（目录里必须直接有 `lunac-plugin.json`）。
/// 返回 JSON：`ok` / `id` / `error`（与 `lunac_market_install` 同形）。
#[no_mangle]
pub extern "C" fn lunac_market_install_local(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_install_local", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let payload = match plugin_market::install_local(&read_arg(path), &dir) {
            Ok(id) => json!({ "ok": true, "id": id, "error": "" }),
            Err(reason) => json!({ "ok": false, "id": "", "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 读市场注册表配置（`indexUrl` / `mirrorPrefixes` / `builtinPrefixes` / `jsdelivrFallback`）。
#[no_mangle]
pub extern "C" fn lunac_market_registry_get() -> *mut c_char {
    ffi_str_guard("lunac_market_registry_get", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_market::registry_config_json(&root))
    })
}

/// 写市场注册表配置。返回 JSON：`ok` / `config` / `error`。
#[no_mangle]
pub extern "C" fn lunac_market_registry_set(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_registry_set", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let payload = match plugin_market::set_registry_config(&root, &read_arg(json)) {
            Ok(cfg) => json!({ "ok": true, "config": cfg, "error": "" }),
            Err(reason) => json!({ "ok": false, "config": serde_json::Value::Null, "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 吊销插件的 sidecar 信任（只发指令，不自动执行代码）。
///
/// 会一并收掉在跑的 sidecar ——「已撤销」不该还有进程活着。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_revoke(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_revoke", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let id_text = read_arg(id);
        let payload = match plugin_runtime::revoke_trust(&root, &id_text) {
            Ok(removed) => {
                let stopped = plugin_runtime::stop(id_text.trim());
                json!({
                    "ok": true,
                    "id": id_text,
                    "removed": removed,
                    "stopped": stopped,
                    "error": "",
                })
            }
            Err(reason) => json!({
                "ok": false,
                "id": id_text,
                "removed": 0,
                "stopped": false,
                "error": reason,
            }),
        };
        to_c_string(payload.to_string())
    })
}

/// 打开插件窗口（按清单的 `ui.mode`）。返回 JSON：`ok` / `id` / `mode` / `url` / `port` / `error`。
#[no_mangle]
pub extern "C" fn lunac_plugin_host_open(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_host_open", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_host::open(&root, &read_arg(id)))
    })
}

/// 关掉插件窗口。返回 JSON：`ok` / `id` / `closed`。
#[no_mangle]
pub extern "C" fn lunac_plugin_host_close(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_host_close", || {
        let id_text = read_arg(id);
        let closed = plugin_host::close(&id_text);
        to_c_string(json!({ "ok": true, "id": id_text, "closed": closed }).to_string())
    })
}

/// 关掉全部插件窗口（退出应用前调）。#[no_mangle]
pub extern "C" fn lunac_plugin_host_close_all() {
    ffi_void_guard("lunac_plugin_host_close_all", || {
        plugin_host::close_all();
    });
}

/// 当前开着的插件窗口（`{ ok, windows: [{ id, mode, port, hasBridge }] }`）。
#[no_mangle]
pub extern "C" fn lunac_plugin_host_list() -> *mut c_char {
    ffi_str_guard("lunac_plugin_host_list", || {
        to_c_string(plugin_host::list_open())
    })
}

/// 当前这次安装的进度快照（`InstallState`，字段与 v1 同名同义）。///
/// 不阻塞（只读一个内存里的快照）。Dart 侧在安装期间 500ms 轮询一次 ——
/// v2 没有 v1 的插件事件总线，轮询是同一份语义的实现方式。
#[no_mangle]
pub extern "C" fn lunac_market_install_state() -> *mut c_char {
    ffi_str_guard("lunac_market_install_state", || {
        to_c_string(
            json!({
                "state": plugin_market::install_state(),
                "busy": plugin_market::install_busy(),
            })
            .to_string(),
        )
    })
}

/// 磁盘上还剩哪些可续传的断点（`temp/downloads/*.part`）。
///
/// 不阻塞（只扫一个目录）。重启后界面靠它把「继续下载 (37%)」挂回对应的行。
#[no_mangle]
pub extern "C" fn lunac_market_pending_downloads() -> *mut c_char {
    ffi_str_guard("lunac_market_pending_downloads", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        to_c_string(
            json!({ "entries": plugin_market::pending_downloads(&dir) }).to_string(),
        )
    })
}

/// 暂停 / 继续当前这次下载。`paused != 0` = 暂停。幂等（没有活动下载时只置标志）。
#[no_mangle]
pub extern "C" fn lunac_market_install_pause(paused: i32) -> *mut c_char {
    ffi_str_guard("lunac_market_install_pause", || {
        plugin_market::set_install_paused(paused != 0);
        to_c_string(json!({ "ok": true, "paused": paused != 0 }).to_string())
    })
}

/// 取消当前这次依赖下载（删 `.part`，整次安装由调用方回滚）。幂等。
#[no_mangle]
pub extern "C" fn lunac_market_cancel_dependency() -> *mut c_char {
    ffi_str_guard("lunac_market_cancel_dependency", || {
        plugin_market::cancel_dependency_install();
        to_c_string(json!({ "ok": true }).to_string())
    })
}

/// 给已装插件补装清单里的依赖（走网络 → Dart 侧必须放进后台 isolate）。
///
/// 返回 JSON：`ok` / `id` / `installed`（装了几条）/ `error`。
#[no_mangle]
pub extern "C" fn lunac_market_install_deps(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_install_deps", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let id_text = read_arg(id);
        let payload = match plugin_market::install_dependencies_for(&id_text, &dir) {
            Ok(count) => json!({ "ok": true, "id": id_text, "installed": count, "error": "" }),
            Err(reason) => json!({ "ok": false, "id": id_text, "installed": 0, "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

// ── 插件运行时（sidecar）：让 AI 写的插件可以用任何语言 / 框架 ──────────────
//
// 契约见 `plugin_runtime.rs` 模块头；与 v1 `plugin_sidecar.rs` 同口径。
// 所有函数返回 JSON（Rust 分配，调用方 `lunac_free_string`）；
// `start` / `request` / `http` 会阻塞（起进程 / 等回包），Dart 侧必须放进后台 isolate。

/// sidecar 状态：清单 / 信任 / 运行 / 退出原因 / 事件游标。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_status(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::status_json(&root, &read_arg(id)))
    })
}

/// 起 sidecar。`owner` = 面板 / 窗口标识（关窗时按它收进程）。
///
/// 未信任时返回 `status:"needs_trust"` + 信任卡内容（命令 / 参数 / 校验和 / 授权端口）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_start(
    id: *const c_char,
    owner: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::start_json(
            &root,
            &read_arg(owner),
            &read_arg(id),
        ))
    })
}

/// stdio 请求：`{"id":N,"method":…,"params":…}`，等回包（30s 超时）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_request(
    id: *const c_char,
    method: *const c_char,
    params_json: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_request", || {
        to_c_string(plugin_runtime::request_json(
            &read_arg(id),
            &read_arg(method),
            &read_arg(params_json),
        ))
    })
}

/// 宿主代请求 `127.0.0.1:<port>`（`port = 0` 用插件自己的端口）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_http(
    id: *const c_char,
    method: *const c_char,
    path: *const c_char,
    body: *const c_char,
    port: u16,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_http", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::http_json(
            &root,
            &read_arg(id),
            &read_arg(method),
            &read_arg(path),
            &read_arg(body),
            port,
        ))
    })
}

/// 停止某个插件的 sidecar。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_stop(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_stop", || {
        to_c_string(plugin_runtime::stop_json(&read_arg(id)))
    })
}

/// 按 owner 收掉它起的全部 sidecar（面板 / 窗口关闭时调）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_stop_owner(owner: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_stop_owner", || {
        to_c_string(plugin_runtime::stop_owner_json(&read_arg(owner)))
    })
}

/// 信任一次（`remember != 0` 落盘，否则仅本会话）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_trust(
    id: *const c_char,
    remember: u8,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_trust", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::trust_json(
            &root,
            &read_arg(id),
            remember != 0,
        ))
    })
}

/// 拒绝（本会话内不再询问）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_deny(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_deny", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::deny_json(&root, &read_arg(id)))
    })
}

/// 拉取 `since` 之后的事件（面板每秒轮询）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_events(
    id: *const c_char,
    since: u64,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_events", || {
        to_c_string(plugin_runtime::events_json(&read_arg(id), since))
    })
}

/// 收掉全部 sidecar（应用退出前调）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_kill_all() -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_kill_all", || {
        to_c_string(plugin_runtime::kill_all_json())
    })
}

/// 读一个插件存储键：入参 id + key，返回 `{ ok, key, found, value, error }`。
///
/// 存储路径 `<exe 根>/ModuleData/plugins/<id>/kv.json`（v1 `plugin_kv` 的等价物）。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_get(
    id: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_get", || {
        // CMD-056：插件数据从 `ModuleData/` 搬到 `plugin-data/`，读之前先迁移完。
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::get_json(&root, &read_arg(id), &read_arg(key)))
    })
}

/// 写一个插件存储键：入参 `{ "id": "…", "key": "…", "value": … }`。
///
/// 回执 `{ ok, key, bytes, error }`（`bytes` = 写完后的整份存储大小）。
/// 配额：单插件 256 KiB / 单值 64 KiB / 键数 256；超了拒绝且不动已有数据。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_set(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_set", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(plugin_kv::set_json(&root, &value)),
            Err(error) => to_c_string(
                json!({ "ok": false, "key": "", "bytes": 0, "error": format!("请求不是合法 JSON：{error}") })
                    .to_string(),
            ),
        }
    })
}

/// 删一个插件存储键：入参 id + key，返回 `{ ok, key, removed, bytes, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_delete(
    id: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_delete", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::delete_json(&root, &read_arg(id), &read_arg(key)))
    })
}

/// 列出一个插件存储的全部键：`{ ok, entries:[{key,bytes}], bytes, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_list(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_list", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::list_json(&root, &read_arg(id)))
    })
}

/// 清空一个插件的存储（删掉整份 `kv.json`）：`{ ok, bytes, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_clear(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_clear", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::clear_json(&root, &read_arg(id)))
    })
}

/// 插件开发工具链状态（轨道 H）：入参 `{ "plugin": "…" }`。
///
/// 回执 `{ ok, plugin, name, fingerprint, profiles[], build, running, granted, error }`；
/// `profiles[]` 每项带 `name / install / binDir / granted / installed / dir`。
/// 回执里**没有任何授权判定以外的语义**：`granted` 只表示「账本里有当前指纹的记录」。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_status(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_status", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::status_json(&root, value)
        })
    })
}

/// 授权一个工具链 profile：`{ "plugin": "…", "profile": "node" }`。
///
/// 只有用户点「授权」才会调到这里（AI 只能改清单声明，不能自批）。回执 `{ ok, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_grant(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_grant", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::grant_json(&root, value)
        })
    })
}

/// 撤销授权并**立刻停掉**在跑的安装 / 构建：`{ "plugin": "…", "profile": "…"? }`。
///
/// `profile` 为空 = 撤销该插件全部。回执 `{ ok, removed, stopped, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_revoke(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_revoke", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::revoke_json(&root, value)
        })
    })
}

/// 跑工具链的安装命令（需已授权）：`{ "plugin": "…", "profile": "…" }`。
///
/// 回执 `{ ok, bytes, steps:[{command,code,ok,timedOut,output}], error }`。
/// **同步执行**（npm 冷装较慢）：前端走 `Isolate.run`，别卡面板。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_install(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_install", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::install_json(&root, value)
        })
    })
}

/// 跑插件的 `dev.build.command`（需已授权；**永不自动触发**）：`{ "plugin": "…" }`。
///
/// 回执 `{ ok, code, durationMs, timedOut, stopped, output, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_build(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_build", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::build_json(&root, value)
        })
    })
}

/// 停止在跑的安装 / 构建（整棵进程树）：`{ "plugin": "…" }` → `{ ok, stopped, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_stop(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_stop", || {
        with_json(request, "plugin", plugin_toolchain::stop_json)
    })
}

/// 「入参是 JSON 对象」的薄壳：解析失败时回一句人话（不回显原始报文，
/// `docs/forbidden.md` §禁用 59）。
fn with_json(
    request: *const c_char,
    fallback_key: &str,
    run: impl FnOnce(&serde_json::Value) -> String,
) -> *mut c_char {
    match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
        Ok(value) => to_c_string(run(&value)),
        Err(error) => to_c_string(
            json!({
                "ok": false,
                (fallback_key): "",
                "error": format!("请求不是合法 JSON：{error}"),
            })
            .to_string(),
        ),
    }
}

/// 预览窗当前根的状态（项目根只读 / 草稿区可写；用量与条目数）。
///
/// 根目录跟随 `chat_settings::resolve_workspace`：选了项目就是项目根，否则是沙箱草稿区。
/// **它不是 OS 级隔离**：边界来自 agent 的启动参数（cwd + `--add-dir`），
/// 本函数只读地统计（见 `docs/sandbox-research.md`）。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_status() -> *mut c_char {
    ffi_str_guard("lunac_sandbox_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::status_json(&root))
    })
}

/// 预览根清单（最多 8 层 / 2,000 条；目录在前）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_list() -> *mut c_char {
    ffi_str_guard("lunac_sandbox_list", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::list_json(&root))
    })
}

/// 单层懒加载目录清单（预览树逐级展开用）。
///
/// 入参是相对预览根的目录路径（空串 = 根）。只读当前这一层的直接子项，
/// 不递归、没有 2,000 条上限；`..` / 绝对路径 / 越界一律返回 `ok:false`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_list_dir(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_list_dir", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::list_dir_json(&root, &read_arg(path)))
    })
}

/// 只读预览预览根里的一个文件（入参是相对路径；越界一律拒绝）。
///
/// 文本最多回 1 MiB（`truncated` 标明截断）；图片只回绝对路径交给界面渲染。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_read(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_read", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::read_json(&root, &read_arg(path)))
    })
}

/// 清空沙箱草稿区（删全部子项、保留根目录；调用方负责二次确认）。
///
/// 项目根是只读的，会返回 `{ok:false,error}`，不会删项目文件。
/// 返回 JSON：`ok` / `removed` / `failed` / `error`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_clear() -> *mut c_char {
    ffi_str_guard("lunac_sandbox_clear", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::clear_json(&root))
    })
}

/// 预览区文件操作（「小 VSCode」）：新建文本文件。
///
/// 入参 `{"path":"相对沙箱根的路径","text":"内容"}`；同名已存在一律拒绝（不覆盖）。
/// 返回 `{"ok":bool,"path":"…","error":"…"}`，由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_write(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_write", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let text = value.get("text").and_then(|v| v.as_str()).unwrap_or_default();
        to_c_string(sandbox::write_json(&root, path, text))
    })
}

/// 预览区文件操作：新建目录（上级目录必须已存在；同名已存在就拒绝）。
#[no_mangle]
pub extern "C" fn lunac_sandbox_mkdir(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_mkdir", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        to_c_string(sandbox::mkdir_json(&root, path))
    })
}

/// 预览区文件操作：重命名 / 移动（同一沙箱内；目标不存在）。
#[no_mangle]
pub extern "C" fn lunac_sandbox_rename(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_rename", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let from = value
            .get("from")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let to = value.get("to").and_then(|v| v.as_str()).unwrap_or_default();
        to_c_string(sandbox::rename_json(&root, from, to))
    })
}

/// 预览区文件操作：删除文件 / 空目录（沙箱根不可删）。
#[no_mangle]
pub extern "C" fn lunac_sandbox_delete(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_delete", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        to_c_string(sandbox::delete_json(&root, path))
    })
}

/// 「添加到对话」入队（预览窗 → 聊天面板 / 主窗，跨 FlutterEngine 用）。
///
/// 入参 `{"paths":["C:\\…"]}`；去重（大小写不敏感），上限 32 条（超出丢最早的）。
#[no_mangle]
pub extern "C" fn lunac_chat_attach_push(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_chat_attach_push", || {
        to_c_string(sandbox::chat_attach_push(&read_arg(json)))
    })
}

/// 取走全部待加入对话的文件（排空）：返回 `{"paths":[…]}`。
#[no_mangle]
pub extern "C" fn lunac_chat_attach_take() -> *mut c_char {
    ffi_str_guard("lunac_chat_attach_take", || {
        to_c_string(sandbox::chat_attach_take())
    })
}

/// 预览区终端：起一个会话（同号会话已存在时先干净替换）。
///
/// 入参 `{"id":"default","cwd":"…","cols":120,"rows":30}`（`id` 缺省 `default`）。
/// cwd 缺省是预览根（与 agent 同一个工作目录）；最多同时 8 个会话。
/// 返回 `{"ok":bool,"id":"…","pid":…,"cwd":"…","mode":"…","error":"…"}`。
#[no_mangle]
pub extern "C" fn lunac_term_start(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(terminal::start_json(&read_arg(json), &root))
    })
}

/// 预览区终端：写入按键 / 粘贴的字符（`{"id":"default","data":"…"}`）。
#[no_mangle]
pub extern "C" fn lunac_term_write(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_write", || {
        to_c_string(terminal::write_json(&read_arg(json)))
    })
}

/// 预览区终端：改尺寸（`{"id":"default","cols":120,"rows":30}`）。
#[no_mangle]
pub extern "C" fn lunac_term_resize(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_resize", || {
        to_c_string(terminal::resize_json(&read_arg(json)))
    })
}

/// 预览区终端：取走待显示的输出（排空）。返回 `{"ok":true,"data":"…","alive":bool}`。
#[no_mangle]
pub extern "C" fn lunac_term_read() -> *mut c_char {
    ffi_str_guard("lunac_term_read", || {
        to_c_string(terminal::read_json())
    })
}

/// 预览区终端：关掉默认终端（关标签 / 重新开始时调）。
#[no_mangle]
pub extern "C" fn lunac_term_stop() -> *mut c_char {
    ffi_str_guard("lunac_term_stop", || {
        to_c_string(terminal::stop_json())
    })
}

/// 预览区终端：取某个会话待显示的输出（入参是会话号；排空）。
///
/// 返回 `{"ok":bool,"id":"…","data":"…","alive":bool,"mode":"…","error":"…"}`。
#[no_mangle]
pub extern "C" fn lunac_term_read_session(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_read_session", || {
        to_c_string(terminal::read_session_json(&read_arg(id)))
    })
}

/// 预览区终端：关掉某个会话（入参是会话号）。
#[no_mangle]
pub extern "C" fn lunac_term_stop_session(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_stop_session", || {
        to_c_string(terminal::stop_session_json(&read_arg(id)))
    })
}

/// 预览区终端：列出全部会话 `{ok,sessions:[{id,pid,cwd,alive,mode}]}`。
#[no_mangle]
pub extern "C" fn lunac_term_list() -> *mut c_char {
    ffi_str_guard("lunac_term_list", || {
        to_c_string(terminal::list_sessions_json())
    })
}

/// 预览窗标签请求入队（AI 工具 → 聊天面板 → 预览窗，跨 FlutterEngine 用）。
///
/// 入参 `{"title":"…","kind":"app|file|url|workspace","target":"…"}`；
/// 返回 `{"ok":bool,"error":"…"}`，由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_preview_push(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_preview_push", || {
        to_c_string(sandbox::preview_push(&read_arg(json)))
    })
}

/// 取走全部待开的预览标签（排空）。返回 `{"tabs":[…]}`。
#[no_mangle]
pub extern "C" fn lunac_preview_take() -> *mut c_char {
    ffi_str_guard("lunac_preview_take", || {
        to_c_string(sandbox::preview_take())
    })
}

/// 列出后台 ComputerUse 会话（CMD-041，2026-12-30）：返回
/// `{"ok":bool,"sessions":[…]}`，按 `updatedAtMs` 倒序。
///
/// 只读 `<temp>/lunac-cu/*/latest.json`，从不碰浏览器的进程或连接。
#[no_mangle]
pub extern "C" fn lunac_cu_list() -> *mut c_char {
    ffi_str_guard("lunac_cu_list", || to_c_string(computer_use::list_json()))
}

/// 取某个后台会话的当前帧清单：`{"ok":bool,"sessionId":…,"framePath":…,…}`。
///
/// `session_id` 必须 `[a-zA-Z0-9_-]{1,32}`；`framePath` 会复核是否落在那条会话目录内。
#[no_mangle]
pub extern "C" fn lunac_cu_frame(session_id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cu_frame", || {
        to_c_string(computer_use::frame_json(&read_arg(session_id)))
    })
}

/// 人在预览画布上的一次控制：`{"action":"pause|resume|takeover|release|close"}` 或
/// `{"action":"click|type|key|scroll",…}`。返回 `{"ok":bool,…}`。
///
/// 状态类直接写 `control.json`（agent 每轮轮询即生效）；输入类追加到
/// `control_queue.jsonl`，由 agent 的会话工作线程执行 —— 宿主没有 CDP 连接。
#[no_mangle]
pub extern "C" fn lunac_cu_control(session_id: *const c_char, json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cu_control", || {
        to_c_string(computer_use::control_json(
            &read_arg(session_id),
            &read_arg(json),
        ))
    })
}

/// 播一次系统提示音（与 v1 `notify_sound` 同一个 MessageBox「星号」音）。
///
/// 为什么走 `MessageBeep` 而不是自带 wav / just_audio：
///   · 不新增资源与解码链路；
///   · 用户把系统提示音关掉时这里自然静音（不绕过系统意愿）；
///   · 静音 / 无音频设备时返回 0 都属正常，调用方不该据此报错。
#[no_mangle]
pub extern "C" fn lunac_notify_sound() -> i32 {
    ffi_i32_guard("lunac_notify_sound", || {
        #[cfg(windows)]
        {
            #[link(name = "user32")]
            extern "system" {
                fn MessageBeep(u_type: u32) -> i32;
            }
            // MB_ICONASTERISK = 0x0000_0040（与 v1 commands.rs 同一个音）
            unsafe { MessageBeep(0x0000_0040) }
        }
        #[cfg(not(windows))]
        {
            0
        }
    })
}

// ── 会话内「AI 改过的文件」审阅（2026-11-14）────────────────────
// 快照落在 `<exe 根>/temp/change-review/<session>/`（未传会话 = 根目录）；
// 每个会话一份，回退不会误还原别的会话改过的文件。细节见 change_review.rs。

/// 采一份「改动前」快照（**不带回合号**，等同第 0 回合；保留给旧调用方）。
#[no_mangle]
pub extern "C" fn lunac_change_snapshot(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_snapshot", || {
        to_c_string(change_review::snapshot(&read_arg(session), &read_arg(path), 0))
    })
}

/// 按回合采快照：入参 `{"session":"…","path":"C:\\…","turn":N}`（同一回合同一文件只采一次）。
#[no_mangle]
pub extern "C" fn lunac_change_snapshot_at(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_change_snapshot_at", || {
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let session = value
            .get("session")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let turn = value.get("turn").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        to_c_string(change_review::snapshot(session, path, turn))
    })
}

/// 快照 vs 当前磁盘内容的逐行差异。返回 `{ok, existed, added, removed, lines, …}`。
#[no_mangle]
pub extern "C" fn lunac_change_diff(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_diff", || {
        to_c_string(change_review::diff(&read_arg(session), &read_arg(path)))
    })
}

/// 确认保留改动（删快照，不动文件）。路径为空 = 全部确认（会话为空时 = 所有会话）。
#[no_mangle]
pub extern "C" fn lunac_change_accept(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_accept", || {
        to_c_string(change_review::accept(&read_arg(session), &read_arg(path)))
    })
}

/// 撤销改动（写回原文 / 删除 AI 新建的文件）。路径为空 = 全部撤销。
#[no_mangle]
pub extern "C" fn lunac_change_revert(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_revert", || {
        to_c_string(change_review::revert(&read_arg(session), &read_arg(path)))
    })
}

/// 回退到第 N 回合：只还原 `turn >= N` 的快照（v1 回退按钮的文件还原）。
/// 返回 `{ok, restored, deleted, failed, paths}`；`paths` 供前端从「改动文件」列表摘掉。
#[no_mangle]
pub extern "C" fn lunac_change_revert_since(session: *const c_char, turn: i32) -> *mut c_char {
    ffi_str_guard("lunac_change_revert_since", || {
        to_c_string(change_review::revert_since(
            &read_arg(session),
            turn.max(0) as u32,
        ))
    })
}

/// 这个文件是否还有未确认的改动快照。返回 `{pending}`。
#[no_mangle]
pub extern "C" fn lunac_change_pending(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_pending", || {
        to_c_string(change_review::pending(&read_arg(session), &read_arg(path)))
    })
}

/// 清掉已删会话的快照目录（v1 `prune_frames`）：入参是**保留的会话 id 数组**。
#[no_mangle]
pub extern "C" fn lunac_change_prune(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_change_prune", || {
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let keep: Vec<String> = value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(|text| text.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        to_c_string(change_review::prune(&keep))
    })
}

/// 追加一条用量日志（入参 `{"date":"YYYY-MM-DD","record":{…}}`，与 v1 同格式）。
///
/// 返回 `{"ok":bool,"error":"…"}`，由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_usage_append(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_usage_append", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "参数不是合法 JSON" }).to_string(),
            );
        };
        let date = value
            .get("date")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(record) = value.get("record") else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "缺少用量记录" }).to_string(),
            );
        };
        match usage::append(&root, date, record) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读多天用量并汇总（入参 `{"dates":[…],"utcOffsetMinutes":480}`）。
///
/// 返回 JSON 数组（天 → 模型 → 小时），由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_usage_range(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_usage_range", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value = serde_json::from_str::<serde_json::Value>(&read_arg(json))
            .unwrap_or_else(|_| serde_json::json!({}));
        let dates: Vec<String> = value
            .get("dates")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let offset = value
            .get("utcOffsetMinutes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .clamp(-24 * 60, 24 * 60) as i32;
        to_c_string(serde_json::to_string(&usage::read_range(&root, &dates, offset)).unwrap_or_default())
    })
}

/// 定价表状态：`{path,text,pendingPath,pendingText}`（读不出就是空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pricing_state() -> *mut c_char {
    ffi_str_guard("lunac_pricing_state", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(usage::pricing_state_json(&root))
    })
}

/// 确保 `config/pricing.json` 存在（缺文件时落预置骨架），返回 `{ok,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_pricing_ensure() -> *mut c_char {
    ffi_str_guard("lunac_pricing_ensure", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match usage::ensure_pricing_file(&root) {
            Ok(path) => to_c_string(
                serde_json::json!({ "ok": true, "path": path.display().to_string(), "error": "" })
                    .to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "path": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 确认候选价格（`today` = 本地 `YYYY-MM-DD`；先校验后覆盖），返回 `{ok,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_pricing_commit(today: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pricing_commit", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match usage::commit_pricing_pending(&root, &read_arg(today)) {
            Ok(path) => to_c_string(
                serde_json::json!({ "ok": true, "path": path.display().to_string(), "error": "" })
                    .to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "path": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 放弃候选价格（删掉候选文件）。
#[no_mangle]
pub extern "C" fn lunac_pricing_discard() -> *mut c_char {
    ffi_str_guard("lunac_pricing_discard", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match usage::clear_pricing_pending(&root) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 静默更新定价表（CMD-126）：无聊天窗、零工具，只写 `config/pricing.json`。
///
/// 返回 `{"ok":bool,"updated":N,"error":"…"}`；失败也是一份干净的 JSON。
#[no_mangle]
pub extern "C" fn lunac_pricing_silent_update() -> *mut c_char {
    ffi_str_guard("lunac_pricing_silent_update", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(usage::silent_update_pricing_json(&root))
    })
}

/// 追加一条边界判定（白箱账本 W0）。入参 `{"date":"YYYY-MM-DD","entry":{…}}`。
///
/// `ts` / `v` 由宿主生成，前端传入的一律忽略；返回 `{"ok":bool,"error":"…"}`。
/// 失败由前端静默忽略 —— 账本是旁路，不能因为写盘失败打断对话。
#[no_mangle]
pub extern "C" fn lunac_security_ledger_append(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_ledger_append", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "参数不是合法 JSON" }).to_string(),
            );
        };
        let date = value
            .get("date")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(entry) = value.get("entry") else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "缺少边界判定" }).to_string(),
            );
        };
        match security_ledger::append(&root, date, entry) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读最近的边界判定（新 → 旧）。入参 `{"limit":200}`，返回 JSON 数组。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_security_ledger_recent(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_ledger_recent", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value = serde_json::from_str::<serde_json::Value>(&read_arg(json))
            .unwrap_or_else(|_| serde_json::json!({}));
        let limit = value
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(200)
            .clamp(1, 10_000) as usize;
        to_c_string(
            serde_json::to_string(&security_ledger::recent(&root, limit)).unwrap_or_default(),
        )
    })
}

/// 导出自包含的复盘包（账本 + policy + 版本 / OS build，不含 Key / Cookie）。
///
/// 入参 `{"policy":{…},"appVersion":"0.9.45"}`，返回 `{ok,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_security_ledger_export(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_ledger_export", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value = serde_json::from_str::<serde_json::Value>(&read_arg(json))
            .unwrap_or_else(|_| serde_json::json!({}));
        let policy = value
            .get("policy")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let app_version = value
            .get("appVersion")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        match security_ledger::export(&root, &policy, app_version) {
            Ok(path) => to_c_string(
                serde_json::json!({ "ok": true, "path": path.display().to_string(), "error": "" })
                    .to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "path": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 判定预演：把一条命令交给 `agent.exe --analyze`（只分析、不执行），
/// 返回 `{ok,analysis,error}`；`analysis` 与审批请求里的同形（危险 / 不可判定 / 可证只读）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_security_analyze(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_analyze", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match security_ledger::analyze_command(&root, &read_arg(text)) {
            Ok(analysis) => to_c_string(
                serde_json::json!({ "ok": true, "analysis": analysis, "error": "" }).to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "analysis": null, "error": reason }).to_string(),
            ),
        }
    })
}

/// 会话「轨迹」预览（§待办 3-28.12）：把一条会话（`chat_history` 的形状）拍平成
/// NDJSON 事件行，**不落盘**。入参就是会话对象本身。
///
/// 返回 `{ok,id,lines,count,bytes,truncated,error}`；每行都过了 `mask_secrets()`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_session_trace(session: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_session_trace", || {
        match serde_json::from_str::<serde_json::Value>(&read_arg(session)) {
            Ok(value) => to_c_string(session_export::trace_json(&value)),
            Err(error) => to_c_string(
                json!({
                    "ok": false,
                    "id": "",
                    "lines": [],
                    "count": 0,
                    "bytes": 0,
                    "truncated": false,
                    "error": format!("会话不是合法 JSON：{error}"),
                })
                .to_string(),
            ),
        }
    })
}

/// 导出当前会话为 `.jsonl`（`<exe 根>\ModuleData\exports\session-<id>-<UTC>.jsonl`）。
///
/// 入参同 `lunac_session_trace`；返回 `{ok,path,count,bytes,truncated,error}`。
/// **不发任何请求**：只是把已有会话写成文件（过 `mask_secrets()`，不含凭据）。
#[no_mangle]
pub extern "C" fn lunac_session_export(session: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_session_export", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(session)) {
            Ok(value) => to_c_string(session_export::export_json(&root, &value)),
            Err(error) => to_c_string(
                json!({
                    "ok": false,
                    "path": "",
                    "count": 0,
                    "bytes": 0,
                    "truncated": false,
                    "error": format!("会话不是合法 JSON：{error}"),
                })
                .to_string(),
            ),
        }
    })
}

/// 读全部自定义启动项（JSON 数组；每项 `name` / `path` / `source`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_custom_apps() -> *mut c_char {
    ffi_str_guard("lunac_custom_apps", || {
        ensure_data_root();
        let items: Vec<serde_json::Value> = lunac_indexer::app_indexer::list_custom_apps()
            .into_iter()
            .map(|app| {
                json!({
                    "name": app.name,
                    "path": app.path,
                    "source": app.source,
                })
            })
            .collect();
        to_c_string(serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()))
    })
}

/// 新增一条自定义启动项（入参 JSON：`{"name": "...", "path": "..."}`）。
///
/// 返回 0 = 已注册，1 = 参数非法，2 = 注册失败（文件不存在 / 已注册 / 写失败）。
#[no_mangle]
pub extern "C" fn lunac_add_custom_app(entry: *const c_char) -> i32 {
    ffi_i32_guard("lunac_add_custom_app", || {
        ensure_data_root();
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(entry)) else {
            return 1;
        };
        let Some(object) = value.as_object() else {
            return 1;
        };
        let Some(name) = object.get("name").and_then(|v| v.as_str()) else {
            return 1;
        };
        let Some(path) = object.get("path").and_then(|v| v.as_str()) else {
            return 1;
        };
        if path.trim().is_empty() {
            return 1;
        }
        match lunac_indexer::app_indexer::add_custom_app(name, path) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-quicklaunch] 注册失败: {reason}");
                2
            }
        }
    })
}

/// 删除一条自定义启动项。返回 0 = 已删除，1 = path 为空，2 = 删除失败。
#[no_mangle]
pub extern "C" fn lunac_remove_custom_app(path: *const c_char) -> i32 {
    ffi_i32_guard("lunac_remove_custom_app", || {
        ensure_data_root();
        let path = read_arg(path);
        if path.trim().is_empty() {
            return 1;
        }
        match lunac_indexer::app_indexer::remove_custom_app(path.trim()) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-quicklaunch] 删除失败: {reason}");
                2
            }
        }
    })
}

/// 读全局长期记忆全文（`/memory` 命令；没有记忆 = 空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_memory_read() -> *mut c_char {
    ffi_str_guard("lunac_memory_read", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(String::new());
        };
        match memory::read_text(&root) {
            Ok(text) => to_c_string(text),
            Err(reason) => {
                eprintln!("[lunac-memory] 读取失败: {reason}");
                to_c_string(String::new())
            }
        }
    })
}

/// 清空全局长期记忆（破坏性，调用方负责二次确认）。
///
/// 返回 0 = 已清空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memory_clear() -> i32 {
    ffi_i32_guard("lunac_memory_clear", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match memory::clear(&root) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memory] 清空失败: {reason}");
                2
            }
        }
    })
}

/// 技能级记忆列表（`ModuleData/memory/skills/<key>/MEMORY.md`）。
/// 返回 `{ok, items:[{key,chars,updatedAt,path}], error}`。
#[no_mangle]
pub extern "C" fn lunac_skill_memory_list() -> *mut c_char {
    ffi_str_guard("lunac_skill_memory_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "items": [], "error": "找不到数据根目录" }).to_string(),
            );
        };
        to_c_string(
            json!({
                "ok": true,
                "items": memory::list_skill_memories(&root),
                "error": "",
            })
            .to_string(),
        )
    })
}

/// 读某个技能的记忆正文。返回 `{ok,text,error}`。
#[no_mangle]
pub extern "C" fn lunac_skill_memory_read(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skill_memory_read", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match memory::read_skill_memory(&root, &read_arg(key)) {
            Ok(text) => to_c_string(json!({ "ok": true, "text": text, "error": "" }).to_string()),
            Err(reason) => {
                to_c_string(json!({ "ok": false, "text": "", "error": reason }).to_string())
            }
        }
    })
}

/// 清空某个技能的记忆（破坏性，调用方负责二次确认）。返回 `{ok,error}`。
#[no_mangle]
pub extern "C" fn lunac_skill_memory_clear(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skill_memory_clear", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match memory::clear_skill_memory(&root, &read_arg(key)) {
            Ok(()) => to_c_string(json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 桌宠人格（`config/pet-persona.md`）：`{ok,path,text,maxChars,error}`。
///
/// 文件不存在时返回并落盘 v1 的默认人格（与 v1 `ensure_pet_persona_default` 同口径）。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_persona() -> *mut c_char {
    ffi_str_guard("lunac_pet_persona", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::pet_persona_json(&root))
    })
}

/// 保存桌宠人格（先校验后写：≤ 8000 字符、不含 NUL）。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_set_persona(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_persona", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::set_pet_persona_json(&root, &read_arg(text)))
    })
}

/// 桌宠三份列表之一（kind = `memory` / `growth` / `suggestions`）：
/// `{ok,entries[],maxEntryChars,maxTotalChars,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_memory(kind: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_memory", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::pet_list_json(&root, &read_arg(kind)))
    })
}

/// 删掉桌宠列表里的一条（按内容归一比对）。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_memory_delete(kind: *const c_char, text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_memory_delete", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::delete_pet_entry_json(&root, &read_arg(kind), &read_arg(text)))
    })
}

/// 清空桌宠列表（破坏性，调用方负责二次确认）。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_memory_clear(kind: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_memory_clear", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::clear_pet_list_json(&root, &read_arg(kind)))
    })
}

/// 「接受」一条人格修订建议：并进人格后从建议区摘掉。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_merge_suggestion(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_merge_suggestion", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::merge_persona_suggestion_json(&root, &read_arg(text)))
    })
}

/// 按「最近在 Lunac 里打开的时间」降序；时间相同保持插入顺序（v1 recency 排序同口径）。
fn sort_by_recency(items: &mut [(u64, usize, serde_json::Value)]) {
    items.sort_by_key(|(stamp, order, _)| (std::cmp::Reverse(*stamp), *order));
}

/// 应用结果按最近打开时间稳定降序，再截到 [limit]（CMD-056）。
///
/// 单独抽出来是为了能直测排序口径：`lunac_search` 的候选来自真实应用索引
/// （`lunac-indexer` 的进程级根目录），单测没法替换那一份数据。
///
/// [score] 就是 [`recency::score`]；参数化只是为了测试不碰全局状态。
/// `sort_by_key` 稳定 ⇒ 没打开过的条目保持传入的相关性顺序。
fn rank_apps_by_recency<F>(mut apps: Vec<lunac_indexer::app_indexer::AppEntry>, limit: usize, score: F) -> Vec<lunac_indexer::app_indexer::AppEntry>
where
    F: Fn(&str) -> u64,
{
    apps.sort_by_key(|app| std::cmp::Reverse(score(&format!("app:{}", app.path))));
    apps.truncate(limit);
    apps
}

/// 已安装插件的启动器命中：`(id, title, subtitle)`。
///
/// 只列**启用**且 `kind` 可开窗的插件；查询词同时匹配名字 / 描述 / 关键词 / id，
/// 英文模糊（子序列）与内置条目同一口径。插件列表按目录扫一遍即止（不递归、不联网）。
fn installed_plugin_hits(needle: &str) -> Vec<(String, String, String)> {
    let Some(root) = exe_dir() else {
        return Vec::new();
    };
    let plugins_root = plugin_market::plugins_dir(&root);
    let needle = needle.trim().to_lowercase();
    let mut hits: Vec<(String, String, String)> = Vec::new();
    for item in plugin_market::launchable_installed(&plugins_root) {
        if !needle.is_empty() {
            let haystacks = [
                item.name.to_lowercase(),
                item.description.to_lowercase(),
                item.keywords.join(" ").to_lowercase(),
                item.id.to_lowercase(),
            ];
            let direct = haystacks.iter().any(|text| text.contains(&needle));
            let fuzzy = is_fuzzy_query(&needle)
                && haystacks.iter().any(|text| subsequence_match(text, &needle));
            if !direct && !fuzzy {
                continue;
            }
        }
        let name = if item.name.trim().is_empty() {
            item.id.clone()
        } else {
            item.name.clone()
        };
        let subtitle = if item.description.trim().is_empty() {
            format!("插件 · {}", item.kind)
        } else {
            item.description.clone()
        };
        hits.push((item.id, name, subtitle));
        if hits.len() >= MAX_PLUGIN_HITS {
            break;
        }
    }
    hits
}

/// 简要搜索（搜索栏下方的小结果区）：应用 + 内置插件，**不返回文件**。
///
/// 排序对齐 v1 `renderMixedResults`：应用、插件按「最近在 Lunac 里打开的时间」降序；
/// 没打开过的保持原始顺序（应用按名称、插件按目录顺序）。文件只出现在详细搜索
/// （双击搜索栏）里，简要搜索不再混入文件结果。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_search(query: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_search", || {
        let query = read_arg(query);
        let trimmed = query.trim();
        ensure_indexer();

        let plugins = search_entries(&query);
        let mut head: Vec<(u64, usize, serde_json::Value)> = Vec::new();
        let mut push_head = |stamp: u64, value: serde_json::Value| {
            let order = head.len();
            head.push((stamp, order, value));
        };

        // 应用：空查询 = 最近打开的 5 个；有查询词 = 相关性前 6 个，再按打开时间稳定重排。
        //
        // CMD-056：先取 **24** 条候选再按 recency 重排，最后截到 6 —— 以前直接先截 6
        // 再排序，最近打开的应用在相关性排到第 7 位以后就被丢掉了，置顶根本不起作用。
        let app_limit = if trimmed.is_empty() { 5 } else { MAX_APP_HITS };
        // `rank_apps_by_recency` 用的是稳定排序：recency 相同（都没打开过）时保持相关性顺序。
        let apps = rank_apps_by_recency(
            if trimmed.is_empty() {
                // 空查询本来就是「全量列表 + 按打开时间排」，不用额外取候选。
                lunac_indexer::app_indexer::apps()
            } else {
                lunac_indexer::app_indexer::search_apps(trimmed, APP_RECENCY_CANDIDATES)
            },
            app_limit,
            recency::score,
        );
        for app in apps {
            let key = format!("app:{}", app.path);
            push_head(
                recency::score(&key),
                json!({
                    "id": key,
                    "title": app.name,
                    "subtitle": "应用程序",
                    "kind": "app",
                }),
            );
        }

        // 已安装插件（启用 + kind 可开窗）：点开就调 `lunac_plugin_host_open`。
        // 只取内存里扫一次目录的结果，不碰网络；空查询时按最近打开时间排。
        for item in installed_plugin_hits(trimmed) {
            push_head(
                recency::score(&format!("plugin:{}", item.0)),
                json!({
                    "id": format!("plugin:{}", item.0),
                    "title": item.1,
                    "subtitle": item.2,
                    "kind": "plugin",
                }),
            );
        }

        // 插件 / 内置动作（空查询 = 全部；有查询词 = 标题 / 副标题 / 关键词 / 拼音命中）。
        for entry in &plugins {
            push_head(
                recency::score(entry.id),
                json!({
                    "id": entry.id,
                    "title": entry.title,
                    "subtitle": entry.subtitle,
                    "kind": entry.kind,
                }),
            );
        }

        // 兜底行单独一档：预留条数，保证永远可达（否则会被高 recency 的应用 / 插件挤掉）。
        let mut tail: Vec<(u64, usize, serde_json::Value)> = Vec::new();
        if !trimmed.is_empty() {
            // 备忘录「标识」直达：精确 / 前缀命中，排最前直接进入编辑（v1 同语义）。
            let memo_root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
            for (id, tag) in memo::search_tags(&memo_root, trimmed) {
                push_head(
                    u64::MAX,
                    json!({
                        "id": format!("memo:{id}"),
                        "title": format!("编辑备忘录 · {tag}"),
                        "subtitle": "备忘录",
                        "kind": "command",
                    }),
                );
            }

            // 插件行已命中（输入 web / ai）时不再重复放兜底行（v1 `renderedPluginIds` 同款）。
            if !plugins.iter().any(|entry| entry.id == "web-home") {
                tail.push((
                    recency::score("web-home"),
                    0,
                    json!({
                        "id": format!("web:{trimmed}"),
                        "title": format!("用 {} 搜索 “{trimmed}”", settings::current_display()),
                        "subtitle": format!("{}: {trimmed}", settings::current_display()),
                        "kind": "web",
                    }),
                ));
            }
            if !plugins.iter().any(|entry| entry.id == "ai") {
                tail.push((
                    recency::score("ai"),
                    1,
                    json!({
                        "id": format!("ai:{trimmed}"),
                        "title": format!("用 AI 提问：{trimmed}"),
                        "subtitle": "AI 助手问答",
                        "kind": "command",
                    }),
                ));
            }
        }

        // 应用 + 插件按打开时间降序（时间相同保持插入顺序）；空查询不截断（目录要完整）。
        sort_by_recency(&mut head);
        if !trimmed.is_empty() {
            head.truncate(MAX_RESULTS.saturating_sub(tail.len()));
        }
        sort_by_recency(&mut tail);
        head.extend(tail);

        let items: Vec<serde_json::Value> = head.into_iter().map(|(_, _, value)| value).collect();
        let text = serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string());
        to_c_string(text)
    })
}

/// 详细搜索：应用查询（条数由调用方给，详细搜索一屏能放更多行）。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_search_apps(query: *const c_char, limit: u32) -> *mut c_char {
    ffi_str_guard("lunac_search_apps", || {
        let query = read_arg(query);
        ensure_indexer();

        let limit = limit.clamp(1, 200) as usize;
        // CMD-056：详细搜索也按「最近打开」稳定置顶 —— 与简要搜索同一口径，
        // 否则同一台机器上两个列表的顺序会互相打脸。
        let apps = rank_apps_by_recency(
            lunac_indexer::app_indexer::search_apps(query.trim(), limit),
            limit,
            recency::score,
        );
        let items: Vec<serde_json::Value> = apps
            .into_iter()
            .map(|app| {
                json!({
                    "id": format!("app:{}", app.path),
                    "title": app.name,
                    "subtitle": "应用程序",
                    "kind": "app",
                })
            })
            .collect();
        to_c_string(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        )
    })
}

/// 详细搜索：按类型过滤的文件查询（`kind` 传空串 = 全部类型）。
///
/// 与 `lunac_search` 的区别：这里只查文件、条数上限由调用方给、并回传文件类型
/// （`fileKind`：folder / document / image / video / audio / archive / program / other），
/// 详细搜索大界面的类型胶囊就用它。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_search_files(
    query: *const c_char,
    kind: *const c_char,
    limit: u32,
) -> *mut c_char {
    ffi_str_guard("lunac_search_files", || {
        let query = read_arg(query);
        let kind = read_arg(kind);
        ensure_indexer();

        let limit = limit.clamp(1, 200) as usize;
        let kind_filter = if kind.trim().is_empty() {
            None
        } else {
            Some(kind.trim())
        };
        let items: Vec<serde_json::Value> =
            lunac_indexer::file_indexer::search(query.trim(), kind_filter, limit)
                .into_iter()
                .map(|hit| {
                    json!({
                        "id": format!("file:{}", hit.path),
                        "title": hit.name,
                        "subtitle": hit.path,
                        "kind": "file",
                        "fileKind": hit.kind,
                    })
                })
                .collect();
        to_c_string(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        )
    })
}

/// 数据根目录（= 宿主可执行文件所在目录；设置面板「关于」用它）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_data_dir() -> *mut c_char {
    ffi_str_guard("lunac_data_dir", || {
        to_c_string(
            exe_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default(),
        )
    })
}

/// 文件索引状态：条数 / 是否在扫盘 / 落盘时间 / 是否被上限截断 / 扫描的根目录。
///
/// 详细搜索的底栏与「重建索引」按钮用它（v1 `file_index_status` 同口径）。
/// 返回 JSON 对象字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_index_status() -> *mut c_char {
    ffi_str_guard("lunac_index_status", || {
        ensure_indexer();
        let status = lunac_indexer::file_indexer::status();
        to_c_string(serde_json::to_string(&status).unwrap_or_else(|_| "{}".to_string()))
    })
}

/// 强制重建文件索引（后台线程扫盘，立即返回）。
#[no_mangle]
pub extern "C" fn lunac_index_refresh() {
    ffi_void_guard("lunac_index_refresh", || {
        ensure_indexer();
        lunac_indexer::file_indexer::refresh_in_background();
    })
}

/// 详细搜索的「设置 / 系统动作」目录（按查询词过滤；空查询 = 全部）。
///
/// 数据是静态表（41 个 `ms-settings:` 页 + 26 个白名单动作），过滤在 Rust 侧做，
/// 因为关键词（中英 + 拼音首字母）只在这里维护。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_system_catalog(query: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_system_catalog", || {
        let query = read_arg(query);
        let items: Vec<serde_json::Value> = system_catalog::search(&query)
            .into_iter()
            .map(|item| {
                json!({
                    "id": item.id,
                    "kind": item.kind,
                    "icon": item.icon,
                    "title": item.title_zh,
                    "titleEn": item.title_en,
                    "target": item.target,
                    "danger": item.danger,
                    "elevatable": item.elevatable,
                })
            })
            .collect();
        to_c_string(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        )
    })
}

/// 执行一条动作。返回码见文件头。
#[no_mangle]
pub extern "C" fn lunac_run_action(id: *const c_char) -> i32 {
    ffi_i32_guard("lunac_run_action", || run_action_impl(id))
}

/// `lunac_run_action` 的本体（不在 `extern "C"` 里，所以可以正常 panic / 测试）。
fn run_action_impl(id: *const c_char) -> i32 {
    run_action_with(id, |path| {
        // `cargo test` 里 `current_exe()` 是**测试二进制自己**：真提权会把整套测试
        // 以管理员身份重启一遍，后者再提权 —— 桌面上无限弹窗（2026-12-06 事故）。
        // 单测一律不走这里（它们注入自己的闭包），这一句是给漏网路径兜底。
        if cfg!(test)
            || crate::native_proxy::tun_win::is_cargo_test_binary()
            || std::env::var("LUNAC_NO_ELEVATION").as_deref() == Ok("1")
        {
            return;
        }
        let _ = lunac_indexer::app_indexer::launch_elevated(path, None);
    })
}

/// `lunac_run_action` 的本体，提权启动换成注入的闭包。
///
/// **为什么要这一层**（2026-12-06 实测事故）：原实现直接在 `run_action_impl` 里调
/// `launch_elevated`，而单测 `elevated_launch_records_the_inner_key_without_admin_prefix`
/// 传进来的路径是 `current_exe()` —— 也就是**测试二进制自己**。于是一条
/// `admin:app:<test-exe>` 会真的走 UAC 把测试进程以管理员身份重启一遍，后者再跑同一批
/// 测试、再提权一次：桌面上因此出现一串无限弹窗，机器被拖死。
///
/// 判据分两层：**记录逻辑**（recency 键）必须可在测试里验证，**副作用**（UAC 提权 /
/// 起进程）绝不能在测试里发生。所以这里把副作用做成参数，测试注入一个只记账的闭包。
fn run_action_with<F>(id: *const c_char, elevate: F) -> i32
where
    F: Fn(&str) + Send + 'static,
{
    // CMD-023（P1-23）：这里是动作执行的入口，`recency` / `settings` 都得先初始化
    // 根目录 —— 否则首批动作的频次记录会落在 `.` 下面。
    ensure_data_root();
    let action = read_arg(id);

    // recency 的键：`web:<查询词>` / `ai:<查询词>` 归到固定插件键，避免时间被拆散到
    // 每个查询词上。**只在真的认得这条动作的分支里记一次** —— 未知 id 不能被记
    // （否则 `recency::score` 会把它当成「打开过」）。CMD-023（P2）原本这些分支
    // 各自 `recency::record`，加上函数开头那一处，同一条动作被记了两遍。
    let recent_key = if action.starts_with("ai:") {
        "ai"
    } else if action.starts_with("web:") {
        "web-home"
    } else if action.starts_with("memo:") {
        "memo"
    } else {
        action.as_str()
    };

    // 「用 AI 提问」兜底行（`ai:<查询词>`）：由 Dart 打开对话面板并预填查询词。
    if action.starts_with("ai:") {
        recency::record(recent_key);
        return 2;
    }

    // 详细搜索的目录条目：设置页 / 系统动作 / 提权动作。
    if let Some(target) = action.strip_prefix("setting:") {
        recency::record(recent_key);
        return match system_catalog::open_setting(target) {
            Ok(()) => 0,
            Err(_) => 3,
        };
    }
    if let Some(action_id) = action.strip_prefix("action:") {
        recency::record(recent_key);
        return match system_catalog::run_action(action_id) {
            Ok(()) => 0,
            Err(_) => 3,
        };
    }
    // 提权形态（详细搜索 Shift+Enter / 右键「以管理员身份运行」）：
    //   `admin:action:<id>` → 白名单动作提权；`admin:app:<path>` / `admin:file:<path>`
    //   → 以管理员身份启动应用 / 打开文件（v1 `launch_app_elevated` 同口径）。
    if let Some(inner) = action.strip_prefix("admin:") {
        // CMD-056：提权动作的 recency 键要**剥掉** `admin:` 前缀 —— `lunac_search`
        // 给的 id 是 `app:<path>`，两边键不一致就等于「从来没打开过」。
        record_launch(inner);
        if let Some(action_id) = inner.strip_prefix("action:") {
            return match system_catalog::run_action_elevated(action_id) {
                Ok(()) => 0,
                Err(_) => 3,
            };
        }
        if let Some(path) = action_path(inner) {
            // 与下面 app: / file: 同口径：不存在立刻报错，存在就丢到后台线程去提权，
            // 不让 ShellExecute(UAC) 卡住 UI 线程。
            if !std::path::Path::new(path).exists() {
                return 3;
            }
            let owned = path.to_string();
            std::thread::spawn(move || elevate(&owned));
            return 0;
        }
        // 兼容旧形态 `admin:<动作 id>`（详细搜索右键菜单在 M1w 时这么拼）。
        return match system_catalog::run_action_elevated(inner) {
            Ok(()) => 0,
            Err(_) => 3,
        };
    }

    // 应用 / 文件结果：id 里带着绝对路径（`app:` / `file:` 前缀）。
    //
    // 非阻塞（CMD-022）：`launch_app` 是 ShellExecuteW，冷启动 / UAC / 网络路径上
    // 能卡几百毫秒到几秒，直接在 UI 线程的 FFI 调用里等就是「按下去没反应」。
    // 这里只做一次 `exists()`（微秒级），启动丢后台线程，立刻回 0。
    if let Some(path) = action_path(&action) {
        if !std::path::Path::new(path).exists() {
            return 3;
        }
        recency::record(recent_key);
        let owned = path.to_string();
        std::thread::spawn(move || {
            let _ = lunac_indexer::app_indexer::launch_app(&owned);
        });
        return 0;
    }

    // Web 搜索兜底行：`web:<查询词>`（用当前引擎）。同样丢后台线程，不等进程起来。
    if let Some(query) = action.strip_prefix("web:") {
        recency::record(recent_key);
        let url = settings::search_url(query);
        std::thread::spawn(move || {
            let _ = open_url(&url);
        });
        return 0;
    }

    // 备忘录：`memo` 打开编辑器，`memo:<id>` 直达某一条（都由 Dart 面板处理）。
    if action == "memo" || action.starts_with("memo:") {
        recency::record(recent_key);
        return 2;
    }

    // 翻译：面板与联网都在 Dart / C ABI 里（`lunac_translate_lookup`），这里只交还 UI。
    if action == "translate" {
        record_launch(recent_key);
        return 2;
    }

    // 文件转换：面板在 Dart，转换在 C ABI（`lunac_convert_plan` / `lunac_convert_run`）。
    if action == "convert" {
        record_launch(recent_key);
        return 2;
    }

    // OCR：面板在 Dart（`lib/search/ocr_panel.dart`），识别走 `lunac_ocr_image`。
    if action == "ocr" {
        record_launch(recent_key);
        return 2;
    }

    // 音乐：面板在 Dart（`lib/search/music_panel.dart`），本地曲库 / 歌词走
    // `lunac_music_library` / `lunac_music_lyrics`，出声由 Flutter 的 just_audio 负责。
    if action == "music" {
        record_launch(recent_key);
        return 2;
    }

    // 代理：面板在 Dart（`lib/search/proxy_panel.dart`），系统代理读写走
    // `lunac_proxy_status` / `lunac_proxy_system_set`。
    if action == "proxy" {
        record_launch(recent_key);
        return 2;
    }

    // 工具编辑器：面板与 `<exe 根>/tools/*.json` 的读写都在 Dart / C ABI
    // （`lunac_mcp_config` / `lunac_mcp_config_save`），这里只交还 UI。
    if action == "tool-editor" {
        record_launch(recent_key);
        return 2;
    }

    // 桌宠：控制台面板在 Dart，桌宠窗在 C ABI（`lunac_pet_*`）。
    if action == "pet" {
        record_launch(recent_key);
        return 2;
    }

    // 已装第三方插件（`plugin:<id>`）：窗口由 Rust `plugin_host` 管，Dart 侧点开后
    // 调 `lunac_plugin_host_open`，这里只交还 UI —— 但必须记一次最近打开，
    // 否则插件行永远排在后面（CMD-056 回归：以前直接落到 `_ => 1`）。
    if action.starts_with("plugin:") && action.len() > "plugin:".len() {
        record_launch(recent_key);
        return 2;
    }

    match action.as_str() {
        // 空查询时的「Web 搜索」行：打开当前引擎首页。
        // CMD-023（P1-15）：起浏览器不能卡在 FFI 里（冷启动 + 默认浏览器首启向导可达数秒），
        // 只做参数校验，发起丢后台线程。
        "web-home" => {
            recency::record("web-home");
            let url = settings::home_url();
            std::thread::spawn(move || {
                let _ = open_url(url);
            });
            0
        }
        // 打开目录同样是 `ShellExecuteW`：同样丢后台线程（CMD-023 P1-15）。
        "open-exe-dir" => match exe_dir() {
            Some(dir) => {
                recency::record("open-exe-dir");
                std::thread::spawn(move || {
                    let _ = open_path(&dir);
                });
                0
            }
            None => 3,
        },
        "open-downloads" => match downloads_dir() {
            Some(dir) => {
                recency::record("open-downloads");
                std::thread::spawn(move || {
                    let _ = open_path(&dir);
                });
                0
            }
            None => 3,
        },
        // AI 对话 / 设置 / 剪贴板历史 / 快捷启动 / 退出：由 Dart 侧处理窗口与占位提示。
        // CMD-056：除了 `quit`，其余都要记一次最近打开（否则它们排不回前面）。
        "ai" | "settings" | "clipboard-history" | "quick-launch" => {
            record_launch(recent_key);
            2
        }
        "quit" => 2,
        _ => 1,
    }
}

/// 记录一次「在 Lunac 里打开」（CMD-056）：所有交给 UI 的内置动作都要走这里。
///
/// 根目录已在 `run_action_impl` 开头初始化过，这里只是把「记录 + 忽略未知 id」
/// 收敛成一个调用点，避免每个分支各写一遍 `ensure_data_root(); recency::record(...)`。
fn record_launch(key: &str) {
    if key.is_empty() {
        return;
    }
    ensure_data_root();
    recency::record(key);
}

/// 释放 `lunac_search` 返回的字符串。空指针是安全的 no-op。
// 导出的 FFI 入口：指针所有权由 Dart 侧交出，这里已判空，签名不能改。
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[no_mangle]
pub extern "C" fn lunac_free_string(ptr: *mut c_char) {
    ffi_void_guard("lunac_free_string", || {
        if !ptr.is_null() {
            unsafe {
                drop(CString::from_raw(ptr));
            }
        }
    })
}

/// 单实例：1 = 本进程是首个实例；0 = 已有实例在跑（调用方 signal 后立即退出）。
///
/// 必须在创建 / 显示窗口之前调用（Dart `main()` 第一件事）—— 首个 Flutter 帧之前
/// 退出，窗口就不会闪一下。
#[no_mangle]
pub extern "C" fn lunac_single_instance_acquire() -> i32 {
    ffi_i32_guard("lunac_single_instance_acquire", || {
        if single_instance::acquire() {
            1
        } else {
            0
        }
    })
}

/// 第二个实例调用：通知已有实例把窗口唤出，然后自己退出。
#[no_mangle]
pub extern "C" fn lunac_single_instance_signal() {
    ffi_void_guard("lunac_single_instance_signal", || {
        let _ = single_instance::signal_existing();
    })
}

/// 启动全局热键（幂等；Windows 为 `RegisterHotKey`，Linux 暂为 no-op）。
#[no_mangle]
pub extern "C" fn lunac_hotkey_start() {
    ffi_void_guard("lunac_hotkey_start", || {
        hotkey::start(exe_dir().unwrap_or_else(|| PathBuf::from(".")));
    })
}

/// 绑定主窗句柄：之后热键 / 再启动一次会直接向主窗 `PostMessage`（事件驱动唤出，
/// 后台不再轮询）。句柄来自 runner 的 `lunac/wake` 通道。
#[no_mangle]
pub extern "C" fn lunac_set_host_window(hwnd: isize) {
    ffi_void_guard("lunac_set_host_window", || {
        hotkey::set_host_window(hwnd);
    })
}

/// 当前唤醒热键组合（`config/hotkey.json`；缺失 = 默认 `Ctrl+Alt+Space`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_hotkey_combo() -> *mut c_char {
    ffi_str_guard("lunac_hotkey_combo", || {
        let combo = match exe_dir() {
            Some(root) => hotkey::current_combo(&root),
            None => String::new(),
        };
        to_c_string(combo)
    })
}

/// 改唤醒热键：先换注册、成功才写 `config/hotkey.json`（失败会回滚旧键）。
///
/// 返回 0 成功 / 1 组合非法 / 2 注册失败（被占用）/ 3 热键线程不可用（含 Linux 未实现）。
#[no_mangle]
pub extern "C" fn lunac_hotkey_set(combo: *const c_char) -> i32 {
    ffi_i32_guard("lunac_hotkey_set", || {
        let combo = read_arg(combo);
        let Some(root) = exe_dir() else {
            return 3;
        };
        match hotkey::set_combo(&root, &combo) {
            Ok(()) => 0,
            Err((code, reason)) => {
                eprintln!("[lunac-hotkey] 改键失败: {reason}");
                code
            }
        }
    })
}

/// 取走待处理的热键按下次数（读一次即清零）。
///
/// Dart 侧轮询到 >0 就**切换**窗口显示状态（可见→隐藏，隐藏→显示并聚焦）。
#[no_mangle]
pub extern "C" fn lunac_wake_take() -> u32 {
    ffi_u32_guard("lunac_wake_take", hotkey::take_wake)
}

/// 取走待处理的「第二个实例启动」次数（读一次即清零）。
///
/// 与热键分开：这里只要求**显示并聚焦**，不切换（v1 同语义）。
#[no_mangle]
pub extern "C" fn lunac_activate_take() -> u32 {
    ffi_u32_guard("lunac_activate_take", hotkey::take_activate)
}

/// 当前默认搜索引擎（`google` / `bing` / `baidu`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_web_engine() -> *mut c_char {
    ffi_str_guard("lunac_web_engine", || {
        to_c_string(settings::current().to_string())
    })
}

/// 切换默认搜索引擎（`google` / `bing` / `baidu`，大小写不敏感）。
/// 返回 1 = 成功并已持久化到 `<exe 根>/config/search.json`；0 = 名字非法。
#[no_mangle]
pub extern "C" fn lunac_set_web_engine(name: *const c_char) -> i32 {
    ffi_i32_guard("lunac_set_web_engine", || {
        ensure_data_root();
        if settings::set(&read_arg(name)) {
            1
        } else {
            0
        }
    })
}

/// 自动更新配置：`{"checkOnStartup":bool,"autoInstall":bool}`（v1 `update.json` 同一格式）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_update_config() -> *mut c_char {
    ffi_str_guard("lunac_update_config", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "checkOnStartup": true, "autoInstall": true }).to_string(),
            );
        };
        let config = settings::update_config(&root);
        to_c_string(
            serde_json::json!({
                "checkOnStartup": config.check_on_startup,
                "autoInstall": config.auto_install,
            })
            .to_string(),
        )
    })
}

/// 写「自动更新」单个开关（两字段同真同假），返回 `{"ok":bool,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_update_auto(on: i32) -> *mut c_char {
    ffi_str_guard("lunac_set_update_auto", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        match settings::set_update_auto(&root, on != 0) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读系统剪贴板的文本（CF_UNICODETEXT；不可用 / 超长时返回空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
/// 只在「窗口被唤出」时调用一次（v1 同口径），不要轮询。
#[no_mangle]
pub extern "C" fn lunac_clipboard_text() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_text", || {
        to_c_string(clipboard::text())
    })
}

/// 唤出时的剪贴板负载：文件（CF_HDROP）> 图片（CF_DIB / CF_DIBV5 → BMP）> 文本。
///
/// 返回 JSON 字符串（`kind` = `files` / `image` / `text` / `empty`），由 Rust 分配，
/// **调用方负责** `lunac_free_string`。只读系统剪贴板；任何失败降级为 `empty`。
#[no_mangle]
pub extern "C" fn lunac_clipboard_payload() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_payload", || {
        to_c_string(clipboard_payload::read_json())
    })
}

/// 剪贴板里 CF_HDROP 的全部路径（JSON 字符串数组，v1 `read_clipboard_file_paths`）。
#[no_mangle]
pub extern "C" fn lunac_clipboard_file_paths() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_file_paths", || {
        to_c_string(json_array(clipboard::file_paths()))
    })
}

/// 剪贴板里扩展名是图片的路径（JSON 数组，v1 `read_clipboard_files`）。
///
/// 唤出时若它非空，界面可插入「OCR / 图片」相关入口（附件泡泡前端改版阶段接入）。
#[no_mangle]
pub extern "C" fn lunac_clipboard_image_files() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_image_files", || {
        to_c_string(json_array(clipboard::image_files()))
    })
}

/// 在资源管理器里定位一个文件 / 文件夹（`explorer /select,<path>`）。
/// 返回 0 = 已发起，1 = 参数非法，3 = 失败。
#[no_mangle]
pub extern "C" fn lunac_reveal_path(path: *const c_char) -> i32 {
    ffi_i32_guard("lunac_reveal_path", || {
        let path = read_arg(path);
        if path.trim().is_empty() || !reveal_path_ok(&path) {
            return 1;
        }
        // CMD-023（P1-15）：`explorer /select,` 起进程要几十到几百毫秒，
        // 在 FFI 里同步等就是「按下去没反应」—— 丢后台线程，立刻回 0。
        std::thread::spawn(move || {
            let _ = reveal_in_explorer(&path);
        });
        0
    })
}

/// 用系统默认程序打开一个 URL（设置面板「检查更新 → 前往下载」）。
///
/// 返回 0 = 已发起，1 = 空串 / 不是 http(s)，3 = 失败。
#[no_mangle]
pub extern "C" fn lunac_open_url(url: *const c_char) -> i32 {
    ffi_i32_guard("lunac_open_url", || {
        let url = read_arg(url);
        let trimmed = url.trim();
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
            return 1;
        }
        // CMD-023（P1-15）：起浏览器同样会阻塞（冷启动 + 默认浏览器的 UAC / 首启向导），
        // 这里只做参数校验，发起交给后台线程，立刻回 0。
        let owned = trimmed.to_string();
        std::thread::spawn(move || {
            let _ = open_url(&owned);
        });
        0
    })
}

/// 取文件 / 应用的 32×32 图标（`data:image/png;base64,...`）；取不到返回空串。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
/// **不要每次击键都调**：图标抽取要走 GDI（内部串行），Dart 侧按路径缓存，
/// 只为结果行首次出现时取一次。
#[no_mangle]
pub extern "C" fn lunac_app_icon(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_app_icon", || {
        let path = read_arg(path);
        if path.trim().is_empty() {
            return to_c_string(String::new());
        }
        to_c_string(lunac_indexer::icon::extract_icon_base64(&path).unwrap_or_default())
    })
}

// ── 内部实现 ─────────────────────────────────────────────────────

// ══════════════════════════════════════════════════════════════════
//  桌宠（v1 `pet.ts` 的窗口 / 形象那一半；见 `pet.rs`）
// ══════════════════════════════════════════════════════════════════
// 所有返回字符串由 Rust 分配，调用方负责 `lunac_free_string`。

/// 读桌宠配置（JSON；字段名与 v1 `lunac.pet.v1` 一致）。
#[no_mangle]
pub extern "C" fn lunac_pet_config() -> *mut c_char {
    ffi_str_guard("lunac_pet_config", || {
        ensure_data_root();
        to_c_string(pet::config_json())
    })
}

/// 合并保存配置（只传关心的字段），并通知已开的桌宠窗套用。
#[no_mangle]
pub extern "C" fn lunac_pet_apply(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_apply", || {
        ensure_data_root();
        to_c_string(pet::apply_json(&read_arg(json)))
    })
}

/// 合并保存「主动反应」配置（v1 `ProactiveCfg`：开关 / 间隔 / 每日上限 / 抓屏频次 /
/// 屏幕最小间隔 / 灵敏度），返回保存后的完整配置 JSON。
#[no_mangle]
pub extern "C" fn lunac_pet_set_proactive(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_proactive", || {
        ensure_data_root();
        to_c_string(pet::set_proactive_json(&read_arg(json)))
    })
}

/// 桌宠语音状态：配置 + GPT-SoVITS 服务 / 参考音色体检 + 一句原因。
///
/// 合成由外部 `gsv_server` 提供；本函数只做 HTTP 连通性与参数检查。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_status() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::status_json(&root))
    })
}

/// 合并保存语音配置（只传关心的字段）；返回 `{ok, error, status}`。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_set(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_set", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::set_json(&root, &read_arg(json)))
    })
}

/// 朗读一段文本（GPT-SoVITS / gsv.cpp）；返回 `{ok, queued, error}`，播放后台进行。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_speak(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_speak", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::speak_json(&root, &read_arg(text)))
    })
}

/// 打开桌宠 / 点「启动服务」：自动拉起 gsv_server（有 Start.bat 优先用它）。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_start() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::start_service_json(&root))
    })
}

/// 停掉由本进程启动的 gsv_server（换模型目录时用）。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_stop() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_stop", || {
        to_c_string(pet_voice::stop_service_json())
    })
}

/// 选择参考音频（单选）；返回 `{ok, canceled, path}`。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_pick_audio() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_pick_audio", || {
        to_c_string(pet_voice::pick_audio_json())
    })
}

/// 读桌宠旁挂文件（`kind`：`hotkeys` / `chains`）；返回 `{"ok":true,"text":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_side_read(
    model_path: *const c_char,
    kind: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_side_read", || {
        ensure_data_root();
        to_c_string(pet::read_side_json(
            &read_arg(model_path),
            &read_arg(kind),
        ))
    })
}

/// 写桌宠旁挂文件；返回 `{"ok":true,"path":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_side_write(
    model_path: *const c_char,
    kind: *const c_char,
    json: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_side_write", || {
        ensure_data_root();
        to_c_string(pet::write_side_json(
            &read_arg(model_path),
            &read_arg(kind),
            &read_arg(json),
        ))
    })
}

/// 只改一条热键的开关（`{"id","keys","name","enabled","action"}`）。
///
/// 返回 `{"ok":true,"hotkeys":[…整表…]}`。开关是「读盘 → 改这一条 → 写盘」，
/// 所以页面拿旧快照也不会把别条的开关带歪 —— 这是热键页唯一能改 `enabled` 的口子。
#[no_mangle]
pub extern "C" fn lunac_pet_hotkey_set_enabled(
    model_path: *const c_char,
    spec: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_hotkey_set_enabled", || {
        ensure_data_root();
        to_c_string(pet::set_hotkey_enabled_json(
            &read_arg(model_path),
            &read_arg(spec),
        ))
    })
}

/// 整表改热键开关（`{"enabled":false}` = 全部关闭）；返回 `{"ok":true,"hotkeys":[…]}`。
///
/// 给「导入进来的热键全是开的」这条老问题一个一次归零的口子。
#[no_mangle]
pub extern "C" fn lunac_pet_hotkeys_set_all(
    model_path: *const c_char,
    spec: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_hotkeys_set_all", || {
        ensure_data_root();
        to_c_string(pet::set_all_hotkeys_enabled_json(
            &read_arg(model_path),
            &read_arg(spec),
        ))
    })
}

/// 列出模型目录下全部 `*.motion3.json`；返回 `{"ok":true,"files":[{path,name}]}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_files(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_files", || {
        ensure_data_root();
        to_c_string(pet::motion_files_json(&read_arg(model_path)))
    })
}

/// 新建一个动作文件（已存在则拒绝）；返回 `{"ok":true,"path":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_write(
    model_path: *const c_char,
    name: *const c_char,
    contents: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_write", || {
        ensure_data_root();
        to_c_string(pet::motion_write_json(
            &read_arg(model_path),
            &read_arg(name),
            &read_arg(contents),
        ))
    })
}

/// 删除一个动作文件。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_delete(
    model_path: *const c_char,
    name: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_delete", || {
        ensure_data_root();
        to_c_string(pet::motion_delete_json(
            &read_arg(model_path),
            &read_arg(name),
        ))
    })
}

/// 重命名一个动作文件（新名留在原目录）；返回 `{"ok":true,"path":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_rename(
    model_path: *const c_char,
    from: *const c_char,
    to: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_rename", || {
        ensure_data_root();
        to_c_string(pet::motion_rename_json(
            &read_arg(model_path),
            &read_arg(from),
            &read_arg(to),
        ))
    })
}

/// 递归列出模型目录下的 `*.exp3.json`（热键「重新导入」的回落数据源）。
#[no_mangle]
pub extern "C" fn lunac_pet_exp3_files(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_exp3_files", || {
        ensure_data_root();
        to_c_string(pet::exp3_files_json(&read_arg(model_path)))
    })
}

/// 扫模型文件夹根（`model3` / `vtube` / `cdi3` 三类路径）。
#[no_mangle]
pub extern "C" fn lunac_pet_scan_folder(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_scan_folder", || {
        ensure_data_root();
        to_c_string(pet::scan_folder_json(&read_arg(model_path)))
    })
}

/// 新建一个「模板动作」（CMD-035）：按参数 id 铺两点曲线，排除物理输出。
///
/// `ids` 是 JSON 数组字符串（参数 id 列表），`opts` 是 `{duration,value,includePhysics}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_create(
    model_path: *const c_char,
    name: *const c_char,
    ids: *const c_char,
    opts: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_create", || {
        ensure_data_root();
        let ids: Vec<String> = serde_json::from_str::<Vec<String>>(&read_arg(ids)).unwrap_or_default();
        let opts: serde_json::Value =
            serde_json::from_str(&read_arg(opts)).unwrap_or_else(|_| serde_json::json!({}));
        let duration = opts.get("duration").and_then(|v| v.as_f64()).unwrap_or(2.0);
        let value = opts.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let include_physics = opts
            .get("includePhysics")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        to_c_string(pet::motion_create_json(
            &read_arg(model_path),
            &read_arg(name),
            &ids,
            duration,
            value,
            include_physics,
        ))
    })
}

/// 单个动作的 `Meta` 段（动作页信息展示用）。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_meta(
    model_path: *const c_char,
    name: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_meta", || {
        ensure_data_root();
        to_c_string(pet::motion_meta_json(
            &read_arg(model_path),
            &read_arg(name),
        ))
    })
}

/// 读 `lunac.params.json` 的参数置顶表；返回 `{"ok":true,"params":[{id,value}]}`。
#[no_mangle]
pub extern "C" fn lunac_pet_params(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_params", || {
        ensure_data_root();
        let model_path = read_arg(model_path);
        let params = pet::pet_model_dir_from_path(&model_path)
            .map(|dir| pet::read_params(&dir))
            .unwrap_or_default();
        to_c_string(serde_json::json!({ "ok": true, "params": params }).to_string())
    })
}

/// 写 `lunac.params.json`；`params` 是 `[{id,value}]` 的 JSON 数组字符串。
#[no_mangle]
pub extern "C" fn lunac_pet_params_save(model_path: *const c_char, params: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_params_save", || {
        ensure_data_root();
        let list: Vec<serde_json::Value> =
            serde_json::from_str(&read_arg(params)).unwrap_or_default();
        let model_path = read_arg(model_path);
        let result = match pet::pet_model_dir_from_path(&model_path) {
            Ok(dir) => pet::write_params(&dir, &list),
            Err(e) => Err(e),
        };
        to_c_string(
            match result {
                Ok(()) => serde_json::json!({ "ok": true }).to_string(),
                Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
            },
        )
    })
}

/// 单个动作的「循环常驻」开关；返回 `{"ok":true,"idleMotions":[...]}`。
#[no_mangle]
pub extern "C" fn lunac_pet_idle_motion(
    model_path: *const c_char,
    name: *const c_char,
    on: bool,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_idle_motion", || {
        ensure_data_root();
        to_c_string(pet::set_idle_motion_json(
            &read_arg(model_path),
            &read_arg(name),
            on,
        ))
    })
}

/// 让桌宠在气泡里说一句话（逐字输出；AI 回复 / 主动搭话复用）。
#[no_mangle]
pub extern "C" fn lunac_pet_say(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_say", || {
        ensure_data_root();
        to_c_string(pet::say(&read_arg(text)))
    })
}

/// 流式回复的一段增量（追加到气泡，不重播逐字动画）。
#[no_mangle]
pub extern "C" fn lunac_pet_say_delta(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_say_delta", || {
        ensure_data_root();
        to_c_string(pet::say_delta(&read_arg(text)))
    })
}

/// 流式回复结束（去掉「思考中」）。
#[no_mangle]
pub extern "C" fn lunac_pet_say_done() -> *mut c_char {
    ffi_str_guard("lunac_pet_say_done", || {
        ensure_data_root();
        to_c_string(pet::say_done())
    })
}

/// 流式回复失败（结束思考态并显示错误）。
#[no_mangle]
pub extern "C" fn lunac_pet_say_error(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_say_error", || {
        ensure_data_root();
        to_c_string(pet::say_error(&read_arg(text)))
    })
}

#[no_mangle]
pub extern "C" fn lunac_pet_request_core_ids() -> *mut c_char {
    ffi_str_guard("lunac_pet_request_core_ids", || {
        ensure_data_root();
        to_c_string(pet::request_core_ids())
    })
}

/// 播放 `Lunac` 合成组里的第 `index` 个动作（行号 = `list_motion_files` 顺序）。
#[no_mangle]
pub extern "C" fn lunac_pet_play_motion(index: u32) -> *mut c_char {
    ffi_str_guard("lunac_pet_play_motion", || {
        ensure_data_root();
        to_c_string(pet::play_motion(index))
    })
}

/// AI 工具动作桥（CMD-035 Item 4）：把 `PetControl` 的一次调用转成桌宠窗的 `ai-action`。
///
/// `action` 是 `auto` / `motion` / `param` / `expression` / `chain` / `hotkey` 之一，
/// `name` 是词表里的名字（热键键串 / 动作名 / 动作链名 / 参数 id / 表情名），
/// `value` 只有 `param`（参数值）与 `expression`（0 = 关）用得到，NaN 表示「不带」。
///
/// 页面侧解析不到就静默（名字来自 AI，可能已过时），所以这里的 `ok` 只表示
/// 「消息已投出」而不是「动作真的命中了」。
#[no_mangle]
pub extern "C" fn lunac_pet_ai_action(
    action: *const c_char,
    name: *const c_char,
    value: f64,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_ai_action", || {
        ensure_data_root();
        to_c_string(pet::ai_action_json(
            &read_arg(action),
            &read_arg(name),
            value,
        ))
    })
}

/// 读模型的物理输出参数 id（新建动作模板默认排除它们）。
#[no_mangle]
pub extern "C" fn lunac_pet_physics_outputs(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_physics_outputs", || {
        ensure_data_root();
        to_c_string(pet::physics_outputs_json(&read_arg(model_path)))
    })
}

/// 显示桌宠（首次调用会起窗口线程）。
#[no_mangle]
pub extern "C" fn lunac_pet_show() -> *mut c_char {
    ffi_str_guard("lunac_pet_show", || {
        ensure_data_root();
        to_c_string(pet::show())
    })
}

/// 显示桌宠并打开**站内控制台**（WebView 里的形象 / 热键 / 调试）。
#[no_mangle]
pub extern "C" fn lunac_pet_open_console() -> *mut c_char {
    ffi_str_guard("lunac_pet_open_console", || {
        ensure_data_root();
        to_c_string(pet::open_console())
    })
}

/// 隐藏桌宠（保留窗口与渲染器）。
#[no_mangle]
pub extern "C" fn lunac_pet_hide() -> *mut c_char {
    ffi_str_guard("lunac_pet_hide", || {
        ensure_data_root();
        to_c_string(pet::hide())
    })
}

/// 退出桌宠（销毁窗口与 WebView2）。
#[no_mangle]
pub extern "C" fn lunac_pet_quit() -> *mut c_char {
    ffi_str_guard("lunac_pet_quit", || {
        ensure_data_root();
        to_c_string(pet::quit())
    })
}

/// 鼠标穿透（v1 口径：只能从控制台控制）。
///
/// CMD-023（P1-15）：参数类型必须与 Dart 侧 `callBoolArg` 的 C 签名对齐 ——
/// `pet.dart` 的 `_BoolArgC = Pointer<Utf8> Function(Bool)`，而 `dart:ffi` 的
/// `Bool` 是 **1 字节 `Uint8`**（`sizeof(Bool) == 1`）。Rust 的 `bool` 也是 1 字节，
/// 但按 ABI 传 `bool` 属于「未定义布局」，官方要求用整数类型 —— 所以收 `u8`，
/// 再按 `!= 0` 转成布尔。
#[no_mangle]
pub extern "C" fn lunac_pet_set_click_through(on: u8) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_click_through", || {
        ensure_data_root();
        to_c_string(pet::set_click_through(on != 0))
    })
}

/// 置顶开关（参数宽度同 `lunac_pet_set_click_through`）。
#[no_mangle]
pub extern "C" fn lunac_pet_set_topmost(on: u8) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_topmost", || {
        ensure_data_root();
        to_c_string(pet::set_topmost(on != 0))
    })
}

/// 重置桌宠窗位置（清掉记住的坐标，回到主屏右下）。
#[no_mangle]
pub extern "C" fn lunac_pet_reset_position() -> *mut c_char {
    ffi_str_guard("lunac_pet_reset_position", || {
        ensure_data_root();
        to_c_string(pet::reset_position())
    })
}

/// 运行时状态 JSON：`{open, error}`。
#[no_mangle]
pub extern "C" fn lunac_pet_state() -> *mut c_char {
    ffi_str_guard("lunac_pet_state", || {
        to_c_string(pet::state_json())
    })
}

/// 取事件队列（JSON 数组）并清空。Dart 侧用定时器轮询
/// （右键菜单「打开控制台」、滚轮缩放、窗口关闭都从这里来）。
#[no_mangle]
pub extern "C" fn lunac_pet_poll() -> *mut c_char {
    ffi_str_guard("lunac_pet_poll", || {
        to_c_string(pet::poll_events())
    })
}

/// 系统的「选择形象文件」对话框。返回绝对路径；取消 / 失败返回空串。
#[no_mangle]
pub extern "C" fn lunac_pet_pick_file() -> *mut c_char {
    ffi_str_guard("lunac_pet_pick_file", || {
        to_c_string(pet::pick_file())
    })
}

/// 导入**整个模型文件夹**（递归找 `*.model3.json`，校验并写回配置）。
/// 返回 `{ok, model, info, scan, count}`；失败带 `error`。
#[no_mangle]
pub extern "C" fn lunac_pet_import_model_folder(dir: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_import_model_folder", || {
        ensure_data_root();
        to_c_string(pet::import_model_folder(&read_arg(dir)))
    })
}

/// 校验 `*.model3.json`（控制台导入前用）。返回 `pet::ModelInfo` 的 JSON。
#[no_mangle]
pub extern "C" fn lunac_pet_model_info(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_model_info", || {
        to_c_string(pet::model_info_json(&read_arg(path)))
    })
}

/// 「模型调试」一条指令（表情 / 参数）。返回 `{ ok, error, open }`。
#[no_mangle]
pub extern "C" fn lunac_pet_debug(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_debug", || {
        to_c_string(pet::debug_json(&read_arg(json)))
    })
}

/// 起定时任务调度线程（幂等：重复调用是无操作）。App 启动时调一次。
#[no_mangle]
pub extern "C" fn lunac_cron_start() {
    ffi_void_guard("lunac_cron_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        cron::start_scheduler(root);
    })
}

/// 定时任务列表（定义 + 运行态 + `schedulerAlive`）。返回 JSON 字符串。
#[no_mangle]
pub extern "C" fn lunac_cron_list() -> *mut c_char {
    ffi_str_guard("lunac_cron_list", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(cron::list_json(&root))
    })
}

/// 立即运行一条 job（阻塞到跑完；Dart 侧用 `Isolate.run` 调用）。
/// 返回 `{ ok, error, job }`。
#[no_mangle]
pub extern "C" fn lunac_cron_run_now(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cron_run_now", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(cron::run_now(&root, &read_arg(id)))
    })
}

/// 前端忙态（流式对话开始 / 结束）。调度器看到忙就记 `skipped_busy`，不排队。
#[no_mangle]
pub extern "C" fn lunac_cron_set_busy(busy: i32) {
    ffi_void_guard("lunac_cron_set_busy", || {
        cron::set_busy(busy != 0);
    })
}

/// 逐 job 的「无人值守可写」授权（只有用户二次确认后才能打开）。
/// 返回 `{ ok, error, writeAccess }`。
#[no_mangle]
pub extern "C" fn lunac_cron_set_write_access(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cron_set_write_access", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let id = value
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let allow = value
            .get("allow")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        to_c_string(cron::set_write_access(&root, id, allow))
    })
}

/// 启用 / 停用一条定时任务（前端入口）。入参 `{"id":"cron_x","enabled":true}`；
/// 返回 `{ ok, error, enabled }`。重新启用会清掉「自动停用」与连续失败并重排下一次。
#[no_mangle]
pub extern "C" fn lunac_cron_set_enabled(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cron_set_enabled", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let id = value
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let enabled = value
            .get("enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        to_c_string(cron::set_enabled(&root, id, enabled))
    })
}

/// 起任务队列 worker（幂等；App 启动时调一次）。与定时任务共用「同时只跑一个」单飞闸。
#[no_mangle]
pub extern "C" fn lunac_tasks_start() {
    ffi_void_guard("lunac_tasks_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        task_queue::start_worker(root);
    })
}

/// 任务队列快照（`{ok, reason, items:[…]}`）。返回 JSON 字符串。
#[no_mangle]
pub extern "C" fn lunac_tasks_list() -> *mut c_char {
    ffi_str_guard("lunac_tasks_list", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(task_queue::snapshot_json(&root))
    })
}

/// 取消一条**排队中**的任务。入参 `{"id":"task_x"}`；返回 `{ ok, error }`。
#[no_mangle]
pub extern "C" fn lunac_tasks_cancel(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tasks_cancel", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(task_queue::cancel_json(&root, &read_arg(json)))
    })
}

/// 宿主 MCP 桥：阻塞跑完 stdin 上的 JSON-RPC 会话（`lunac.exe --mcp-server` 专用）。
///
/// **必须在 Flutter 初始化之前调用**：agent 把本进程当 stdio MCP 服务器拉起，
/// stdout 只能有协议行。返回 0 = 正常结束。
#[no_mangle]
pub extern "C" fn lunac_mcp_serve() -> i32 {
    ffi_i32_guard("lunac_mcp_serve", || {
        // CMD-056：MCP 桥读 `config/ai.json` 与工具目录，迁移必须先跑完。
        ensure_data_root();
        mcp_bridge::serve_stdio()
    })
}

fn read_arg(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// 数据根目录只注入一次：共享索引 crate、使用频次、设置都从这里取 `<exe 根>`。
static ROOT_INIT: Once = Once::new();

fn ensure_data_root() {
    ROOT_INIT.call_once(|| {
        let root = host_root();
        // 旧布局 → 六桶布局：必须在任何模块读路径之前跑完（幂等 + 标记文件）。
        migration::migrate_once(&root);
        lunac_indexer::set_logger(|level, msg| {
            log::debug(format!("[lunac-indexer][{level}] {msg}"));
        });
        lunac_indexer::init(root.clone());
        recency::init(root.clone());
        settings::init(root);
    });
}

/// 宿主数据根：`LUNAC_DATA_DIR` / `LUNAC_ROOT_DIR` 优先，否则 exe 所在目录。
///
/// 打包后进程在 `<root>\resources\`，**exe 目录并不等于安装根**：daemon 的
/// `routes::data_root()`、`log::install_root()`、`crash::default_root()` 都是这个口径，
/// 数据根相关的初始化必须跟它们一致，否则桥会去 `resources\config\ai.json` 找配置。
pub(crate) fn host_root() -> PathBuf {
    for key in ["LUNAC_DATA_DIR", "LUNAC_ROOT_DIR"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    exe_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// 索引初始化只做一次：预热应用 / 文件索引。
/// 两个 refresh 都只在 Rust 侧起后台线程，本函数立即返回。
static INDEX_INIT: Once = Once::new();

fn ensure_indexer() {
    ensure_data_root();
    INDEX_INIT.call_once(|| {
        lunac_indexer::app_indexer::refresh_if_stale();
        lunac_indexer::file_indexer::init();
    });
}

/// `app:` / `file:` 前缀里取出绝对路径；不是这两类结果时返回 None。
fn action_path(action: &str) -> Option<&str> {
    action
        .strip_prefix("app:")
        .or_else(|| action.strip_prefix("file:"))
}

/// 内置命令过滤：直接命中（标题 / 副标题 / 关键词）在前，拼音（全拼 / 首字母）
/// 命中排在其后；两组内部都保持 CATALOG 的原顺序。
///
/// 排序口径对齐 v1 `app/src/plugins/registry.ts` 的意图（`matchTarget` 里直接命中
/// 优先、拼音 token 是补充命中），但 v1 的插件表是逐插件算分排序，这里按用户要求
/// 「拼音命中不得打乱既有相关性顺序」收敛成两档，不引入新的相关性顺序。
fn search_entries(query: &str) -> Vec<&'static Entry> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return CATALOG.iter().collect();
    }
    let mut direct: Vec<&'static Entry> = Vec::new();
    let mut via_pinyin: Vec<&'static Entry> = Vec::new();
    for entry in CATALOG {
        if entry_direct_match(entry, &needle) {
            direct.push(entry);
        } else if entry_pinyin_match(entry, &needle) {
            via_pinyin.push(entry);
        }
    }
    direct.extend(via_pinyin);
    direct
}

fn entry_direct_match(entry: &Entry, needle: &str) -> bool {
    let haystacks = [
        entry.title.to_lowercase(),
        entry.subtitle.to_lowercase(),
        entry.keywords.to_lowercase(),
    ];
    if haystacks.iter().any(|text| text.contains(needle)) {
        return true;
    }
    // 英文模糊（用户 2026-11-22：所有插件 / 应用都要支持英文模糊）：
    // 按键序列命中，如 `stg` → Settings、`qdcx` 对 `quick...`。
    // 只对长度 ≥ 2 的 ASCII 查询启用，避免单字母把所有条目都捞出来。
    is_fuzzy_query(needle) && haystacks.iter().any(|text| subsequence_match(text, needle))
}

/// 英文子序列匹配：查询词的每个字符按顺序出现即可（不要求连续）。
fn subsequence_match(text: &str, needle: &str) -> bool {
    let mut chars = needle.chars().peekable();
    for ch in text.chars() {
        if chars.peek() == Some(&ch) {
            chars.next();
            if chars.peek().is_none() {
                return true;
            }
        }
    }
    chars.peek().is_none()
}

/// 是否值得走英文子序列匹配（太短的查询会把整张表捞出来）。
fn is_fuzzy_query(query: &str) -> bool {
    query.chars().count() >= 2 && query.chars().all(|ch| ch.is_ascii_alphanumeric())
}


/// 拼音 / 首字母命中：与 v1 `app/src/plugins/registry.ts` 的 `_pinyinTokens` 同口径
/// （对插件名 + 关键词生成全拼与首字母），这里对应标题 + 关键词；副标题是描述性文案，
/// 不参与拼音匹配（v1 对 description 只做包含 / 模糊，不做拼音）。
fn entry_pinyin_match(entry: &Entry, needle: &str) -> bool {
    pinyin_match(entry.title, needle) || pinyin_match(entry.keywords, needle)
}

/// 拼音命中：整串包含（全拼 / 首字母）+ **模糊**（逐音节前缀、允许跳音节）。
///
/// 模糊口径在共享 `lunac_indexer::pinyin::fuzzy_match`（2026-11-13 用户要求
/// 「拼音模糊搜索」）：`kjd` 也能命中「快捷启动」，`wxt` 命中「微信截图」。
fn pinyin_match(text: &str, needle: &str) -> bool {
    lunac_indexer::pinyin::tokens(text)
        .iter()
        .any(|token| token.contains(needle))
        || lunac_indexer::pinyin::fuzzy_match(text, needle)
}

/// 字符串数组 → JSON；序列化不会失败，兜底仍给空数组，绝不返回空指针。
fn json_array(items: Vec<String>) -> String {
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// 翻译失败 → `{"error": "一句人话"}`（Dart 侧先看 `error` 再看结果字段）。
fn translate_error_json(reason: &str) -> String {
    serde_json::json!({ "error": reason }).to_string()
}

/// 一个字符串里有没有 `\0`（C ABI 上它会被截断，等于**悄悄丢数据**）。
///
/// CMD-023（P0-9）：旧实现遇到 `\0` 直接返回 `"[]"` —— 调用方看见的是一份合法
/// 但完全错误的 JSON。现在把 `\0` 换成可见的 `\\u{FFFD}` 占位符再交出去，
/// 至少「有内容但脏」而不是「内容消失」。
fn strip_nul(text: &str) -> String {
    if text.contains('\u{0}') {
        text.replace('\u{0}', "\u{FFFD}")
    } else {
        text.to_string()
    }
}

fn to_c_string(text: String) -> *mut c_char {
    let text = strip_nul(&text);
    match CString::new(text) {
        Ok(s) => s.into_raw(),
        // `strip_nul` 之后理论不可达；真到了这里也绝不返回空指针，也不 panic（这条路径
        // 本身就在 FFI 护栏里，再 panic 一次等于让护栏的兜底也失效）。
        // 兜底值仍是**堆上的 `"[]"`** —— 调用方照旧 `lunac_free_string`，所以不能给静态串。
        // 不走 `CString::new` 就没有会失败的分支，也就不需要 `.expect`。
        Err(_) => unsafe { CString::from_vec_with_nul_unchecked(b"[]\0".to_vec()) }.into_raw(),
    }
}

// ── FFI panic 护栏（CMD-023 P0-9）──────────────────────────────────
//
// 跨 `extern "C"` 边界 panic 是**未定义行为**（Rust 从 1.81 起在这个边界直接 abort，
// 整个 App 连同 Flutter 一起没了）。所有 `#[no_mangle] pub extern "C"` 导出体因此
// 走下面四个护栏：吞掉 panic、把 payload 记进 `crash::write("ffi-panic", …)`、
// 返回该返回类型的安全兜底值。

/// panic payload → 一句人话（字符串 payload 原样，其它退回 Debug 形式）。
fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "非字符串 panic payload".to_string()
    }
}

/// 记录一次 FFI panic（`what` = 导出函数名 / 内部标识）。
fn log_ffi_panic(what: &str, payload: &(dyn std::any::Any + Send)) {
    let detail = panic_detail(payload);
    eprintln!("[lunac-ffi] {what} panic: {detail}");
    crash::write("ffi-panic", &format!("{what}: {detail}"));
}

/// 返回 `*mut c_char` 的导出护栏：panic 时退化成 `"[]"`（调用方仍能 `lunac_free_string`）。
///
/// 闭包返回的仍然是 `*mut c_char`（函数体内部照旧 `to_c_string(...)`），这样护栏之外
/// 不需要改任何一行业务代码 —— 只多一层「panic 不跨 ABI」。
fn ffi_str_guard(what: &str, body: impl FnOnce() -> *mut c_char) -> *mut c_char {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(ptr) => ptr,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            // 兜底给一份合法空 JSON：Dart 侧解析不会炸，界面显示「没有数据」。
            to_c_string("[]".to_string())
        }
    }
}

/// 返回 `*const c_char` 的导出护栏：panic 时退化成空串静态指针（调用方**不得** free）。
fn ffi_const_str_guard(what: &str, body: impl FnOnce() -> *const c_char) -> *const c_char {
    static EMPTY: &[u8] = b"\0";
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(ptr) => ptr,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            EMPTY.as_ptr().cast()
        }
    }
}

/// 返回 `i32` 的导出护栏：panic 时退化成 `3`（失败）。
fn ffi_i32_guard(what: &str, body: impl FnOnce() -> i32) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(code) => code,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            3
        }
    }
}

/// 返回 `u32` 的导出护栏：panic 时退化成 `0`（没有待处理事件）。
fn ffi_u32_guard(what: &str, body: impl FnOnce() -> u32) -> u32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(payload) => {
            log_ffi_panic(what, payload.as_ref());
            0
        }
    }
}

/// 返回 `()` 的导出护栏：panic 只记一笔，不向上展开。
fn ffi_void_guard(what: &str, body: impl FnOnce()) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        log_ffi_panic(what, payload.as_ref());
    }
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
}

fn downloads_dir() -> Option<PathBuf> {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    }?;
    Some(home.join("Downloads"))
}

/// 打开一个本地路径（Windows 用资源管理器，Linux 用 xdg-open，macOS 用 open）。
/// 返回 0 = 已发起，3 = 失败。
fn open_path(path: &std::path::Path) -> i32 {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };

    match cmd.spawn() {
        Ok(_) => 0,
        Err(_) => 3,
    }
}

/// URL 百分号编码：只保留 RFC 3986 的 unreserved 字符，其余按 UTF-8 字节转 `%XX`。
fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 用系统默认程序打开一个 URL。返回是否已发起。
#[cfg(windows)]
fn open_url(url: &str) -> bool {
    shell_open(url, None)
}

#[cfg(target_os = "macos")]
fn open_url(url: &str) -> bool {
    Command::new("open").arg(url).spawn().is_ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_url(url: &str) -> bool {
    Command::new("xdg-open").arg(url).spawn().is_ok()
}

/// 路径能不能交给 `explorer.exe /select,"<path>"`。
///
/// CMD-023（P1-15）：`/select,"…"` 是靠引号定界的，路径里再出现 `"` 就能提前闭合、
/// 把后面一段变成**新的参数**；控制字符（CR / LF / NUL）同样会打坏命令解析。
/// 合法的 Windows 路径本来也容不下这些字符。
fn reveal_path_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('"')
        && !path.chars().any(|c| c.is_control() || c == '\u{0}')
}

/// 在文件管理器里定位路径。Windows 用 `explorer /select,`；其它平台打开父目录。
#[cfg(windows)]
fn reveal_in_explorer(path: &str) -> bool {
    if !reveal_path_ok(path) {
        return false;
    }
    shell_open("explorer.exe", Some(&format!("/select,\"{path}\"")))
}

#[cfg(not(windows))]
fn reveal_in_explorer(path: &str) -> bool {
    if !reveal_path_ok(path) {
        return false;
    }
    let target = std::path::Path::new(path);
    let parent = target.parent().unwrap_or(target);
    Command::new("xdg-open").arg(parent).spawn().is_ok()
}

/// `ShellExecuteW("open", target, params)`：不弹控制台窗口，URL 与资源管理器都走这里。
#[cfg(windows)]
fn shell_open(target: &str, params: Option<&str>) -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let op = wide("open");
    let file = wide(target);
    let params = params.map(wide);
    let result = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            params.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            std::ptr::null(),
            1,
        )
    };
    // ShellExecute 的返回值 > 32 才算成功（<= 32 是错误码）。
    result > 32
}

#[cfg(test)]
mod ffi_guard_tests {
    /// CMD-049A 的硬要求：`lib.rs` 里**每一个** `pub extern "C" fn` 都套在 `ffi_*_guard` 里。
    ///
    /// 用 `include_str!` 读自己，扫「签名行之后 8 行内是否出现 `ffi_*_guard(`」。
    /// 之所以不用正则扫整个文件：避免把别的函数（或注释里）的 guard 误算进来。
    #[test]
    fn every_ffi_export_is_wrapped_in_a_guard() {
        let source = include_str!("lib.rs");
        let lines: Vec<&str> = source.lines().collect();
        let mut total = 0usize;
        let mut missing: Vec<String> = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub extern \"C\" fn")
                && !trimmed.starts_with("pub unsafe extern \"C\" fn")
            {
                continue;
            }
            total += 1;
            let end = (i + 8).min(lines.len());
            let window = lines[i..end].join("\n");
            if !window.contains("_guard(") {
                missing.push(format!("第 {} 行：{}", i + 1, trimmed));
            }
        }
        assert!(total > 300, "导出数量异常（只找到 {total} 个）");
        assert!(
            missing.is_empty(),
            "有 {} 个 FFI 导出没套 ffi_*_guard：\n{}",
            missing.len(),
            missing.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_nul_terminated_and_readable() {
        let ptr = lunac_agent_status();
        assert!(!ptr.is_null(), "status pointer must never be null");
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .expect("status must be UTF-8");
        assert!(s.starts_with("agent:"), "unexpected status: {s}");
        assert_eq!(lunac_abi_version(), ABI_VERSION);
    }

    /// CMD-023（P0-9）：内部 NUL 不能被`CString::new` 吞成 `"[]"`。
    #[test]
    fn to_c_string_replaces_interior_nul_instead_of_dropping_content() {
        let text = to_c_string("ab\u{0}cd".to_string());
        assert!(!text.is_null());
        let back = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_string();
        lunac_free_string(text);
        // `CStr` 只看得到第一个 NUL 之前："ab"。关键是**不是** "[]"。
        assert!(back.starts_with("ab"), "内联 NUL 之前的字节要保住：{back}");
        // 纯 JSON 场景：NUL 换成可见占位符，内容不会整段消失。
        assert!(!strip_nul(r#"{"a":"x\u{0}y"}"#).contains('\u{0}'));
        assert!(strip_nul("x\u{0}y").contains('\u{FFFD}'));
        // 没有 NUL 时原样返回（不引入多余拷贝语义差异）。
        assert_eq!(strip_nul("plain"), "plain");
    }

    /// CMD-023（P0-9）：护栏必须吞掉 panic 并给出兜底值，而不是跨 ABI 展开。
    #[test]
    fn ffi_guards_catch_panics_and_return_fallbacks() {
        // str：panic ⇒ "[]"（仍是可 free 的合法 JSON）。
        let ptr = ffi_str_guard("test-str", || panic!("boom-str"));
        assert!(!ptr.is_null());
        let back = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        lunac_free_string(ptr);
        assert_eq!(back, "[]");

        // 正常返回路径原样透传。
        let ok = ffi_str_guard("test-str-ok", || to_c_string(r#"{"ok":true}"#.to_string()));
        let ok_back = unsafe { CStr::from_ptr(ok) }.to_str().unwrap().to_string();
        lunac_free_string(ok);
        assert_eq!(ok_back, r#"{"ok":true}"#);

        // i32 / u32 / void：兜底 3 / 0 / 不展开。
        assert_eq!(ffi_i32_guard("test-i32", || panic!("boom-i32")), 3);
        assert_eq!(ffi_i32_guard("test-i32-ok", || 7), 7);
        assert_eq!(ffi_u32_guard("test-u32", || panic!("boom-u32")), 0);
        assert_eq!(ffi_u32_guard("test-u32-ok", || 9), 9);
        let reached = std::cell::Cell::new(false);
        ffi_void_guard("test-void", || panic!("boom-void"));
        ffi_void_guard("test-void-ok", || reached.set(true));
        assert!(reached.get(), "正常路径必须执行");

        // const str（`lunac_agent_status` 那一类）：panic ⇒ 空串静态指针，
        // **不得** free —— 兜底值只能是静态内存，绝不是 `to_c_string` 的堆内存。
        let ptr = ffi_const_str_guard("test-const-str", || panic!("boom-const"));
        assert!(!ptr.is_null());
        let back = unsafe { CStr::from_ptr(ptr) };
        assert_eq!(back.to_bytes(), b"", "panic 兜底必须是空串");
        // 正常路径原样透传（静态串）。
        static OK: &[u8] = b"agent: ready\0";
        let ok = ffi_const_str_guard("test-const-ok", || OK.as_ptr().cast());
        assert_eq!(unsafe { CStr::from_ptr(ok) }.to_bytes(), b"agent: ready");
    }

    /// CMD-030（P0-9 收尾）：`catch_unwind` 护栏必须覆盖**每一个** C ABI 导出。
    ///
    /// 用一个代码级断言把 296/296 钉死：数源码里 `pub extern "C" fn` 的条数，再数
    /// 紧跟其后第一次调用的护栏，两边必须相等。这样以后新增导出忘了加护栏会直接挂测试，
    /// 而不是等运行时跨 ABI 展开成 UB。
    #[test]
    fn every_ffi_export_is_wrapped_in_a_catch_unwind_guard() {
        let source = include_str!("lib.rs");
        let mut exports = 0usize;
        let mut guarded = 0usize;
        let mut unguarded: Vec<&str> = Vec::new();
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let Some(name) = line
                .strip_prefix("pub extern \"C\" fn ")
                .and_then(|rest| rest.split(|c: char| !c.is_alphanumeric() && c != '_').next())
            else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            exports += 1;
            // 签名可能跨多行（参数长龙），往下最多看 16 行找第一个护栏调用；
            // `lunac_free_string` 是唯一的显式例外（只碰空指针判断 + CString::from_raw）。
            let window = &lines[index..(index + 16).min(lines.len())];
            let wrapped = window.iter().any(|text| text.contains("_guard(\""));
            if wrapped || name == "lunac_free_string" {
                guarded += 1;
            } else {
                unguarded.push(name);
            }
        }
        assert_eq!(
            unguarded,
            Vec::<&str>::new(),
            "这些导出没有 catch_unwind 护栏，panic 会跨 ABI 展开"
        );
        assert_eq!(exports, guarded, "导出总数与已护栏数必须相等");
        assert!(
            exports >= 296,
            "P0-9 口径是 296 个导出全部有护栏，实际只数到 {exports}"
        );
    }

    /// CMD-041：三个 `lunac_cu_*` 导出必须存在，且都在 `ffi_str_guard` 里
    /// （上面那条通用测试已经逐个检查，这里再按名字钉一遍，免得将来被误删）。
    #[test]
    fn computer_use_exports_are_guarded_and_callable_with_null() {
        let source = include_str!("lib.rs");
        for name in ["lunac_cu_list", "lunac_cu_frame", "lunac_cu_control"] {
            assert!(
                source.contains(&format!("pub extern \"C\" fn {name}(")),
                "{name} 必须导出"
            );
            let at = source.find(&format!("pub extern \"C\" fn {name}("));
            let tail: String = at.map(|i| source[i..].chars().take(200).collect()).unwrap_or_default();
            assert!(
                tail.contains(&format!("ffi_str_guard(\"{name}\"")),
                "{name} 必须包在 ffi_str_guard 里"
            );
        }
        // 空指针（Dart 侧漏传）不许把 panic 展开过 ABI：只回一个明确的错误 JSON。
        let list = lunac_cu_list();
        assert!(!list.is_null());
        let frame = lunac_cu_frame(std::ptr::null());
        assert!(!frame.is_null());
        let control = lunac_cu_control(std::ptr::null(), std::ptr::null());
        assert!(!control.is_null());
        for ptr in [list, frame, control] {
            if !ptr.is_null() {
                // 每个指针都由上面这几次调用分配，且各释放一次。
                lunac_free_string(ptr);
            }
        }
    }

    /// CMD-023（P1-15）：`explorer /select,` 前的引号 / 控制字符必须拒。
    #[test]
    fn reveal_path_rejects_quotes_and_control_chars() {
        assert!(reveal_path_ok(r"C:\Users\me\a.txt"));
        assert!(reveal_path_ok(r"D:\目录\文件 带空格.txt"));
        // 引号能提前闭合 `/select,"…"` 的边界 ⇒ 后面一段会变成新参数。
        assert!(!reveal_path_ok(r#"C:\a" /root,"#));
        assert!(!reveal_path_ok("C:\\a\""),);
        assert!(!reveal_path_ok(""));
        // CR / LF / NUL / 其它控制字符都会打坏命令行。
        assert!(!reveal_path_ok("C:\\a\nb"));
        assert!(!reveal_path_ok("C:\\a\rb"));
        assert!(!reveal_path_ok("C:\\a\u{0}b"));
        assert!(!reveal_path_ok("C:\\a\u{1}b"));

        // FFI 入口：非法路径立刻回 1（不发进程）。
        let bad = std::ffi::CString::new("C:\\a\"b").unwrap();
        assert_eq!(lunac_reveal_path(bad.as_ptr()), 1);
        // 空串同样回 1。
        let empty = std::ffi::CString::new("").unwrap();
        assert_eq!(lunac_reveal_path(empty.as_ptr()), 1);
        // 空指针（Dart 侧没传）也不炸。
        assert_eq!(lunac_reveal_path(std::ptr::null()), 1);
    }

    #[test]
    fn empty_query_returns_the_whole_catalog() {
        assert_eq!(search_entries("").len(), CATALOG.len());
        assert_eq!(search_entries("   ").len(), CATALOG.len());
    }

    #[test]
    fn filters_by_title_subtitle_and_keywords() {
        let by_title = search_entries("设置");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, "settings");

        let by_keyword = search_entries("download");
        assert_eq!(by_keyword.len(), 1);
        assert_eq!(by_keyword[0].id, "open-downloads");

        // 大小写不敏感（英文关键词）
        let by_upper = search_entries("EXIT");
        assert_eq!(by_upper.len(), 1);
        assert_eq!(by_upper[0].id, "quit");
    }

    /// 全拼命中：与 v1 `app/src/plugins/registry.ts` 的 `_pinyinTokens` 同口径
    /// （「快捷启动」→ kuaijieqidong，`qidong` 是它的后缀，v1 用 contains）。
    #[test]
    fn pinyin_full_match_hits_chinese_titles() {
        assert_eq!(search_entries("kuaijieqidong")[0].id, "quick-launch");
        assert_eq!(search_entries("qidong")[0].id, "quick-launch");
        assert_eq!(search_entries("jiantieban")[0].id, "clipboard-history");
        assert_eq!(search_entries("beiwanglu")[0].id, "memo");
        assert_eq!(search_entries("shezhi")[0].id, "settings");
    }

    /// 首字母命中：快捷启动 → kjqd、剪贴板历史 → jtbls。
    #[test]
    fn pinyin_initials_match_chinese_titles() {
        assert_eq!(search_entries("kjqd")[0].id, "quick-launch");
        assert_eq!(search_entries("jtbls")[0].id, "clipboard-history");
        assert_eq!(search_entries("bwl")[0].id, "memo");
    }

    /// 大小写不敏感（查询词统一小写后与 token 比较）。
    #[test]
    fn pinyin_matching_is_case_insensitive() {
        assert_eq!(search_entries("QiDong")[0].id, "quick-launch");
        assert_eq!(search_entries("KJQD")[0].id, "quick-launch");
    }

    /// 中英混排：英文部分走直接匹配，汉字部分走拼音（「Web 搜索」→ sousuo / ss）。
    #[test]
    fn mixed_chinese_english_entries_match_both_ways() {
        assert_eq!(search_entries("web")[0].id, "web-home");
        assert_eq!(search_entries("sousuo")[0].id, "web-home");
        assert!(search_entries("ss").iter().any(|e| e.id == "web-home"));
    }

    /// 排序：直接命中排在拼音命中之前（「ss」直接命中 AI 的 assistant，拼音命中 Web 搜索）。
    #[test]
    fn pinyin_matches_rank_after_direct_matches() {
        let hits = search_entries("ss");
        assert_eq!(
            hits[0].id, "ai",
            "直接命中（assistant）必须排在拼音命中之前"
        );
        let web = hits
            .iter()
            .position(|e| e.id == "web-home")
            .expect("Web 搜索应按首字母 ss 命中");
        assert!(web > 0);
    }

    /// 不误命中：「qd」只属于「快捷启动」的首字母（kjqd），不该带出其它条目。
    #[test]
    fn pinyin_does_not_match_entries_without_those_letters() {
        let ids: Vec<&str> = search_entries("qd").iter().map(|e| e.id).collect();
        assert_eq!(ids, vec!["quick-launch"]);
        assert!(search_entries("zzz").is_empty());
    }

    /// 模糊拼音（2026-11-13 用户要求）：允许逐音节前缀与跳音节。
    #[test]
    fn pinyin_fuzzy_hits_skipped_letters() {
        // k + j + 跳过 q + d
        assert!(search_entries("kjd").iter().any(|e| e.id == "quick-launch"));
        // 音节前缀混合：kuai + j + q + d
        assert!(
            search_entries("kuaijqd")
                .iter()
                .any(|e| e.id == "quick-launch")
        );
        // 中间的「贴板」被跳过
        assert!(
            search_entries("jls")
                .iter()
                .any(|e| e.id == "clipboard-history")
        );
        // 顺序不对仍然不命中（其它条目可能有自己的字序组合，这里只锁「快捷启动」）
        assert!(
            !search_entries("dkj")
                .iter()
                .any(|e| e.id == "quick-launch")
        );
    }

    /// 英文模糊（用户 2026-11-22）：子序列命中；太短的查询不做子序列。
    #[test]
    fn english_fuzzy_matches_subsequences_but_not_single_letters() {
        assert!(subsequence_match("settings", "stg"));
        assert!(subsequence_match("clipboard history", "cbh"));
        assert!(!subsequence_match("settings", "gt"));
        assert!(!is_fuzzy_query("s"), "单字母不能开启子序列匹配");
        assert!(is_fuzzy_query("stg"));
        // 中文标题里的英文部分也走同一口径（直接命中优先）。
        let hits: Vec<&str> = search_entries("stg").iter().map(|e| e.id).collect();
        assert!(hits.contains(&"settings"), "{hits:?}");
    }

    /// Dart 面板复用的 `lunac_text_match`：空查询全命中；英文 / 拼音都认。
    #[test]
    fn text_match_shared_with_dart_accepts_english_fuzzy_and_pinyin() {
        let call = |text: &str, query: &str| {
            let text = std::ffi::CString::new(text).unwrap();
            let query = std::ffi::CString::new(query).unwrap();
            lunac_text_match(text.as_ptr(), query.as_ptr()) == 1
        };
        assert!(call("晴天", ""));
        assert!(call("晴天", "qing"));
        assert!(call("晴天", "qt"));
        assert!(call("QQ Music", "qqm"));
        assert!(call("QQ Music", "music"));
        assert!(!call("QQ Music", "zzz"));
    }

    #[test]
    fn json_payload_has_the_contract_fields() {
        let raw = lunac_search(std::ptr::null());        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("json must be UTF-8")
            .to_string();
        lunac_free_string(raw);

        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        let arr = parsed.as_array().expect("array");
        // 空查询 = 插件目录 + 最近打开的应用（索引未扫到应用时就是完整目录）。
        assert!(arr.len() >= CATALOG.len(), "内置动作不能被应用挤掉");
        for item in arr {
            for key in ["id", "title", "subtitle", "kind"] {
                assert!(item.get(key).and_then(|v| v.as_str()).is_some(), "missing {key}");
            }
            assert_ne!(item["kind"], "file", "简要搜索不得返回文件");
        }
    }

    #[test]
    fn brief_search_never_returns_files() {
        // 文件只属于详细搜索；简要搜索列表里不应出现 kind=file（2026-11-21 用户口径）。
        for query in ["a", "cargo", "test", "设置"] {
            let input = CString::new(query).unwrap();
            let raw = lunac_search(input.as_ptr());
            assert!(!raw.is_null());
            let text = unsafe { CStr::from_ptr(raw) }
                .to_str()
                .expect("json must be UTF-8")
                .to_string();
            lunac_free_string(raw);
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
            let arr = parsed.as_array().expect("array");
            assert!(
                arr.iter().all(|item| item["kind"] != "file"),
                "query={query} 不得返回文件：{text}"
            );
        }
    }

    #[test]
    fn recency_order_is_time_desc_with_stable_ties() {
        let mut items = vec![
            (10, 0, serde_json::json!({"id": "old"})),
            (30, 1, serde_json::json!({"id": "new"})),
            (30, 2, serde_json::json!({"id": "new-tie"})),
            (0, 3, serde_json::json!({"id": "never"})),
        ];
        sort_by_recency(&mut items);
        let ids: Vec<&str> = items
            .iter()
            .map(|(_, _, value)| value["id"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(ids, ["new", "new-tie", "old", "never"]);
    }

    #[test]
    fn run_action_reports_unknown_and_ui_owned_ids() {
        let unknown = CString::new("nope").unwrap();
        assert_eq!(lunac_run_action(unknown.as_ptr()), 1);

        let ui = CString::new("ai").unwrap();
        assert_eq!(lunac_run_action(ui.as_ptr()), 2);

        // 「用 AI 提问」兜底行同样交给 UI（打开对话面板并预填查询词）。
        let ask = CString::new("ai:how to test").unwrap();
        assert_eq!(lunac_run_action(ask.as_ptr()), 2);

        // 翻译由 Dart 面板接管。
        let translate = CString::new("translate").unwrap();
        assert_eq!(lunac_run_action(translate.as_ptr()), 2);

        // 工具编辑器（工具定义面板）同样由 Dart 接管。
        let tools = CString::new("tool-editor").unwrap();
        assert_eq!(lunac_run_action(tools.as_ptr()), 2);

        // C ABI：空输入返回 `{"error": …}`（不 panic、不碰网络）。
        let raw = lunac_translate_lookup(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        );
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("error json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert_eq!(
            parsed.get("error").and_then(|v| v.as_str()),
            Some("没有要翻译的内容")
        );
    }

    #[test]
    fn quick_launch_is_ui_owned_and_searchable() {
        assert!(search_entries("启动器")
            .iter()
            .any(|entry| entry.id == "quick-launch"));
        let id = CString::new("quick-launch").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 2);
    }

    /// CMD-056：所有交给 UI 的内置动作都要记一次「最近打开」，且返回 2（uiHandled）。
    ///
    /// 「记过」的判据是 `recency::score` 变成非 0 —— `record` 写的是真实毫秒时间戳。
    /// `quit` 是唯一例外（退出程序不该把它自己顶到列表最前面）。
    #[test]
    fn ui_actions_are_recorded_for_recency_and_handled() {
        let run = |action: &str| {
            let value = CString::new(action).unwrap();
            lunac_run_action(value.as_ptr())
        };
        // `plugin:demo` 是已装第三方插件的 id 形态（CMD-056 回归点：以前落到 `_ => 1`）。
        let cases = [
            "translate",
            "convert",
            "ocr",
            "music",
            "proxy",
            "tool-editor",
            "pet",
            "ai",
            "settings",
            "clipboard-history",
            "quick-launch",
            "plugin:demo",
        ];
        for action in cases {
            assert_eq!(run(action), 2, "{action} 应由 UI 处理");
            assert!(
                recency::score(action) > 0,
                "{action} 没有记进最近打开表"
            );
        }
        // 退出不记录（否则每次退出都把 quit 顶到最前）。
        assert_eq!(run("quit"), 2);
        assert_eq!(recency::score("quit"), 0, "quit 不该被记录");
    }

    /// CMD-056：`admin:app:<路径>` 的最近打开键要剥掉 `admin:` 前缀。
    ///
    /// `lunac_search` 给的 id 是 `app:<path>`；两边键不一致就等于「从来没打开过」，
    /// 提权启动的应用永远排不回前面。
    ///
    /// **绝不真的提权**：这条测试曾经传 `current_exe()`，于是 UAC 把测试进程以管理
    /// 员身份重启、递归无限弹窗（2026-12-06 实测事故）。现在副作用走注入闭包，
    /// 这条只验「键怎么记」，一个进程都不起。
    #[test]
    fn elevated_launch_records_the_inner_key_without_admin_prefix() {
        // 用一份真实存在的普通文件当「应用」：`run_action_impl` 只做 `exists()` 判据。
        let dir = std::env::temp_dir().join(format!("lunac-elev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("app.exe");
        std::fs::write(&path, b"stub").expect("write stub");
        let path = path.to_string_lossy().to_string();

        let action = format!("admin:app:{path}");
        let value = CString::new(action.as_str()).unwrap();
        let launched: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = launched.clone();
        // 文件存在 ⇒ 0（启动类）；这里只关心记录的键与「提权目标是谁」。
        assert_eq!(
            run_action_with(value.as_ptr(), move |target: &str| {
                sink.lock().unwrap().push(target.to_string());
            }),
            0
        );
        assert!(
            recency::score(&format!("app:{path}")) > 0,
            "必须记成 app:<path>"
        );
        assert_eq!(
            recency::score(&action),
            0,
            "不能把带 admin: 前缀的键记进去"
        );
        // 提权副作用只该拿到这一个目标（后台线程可能稍后才跑，给一点余量）。
        for _ in 0..50 {
            if !launched.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(launched.lock().unwrap().as_slice(), [path.clone()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-056：最近打开的应用即使相关性排在第 7 位以后，也要被置顶到前 6。
    ///
    /// 用的是 `rank_apps_by_recency` 本身（真实 `lunac_search` 的候选来自
    /// `lunac-indexer` 的进程级根目录，单测没法替换那份数据）。
    #[test]
    fn recency_pins_a_recent_app_into_the_top_six() {
        let entry = |index: usize| lunac_indexer::app_indexer::AppEntry {
            name: format!("Match{index}"),
            path: format!("C:\\Apps\\match-{index:02}.exe"),
            icon: None,
            source: "custom".to_string(),
        };
        // 8 个都命中查询，相关性顺序固定为 1..=8。
        let candidates: Vec<_> = (1..=8).map(entry).collect();
        // 只有第 8 个（相关性最后）最近打开过。
        let recent = "app:C:\\Apps\\match-08.exe";
        let score = move |key: &str| if key == recent { 1_700_000_000_000 } else { 0 };

        let ranked = rank_apps_by_recency(candidates.clone(), MAX_APP_HITS, score);
        assert_eq!(ranked.len(), MAX_APP_HITS, "结果要截到 6 条");
        assert_eq!(
            ranked[0].path, "C:\\Apps\\match-08.exe",
            "最近打开的应用必须置顶：{:?}",
            ranked.iter().map(|a| &a.name).collect::<Vec<_>>()
        );
        // 其余保持原相关性顺序（稳定排序）。
        let rest: Vec<&str> = ranked[1..].iter().map(|a| a.name.as_str()).collect();
        assert_eq!(rest, ["Match1", "Match2", "Match3", "Match4", "Match5"]);

        // 没有任何记录时顺序完全不变（不引入新的相关性顺序）。
        let none = rank_apps_by_recency(candidates, MAX_APP_HITS, |_| 0);
        let names: Vec<&str> = none.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Match1", "Match2", "Match3", "Match4", "Match5", "Match6"]);
    }

    #[test]
    fn action_path_strips_app_and_file_prefixes() {
        assert_eq!(action_path("app:C:\\Tools\\a.exe"), Some("C:\\Tools\\a.exe"));
        assert_eq!(action_path("file:D:\\Docs\\b.pdf"), Some("D:\\Docs\\b.pdf"));
        assert_eq!(action_path("open-exe-dir"), None);
    }

    /// 不存在的路径：立刻回 `3`，不能卡在 ShellExecute 上（CMD-022）。
    #[test]
    fn missing_file_action_reports_3_immediately() {
        let started = std::time::Instant::now();
        let id = CString::new("file:Z:\\definitely-missing-lunac-test.txt").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 3);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "不存在的路径必须在 exists() 就返回，实际等了 {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn url_encode_keeps_unreserved_and_escapes_the_rest() {
        assert_eq!(url_encode("hello world"), "hello%20world");
        assert_eq!(url_encode("你好"), "%E4%BD%A0%E5%A5%BD");
        assert_eq!(url_encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn ocr_action_is_ui_owned_and_status_is_json() {
        let id = CString::new("ocr").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 2);

        // 状态 JSON：本机开发目录一般没装引擎，但形状必须稳定（面板靠它降级）。
        let raw = lunac_ocr_status();
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("status json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert!(parsed["installed"].is_boolean());
        // CMD-111：OCR 已升级为 WinRT + AI Vision 双轨，默认引擎是 WinRT。
        assert_eq!(parsed["engine"].as_str(), Some("winrt"));
        let modes = parsed["modes"].as_array().expect("modes must be an array");
        assert_eq!(modes.len(), 2);
        let modes_json = serde_json::to_string(&modes).expect("modes serializable");
        assert!(modes_json.contains("\"winrt\""), "modes missing winrt: {modes_json}");
        assert!(modes_json.contains("\"vision\""), "modes missing vision: {modes_json}");

        // 空路径的识别请求：一句人话错误，不 panic、不真起子进程。
        let raw = lunac_ocr_image(std::ptr::null());
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("image json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert!(parsed["error"].as_str().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn music_action_is_ui_owned_and_lyrics_errors_are_json() {
        // 音乐由 Dart 面板接管（本地曲库 / 歌词走独立的 C ABI）。
        let id = CString::new("music").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 2);

        // 空路径：一句人话错误，不 panic、不碰磁盘之外的任何东西。
        let raw = lunac_music_lyrics(std::ptr::null());
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("lyrics json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert!(parsed["lines"].as_array().is_some_and(|lines| lines.is_empty()));
        assert!(parsed["error"].as_str().is_some_and(|e| !e.is_empty()));
    }
}
