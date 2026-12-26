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

use std::fs;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 插件清单文件名（可放在包根，也可放在 zip 里的单层子目录下）。
pub const MANIFEST_FILE: &str = "lunac-plugin.json";
/// 远端索引（与 v1 同一个地址）。
pub const INDEX_URL: &str =
    "https://raw.githubusercontent.com/LythrumMoon/lunac-plugins/main/index.json";
/// 索引正文上限（当前只有几百字节，1MB 已极宽松）。
pub const MAX_INDEX_BYTES: u64 = 1024 * 1024;
/// 索引条目数上限。
pub const MAX_INDEX_ENTRIES: usize = 500;
/// 插件包大小上限。
pub const MAX_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
/// 解压后总量上限（zip bomb 防护）。
pub const MAX_TOTAL_BYTES: u64 = 192 * 1024 * 1024;
/// 包内条目数上限。
pub const MAX_ENTRIES: usize = 4000;
/// 单文件依赖体积上限（流式落盘，不进内存；8 GiB 覆盖 GPT-SoVITS 等大型模型包）。
pub const MAX_DEP_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// 依赖条数上限。
pub const MAX_DEP_ENTRIES: usize = 32;
/// `archive` 依赖**解压后**总量上限（16 GiB）。GPT-SoVITS (GSV.CPP) 压缩包即 3.16 GB、
/// 解压后超 4 GB，旧 1 GiB 上限会导致每次解压必败。
pub const MAX_DEP_EXTRACT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// `archive` 依赖的条目数上限（模型目录动辄上千个小文件，比插件包那档放宽）。
pub const MAX_DEP_EXTRACT_ENTRIES: usize = 20000;
/// 声明的宿主能力条数上限（只做提示，不认识的名字不拒装）。
pub const MAX_PERMISSIONS: usize = 16;
/// id 长度上限。
const MAX_ID_CHARS: usize = 64;

// ── 数据结构 ──────────────────────────────────────────────────────

/// 市场索引里的一条：只描述「去哪下」，包的真相在包自己的清单里。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginIndexEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    /// https 的插件 zip 地址。
    pub url: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub homepage: String,
    /// 插件 zip 的 sha256（64 位十六进制，大小写不敏感）。空 = 迁移期不校验。
    #[serde(default)]
    pub sha256: String,
    /// 作者声明的备用下载地址（国内直连镜像）。按顺序在 `url` 之后尝试。
    #[serde(default)]
    pub mirrors: Vec<String>,
    /// 清单 ABI（`2` = v2 全架构）。索引里可提前声明，包自己的清单为准。
    #[serde(default)]
    pub abi: Option<u32>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub min_host_version: Option<String>,
}

/// `abi: 2` 的界面声明：一个插件怎么「开窗」。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UiSpec {
    /// `webview-local` / `webview-url` / `native-window` / `none`（空 = none）。
    #[serde(default)]
    pub mode: String,
    /// `webview-local`：插件目录内的入口 html。
    #[serde(default)]
    pub entry: String,
    /// `webview-url`：回环地址模板，支持 `${PORT}`。
    #[serde(default)]
    pub url: String,
    /// `native-window`：可执行文件（插件目录内相对路径）。
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub title: String,
}

/// `ai` 段：插件把自己的技能 / 工具声明交给宿主（路径都相对插件目录）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct PluginAiSpec {
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
}

/// 包内清单（字段与 v1 对齐；v2 只用得到这些）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct PluginManifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub version: String,
    /// ESM 入口（相对清单所在目录）。缺省 `index.js`。
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub dependencies: Vec<PluginDependency>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// 插件自带的本机进程（v1 `SidecarSpec` 的同款契约，2026-11-15 移植）。
    ///
    /// **必须与 `permissions: ["process.spawn"]` 同时出现**：能 spawn 任意二进制的
    /// 插件能力无上界，不能靠「声明即生效」，要过独立信任门
    /// （`config/plugin-trusted.json`，指纹 = 插件 id + command + sha256）。
    /// 这就是「AI 开发的插件可以用任何语言 / 框架」的落点：插件把自己的进程交给宿主管，
    /// UI 由宿主画（v2 不加载第三方 WebView）。
    #[serde(default)]
    pub sidecar: Option<SidecarSpec>,
    /// 开发期能力声明（轨道 H，`docs/todo.md` §A.2）。
    ///
    /// **不随安装自动执行**：`toolchains[].install` 与 `build.command` 都只在用户
    /// 授权后才运行，且 `build` **永不自动运行**。卸载插件 = 删目录 ⇒ `.toolchain\` 一起回收。
    #[serde(default)]
    pub dev: Option<DevSpec>,
    /// 清单 ABI：缺省 `1`（老清单），v2 写 `2`。`abi >= 2` 时不再要求 `.js` 入口。
    #[serde(default)]
    pub abi: Option<u32>,
    /// `webview` / `sidecar` / `hybrid` / `native-gui` / `asset-pack` / `extension-pack`。
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default, rename = "minHostVersion")]
    pub min_host_version: Option<String>,
    /// 备用下载地址（同索引条目）。
    #[serde(default)]
    pub mirrors: Vec<String>,
    /// 开窗方式（v2）。
    #[serde(default)]
    pub ui: Option<UiSpec>,
    /// 插件自带的 AI 技能 / 工具声明（v2）。
    #[serde(default)]
    pub ai: Option<PluginAiSpec>,
}

/// `dev` 段（轨道 H）：插件声明「编译 / 打包自己需要什么」。
///
/// 字段与 `agent-templates/modules/README.md` §开发工具链**逐字一致**（那是插件作者看的
/// 契约，不能在这里另立一套）。这是**声明**，不是授权 —— 授权记录只有一份
/// (`config/plugin-toolchain.json`，由 `plugin_toolchain.rs` 读写）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct DevSpec {
    #[serde(default)]
    pub toolchains: Vec<ToolchainProfile>,
    #[serde(default)]
    pub build: Option<BuildSpec>,
}

/// 一个**可下载**的工具链 profile（装到 `dest`，`dest` 必须在 `.toolchain\` 下）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ToolchainProfile {
    /// 同时是 `.toolchain\<id>.json` 标记的名字；合法字符同插件 id（不许重复）。
    #[serde(default)]
    pub id: String,
    /// 仅用于展示与指纹（可空）。
    #[serde(default)]
    pub version: String,
    /// **必须 https**。
    #[serde(default)]
    pub url: String,
    /// **必填**：工具链是可执行代码，没有哈希就不发。
    #[serde(default)]
    pub sha256: String,
    /// `file`（单个文件，缺省）/ `archive`（解压到 `dest`）。
    #[serde(default)]
    pub kind: String,
    /// 相对插件目录的落点，**必须在 `.toolchain\` 下**。
    #[serde(default)]
    pub dest: String,
    /// 装完后加进构建 `PATH` 的目录（相对插件目录，**也必须在 `.toolchain\` 下**）。
    #[serde(default)]
    pub bin_dir: String,
    /// 备用下载地址（国内直连镜像）。走镜像必须过 sha256（见 `candidate_urls`）。
    #[serde(default)]
    pub mirrors: Vec<String>,
}

/// 构建声明：`command` 是**包内相对路径**或**白名单裸命令**；参数不经 shell。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct BuildSpec {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// 工作目录（相对插件目录，不得越界；空 = 插件目录）。
    #[serde(default)]
    pub cwd: String,
}

/// 裸命令白名单（**逐字取 README §开发工具链**）。
///
/// 只用于「`build.command` 不带路径」的情形；带 `/` / `\` / 以 `.` 开头的一律按
/// 包内相对路径解析。**名单只有这一处**：校验与执行都读它。
pub const DEV_BARE_COMMANDS: [&str; 15] = [
    "node",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "cargo",
    "rustc",
    "python",
    "python3",
    "pip",
    "pwsh",
    "powershell",
    "makensis",
];
/// `dev.toolchains` 条数上限（README：最多 2 条）。
pub const MAX_DEV_PROFILES: usize = 2;
/// `build.args` 条数上限。
pub const MAX_DEV_BUILD_ARGS: usize = 32;
/// 单个构建参数的字符数上限。
pub const MAX_DEV_ARG_CHARS: usize = 1024;

/// 插件自带进程的声明（字段名与 v1 完全一致，老清单可直接用）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct SidecarSpec {
    /// 可执行文件路径（**相对插件目录**，不许绝对路径 / 不许含 `..`）。
    pub command: String,
    /// 直接传给 `CreateProcess` 的参数数组（**不经 shell** —— 避免注入）。
    #[serde(default)]
    pub args: Vec<String>,
    /// 通道：`""` / `stdio`（缺省）/ `http` / `both`
    #[serde(default)]
    pub transport: String,
    /// 仅 `http` / `both`：`0`（缺省）= 由进程自选并经 ready 行上报；非 0 = 写死该端口。
    #[serde(default)]
    pub port: u16,
    /// 消息协议：`""` / `ndjson`（缺省，唯一支持）。
    #[serde(default)]
    pub protocol: String,
    /// 工作目录（相对插件目录，**不得越界**）。缺省 = 插件目录。
    #[serde(default)]
    pub cwd: String,
    /// 附加环境变量（在宿主环境之上**只增不删**）。
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// 宿主加载插件时是否自动起（v2 目前只在面板里手动起；字段原样保留）。
    #[serde(default)]
    pub autostart: bool,
    /// 崩溃重启策略：`""` / `never`（缺省）/ `on-failure`（最多 3 次、指数退避）。
    #[serde(default)]
    pub restart: String,
    /// 可执行文件校验和（64 位十六进制，可选；写了就必须对上）。
    #[serde(default)]
    pub sha256: String,
    /// **授权串其他本机应用**的额外端口白名单（缺省空 = 只放行自己上报的那个端口）。
    #[serde(default)]
    pub allow_local_ports: Vec<u16>,
    /// 授权访问**任意** loopback 端口（信任卡上会显著标注）。缺省 false。
    #[serde(default)]
    pub allow_local_any: bool,
    /// 就绪超时（秒，缺省 10）。
    #[serde(default = "default_ready_timeout_sec")]
    pub ready_timeout_sec: u64,
    /// 单进程内存上限（MiB，0 = 不限制）；用独立 Job Object 生效。
    ///
    /// 键名沿用 v1 的 `memoryLimitMiB`（**大写 B**），不能用默认 camelCase 推导。
    #[serde(default, rename = "memoryLimitMiB")]
    pub memory_limit_mib: u32,
    /// job 内最大进程数（0 = 不限制）。
    #[serde(default)]
    pub process_limit: u32,
}

fn default_ready_timeout_sec() -> u64 {
    10
}

/// `sidecar.readyTimeoutSec` 上限（1 小时；够任何本地服务冷启动）。
const MAX_SIDECAR_READY_TIMEOUT_SEC: u64 = 3600;
/// `sidecar.env` 条数上限。
const MAX_SIDECAR_ENV: usize = 32;
/// `sidecar.allowLocalPorts` 条数上限。
const MAX_SIDECAR_ALLOW_PORTS: usize = 16;
/// sidecar 内存上限的合法区间（MiB）：0 = 不限制；非 0 至少 32 MiB，最大 32 GiB。
const MIN_SIDECAR_MEMORY_MIB: u32 = 32;
const MAX_SIDECAR_MEMORY_MIB: u32 = 32768;
/// sidecar job 内进程数上限（0 = 不限制；非 0 最多 64）。
const MAX_SIDECAR_PROCESS_LIMIT: u32 = 64;

/// 已装插件里透出的 sidecar 摘要（面板据此显示「可运行」与信任卡内容）。
#[derive(Debug, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct SidecarSummary {
    pub command: String,
    pub args: Vec<String>,
    pub transport: String,
    pub port: u16,
    pub autostart: bool,
    pub restart: String,
    pub sha256: String,
    pub allow_local_ports: Vec<u16>,
    pub allow_local_any: bool,
    pub ready_timeout_sec: u64,
    /// 与 v1 同键名（大写 B）。
    #[serde(rename = "memoryLimitMiB")]
    pub memory_limit_mib: u32,
    pub process_limit: u32,
}

impl From<&SidecarSpec> for SidecarSummary {
    fn from(spec: &SidecarSpec) -> Self {
        SidecarSummary {
            command: spec.command.clone(),
            args: spec.args.clone(),
            transport: spec.transport.clone(),
            port: spec.port,
            autostart: spec.autostart,
            restart: spec.restart.clone(),
            sha256: spec.sha256.clone(),
            allow_local_ports: spec.allow_local_ports.clone(),
            allow_local_any: spec.allow_local_any,
            ready_timeout_sec: spec.ready_timeout_sec,
            memory_limit_mib: spec.memory_limit_mib,
            process_limit: spec.process_limit,
        }
    }
}

fn default_entry() -> String {
    "index.js".to_string()
}

/// 一条依赖。`type` 缺省 = `file`。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct PluginDependency {
    /// `file`（缺省）/ `archive` / `npm`
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub version: String,
    /// `file`：相对插件目录的落点；`archive`：解压目标目录。
    #[serde(default)]
    pub dest: String,
    #[serde(default)]
    pub sha256: String,
    /// 备用下载地址（国内直连镜像）。
    #[serde(default)]
    pub mirrors: Vec<String>,
}

impl PluginDependency {
    fn kind_or_file(&self) -> &str {
        let kind = self.kind.trim();
        if kind.is_empty() {
            "file"
        } else {
            kind
        }
    }
}

/// 已装插件（返回给 Dart 的形状）。
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub icon: String,
    pub homepage: String,
    pub entry: String,
    /// 插件目录绝对路径。
    pub dir: String,
    /// 入口文件绝对路径；坏包为空。
    pub entry_path: String,
    /// 清单与入口都通过校验。
    pub valid: bool,
    /// `valid = false` 时的原因（原样显示，不猜）。
    pub error: String,
    /// 清单声明的依赖条数（界面提示「它要拉什么」）。
    pub deps: usize,
    /// 清单声明的宿主能力（原样列出）。
    pub permissions: Vec<String>,
    /// 清单声明了 `sidecar`（= 插件带自己的本机进程，可用任何语言写）。
    pub has_sidecar: bool,
    /// sidecar 摘要；没声明时为 null。
    pub sidecar: Option<SidecarSummary>,
    /// 清单的 ABI（缺省 1）。
    pub abi: u32,
    /// 架构类型（`webview` / `sidecar` / …）；老清单为空串。
    pub kind: String,
    /// 开窗方式（`webview-local` / `webview-url` / `native-window` / `none`）。
    pub ui_mode: String,
    pub category: String,
    pub platforms: Vec<String>,
    /// 关键词（启动器搜索要用）。
    pub keywords: Vec<String>,
    /// 用户是否启用（`config/plugins/state.json`）。
    pub enabled: bool,
}

// ── 路径与 id ────────────────────────────────────────────────────

/// 插件根目录：`<exe 根>/plugins`（CMD-047A 插件安装桶）。
pub fn plugins_dir(root: &Path) -> PathBuf {
    crate::paths::plugins_dir(root)
}

/// id 合法性 —— 它直接当目录名用，所以只允许安全字符。
///
/// 与 `plugin_kv::check_id` **同一套判据**（小写、字符集、长度、点号）。
/// 两处不一致的话，一个市场里合法的 id 会写不进自己的 kv（或反过来，意味着更宽的那处
/// 成了路径穿越的缺口）。改这里必须同时改 `plugin_kv`；两处都有等价性单测
/// （`plugin_id_rule_matches_plugin_kv`）。
pub fn is_safe_id(id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
        return false;
    }
    // 以 `.` 开头的 id 会变成隐藏目录 / 看起来像相对路径片段；`..` 直接是穿越。
    if id.starts_with('.') || id.contains("..") {
        return false;
    }
    // 全小写：Windows 的文件系统大小写不敏感，允许大写就会让 `Foo` / `foo` 撞同一个目录。
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.')
}

/// 入口必须是相对路径；`abi 1` 还要求 `.js` / `.mjs`，`abi >= 2` 允许任意包内文件
/// （html / exe / 纯资产都行，具体由 `ui.mode` 与 `kind` 决定）。
pub fn validate_entry(entry: &str, abi: u32) -> Result<(), String> {
    let e = entry.trim().replace('\\', "/");
    if e.is_empty() {
        return Err("清单里的 entry 是空的".into());
    }
    if e.starts_with('/') || e.contains(':') || e.split('/').any(|seg| seg == "..") {
        return Err(format!("entry 必须是包内相对路径：{entry}"));
    }
    if abi < 2 && !(e.ends_with(".js") || e.ends_with(".mjs")) {
        return Err(format!("entry 必须是 .js / .mjs（ESM 模块）：{entry}"));
    }
    Ok(())
}

/// 清单的 ABI（缺省 1）。`abi` 只有 1 / 2 两个合法值，别的值按 1 处理（保守）。
pub fn manifest_abi(m: &PluginManifest) -> u32 {
    match m.abi.unwrap_or(1) {
        v if v >= 2 => 2,
        _ => 1,
    }
}

/// 合法的插件架构类型（v2 六种 + 空串 = 老清单）。
pub const PLUGIN_KINDS: [&str; 6] = [
    "webview",
    "sidecar",
    "hybrid",
    "native-gui",
    "asset-pack",
    "extension-pack",
];

/// `kind` 是否可「开窗」（启动器里点开就进得去）。
pub fn is_launchable_kind(kind: &str) -> bool {
    matches!(
        kind.trim(),
        "webview" | "hybrid" | "native-gui" | "sidecar"
    )
}

/// 合法的 `ui.mode`。
pub const UI_MODES: [&str; 4] = ["webview-local", "webview-url", "native-window", "none"];

/// 开窗方式（缺省 `none`；声明了 sidecar http 的 `hybrid` 默认走回环 WebView）。
pub fn ui_mode_of(m: &PluginManifest) -> String {
    match &m.ui {
        Some(ui) if !ui.mode.trim().is_empty() => ui.mode.trim().to_string(),
        _ => "none".to_string(),
    }
}

/// 校验 v2 段（`kind` / `platforms` / `ui` / `ai` / `mirrors`）。**能静态判定的一律拒绝整包**。
fn validate_v2(m: &PluginManifest) -> Result<(), String> {
    if let Some(abi) = m.abi {
        if abi != 1 && abi != 2 {
            return Err(format!("abi 只支持 1 / 2，收到：{abi}"));
        }
    }
    let kind = m.kind.as_deref().unwrap_or("").trim();
    if !kind.is_empty() && !PLUGIN_KINDS.contains(&kind) {
        return Err(format!(
            "kind 只支持 {}，收到：{kind}",
            PLUGIN_KINDS.join(" / ")
        ));
    }
    if m.platforms.len() > 8 {
        return Err("platforms 过多".to_string());
    }
    for p in &m.platforms {
        let p = p.trim();
        if !matches!(p, "windows" | "macos" | "linux" | "any" | "web") {
            return Err(format!("platforms 只支持 windows / macos / linux / any，收到：{p}"));
        }
    }
    if let Some(ui) = &m.ui {
        validate_ui(ui)?;
    }
    if let Some(ai) = &m.ai {
        for rel in ai.skills.iter().chain(ai.tools.iter()) {
            if dev_relative(rel).is_none() {
                return Err(format!("ai 里声明的路径必须在插件目录内：{rel}"));
            }
        }
        if ai.skills.len() > 64 || ai.tools.len() > 64 {
            return Err("ai.skills / ai.tools 条数过多".to_string());
        }
    }
    for url in &m.mirrors {
        validate_public_https_url(url)?;
    }
    Ok(())
}

/// 校验 `ui` 段：mode 枚举 + 该 mode 必填项 + 路径不越界。
fn validate_ui(ui: &UiSpec) -> Result<(), String> {
    let mode = ui.mode.trim();
    if !mode.is_empty() && !UI_MODES.contains(&mode) {
        return Err(format!(
            "ui.mode 只支持 {}，收到：{mode}",
            UI_MODES.join(" / ")
        ));
    }
    if mode == "webview-local" && dev_relative(&ui.entry).is_none() {
        return Err("ui.entry 必须是插件目录内的相对路径".to_string());
    }
    if mode == "webview-url" {
        let url = ui.url.trim();
        if !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
            || !url.contains("${PORT}")
        {
            return Err(format!(
                "ui.url 必须指向回环且包含 ${{PORT}}（收到 {url}）"
            ));
        }
    }
    if mode == "native-window" {
        if dev_relative(&ui.command).is_none() {
            return Err("ui.command 必须是插件目录内的相对路径".to_string());
        }
        if !ui.sha256.trim().is_empty() && !is_sha256_hex(&ui.sha256) {
            return Err("ui.sha256 必须是 64 位十六进制".to_string());
        }
    }
    if ui.args.len() > MAX_DEV_BUILD_ARGS {
        return Err("ui.args 条数过多".to_string());
    }
    Ok(())
}

/// 把 zip 里的条目名规范化成 root 下的路径；任何越界都返回 None。
///
/// **目录条目允许一个结尾斜杠**：zip 用 `dir/` 表示目录（7z 用属性位），
/// `ffmpeg-9.1-essentials_build/` 这类名字若按「空段即越界」处理，整个包会被
/// 判成「含越界路径」而回滚 —— ffmpeg 装不上的真实原因。只剥**一个**结尾斜杠：
/// `a//` 仍会留下空段被拒，`../` 剥完仍是 `..` 被拒，判据没有被放宽。
pub fn safe_join(root: &Path, name: &str) -> Option<PathBuf> {
    let mut unified = name.replace('\\', "/");
    if unified.len() > 1 && unified.ends_with('/') {
        unified.truncate(unified.len() - 1);
    }
    if unified.is_empty() || unified.starts_with('/') || unified.contains(':') {
        return None;
    }
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for seg in unified.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return None;
        }
        out.push(seg);
        depth += 1;
        if depth > 16 {
            return None;
        }
    }
    Some(out)
}

/// 只允许公网 https：拒绝明文 http、IP 字面量、localhost / 内网后缀。
pub fn validate_public_https_url(raw: &str) -> Result<(), String> {
    let url = raw.trim();
    let parsed = reqwest::Url::parse(url).map_err(|_| "https 地址格式不正确".to_string())?;
    if parsed.scheme() != "https" {
        return Err("只允许 https 地址".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "地址缺少主机名".to_string())?
        .trim();
    if host.is_empty() {
        return Err("地址缺少主机名".into());
    }
    let ip_host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    if ip_host.parse::<std::net::IpAddr>().is_ok() {
        return Err(format!("不允许 IP 字面量地址（含 loopback / 内网）：{host}"));
    }
    // A terminal dot is DNS-equivalent (`localhost.` == `localhost`), so
    // normalize it before checking reserved/local suffixes.
    let lower = host.to_ascii_lowercase();
    let lower = lower.trim_end_matches('.');
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".internal")
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".home")
    {
        return Err(format!("不允许本机 / 内网主机名：{host}"));
    }
    Ok(())
}

// ── 校验 ─────────────────────────────────────────────────────────

/// 包名合法性（CMD-023 P0-3）：`^(@[a-z0-9._-]+/)?[a-z0-9._-]+$`。
///
/// 包名会被当作 `npm install` 的**位置参数**传进去：`Command::arg` 不会给以
/// `-` 开头的值加 `--` 保护，所以 `evil --registry=http://…` 这类值等于让插件
/// 反过来指挥 npm。这里只放行 npm 官方命名规则里的字符，并把 `-` 开头的名字拒掉。
pub fn is_safe_npm_package(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.len() > 214 || name.starts_with('-') {
        return false;
    }
    let (scope, bare) = match name.strip_prefix('@') {
        Some(rest) => match rest.split_once('/') {
            Some((scope, bare)) => (Some(scope), bare),
            None => return false,
        },
        None => (None, name),
    };
    if let Some(scope) = scope {
        if !is_safe_npm_segment(scope, false) {
            return false;
        }
    }
    is_safe_npm_segment(bare, true)
}

/// 包名的一段（scope 或裸包名）：`[a-z0-9._-]` + 首字符规则。
fn is_safe_npm_segment(segment: &str, reject_leading_dot_or_underscore: bool) -> bool {
    if segment.is_empty() || segment.starts_with('-') {
        return false;
    }
    if reject_leading_dot_or_underscore && (segment.starts_with('.') || segment.starts_with('_')) {
        return false;
    }
    segment
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

/// 版本 / dist-tag 合法性（CMD-023 P0-3）：只允许 `[A-Za-z0-9._+-]`。
///
/// 于是 `file:../x`（冒号）、`foo & calc`（空格 + `&`）、`--eval`（前导 `-`）、
/// `1.0.0; rm -rf /` 全部在这一步被拒 —— `version` 拼成 `pkg@version` 之后
/// 同样是一个位置参数。
pub fn is_safe_npm_version(version: &str) -> bool {
    let version = version.trim();
    if version.is_empty() || version.len() > 64 || version.starts_with('-') {
        return false;
    }
    version
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// 是不是一个合法的 sha256 十六进制串（64 位）。
pub fn is_sha256_hex(s: &str) -> bool {
    let s = s.trim();
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 清单指纹（轨道 H 的授权单位）：清单原文的 sha256（去掉 BOM）。
///
/// 任何字段变更（哪怕只改一行描述）都会换指纹 ⇒ 旧授权自动失效、必须重新确认。
#[allow(dead_code)] // 保留给「清单指纹」诊断；当前安装路径直接比对解析后的字段。
pub fn manifest_fingerprint(text: &str) -> String {
    hex_sha256(text.trim_start_matches('\u{feff}').as_bytes())
}

/// `dev` 段里的相对路径规范化：允许 `./` 前缀与 `.`（README 的示例就写 `"cwd": "."`），
/// 其余仍过 [`safe_join`]（挡绝对路径 / `..` / 盘符）。
///
/// 空路径（或 `.`）返回**空 PathBuf** —— 语义是「插件目录本身」。
pub fn dev_relative(raw: &str) -> Option<PathBuf> {
    let text = raw.trim().replace('\\', "/");
    let stripped = text.trim_start_matches("./");
    if stripped.is_empty() || stripped == "." {
        return Some(PathBuf::new());
    }
    safe_join(Path::new("."), stripped)
}

/// 校验下载到的插件包：`expected` 为空 = 迁移期不校验（Ok(false)）。
pub fn verify_package_sha256(bytes: &[u8], expected: &str) -> Result<bool, String> {
    let want = expected.trim();
    if want.is_empty() {
        return Ok(false);
    }
    if !is_sha256_hex(want) {
        return Err(format!("sha256 必须是 64 位十六进制：{want}"));
    }
    let got = hex_sha256(bytes);
    if !got.eq_ignore_ascii_case(want) {
        return Err(format!("sha256 不匹配（期望 {want}，实得 {got}）"));
    }
    Ok(true)
}

/// 解析并逐条校验市场索引。坏条目只丢自己（一条写错的 URL 不该让整个市场变空）。
pub fn parse_index(text: &str) -> Result<Vec<PluginIndexEntry>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let raw: Vec<PluginIndexEntry> =
        serde_json::from_str(text).map_err(|e| format!("插件索引不是合法 JSON：{e}"))?;
    let mut out: Vec<PluginIndexEntry> = Vec::new();
    for e in raw {
        if !is_safe_id(&e.id) {
            eprintln!("[lunac-market] 索引里有一条 id 非法，已跳过：{}", e.id);
            continue;
        }
        // Bug 17：索引地址与镜像都过 `validate_public_https_url`（不是只判前缀 ——
        // `https://127.0.0.1/…` / `https://localhost./…` 都能骗过 `starts_with`）。
        if let Err(reason) = validate_public_https_url(&e.url) {
            eprintln!("[lunac-market] 索引里的 {} 地址不合法，已跳过：{reason}", e.id);
            continue;
        }
        let mut bad_mirror = false;
        for mirror in &e.mirrors {
            if validate_public_https_url(mirror).is_err() {
                eprintln!("[lunac-market] 索引里的 {} 有非法镜像地址，已跳过", e.id);
                bad_mirror = true;
                break;
            }
        }
        if bad_mirror {
            continue;
        }
        if e.name.trim().is_empty() {
            eprintln!("[lunac-market] 索引里的 {} 没有名字，已跳过", e.id);
            continue;
        }
        if !e.sha256.trim().is_empty() && !is_sha256_hex(&e.sha256) {
            eprintln!(
                "[lunac-market] 索引里的 {} 的 sha256 不是 64 位十六进制，已跳过",
                e.id
            );
            continue;
        }
        if out.iter().any(|o| o.id == e.id) {
            eprintln!("[lunac-market] 索引里的 {} 重复，保留先出现的那条", e.id);
            continue;
        }
        out.push(e);
        if out.len() >= MAX_INDEX_ENTRIES {
            eprintln!("[lunac-market] 索引超过 {MAX_INDEX_ENTRIES} 条，其余已忽略");
            break;
        }
    }
    Ok(out)
}

/// 解析并校验清单：不通过就一个字段都不落盘（调用方据此拒绝整包）。
pub fn parse_manifest(text: &str) -> Result<PluginManifest, String> {
    let text = text.trim_start_matches('\u{feff}');
    let m: PluginManifest =
        serde_json::from_str(text).map_err(|e| format!("插件清单不是合法 JSON：{e}"))?;
    if !is_safe_id(&m.id) {
        return Err(format!(
            "插件 id 非法（只允许小写字母/数字/-/_/.，且不能以 . 开头）：{}",
            m.id
        ));
    }
    validate_entry(&m.entry, manifest_abi(&m))?;
    if m.dependencies.len() > MAX_DEP_ENTRIES {
        return Err(format!(
            "依赖条目过多（{} 条，上限 {MAX_DEP_ENTRIES}）",
            m.dependencies.len()
        ));
    }
    for d in &m.dependencies {
        validate_dependency(d)?;
    }
    validate_v2(&m)?;
    if m.permissions.len() > MAX_PERMISSIONS {
        return Err(format!(
            "声明的能力过多（{} 条，上限 {MAX_PERMISSIONS}）",
            m.permissions.len()
        ));
    }
    if let Some(spec) = &m.sidecar {
        validate_sidecar(spec, &m.permissions)?;
    }
    if let Some(dev) = &m.dev {
        validate_dev(dev)?;
    }
    Ok(m)
}

/// 校验 `dev` 段（轨道 H）：**能静态判定的一律拒绝整包**（与 sidecar 同口径）。
///
/// 判据逐条对应 `agent-templates/modules/README.md` §开发工具链的表格：
/// 条数 / id / https / sha256 必填 / kind 枚举 / `dest`·`binDir` 必须在 `.toolchain\` 下 /
/// `build.command` 是包内路径或白名单裸命令 / args 有上限 / cwd 不得越界。
fn validate_dev(dev: &DevSpec) -> Result<(), String> {
    if dev.toolchains.len() > MAX_DEV_PROFILES {
        return Err(format!(
            "dev.toolchains 过多（{} 条，上限 {MAX_DEV_PROFILES}）",
            dev.toolchains.len()
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    for profile in &dev.toolchains {
        let id = profile.id.trim();
        if !is_safe_id(id) {
            return Err(format!(
                "dev.toolchains[].id 非法（合法字符同插件 id）：{id}"
            ));
        }
        if seen.iter().any(|item| item == id) {
            return Err(format!("dev.toolchains 里有重复的 id：{id}"));
        }
        seen.push(id.to_string());
        validate_public_https_url(&profile.url)?;
        if !is_sha256_hex(&profile.sha256) {
            return Err(format!(
                "工具链 {id} 缺少合法的 sha256（64 位十六进制；可执行代码没有哈希就不发）"
            ));
        }
        let kind = profile.kind.trim();
        if !matches!(kind, "" | "file" | "archive") {
            return Err(format!("工具链 {id} 的 kind 只支持 file / archive，收到：{kind}"));
        }
        check_under_toolchain(&profile.dest, &format!("工具链 {id} 的 dest"))?;
        let bin = profile.bin_dir.trim();
        if !bin.is_empty() {
            check_under_toolchain(bin, &format!("工具链 {id} 的 binDir"))?;
        }
    }
    if let Some(build) = &dev.build {
        let command = build.command.trim();
        if command.is_empty() {
            return Err("dev.build.command 不能为空".to_string());
        }
        let relative = command.contains('/') || command.contains('\\') || command.starts_with('.');
        if relative {
            if dev_relative(command).is_none() {
                return Err(format!("dev.build.command 必须是包内相对路径：{command}"));
            }
        } else if !DEV_BARE_COMMANDS.contains(&command) {
            return Err(format!(
                "dev.build.command 只允许包内相对路径或这些裸命令：{}（收到 {command}）",
                DEV_BARE_COMMANDS.join(" / ")
            ));
        }
        if build.args.len() > MAX_DEV_BUILD_ARGS {
            return Err(format!(
                "dev.build.args 过多（{} 条，上限 {MAX_DEV_BUILD_ARGS}）",
                build.args.len()
            ));
        }
        for arg in &build.args {
            if arg.chars().count() > MAX_DEV_ARG_CHARS {
                return Err(format!(
                    "dev.build.args 的某个参数过长（上限 {MAX_DEV_ARG_CHARS} 字符）"
                ));
            }
            if arg.contains('\0') {
                return Err("dev.build.args 含 NUL".to_string());
            }
        }
        // 包内相对路径（README 的示例写 `"cwd": "."` ⇒ 插件目录本身）。
        let cwd = build.cwd.trim();
        if !cwd.is_empty() && dev_relative(cwd).is_none() {
            return Err(format!("dev.build.cwd 必须在插件目录内（不得越界）：{cwd}"));
        }
    }
    Ok(())
}

/// `dest` / `binDir` 必须在 `.toolchain\` 下（README 的硬约束）。
///
/// 先过 `safe_join`（挡绝对路径 / `..` / 盘符），再要求路径是 `.toolchain` 的子路径；
/// 不能把 `.toolchain` 本身当成落点，因为安装过程会在该目录内建立 staging 和下载文件。
fn check_under_toolchain(path: &str, what: &str) -> Result<(), String> {
    let text = path.trim();
    if text.is_empty() {
        return Err(format!("{what} 不能为空"));
    }
    if dev_relative(text).is_none() {
        return Err(format!("{what} 必须是插件目录内的相对路径：{text}"));
    }
    let normalized = text.replace('\\', "/");
    let normalized = normalized.trim_start_matches("./");
    let mut segments = normalized.split('/');
    let first = segments.next().unwrap_or("");
    if first != ".toolchain" || segments.next().is_none() {
        return Err(format!("{what} 必须在 .toolchain\\ 下：{text}"));
    }
    Ok(())
}

/// 校验 `sidecar` 段。**能静态判定的一律拒绝整包**（同清单其它字段的口径）。
///
/// 「禁止越界」复用 `safe_join`（与 `dependencies.dest`、`entry` 同判据）——
/// `command` / `cwd` 都只允许插件目录内的相对路径。
fn validate_sidecar(spec: &SidecarSpec, permissions: &[String]) -> Result<(), String> {
    // 1) 必须与 process.spawn 同时出现（fail-closed：不声明能力的 sidecar 一律拒）
    if !permissions.iter().any(|p| p.trim() == "process.spawn") {
        return Err("声明了 sidecar 却缺少能力 process.spawn（两者必须同时出现）".into());
    }
    // 2) command：非空 + 插件目录内的相对路径
    let cmd = spec.command.trim();
    if cmd.is_empty() {
        return Err("sidecar 缺少 command（可执行文件路径）".into());
    }
    if safe_join(Path::new("."), cmd).is_none() {
        return Err(format!("sidecar.command 必须是插件目录内的相对路径：{cmd}"));
    }
    // 3) transport / protocol / restart 枚举
    let t = spec.transport.trim();
    if !matches!(t, "" | "stdio" | "http" | "both") {
        return Err(format!(
            "sidecar.transport 只支持 stdio / http / both，收到：{t}"
        ));
    }
    let p = spec.protocol.trim();
    if !matches!(p, "" | "ndjson") {
        return Err(format!("sidecar.protocol 只支持 ndjson，收到：{p}"));
    }
    let r = spec.restart.trim();
    if !matches!(r, "" | "never" | "on-failure") {
        return Err(format!(
            "sidecar.restart 只支持 never / on-failure，收到：{r}"
        ));
    }
    // 3.1) 就绪超时：只接受 1..=3600
    if spec.ready_timeout_sec == 0 || spec.ready_timeout_sec > MAX_SIDECAR_READY_TIMEOUT_SEC {
        return Err(format!(
            "sidecar.readyTimeoutSec 需在 1..={MAX_SIDECAR_READY_TIMEOUT_SEC} 秒之间，收到：{}",
            spec.ready_timeout_sec
        ));
    }
    // 3.2) 资源闸：0 = 不限制；非 0 必须在合理区间内
    if spec.memory_limit_mib != 0
        && !(MIN_SIDECAR_MEMORY_MIB..=MAX_SIDECAR_MEMORY_MIB).contains(&spec.memory_limit_mib)
    {
        return Err(format!(
            "sidecar.memoryLimitMiB 需为 0 或 {MIN_SIDECAR_MEMORY_MIB}..={MAX_SIDECAR_MEMORY_MIB}，收到：{}",
            spec.memory_limit_mib
        ));
    }
    if spec.process_limit > MAX_SIDECAR_PROCESS_LIMIT {
        return Err(format!(
            "sidecar.processLimit 需为 0..={MAX_SIDECAR_PROCESS_LIMIT}，收到：{}",
            spec.process_limit
        ));
    }
    // 4) cwd：不写 = 插件目录；写了就必须在插件目录内
    let cwd = spec.cwd.trim();
    if !cwd.is_empty() && safe_join(Path::new("."), cwd).is_none() {
        return Err(format!("sidecar.cwd 必须在插件目录内（不得越界）：{cwd}"));
    }
    // 5) env：只增不删，键值不许带 NUL
    if spec.env.len() > MAX_SIDECAR_ENV {
        return Err(format!(
            "sidecar.env 过多（{} 条，上限 {MAX_SIDECAR_ENV}）",
            spec.env.len()
        ));
    }
    for (k, v) in &spec.env {
        if k.trim().is_empty() || k.contains('\0') || v.contains('\0') {
            return Err(format!("sidecar.env 含非法键值：{k}"));
        }
    }
    // 6) sha256：写了就必须是 64 位十六进制
    let s = spec.sha256.trim();
    if !s.is_empty() && !is_sha256_hex(s) {
        return Err(format!("sidecar.sha256 必须是 64 位十六进制：{s}"));
    }
    // 7) 授权端口白名单
    if spec.allow_local_ports.len() > MAX_SIDECAR_ALLOW_PORTS {
        return Err(format!(
            "sidecar.allowLocalPorts 过多（{} 条，上限 {MAX_SIDECAR_ALLOW_PORTS}）",
            spec.allow_local_ports.len()
        ));
    }
    if spec.allow_local_ports.contains(&0) {
        return Err("sidecar.allowLocalPorts 不得含 0".into());
    }
    Ok(())
}

/// 按 id / 目录名定位已装插件目录（v1 `resolve_plugin_dir` 的同口径）。
///
/// 先看「目录名 == id」，再扫清单里的 `id` —— 目录名与清单 id 不一致时（手工拷贝 /
/// 旧版本）仍能定位，**但永远只在插件根目录内找**。
pub fn resolve_plugin_dir(root: &Path, key: &str) -> Option<PathBuf> {
    let key = key.trim();
    if !is_safe_id(key) {
        return None;
    }
    let exact = root.join(key);
    if exact.join(MANIFEST_FILE).is_file() {
        return Some(exact);
    }
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(text) = fs::read_to_string(dir.join(MANIFEST_FILE)) else {
            continue;
        };
        if let Ok(m) = parse_manifest(&text) {
            if m.id.trim() == key {
                return Some(dir);
            }
        }
    }
    None
}

fn validate_dependency(d: &PluginDependency) -> Result<(), String> {
    let kind = d.kind_or_file();
    if !matches!(kind, "file" | "archive" | "npm") {
        return Err(format!("不认识的依赖类型：{kind}"));
    }
    if kind != "npm" {
        if d.url.trim().is_empty() {
            return Err("依赖缺少 url".into());
        }
        validate_public_https_url(&d.url)?;
    } else {
        // P0-3：包名 / 版本会被当位置参数交给 npm，先按 npm 自己的命名规则卡住。
        let package = d.package.trim();
        if package.is_empty() && d.url.trim().is_empty() {
            return Err("npm 依赖缺少包名".into());
        }
        if !package.is_empty() && !is_safe_npm_package(package) {
            return Err(format!(
                "npm 包名不合法（只允许小写字母 / 数字 / - _ . ~，可带 @scope/）：{package}"
            ));
        }
        // Bug 17 后半：`package` 为空时 `url` 就是 npm 包名，必须过 `is_safe_npm_package`
        // （包名会被当位置参数交给 npm，`evil --registry=http://…` 这种值等于反指挥 npm）。
        if d.kind_or_file() == "npm" && d.package.trim().is_empty()
            && !is_safe_npm_package(d.url.trim()) {
                return Err(format!("npm 包名不合法，已拒绝安装：{}", d.url.trim()));
            }
        if !d.version.trim().is_empty() && !is_safe_npm_version(&d.version) {
            return Err(format!("npm 版本号不合法：{}", d.version));
        }
    }
    if !d.sha256.trim().is_empty() && !is_sha256_hex(&d.sha256) {
        return Err("依赖的 sha256 必须是 64 位十六进制".into());
    }
    if !d.dest.trim().is_empty() && safe_join(Path::new("."), &d.dest).is_none() {
        return Err(format!("依赖落点越界：{}", d.dest));
    }
    Ok(())
}

// ── zip 解压 ─────────────────────────────────────────────────────

/// 解压 zip 到 `dest`（`dest` 不存在会创建）。
pub fn extract_zip<R: Read + Seek>(
    reader: R,
    dest: &Path,
    max_total: u64,
    max_entries: usize,
) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("不是合法的 zip：{e}"))?;
    if archive.len() > max_entries {
        return Err(format!(
            "包内条目过多（{} 个，上限 {max_entries}）",
            archive.len()
        ));
    }
    fs::create_dir_all(dest).map_err(|e| format!("建目录失败：{e}"))?;
    let mut written: u64 = 0;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| format!("读第 {i} 个条目失败：{e}"))?;
        if !file.is_file() && !file.is_dir() {
            continue;
        }
        let raw_name = file.name().to_string();
        let Some(path) = safe_join(dest, &raw_name) else {
            return Err(format!("包里含越界路径，已拒绝安装：{raw_name}"));
        };
        if file.is_dir() {
            fs::create_dir_all(&path).map_err(|e| format!("建目录失败：{e}"))?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
        }
        let mut out = fs::File::create(&path).map_err(|e| format!("写文件失败：{e}"))?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).map_err(|e| format!("解压失败：{e}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > max_total {
                return Err(format!(
                    "解压后体积超过上限（{} MB），已拒绝安装",
                    max_total / 1024 / 1024
                ));
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("写文件失败：{e}"))?;
        }
    }
    Ok(())
}

/// 在解压出来的目录里找清单：包根或唯一的一层子目录（GitHub 的 zip 会给一个顶层目录）。
fn find_manifest(root: &Path) -> Result<PathBuf, String> {
    let direct = root.join(MANIFEST_FILE);
    if direct.is_file() {
        return Ok(direct);
    }
    let mut found: Option<PathBuf> = None;
    let entries = fs::read_dir(root).map_err(|e| format!("读目录失败：{e}"))?;
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let cand = p.join(MANIFEST_FILE);
        if cand.is_file() {
            if found.is_some() {
                return Err(format!("包里有不止一份 {MANIFEST_FILE}，无法判断用哪份"));
            }
            found = Some(cand);
        }
    }
    found.ok_or_else(|| format!("包里没有 {MANIFEST_FILE}"))
}

// ── 安装 / 卸载 ──────────────────────────────────────────────────

/// 安装一份 zip 字节流，返回插件 id。同 id 视为重装 / 升级（失败回滚）。
#[cfg(test)]
pub fn install_from_bytes(bytes: &[u8], plugins_root: &Path) -> Result<String, String> {
    install_from_bytes_with_progress(bytes, plugins_root)
}

/// 同 `install_from_bytes`，额外把依赖安装的进度写进 `INSTALL_STATE`（界面轮询读取）。
pub fn install_from_bytes_with_progress(
    bytes: &[u8],
    plugins_root: &Path,
) -> Result<String, String> {
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(format!(
            "压缩包超过上限（{} MB）",
            MAX_ARCHIVE_BYTES / 1024 / 1024
        ));
    }
    fs::create_dir_all(plugins_root).map_err(|e| format!("建插件目录失败：{e}"))?;
    let stamp = nonce();
    let staging = plugins_root.join(format!(".staging-{stamp}"));
    let _ = fs::remove_dir_all(&staging);

    // 第一步：解压 + 校验 + 依赖。**这一步还没碰过任何已装插件**，失败只需清 staging。
    let prepared = (|| -> Result<(PluginManifest, PathBuf), String> {
        extract_zip(
            std::io::Cursor::new(bytes),
            &staging,
            MAX_TOTAL_BYTES,
            MAX_ENTRIES,
        )?;
        let manifest_path = find_manifest(&staging)?;
        let text = fs::read_to_string(&manifest_path).map_err(|e| format!("读清单失败：{e}"))?;
        let manifest = parse_manifest(&text)?;
        let plugin_root = manifest_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| staging.clone());
        let entry_path = safe_join(&plugin_root, &manifest.entry)
            .ok_or_else(|| format!("entry 越界：{}", manifest.entry))?;
        if !entry_path.is_file() {
            return Err(format!("清单里写的入口不存在：{}", manifest.entry));
        }
        install_dependencies(
            &plugin_root,
            &manifest.id,
            &manifest.dependencies,
            &downloads_dir(plugins_root),
        )?;
        Ok((manifest, plugin_root))
    })();
    let (manifest, plugin_root) = match prepared {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };

    // 第二步：旧版本挪去备份 → 新目录改名进正式位置 → 成功才删备份。
    let target = plugins_root.join(&manifest.id);
    let backup = plugins_root.join(format!(".old-{stamp}"));
    let had_old = target.exists();
    if had_old {
        let _ = fs::remove_dir_all(&backup);
        if let Err(e) = fs::rename(&target, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("备份旧版本失败（未改动已装插件）：{e}"));
        }
    }
    let inner = plugins_root.join(format!(".staging-{stamp}-inner"));
    let placed = (|| -> Result<(), String> {
        if plugin_root == staging {
            fs::rename(&staging, &target).map_err(|e| format!("落盘失败：{e}"))?;
        } else {
            fs::rename(&plugin_root, &inner).map_err(|e| format!("落盘失败：{e}"))?;
            let _ = fs::remove_dir_all(&staging);
            fs::rename(&inner, &target).map_err(|e| format!("落盘失败：{e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = placed {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(&inner);
        if had_old {
            let _ = fs::rename(&backup, &target);
        }
        return Err(e);
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(manifest.id)
}

/// 时间戳 + 进程号：同一毫秒内重复安装也不会撞名。
fn nonce() -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{stamp}-{}", std::process::id())
}

/// 逐条装依赖（落点在插件目录内）。任一条失败 = 整次安装失败。
///
/// 顺序执行、不并发：依赖条数是个位数，并发带来的收益抵不过「并发失败时哪一半落了盘」的复杂度。
/// 进度写进 `INSTALL_STATE`（界面按 `kind = "deps"` + `index / count` 显示「第 2/3 条」）。
fn install_dependencies(
    plugin_dir: &Path,
    plugin_id: &str,
    deps: &[PluginDependency],
    downloads: &Path,
) -> Result<(), String> {
    if deps.is_empty() {
        return Ok(());
    }
    // 每次安装开始时清掉中止标志：否则上一次的「取消」会立刻把这次也掐掉
    CANCEL_DEP_INSTALL.store(false, Ordering::Relaxed);
    if deps.len() > MAX_DEP_ENTRIES {
        return Err(format!("依赖条目过多（{} 条）", deps.len()));
    }
    for (i, d) in deps.iter().enumerate() {
        let what = if d.kind_or_file() == "npm" {
            let pkg = if d.package.trim().is_empty() {
                d.url.trim()
            } else {
                d.package.trim()
            };
            format!("npm:{pkg}")
        } else {
            d.url.clone()
        };
        // 清单在 `parse_manifest` 已校验过一次；这里再校验一次是**双保险** ——
        // 本函数也可能被「只补依赖」的入口直接调用。
        validate_dependency(d).map_err(|e| format!("第 {} 条依赖（{what}）非法：{e}", i + 1))?;
        begin_install_state("deps", plugin_id, &d.url, i + 1, deps.len());
        let r = match d.kind_or_file() {
            "npm" => install_npm_dependency(plugin_dir, d),
            "archive" => install_archive_dependency(plugin_dir, d, downloads),
            _ => install_file_dependency(plugin_dir, d, downloads),
        };
        if let Err(e) = r {
            finish_install_state();
            return Err(format!("第 {} 条依赖（{what}）安装失败：{e}", i + 1));
        }
    }
    finish_install_state();
    Ok(())
}

/// 由插件安装目录反推 Lunac 安装根（`<root>`）—— 镜像配置、插件状态与下载缓存都在根下。
///
/// 当前布局是 `<root>/extensions/market`，需要上溯两层；v1 旧布局 `<root>/Modules`
/// 与单测里的临时目录只上溯一层。
pub fn exe_root_of(plugins_root: &Path) -> PathBuf {
    let is_market = plugins_root
        .file_name()
        .map(|name| name.eq_ignore_ascii_case("market"))
        .unwrap_or(false);
    if is_market {
        if let Some(extensions) = plugins_root.parent() {
            let is_extensions = extensions
                .file_name()
                .map(|name| name.eq_ignore_ascii_case("extensions"))
                .unwrap_or(false);
            if is_extensions {
                if let Some(root) = extensions.parent() {
                    return root.to_path_buf();
                }
            }
        }
    }
    plugins_root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| plugins_root.to_path_buf())
}

/// 当前生效的 GitHub 加速前缀（内置 + 用户配置，受 `builtinPrefixes` 开关控制）。
fn active_prefixes(plugins_root: &Path) -> Vec<String> {
    github_prefixes(&exe_root_of(plugins_root))
}

/// 由下载缓存目录（`<root>/cache/downloads`）反推安装根。
///
/// 依赖安装函数只拿得到 `downloads`，但镜像配置在 `<root>/config/plugins/` 下，
/// 不能拿 `cache/downloads` 的父目录当安装根。
fn install_root_from_downloads(downloads: &Path) -> PathBuf {
    let is_downloads = downloads
        .file_name()
        .map(|name| name.eq_ignore_ascii_case("downloads"))
        .unwrap_or(false);
    if is_downloads {
        if let Some(cache) = downloads.parent() {
            let is_cache = cache
                .file_name()
                .map(|name| name.eq_ignore_ascii_case("cache"))
                .unwrap_or(false);
            if is_cache {
                if let Some(root) = cache.parent() {
                    return root.to_path_buf();
                }
            }
        }
    }
    exe_root_of(downloads)
}

/// 同 [`active_prefixes`]，但入参直接是 exe 根（工具链模块用）。
pub fn github_prefixes(root: &Path) -> Vec<String> {
    let cfg = get_registry_config(root);
    let mut out = cfg.mirror_prefixes.clone();
    if cfg.builtin_prefixes {
        out.extend(BUILTIN_GH_PREFIXES.iter().map(|p| p.to_string()));
    }
    out
}

/// `file` 形态：下载一个文件到插件目录内（只 https / 体积上限 / 落点必须留在目录内 / sha256）。
fn install_file_dependency(
    plugin_dir: &Path,
    d: &PluginDependency,
    downloads: &Path,
) -> Result<(), String> {
    let dest =
        safe_join(plugin_dir, &d.dest).ok_or_else(|| format!("dest 越界，已拒绝：{}", d.dest))?;
    if d.sha256.trim().is_empty() {
        crate::log::warn(format!(
            "依赖 {} 没有 sha256，已按「只校验 https」安装 —— 作者最好补上校验和",
            d.url
        ));
    }
    // 主地址 + 作者镜像 + 自动 GitHub 回退；走镜像时 `require_sha_for_mirror` 会强制 sha256。
    let prefixes = github_prefixes(&install_root_from_downloads(downloads));
    let urls = candidate_urls(&d.url, &d.mirrors, &prefixes);
    if urls.is_empty() {
        return Err(format!("依赖没有可用的 https 地址：{}", d.url));
    }
    let mut last = String::from("下载失败");
    for url in &urls {
        require_sha_for_mirror(&d.url, url, &d.sha256)?;
        match download_file(downloads, url, &dest, &d.sha256) {
            Ok(()) => return Ok(()),
            Err(e) => last = format!("{url}：{e}"),
        }
    }
    Err(format!("依赖下载全部失败（{}）：{last}", urls.len()))
}

/// 压缩包的两种形态（按**魔数**识别，不看扩展名 —— 扩展名是作者随手写的，魔数是文件自己说的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveFormat {
    Zip,
    SevenZ,
}

/// 按头部魔数判断压缩格式：`PK\x03\x04`（zip）/ `7z¼¯'`（7z）。
fn detect_archive_format(bytes: &[u8]) -> Result<ArchiveFormat, String> {
    const ZIP_MAGIC: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
    const SEVENZ_MAGIC: [u8; 6] = [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c];
    if bytes.starts_with(&SEVENZ_MAGIC) {
        return Ok(ArchiveFormat::SevenZ);
    }
    if bytes.starts_with(&ZIP_MAGIC) {
        return Ok(ArchiveFormat::Zip);
    }
    Err("依赖压缩包既不是 zip 也不是 7z（按魔数判断）".into())
}

/// 同 [`detect_archive_format`]，但只读文件头 8 字节（流式安装依赖用）。
fn detect_archive_format_file(path: &Path) -> Result<ArchiveFormat, String> {
    let mut head = [0u8; 8];
    let mut file = std::fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
    let n = file
        .read(&mut head)
        .map_err(|e| format!("读下载文件失败：{e}"))?;
    detect_archive_format(&head[..n])
}

/// `archive` 形态：下载压缩包 → 校验 sha256 → 解到插件目录内的 staging → 原子替换 `dest`。
fn install_archive_dependency(
    plugin_dir: &Path,
    d: &PluginDependency,
    downloads: &Path,
) -> Result<(), String> {
    let dest =
        safe_join(plugin_dir, &d.dest).ok_or_else(|| format!("dest 越界，已拒绝：{}", d.dest))?;
    let want = d.sha256.trim();
    let prefixes = github_prefixes(&install_root_from_downloads(downloads));
    let urls = candidate_urls(&d.url, &d.mirrors, &prefixes);
    if urls.is_empty() {
        return Err(format!("依赖没有可用的 https 地址：{}", d.url));
    }
    // 逐个候选下载：镜像必须过 sha256（`require_sha_for_mirror`）。
    // **缓存优先**：`download_to_cache` 命中 `<cache>/downloads` 时完全不发请求。
    let mut last = String::from("下载失败");
    let mut archive: Option<PathBuf> = None;
    for url in &urls {
        require_sha_for_mirror(&d.url, url, want)?;
        match download_to_cache(downloads, url, MAX_DEP_BYTES, want) {
            Ok(path) => {
                archive = Some(path);
                break;
            }
            Err(e) => last = format!("{url}：{e}"),
        }
    }
    let Some(archive) = archive else {
        return Err(format!("依赖压缩包下载全部失败（{}）：{last}", urls.len()));
    };
    // Bug 9：直接从磁盘流式解压 —— 依赖上限 4 GiB，`fs::read` 会把它整块塞进内存。
    let format = match detect_archive_format_file(&archive) {
        Ok(f) => f,
        Err(e) => return Err(e),
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_millis())
        .unwrap_or(0);
    let staging = plugin_dir.join(format!(".dep-staging-{stamp}"));
    let _ = fs::remove_dir_all(&staging);
    mutate_state(|s| s.phase = "extract".into());

    if let Err(e) = extract_archive(&archive, format, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    // 解压成功后**不删缓存**：安装失败 / 重试 / 回滚时可直接复用，不必重下 4 GiB。

    // 上游常把整棵树包在一个顶层目录里（PaddleOCR 的 `.7z` 就是 `PaddleOCR-json_v1.4.1/`）。
    // 只有「唯一一个子目录、包里没有别的文件」时才把它摊平。
    let root = flatten_single_top_dir(&staging);

    // 原子替换 dest：旧的先改名成备份，新的搬进去，成功才删备份、失败搬回来。
    let backup = plugin_dir.join(format!(".dep-old-{stamp}"));
    let had_old = dest.exists();
    if had_old {
        let _ = fs::remove_dir_all(&backup);
        if let Err(e) = fs::rename(&dest, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("备份旧依赖失败（未改动已装内容）：{e}"));
        }
    }
    if let Some(parent) = dest.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            let _ = fs::remove_dir_all(&staging);
            if had_old {
                let _ = fs::rename(&backup, &dest);
            }
            return Err(format!("建依赖目录失败：{e}"));
        }
    }
    if let Err(e) = fs::rename(&root, &dest) {
        let _ = fs::remove_dir_all(&staging);
        if had_old {
            let _ = fs::rename(&backup, &dest);
        }
        return Err(format!("落盘依赖失败：{e}"));
    }
    let _ = fs::remove_dir_all(&staging);
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// 把压缩包解到 `staging`（建目录 + 按格式分派）。**流式**：zip 走 `BufReader`，
/// 7z 由 sevenz-rust 自己按需读，都不把整包读进内存。
fn extract_archive(path: &Path, format: ArchiveFormat, staging: &Path) -> Result<(), String> {
    fs::create_dir_all(staging).map_err(|e| format!("建解压目录失败：{e}"))?;
    match format {
        ArchiveFormat::Zip => {
            let file = fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
            extract_zip(
                std::io::BufReader::new(file),
                staging,
                MAX_DEP_EXTRACT_BYTES,
                MAX_DEP_EXTRACT_ENTRIES,
            )
        }
        ArchiveFormat::SevenZ => extract_sevenz_file(path, staging),
    }
}

/// 若 `root` 下**只有唯一一个子目录、且没有任何文件**，返回那个子目录；否则返回 `root`。
fn flatten_single_top_dir(root: &Path) -> PathBuf {
    let Ok(entries) = fs::read_dir(root) else {
        return root.to_path_buf();
    };
    let mut only_dir: Option<PathBuf> = None;
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            return root.to_path_buf();
        }
        if only_dir.is_some() {
            return root.to_path_buf();
        }
        only_dir = Some(p);
    }
    only_dir.unwrap_or_else(|| root.to_path_buf())
}

/// 解 7z 到 `staging`，**逐条校验落点 + 累计解压量 + 条目数**。
///
/// 用 `decompress_with_extract_fn` 而不是 `decompress_file`：后者把 `dest.join(entry.name())`
/// 直接交给默认 extract_fn，`..\..\evil` 会被写到 dest 外面去。这里每条都过 `safe_join`。
fn extract_sevenz_file(path: &Path, staging: &Path) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
    let mut reader = std::io::BufReader::new(file);
    extract_sevenz(&mut reader, staging)
}

fn extract_sevenz<R: Read + std::io::Seek>(source: R, staging: &Path) -> Result<(), String> {
    let mut written: u64 = 0;
    let mut count: usize = 0;
    let result = sevenz_rust::decompress_with_extract_fn(
        source,
        staging,
        |entry, reader, _dest| {
            count += 1;
            if count > MAX_DEP_EXTRACT_ENTRIES {
                return Err(sevenz_rust::Error::other(format!(
                    "压缩包内条目过多（超过 {MAX_DEP_EXTRACT_ENTRIES} 个）"
                )));
            }
            // **用 entry.name() 自己拼**，不用 sevenz-rust 预拼好的 _dest（那个没校验过）
            let Some(path) = safe_join(staging, entry.name()) else {
                return Err(sevenz_rust::Error::other(format!(
                    "压缩包内含越界路径，已拒绝安装：{}",
                    entry.name()
                )));
            };
            if entry.is_directory() {
                fs::create_dir_all(&path).map_err(sevenz_rust::Error::io)?;
                return Ok(true);
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(sevenz_rust::Error::io)?;
            }
            let mut out = fs::File::create(&path).map_err(sevenz_rust::Error::io)?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = reader.read(&mut buf).map_err(sevenz_rust::Error::io)?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > MAX_DEP_EXTRACT_BYTES {
                    return Err(sevenz_rust::Error::other(format!(
                        "解压后体积超过上限（{} MB），已拒绝安装",
                        MAX_DEP_EXTRACT_BYTES / 1024 / 1024
                    )));
                }
                out.write_all(&buf[..n]).map_err(sevenz_rust::Error::io)?;
            }
            Ok(true)
        },
    );
    result.map_err(|e| format!("7z 解压失败：{e}"))
}

/// `npm install --prefix <插件目录> <包名>@<版本>`（`npm` 形态）。
///
/// **依赖用户机器上有 Node.js**。找不到 npm 时**如实报错**（不静默跳过：那样插件会在运行到
/// 一半时才炸）。这是「AI 开发的插件可以用别的框架 / 语言」的一条现实路径：插件作者用
/// npm 生态的库，宿主负责把它装进插件目录。
fn install_npm_dependency(plugin_dir: &Path, d: &PluginDependency) -> Result<(), String> {
    let pkg = if d.package.trim().is_empty() {
        d.url.trim()
    } else {
        d.package.trim()
    };
    // P0-3：再校验一次（本函数也可能被「只补依赖」的入口直接调到）。
    if !is_safe_npm_package(pkg) {
        return Err(format!("npm 包名不合法，已拒绝安装：{pkg}"));
    }
    if !d.version.trim().is_empty() && !is_safe_npm_version(&d.version) {
        return Err(format!("npm 版本号不合法，已拒绝安装：{}", d.version));
    }
    let spec = if d.version.trim().is_empty() {
        pkg.to_string()
    } else {
        format!("{pkg}@{}", d.version.trim())
    };
    // npm 在「没有 package.json 的目录」里装包会先试图往上找项目根，可能装错地方。
    // 先补一份最小 package.json，把落点钉死在这个插件目录里。
    let pkg_json = plugin_dir.join("package.json");
    if !pkg_json.is_file() {
        let name = plugin_dir
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "plugin".into());
        // 目录名可能带大写 / 空格（插件 id 之外的来源），package.json 的 name 不接受 ⇒ 归一。
        let name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
            .collect();
        let text = format!(
            "{{\n  \"name\": \"lunac-plugin-{name}\",\n  \"private\": true,\n  \"version\": \"0.0.0\"\n}}\n"
        );
        fs::write(&pkg_json, text).map_err(|e| format!("写 package.json 失败：{e}"))?;
    }
    // Windows 下 `npm` 实际是 `npm.cmd`，而 `Command` 走 CreateProcess、**不会**按 PATHEXT 补后缀
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let mut cmd = Command::new(npm);
    cmd.arg("install")
        // P0-3：依赖的 postinstall 脚本 = 无提示的任意代码执行（包来自清单，不是用户手写）。
        .arg("--ignore-scripts")
        .arg("--no-audit")
        .arg("--no-fund")
        .arg("--prefix")
        .arg(plugin_dir)
        // `--` 之后一律当位置参数：即便前一道包名校验被绕过，`-` 开头也进不了 npm 的选项位。
        .arg("--")
        .arg(&spec)
        .current_dir(plugin_dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "未找到 npm —— npm 依赖需要先安装 Node.js（nodejs.org）".to_string()
        } else {
            format!("启动 npm 失败：{e}")
        }
    })?;
    if !out.status.success() {
        let tail: String = String::from_utf8_lossy(&out.stderr)
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "npm 退出码 {}：{tail}",
            out.status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

/// 卸载插件：先停所有「正在用它」的东西，再删目录。
///
/// Bug 7：目录用 `resolve_plugin_dir` 定位（目录名可能 ≠ 清单 id），且**必须**先把
/// sidecar 进程、工具链构建、已开的插件窗口收掉 —— 否则 Windows 上文件被占用，删除
/// 要么失败要么留下半个目录。
pub fn uninstall(id: &str, plugins_root: &Path) -> Result<(), String> {
    let key = id.trim();
    if !is_safe_id(key) {
        return Err(format!("插件 id 非法：{id}"));
    }
    let dir = resolve_plugin_dir(plugins_root, key).ok_or_else(|| "插件不存在".to_string())?;
    let real_root = plugins_root
        .canonicalize()
        .map_err(|e| format!("插件目录不可用：{e}"))?;
    let real_dir = dir
        .canonicalize()
        .map_err(|e| format!("插件目录不可用：{e}"))?;
    if !real_dir.starts_with(&real_root) {
        return Err("插件目录不在插件根内，已拒绝删除".into());
    }
    // 清单里真正的 id 可能和目录名不同；两条都停一遍（幂等）。
    for target in [key.to_string(), real_dir.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()] {
        if target.is_empty() {
            continue;
        }
        let _ = crate::plugin_runtime::stop(&target);
        crate::plugin_toolchain::stop_running(&target);
        crate::plugin_host::close(&target);
    }
    if let Ok(text) = fs::read_to_string(real_dir.join(MANIFEST_FILE)) {
        if let Ok(m) = parse_manifest(&text) {
            if m.id != key {
                let _ = crate::plugin_runtime::stop(&m.id);
                crate::plugin_toolchain::stop_running(&m.id);
                crate::plugin_host::close(&m.id);
            }
        }
    }
    fs::remove_dir_all(&real_dir).map_err(|e| format!("删除失败：{e}"))?;
    // 卸载成功就清掉启用状态里的残留（下次装回来默认启用）。
    let mut state = read_enable_state(plugins_root);
    if state.remove(key).is_some() || state.remove(&real_dir.to_string_lossy().to_string()).is_some()
    {
        let _ = write_enable_state(plugins_root, &state);
    }
    Ok(())
}

// ── 启用 / 停用 + 本地安装 ───────────────────────────────────────

/// 启用状态的落盘文件：`<exe 根>/config/plugins/state.json`。
pub const STATE_FILE: &str = "state.json";

fn state_path(plugins_root: &Path) -> PathBuf {
    crate::paths::plugins_config_dir(&exe_root_of(plugins_root)).join(STATE_FILE)
}

/// 读启用状态（`id -> enabled`）。坏文件当成空表（默认全部启用）。
fn read_enable_state(plugins_root: &Path) -> std::collections::BTreeMap<String, bool> {
    fs::read_to_string(state_path(plugins_root))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_enable_state(
    plugins_root: &Path,
    state: &std::collections::BTreeMap<String, bool>,
) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| format!("序列化失败：{e}"))?;
    write_atomic(&state_path(plugins_root), text.as_bytes())
}

/// 插件是否启用（没记录 = 启用：装完就能用，符合插件作者预期）。
pub fn is_enabled(plugins_root: &Path, id: &str) -> bool {
    read_enable_state(plugins_root)
        .get(id.trim())
        .copied()
        .unwrap_or(true)
}

/// 启用 / 停用插件（幂等；只改状态，不动文件）。
pub fn set_enabled(id: &str, enabled: bool, plugins_root: &Path) -> Result<bool, String> {
    let key = id.trim();
    if !is_safe_id(key) {
        return Err(format!("插件 id 非法：{id}"));
    }
    if resolve_plugin_dir(plugins_root, key).is_none() {
        return Err(format!("插件不存在：{key}"));
    }
    let mut state = read_enable_state(plugins_root);
    state.insert(key.to_string(), enabled);
    write_enable_state(plugins_root, &state)?;
    if !enabled {
        // 停用 = 立刻收掉它在跑的一切（进程不该在「已停用」之后还活着）。
        let _ = crate::plugin_runtime::stop(key);
        crate::plugin_toolchain::stop_running(key);
        crate::plugin_host::close(key);
    }
    Ok(enabled)
}

/// 从本地路径安装插件。支持两种输入：
///
///  · **目录**：目录里必须直接有清单（`lunac-plugin.json`）；
///  · **.zip 文件**：与市场下载走同一套 `extract_zip` + 校验 + 原子替换。
///
/// 用于「自己写的插件 / 从别处拷来的插件」：校验同一套规则，落盘走同样的 staging +
/// 原子替换，依赖也会装。
pub fn install_local(path: &str, plugins_root: &Path) -> Result<String, String> {
    let src = PathBuf::from(path.trim());
    if !src.exists() {
        return Err(format!("路径不存在：{}", src.display()));
    }
    if src.is_file() {
        // 本地 `.zip`：读进内存后完全走市场那条安装路径（同一套解压 / 越界 / 体积上限）。
        let meta = fs::metadata(&src).map_err(|e| format!("读文件信息失败：{e}"))?;
        if meta.len() > MAX_ARCHIVE_BYTES {
            return Err(format!(
                "压缩包超过上限（{} MB）",
                MAX_ARCHIVE_BYTES / 1024 / 1024
            ));
        }
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "zip" {
            return Err(format!("只能装文件夹或 .zip：{}", src.display()));
        }
        let bytes = fs::read(&src).map_err(|e| format!("读压缩包失败：{e}"))?;
        let _gate = try_begin_install("本地插件包")?;
        reset_cancel_flags();
        let result = install_from_bytes_with_progress(&bytes, plugins_root);
        finish_install_state();
        return result;
    }
    if !src.is_dir() {
        return Err(format!("不是文件夹：{}", src.display()));
    }
    let src = src
        .canonicalize()
        .map_err(|e| format!("目录不可用：{e}"))?;
    let manifest_path = src.join(MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("读清单失败（目录里要有 {MANIFEST_FILE}）：{e}"))?;
    let manifest = parse_manifest(&text)?;
    // 入口按 ABI 校验（v2 允许非 .js 入口）。
    let entry = safe_join(&src, &manifest.entry)
        .ok_or_else(|| format!("entry 越界：{}", manifest.entry))?;
    if !entry.is_file() {
        return Err(format!("清单里写的入口不存在：{}", manifest.entry));
    }
    let _gate = try_begin_install("本地插件")?;
    reset_cancel_flags();
    let id = manifest.id.clone();
    let result = (|| -> Result<String, String> {
        let staging = plugins_root.join(format!(".staging-local-{}", nonce()));
        let _ = fs::remove_dir_all(&staging);
        copy_tree(&src, &staging)?;
        install_dependencies(
            &staging,
            &id,
            &manifest.dependencies,
            &downloads_dir(plugins_root),
        )?;
        commit_staging(&staging, plugins_root, &id)?;
        Ok(id.clone())
    })();
    finish_install_state();
    result
}

/// 递归复制目录（跳过 `.git` 之类的大目录不大可能出现在插件里的东西，这里只跳隐藏 VCS 目录）。
fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("建目录失败：{e}"))?;
    let entries = fs::read_dir(src).map_err(|e| format!("读目录失败：{e}"))?;
    for e in entries.flatten() {
        let from = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name == ".git" || name == ".svn" {
            continue;
        }
        let to = dst.join(&name);
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to).map_err(|e| format!("复制 {name} 失败：{e}"))?;
        }
    }
    Ok(())
}

/// 把 staging 目录原子换到 `<plugins_root>/<id>`（旧的先备份，成功才删）。
fn commit_staging(staging: &Path, plugins_root: &Path, id: &str) -> Result<(), String> {
    let dir = plugins_root.join(id);
    let stamp = nonce();
    let backup = plugins_root.join(format!(".old-{stamp}"));
    let had_old = dir.exists();
    if had_old {
        let _ = fs::remove_dir_all(&backup);
        fs::rename(&dir, &backup).map_err(|e| format!("备份旧插件失败：{e}"))?;
    }
    if let Err(e) = fs::rename(staging, &dir) {
        let _ = fs::remove_dir_all(staging);
        if had_old {
            let _ = fs::rename(&backup, &dir);
        }
        return Err(format!("落盘插件失败：{e}"));
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// 已安装插件里「启用 + 可开窗」的那些（启动器索引与插件窗口用）。
pub fn launchable_installed(plugins_root: &Path) -> Vec<InstalledPlugin> {
    list_installed(plugins_root)
        .into_iter()
        .filter(|p| p.valid && p.enabled && is_launchable_kind(&p.kind))
        .collect()
}

/// 扫插件目录，列出全部已安装插件（坏包也列出来，原因原样带回）。
pub fn list_installed(plugins_root: &Path) -> Vec<InstalledPlugin> {
    let mut out: Vec<InstalledPlugin> = Vec::new();
    let enabled_state = read_enable_state(plugins_root);
    let Ok(entries) = fs::read_dir(plugins_root) else {
        return out;
    };
    for e in entries.flatten() {
        let dir = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if !dir.is_dir() || name.starts_with('.') {
            continue;
        }
        let mut item = InstalledPlugin {
            id: name.clone(),
            name: name.clone(),
            description: String::new(),
            version: String::new(),
            icon: String::new(),
            homepage: String::new(),
            entry: String::new(),
            dir: dir.to_string_lossy().to_string(),
            entry_path: String::new(),
            valid: false,
            error: String::new(),
            deps: 0,
            permissions: Vec::new(),
            has_sidecar: false,
            sidecar: None,
            abi: 1,
            kind: String::new(),
            ui_mode: "none".to_string(),
            category: String::new(),
            platforms: Vec::new(),
            keywords: Vec::new(),
            enabled: true,
        };
        match fs::read_to_string(dir.join(MANIFEST_FILE)) {
            Ok(text) => match parse_manifest(&text) {
                Ok(m) => {
                    item.id = m.id.clone();
                    item.name = if m.name.trim().is_empty() {
                        name.clone()
                    } else {
                        m.name.clone()
                    };
                    item.description = m.description.clone();
                    item.version = m.version.clone();
                    item.icon = m.icon.clone();
                    item.homepage = m.homepage.clone();
                    item.entry = m.entry.clone();
                    item.deps = m.dependencies.len();
                    item.permissions = m.permissions.clone();
                    item.has_sidecar = m.sidecar.is_some();
                    item.sidecar = m.sidecar.as_ref().map(SidecarSummary::from);
                    item.abi = manifest_abi(&m);
                    item.kind = m.kind.as_deref().unwrap_or("").trim().to_string();
                    item.ui_mode = ui_mode_of(&m);
                    item.category = m.category.as_deref().unwrap_or("").trim().to_string();
                    item.platforms = m.platforms.clone();
                    item.keywords = m.keywords.clone();
                    match safe_join(&dir, &m.entry) {
                        Some(p) if p.is_file() => {
                            item.entry_path = p.to_string_lossy().to_string();
                            item.valid = true;
                        }
                        Some(_) => {
                            item.error = format!("入口文件不存在：{}", m.entry);
                        }
                        None => item.error = format!("入口路径越界：{}", m.entry),
                    }
                }
                Err(reason) => item.error = reason,
            },
            Err(e) => item.error = format!("读清单失败：{e}"),
        }
        out.push(item);
    }
    for item in &mut out {
        item.enabled = enabled_state.get(&item.id).copied().unwrap_or(true);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

// ── 国内直连镜像与自动故障转移 ─────────────────────────────────────
//
// 现实：raw.githubusercontent.com / github.com releases 在国内经常整段不可达。
// 策略是「先直连，再镜像」—— 每条候选都重新过 `validate_public_https_url`，
// 且**镜像下载的二进制必须过 sha256**（见 `require_sha_for_mirror`）。

/// 镜像配置文件名：`<exe 根>/config/plugins/registry.json`。
pub const REGISTRY_FILE: &str = "registry.json";
/// 内置的「前缀代理」型 GitHub 加速器（`<前缀><原始 https 地址>`）。
pub const BUILTIN_GH_PREFIXES: [&str; 1] = ["https://gh-proxy.com/"];

/// 市场注册表配置（`config/plugins/registry.json`）。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RegistryConfig {
    /// 索引地址；空 = 用内置 [`INDEX_URL`]。
    #[serde(default)]
    pub index_url: String,
    /// 自定义 GitHub 加速前缀（只对 `github.com/.../releases/download/...` 生效）。
    #[serde(default)]
    pub mirror_prefixes: Vec<String>,
    /// 是否启用内置 GitHub 加速器（默认开）。
    #[serde(default = "default_true")]
    pub builtin_prefixes: bool,
    /// 是否启用 jsDelivr 自动回退（只对 raw.githubusercontent.com 生效，默认开）。
    #[serde(default = "default_true")]
    pub jsdelivr_fallback: bool,
}

impl Default for RegistryConfig {
    /// **两个回退开关默认都开**：首次运行 / 文件坏掉时必须拿得到镜像回退。
    /// （不能用 `derive(Default)` —— 那会让两个 bool 变成 `false`。）
    fn default() -> Self {
        RegistryConfig {
            index_url: String::new(),
            mirror_prefixes: Vec::new(),
            builtin_prefixes: true,
            jsdelivr_fallback: true,
        }
    }
}

fn default_true() -> bool {
    true
}

/// 注册表配置文件路径。
pub fn registry_path(root: &Path) -> PathBuf {
    crate::paths::plugins_config_dir(root).join(REGISTRY_FILE)
}

/// 读注册表配置（文件不存在 / 坏 JSON 一律回落默认值，不让市场变空）。
pub fn get_registry_config(root: &Path) -> RegistryConfig {
    let mut cfg = fs::read_to_string(registry_path(root))
        .ok()
        .and_then(|text| serde_json::from_str::<RegistryConfig>(&text).ok())
        .unwrap_or_default();
    if cfg.index_url.trim().is_empty() || validate_public_https_url(&cfg.index_url).is_err() {
        cfg.index_url = INDEX_URL.to_string();
    }
    cfg.mirror_prefixes.retain(|p| is_https_prefix(p));
    cfg
}

/// 写注册表配置（校验失败就不落盘）。返回实际生效的配置。
pub fn set_registry_config(root: &Path, json: &str) -> Result<RegistryConfig, String> {
    let mut cfg: RegistryConfig =
        serde_json::from_str(json.trim()).map_err(|e| format!("注册表配置不是合法 JSON：{e}"))?;
    if cfg.index_url.trim().is_empty() {
        cfg.index_url = INDEX_URL.to_string();
    }
    validate_public_https_url(&cfg.index_url)?;
    if cfg.mirror_prefixes.len() > 16 {
        return Err("mirrorPrefixes 过多（上限 16）".to_string());
    }
    for p in &cfg.mirror_prefixes {
        if !is_https_prefix(p) {
            return Err(format!("镜像前缀必须是 https 开头：{p}"));
        }
    }
    let path = registry_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(&cfg).map_err(|e| format!("序列化失败：{e}"))?;
    write_atomic(&path, text.as_bytes())?;
    Ok(cfg)
}

/// 注册表配置的 JSON 形状（给 Dart）。
pub fn registry_config_json(root: &Path) -> String {
    serde_json::to_string(&get_registry_config(root)).unwrap_or_else(|_| "{}".to_string())
}

fn is_https_prefix(p: &str) -> bool {
    p.trim().starts_with("https://") && p.trim().ends_with('/')
}

/// 候选地址表：`primary` → `explicit_mirrors` → 内置 GitHub 国内直连回退。
///
/// 纯函数（不碰网络、不碰磁盘），便于单测。结果**去重且顺序稳定**，每条都过
/// `validate_public_https_url`（不合法的直接丢弃，不抛错 —— 一条坏镜像不该毁掉整次下载）。
pub fn candidate_urls(
    primary: &str,
    explicit_mirrors: &[String],
    extra_prefixes: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |u: String| {
        let u = u.trim().to_string();
        if u.is_empty() || out.iter().any(|x| x == &u) {
            return;
        }
        if validate_public_https_url(&u).is_ok() {
            out.push(u);
        }
    };
    push(primary.to_string());
    for m in explicit_mirrors {
        push(m.clone());
    }
    for u in github_fallbacks(primary.trim(), extra_prefixes) {
        push(u);
    }
    // HuggingFace：直连 `huggingface.co` 永远排第 1 位，`hf-mirror.com` 只是
    // 直连失败时的回退（追加在候选末尾，不影响用户直连）。
    if let Some(rest) = primary.trim().strip_prefix("https://huggingface.co/") {
        push(format!("https://hf-mirror.com/{rest}"));
    }
    out
}

/// GitHub 地址的国内直连回退（jsDelivr 双端点 + 前缀代理）。
pub fn github_fallbacks(primary: &str, extra_prefixes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // raw.githubusercontent.com/<owner>/<repo>/<branch>/<path>
    if let Some(rest) = primary.strip_prefix("https://raw.githubusercontent.com/") {
        let parts: Vec<&str> = rest.splitn(4, '/').collect();
        if parts.len() == 4 {
            let (owner, repo, branch, path) = (parts[0], parts[1], parts[2], parts[3]);
            for cdn in ["https://cdn.jsdelivr.net", "https://fastly.jsdelivr.net"] {
                out.push(format!("{cdn}/gh/{owner}/{repo}@{branch}/{path}"));
            }
        }
    }
    // github.com/<owner>/<repo>/releases/download/<rest>
    if primary.starts_with("https://github.com/") && primary.contains("/releases/download/") {
        for prefix in extra_prefixes.iter().map(|p| p.trim()) {
            if is_https_prefix(prefix) {
                out.push(format!("{prefix}{primary}"));
            }
        }
        for prefix in BUILTIN_GH_PREFIXES {
            out.push(format!("{prefix}{primary}"));
        }
    }
    out
}

/// 二进制 / 压缩包 / 工具链走镜像时**必须**有 sha256（否则拒绝安装）。
pub fn require_sha_for_mirror(primary: &str, used: &str, sha256: &str) -> Result<(), String> {
    if used.trim() == primary.trim() || !sha256.trim().is_empty() {
        return Ok(());
    }
    Err(format!(
        "镜像 {used} 没有 sha256，拒绝安装（作者必须为备用地址提供校验和）"
    ))
}

/// 原子写文件（临时文件 + rename）：断电不会留下半截 JSON。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, bytes).map_err(|e| format!("写文件失败：{e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("落盘失败：{e}")
    })
}

// ── 网络 ────────────────────────────────────────────────────────

fn http() -> Result<reqwest::blocking::Client, String> {
    // 与 v1 `open_https_stream` 同口径：只卡建连，不设总超时 ——
    // 慢的从来不是传输，总超时只会误杀「建连慢但会成功」的那几次。
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        // Validate every redirect target too. Otherwise an allowed public HTTPS URL
        // can redirect to plain HTTP, localhost, or a private IP and bypass the
        // initial URL check performed by fetch_bytes/open_https_range.
        .redirect(public_https_redirect_policy())
        .build()
        .map_err(|e| format!("HTTP 客户端创建失败：{e}"))
}

fn public_https_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.stop();
        }
        if validate_public_https_url(attempt.url().as_str()).is_ok() {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// 拉远端索引并解析（内置地址，不带镜像回退 —— 给「只想测直连」的场景与单测）。
#[allow(dead_code)]
pub fn fetch_index() -> Result<Vec<PluginIndexEntry>, String> {
    let bytes = fetch_bytes(INDEX_URL, MAX_INDEX_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|e| format!("插件索引不是 UTF-8：{e}"))?;
    parse_index(&text)
}

/// 带镜像回退的索引拉取（`root` = exe 根，用来读 `config/plugins/registry.json`）。
///
/// 索引只是**元数据**：真正的包 / 依赖下载各自过 sha256，所以这里传 `sha256 = None`
/// （走镜像不强制校验和）；二进制一律传 `Some(...)`。
pub fn fetch_index_with_config(root: &Path) -> Result<Vec<PluginIndexEntry>, String> {
    let cfg = get_registry_config(root);
    let bytes = fetch_bytes_mirrored(
        &cfg.index_url,
        &[],
        &cfg.mirror_prefixes,
        None,
        MAX_INDEX_BYTES,
    )?;
    let text = String::from_utf8(bytes).map_err(|e| format!("插件索引不是 UTF-8：{e}"))?;
    parse_index(&text)
}

/// 下载一个资源，按 `candidate_urls` 逐个试。
///
/// `sha256 = Some(saved)` ⇒ **走镜像时必须有校验和且必须对上**（见
/// [`require_sha_for_mirror`]）；`None` ⇒ 元数据（索引这类不落盘执行的东西）。
fn fetch_bytes_mirrored(
    primary: &str,
    explicit_mirrors: &[String],
    prefixes: &[String],
    sha256: Option<&str>,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let urls = candidate_urls(primary, explicit_mirrors, prefixes);
    if urls.is_empty() {
        return Err("没有可用的 https 下载地址".to_string());
    }
    let want = sha256.unwrap_or("").trim();
    let mut last = String::from("下载失败");
    for url in &urls {
        if sha256.is_some() {
            require_sha_for_mirror(primary, url, want)?;
        }
        match fetch_bytes(url, limit) {
            Ok(bytes) => {
                if !want.is_empty() {
                    verify_package_sha256(&bytes, want)?;
                }
                if url != primary.trim() {
                    eprintln!("[lunac-market] 经镜像下载成功：{url}");
                }
                return Ok(bytes);
            }
            Err(e) => last = format!("{url}：{e}"),
        }
    }
    Err(format!("所有下载地址都失败了（{}）：{last}", urls.len()))
}

/// 下载一个 https 资源到内存（带上限）。
fn fetch_bytes(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    validate_public_https_url(url)?;
    let resp = http()?
        .get(url)
        .send()
        .map_err(|e| format!("下载失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}：下载失败", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len > limit {
            return Err(format!("超过上限（{} KB）", limit / 1024));
        }
    }
    let mut bytes: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let mut resp = resp;
    loop {
        let n = resp.read(&mut buf).map_err(|e| format!("读取失败：{e}"))?;
        if n == 0 {
            break;
        }
        if bytes.len() as u64 + n as u64 > limit {
            return Err(format!("超过上限（{} KB）", limit / 1024));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok(bytes)
}

// ── 安装控制面（暂停 / 取消 / 单飞闸 / 进度快照）──────────────────────
//
// v1 的实现照搬（`docs/todo.md` §待办 3-18）：暂停 = **断开当前连接、原地等**，
// 继续时重发 `Range` 接上；取消 = 删 `.part`；单飞闸防「暂停后又点一次安装」时
// 两个线程写同一个 `.part`（那会同时出现两种进度，且半截文件被谁先读完谁改名走）。

/// 依赖下载的中止标志。同一时刻只该有一次依赖安装（界面按插件串行发起），一个开关够用。
static CANCEL_DEP_INSTALL: AtomicBool = AtomicBool::new(false);
/// 暂停标志（暂停中的那次**仍然占着闸**）。
static INSTALL_PAUSED: AtomicBool = AtomicBool::new(false);
/// 单飞闸：一次安装（插件包本体 + 它自己的依赖算同一次）。
static INSTALL_BUSY: AtomicBool = AtomicBool::new(false);
/// 当前那次安装的进度快照（离屏 / 切页签 / 重开面板后用它挂回界面）。
static INSTALL_STATE: Mutex<Option<InstallState>> = Mutex::new(None);

/// 界面上的「本次安装」进度快照（字段与 v1 同名同义）。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallState {
    pub active: bool,
    /// `package`（插件包本体）/ `deps`（补依赖）
    pub kind: String,
    /// 插件 id（包本体那段还没解析出清单，给空串）
    pub id: String,
    /// 当前正在下的那个文件 —— 界面按它把进度挂回**对应的那一行**
    pub url: String,
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub paused: bool,
    /// 磁盘上有可续传的半截文件（下次点「安装 / 继续」会接着下）
    pub resumable: bool,
    /// 依赖序号 / 总数（1 起；`package` 阶段都是 0）
    pub index: usize,
    pub count: usize,
}

/// 磁盘上还剩的断点（强制退出后重开应用时，界面仍能显示「继续下载」）。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDownload {
    pub url: String,
    /// 归属的插件 id（包本体阶段为空）
    pub id: String,
    pub downloaded: u64,
    pub total: u64,
}

/// 一个下载断点的元数据（与 `.part` 同目录、同名 + `.json`）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PartMeta {
    url: String,
    /// 归属的插件 id（包本体阶段为空）；重启后界面靠它把「继续下载」挂回对应的行。
    #[serde(default)]
    id: String,
    /// 服务端 ETag（可能为空）。有它就带 `If-Range`，避免「远端换了文件还往后拼」。
    #[serde(default)]
    etag: String,
    /// 服务端声明的总字节；0 = 不知道。
    #[serde(default)]
    total: u64,
    /// 已写入 `.part` 的字节数。
    #[serde(default)]
    offset: u64,
    /// 清单里的 sha256（空 = 清单没写）。换版本 / 换文件时旧断点据此作废。
    #[serde(default)]
    sha256: String,
}

/// 安装闸的持有凭证；`drop` 时释放。
#[derive(Debug)]
pub struct InstallBusyGuard(());

impl Drop for InstallBusyGuard {
    fn drop(&mut self) {
        INSTALL_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 占用安装闸；已有一次在进行时返回 Err（**原样报给界面**，由调用方决定文案）。
pub fn try_begin_install(what: &str) -> Result<InstallBusyGuard, String> {
    if INSTALL_BUSY.swap(true, Ordering::SeqCst) {
        let st = install_state();
        let hint = if st.active && st.paused {
            "那一次已暂停：点「继续」接着下"
        } else {
            "等它结束，或先取消"
        };
        return Err(format!("已有一次安装在进行（{what}）—— {hint}"));
    }
    Ok(InstallBusyGuard(()))
}

/// 当前是否有安装占着闸（诊断用）。
pub fn install_busy() -> bool {
    INSTALL_BUSY.load(Ordering::SeqCst)
}

/// 暂停 / 继续当前这次下载。没有活动下载时也安全（只置标志）。
pub fn set_install_paused(paused: bool) {
    INSTALL_PAUSED.store(paused, Ordering::Relaxed);
    mutate_state(|s| s.paused = paused);
}

/// 当前安装状态（没有活动下载时 `active = false`）。
pub fn install_state() -> InstallState {
    INSTALL_STATE
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default()
}

/// 请求中止当前这次依赖安装。下载循环每读一块检查一次；幂等。
///
/// 取消只删 `.part`（与 v1 同语义）；插件目录里已落的文件由整次安装回滚负责。
pub fn cancel_dependency_install() {
    CANCEL_DEP_INSTALL.store(true, Ordering::Relaxed);
    INSTALL_PAUSED.store(false, Ordering::Relaxed);
    mutate_state(|s| s.paused = false);
}

fn dep_install_cancelled() -> bool {
    CANCEL_DEP_INSTALL.load(Ordering::Relaxed)
}

fn mutate_state(f: impl FnOnce(&mut InstallState)) {
    if let Ok(mut g) = INSTALL_STATE.lock() {
        f(g.get_or_insert_with(InstallState::default));
    }
}

/// **一次新安装的起点**：清掉上一次留下的取消 / 暂停标志（Bug 1）。
///
/// 单飞闸挡住「同时两次安装」，所以这里只可能来自上一次已结束的安装。
fn reset_cancel_flags() {
    CANCEL_DEP_INSTALL.store(false, Ordering::Relaxed);
    INSTALL_PAUSED.store(false, Ordering::Relaxed);
}

fn begin_install_state(kind: &str, id: &str, url: &str, index: usize, count: usize) {
    // Bug 1：每次开新的一次安装都清掉取消标志 —— 否则「取消一次」会永久砖掉后续所有安装。
    reset_cancel_flags();
    if let Ok(mut g) = INSTALL_STATE.lock() {
        *g = Some(InstallState {
            active: true,
            kind: kind.to_string(),
            id: id.to_string(),
            url: url.to_string(),
            phase: "download".into(),
            index,
            count,
            ..Default::default()
        });
    }
}

fn finish_install_state() {
    INSTALL_PAUSED.store(false, Ordering::Relaxed);
    mutate_state(|s| {
        s.active = false;
        s.paused = false;
        s.resumable = false;
    });
}

/// 暂停时**关掉连接、原地等**。返回 Err = 等的时候被取消。
fn wait_while_paused() -> Result<(), String> {
    while INSTALL_PAUSED.load(Ordering::Relaxed) {
        if dep_install_cancelled() {
            INSTALL_PAUSED.store(false, Ordering::Relaxed);
            return Err("已取消下载".into());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}

/// 下载缓存目录：`<root>/extensions/downloads`（由插件安装目录反推 `<root>`）。
///
/// R2 把它从 `cache/` 迁出：GitHub / 上游 zip / 7z 安装包是可重下但不在安装目录内
/// 再生的上游资产，与纯缓存分开，避免清理 `cache/` 时误删正在续传的安装包。仍然
/// 不放插件目录，理由同前：插件升级会整体替换目录，断点必须在「插件还没装好」时活着。
pub fn downloads_dir(plugins_root: &Path) -> PathBuf {
    crate::paths::downloads_cache_dir(&exe_root_of(plugins_root))
}

/// 磁盘上还剩哪些断点。`downloaded` 取 `.part` 的**实际长度**（不信 json 里的旧值）。
pub fn pending_downloads(plugins_root: &Path) -> Vec<PendingDownload> {
    let Ok(entries) = fs::read_dir(downloads_dir(plugins_root)) else {
        return Vec::new();
    };
    let mut out: Vec<PendingDownload> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("json") {
                return None;
            }
            let meta = read_part_meta(&p)?;
            let part = p.with_extension("");
            let n = fs::metadata(&part).ok()?.len();
            (n > 0).then_some(PendingDownload {
                url: meta.url,
                id: meta.id,
                downloaded: n,
                total: meta.total,
            })
        })
        .collect();
    out.sort_by(|a, b| a.url.cmp(&b.url));
    out
}

fn part_meta_path(part: &Path) -> PathBuf {
    PathBuf::from(format!("{}.json", part.display()))
}

fn read_part_meta(p: &Path) -> Option<PartMeta> {
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

fn write_part_meta(p: &Path, m: &PartMeta) {
    if let Ok(s) = serde_json::to_string(m) {
        let _ = fs::write(p, s);
    }
}

fn checkpoint_part(part: &Path, meta: &mut PartMeta, offset: u64) {
    meta.offset = offset;
    write_part_meta(&part_meta_path(part), meta);
}

fn remove_part(part: &Path) {
    let _ = fs::remove_file(part);
    let _ = fs::remove_file(part_meta_path(part));
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 下载标识：`sha256(url + 清单 sha256)` 前 16 位。
///
/// 把清单里的 sha256 也算进去：作者换版本时（url 不变、哈希变）旧文件自动作废，
/// 不会把上一版的前半段和这一版的后半段拼在一起。
fn download_tag(url: &str, sha256_want: &str) -> String {
    let mut h = Sha256::new();
    h.update(url.as_bytes());
    h.update(b"\n");
    h.update(sha256_want.trim().to_ascii_lowercase().as_bytes());
    hex_digest(h.finalize().as_slice())[..16].to_string()
}

/// 断点文件名：`cache/downloads/<tag>.part`。
fn part_path_for(downloads: &Path, url: &str, sha256_want: &str) -> PathBuf {
    downloads.join(format!("{}.part", download_tag(url, sha256_want)))
}

/// **完成品**缓存文件名：`cache/downloads/<tag>.download`。
///
/// 与 `.part`（未下完）分开：只有完整下载并通过校验的文件才会改名到这里，
/// 下次重试可以直接复用，不必重新走网络。
fn cached_path_for(downloads: &Path, url: &str, sha256_want: &str) -> PathBuf {
    downloads.join(format!("{}.download", download_tag(url, sha256_want)))
}

/// 缓存文件的元数据（成功落盘时写入，记录总字节数用于「大小校验」）。
///
/// 扩展名刻意用 `.meta` 而不是 `.json`：`pending_downloads` 扫的是 `.part.json`，
/// 完成品缓存不该被误认成断点。
fn cache_meta_path(cached: &Path) -> PathBuf {
    PathBuf::from(format!("{}.meta", cached.display()))
}

fn write_cache_meta(cached: &Path) {
    let total = fs::metadata(cached).map(|m| m.len()).unwrap_or(0);
    let text = format!("{{\"total\":{total}}}");
    let _ = fs::write(cache_meta_path(cached), text);
}

fn cache_expected_total(cached: &Path) -> u64 {
    fs::read_to_string(cache_meta_path(cached))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("total").and_then(|v| v.as_u64()))
        .unwrap_or(0)
}

/// 缓存命中判据：存在、非空、大小与记录一致、（清单给了 sha256 时）哈希一致。
///
/// 清单没写 sha256 的迁移期依赖只能靠「大小 + zip/可执行文件头」自证，
/// 所以至少要过非空与记录大小这两道；有 sha256 的一律按哈希算。
fn cache_valid(cached: &Path, sha256_want: &str) -> bool {
    let Ok(meta) = fs::metadata(cached) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let expected_total = cache_expected_total(cached);
    if expected_total > 0 && meta.len() != expected_total {
        return false;
    }
    let want = sha256_want.trim();
    if want.is_empty() {
        return true;
    }
    sha256_file(cached)
        .map(|got| got.eq_ignore_ascii_case(want))
        .unwrap_or(false)
}

/// 把已完整的 `.part` 提升为缓存文件（同一目录 rename；跨卷时才退化复制）。
fn promote_to_cache(part: &Path, cached: &Path) -> Result<(), String> {
    if fs::rename(part, cached).is_ok() {
        let _ = fs::remove_file(part_meta_path(part));
    } else {
        fs::copy(part, cached).map_err(|e| format!("落盘下载缓存失败：{e}"))?;
        remove_part(part);
    }
    write_cache_meta(cached);
    Ok(())
}

/// **缓存优先**下载：命中 `<downloads>/<tag>.download` 就直接返回，否则走可续传下载。
///
/// 下载成功后文件**留在缓存里**（不再随安装删掉）：安装失败 / 用户点重试 / 升级回滚
/// 都不必再把同样的几十 MB / 几 GB 重下一遍。
fn download_to_cache(
    downloads: &Path,
    url: &str,
    limit: u64,
    sha256_want: &str,
) -> Result<PathBuf, String> {
    let want = sha256_want.trim();
    let cached = cached_path_for(downloads, url, want);
    if cache_valid(&cached, want) {
        return Ok(cached);
    }
    let part = part_path_for(downloads, url, want);
    // 上次已经下完、只差改名（例如解压阶段失败）的 `.part` 也直接复用。
    let part_complete = !want.is_empty()
        && fs::metadata(&part).map(|m| m.len() > 0).unwrap_or(false)
        && sha256_file(&part)
            .map(|got| got.eq_ignore_ascii_case(want))
            .unwrap_or(false);
    if part_complete {
        promote_to_cache(&part, &cached)?;
        return Ok(cached);
    }
    fetch_resumable(url, &part, limit, want)?;
    if !want.is_empty() {
        let got = sha256_file(&part)?;
        if !got.eq_ignore_ascii_case(want) {
            remove_part(&part);
            return Err(format!("sha256 不匹配（期望 {want}，实得 {got}）"));
        }
    }
    if cached.exists() {
        let _ = fs::remove_file(&cached);
        let _ = fs::remove_file(cache_meta_path(&cached));
    }
    promote_to_cache(&part, &cached)?;
    Ok(cached)
}

/// `Content-Range: bytes 100-999/1000` → `1000`（取不到就给 None）。
fn content_range_total(resp: &reqwest::blocking::Response) -> Option<u64> {
    let v = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?;
    v.rsplit('/').next()?.trim().parse().ok()
}

/// 发一个 https GET（`offset > 0` 时带 `Range` + 可选 `If-Range`）。
///
/// 与普通下载的区别只在这里：**416 单独给一个可识别的错误**，好让调用方丢掉断点重来，
/// 而不是把整个安装判死。
fn open_https_range(
    url: &str,
    offset: u64,
    etag: &str,
) -> Result<reqwest::blocking::Response, String> {
    validate_public_https_url(url)?;
    let mut req = http()?.get(url);
    if offset > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        if !etag.is_empty() {
            req = req.header(reqwest::header::IF_RANGE, etag);
        }
    }
    let resp = req.send().map_err(|e| format!("下载失败：{e}"))?;
    let st = resp.status();
    if st.is_success() {
        return Ok(resp);
    }
    if st == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        return Err("HTTP 416：断点无效".into());
    }
    Err(format!("HTTP {}：下载失败", st.as_u16()))
}

/// 整个文件的 sha256（小写十六进制）。**不能增量算**：断点续传跨进程，没有可接的哈希状态。
fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读下载文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_digest(hasher.finalize().as_slice()))
}

/// 把一个 https 文件下到 `part`（可续传、可暂停），成功后**保留** `part` 交给调用方处置。
///
/// 调用方负责：校验 sha256（`sha256_file`）、搬到自己要的位置、`remove_part(part)`。
fn fetch_resumable(
    url: &str,
    part: &Path,
    limit: u64,
    sha256_want: &str,
) -> Result<(), String> {
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建下载目录失败：{e}"))?;
    }
    let meta_path = part_meta_path(part);
    let want = sha256_want.trim().to_ascii_lowercase();
    // 归属（供重启后把「继续下载」挂回市场里对应的那一行）：包本体阶段为空
    let owner = install_state().id;
    let mut meta =
        read_part_meta(&meta_path).filter(|m| m.url == url && m.sha256.eq_ignore_ascii_case(&want));
    let mut offset = match &meta {
        Some(m) if m.offset > 0 => fs::metadata(part).map(|x| x.len()).unwrap_or(0),
        _ => 0,
    };
    if offset == 0 {
        remove_part(part);
        meta = None;
    }
    let over = || format!("超过上限（{} MB）", limit / 1024 / 1024);
    let mut retried = false;
    // 「连接提前结束」的重试次数（防死循环：对端一直只给前面一截时不能无限续）
    let mut short_reads = 0u32;

    loop {
        wait_while_paused()?;
        if dep_install_cancelled() {
            remove_part(part);
            return Err("已取消下载".into());
        }
        let etag = meta.as_ref().map(|m| m.etag.clone()).unwrap_or_default();
        let mut resp = match open_https_range(url, offset, &etag) {
            Ok(r) => r,
            Err(e) if e.contains("416") && !retried => {
                retried = true;
                offset = 0;
                remove_part(part);
                meta = None;
                continue;
            }
            Err(e) => return Err(e),
        };

        let mut total = meta.as_ref().map(|m| m.total).unwrap_or(0);
        if offset > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            if let Some(t) = content_range_total(&resp) {
                total = t;
            }
        } else if offset > 0 {
            // 服务端不认 Range / If-Range 不匹配 ⇒ 从头来（不能往后拼，否则文件是坏的）
            offset = 0;
            remove_part(part);
            total = resp.content_length().unwrap_or(0);
        } else {
            total = resp.content_length().unwrap_or(0);
        }
        if total > limit {
            remove_part(part);
            return Err(over());
        }
        let etag_now = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut response_meta = PartMeta {
            url: url.to_string(),
            id: owner.clone(),
            etag: etag_now,
            total,
            offset,
            sha256: want.clone(),
        };
        checkpoint_part(part, &mut response_meta, offset);
        // Bug 10：把这次响应的元数据（ETag / total）写回 `meta`，否则暂停后继续时
        // `etag` 与 `total` 丢失 ⇒ 服务端回 200 从头来，续传静默失效。
        meta = Some(PartMeta {
            url: url.to_string(),
            id: owner.clone(),
            etag: response_meta.etag.clone(),
            total: response_meta.total,
            offset,
            sha256: want.clone(),
        });
        mutate_state(|s| {
            s.phase = "download".into();
            s.downloaded = offset;
            s.total = total;
            s.resumable = offset > 0;
            s.paused = false;
        });

        let mut file = if offset > 0 {
            fs::OpenOptions::new()
                .append(true)
                .open(part)
                .map_err(|e| format!("打开断点文件失败：{e}"))?
        } else {
            fs::File::create(part).map_err(|e| format!("建临时文件失败：{e}"))?
        };
        let mut buf = [0u8; 64 * 1024];
        let mut paused = false;
        loop {
            if dep_install_cancelled() {
                drop(file);
                remove_part(part);
                return Err("已取消下载".into());
            }
            // 暂停 = **断开这条连接**（不读流），外层重新发 Range 接上
            if INSTALL_PAUSED.load(Ordering::Relaxed) {
                paused = true;
                break;
            }
            let n = match resp.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    drop(file);
                    // 连接断了：断点留着，下次（或用户点继续）从 offset 接
                    checkpoint_part(part, &mut response_meta, offset);
                    return Err(format!("读取出错：{e}"));
                }
            };
            if n == 0 {
                break;
            }
            offset += n as u64;
            if offset > limit {
                drop(file);
                remove_part(part);
                return Err(over());
            }
            if let Err(e) = file.write_all(&buf[..n]) {
                drop(file);
                remove_part(part);
                return Err(format!("写下载文件失败：{e}"));
            }
            mutate_state(|s| {
                s.downloaded = offset;
                s.total = total;
                s.resumable = offset > 0;
            });
        }
        if let Err(e) = file.flush() {
            remove_part(part);
            return Err(format!("写下载文件失败：{e}"));
        }
        drop(file);
        checkpoint_part(part, &mut response_meta, offset);
        mutate_state(|s| s.resumable = offset > 0);
        if paused {
            mutate_state(|s| s.paused = true);
            continue;
        }
        // 正常读完：total 未知时以「读到 EOF」为准；**已知总数就必须一字节不差**
        //（少一截绝不能当成功 —— 那会表现为「秒更新完毕、其实没下完」）
        if total == 0 || offset == total {
            return Ok(());
        }
        if offset > total {
            remove_part(part);
            return Err(format!(
                "下载出现多余字节（{offset} / {total}），已丢弃断点重来"
            ));
        }
        // total 有值却没读够（连接被提前关）⇒ 续一次；连续 5 次仍不够就如实失败
        short_reads += 1;
        if short_reads > 5 {
            remove_part(part);
            return Err(format!(
                "下载反复中断（已重试 5 次，只拿到 {offset} / {total} 字节）"
            ));
        }
    }
}

/// 下载插件包本体（可续传、可暂停，按候选地址逐个试）。上限沿用 `MAX_ARCHIVE_BYTES`。
///
/// 第 2 节：`mirrors` 是索引条目里作者声明的国内直连地址；走镜像**必须有 sha256**。
fn fetch_package_bytes(
    plugins_root: &Path,
    url: &str,
    mirrors: &[String],
    sha256_want: &str,
) -> Result<Vec<u8>, String> {
    let prefixes = active_prefixes(plugins_root);
    let urls = candidate_urls(url, mirrors, &prefixes);
    if urls.is_empty() {
        return Err("没有可用的 https 下载地址".to_string());
    }
    let downloads = downloads_dir(plugins_root);
    let mut last = String::from("下载失败");
    for candidate in &urls {
        require_sha_for_mirror(url, candidate, sha256_want)?;
        match download_to_cache(&downloads, candidate, MAX_ARCHIVE_BYTES, sha256_want) {
            Ok(cached) => {
                let bytes = fs::read(&cached).map_err(|e| format!("读下载文件失败：{e}"))?;
                if candidate != url.trim() {
                    eprintln!("[lunac-market] 插件包经镜像下载成功：{candidate}");
                }
                return Ok(bytes);
            }
            Err(e) => last = format!("{candidate}：{e}"),
        }
    }
    Err(format!("所有下载地址都失败了（{}）：{last}", urls.len()))
}

/// 流式下载单个依赖到 `dest`（缓存优先 + 可续传 + 可选 sha256 校验；缓存在 `cache/downloads`）。
fn download_file(downloads: &Path, url: &str, dest: &Path, sha256: &str) -> Result<(), String> {
    let want = sha256.trim();
    if !want.is_empty() && !is_sha256_hex(want) {
        return Err(format!("sha256 必须是 64 位十六进制：{want}"));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建依赖目录失败：{e}"))?;
    }
    // 命中缓存就不发请求；文件本身留在缓存里供下次重试复用。
    let cached = download_to_cache(downloads, url, MAX_DEP_BYTES, want)?;
    fs::copy(&cached, dest).map_err(|e| format!("落盘依赖失败：{e}"))?;
    Ok(())
}

/// 从 https zip URL 安装：下载（可续传 / 可暂停）→ sha256 → 解压 → 落盘（返回插件 id）。
///
/// 这是界面唯一入口，所以**单飞闸**在这里占：同一次安装（包本体 + 它自己的依赖）算一次；
/// 暂停中的那次仍然占着闸 —— 恢复必须走 `set_install_paused(false)`，不能再发一次安装。
pub fn install_from_url(url: &str, sha256: &str, plugins_root: &Path) -> Result<String, String> {
    let _gate = try_begin_install("插件包")?;
    // Bug 1：新的一次安装必须从「未取消」起步。
    reset_cancel_flags();
    validate_public_https_url(url)?;
    let expected = sha256.trim();
    if !expected.is_empty() && !is_sha256_hex(expected) {
        return Err(format!("sha256 必须是 64 位十六进制：{expected}"));
    }
    begin_install_state("package", "", url, 0, 0);
    let result = (|| -> Result<String, String> {
        let bytes = fetch_package_bytes(plugins_root, url, &[], expected)?;
        verify_package_sha256(&bytes, expected)?;
        install_from_bytes_with_progress(&bytes, plugins_root)
    })();
    finish_install_state();
    result
}

/// 给**已经装好**的插件补装清单里的依赖（v1 `install_plugin_dependencies` 的等价物）。
///
/// 用途：插件升级后依赖没跟着装、或者上次依赖下载被取消。返回装了几条。
pub fn install_dependencies_for(id: &str, plugins_root: &Path) -> Result<usize, String> {
    let _gate = try_begin_install("插件依赖")?;
    let dir = resolve_plugin_dir(plugins_root, id)
        .ok_or_else(|| format!("插件不存在：{id}"))?;
    let text = fs::read_to_string(dir.join(MANIFEST_FILE))
        .map_err(|e| format!("读清单失败：{e}"))?;
    let manifest = parse_manifest(&text)?;
    if manifest.dependencies.is_empty() {
        return Err("这个插件的清单里没有声明依赖".into());
    }
    install_dependencies(
        &dir,
        &manifest.id,
        &manifest.dependencies,
        &downloads_dir(plugins_root),
    )?;
    Ok(manifest.dependencies.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn tmp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "lunac-v2-market-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn redirects_to_loopback_are_not_followed() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let address = listener.local_addr().expect("local address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://{address}/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .expect("write redirect");
        });

        // The initial URL is loopback only because this is a deterministic local
        // test; the redirect policy itself must refuse that target.
        let response = reqwest::blocking::Client::builder()
            .redirect(public_https_redirect_policy())
            .timeout(Duration::from_secs(2))
            .build()
            .expect("build client")
            .get(format!("http://{address}/start"))
            .send()
            .expect("receive redirect response");
        server.join().expect("server thread");
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    }

    fn zip_bytes(files: &[(&str, &str)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// 目录条目用 `add_directory` 写，条目的 `name()` 才会像真实压缩包那样以 `/` 结尾。
    fn zip_bytes_with_dirs(dirs: &[&str], files: &[(&str, &str)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for name in dirs {
            w.add_directory(*name, opts).unwrap();
        }
        for (name, body) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// CMD-132 的端到端回归：ganD 的 ffmpeg 包首条就是 `ffmpeg-9.1-essentials_build/`，
    /// 旧实现把它判成越界路径，整包回滚，界面上只显示「失败 第 1 条依赖」。
    #[test]
    fn extract_zip_accepts_archive_with_directory_entries() {
        let root = tmp_root("zip-dirs");
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        let zip = zip_bytes_with_dirs(
            &["ffmpeg-9.1-essentials_build/", "ffmpeg-9.1-essentials_build/bin/"],
            &[("ffmpeg-9.1-essentials_build/bin/ffmpeg.exe", "stub")],
        );
        extract_zip(std::io::Cursor::new(zip), &out, 8 * 1024 * 1024, 1024)
            .expect("带目录条目的压缩包必须能解开");
        assert!(out
            .join("ffmpeg-9.1-essentials_build")
            .join("bin")
            .join("ffmpeg.exe")
            .is_file());
        // 越界条目仍然要拒，且这次是**文件**条目，不能被尾斜杠宽容放过去。
        let evil = zip_bytes_with_dirs(&["demo/"], &[("demo/../../evil.txt", "x")]);
        assert!(
            extract_zip(std::io::Cursor::new(evil), &out, 8 * 1024 * 1024, 1024).is_err(),
            "越界条目必须照旧被拒"
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn good_manifest(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"Demo","description":"d","keywords":["demo"],"icon":"x","version":"1.0.0","entry":"index.js"}}"#
        )
    }

    #[test]
    fn index_skips_bad_entries_and_keeps_the_first_duplicate() {
        let text = r#"[
            {"id":"ok","name":"A","url":"https://example.com/a.zip"},
            {"id":"bad id","name":"B","url":"https://example.com/b.zip"},
            {"id":"plain","name":"C","url":"http://example.com/c.zip"},
            {"id":"noname","name":"  ","url":"https://example.com/d.zip"},
            {"id":"ok","name":"A2","url":"https://example.com/a2.zip"},
            {"id":"hashbad","name":"E","url":"https://example.com/e.zip","sha256":"abc"}
        ]"#;
        let list = parse_index(text).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "A");
        assert!(parse_index("{not json").is_err());
    }

    #[test]
    fn download_url_validation_rejects_percent_encoded_ip_literals() {
        assert!(
            validate_public_https_url("https://%31%32%37.0.0.1/package.zip").is_err(),
            "URL parsers normalize percent-encoded IP octets to loopback"
        );
        assert!(
            validate_public_https_url("https://localhost./package.zip").is_err(),
            "a trailing DNS root dot must not bypass the localhost check"
        );
        assert!(
            validate_public_https_url("https://mirror.example.local./package.zip").is_err(),
            "a trailing DNS root dot must not bypass private-suffix checks"
        );
    }

    #[test]
    fn manifest_rejects_unsafe_ids_and_entries() {
        assert!(parse_manifest(&good_manifest("demo")).is_ok());
        for bad in ["../evil", ".hidden", "UP", "a b"] {
            assert!(
                parse_manifest(&good_manifest(bad)).is_err(),
                "id 应被拒：{bad}"
            );
        }
        let bad_entry = good_manifest("demo").replace("index.js", "../evil.js");
        assert!(parse_manifest(&bad_entry).is_err());
        let not_js = good_manifest("demo").replace("index.js", "index.html");
        assert!(parse_manifest(&not_js).is_err());
    }

    #[test]
    fn dev_toolchain_dest_must_be_below_toolchain_root() {
        let profile = |dest: &str| {
            format!(
                r#"{{"id":"demo","entry":"index.js","dev":{{"toolchains":[{{
                    "id":"node","url":"https://example.com/node.zip",
                    "sha256":"{}","kind":"archive","dest":"{dest}",
                    "binDir":".toolchain/node/bin"
                }}]}}}}"#,
                "a".repeat(64)
            )
        };
        assert!(parse_manifest(&profile(".toolchain/node")).is_ok());
        let error = parse_manifest(&profile(".toolchain")).expect_err(
            "dest 等于工具链根目录时会与 staging / 下载文件冲突",
        );
        assert!(error.contains("必须在 .toolchain"), "{error}");
    }

    #[test]
    fn sidecar_requires_process_spawn_and_stays_inside_the_plugin() {
        // 与 v1 同口径：sidecar 必须与 process.spawn 同时出现。
        let without_perm = r#"{"id":"demo","entry":"index.js",
            "sidecar":{"command":"bin/demo.exe"}}"#;
        let err = parse_manifest(without_perm).expect_err("缺 process.spawn 应拒");
        assert!(err.contains("process.spawn"), "{err}");

        let ok = r#"{"id":"demo","entry":"index.js","permissions":["process.spawn"],
            "sidecar":{"command":"bin/demo.exe","args":["--x"],"transport":"stdio",
                       "restart":"on-failure","readyTimeoutSec":15,
                       "memoryLimitMiB":512,"processLimit":4,
                       "allowLocalPorts":[11434]}}"#;
        let m = parse_manifest(ok).expect("合法 sidecar");
        let spec = m.sidecar.expect("sidecar");
        assert_eq!(spec.ready_timeout_sec, 15);
        assert_eq!(spec.memory_limit_mib, 512);
        assert_eq!(spec.allow_local_ports, vec![11434]);

        // 越界 / 坏枚举 / 坏端口，一律拒绝整包。
        for bad in [
            r#""sidecar":{"command":"../demo.exe"}"#,
            r#""sidecar":{"command":"bin/demo.exe","transport":"udp"}"#,
            r#""sidecar":{"command":"bin/demo.exe","restart":"always"}"#,
            r#""sidecar":{"command":"bin/demo.exe","readyTimeoutSec":0}"#,
            r#""sidecar":{"command":"bin/demo.exe","memoryLimitMiB":8}"#,
            r#""sidecar":{"command":"bin/demo.exe","allowLocalPorts":[0]}"#,
            r#""sidecar":{"command":"bin/demo.exe","sha256":"abc"}"#,
            r#""sidecar":{"command":"bin/demo.exe","cwd":"../x"}"#,
        ] {
            let text = format!(
                r#"{{"id":"demo","entry":"index.js","permissions":["process.spawn"],{bad}}}"#
            );
            assert!(parse_manifest(&text).is_err(), "应被拒：{bad}");
        }
    }

    #[test]
    fn local_model_manifest_from_the_market_still_parses() {
        // 真清单形状（`app/plugin-dist/local-model/lunac-plugin.json` 的 sidecar 段）。
        let text = r#"{"id":"local-model","entry":"index.js","permissions":["process.spawn"],
            "sidecar":{"processLimit":8,"memoryLimitMiB":8192,"autostart":false,
                       "command":"bin/llama-server.exe","transport":"http","port":8090,
                       "readyTimeoutSec":180,
                       "args":["-m","models/x.gguf","--port","8090"]}}"#;
        let m = parse_manifest(text).expect("市场清单应可解析");
        let spec = m.sidecar.expect("sidecar");
        assert_eq!(spec.command, "bin/llama-server.exe");
        assert_eq!(spec.port, 8090);
        assert_eq!(spec.ready_timeout_sec, 180);
        assert_eq!(spec.process_limit, 8);
    }

    #[test]
    fn resolve_plugin_dir_prefers_exact_dir_then_scans_ids() {
        let root = tmp_root("resolve");
        // 目录名 == id。
        fs::create_dir_all(root.join("alpha")).unwrap();
        fs::write(root.join("alpha").join(MANIFEST_FILE), good_manifest("alpha")).unwrap();
        // 目录名 ≠ id（手工拷贝 / 旧版本）。
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("folder").join(MANIFEST_FILE), good_manifest("beta")).unwrap();
        assert_eq!(
            resolve_plugin_dir(&root, "alpha").map(|p| p.file_name().unwrap().to_string_lossy().to_string()),
            Some("alpha".to_string())
        );
        assert_eq!(
            resolve_plugin_dir(&root, "beta").map(|p| p.file_name().unwrap().to_string_lossy().to_string()),
            Some("folder".to_string())
        );
        assert!(resolve_plugin_dir(&root, "missing").is_none());
        // 非法 id 不扫盘。
        assert!(resolve_plugin_dir(&root, "../alpha").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dependencies_only_accept_file_urls_and_stay_inside_the_plugin() {
        let with_dep = |dep: &str| {
            format!(r#"{{"id":"demo","entry":"index.js","dependencies":[{dep}]}}"#)
        };
        assert!(parse_manifest(&with_dep(
            r#"{"url":"https://example.com/x.exe","dest":"bin/x.exe"}"#
        ))
        .is_ok());
        for bad in [
            r#"{"url":"http://example.com/x.exe","dest":"bin/x.exe"}"#,
            r#"{"url":"https://example.com/x.exe","dest":"../x.exe"}"#,
            r#"{"url":"https://example.com/x.exe","sha256":"abc"}"#,
            r#"{"type":"weird","url":"https://example.com/x"}"#,
        ] {
            assert!(
                parse_manifest(&with_dep(bad)).is_err(),
                "依赖应被拒：{bad}"
            );
        }
    }

    #[test]
    fn safe_join_rejects_traversal() {
        let root = Path::new("C:/plugins/demo");
        assert!(safe_join(root, "index.js").is_some());
        assert!(safe_join(root, "bin/x.exe").is_some());
        for bad in ["../x", "a/../../b", "/abs", "C:/x", "a//b", "a/ "] {
            assert!(safe_join(root, bad).is_none(), "应被拒：{bad}");
        }
    }

    /// zip 的目录条目以 `/` 结尾（`ffmpeg-9.1-essentials_build/`）。
    /// 旧实现把它当空段判越界，导致整个 ffmpeg 压缩包回滚 —— CMD-132 回归。
    #[test]
    fn safe_join_accepts_directory_entries_with_one_trailing_slash() {
        let root = Path::new("C:/plugins/demo");
        assert_eq!(
            safe_join(root, "ffmpeg-9.1-essentials_build/"),
            Some(root.join("ffmpeg-9.1-essentials_build"))
        );
        assert_eq!(
            safe_join(root, "ffmpeg-9.1-essentials_build/bin/"),
            Some(root.join("ffmpeg-9.1-essentials_build").join("bin"))
        );
        // 反斜杠形式的目录条目同样认。
        assert_eq!(
            safe_join(root, "a\\b\\"),
            Some(root.join("a").join("b"))
        );
        // 剥掉一个结尾斜杠后仍是空 / 仍带空段 / 仍是 `..` 的，一律照旧拒绝。
        for bad in ["/", "", "//", "a//", "../", "a/../", "C:/x/"] {
            assert!(safe_join(root, bad).is_none(), "应被拒：{bad}");
        }
    }

    #[test]
    fn install_extracts_to_modules_and_upgrade_keeps_only_the_new_one() {
        let root = tmp_root("install");
        let zip = zip_bytes(&[
            ("demo/lunac-plugin.json", &good_manifest("demo")),
            ("demo/index.js", "export default {}"),
        ]);
        let id = install_from_bytes(&zip, &root).unwrap();
        assert_eq!(id, "demo");
        assert!(root.join("demo").join("index.js").is_file());
        // 升级：同名 id 覆盖，旧内容不保留
        let zip2 = zip_bytes(&[
            ("demo/lunac-plugin.json", &good_manifest("demo")),
            ("demo/index.js", "export default {v:2}"),
            ("demo/new.txt", "n"),
        ]);
        assert_eq!(install_from_bytes(&zip2, &root).unwrap(), "demo");
        let body = fs::read_to_string(root.join("demo").join("index.js")).unwrap();
        assert!(body.contains("v:2"));
        // 坏包：缺入口 / 越界路径都拒装，且不留 staging
        let bad = zip_bytes(&[("demo/lunac-plugin.json", &good_manifest("demo"))]);
        assert!(install_from_bytes(&bad, &root).is_err());
        let evil = zip_bytes(&[
            ("demo/lunac-plugin.json", &good_manifest("demo")),
            ("demo/index.js", "x"),
            ("../evil.txt", "x"),
        ]);
        assert!(install_from_bytes(&evil, &root).is_err());
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "不应留下 staging：{leftovers:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_and_uninstall_report_broken_packages_honestly() {
        let root = tmp_root("list");
        let ok = zip_bytes(&[
            ("good/lunac-plugin.json", &good_manifest("good")),
            ("good/index.js", "x"),
        ]);
        install_from_bytes(&ok, &root).unwrap();
        fs::create_dir_all(root.join("broken")).unwrap();
        fs::write(root.join("broken").join(MANIFEST_FILE), "{oops").unwrap();

        let list = list_installed(&root);
        assert_eq!(list.len(), 2);
        let good = list.iter().find(|p| p.id == "good").unwrap();
        assert!(good.valid && good.error.is_empty());
        let broken = list.iter().find(|p| p.id == "broken").unwrap();
        assert!(!broken.valid && !broken.error.is_empty());

        assert!(uninstall("good", &root).is_ok());
        assert!(!root.join("good").exists());
        assert!(uninstall("good", &root).is_err());
        assert!(uninstall("../evil", &root).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sha256_check_rejects_mismatch_and_bad_format() {
        let data = b"hello";
        assert!(matches!(verify_package_sha256(data, ""), Ok(false)));
        let good = hex_sha256(data);
        assert!(matches!(verify_package_sha256(data, &good), Ok(true)));
        assert!(verify_package_sha256(data, &"0".repeat(64)).is_err());
        assert!(verify_package_sha256(data, "abc").is_err());
    }

    // ── 安装管线（续传 / 暂停 / 单飞闸 / 依赖形态）──────────────────────

    #[test]
    fn part_path_is_stable_per_url_and_manifest_hash() {
        let dir = Path::new("C:/x/cache/downloads");
        let a = part_path_for(dir, "https://e.com/p.zip", "AA".repeat(32).as_str());
        let b = part_path_for(dir, "https://e.com/p.zip", "aa".repeat(32).as_str());
        // sha256 大小写不敏感：同一份清单不该产生两个断点。
        assert_eq!(a, b);
        // 换 url 或换哈希（作者发新版本）⇒ 断点必须换名，旧断点不能续到新文件上。
        assert_ne!(a, part_path_for(dir, "https://e.com/q.zip", ""));
        assert_ne!(a, part_path_for(dir, "https://e.com/p.zip", ""));
        assert!(a.to_string_lossy().ends_with(".part"));
        // 名字只有 16 位十六进制 + `.part`（目录里还要放 `.part.json`）。
        let name = a.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(name.len(), 16 + ".part".len());
    }

    #[test]
    fn part_meta_roundtrip_tolerates_older_files() {
        let root = tmp_root("partmeta");
        let part = root.join("x.part");
        let meta = PartMeta {
            url: "https://e.com/p.zip".into(),
            id: "demo".into(),
            etag: "\"abc\"".into(),
            total: 100,
            offset: 40,
            sha256: "f".repeat(64),
        };
        write_part_meta(&part_meta_path(&part), &meta);
        let back = read_part_meta(&part_meta_path(&part)).expect("应能读回");
        assert_eq!(back.url, meta.url);
        assert_eq!(back.offset, 40);
        assert_eq!(back.total, 100);
        // 老文件（缺字段）也要能读 —— 否则升级后旧断点会让整个下载直接报错。
        fs::write(part_meta_path(&part), r#"{"url":"https://e.com/old"}"#).unwrap();
        let old = read_part_meta(&part_meta_path(&part)).expect("缺字段应可读");
        assert_eq!(old.offset, 0);
        assert_eq!(old.total, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resumed_part_checkpoints_keep_the_etag_from_the_response() {
        let root = tmp_root("part-etag");
        let part = root.join("x.part");
        let mut meta = PartMeta {
            url: "https://e.com/p.zip".into(),
            id: "demo".into(),
            etag: "\"version-2\"".into(),
            total: 100,
            offset: 0,
            sha256: String::new(),
        };

        // This is the same checkpoint path used after pausing and after a short
        // read. Updating the byte offset must not replace a newly received ETag
        // with the stale/empty ETag from the previous metadata record.
        checkpoint_part(&part, &mut meta, 40);
        let saved = read_part_meta(&part_meta_path(&part)).expect("checkpoint written");
        assert_eq!(saved.offset, 40);
        assert_eq!(saved.etag, "\"version-2\"");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_cache_lives_under_extensions_not_cache() {
        let root = Path::new("C:/Lunac");
        let plugins = root.join("extensions").join("market");
        assert_eq!(exe_root_of(&plugins), root);
        assert_eq!(
            downloads_dir(&plugins),
            root.join("extensions").join("downloads")
        );
        // v1 旧布局也反推到同一个安装根。
        assert_eq!(exe_root_of(&root.join("Modules")), root);
        let downloads = downloads_dir(&plugins);
        assert!(cached_path_for(&downloads, "https://e.com/p.zip", "")
            .to_string_lossy()
            .ends_with(".download"));
    }

    #[test]
    fn completed_downloads_are_cached_and_reused_without_network() {
        let root = tmp_root("cache-download");
        let downloads = downloads_dir(&root);
        fs::create_dir_all(&downloads).unwrap();
        let url = "https://example.com/demo.bin";
        let payload = b"cached payload".to_vec();
        let want = hex_sha256(&payload);
        let cached = cached_path_for(&downloads, url, &want);
        fs::write(&cached, &payload).unwrap();
        write_cache_meta(&cached);

        assert!(cache_valid(&cached, &want));
        // A hit must return immediately; example.com is never contacted here.
        let path = download_to_cache(&downloads, url, MAX_DEP_BYTES, &want).expect("cache hit");
        assert_eq!(path, cached);

        // Wrong content (hash mismatch) invalidates the cache.
        fs::write(&cached, b"tampered").unwrap();
        assert!(!cache_valid(&cached, &want));

        // Size recorded at download time guards dependencies without a sha256.
        fs::write(&cached, &payload).unwrap();
        fs::write(cache_meta_path(&cached), r#"{"total":9999}"#).unwrap();
        assert!(!cache_valid(&cached, &want));

        // Without a sha256, the recorded size is the only guard.
        fs::write(&cached, &payload).unwrap();
        write_cache_meta(&cached);
        assert!(cache_valid(&cached, ""));
        fs::write(&cached, b"").unwrap();
        assert!(!cache_valid(&cached, ""));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_downloads_reports_the_actual_part_length() {
        let root = tmp_root("pending");
        let downloads = downloads_dir(&root);
        fs::create_dir_all(&downloads).unwrap();
        let part = downloads.join("deadbeefdeadbeef.part");
        fs::write(&part, b"0123456789").unwrap();
        // json 里的 offset 是旧值（20），界面必须按 `.part` 的实际长度显示（10）。
        fs::write(
            part_meta_path(&part),
            r#"{"url":"https://e.com/p.zip","id":"demo","total":100,"offset":20}"#,
        )
        .unwrap();
        let list = pending_downloads(&root);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].downloaded, 10);
        assert_eq!(list[0].total, 100);
        assert_eq!(list[0].id, "demo");
        // 只有 json 没有 `.part`（已经被搬走）⇒ 不算断点。
        fs::remove_file(&part).unwrap();
        assert!(pending_downloads(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_gate_is_exclusive_and_released_on_drop() {
        let guard = try_begin_install("测试").expect("第一次应成功");
        assert!(install_busy());
        let err = try_begin_install("测试").expect_err("第二次应被拒");
        assert!(err.contains("已有一次安装在进行"), "{err}");
        drop(guard);
        assert!(!install_busy());
        // 释放后能再占（否则一次失败会永久锁死市场）。
        assert!(try_begin_install("测试").is_ok());
    }

    #[test]
    fn install_state_tracks_pause_and_finish() {
        begin_install_state("deps", "demo", "https://e.com/x.bin", 2, 3);
        let st = install_state();
        assert!(st.active);
        assert_eq!(st.kind, "deps");
        assert_eq!(st.id, "demo");
        assert_eq!(st.index, 2);
        assert_eq!(st.count, 3);
        set_install_paused(true);
        assert!(install_state().paused);
        finish_install_state();
        let done = install_state();
        assert!(!done.active && !done.paused && !done.resumable);
        // 收尾后暂停标志也要清掉，否则下一次安装一开始就停住。
        assert!(!INSTALL_PAUSED.load(Ordering::Relaxed));
    }

    #[test]
    fn archive_dependencies_detect_format_by_magic_and_reject_others() {
        let zip = zip_bytes(&[("a.txt", "x")]);
        assert_eq!(detect_archive_format(&zip), Ok(ArchiveFormat::Zip));
        let sevenz_magic = [0x37u8, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, 0, 0];
        assert_eq!(
            detect_archive_format(&sevenz_magic),
            Ok(ArchiveFormat::SevenZ)
        );
        // 扩展名是 `.zip` 但内容不是 ⇒ 按内容判，拒。
        assert!(detect_archive_format(b"not an archive").is_err());
    }

    #[test]
    fn archive_extraction_flattens_a_single_top_level_folder() {
        let root = tmp_root("archive");
        let bytes = zip_bytes(&[("pkg-v1/bin/engine.exe", "MZ"), ("pkg-v1/models/a.bin", "x")]);
        let archive = root.join("pkg.zip");
        fs::write(&archive, &bytes).unwrap();
        let staging = root.join("staging");
        // Bug 9：解压入口现在吃**磁盘路径**（流式），不再把整包读进内存。
        extract_archive(&archive, ArchiveFormat::Zip, &staging).unwrap();
        let flat = flatten_single_top_dir(&staging);
        assert_eq!(flat, staging.join("pkg-v1"));
        assert!(flat.join("bin").join("engine.exe").is_file());
        // 有多个子目录（或带散文件）时不摊平 —— 摊平会丢东西。
        fs::write(staging.join("readme.txt"), "x").unwrap();
        assert_eq!(flatten_single_top_dir(&staging), staging);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_dependency_kinds_are_rejected_before_any_io() {
        let root = tmp_root("depkind");
        let deps = vec![PluginDependency {
            kind: "tar".into(),
            url: "https://e.com/x.tar".into(),
            ..Default::default()
        }];
        let err = install_dependencies(&root, "demo", &deps, &downloads_dir(&root))
            .expect_err("未知类型应拒");
        assert!(err.contains("不认识的依赖类型"), "{err}");
        // 依赖为空 ⇒ 直接成功（不发起任何下载，也不改全局安装状态）。
        assert!(install_dependencies(&root, "demo", &[], &downloads_dir(&root)).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    /// CMD-023（P0-3）：npm 包名 / 版本是 `npm install` 的位置参数，先按 npm 规则卡住。
    #[test]
    fn npm_package_and_version_are_validated_before_running_npm() {
        for ok in ["left-pad", "lodash.get", "@scope/pkg", "a_b", "x1"] {
            assert!(is_safe_npm_package(ok), "应当放行：{ok}");
        }
        for bad in [
            "--registry=http://evil", // 选项注入
            "-g",                     // 短选项
            "OnlyUpper",              // npm 只接受小写
            "a b",                    // 空格
            "a/b",                    // 没 scope 的斜杠
            "@scope",                 // 有 scope 没名字
            "@scope/",                // 名字为空
            ".hidden",                // 不能以 . 开头
            "_private",               // 不能以 _ 开头
            "pkg\u{0}x",              // NUL
            "路径",                    // 非 ASCII
            "",                       // 空
        ] {
            assert!(!is_safe_npm_package(bad), "应当拒绝：{bad:?}");
        }
        // 长度上限 214（npm 官方规则）。
        assert!(is_safe_npm_package(&"a".repeat(214)));
        assert!(!is_safe_npm_package(&"a".repeat(215)));

        // 版本 / dist-tag：只留 `[A-Za-z0-9._+-]`（空格与 `:` 是位置参数的另一条裂缝）。
        for ok in ["1.2.3", "2.0.0-beta.1", "latest", "next", "1.0.0+build.7"] {
            assert!(is_safe_npm_version(ok), "应当放行：{ok}");
        }
        for bad in [
            "",
            "--force",
            "--eval",
            "git+ssh://e/x",
            "file:../x",
            "foo & calc",
            "1.0.0; rm -rf /",
            "1 2",
            "a\nb",
            "^1.0.0",
            ">=1 <2",
        ] {
            assert!(!is_safe_npm_version(bad), "应当拒绝：{bad:?}");
        }

        // 依赖条目走同一条校验：注入式包名在任何 IO 之前就被拒。
        let root = tmp_root("npm-spec");
        let evil = vec![PluginDependency {
            kind: "npm".into(),
            package: "--registry=http://evil.example".into(),
            ..Default::default()
        }];
        let err = install_dependencies(&root, "demo", &evil, &downloads_dir(&root))
            .expect_err("注入式包名必须被拒");
        assert!(err.contains("npm 包名不合法"), "{err}");
        // 版本里塞 shell / 协议字符同样被拒。
        let evil_version = vec![PluginDependency {
            kind: "npm".into(),
            package: "left-pad".into(),
            version: "git+ssh://e/x".into(),
            ..Default::default()
        }];
        let err = install_dependencies(&root, "demo", &evil_version, &downloads_dir(&root))
            .expect_err("非法版本号必须被拒");
        assert!(err.contains("npm 版本号不合法"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 安装 npm 依赖的命令行必须带 `--ignore-scripts` 与 `--`（位置参数分界）。
    #[test]
    fn npm_install_command_disables_lifecycle_scripts() {
        let source = include_str!("plugin_market.rs");
        let body = source
            .split("fn install_npm_dependency")
            .nth(1)
            .expect("函数体存在")
            .split("fn uninstall")
            .next()
            .unwrap();
        for needle in ["--ignore-scripts", "\"--\"", "--prefix"] {
            assert!(body.contains(needle), "npm 命令缺了 {needle}");
        }
    }

    // ── CMD-049A：镜像 / 候选地址 / v2 清单 / 启用状态 / 本地安装 ──

    #[test]
    fn candidate_urls_orders_direct_then_mirrors_then_github_fallback() {
        let primary = "https://github.com/o/r/releases/download/v1/p.zip";
        let mirrors = vec!["https://mirror.example.com/p.zip".to_string()];
        let prefixes = vec!["https://gh.example.com/".to_string()];
        let urls = candidate_urls(primary, &mirrors, &prefixes);
        assert_eq!(urls[0], primary, "直连必须排第一");
        assert_eq!(urls[1], "https://mirror.example.com/p.zip");
        let user = urls
            .iter()
            .position(|u| u.starts_with("https://gh.example.com/"))
            .expect("用户前缀要出现");
        let builtin = urls
            .iter()
            .position(|u| u.starts_with("https://gh-proxy.com/"))
            .expect("内置前缀要出现");
        assert!(user < builtin, "用户前缀必须排在内置前缀之前");
        assert_eq!(
            urls.len(),
            urls.iter().collect::<std::collections::BTreeSet<_>>().len(),
            "候选地址必须去重"
        );
    }

    #[test]
    fn candidate_urls_keeps_huggingface_direct_first_and_appends_hf_mirror() {
        let primary = "https://huggingface.co/Qwen/Qwen2.5-1.5B/resolve/main/model.safetensors";
        let urls = candidate_urls(primary, &[], &[]);
        assert_eq!(urls[0], primary, "直连 huggingface.co 必须排第 1 位");
        assert_eq!(
            urls.last().map(String::as_str),
            Some("https://hf-mirror.com/Qwen/Qwen2.5-1.5B/resolve/main/model.safetensors"),
            "hf-mirror.com 只能作为末尾回退"
        );
        assert_eq!(urls.len(), 2);
        assert_eq!(
            urls.iter().collect::<std::collections::BTreeSet<_>>().len(),
            urls.len(),
            "候选地址必须去重"
        );
    }

    #[test]
    fn candidate_urls_drops_non_https_and_loopback_lookalikes() {
        let urls = candidate_urls(
            "https://ok.example.com/a.zip",
            &[
                "http://plain.example.com/a.zip".to_string(),
                "https://127.0.0.1/a.zip".to_string(),
                "https://localhost./a.zip".to_string(),
            ],
            &[],
        );
        assert_eq!(urls, vec!["https://ok.example.com/a.zip".to_string()]);
    }

    #[test]
    fn github_fallbacks_build_jsdelivr_for_raw_urls() {
        let raw = "https://raw.githubusercontent.com/LythrumMoon/lunac-plugins/main/index.json";
        let out = github_fallbacks(raw, &[]);
        assert!(out.contains(
            &"https://cdn.jsdelivr.net/gh/LythrumMoon/lunac-plugins@main/index.json".to_string()
        ));
        assert!(out.contains(
            &"https://fastly.jsdelivr.net/gh/LythrumMoon/lunac-plugins@main/index.json".to_string()
        ));
        assert!(
            github_fallbacks("https://example.com/a.zip", &[]).is_empty(),
            "不是 GitHub 地址就别凭空发明镜像"
        );
    }

    #[test]
    fn mirror_downloads_require_sha256() {
        let primary = "https://github.com/o/r/releases/download/v1/p.zip";
        assert!(require_sha_for_mirror(primary, primary, "").is_ok());
        let mirror = "https://gh-proxy.com/https://github.com/o/r/releases/download/v1/p.zip";
        assert!(
            require_sha_for_mirror(primary, mirror, "").is_err(),
            "走镜像没有 sha256 必须拒绝"
        );
        assert!(require_sha_for_mirror(primary, mirror, &"a".repeat(64)).is_ok());
    }

    #[test]
    fn registry_config_roundtrips_and_rejects_bad_input() {
        let root = tmp_root("registry");
        let cfg = get_registry_config(&root);
        assert_eq!(cfg.index_url, INDEX_URL, "缺文件必须回落内置索引");
        assert!(cfg.builtin_prefixes && cfg.jsdelivr_fallback);

        let saved = set_registry_config(
            &root,
            r#"{"indexUrl":"https://my.example.com/index.json","mirrorPrefixes":["https://m.example.com/"],"builtinPrefixes":false,"jsdelivrFallback":true}"#,
        )
        .expect("合法配置必须能落盘");
        assert_eq!(saved.index_url, "https://my.example.com/index.json");
        let reread = get_registry_config(&root);
        assert_eq!(reread.index_url, "https://my.example.com/index.json");
        assert!(!reread.builtin_prefixes);

        assert!(set_registry_config(&root, r#"{"indexUrl":"http://x.example.com/i.json"}"#).is_err());
        assert!(set_registry_config(&root, "not json").is_err());
        assert_eq!(
            get_registry_config(&root).index_url,
            "https://my.example.com/index.json",
            "坏配置不得破坏已有配置"
        );
        assert!(
            set_registry_config(
                &root,
                r#"{"indexUrl":"https://a.example.com/i.json","mirrorPrefixes":["https://m.example.com"]}"#
            )
            .is_err(),
            "前缀必须 https 且以 / 结尾"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn abi2_manifest_parses_all_kinds_and_ui_modes_without_js_entry() {
        for kind in PLUGIN_KINDS {
            for mode in UI_MODES {
                let entry = match mode {
                    "webview-local" => r#""ui":{"mode":"webview-local","entry":"ui/index.html"}"#,
                    "webview-url" => {
                        r#""ui":{"mode":"webview-url","url":"http://127.0.0.1:${PORT}/"}"#
                    }
                    "native-window" => {
                        r#""ui":{"mode":"native-window","command":"bin/app.exe"}"#
                    }
                    _ => r#""ui":{"mode":"none"}"#,
                };
                let text = format!(
                    r#"{{"id":"demo","name":"Demo","version":"2.0.0","abi":2,"kind":"{kind}","entry":"index.html",{entry}}}"#
                );
                let m = parse_manifest(&text)
                    .unwrap_or_else(|e| panic!("kind={kind} mode={mode} 应当通过：{e}"));
                assert_eq!(manifest_abi(&m), 2);
                assert_eq!(ui_mode_of(&m), mode);
                assert_eq!(m.kind.as_deref(), Some(kind));
            }
        }
    }

    #[test]
    fn abi1_still_requires_js_entry_and_rejects_unknown_values() {
        assert!(
            parse_manifest(r#"{"id":"demo","name":"Demo","entry":"index.html"}"#).is_err(),
            "abi 缺省 = 1，必须要求 .js 入口"
        );
        assert!(
            parse_manifest(r#"{"id":"demo","name":"Demo","abi":3,"entry":"index.js"}"#).is_err(),
            "abi 只允许 1 / 2"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"Demo","abi":2,"kind":"kernel-module","entry":"a.html"}"#
            )
            .is_err(),
            "未知 kind 必须拒绝"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"Demo","abi":2,"entry":"a.html","ui":{"mode":"webview-url","url":"http://example.com/${PORT}/"}}"#
            )
            .is_err(),
            "ui.url 必须指向回环"
        );
    }

    #[test]
    fn abi2_rejects_escaping_paths_in_ui_and_ai() {
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"D","abi":2,"entry":"a.html","ui":{"mode":"webview-local","entry":"../secret.html"}}"#
            )
            .is_err(),
            "ui.entry 不得越界"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"D","abi":2,"entry":"a.html","ui":{"mode":"native-window","command":"C:/Windows/system32/cmd.exe"}}"#
            )
            .is_err(),
            "ui.command 必须是包内相对路径"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"D","abi":2,"entry":"a.html","ai":{"skills":["../../evil"]}}"#
            )
            .is_err(),
            "ai.skills 不得越界"
        );
    }

    #[test]
    fn enable_state_persists_and_uninstall_clears_it() {
        let root = tmp_root("enable");
        let plugins = root.join("Modules");
        fs::create_dir_all(&plugins).unwrap();
        let dir = plugins.join("demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MANIFEST_FILE), good_manifest("demo")).unwrap();
        fs::write(dir.join("index.js"), "export default {}").unwrap();

        assert!(is_enabled(&plugins, "demo"), "没记录 = 启用");
        assert!(set_enabled("demo", false, &plugins).is_ok());
        assert!(!is_enabled(&plugins, "demo"), "停用必须落盘");
        assert!(
            launchable_installed(&plugins).iter().all(|p| p.id != "demo"),
            "停用的插件不该在可开窗列表里"
        );
        assert!(set_enabled("demo", true, &plugins).is_ok());
        assert!(is_enabled(&plugins, "demo"));

        assert!(set_enabled("../evil", true, &plugins).is_err());
        assert!(set_enabled("nope", true, &plugins).is_err());

        set_enabled("demo", false, &plugins).unwrap();
        uninstall("demo", &plugins).unwrap();
        assert!(!dir.exists());
        assert!(
            !read_enable_state(&plugins).contains_key("demo"),
            "卸载后不该留下启用记录"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_local_copies_tree_and_validates_manifest() {
        // 与 zip 那条测试共享全局安装闸（`INSTALL_BUSY`）：不串行化时两者并发跑，
        // 会有一个撞上「已有一次安装在进行」而随机失败。
        let _guard = serial();
        let root = tmp_root("install-local");
        let plugins = root.join("Modules");
        fs::create_dir_all(&plugins).unwrap();
        let src = root.join("source-plugin");
        fs::create_dir_all(src.join("ui")).unwrap();
        fs::write(
            src.join(MANIFEST_FILE),
            r#"{"id":"local-demo","name":"Local","abi":2,"kind":"webview","entry":"ui/index.html","ui":{"mode":"webview-local","entry":"ui/index.html"}}"#,
        )
        .unwrap();
        fs::write(src.join("ui").join("index.html"), "<html>hi</html>").unwrap();

        let id = install_local(src.to_string_lossy().as_ref(), &plugins).expect("本地安装应当成功");
        assert_eq!(id, "local-demo");
        assert!(plugins
            .join("local-demo")
            .join("ui")
            .join("index.html")
            .is_file());

        let broken = root.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(
            broken.join(MANIFEST_FILE),
            r#"{"id":"broken","name":"B","abi":2,"entry":"missing.html"}"#,
        )
        .unwrap();
        assert!(install_local(broken.to_string_lossy().as_ref(), &plugins).is_err());
        assert!(!plugins.join("broken").exists(), "失败不得留下目录");

        assert!(install_local("Z:/no/such/dir", &plugins).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_flag_is_reset_by_every_install_entry_point() {
        // Bug 1：旧实现在 `begin_install_state` 里只清暂停、不清取消 ⇒ 用户取消一次之后，
        // 后续**所有**安装都会立刻报「已取消下载」，只能重启应用。三个入口都必须复位。
        let _serial = serial();
        for (label, reset) in [
            (
                "install_from_url",
                reset_cancel_flags as fn(),
            ),
            ("begin_install_state", || {
                begin_install_state("package", "", "https://example.com/p.zip", 0, 0)
            }),
        ] {
            CANCEL_DEP_INSTALL.store(true, Ordering::Relaxed);
            INSTALL_PAUSED.store(true, Ordering::Relaxed);
            assert!(dep_install_cancelled(), "{label}: 前置条件没建立");
            reset();
            assert!(
                !dep_install_cancelled(),
                "{label}: 新安装必须清掉取消标志"
            );
            assert!(!INSTALL_PAUSED.load(Ordering::Relaxed), "{label}: 暂停标志也要清");
        }
        finish_install_state();
    }

    /// 同一进程里操作全局安装状态的测试必须串行（cargo 默认并发跑）。
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn zip_entry_limit_is_a_parameter_not_a_constant() {
        let root = tmp_root("zip-limit");
        let dest = root.join("out");
        let bytes = zip_bytes(&[("a.txt", "a"), ("b.txt", "b")]);
        assert!(
            extract_zip(std::io::Cursor::new(bytes.clone()), &dest, 1024, 1).is_err(),
            "条目数超过 max_entries 必须拒绝（Bug 8：调用方传的是依赖的上限）"
        );
        assert!(extract_zip(std::io::Cursor::new(bytes), &dest, 1024, 10).is_ok());
        assert!(dest.join("a.txt").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_local_accepts_a_zip_file_but_rejects_other_files() {
        let _guard = serial();
        let root = tmp_root("local-zip");
        let plugins = root.join("plugins");
        fs::create_dir_all(&plugins).expect("plugins dir");
        let bytes = zip_bytes(&[
            (MANIFEST_FILE, &good_manifest("localzip")),
            ("index.js", "export default 1;"),
        ]);
        let zip_path = root.join("localzip.zip");
        fs::write(&zip_path, &bytes).expect("write zip");

        let id = install_local(&zip_path.to_string_lossy(), &plugins).expect("install local zip");
        assert_eq!(id, "localzip");
        assert!(
            plugins.join("localzip").join("index.js").is_file(),
            "解压后的文件必须落到 <plugins>/<id>/"
        );
        assert!(plugins.join("localzip").join(MANIFEST_FILE).is_file());

        // 非 zip 的单文件必须被拒绝（不能当成目录，也不能静默解压失败）。
        let text_path = root.join("nope.txt");
        fs::write(&text_path, "hello").expect("write txt");
        let err = install_local(&text_path.to_string_lossy(), &plugins).expect_err("reject txt");
        assert!(err.contains(".zip"), "错误信息要说清只收文件夹或 .zip：{err}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_state_exposes_resumable_and_paused_flags() {
        // Bug 10 的可见面：续传 / 暂停状态必须出现在快照里，否则界面不会显示「继续下载」。
        let snapshot = serde_json::to_value(install_state()).expect("state json");        for field in ["resumable", "paused", "downloaded", "total", "active"] {
            assert!(snapshot.get(field).is_some(), "快照缺字段 {field}");
        }
    }

    #[test]
    fn plugin_id_rule_matches_plugin_kv() {
        // 两处判据必须逐字一致（见 `is_safe_id` 的注释）：否则「市场能装、kv 写不进」
        // 或者反过来，而这套校验同时是路径穿越的第一道门。
        for id in [
            "demo",
            "a.b",
            "plugin_2-name",
            "My_Plugin-2",
            "..",
            ".",
            ".hidden",
            "a..b",
            "",
            "a/b",
            "a\\b",
            "with space",
            "插件",
        ] {
            let market = is_safe_id(id);
            let kv = crate::plugin_kv::check_id_for_test(id).is_ok();
            assert_eq!(market, kv, "id={id:?} 两处判断不一致（market={market} kv={kv}）");
        }
        assert!(
            is_safe_id("a".repeat(64).as_str()),
            "64 字符（MAX_ID_CHARS）应当放行"
        );
        assert!(!is_safe_id("a".repeat(65).as_str()));
    }
}
