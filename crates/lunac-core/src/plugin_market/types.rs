//! 插件市场数据类型：清单 / 索引条目 / 依赖 / 已安装插件与各类常量。

use serde::{Deserialize, Serialize};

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
pub(super) const MAX_ID_CHARS: usize = 64;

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

pub(super) fn default_ready_timeout_sec() -> u64 {
    10
}

/// `sidecar.readyTimeoutSec` 上限（1 小时；够任何本地服务冷启动）。
pub(super) const MAX_SIDECAR_READY_TIMEOUT_SEC: u64 = 3600;
/// `sidecar.env` 条数上限。
pub(super) const MAX_SIDECAR_ENV: usize = 32;
/// `sidecar.allowLocalPorts` 条数上限。
pub(super) const MAX_SIDECAR_ALLOW_PORTS: usize = 16;
/// sidecar 内存上限的合法区间（MiB）：0 = 不限制；非 0 至少 32 MiB，最大 32 GiB。
pub(super) const MIN_SIDECAR_MEMORY_MIB: u32 = 32;
pub(super) const MAX_SIDECAR_MEMORY_MIB: u32 = 32768;
/// sidecar job 内进程数上限（0 = 不限制；非 0 最多 64）。
pub(super) const MAX_SIDECAR_PROCESS_LIMIT: u32 = 64;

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

pub(super) fn default_entry() -> String {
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
    pub(super) fn kind_or_file(&self) -> &str {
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

