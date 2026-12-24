// core-agent/src/tools.rs
// 内置工具：Read / Write / Edit / NotebookEdit / Cmd / PowerShell / Glob / Grep / WebSearch / WebFetch / AskUserQuestion / TodoWrite / RepoMap / CronCreate / CronDelete / CronList
//
// 工具名保持 PascalCase —— 前端 main.ts 对 "Cmd" / "PowerShell" 有专门的
// 命令展示与危险命令分类分支（agentToolArgsDelta / classifyRequest /
// findLastCmdGroup），改名会破坏既有 UI 契约。
//
// **2026-10-05 改名（用户要求）**：原 `Bash` 改名成 `Cmd` —— 它在 Windows 上本来就是
// `cmd /C`（见 `cmd()`），叫 `Bash` 是误导。旧名**不再注册** ⇒ 用户 `hooks.json` 里写
// `"matcher": "Bash"` 的钩子、以及 `--disallowedTools Bash` 都会失效，需改成 `Cmd`。
//
// 权限策略（P1 无审批通道，按启动参数静态裁决；P2 接入 can_use_tool 后
// 改为「先问前端，再执行」）：
//   · --permission-mode plan      → 只读：Write / Edit / Cmd / PowerShell 直接拒绝
//   · 其余档位（默认 acceptEdits）→ 内置工具全开
//   · LUNAC_WORKSPACE_LOCKED=1    → 文件类工具限制在工作区内，越界拒绝
//   · --dangerously-skip-permissions → 忽略工作区锁
//
// 本文件为 Lunac 自研实现，不派生自任何第三方源码。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde_json::{json, Value};

/// 单条工具输出的**内联预算**（字符）：超过就把全文落盘、只内联「头 + 尾 + 路径」。
/// 旧实现是硬截断，超出部分对模型永久消失 —— 见 `apply_budget`。
const SPILL_THRESHOLD: usize = 12_000;
/// `Read` 单条结果的**内联预算**（字符）：与 CMD-084 的 800 行默认窗口对齐。
/// 读大文件 400–800 行约 2–3 万字符，沿用 12k 会在 ~220 行处就落盘截断，模型只能再发
/// 一次带 `offset` 的 Read（白烧一轮）。**只有 `Read` 用这个数**，其它工具仍是
/// `SPILL_THRESHOLD`。
const READ_SPILL_THRESHOLD: usize = 32_000;
/// 预览保留的头部字符数
const INLINE_HEAD_CHARS: usize = 8_000;
/// 预览保留的尾部字符数（构建/报错的结论通常压在末尾，尾部比中部值钱）
const INLINE_TAIL_CHARS: usize = 2_000;
/// 落盘输出的保留天数（与落盘日志同口径）
const KEEP_DAYS: u64 = 7;
/// 落盘正文的字节上限 —— **必须低于 Read / Grep 的 `MAX_TEXT_BYTES`(2MB) 文件门槛**，
/// 否则模型拿不回自己落盘的文件（那两个工具遇到超大文件是直接拒绝/跳过）。
const MAX_SPILL_BYTES: usize = 1_500_000;
/// Read 一次最多返回的行数
const MAX_READ_LINES: usize = 2000;
/// Read **省略 `limit` 时**的默认窗口（CMD-084 P1-3）。
///
/// 200–400 行的小切片会让一个 ~1,200 行的中等文件要读 3–6 次；800 行能把常见的
/// 「整份中等文件」压到 1–2 次读取。`limit` 显式给值时仍以 `MAX_READ_LINES` 为上限，
/// 原有的逐行裁剪（`MAX_LINE_CHARS`）与字节门槛一并保留。
const READ_DEFAULT_LINES: usize = 800;
/// Glob / Grep 的结果条数上限
const MAX_ENTRIES: usize = 200;
/// 文本文件大小上限（超过视为二进制/不适合阅读）
const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
/// 子进程 stdout/stderr 的捕获上限
const MAX_PIPE_BYTES: usize = 512 * 1024;
/// Cmd 默认/最大超时（毫秒）
const CMD_TIMEOUT_MS: u64 = 120_000;
const CMD_MAX_TIMEOUT_MS: u64 = 600_000;

/// **绝不传给 shell / 沙箱子进程**的宿主私有环境变量（CMD-068）。
///
/// `lunac.exe` 把它们注入 `agent.exe`（AI 配置路径、宿主 token、搜索 key、模型端点），
/// 子代理（同样是 `agent.exe`）**合法地**需要它们，但 `Cmd` / `PowerShell` / `SandboxExec`
/// 起的是用户的命令 —— 它们一旦继承 `LUNAC_AI_CONFIG`，随便一个旧测试二进制或脚本就能
/// 改写用户**真实**的 `config/ai.json`（症状：退出对话后配置里冒出一个 `sk-new`）。
/// 所以只在 shell / 沙箱这两条执行路径上剥掉，`Agent` 子代理那条路一个字都不动。
pub(crate) const SHELL_STRIPPED_ENV_VARS: &[&str] = &[
    "LUNAC_AI_CONFIG",
    "LUNAC_AGENT_TOKEN",
    "LUNAC_SEARCH_KEY",
    "LUNAC_AGENT_BASE_URL",
    "LUNAC_AGENT_MODEL",
    "LUNAC_AGENT_EXTRA_HEADERS",
];

/// 串行化「临时改父进程环境变量」的用例（`tools.rs` 与 `sandbox_win.rs` 共用）。
///
/// 并行测试里两个用例同时 `set_var` / `remove_var` 会互相把对方的前提抹掉，
/// 于是断言「子进程看不到」可能因为变量已被另一个用例删掉而假通过。
#[cfg(test)]
pub(crate) static ENV_TEST_LOCK: Mutex<()> = Mutex::new(());

/// **Read 读到图片时的哨兵**（2026-10-05，用户要求「Read 遇图不要返回乱码」）。
///
/// 形态：`哨兵 + 绝对路径 + '\n' + 人/模型可读的说明`。`read()` 只负责贴这个头；
/// 真正把它换成 `image` 块的是上层 `main.rs` 的 `tool_result_block`（同一份常量，
/// 两处**共用这个 `pub const`**，不许各写一份字面量 —— 那是典型的必然漂移）。
pub const IMAGE_SENTINEL: &str = "[[lunac-image]]\n";

/// **纯文本模型的图片识别修复**（Batch 2-1）：当前模型能不能「直接看图」。
///
/// 为什么必须知道这件事：`read()` 遇到图片时以前**无条件**回一句
/// `The picture itself is attached to this tool result as an image block — look at it directly`。
/// 但 `deepseek-*` / `o1-mini` / `qwen2.5-coder*` 这类纯文本端点会**直接丢掉**
/// `tool_result` 里的 `image` block：模型既看不到图，又被告知「已经看见了」，
/// 于是永远不会去调 `OcrImage`，只能靠猜 —— 这是真实报障的根因。
///
/// 判据（纯函数，便于单测）：
///   · 已知视觉模型（`claude-3*` / `claude-4*` / `gpt-4o*` / `gpt-4.1*` / `gpt-5*` /
///     `gemini-*` / `qwen-vl*` / `glm-4v*` …）⇒ `true`；
///   · 明确纯文本模型（`deepseek-*` / `o1-mini` / `qwen2.5-coder*`）⇒ `false`；
///   · 其余未知名字 ⇒ `true`（**保守取旧行为**：不因为猜错模型名而砍掉视觉模型的能力）。
///
/// 显式覆盖走 [`model_supports_vision_with_env`]（`LUNAC_MODEL_VISION=1|0`）。
pub fn model_supports_vision(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    // 供应商前缀（`openai/gpt-4o`、`anthropic.claude-3-5`）不该影响判定：只看末段。
    let base = lower.rsplit(['/', ':']).next().unwrap_or(&lower).trim().to_string();
    if base.is_empty() {
        return true;
    }
    // ① 明确不支持图的纯文本家族（先判：`deepseek-*` 里没有被列进视觉表的变体）。
    for prefix in ["deepseek-", "qwen2.5-coder", "qwen3-coder", "o1-mini", "o3-mini"] {
        if base.starts_with(prefix) {
            return false;
        }
    }
    // ② 已知视觉家族。
    for prefix in [
        "claude-3", "claude-4", "claude-sonnet-4", "claude-opus-4", "claude-haiku-4",
        "gpt-4o", "gpt-4.1", "gpt-5", "gemini-", "qwen-vl", "qwen2-vl", "qwen2.5-vl",
        "qwen3-vl", "glm-4v", "glm-4.1v", "glm-4.5v",
    ] {
        if base.starts_with(prefix) {
            return true;
        }
    }
    // ③ 未知名字：保守沿用旧行为（贴图）。
    true
}

/// [`model_supports_vision`] + `LUNAC_MODEL_VISION=1|0` 显式覆盖（只有 `1` / `0` 生效，
/// 其它值一律忽略 —— 笔误不能悄悄改掉视觉能力判定）。
pub fn model_supports_vision_with_env(model: &str, override_value: Option<&str>) -> bool {
    match override_value.map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => model_supports_vision(model),
    }
}

/// 当前生效的模型是否支持直接看图（`LUNAC_MODEL_VISION` 覆盖 + `LUNAC_AGENT_MODEL`）。
fn current_model_supports_vision() -> bool {
    let override_value = std::env::var("LUNAC_MODEL_VISION").ok();
    let model = std::env::var("LUNAC_AGENT_MODEL").unwrap_or_default();
    model_supports_vision_with_env(&model, override_value.as_deref())
}

/// 当前模型名（只用于给模型看的那句提示文案；未配置 ⇒ `unknown`）。
fn current_model_name() -> String {
    let model = std::env::var("LUNAC_AGENT_MODEL").unwrap_or_default();
    let model = model.trim();
    if model.is_empty() { "unknown".to_string() } else { model.to_string() }
}

/// **子进程退出之后**，再等读线程把管道读干（EOF）的宽限期（2026-10-03）。
///
/// 正常情况下子进程一退出、写端就关了，EOF 立刻到、读线程几毫秒内结束。但如果命令里
/// **detached 启动了一个常驻进程**（ComfyUI / 后台服务），那个进程会继承写端 ⇒ EOF 永不
/// 到来。此时**绝不能无限等**：宽限期一到就按「转后台」移交（见 `run_shell` 末段与
/// `join_within`）。3 秒足够把 OS 管道缓冲里剩下的那点输出读完。
pub const OUTPUT_JOIN_GRACE: Duration = Duration::from_secs(3);
/// Glob 递归深度上限
const MAX_DEPTH: usize = 12;
/// WebFetch：单次抓取的响应体积上限、超时、重定向上限、URL 长度上限
const FETCH_MAX_BYTES: u64 = 10 * 1024 * 1024;
const FETCH_TIMEOUT_SECS: u64 = 60;
const FETCH_MAX_REDIRECTS: usize = 10;
const MAX_URL_CHARS: usize = 2000;
/// WebFetch 的 UA —— 明确标识自己是 Lunac，不冒充其它客户端
const FETCH_USER_AGENT: &str = concat!("Lunac/", env!("CARGO_PKG_VERSION"));

// ── WebSearch ────────────────────────────────────────────────────
//
// 两级：主源 = 可配置的搜索 API（需 key），兜底 = 抓 Bing / 百度结果页（无需 key）。
//
// 为什么兜底不用 DuckDuckGo：实测本机（国内）连不上 html.duckduckgo.com（15s 超时，
// lite 版同样超时），「不配 key 也能搜」会变成空话；Bing（www / cn 均可达）与百度均通。
const BOCHA_ENDPOINT: &str = "https://api.bochaai.com/v1/web-search";
const TAVILY_ENDPOINT: &str = "https://api.tavily.com/search";
const EXA_ENDPOINT: &str = "https://api.exa.ai/search";
const FIRECRAWL_ENDPOINT: &str = "https://api.firecrawl.dev/v2/search";
/// DeepSeek 官方搜索（2026-11-05）：与模型**同源同 key**，见 `deepseek_search`。
const DEEPSEEK_SEARCH_ENDPOINT: &str = "https://api.deepseek.com/v1/tools/search";
/// DeepSeek `query` 官方限 128 字符（按字符，不是字节）
const DEEPSEEK_QUERY_MAX_CHARS: usize = 128;
const BING_SEARCH_ENDPOINT: &str = "https://www.bing.com/search";
const BAIDU_SEARCH_ENDPOINT: &str = "https://www.baidu.com/s";
/// 抓取类兜底源的最小间隔（秒）—— 官方未公开限流值，社区经验 1 req/s 是安全上限
const SCRAPE_MIN_INTERVAL_SECS: f64 = 1.1;
const SEARCH_TIMEOUT_SECS: u64 = 20;
const SEARCH_MAX_BYTES: u64 = 4 * 1024 * 1024;
const SEARCH_DEFAULT_COUNT: usize = 5;
const SEARCH_MAX_COUNT: usize = 10;
/// 单条摘要的字符上限 —— Exa 的 `text` 会带回整页正文，不截断一条就能吃光预算
const SEARCH_SNIPPET_CHARS: usize = 400;
/// 抓取类兜底源的 UA：Bing / 百度只对浏览器 UA 返回正常结果页（非浏览器 UA 给降级空壳）
const SCRAPE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// 抓取类兜底源共用的 `Accept` —— 用浏览器那一串。**百度会拿它判「是不是浏览器」**：
/// 少一个 `Accept` 就回 1488 字节的验证页（见 `scrape_get` 的注释）。
const SCRAPE_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";

/// 目录遍历时跳过的常见重目录（避免 Glob/Grep 卡在依赖 / 历史备份上）。
/// **2026-10-12 起 `pub(crate)`**：子目录记忆懒加载（`main.rs` 的 `eligible_subdir`）复用这份
/// 忽略名单，不另发明第二张表（同一套约定）。
///
/// E8（2026-12-14）：补进 `backups` / `_attic` / `toolchains` / `.cache`。超大父工作区
/// （如 `D:\cc`）里这四类目录会把旧备份与第三方工具链的源码一起搜出来：既慢（单次实测
/// 11.36s），又用过期文件误导模型。默认遍历一律跳过；用户**显式**把 `path` 指进这些目录
/// 时仍可搜索（见 `glob` / `walk` 的根目录判定）。
pub(crate) const SKIP_DIRS: [&str; 17] = [
    ".git", "node_modules", "target", "dist", "build", "backups", "_attic", "toolchains",
    ".next", ".cache", "__pycache__", "out", ".nuxt", ".venv", "venv", ".idea", ".vscode",
];

/// 记忆作用域（2026-10-13）：主 AI 的**全局**长期记忆 vs **桌宠私有**的成长笔记。
///
/// 由**本轮的来源**决定（前端在 user 消息里带 `source`，见 main.rs 的 `turn_memory_scope`）：
/// 桌宠发起的那一轮读写桌宠私有那一份，其余一轮用全局那一份 —— 宿主侧两份各一个文件
/// （见 `mcp_server::memory_path_for`），互不注入（作用域隔离）。
///
/// 放在 `Ctx` 上而不是单开一个参数：`Ctx` 已被子代理 / 后台复盘 fork **克隆继承**（见其注释），
/// 于是在桌宠轮里派生的复盘 / 子代理**自动写回同一作用域**，不必逐层传参。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemoryScope {
    Global,
    Pet,
}

impl MemoryScope {
    /// 传给宿主桥方法 `lunac/memory_*` 的 `scope` 值（宿主侧 [`MemoryScope::parse`] 认这一对）。
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryScope::Global => "global",
            MemoryScope::Pet => "pet",
        }
    }

    /// 按作用域计数的数组下标（`[bool; 2]` 之类，如复盘「每会话 ≤ 1 次」的 per-scope 标志）。
    ///
    /// 与 `as_str` 同源列出变体：加第三个作用域时两处一起改，别在别处再抄一份映射。
    pub fn index(self) -> usize {
        match self {
            MemoryScope::Global => 0,
            MemoryScope::Pet => 1,
        }
    }
}

/// 工具执行上下文（由 main.rs 依据启动参数构建）。
///
/// `Clone` 是为了后台复盘 fork：它在**另一条线程**上跑（见 main.rs 的 `run_review_fork`），
/// 拿不到主循环那份 `&Ctx`（也不是 `'static` 借用）。克隆一份只含路径与两个布尔量，
/// 代价可忽略 —— 但语义上必须是**同一份工作区视图**，否则 fork 里的读写在另一个边界下。
#[derive(Clone)]
pub struct Ctx {
    /// 进程工作目录 —— src-tauri 用它传「AI 工作区」
    pub cwd: PathBuf,
    /// Batch 24·M1#2：会话级「工具读取序号」——每次真正读文件 +1。
    ///
    /// `ReadCacheEntry::seq` 与它相减就是「这条缓存写入之后又消化了多少次工具读取」，
    /// 超过 [`READ_CACHE_FRESH_TOOL_READS`] 就允许模型重读（原文可能已被滚动折叠折掉）。
    /// 放在 `Ctx` 里而不是全局静态：子代理 / fork 克隆共享同一份 `Arc`，而单测里每个
    /// 上下文各自一份，互不干扰。
    pub read_seq: Arc<Mutex<u64>>,
    /// 可访问目录：`--add-dir` 追加的 + 工具输出落盘目录（见 `prepare_output_dir`）
    pub add_dirs: Vec<PathBuf>,
    /// `--permission-mode plan` → 只读（**启动时定死**的用户档位）
    pub read_only: bool,
    /// 越界拦截开关（工作区已配置时为真）
    pub locked: bool,
    /// **读禁目录**（2026-10-13，桌宠模型目录保护）：落在这些目录之内的**读类**工具
    /// （`Read` / `Glob` / `Grep`）一律拒，**且独立于工作区锁**（未配工作区也拦）；**写类不受影响**。
    ///
    /// 来源 = 宿主注入的 `LUNAC_DENY_READ_DIRS`（多路径 `;` 分隔、绝对路径；空则不注入），
    /// 启动时经 [`parse_deny_read_dirs`] 解析一次、进程内恒定。判据见 [`guard_read`]。
    ///
    /// ⚠️ **这是策略级路径闸，不是沙箱**（见 `forbidden.md` §禁用 1.1）：拦不住 `Cmd` /
    /// `PowerShell`（刻意不解析 shell 命令行），符号链接 / junction 也能绕过（词法比较不解析链接）。
    pub deny_read_dirs: Vec<PathBuf>,
    /// **有效工作目录的覆盖层**（2026-10-11，`EnterWorktree` / `ExitWorktree`）。
    ///
    /// `cwd` 是**进程级常量**（工作区根，也是系统提示词里那条），
    /// 本字段是**独立的一层覆盖**：`EnterWorktree` 成功后设成 worktree 的绝对路径，
    /// `ExitWorktree` 清回 `None`。**只有三类「寻址」用途读它**（见 [`effective_cwd`]）：
    /// 相对路径从哪解析（[`resolve`]）、shell 在哪个目录跑（[`run_shell`]）、
    /// Glob / Grep 的默认根。**不重建系统提示词**（规则 18 前缀不变量；工具返回文本负责把
    /// 新目录告诉模型）。
    ///
    /// ⚠️ **落点在数据根、不在工作区里**（2026-10-11 改）：worktree 建在
    /// `<exe 根>\temp\worktrees\`（见 [`worktree_root`]），**已不在 `cwd` 之内** —— 故该根
    /// 目录由 main.rs 并进 `Ctx.add_dirs`（与 `output_dir` / `image_dir` 同一机制），否则
    /// `guard` 会把 worktree 内的写直接拒掉。**只放行这一个应用自己的目录**，不放宽
    /// 用户工作区的边界。
    ///
    /// 为什么是 `Arc<Mutex<..>>`：与 `plan_phase` 同 —— `Ctx` 是 `Clone` 且要跨线程
    ///（只读并行批用 `&Ctx`、后台复盘 / 子代理拿克隆），值语义会各持一份。
    pub worktree: Arc<Mutex<Option<PathBuf>>>,
    /// **会话级工作区覆盖**（2026-12-01，`SetWorkspace` 工具）。
    ///
    /// 用户批准模型切换工作区后，这里保存新的绝对路径。与 `cwd`（spawn 时常量）和
    /// `worktree`（临时 git 隔离）是三件事：`effective_cwd` 的优先级是
    /// **worktree > workspace > cwd**，所以进入 worktree 后仍以 worktree 为准；退出
    /// worktree 才回到模型切换后的工作区。`guard` 也读同一份根，保证「切过去之后
    /// 写权限边界跟着走」，不会出现「能解析路径但写不进去」。
    ///
    /// 为什么用 `Arc<Mutex<..>>`：与 `worktree` 完全相同 —— `Ctx` 是 `Clone` 且要跨线程，
    /// 值语义会各持一份；主循环跨提问复用同一份 `Ctx`，所以切换在工作区会话内持续有效。
    pub workspace: Arc<Mutex<Option<PathBuf>>>,
    /// **计划相位**（2026-09-20，原 backlog A7）：模型自己调 `EnterPlanMode` 声明
    /// 「只出计划、不动手」，`ExitPlanMode` 被用户批准后解除。
    ///
    /// 为什么在这里、为什么是 `Arc<AtomicBool>`：
    ///   · 它要和 `read_only` **在同一个地方被同一个判据读到**（见 `write_blocked`），
    ///     否则「哪些工具算写类」这份知识会散到 `main.rs` 的五个调用点上去；
    ///   · `Ctx` 是 `Clone` 且要能跨线程（只读工具并行批用 `&Ctx`、后台复盘 fork 拿
    ///     克隆）⇒ 值语义的 `bool` 会各持一份、`Cell` 会破 `Sync`，只有
    ///     `Arc<AtomicBool>` 既共享状态又满足 `Send + Sync`；
    ///   · 派生出去的子代理 / fork 技能 / 后台复盘**自动继承**计划相位 —— 正是想要的：
    ///     计划相位里它们同样不该写。
    ///
    /// 与 `read_only` 的区别（**两回事，别混**）：`read_only` 是**用户**在设置里选的边界，
    /// 要重启 agent 才变，且只读档下写类工具**永远**被拒；计划相位是**模型自己**的临时承诺，
    /// 进程内即时生效，`ExitPlanMode` 被批准后立刻解除。两者的**拒**共用同一个出口。
    pub plan_phase: Arc<AtomicBool>,
    /// **实时输出回调**（2026-09-30，用户要求「命令卡的输出能边跑边看到」）：
    /// 命令类工具（Cmd / PowerShell）把 stdout / stderr 的分片**边跑边**交给宿主
    /// （宿主逐行转发成 `cli-output`，前端追加到命令卡上）。
    ///
    /// 只有 `run_one_tool` 会为**某一次调用**装上它 —— 闭包里绑死那次调用的
    /// `tool_use_id`（见 main.rs 的 `tool_output_sink`）。其余构造点（单测、后台复盘
    /// fork、子代理）一律保持 `None`，行为与改造前逐字节一致（**不新增任何事件**）。
    ///
    /// 类型必须 `Send + Sync`：drain 是在**独立线程**上读管道的，回调要跨线程持有。
    pub tool_output: Option<ToolOutputSink>,
    /// **本次调用的实时控制块**（2026-10-01，用户要求「命令卡上加后台运行 / 停止」）。
    ///
    /// 只有 `Cmd` / `PowerShell` 会被装上：`run_one_tool` 为每一次调用建一个并登记进
    /// `main::SHELL_CONTROLS`（键 = `tool_use_id`），用户在前端点按钮时由 stdin 上的
    /// `tool_control` 消息按 id 找到它、置位标志；`run_shell` 的**轮询每一拍**都看这两个
    /// 标志 —— 这是运行中的工具**唯一**能被协作式中断的地方。
    ///
    /// 其余构造点（单测 / 子代理 / 后台复盘）一律 `None`，行为与改造前逐字节一致
    /// —— 与 `tool_output` 同一条纪律：**不给它就不新增任何能力**（也顺带防住「子代理
    /// 里的命令被主对话的按钮误杀」这种串台）。
    pub shell_control: Option<Arc<ShellControl>>,
    /// **本轮的记忆作用域**（2026-10-13，见 [`MemoryScope`]）：main.rs 在每个 user 轮开始前
    /// 按「本轮来源」写进这份 `Ctx`；`Remember` 用它决定写全局还是桌宠私有那一份。
    ///
    /// 为什么在 `Ctx` 上：子代理 / 后台复盘 fork 拿的是**克隆**（见本结构体注释）
    /// ⇒ 它们自动继承本轮作用域，桌宠轮里派生的复盘也写桌宠那一份，不必逐层传参。
    /// `Copy` 值语义足够 —— 它是**每轮**的事实，不需要 `Arc` 共享。
    pub memory_scope: MemoryScope,
    /// **fork 技能的记忆命名空间**（§待办 3-28.10 ①，2026-11-19）：`Some(key)` = 这个
    /// `Ctx` 属于「某个技能的 fork 子代理」，`Remember` 写 `<key>` 的私有记忆
    /// （`lunac/memory_write` 带 `scope=skill&skill=<key>`）。
    ///
    /// · 主循环恒为 `None`（行为与改造前逐字节一致）；
    /// · 只有 `run_forked_skill` 在宿主开关 `LUNAC_SKILL_MEMORY=on` 时克隆一份并置位；
    /// · 与 `memory_scope` 共用同一个决策点：**技能级**优先于**全局 / 桌宠**
    ///   （技能 fork 里写全局会污染主对话每轮都注入的那一份）。
    pub skill_scope: Option<String>,
    /// **重复 Read 的未变更短路缓存**（BE-1 P1-5）。
    ///
    /// 键 = `(canonical_path, offset, limit)`，值 = 上次读取时文件的
    /// `(mtime_nanos, len)` 与返回行数。同一个窗口第二次读、且文件签名没变时，
    /// 只回一条「unchanged since previous Read」短桩，不再把几万字符原文重新灌进上下文
    /// （那会把固定前缀之后的整个 history 再计费一次）。
    ///
    /// 写类工具成功后按路径失效；文件被外部修改时由 `(mtime, len)` 自然失效。
    /// `Arc<Mutex<..>>`：`Ctx` 是 `Clone` 且要跨线程（只读并行批 / 子代理 / 后台复盘），
    /// 值语义会各持一份缓存，起不到「同一会话」的作用。
    pub read_cache: Arc<Mutex<HashMap<ReadCacheKey, ReadCacheEntry>>>,
    /// **会话级文件乐观锁账本**（M9）：每次 `Read` / `ReadSymbol` 记录
    /// `{canonical_path, mtime_ns, size, sha256}`；`Edit` / `Write`（覆盖已存在文件）/
    /// `ApplyPatch` 前比对磁盘当前 sha256，发现外部修改就返回结构化
    /// [`FILE_STALE_CONFLICT`] 而不是覆盖别人的写入。
    ///
    /// 与 `read_cache` 同一条生命周期：同一进程内跨提问复用，子代理 / fork 克隆共享
    /// 同一份 `Arc`（见 `Ctx` 的 `Clone` 说明）。
    pub read_ledger: Arc<Mutex<FileReadLedger>>,
    /// **会话级工作区外目录白名单**（2026-12-24）：用户在审批卡上点
    /// 「本次会话允许该目录」后，把目标路径的根目录（或父目录）记到这里，
    /// 本会话后续对同目录的 Read/Edit/Cmd 直接放行、不再重复弹 R4 卡。
    /// 敏感硬红线仍优先于本名单（先判 `sensitive_hard_redline`）。
    pub session_allowed_roots: Arc<Mutex<Vec<PathBuf>>>,
}

/// `Read` 未变更短桩的缓存键（BE-1 P1-5）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReadCacheKey {
    /// 规范化后的绝对路径（`fs::canonicalize` 失败时退回解析后的路径）。
    pub path: PathBuf,
    /// 1-based 起始行号（与 `Read` 的 `offset` 入参同语义）。
    pub offset: usize,
    /// 本次窗口最多返回的行数（已按 `MAX_READ_LINES` 夹住）。
    pub limit: usize,
}

/// `Read` 未变更短桩的缓存值（BE-1 P1-5；Batch 24·M1#2 加新鲜度窗口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadCacheEntry {
    /// 文件修改时间的纳秒值（拿不到时记 0，仍由 `len` 兜底）。
    pub mtime_nanos: u128,
    /// 文件字节长度。
    pub len: u64,
    /// 上次实际返回给模型的行数（短桩里回显）。
    pub lines: usize,
    /// Batch 24·M1#2：这条缓存写入时的进程级「工具读取序号」。
    ///
    /// 用来判「原文还热不热」：滚动折叠 / 上下文压缩可能已经把那次 Read 的结果从上下文里
    /// 换成了指针，此时再回短桩会逼模型去重跑命令 —— 所以超过
    /// [`READ_CACHE_FRESH_TOOL_READS`] 次工具读取后短桩自动失效，让它安全地重读一次。
    pub seq: u64,
}

/// Batch 24·M1#2：短桩的新鲜度窗口 —— 缓存条目只在最近这么多次「工具读取」内有效。
pub const READ_CACHE_FRESH_TOOL_READS: u64 = 6;

/// 取下一个会话级工具读取序号（每次真正读文件时 +1）。
pub(crate) fn next_read_cache_seq(ctx: &Ctx) -> u64 {
    match ctx.read_seq.lock() {
        Ok(mut n) => {
            *n += 1;
            *n
        }
        Err(_) => 0,
    }
}

/// 当前会话级工具读取序号（只读，用于新鲜度判定）。
pub(crate) fn current_read_cache_seq(ctx: &Ctx) -> u64 {
    ctx.read_seq.lock().map(|n| *n).unwrap_or(0)
}

/// Batch 24·M1#2：这条缓存还「新鲜」吗（写入以来消化的工具读取数不超过窗口）。
pub(crate) fn read_cache_entry_fresh(ctx: &Ctx, entry: &ReadCacheEntry) -> bool {
    current_read_cache_seq(ctx).saturating_sub(entry.seq) <= READ_CACHE_FRESH_TOOL_READS
}

/// 一次读取的文件签名（M9 文件乐观锁）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReadRecord {
    /// 规范化后的绝对路径（`fs::canonicalize` 失败时退回解析后的路径）。
    pub canonical_path: PathBuf,
    /// 读取时的 mtime（纳秒；拿不到记 0）。
    pub mtime_ns: u128,
    /// 读取时的文件字节长度。
    pub size: u64,
    /// 读取时的完整文件 SHA-256。
    pub sha256: String,
}

/// 会话级 `FileReadLedger`：`canonical_path -> 最后一次 Read 签名`。
///
/// **只记录「模型真的看到过」的文件**。写类工具在真正落盘前查这里：
/// 有记录且磁盘 sha 变了 ⇒ `FILE_STALE_CONFLICT`（强制先重读）。
/// 没有记录时默认放行（兼容既有「直接 Edit 新建临时文件」的用例）；
/// 需要「盲写一律拒绝」的宿主可打开 [`strict_unread_writes`]。
#[derive(Debug, Default)]
pub struct FileReadLedger {
    entries: HashMap<PathBuf, FileReadRecord>,
}

impl FileReadLedger {
    /// 取某个规范化路径的记录。
    pub fn get(&self, canonical: &Path) -> Option<&FileReadRecord> {
        self.entries.get(canonical)
    }

    /// 写入 / 覆盖一条记录。
    pub fn record(&mut self, record: FileReadRecord) {
        self.entries.insert(record.canonical_path.clone(), record);
    }

    /// 删除某路径记录（文件被删除 / 写失败回滚时用）。
    pub fn remove(&mut self, canonical: &Path) -> Option<FileReadRecord> {
        self.entries.remove(canonical)
    }
}

/// 结构化工具错误码：磁盘上的文件已被外部进程 / 其他子代理修改。
pub const FILE_STALE_CONFLICT: &str = "FILE_STALE_CONFLICT";
/// 结构化工具错误码：严格模式下目标已存在却从未被 `Read`。
pub const FILE_NOT_READ: &str = "FILE_NOT_READ";

/// 严格「未读文件禁写」开关（M9 可选闸）：
/// `LUNAC_STRICT_UNREAD_WRITE=1` 时，覆盖一个从未 `Read` 过的既有文件会被拒绝。
///
/// 默认关闭：既有单测 / 宿主流程里存在「直接 Edit 一个刚创建的文件」的合法用法，
/// 默认开启会破坏它们；需要「所有写前必须读」的部署可显式打开。
pub fn strict_unread_writes() -> bool {
    std::env::var("LUNAC_STRICT_UNREAD_WRITE")
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// 统一结构化错误信封（M9）：把「为什么失败、下一步调什么工具」编码进协议。
///
/// 返回 JSON 字符串；工具层仍是 `Result<String, String>`，宿主 / 模型都能直接解析。
pub fn tool_error_envelope(
    error_code: &str,
    recoverable: bool,
    hint: &str,
    detail: impl Into<String>,
) -> String {
    serde_json::json!({
        "ok": false,
        "error_code": error_code,
        "recoverable": recoverable,
        "hint": hint,
        "detail": detail.into(),
    })
    .to_string()
}

/// 实时输出回调：`(stream, chunk)`，`stream ∈ {"stdout", "stderr"}`。
pub type ToolOutputSink = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// 「这条命令还能不能被打断」的控制块（2026-10-01）。
///
/// **两个独立 `AtomicBool`，不是一个枚举**：两者由不同的按钮置位、在 `run_shell`
/// 循环的**不同位置**消费，而且「转后台」一旦生效就要把 `Child` 的所有权移走、
/// 「停止」则就地 kill —— 各自独立最好读，也不会出现「谁先谁后」的歧义。
///
/// 置位方只有一处（main.rs 的 `route_tool_control`），消费方只有一处（`run_shell`）；
/// 两个标志都**只置位、不复位** —— 一次调用对应一个控制块，用完即弃。
#[derive(Default)]
pub struct ShellControl {
    /// 这次调用的 `tool_use_id`。**带着它一起走**（而不是让调用方另记一份）：
    /// 转后台之后 `run_shell` 已经不在了，后台线程要拿它去登记「后台命令列表」、
    /// 并在完成时按它找回前端那张卡片。
    pub tool_use_id: String,
    /// 用户点了「后台运行」⇒ `run_shell` 把 `Child` 与两个读线程移交出去、立刻返回
    /// （**不 kill** —— 那正是「后台」的意思）。
    pub background: AtomicBool,
    /// 用户点了「停止」⇒ `run_shell`（或接管后的后台线程）kill 子进程，并如实回一句。
    pub stop: AtomicBool,
    /// **已经移交给后台**（`run_shell` 亲手置位，就在它 `return` 之前）。
    ///
    /// 存在的唯一理由：`run_one_tool` 收尾时要决定**要不要把这条从
    /// `SHELL_CONTROLS` 里注销** —— 跑完 / 被停的必须注销（否则表里留僵尸），
    /// 而转后台的**绝不能**注销（命令还在跑，用户仍要从待办清单里取消它，
    /// 而取消走的就是那张表）。注销它的是后台收尾线程。
    pub handed_off: AtomicBool,
    /// **交互式输入通道**（2026-10-05，用户要求「命令卡改成可键入的 cmd/PowerShell 终端」）：
    /// 子进程的 stdin 写端。只有装了控制块（= 有前端在看着那次调用）时才会是 `Some`
    /// —— 单测 / 子代理 / 后台复盘的子进程 stdin 仍是 `Stdio::null()`，行为逐字节不变。
    ///
    /// 前端在终端里键入的字符经 `tool_control`（`action:"stdin"`）流到这里，由
    /// `write_stdin` 落笔。`Mutex` 是必须的：写方在**主循环线程**（`route_tool_control`），
    /// 而读/移交方在**工具线程**（`run_shell`）—— 两边都要碰它。
    ///
    /// **不做行编辑**：这里只是把字节原样灌进管道，没有 ConPTY，所以方向键 / Tab 补全 /
    /// 退格这类由控制台完成的编辑动作**不会**生效（前端只做本地回显）。这是本轮明确选定的
    /// 边界（用户选「stdin 转发」而非「真 ConPTY」）。
    pub stdin: Mutex<Option<ChildStdin>>,
    /// **回合级取消位**（CMD-053）：`Some` = 本次调用跟着 `TURN_CANCEL` 一起收手。
    ///
    /// 为什么不能只靠 `stop`：`stop` 只有「命令卡上那颗停止键」会置位，而用户按的是
    /// **会话级的暂停**（`pause`）。`stop_foreground_shells()` 会顺手把所有前台控制块
    /// 的 `stop` 也置位，但那条登记发生在 `run_one_tool` 里 —— 与 `TURN_CANCEL` 是
    /// **两份**状态，中间那道注册窗口一旦错开，命令就再也看不见「用户已经停了」。
    /// 拿回合取消位的**共享句柄**直接读，判据只剩一份真相源（`main::turn_cancelled()`）。
    ///
    /// `None`（单测 / 子代理 / 后台复盘）= 行为与改造前逐字节一致。
    pub turn_cancel: Option<Arc<AtomicBool>>,
}

impl ShellControl {
    pub fn new(tool_use_id: &str) -> Self {
        Self { tool_use_id: tool_use_id.to_string(), ..Default::default() }
    }

    /// 这条命令**现在该不该收手**（CMD-053）：把「命令卡停止键」与「回合级暂停」
    /// 合成一个判据，`run_shell` 的每一拍只问这一处。
    ///
    /// 两处都不许漏：`stop` 是单条命令的意图，`turn_cancel` 是整个回合的意图 ——
    /// 后者一旦置位，用户要的是「立刻停」，命令不该等到下一次安全点。
    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
            || self
                .turn_cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
    }

    /// 装上子进程的 stdin 写端（`run_shell` spawn 成功之后立刻调用一次）。
    pub fn set_stdin(&self, w: ChildStdin) {
        if let Ok(mut g) = self.stdin.lock() {
            *g = Some(w);
        }
    }

    /// 把用户键入的字节写给子进程。返回是否真的送达。
    ///
    /// 进程已退出（管道写端已关）时返回 `false` 并**丢掉写端**，避免后续每次按键都撞墙。
    /// 注意：这是**同步写**，若用户粘贴的量超过管道缓冲（Windows 约 64KB）且子进程不读，
    /// 调用方会短暂阻塞 —— 手敲字符的量级不受影响。
    pub fn write_stdin(&self, data: &[u8]) -> bool {
        use std::io::Write;
        if data.is_empty() {
            return false;
        }
        if let Ok(mut g) = self.stdin.lock() {
            if let Some(w) = g.as_mut() {
                if w.write_all(data).is_ok() {
                    let _ = w.flush();
                    return true;
                }
                *g = None;
            }
        }
        false
    }
}

/// 「写类操作现在能不能做」的统一判据（两档共用一个出口，差别只在措辞）。
///
/// 参数 `what` = 工具名（或「派子代理」这类动作名），只用于把拒绝理由说清楚。
/// 返回值 = **拒绝原因**（`None` = 放行）。措辞必须分开，因为**用户该做的动作不同**：
///   · 只读档 → 去设置里把安全档位改成「项目」（要重启 agent）；
///   · 计划相位 → 先出计划、调 `ExitPlanMode` 让用户批准。
/// 说错这一句，模型会去调一个在当前档位下永远不可能成功的动作。
pub fn write_blocked(ctx: &Ctx, what: &str) -> Option<String> {
    if ctx.read_only {
        return Some(format!(
            "{what} is disabled in read-only (plan) mode — the user must switch the security \
             profile to \"project\" in Lunac settings to allow writes."
        ));
    }
    if ctx.plan_phase.load(Ordering::Relaxed) {
        return Some(format!(
            "{what} is disabled while a plan is pending approval. Present the plan with \
             ExitPlanMode and wait for the user to approve it before changing anything."
        ));
    }
    None
}

// ── 工具定义（Anthropic Messages API 的 tools schema）─────────────

/// M2 代码符号工具的总开关（`LUNAC_CODE_SYMBOLS`，默认 **on**）。
///
/// `off` / `0` / `false` / `no` 时 **不注册** `CodeOutline` / `FindSymbol` /
/// `ReadSymbol` 三件工具，便于在同一份二进制上跑干净的 A/B 实验。
/// 其余值（含未设置、空串、拼写错误）一律按 on 处理 —— 与 `ToolProfile` 的
/// fail-open 约定一致：配置写错不应该悄悄把能力藏起来。
pub fn code_symbols_on() -> bool {
    code_symbols_flag(std::env::var("LUNAC_CODE_SYMBOLS").ok().as_deref())
}

fn code_symbols_flag(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("off") | Some("0") | Some("false") | Some("no")
    )
}

/// 内置工具的 schema 表；`disallowed`（来自 `--disallowedTools`）里的
/// 名字不进入请求体 —— 数组更短，也少一轮缓存失效。
pub fn defs(disallowed: &[String]) -> Vec<Value> {
    let mut all = vec![
        json!({
            "name": "Read",
            "description": "Read a UTF-8 text file from the local filesystem. Returns the \
                content with 1-based line numbers. Reads up to 800 lines by default; use \
                offset/limit for larger files.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path" },
                    "offset": { "type": "integer", "description": "First line to return (1-based)" },
                    "limit": { "type": "integer", "description": "Maximum number of lines" }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "Write",
            "description": "Write a file (creates parent directories). Overwrites existing content.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["file_path", "content"]
            }
        }),
        json!({
            "name": "Edit",
            "description": "Replace an exact string in a file. Fails when old_string is missing \
                or appears more than once (set replace_all to replace every occurrence). When \
                making 2+ edits to the same file, prefer a single ApplyPatch call over repeated \
                Edit calls — it validates every hunk before writing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence" }
                },
                "required": ["file_path", "old_string", "new_string"]
            }
        }),
        json!({
            "name": "NotebookEdit",
            "description": "Edit one cell of a Jupyter notebook (.ipynb) in place. Target a \
                cell by cell_id (preferred) or by its 0-based cell_number, then pick edit_mode: \
                replace (default) rewrites that cell's source, insert adds a new cell at that \
                position (cell_type is required; with cell_id the new cell goes right after \
                it), delete removes the cell. Use this instead of Write/Edit for .ipynb — it \
                understands the notebook JSON structure, so the other cells, metadata and \
                nbformat are left untouched. new_source is the COMPLETE new body of the cell \
                (the whole code or markdown), not a fragment.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "notebook_path": { "type": "string", "description": "Absolute or workspace-relative path to the .ipynb file" },
                    "cell_id": { "type": "string", "description": "The target cell's id (preferred). For insert, the new cell is placed right after this cell." },
                    "cell_number": { "type": "integer", "description": "0-based index of the target cell. For insert, the new cell is inserted at this index (a value equal to the cell count appends)." },
                    "new_source": { "type": "string", "description": "The cell's complete new source. Required for replace and insert; ignored for delete." },
                    "cell_type": { "type": "string", "enum": ["code", "markdown"], "description": "Cell type. Required for insert; for replace it switches the cell's type when given." },
                    "edit_mode": { "type": "string", "enum": ["replace", "insert", "delete"], "description": "What to do with the cell (default replace)" }
                },
                "required": ["notebook_path", "new_source"]
            }
        }),
        json!({
            "name": "Cmd",
            "description": "Run a Windows cmd.exe command (cmd /C) in the working directory \
                and return its combined output. Commands run inside the OS sandbox by default \
                (workspace-write, no network); the tool result says which isolation level \
                actually took effect. Long-running commands are killed on timeout. \
                Do NOT pipe into interactive pagers (`| more`, `less`) — output is already \
                captured non-interactively, and a pager will hang until the timeout. \
                On Windows, prefer `npx vitest run --pool=threads` when running vitest tests.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": { "type": "integer", "description": "Timeout in milliseconds (default 120000, max 600000)" },
                    "bypass_sandbox": { "type": "boolean", "description": "Run directly as the user (no OS sandbox). Only for outbound network or out-of-workspace work; ALWAYS requires an explicit approval card." }
                },
                "required": ["command"]
            }
        }),
        json!({
            "name": "PowerShell",
            "description": "Run a PowerShell command (powershell -NoProfile -Command) in the working \
                directory and return its combined output. Commands run inside the OS sandbox by \
                default (workspace-write, no network); the tool result says which isolation level \
                actually took effect. Use this instead of Cmd on Windows when you need cmdlets or \
                .ps1 syntax. Long-running commands are killed on timeout. Do NOT pipe into \
                interactive pagers (`| more`, `less`) — output is already captured \
                non-interactively, and a pager will hang until the timeout. \
                On Windows, prefer `npx vitest run --pool=threads` when running vitest tests.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": { "type": "integer", "description": "Timeout in milliseconds (default 120000, max 600000)" },
                    "bypass_sandbox": { "type": "boolean", "description": "Run directly as the user (no OS sandbox). Only for outbound network or out-of-workspace work; ALWAYS requires an explicit approval card." }
                },
                "required": ["command"]
            }
        }),
        json!({
            "name": "Glob",
            "description": "Find files by glob pattern (** recurses, * does not cross directories). \
                Returns matching file paths.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "e.g. \"**/*.rs\" or \"src/*.ts\"" },
                    "path": { "type": "string", "description": "Base directory (defaults to the working directory)" }
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "Grep",
            "description": "Search file contents with a Rust regular expression. Returns \
                path:line:content for every match.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression" },
                    "path": { "type": "string", "description": "File or directory (defaults to the working directory)" },
                    "glob": { "type": "string", "description": "Only search files matching this pattern, e.g. \"*.ts\"" },
                    "ignore_case": { "type": "boolean" }
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "WebSearch",
            "description": "Search the web and get ranked results (title, URL, snippet). Use \
                this to find pages when you do not know the URL, then WebFetch the promising \
                ones for the full text. Returns a small JSON-free text list; results may be \
                stale or wrong, so cite the URLs you actually used.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query" },
                    "count": { "type": "integer", "description": format!("Number of results, 1-{SEARCH_MAX_COUNT} (default {SEARCH_DEFAULT_COUNT})") }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "WebFetch",
            "description": "Fetch a URL and return its readable text (HTML is converted to \
                plain text, script/style/comments removed). Use this to read documentation or \
                a web page. Only single documents can be fetched — the page is returned in \
                full, so you can answer any question about it yourself.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Absolute http(s) URL to fetch" },
                    "prompt": { "type": "string", "description": "What you want to learn from the page (advisory only — the full text is returned regardless)" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "WebBrowser",
            "description": "Render a URL in a real headless browser (the locally installed \
                Microsoft Edge or Google Chrome) and return the page AFTER its JavaScript has \
                run. Use this instead of WebFetch when a page only shows its content once \
                scripts execute (SPA / infinite scroll shells / JS-gated content), or when \
                WebFetch returns an empty or near-empty body. Read-only with respect to your \
                files (it writes nothing but a throwaway temporary browser profile that is \
                deleted afterwards), but it IS an external network outlet and needs approval. \
                It only opens, waits and dumps the DOM — it cannot click, type or screenshot. \
                It starts a fresh browser per call, so prefer WebFetch for plain documents and \
                raise wait_ms only when the page needs more time. Returns the page title plus \
                readable text (format=\"text\", default) or the raw rendered DOM \
                (format=\"html\"), truncated.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Absolute http(s) URL to render" },
                    "wait_ms": { "type": "integer", "description": "Virtual time budget for scripts/network in milliseconds (default 5000, max 20000)" },
                    "format": { "type": "string", "enum": ["text", "html"], "description": "text = readable text (default), html = raw rendered DOM" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "AskUserQuestion",
            "description": "Ask the user 1-4 multiple-choice questions and wait for the answer. \
                Use it when you are genuinely blocked on a decision only the user can make \
                (ambiguous requirement, a choice between approaches). Do not use it to ask for \
                permission or to confirm an action — just say it in plain text. \
                Before calling it, write one short paragraph in the visible reply covering what \
                you were doing, where you are now, and what needs deciding; the question card \
                alone gives the user no context.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": { "type": "string", "description": "The complete question to ask" },
                                "header": { "type": "string", "description": "Very short label, at most 12 characters" },
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 4,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": { "type": "string", "description": "Concise choice text, 1-5 words" },
                                            "description": { "type": "string", "description": "What this choice means" }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multiSelect": { "type": "boolean", "description": "Allow picking more than one option (default false)" }
                            },
                            "required": ["question", "header", "options"]
                        }
                    },
                    "answers": {
                        "type": "object",
                        "description": "Filled in by Lunac when the user answers — never set this yourself"
                    }
                },
                "required": ["questions"]
            }
        }),
        json!({
            "name": "TodoWrite",
            "description": "Create or update the task list shown to the user. Send the COMPLETE \
                list every time — it replaces the previous one. Keep at most one entry \
                in_progress, and flip an entry to completed the moment it is done. Use it for \
                multi-step work so the user can follow along; skip it for a single trivial step. \
                For work with real ordering, give entries an `id` and list prerequisites in \
                `blocked_by`: the result then reports which entries are Ready vs Blocked, so you \
                never start a step whose prerequisite is still pending (unknown ids, duplicates \
                and dependency cycles are rejected, and an entry with an unfinished prerequisite \
                cannot be marked in_progress).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string", "description": "Imperative form, e.g. \"Run the tests\"" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                                "activeForm": { "type": "string", "description": "Present continuous form, e.g. \"Running the tests\"" },
                                "id": { "type": "string", "description": "Stable short id, unique within this list (e.g. \"build\", \"test\"). Required if another entry references it." },
                                "blocked_by": { "type": "array", "items": { "type": "string" }, "description": "Ids of entries that must be completed before this one can start" }
                            },
                            "required": ["content", "status", "activeForm"]
                        }
                    }
                },
                "required": ["todos"]
            }
        }),
        json!({
            "name": "TaskPhase",
            "description": "Record the user-visible phase of a multi-step task so the desktop UI \
                can render the agreed layout: [small task bar] -> [commands] -> [small summary]. \
                Call state=\"start\" with the exact todo title BEFORE the step's first command, \
                and call state=\"done\" with a 1-2 sentence outcome AFTER the step's commands \
                finish. Never rename a previous phase; never use it for the final answer (the \
                final assistant message is the big summary); skip it for a trivial one-step reply.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "state": { "type": "string", "enum": ["start", "done"] },
                    "title": { "type": "string", "description": "Small task title shown on the bar (required for start)" },
                    "summary": { "type": "string", "description": "1-2 sentence result of this step (required for done)" }
                },
                "required": ["state"]
            }
        }),
        json!({
            "name": "PetControl",
            "description": "Control the on-screen desktop pet avatar (its Live2D model) so it \
                reacts physically while you talk. Use it to trigger one of the user's \
                configured pet hotkeys, play a saved preset motion, or directly set a model \
                parameter / expression. The available names (hotkey key strings, preset names, \
                parameter ids, expression names) are listed in your context when the user is \
                talking to the pet — only use names from that list. The pet's reaction is \
                purely visual: after calling, do NOT mention the tool name, the parameter \
                names or values, or any technical detail in your reply — just keep talking \
                naturally, as if the pet simply moved on its own.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["hotkey", "motion", "param", "expression", "artmeshColor", "chain"],
                        "description": "hotkey = run a configured hotkey by its key string; \
                            motion = play a saved preset motion by name; param = set a model \
                            parameter; expression = switch an expression on or off; \
                            artmeshColor = tint one ArtMesh (a part of the artwork) with a color; \
                            chain = play a saved action chain by name."
                    },
                    "name": {
                        "type": "string",
                        "description": "hotkey: the key string (e.g. \"Ctrl+Numpad1\"). motion: \
                            the preset name. param: the parameter id. expression: the \
                            expression name. artmeshColor: the ArtMesh (drawable) id. chain: \
                            the saved action chain name."
                    },
                    "value": {
                        "type": "number",
                        "description": "param: the value to set. expression: 1 to switch on, \
                            0 to switch off (default 1). artmeshColor: the RGB color packed as \
                            0xRRGGBB (0xFFFFFF = original, no tint). Ignored for hotkey / motion."
                    }
                },
                "required": ["action", "name"]
            }
        }),
        json!({
            "name": "Preview",
            "description": "Show something in the AI preview window (the workspace panel attached \
                to the chat). Call this automatically right after you launch a local desktop GUI \
                application (so the user gets a \"预览: <app>\" tab). Use it to put a file or a URL \
                in front of the user instead of dumping its contents into the reply. The preview \
                pane is an editable workspace with a diff view and an embedded terminal: files \
                opened here can be edited and saved in place, and a workspace tab follows the \
                selected project. Do not pop it open for casual chat; for kind \"file\", call it \
                only when an actual file was produced or the user asked to see one. The preview \
                cannot embed native windows: app tabs are bookmarks to the external window, while \
                file / url tabs render inside the panel.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Tab title. For an app use \"预览: <应用名>\"." },
                    "kind": { "type": "string", "enum": ["app", "file", "url", "workspace"], "description": "app = a launched application (external window); file = a workspace file to render; url = a web page; workspace = focus the workspace tab." },
                    "target": { "type": "string", "description": "For kind \"app\": the executable path (e.g. C:\\Program Files\\App\\app.exe), the process name (e.g. notepad.exe), or a substring of the window title -- it is matched against running windows, so any one of the three forms works. For kind \"file\": a workspace-relative path. For kind \"url\": an absolute http(s) URL. Leave empty for workspace." }
                },
                "required": ["title", "kind"]
            }
        }),
        json!({
            "name": "SessionSearch",
            "description": "Search the user's OWN past chat sessions in this app (a local \
                full-text index over earlier conversations) and return matching messages \
                grouped by session. Use it whenever the user refers to an earlier \
                conversation — \"last time\", \"we discussed that before\", \"上次\", \
                \"之前聊过的\" — because you cannot recall past sessions from memory. \
                Nothing about earlier sessions is shown to you automatically, so this tool \
                is the only way to read what was actually said. The local index is organized \
                as date → conversation → task → operation, so you can narrow by tags / date / \
                session / task and receive only the matched operations. Compaction summaries \
                carry `[T<start>-T<end>]` trace headings; pass `turn_range` to jump back to \
                exactly that slice instead of re-reading everything. Read-only and local: \
                it never touches the network.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keyword or phrase to look for. Chinese substrings work; keep it short and specific."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum matching messages to return (default 10, max 30)"
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional tag filter from the local library index (date → conversation → task → operation). Use tags you saw earlier or words from the current task; entries are matched by tag before full text."
                    },
                    "tag": {
                        "type": "string",
                        "description": "Optional single tag filter (shorthand for a one-item `tags`). Use it when you know exactly which label the earlier work carried."
                    },
                    "turn_range": {
                        "type": "string",
                        "description": "Optional assistant-turn range inside the matched session(s), e.g. \"12-18\" (inclusive) or \"12\" for one turn. Use the [T<start>-T<end>] headings from a compaction trace index to jump straight back to that slice."
                    },
                    "date": {
                        "type": "string",
                        "description": "Optional local date filter, YYYY-MM-DD. Use it when the user remembers when something happened."
                    },
                    "session": {
                        "type": "string",
                        "description": "Optional conversation id or title substring. Use it to stay inside one past conversation."
                    },
                    "task": {
                        "type": "string",
                        "description": "Optional task title / id substring inside that conversation. Each task is one user question."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["chat", "checkpoint", "all"],
                        "description": "Optional search scope: chat = raw conversation operations; checkpoint = episodic compaction checkpoints (long-running plans, instructions and failures archived across compactions); all (default) = both. Recalled checkpoints are refreshed so they stay active instead of decaying to cold."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "MemorySearch",
            "description": "Search the user's OWN long-term memory (a small local file of durable \
                facts: stated preferences, project conventions, environment setup, decisions) and \
                return matching entries with their scope and match score. Use it when the user \
                refers to something you should already know, or when the long-term memory shown \
                in your context may be incomplete (it is only a capped snapshot). Only the \
                entries you search for are returned — nothing is added to your context \
                automatically. Read-only and local: it never writes memory and never touches \
                the network.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keyword or phrase to look for. Chinese substrings work; English is case-insensitive. Multiple space-separated words match ANY of them and rank by how many matched."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["global", "pet", "all"],
                        "description": "Which memory to search: global = the user's long-term memory; pet = the desktop pet's private notes; all (default) = both."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum matching entries to return (default 10, max 30)"
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "SemanticSearch",
            "description": "Search the local semantic index (code chunks + long-term memory) with \
                the desktop daemon's hybrid retrieval: in-RAM int8 vector cosine + Okapi BM25 + \
                RRF, plus typed spreading activation across same-file / calls / defines / imports \
                / memory links. Use it when the user asks a conceptual or Chinese natural-language \
                question whose exact words may not appear in the source (\"where is the audio \
                anti-clipping smoothing done?\" / \"上次怎么修的权限报错\"). Unlike SessionSearch \
                (past conversations) this searches the CURRENT workspace source and `mind.db` \
                memories. Read-only: it only calls the local daemon on 127.0.0.1. If the daemon \
                env vars are missing the tool returns a structured hint instead of guessing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Natural-language or keyword query. Chinese works; synonyms are expanded locally."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum hits to return (default 10, max 50)"
                    },
                    "source": {
                        "type": "string",
                        "enum": ["code", "memory", "image"],
                        "description": "Optional source filter: code = workspace source chunks; memory = mind.db long-term memories; image = workspace image metadata chunks (file name, format, dimensions, sidecar OCR text). Omit to search all."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "Agent",
            "description": "Launch a subagent: an isolated assistant instance with its OWN \
                context window that works on ONE self-contained task using the same tools, \
                then reports back. Use it when a task needs many exploratory tool calls \
                (searching, reading lots of files, comparing options) whose raw output you \
                do NOT want to keep in this conversation — the subagent's intermediate tool \
                output never enters your context, only its final report does. Also useful to \
                investigate something without derailing your current line of work. \
                The subagent cannot see this conversation and cannot ask the user questions, \
                so `prompt` must be completely self-contained. It can read and modify files, \
                so make the task description precise. It cannot launch further subagents. \
                SCALE IT: ONE subagent is the default; a job that needs one search, one file \
                or one answer is cheaper done by yourself, so do not delegate it. When 2 or \
                more INDEPENDENT subtasks exist, emit ALL of their Agent tool calls in the SAME \
                assistant turn (parallel), never serially one-by-one across turns. Dispatch \
                2-3 in the SAME message only when the tasks are truly independent AND each \
                needs many tool calls (never more than 3 in one turn). Keep every wrap-up \
                step — README, manifest / changelog, final summary, self-check conclusion — \
                in YOUR OWN context: a subagent cannot see its siblings' reports, so \
                synthesis delegated to one of them comes back incomplete. \
                Several Agent calls issued in the SAME message run CONCURRENTLY (up to 3 at \
                a time), and reports come back in the order you issued the calls. \
                Set `background: true` only when the task must outlive this turn (a long \
                build / audit) — you then get an acknowledgement immediately and its report \
                is appended to a later turn automatically. Background subagents are visible in \
                the activity panel, can be stopped by the user, and still obey the same round \
                and token budgets.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "Short (3-5 words) label for the task, shown to the user"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "The complete task for the subagent: what to do, which paths or commands to use, and what its report must contain. It sees nothing but this string."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Run this subagent in the BACKGROUND so it keeps working after this turn ends. You get an acknowledgement now and its report is merged into a later turn; the user sees it in the activity panel and can stop it. Default false (report comes back in this turn)."
                    },
                    "skills": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional skill keys (folder names under the skills directory) whose bodies are preloaded into THIS subagent's system prompt, so it starts already knowing the procedure. Costs context in the subagent only — your own prompt is unchanged. Unknown keys fail the call with the list of available keys."
                    },
                    "role": {
                        "type": "string",
                        "enum": crate::subagent_role::ROLE_VALUES,
                        "description": "Optional role that fixes the subagent's tool set and report contract. explore = read-only search (Read/Glob/Grep); coding = implementation (Read/Write/Edit/Cmd/PowerShell); review = review only (read + test commands, no edits); research = external facts (WebSearch/WebFetch/WebBrowser + read); general/omitted = current unrestricted behaviour."
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional short specialist name (2-24 chars), e.g. \"SQL 迁移审计\" / \"前端性能诊断\". A named specialist is remembered for THIS session: call it again with the same name and omit system_prompt / role / allowed_tools to reuse its saved profile automatically (the task card then shows a reuse tag)."
                    },
                    "system_prompt": {
                        "type": "string",
                        "description": "Optional working instructions authored for this specialist (domain focus, checklist, report constraints; max 4000 chars). Appended AFTER the base safety rules and the role contract, so it can never override workspace locks, permissions, or base safety rules."
                    },
                    "allowed_tools": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional narrower tool whitelist for this specialist. Strictly intersected with the resolved role's tool set: it can only remove tools, never add one, and cannot re-enable Agent / bridge / write tools inside a read-only role."
                    }
                },
                "required": ["description", "prompt"]
            }
        }),
        json!({
            "name": "EnterPlanMode",
            "description": "Switch to PLAN MODE for the rest of this task: from now on every \
                write-class tool (Write / Edit / Cmd / PowerShell / Agent / MCP tools) is \
                REFUSED, so you can only read and reason. Use it when the user asks for a \
                plan first (\"先给我计划\", \"don't change anything yet\", \"plan this out\"), \
                or when the task is large enough that agreeing on an approach up front is \
                worth it. While in plan mode: read the code, then present the finished plan \
                with ExitPlanMode — do NOT try to write anything, it will fail.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "One short sentence for the user: why planning first (shown in the UI)"
                    }
                },
                "required": []
            }
        }),
        json!({
            "name": "ExitPlanMode",
            "description": "Present your plan and ask the user to approve it. This is the ONLY \
                way out of plan mode: the user sees the plan in an approval card and either \
                approves it (writes are re-enabled and you execute it task by task) or rejects \
                it (you stay in plan mode — revise the plan and call this again). Pass the \
                COMPLETE plan as `plan`, in markdown, following the plan format: goal / \
                architecture, then bite-sized tasks, each with exact file paths and the exact \
                commands to run.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "The full plan in markdown. Exact file paths and exact commands — no vague wording."
                    }
                },
                "required": ["plan"]
            }
        }),
        json!({
            "name": "ListPeers",
            "description": "List the sibling subagents currently running alongside you in the same \
                parallel batch, as their task id + description. Your own entry is marked `(you)`. \
                Use it to see who else is working, and to get the exact id that SendMessage needs. \
                Only agents launched together in one message are visible; an agent that has already \
                finished is gone from the list. When you are the main agent (not a subagent) this is \
                normally empty.",
            "input_schema": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "SendMessage",
            "description": "Send a short text note to a sibling subagent, addressed by the task id \
                from ListPeers. It is delivered to that agent at the start of its next round and read \
                as a user message. Use it to hand off a finding so a sibling does not redo the same \
                work, or to ask it to narrow its scope. The note must be self-contained — the sibling \
                cannot see your conversation. It fails if the target has already finished (there is \
                no mailbox for a dead agent).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "to": { "type": "string", "description": "Target task id, exactly as ListPeers shows it (e.g. task-2)" },
                    "content": { "type": "string", "description": "The note to deliver. Keep it short and self-contained." }
                },
                "required": ["to", "content"]
            }
        }),
        json!({
            "name": "EnterWorktree",
            "description": "Create a git worktree for the current repository and switch your \
                effective working directory into it, so you can work on an isolated branch \
                without touching the main checkout. The worktree is created under the app's own \
                data root (\"<exe root>\\temp\\worktrees\\<repo>-<name>\", outside your workspace, \
                so it never shows up as an untracked dir in the repo) and gets a NEW branch named \
                <name>. After this call, relative paths and shell commands resolve inside the \
                worktree (absolute paths are unchanged, and the original workspace stays \
                readable). Fails clearly if the workspace is not a git repository, or if you are \
                already inside a worktree (call ExitWorktree first). This tool never forces or \
                deletes anything.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Worktree and branch name (ASCII letters, digits, '-', '_', '/' or '.'; must not contain '..'). The worktree dir becomes \"<exe root>\\temp\\worktrees\\<repo>-<name>\" (repo = the main checkout's directory name)." }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "ExitWorktree",
            "description": "Leave the git worktree you entered with EnterWorktree and switch your \
                effective working directory back to the original workspace root. This is \
                conservative: it does NOT delete the worktree or its branch — they are left on \
                disk for you (or the user) to remove later with \"git worktree remove <path>\". \
                Fails if you are not currently inside a worktree.",
            "input_schema": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "SetWorkspace",
            "description": "Ask the user to switch your effective working directory to another \
                existing folder (its project root). This always requires an approval card. After \
                approval, relative paths, shell commands, Glob/Grep default roots, and the Lunac \
                preview workspace all point at the new folder (the preview pane follows it and is \
                editable, with diff and terminal). Use it only for local project / engineering \
                work, when the current workspace is the wrong one; never for casual chat, \
                creative writing, long-form output or abstract questions. It does not move, copy \
                or delete files. If you are inside a git worktree, call ExitWorktree first.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path (or a path relative to the current workspace) of an existing directory" },
                    "reason": { "type": "string", "description": "One short sentence for the approval card: why this workspace is needed" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "SendUserFile",
            "description": "Present a local file to the user as a card in the conversation: its \
                name, path, size and type, with buttons to open it or reveal it in the file \
                manager. Use it when the user asks for a file (a report, an export, a generated \
                artifact) and you want to hand it over explicitly instead of merely mentioning \
                the path in your reply. The path is resolved and checked exactly like Read (the \
                workspace boundary applies), and a missing file is reported as a readable error — \
                nothing is presented until the file exists. Only metadata is delivered; with \
                preview=true a short text excerpt is attached for text files (large files and \
                binaries are never sent in full).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to the file to hand over" },
                    "preview": { "type": "boolean", "description": "Attach a short text excerpt for text files (default false)" }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "PushNotification",
            "description": "Send a desktop notification to the user (a title and a body) — a short \
                heads-up about something that happened while they were not looking at the app (a \
                long task finished, an error needs attention). Use it sparingly: it interrupts. \
                Do not use it to reply, to ask a question, or for anything that belongs in the \
                conversation. It is rate-limited — a second call within a few seconds is refused.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short notification title (one line)" },
                    "body": { "type": "string", "description": "Notification body text" }
                },
                "required": ["title", "body"]
            }
        }),
        json!({
            "name": "RepoMap",
            "description": "Build a compact structural map of the workspace: every source file \
                with its top-level symbols (functions, classes, structs, traits, interfaces, ...), \
                ranked so the most-referenced files and symbols come first and trimmed to a token \
                budget. Use it before reading files one by one, to see what exists and which files \
                are central to the code. Symbol extraction is a regex approximation — it may miss \
                or over-report a few names, so treat the map as a guide, not a contract. Read-only \
                and local: it never runs code, writes anything, or touches the network.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Base directory to map (defaults to the working directory)" }
                },
                "required": []
            }
        }),
        json!({
            "name": "LSP",
            "description": "Get compiler / language-server diagnostics for ONE source file, the \
                way an editor would: it starts the local language server for that file type \
                (rust-analyzer, typescript-language-server, pyright-langserver / pylsp, gopls, \
                clangd, lua-language-server — whichever is on PATH), opens the file, and returns \
                the diagnostics it publishes. Use it after Write/Edit to check that the change \
                actually compiles instead of guessing. Read-only and local: it never writes your \
                files, never touches the network, and needs no approval. ALWAYS returns JSON text \
                with a reason: unsupported-extension (unknown file type), no-server (none of the \
                candidate servers is installed — `servers` lists what it looked for), \
                spawn-failed, initialize-failed, timeout (server did not publish diagnostics \
                before the deadline), read-failed. A file with no problems returns reason=ok and \
                an empty list. Note: it starts a fresh server per call and may wait for the \
                project to finish indexing — raise `timeout` for big rust-analyzer projects, and \
                prefer asking once after a batch of edits over asking after every single edit.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to the source file" },
                    "timeout": { "type": "integer", "description": "Total budget in milliseconds (default 20000, 1000..60000) — includes server start + analysis" },
                    "limit": { "type": "integer", "description": "Max diagnostics to return (default 50, 1..200)" }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "CronCreate",
            "description": "Create a scheduled task (cron job) that runs this agent in read-only \
                mode at a fixed interval or at a local wall-clock time. The job is stored on disk \
                and executed by the host application while it is running. Every run is a fresh \
                single-shot session with no conversation context, and tools that need approval \
                (writes, shells, web access, subagents) are denied — only read-only tools are \
                available. Requires an interactive approval card and a configured workspace. \
                Minimum interval is 15 minutes; maxRunsPerDay defaults to 12 (hard cap 48); \
                at most 20 jobs; the prompt must be 1..8000 characters and contain no credentials.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "schedule": {
                        "type": "object",
                        "description": "Either {kind:\"every\", everyMinutes:N} (N = 15..1440) or {kind:\"daily\", at:\"HH:MM\"} in local time",
                        "properties": {
                            "kind": { "type": "string", "enum": ["every", "daily"] },
                            "everyMinutes": { "type": "integer", "minimum": 15, "maximum": 1440 },
                            "at": { "type": "string", "description": "Local wall-clock time, exactly HH:MM (24-hour)" }
                        },
                        "required": ["kind"]
                    },
                    "prompt": {
                        "type": "string",
                        "description": "The query sent to a fresh read-only agent on every run (1..8000 chars). It must be self-contained — no conversation context is carried over."
                    },
                    "enabled": { "type": "boolean", "description": "Whether the job is enabled at creation (default true)" },
                    "scope": {
                        "type": "string",
                        "enum": ["global", "pet"],
                        "description": "Memory scope. Phase 1 only supports \"global\"; \"pet\" is rejected with an explanation."
                    },
                    "workspace": {
                        "type": "string",
                        "description": "Phase 1 only accepts an empty value or the current workspace path. A workspace must already be configured."
                    },
                    "notify": {
                        "type": "string",
                        "enum": ["none", "toast", "sound", "toast_sound"],
                        "description": "How the host announces a finished run (default \"toast\", an in-app overlay event)"
                    },
                    "maxRunsPerDay": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 48,
                        "description": "Per-job daily run cap (default 12, hard cap 48)"
                    }
                },
                "required": ["schedule", "prompt"]
            }
        }),
        json!({
            "name": "CronDelete",
            "description": "Delete a scheduled task by id. Idempotent: deleting an id that does \
                not exist still succeeds (alreadyGone=true), so retries are safe. No approval is \
                needed, but it is a write and is rejected in read-only (plan) mode.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id, as returned by CronCreate or CronList" }
                },
                "required": ["id"]
            }
        }),
        json!({
            "name": "CronList",
            "description": "List the scheduled tasks (cron jobs) stored in the local cron store, \
                merging each job definition with its last-run state (lastRunAt / nextRunAt / \
                lastStatus / lastSummary / lastError / runCount / failureCount / \
                consecutiveFailures / autoDisabled). Read-only and local. Prompts are truncated \
                to their first 200 characters; promptChars carries the original length. Jobs run \
                only while the host application is running, each run is a fresh read-only \
                session, and host-side daily caps may skip runs. Always returns JSON text; a \
                missing or corrupt store is reported with an explicit reason instead of throwing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "includeDisabled": { "type": "boolean", "description": "Include disabled jobs (default false)" },
                    "enabled": { "type": "boolean", "description": "When set, return only jobs whose enabled flag matches (overrides includeDisabled)" }
                },
                "required": []
            }
        }),
        json!({
            "name": "TaskEnqueue",
            "description": "Queue a one-shot long-running task for the host application to run in \
                the background. The task runs read-only (plan mode): writes, shells, web access, \
                subagents, cron tools and task tools are denied; only local read-only tools are \
                available. Tasks run one at a time in FIFO order. Each task gets up to maxRounds \
                rounds: the first round sends the prompt, later rounds continue the same session \
                (--continue --resume) while the model reports unfinished todos. The host must be \
                running. Requires an interactive approval card and a configured workspace. \
                Returns the new task id; use TaskList / TaskCancel to inspect or cancel it.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Self-contained task instruction (1..8000 chars)" },
                    "maxRounds": { "type": "integer", "description": "Continuation rounds, 1..20 (default 5)" }
                },
                "required": ["prompt"]
            }
        }),
        json!({
            "name": "TaskList",
            "description": "List queued background tasks from the local task queue, including \
                status (pending / running / done / failed / cancelled), round, sessionId, summary \
                and error. Read-only and local; prompts are truncated to their first 200 \
                characters. Always returns JSON text; a missing or corrupt store is reported \
                with an explicit reason instead of throwing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "includeFinished": { "type": "boolean", "description": "Include done / failed / cancelled tasks (default true)" }
                },
                "required": []
            }
        }),
        json!({
            "name": "TaskCancel",
            "description": "Cancel a queued background task by id. Only pending tasks can be \
                cancelled; a running task is rejected (let it finish or wait for the host to \
                stop). Idempotent: cancelling an already-cancelled id succeeds. No approval is \
                needed, but it is a write and is rejected in read-only (plan) mode.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Task id, as returned by TaskEnqueue or TaskList" }
                },
                "required": ["id"]
            }
        }),
        // `ImageMeasure`（§待办 3-19 第一步，2026-10-30）：**别猜像素坐标**。
        // 2026-10-27/29 的「四杯照片标尺寸」会话里，模型 12 轮都在写 PowerShell 采样脚本猜坐标；
        // 这一件把「量」变成一次确定性调用，描述里刻意写死「先量再画」的用法。
        json!({
            "name": "ImageMeasure",
            "description": "Measure a local image deterministically instead of estimating pixel \
                coordinates. Returns the image size, the foreground bounding box (pixels whose \
                luma is below `threshold`, optionally limited to `region`), the first/last \
                foreground pixel on requested rows / columns, and optionally an ASCII thumbnail. \
                Use it BEFORE drawing or reporting any coordinates: measure the edges here, then \
                pass exact numbers on. Numbers are absolute pixels of the decoded image; rows are \
                y, columns are x, and bbox.right / bbox.bottom are inclusive. Read-only and local.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to a png / jpeg / gif / bmp / webp file" },
                    "threshold": { "type": "integer", "description": "0-255. Pixels darker than this count as foreground (default 128)" },
                    "region": {
                        "type": "object",
                        "description": "Optional sub-rectangle to measure; clipped to the image",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "scan_rows": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Row (y) indexes to report first/last foreground x on (max 32)"
                    },
                    "scan_cols": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Column (x) indexes to report first/last foreground y on (max 32)"
                    },
                    "ascii_columns": { "type": "integer", "description": "Include an ASCII thumbnail this many characters wide (8-200)" }
                },
                "required": ["file_path"]
            }
        }),
        // `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）：**别手写绘图脚本**。
        // 描述里刻意把「先 ImageMeasure 再画」「坐标越界会被拒」「画完 Read 回来看」写成用法，
        // 因为 2026-10-27/29 那次会话的病根就是模型拿不到确定的像素、只能反复猜。
        json!({
            "name": "ImageAnnotate",
            "description": "Draw dimension lines, extension lines, arrows and text (including \
                Chinese) onto a local image from a declarative spec, and save the result as PNG. \
                The tool does the drawing; you only supply coordinates in image pixels. \
                Workflow: (1) call ImageMeasure first to get exact edges, (2) send a spec here, \
                (3) Read the returned output file to look at it, (4) only tweak numbers that are \
                visibly wrong. Items are drawn in array order (later items paint on top). \
                Coordinates outside the image are rejected with the real image size, so no silent \
                clipping. Writes a new PNG (source is never overwritten) and reports every resolved \
                coordinate, so results can be re-checked with ImageMeasure.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Source image (png / jpeg / gif / bmp / webp), absolute or workspace-relative" },
                    "output_path": { "type": "string", "description": "PNG to write. Defaults to <source stem>.annotated.png beside the source" },
                    "font_family": { "type": "string", "description": "System font name for text; defaults to Microsoft YaHei, then SimHei / SimSun / Arial" },
                    "items": {
                        "type": "array",
                        "description": "Drawing items, painted in this order (max 200)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "type": { "type": "string", "enum": ["line", "dimension", "arrow", "text"], "description": "line = plain line (use for extension lines); dimension = dimension line with arrows and an optional label; arrow = single-headed leader; text = free text" },
                                "from": { "type": "object", "description": "Start point in image pixels (line / dimension / arrow)", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] },
                                "to": { "type": "object", "description": "End point in image pixels (line / dimension / arrow)", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] },
                                "at": { "type": "object", "description": "Anchor point: required for text; optional for a dimension label (default = midpoint, offset along the normal)", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] },
                                "text": { "type": "string", "description": "Text body (text) or label (dimension)" },
                                "color": { "type": "string", "description": "#RGB / #RRGGBB / #RRGGBBAA (alpha last, CSS order). Default #FF3B30" },
                                "width": { "type": "number", "description": "Stroke width in px, 0.5-64 (default 2)" },
                                "arrow": { "type": "string", "enum": ["none", "start", "end", "both"], "description": "Which ends get arrow heads; default both for dimension, end for arrow, none for line" },
                                "arrow_dir": { "type": "string", "enum": ["out", "in"], "description": "out = tip at the endpoint, triangle body inside the line (drafting standard); in = triangle drawn outside the endpoint" },
                                "arrow_size": { "type": "number", "description": "Arrow head length in px, 4-200 (default 14)" },
                                "size": { "type": "number", "description": "Font size in px for text / labels, 6-400 (default 20)" },
                                "align": { "type": "string", "enum": ["left", "center", "right"], "description": "Horizontal alignment against the anchor; vertical is always centered (default center for labels, left for text)" },
                                "label_offset": { "type": "number", "description": "Dimension label offset along the line normal (-dy, dx); negative puts it above a left-to-right horizontal line (default -14)" },
                                "bg": { "type": "string", "description": "Optional background box behind the text, same color syntax (use #00000080 for a translucent dark plate)" },
                                "pad": { "type": "number", "description": "Background box padding in px (default 4)" }
                            },
                            "required": ["type"]
                        }
                    }
                },
                "required": ["file_path", "items"]
            }
        }),
        // `OcrImage`（CMD-113）：系统自带的 WinRT OCR —— 读字，并给出每行的像素包围盒。
        // 与 `ImageMeasure` 成对：那件量「像素在哪」，这件读「像素写着什么」，
        // 于是「先读字拿坐标、再按坐标标注」整条链都不用模型猜。
        json!({
            "name": "OcrImage",
            "description": "Extract text from a local image with the Windows built-in \
                offline OCR engine (WinRT Windows.Media.Ocr) — no external binary, no network. \
                Returns the full recognized text plus one entry per text line with its pixel \
                bounding box (x, y, w, h = left, top, width, height), computed as the union of \
                that line's word boxes. Coordinates are absolute pixels of the image, the same \
                frame as ImageMeasure / ImageAnnotate, so they can be passed straight on. \
                ALWAYS call OcrImage -- never Read -- for an image file (.png / .jpg / .bmp / \
                .webp) when native vision is unavailable or an image attachment was skipped: \
                Read cannot decode pixels and only hands back mangled text. \
                Use it instead of guessing what a screenshot says; pair it with ImageMeasure \
                when you also need non-text geometry. Read-only and local.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to a local png / jpeg / bmp / tiff image" },
                    "language": { "type": "string", "description": "Optional BCP-47 OCR language, e.g. zh-Hans-CN or en-US. Falls back to the user's installed OCR languages when omitted or not installed" }
                },
                "required": ["file_path"]
            }
        }),
        // `Screenshot`（§待办 3-28.5 第一步，2026-11-16）：**别再拼截图脚本**。
        // 2026-11-01 的手柄图会话里，模型只能现写 headless 浏览器 / PowerShell 截图，
        // 同一张图出了十几版；这一件把「抓一帧」变成一次确定性调用。
        json!({
            "name": "Screenshot",
            "description": "Capture the screen to a PNG file and return its path + pixel size. Use it \
                instead of writing headless-browser or PowerShell screenshot scripts. \
                mode=screen (default) captures the whole virtual desktop (all monitors merged); \
                mode=rect captures rect {x,y,width,height} in PHYSICAL screen pixels (negative \
                origins are allowed and clipped to the screen). The PNG goes to \
                <system temp>/lunac/shots/ and never into the workspace. Requires approval \
                because it reads the user's screen. DRM-protected windows come out black; \
                per-window capture is not implemented.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["screen", "rect"], "description": "screen = whole virtual desktop (default); rect = the rectangle below" },
                    "rect": {
                        "type": "object",
                        "description": "Required for mode=rect; physical screen pixels",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        },
                        "required": ["x", "y", "width", "height"]
                    }
                }
            }
        }),
        // `ImageDiff`（§待办 3-28.5 第二步，2026-11-16）：视觉回归 = 固定镜头 + golden + diff。
        // 只读两张本地图片，给可复算的数字；**尺寸不同直接报错**（绝不缩放对齐）。
        json!({
            "name": "ImageDiff",
            "description": "Compare two local images pixel by pixel for visual regression (golden vs \
                actual). Returns width/height, differentPixels, percent, meanAbsDiff (0-255), the \
                bounding box of the differing pixels, and up to 32 sample points. Both images must \
                have the same size: the tool never scales, because scaling can hide an overall \
                offset. Render goldens with a fixed viewport and device scale factor. \
                Read-only and local.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "golden": { "type": "string", "description": "Path to the reference image (png / jpeg / gif / bmp / webp)" },
                    "actual": { "type": "string", "description": "Path to the image under test" },
                    "threshold": { "type": "integer", "description": "0-255. Per-channel difference above this counts as different (default 0)" }
                },
                "required": ["golden", "actual"]
            }
        }),
        // `ApplyPatch`（CMD-040，2026-12-29）：多文件、一次事务的补丁。
        // 与「循环调 Edit」的区别是**原子性**：全量校验通过才落盘，任何一处不匹配就零写入。
        json!({
            "name": "ApplyPatch",
            "description": "Apply one multi-file patch atomically, in the Codex apply_patch \
                grammar. Use it instead of a chain of Edit calls when one logical change spans \
                several files or several hunks. When making 2+ edits to the SAME file, prefer \
                one ApplyPatch call over repeated Edit calls — it validates every hunk before \
                writing. ALL-OR-NOTHING: the whole patch is validated \
                against the current files first; if any hunk does not match (or matches more \
                than once) NOTHING is written and you get the offending lines back. Text \
                fidelity: each file keeps its own UTF-8 BOM (needed by .ps1 / .nsi), its own \
                line endings (CRLF stays CRLF), and whether it ended with a newline. Grammar:\n\
                *** Begin Patch\n\
                *** Add File: path        (each content line prefixed with `+`; the file must \
                not exist)\n\
                *** Update File: path\n\
                @@ optional context text   (disambiguates when the same lines occur twice)\n\
                 unchanged context line (leading space)\n\
                -line to remove\n\
                +line to add\n\
                *** Move to: new/path     (optional, right after Update File:)\n\
                *** Delete File: path\n\
                *** End Patch\n\
                Paths are relative to the working directory. Hunk lines must match exactly \
                (including indentation).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "patch": { "type": "string", "description": "The complete patch text, starting with `*** Begin Patch` and ending with `*** End Patch`" }
                },
                "required": ["patch"]
            }
        }),
        // `SandboxExec`（CMD-040，2026-12-29）：**内核判定**的命令执行。
        // 与 `Cmd` 的差别不是参数，是判据来源：进程本身没有权限碰工作区之外的东西。
        // 输出第一行的 `[sandbox: <level> | ...]` 是**实际生效**的级别（降级就写降级后的名字）。
        json!({
            "name": "SandboxExec",
            "description": "Run a shell command inside a Windows kernel sandbox: an AppContainer \
                (kernel-denied outside the granted roots; outbound network blocked by the kernel \
                when network=false), falling back to a restricted token, and finally to a plain \
                process tree. The first output line is \
                `[sandbox: appcontainer|restricted_token|job_only | mode=... | net=... | exit=...]` \
                and reports the level that ACTUALLY took effect - when it says job_only there is \
                no filesystem or network isolation, so do not describe that run as sandboxed. \
                Output is capped per stream; the process tree is killed on timeout or stop. \
                Use `Cmd` when you need an unsandboxed shell with full user privileges.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command, run as `cmd.exe /C <command>`" },
                    "mode": { "type": "string", "enum": ["read-only", "workspace-write", "full-access"], "description": "Filesystem profile: read-only (writes denied), workspace-write (default: workspace + sandbox temp writable), full-access (no filesystem restriction)" },
                    "network": { "type": "boolean", "description": "Allow outbound network. Enforced by the kernel only under appcontainer (default false)" },
                    "cwd": { "type": "string", "description": "Working directory (defaults to the workspace root)" },
                    "timeout_ms": { "type": "integer", "description": "Timeout in milliseconds (default 120000, max 600000)" },
                    "bypass_sandbox": { "type": "boolean", "description": "Required for full-access / out-of-workspace execution; always forces an explicit approval card" }
                },
                "required": ["command"]
            }
        }),
        // `ComputerUse`（CMD-041，2026-12-30）：**后台**操作网页。
        // 与 `WebBrowser` 的区别是「常驻 + 可操作」：一次 start 之后会话还在，
        // click / type / scroll 都作用在同一个页面上，且全程 `--headless=new`，不碰前台。
        json!({
            "name": "ComputerUse",
            "description": "Drive a real browser in the BACKGROUND: `start` launches an \
                offscreen headless Edge/Chrome with its own throwaway profile, and the session \
                stays alive so `click` / `type` / `key` / `scroll` act on the same page across \
                calls. Nothing touches the user's screen, cursor, keyboard, clipboard or their \
                normal browser profile, and the user can watch (or take over) in the Preview \
                window. Use `snapshot` to get numbered interactive elements `[e1] button \
                \"Submit\" (x,y)` then pass `ref` (stale after the page changes - re-snapshot) \
                or explicit `x`/`y`. `screenshot` returns the frame as an image. Up to 4 \
                parallel sessions, each keyed by `session_id`. Always `close` when done.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "start", "navigate", "snapshot", "screenshot", "click", "type",
                            "key", "scroll", "wait", "pause", "resume", "close"
                        ],
                        "description": "start = launch (or confirm) the session; navigate = go to \
                            `url`; snapshot = title/url/text + numbered elements; screenshot = \
                            capture the frame; click/type/key/scroll = interact; wait = sleep \
                            100-5000 ms; pause/resume = flip the agent's own pause flag; close = \
                            end the session and clean up"
                    },
                    "session_id": { "type": "string", "description": "Session key, [a-zA-Z0-9_-]{1,32} (default: \"default\")" },
                    "url": { "type": "string", "description": "Target URL for navigate (http/https)" },
                    "ref": { "type": "string", "description": "Element ref from the last snapshot, e.g. \"e3\" or \"[e3]\"" },
                    "x": { "type": "number", "description": "Viewport X in CSS pixels (clamped to the viewport)" },
                    "y": { "type": "number", "description": "Viewport Y in CSS pixels (clamped to the viewport)" },
                    "button": { "type": "string", "enum": ["left", "right", "double"], "description": "Mouse button for click (default left)" },
                    "text": { "type": "string", "description": "Text to insert for type" },
                    "submit": { "type": "boolean", "description": "Press Enter after typing (default false)" },
                    "key": { "type": "string", "enum": ["Enter", "Tab", "Escape", "Backspace", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Space"], "description": "Key to press for key" },
                    "delta_x": { "type": "number", "description": "Horizontal scroll delta" },
                    "delta_y": { "type": "number", "description": "Vertical scroll delta (positive scrolls down)" },
                    "ms": { "type": "integer", "description": "Milliseconds for wait (clamped 100..5000)" }
                },
                "required": ["action"]
            }
        }),
        // `DesktopUi`（CMD-093，Stage 4B）：UIA 语义手 —— 枚举顶层窗口 / 子控件 / 桌面快照，
        // 以及唯一一个**可逆写**动作「切前台」。三件读动作与 `Read` 同级、自动放行；
        // `focus_window` 会抢焦点、走审批卡，并且返回动作前后的 `PostStateDelta`。
        // 只读档 / 计划相位下 `focus_window` 由 `write_blocked` 直接拒，读动作仍放行。
        // 窗口句柄来自 `list_windows` / `inspect_controls` 结果里的 `hwnd`。
        json!({
            "name": "DesktopUi",
            "description": "Inspect and focus native Windows desktop windows through the Win32/UIA \
                window tree (no screenshots, no blind clicking). Actions: `list_windows` returns \
                top-level windows (hwnd, title, class_name, pid, visible, bounds; optional \
                case-insensitive `filter` on title/class; default limit 100). `inspect_controls` \
                enumerates the child controls of one `hwnd` (class_name, text, bounds, enabled, \
                visible; default limit 200). `snapshot` returns the foreground hwnd/title, the \
                visible window count and a timestamp. `focus_window` brings one `hwnd` to the \
                foreground (REVERSIBLE write, requires approval) and returns the before/after \
                state delta; two consecutive zero-delta focus attempts return a short-circuit \
                hint instead of letting you retry blindly. The three read actions are read-only \
                and auto-allowed. Windows only.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list_windows", "inspect_controls", "snapshot", "focus_window"],
                        "description": "list_windows = top-level window list; inspect_controls = \
                            child controls of `hwnd`; snapshot = foreground + window count; \
                            focus_window = bring `hwnd` to the foreground (reversible write)"
                    },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring matched against title and class name (list_windows only)" },
                    "hwnd": { "type": "integer", "description": "Window handle from a previous list_windows / inspect_controls result (required for inspect_controls and focus_window)" },
                    "limit": { "type": "integer", "description": "Max items to return, 1-500 (default 100 for list_windows, 200 for inspect_controls)" }
                },
                "required": ["action"]
            }
        }),
    ];

    // M2（2026-12-08）：代码符号三件套。默认注册；`LUNAC_CODE_SYMBOLS=off` 时整组
    // 不进入 schema ⇒ 模型看不到、也不会调用，A/B 对照是真正的「关掉」。
    // 三件都是**只读本地文件**（与 `Read` 同级），不走 MCP 桥、不弹审批卡。
    if code_symbols_on() {
        all.push(json!({
            "name": "CodeOutline",
            "description": "List a source file's structure: functions, methods, structs, classes, \
                traits, interfaces, impls, enums, consts and type aliases, each with a 1-based \
                line range and a one-line signature. Use this instead of reading a large file \
                end-to-end. Supports Rust, TypeScript/TSX, JavaScript, Python, Go, and C/C headers.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source file path (absolute or workspace-relative)" }
                },
                "required": ["path"]
            }
        }));
        all.push(json!({
            "name": "FindSymbol",
            "description": "Find where a symbol is defined across the workspace (or a given scope). \
                Results are ranked: exact name match, then prefix, then substring (case-insensitive). \
                Use it to locate a function/struct/class/interface before reading or editing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symbol name (or Parent::name)" },
                    "scope": { "type": "string", "description": "Optional directory or file to search in (default: the workspace root)" },
                    "limit": { "type": "integer", "description": "Max results, 1-500 (default 25)" }
                },
                "required": ["query"]
            }
        }));
        all.push(json!({
            "name": "ReadSymbol",
            "description": "Return the exact AST-bounded source of one symbol (function, method, \
                struct, class, trait, interface, impl, enum, const or type) with 1-based line \
                numbers. This reads only that declaration instead of the whole large file. Use \
                CodeOutline first when you do not know the exact symbol name.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source file path (absolute or workspace-relative)" },
                    "symbol": { "type": "string", "description": "Symbol name (exact, case-insensitive, or Parent::name)" }
                },
                "required": ["path", "symbol"]
            }
        }));
    }

    // Wave 3 P-TERM-1：模型侧持久交互会话（双通道）。
    //
    // **刻意不进 `CleanCore` 顶层数组**（`harness::CLEAN_CORE_TOOL_NAMES` 仍然只有
    // 7 颗原语 + `ToolGateway`）：模型必须经 `ToolGateway(op="help"|"call")` 按需
    // 调用，静态前缀逐字节不变，Prompt Cache 不受影响。无状态原子命令仍走
    // `Cmd` / `PowerShell`（OS 沙箱）；这组只负责「保持一个活会话」。
    all.push(json!({
        "name": "TerminalStart",
        "description": "Start (or replace) a persistent interactive terminal session. Unlike \
            Cmd/PowerShell (one-shot, sandboxed), the session keeps its cwd, variables and \
            scrollback between calls. Use TerminalWrite to type, TerminalRead for a clean \
            ANSI-stripped snapshot, TerminalResize to report size, TerminalStop to close. \
            The preview pane can take over the same session id at any time.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" },
                "shell": { "type": "string", "description": "cmd / powershell / bash / zsh / sh / pwsh (host default when omitted)" },
                "cwd": { "type": "string", "description": "Absolute or workspace-relative working directory" },
                "cols": { "type": "integer", "description": "Initial columns (20-400, default 120)" },
                "rows": { "type": "integer", "description": "Initial rows (5-200, default 30)" }
            }
        }
    }));
    all.push(json!({
        "name": "TerminalWrite",
        "description": "Type into a persistent terminal session. Send text and a trailing newline \
            (\\n is normalized to \\r\\n) to run a command. Backspace \\x7f is handled by the local \
            line editor; Ctrl+C (\\x03) interrupts the current line.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" },
                "data": { "type": "string", "description": "Text to write (include a newline to execute)" }
            },
            "required": ["data"]
        }
    }));
    all.push(json!({
        "name": "TerminalRead",
        "description": "Drain and return the new output of a persistent terminal session with ANSI \
            escape sequences stripped, so it is safe to reason about. Returns a clean snapshot, not \
            the raw VT stream the preview pane receives.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" }
            }
        }
    }));
    all.push(json!({
        "name": "TerminalResize",
        "description": "Report the current terminal size to a persistent session after a panel \
            resize. Shells without a real console accept it as a no-op.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" },
                "cols": { "type": "integer", "description": "Columns (20-400)" },
                "rows": { "type": "integer", "description": "Rows (5-200)" }
            },
            "required": ["cols", "rows"]
        }
    }));
    all.push(json!({
        "name": "TerminalStop",
        "description": "Close a persistent terminal session and kill its shell process.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" }
            }
        }
    }));

    all.into_iter()
        .filter(|d| {
            let name = d.get("name").and_then(Value::as_str).unwrap_or("");
            !disallowed.iter().any(|x| x == name)
        })
        .collect()
}

/// 工具名列表（system/init 上报给前端）
pub fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

// ── 冻结前缀 ToolGateway（Wave 2 P-CLEAN-1）────────────────────────
//
// 顶层 `tools` 数组在整个会话里逐字节不变（CleanCore / GuidedCore 只注册这一件
// 附加工具），所有按需工具说明与执行结果都落在对话尾部的 `tool_result` 里。
// `op="call"` 解包后直接复用 [`run`] —— Wave 1 的 R4 预检 / `permissions.json` /
// OS 沙箱因此 100% 同源，不存在第二条绕过路径。

/// `ToolGateway` 的 schema：`{ op: help | call, tool: string, args?: object }`。
pub fn tool_gateway_def() -> Value {
    json!({
        "name": "ToolGateway",
        "description": "Frozen-prefix tool gateway. The top-level tools array never changes \
            mid-session; use op=\"help\" with a tool name to read that tool's schema, then \
            op=\"call\" with tool + args to execute it through the same R4 policy and OS sandbox \
            kernel as a direct call. External MCP tools live behind the \"mcp:\" namespace: \
            op=\"help\", tool=\"mcp\" lists the compact catalog; op=\"help\", tool=\"mcp:<name>\" \
            returns that tool's full JSON schema. Never call ToolGateway recursively.",
        "input_schema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["help", "call"],
                    "description": "help = read a tool schema; call = execute a tool"
                },
                "tool": {
                    "type": "string",
                    "description": "Registry tool name (e.g. Glob, Grep, ApplyPatch, Screenshot)"
                },
                "args": {
                    "type": "object",
                    "description": "Arguments object for the target tool (op=call only)"
                }
            },
            "required": ["op", "tool"]
        }
    })
}

fn gateway_schema_summary(schema: &Value) -> String {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return "(no parameters)".to_string();
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts = Vec::new();
    for (name, spec) in props {
        let kind = spec
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("any");
        let flag = if required.contains(&name.as_str()) {
            "required"
        } else {
            "optional"
        };
        let desc = spec
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let desc = crate::log::truncate_chars(desc, 140).replace(['\r', '\n'], " ");
        if desc.is_empty() {
            parts.push(format!("{name}: {kind} ({flag})"));
        } else {
            parts.push(format!("{name}: {kind} ({flag}) - {desc}"));
        }
    }
    if parts.is_empty() {
        "(no parameters)".to_string()
    } else {
        parts.join("; ")
    }
}

fn gateway_help_text(def: &Value) -> String {
    let name = def.get("name").and_then(Value::as_str).unwrap_or("?");
    let desc = def
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .replace(['\r', '\n'], " ");
    let desc = crate::log::truncate_chars(&desc, 600);
    let params = def
        .get("input_schema")
        .map(gateway_schema_summary)
        .unwrap_or_else(|| "(no parameters)".to_string());
    format!("Tool: {name}\nDescription: {desc}\nParameters: {params}")
}

/// `op="help"`：在完整的内置工具注册表（[`defs`]）里查一件工具，返回简洁的
/// 描述 + 参数摘要。命中不到返回 `None`（调用方转成可纠正的 `tool_result` 错误）。
pub fn tool_gateway_help(name: &str) -> Option<String> {
    let wanted = name.trim();
    if wanted.is_empty() {
        return None;
    }
    if wanted.eq_ignore_ascii_case("ToolGateway") {
        return Some(gateway_help_text(&tool_gateway_def()));
    }
    defs(&[])
        .iter()
        .find(|def| {
            def.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
        })
        .map(gateway_help_text)
}

fn tool_gateway(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let op = input
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let tool = input
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if tool.is_empty() {
        return Err("ToolGateway requires a non-empty \"tool\" name".into());
    }
    match op {
        "help" => tool_gateway_help(tool).ok_or_else(|| {
            format!(
                "Unknown tool: {tool}. Call ToolGateway(op=\"help\", tool=\"<Name>\") with a \
                 name from the built-in tool registry."
            )
        }),
        "call" => {
            if tool.eq_ignore_ascii_case("ToolGateway") {
                return Err(
                    "ToolGateway cannot call itself: recursive gateway calls are rejected.".into(),
                );
            }
            let args = match input.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(map)) => Value::Object(map.clone()),
                Some(_) => return Err("ToolGateway \"args\" must be a JSON object".into()),
            };
            // 关键：直接落到统一分发内核。R4 预检 / permissions.json / OS 沙箱
            // 在 `run` 入口对目标工具再跑一遍，与直接调用完全同源。
            run(ctx, tool, &args)
        }
        other => Err(format!(
            "Unknown ToolGateway op \"{other}\"; expected \"help\" or \"call\"."
        )),
    }
}

/// **必须走 MCP 桥**才能跑的工具名（A3/A4，2026-09-20）。
///
/// 四件里只有 `SessionSearch` / `MemorySearch` 在 `defs()` 恒返回的那张表里（内置一等公民，
/// 桥没接通时调用会**如实报错 / 回空结果**而不是编造结果）；另外三件都由 `main.rs`
/// **条件注册** —— resources 读侧要「桥真的接上了用户工具」才追加，`Remember` 要「桥接通了」才追加。
///
/// 集中在一处是为了三件事**不会各写各的**：
///   ① `dispatch_tool` 的「无桥就早退」（给模型的错误文案要一致）；
///   ② `subagent_tool_defs()` 要把它们剔掉（子代理不接桥 ⇒ 留着就是保证失败）；
///   ③ 启动时的条件注册。
/// **新增这类工具只改这个数组**，别在三处分别硬编码字符串。
pub const BRIDGE_TOOLS: [&str; 14] = [
    "SessionSearch",
    // 长期记忆的只读检索（§待办 3-9 B 项，2026-10-17）：走 `lunac/memory_read`，只读。
    "MemorySearch",
    // 资源库来源（A5，2026-10-18）：读列表 / 安装一条都走宿主（来源目录在宿主侧）。
    "ResourceHubSearch",
    "SourceInstall",
    "ListMcpResources",
    "ReadMcpResource",
    "ListMcpPrompts",
    "GetMcpPrompt",
    "Remember",
    // 桌宠自我区（2026-10-13，人格地基）：两条都走宿主桥的 `lunac/pet_growth_write` /
    // `lunac/persona_suggestion_write`（**只追加**）。进这张表即自动：① 子代理里被剔掉
    // （见 `subagent_tool_defs`）；② 没桥时早退报同一句错（不静默失败）。
    "PetGrowth",
    "PetPersonaSuggest",
    // 插件存储 / 工具链（CMD-052B，2026-12-29）：数据与可执行文件都在宿主的插件桶里
    // （`plugin-data/<id>/kv.json`、`plugins/<id>/.toolchain`），agent 侧没有第二份实现。
    // 进这张表 = ① 没桥就早退（不静默失败）、② 子代理里被剔掉。
    // 审批**逐 action** 判（见 [`plugin_read_only_action`]），不能只看名字。
    "PluginStorage",
    "PluginToolchain",
    // 桌宠模型数据（CMD-061）：别名表 / 动作参数链 / 动作链都放在**当前模型目录**里，
    // 只有宿主知道那个目录（配置在 `<exe 根>/plugin-data/pet/`）⇒ 必须过桥。
    "PetModelConfig",
];

/// 把历史工具名归一化到当前的规范名（CMD-071）。
///
/// 四个 resources / prompts 读侧工具此前带冗余的 `Tool` 后缀；schema 与事件里已统一
/// 去掉，但老会话、老提示词和用户脚本仍可能用旧名。**归一化只发生在分发层**——
/// 规范名是唯一真相源，别名不会重新出现在工具表里。
pub fn canonical_bridge_tool(name: &str) -> &str {
    match name {
        "ListMcpResourcesTool" => "ListMcpResources",
        "ReadMcpResourceTool" => "ReadMcpResource",
        "ListMcpPromptsTool" => "ListMcpPrompts",
        "GetMcpPromptTool" => "GetMcpPrompt",
        other => other,
    }
}

/// 该工具是否必须走 MCP 桥（见 [`BRIDGE_TOOLS`]）。
pub fn needs_bridge(name: &str) -> bool {
    BRIDGE_TOOLS.contains(&canonical_bridge_tool(name))
}

/// `Remember` 的 schema（A4，长期记忆的**写入侧**）。**不进 `defs()`** —— 由 `main.rs`
/// 在桥接通时条件追加（没桥就写不进去，注册了就是一件必然失败的工具）。
///
/// 与 `TodoWrite` 的区别要说清（模型最容易混）：`TodoWrite` 只改**本回合**的待办面板，
/// 回合结束即失去意义；`Remember` 写的是**跨会话**的长期记忆，进程重启后仍会注入。
pub fn remember_tool() -> Value {
    json!({
        "name": "Remember",
        "description": "Save ONE durable fact to the user's long-term memory (a small local \
            file that is loaded into your context at the start of every future session). Use \
            it for things that stay true across conversations and that you would otherwise \
            have to be told again: the user's stated preferences, project conventions, how \
            their environment is set up, decisions reached and why. Do NOT use it for \
            one-off details, for anything already in the long-term memory you were given, or \
            for the current task's progress (use TodoWrite for that). Write one concise \
            self-contained fact per call, in the user's own language.",
        "input_schema": {
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "One self-contained fact to remember (a sentence or two)."
                },
                "replace": {
                    "type": "boolean",
                    "description": "Replace the ENTIRE memory with `content` instead of appending. Only for consolidating/rewriting when the memory is full or messy."
                },
                "page": {
                    "type": "string",
                    "description": "Optional page to file this fact under (lowercase slug: letters / digits / - / _, e.g. \"build\" or \"env\"). Pages are read back together with the main memory under a `## <page>` heading; they are a grouping device only. Omit to use the single default memory. With replace=true, only that page is replaced."
                }
            },
            "required": ["content"]
        }
    })
}

/// `RunScript` 的 schema（§待办 3-28.15 PTC / Code Mode）。**不进 `defs()`** —— 由
/// `main.rs` 在 `LUNAC_PTC=on` 时条件追加；默认关着时模型根本看不到它。
///
/// 只绑定**只读**三件（`Read` / `Glob` / `Grep`）：一次 `tool_use` 里把「读 A、读 B、
/// 读 C 再合并」压成一次模型往返。写类 / 命令类 / 网络类**刻意不绑定** —— 程序里第 N 次
/// 调用没法在当下弹审批卡（docs/ptc-research.md §3.4）。
pub fn run_script_tool() -> Value {
    json!({
        "name": "RunScript",
        "description": "Run a short JavaScript program that calls READ-ONLY tools in a loop \
            and returns only what you print. Use it when a task needs many Read / Glob / Grep \
            calls whose results you would otherwise have to copy between steps: one script \
            replaces many round-trips. Available bindings: `lunac.read(path, {offset, limit})`, \
            `lunac.glob(pattern, {path})`, `lunac.grep(pattern, {path, glob})` — each returns the \
            tool's text. Use `console.log(...)` for the result you want back; only that output \
            is returned (plus a per-call trace). No filesystem / network / require access. \
            Hard limits: 50 tool calls, 60 seconds, 256 KiB of intermediate text; exceeding any \
            of them aborts the script and reports why.",
        "input_schema": {
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "JavaScript source to run (max 20,000 chars). Call the `lunac` bindings and print with `console.log`."
                }
            },
            "required": ["code"]
        }
    })
}

/// `PetGrowth` 的 schema（2026-10-13，人格地基）。**不进 `defs()`** —— 由 `main.rs`
/// 在桥接通时条件追加；且**只在桌宠发起的那一轮**可调用（其余轮会被 `dispatch_tool` 拒）。
///
/// 它写的是**桌宠自己的成长笔记**（关于「自己该怎么表现」的观察 / 习惯），与 `Remember`
/// （用户的长期记忆）是两回事：成长笔记只注入桌宠轮、**只追加**、不可改删历史（改删只由用户
/// 在界面里逐条做）。
pub fn pet_growth_tool() -> Value {
    json!({
        "name": "PetGrowth",
        "description": "Append ONE short note to your own growth log as the desktop pet — a \
            durable observation or habit about how you should behave (tone, pace, what you \
            noticed works). This is your private self-notes, not the user's memory. Use it only \
            during a desktop-pet turn, for something worth carrying into future pet \
            conversations. Append-only — you cannot edit or delete past notes. Write one concise \
            self-contained line per call, in the language you speak to the user.",
        "input_schema": {
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "One self-contained observation about how to behave (a sentence)."
                }
            },
            "required": ["content"]
        }
    })
}

/// `StickerSearch` 的 schema（Batch 21）。**不进 `defs()`** —— 由 `lib.rs` 按
/// `LUNAC_PET_SLOT`（桌宠槽）条件追加，分发侧再用同一判据兜一道。
///
/// 桌宠想配一张表情时调它：只回**直链图片**（`https://` + `.png/.jpg/.jpeg/.webp/.gif`），
/// 模型拿到后在回复里写一条 `![描述](url)`，气泡就会把它渲染成图。
pub fn sticker_search_tool() -> Value {
    json!({
        "name": "StickerSearch",
        "description": "Search the web for ONE sticker / reaction image to attach to your \
            reply as the desktop pet. Read-only: it only reads the network and writes nothing. \
            Returns up to 5 candidates as JSON `{ query, stickers: [{ title, imageUrl, sourceUrl }] }` \
            where `imageUrl` is always a direct https image link you can embed. Use it when a \
            mood clearly calls for a picture; then embed AT MOST ONE of the returned \
            `imageUrl`s in your reply as markdown `![short description](url)`. If none of them \
            fit (or the list is empty), just answer in words — never invent an image URL.",
        "input_schema": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "What the sticker should show, in a few words (e.g. \"开心 猫\" / \"confused dog\")."
                },
                "limit": {
                    "type": "integer",
                    "description": "How many candidates to return (1-5, default 5)."
                }
            },
            "required": ["query"]
        }
    })
}

/// `PetPersonaSuggest` 的 schema（2026-10-13，人格地基）。**不进 `defs()`**，条件注册，
/// **只在桌宠轮可调用**。
///
/// ⚠️ 它**改不了核心人格**：只会把一条「修订建议」写进固定路径的建议区，由用户之后在界面里
/// **接受 → 合并**（事前确认，非「已阅」）。AI 侧没有任何直接写 `pet-persona.md` 的路径。
pub fn persona_suggestion_tool() -> Value {
    json!({
        "name": "PetPersonaSuggest",
        "description": "Propose ONE change to your own core persona (the desktop pet's persona). \
            You CANNOT edit the persona yourself — this only records a suggestion for the user to \
            review and merge later (they decide). Use it during a desktop-pet turn when you notice \
            the persona should say something differently. Write one concise, actionable proposal \
            per call, in the user's language.",
        "input_schema": {
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "One concrete proposed change to the persona (a sentence)."
                }
            },
            "required": ["content"]
        }
    })
}

/// `ListMcpResources` 的 schema（A3）。**不进 `defs()`** —— 它由 `main.rs`
/// 在「桥接上了用户工具」时才条件追加（理由见那里的注释）。
///
/// CMD-071：名字去掉冗余的 `Tool` 后缀；旧的 `ListMcpResourcesTool` 仍由
/// [`canonical_bridge_tool`] 映射到同一个规范名，老会话 / 老提示词照常可用。
pub fn list_resources_tool() -> Value {
    json!({
        "name": "ListMcpResources",
        "description": "List the MCP resources this app exposes. Right now that is the \
            user's own custom tool definition files (`tools\\*.json`) — one resource per \
            file. Use it when you need to know which user-defined tools exist, then \
            ReadMcpResource to look at one. Read-only and local: it never touches \
            the network. Returns an empty list when the user has no custom tools.",
        "input_schema": {
            "type": "object",
            "properties": {},
            "required": []
        }
    })
}

/// `ReadMcpResource` 的 schema（A3）。同上，条件注册。
pub fn read_resource_tool() -> Value {
    json!({
        "name": "ReadMcpResource",
        "description": "Read one MCP resource by `uri` (get the URI from \
            ListMcpResources). This is how you inspect a user-defined tool definition \
            when you need more than its schema — e.g. which shell command or HTTP endpoint \
            its handler actually uses. Only resources under this app's own tools directory \
            can be read; anything else is refused. Read-only and local.",
        "input_schema": {
            "type": "object",
            "properties": {
                "uri": {
                    "type": "string",
                    "description": "Resource URI, exactly as returned by ListMcpResources (e.g. file:///C:/…/tools/deploy.json). A bare file name such as `deploy` also works."
                }
            },
            "required": ["uri"]
        }
    })
}

/// `ListMcpPrompts` 的 schema（A13）。**不进 `defs()`** —— 由 `main.rs` 在
/// 「桥接上了用户工具」时条件追加（理由同 resources 读侧：没桥就必然失败）。
///
/// prompts 与 resources 的区别：**resources 是「给模型看的资料」，prompts 是
/// 「用户写好的提示词模板」**（`<exe 根>\prompts\*.md`）。后者被取用时展开成一段
/// 可直接执行的指令文本 —— 相当于用户预先备好的 slash 命令。
pub fn list_prompts_tool() -> Value {
    json!({
        "name": "ListMcpPrompts",
        "description": "List the MCP prompts (reusable prompt templates) this app exposes. \
            They come from the user's own prompt files (`prompts\\*.md`) and are ready-made \
            instructions the user prepared for tasks they repeat. Use it to discover what is \
            available, then GetMcpPrompt to render one into concrete instructions. \
            Read-only and local: it never touches the network. Returns an empty list when \
            the user has no prompt templates.",
        "input_schema": {
            "type": "object",
            "properties": {},
            "required": []
        }
    })
}

/// `GetMcpPrompt` 的 schema（A13）。同上，条件注册。
pub fn get_prompt_tool() -> Value {
    json!({
        "name": "GetMcpPrompt",
        "description": "Render one MCP prompt (get its name from ListMcpPrompts) into \
            concrete instructions, filling any `{{placeholders}}` with the `arguments` you \
            pass. Use this when the user asks for a task that matches one of the available \
            prompts — the returned text is the user's own prepared instructions. Read-only \
            and local.",
        "input_schema": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Prompt name, exactly as returned by ListMcpPrompts."
                },
                "arguments": {
                    "type": "object",
                    "description": "Values for the prompt's `{{placeholders}}` (key → string). Omit or pass {} when the prompt has none."
                }
            },
            "required": ["name"]
        }
    })
}

/// `PluginStorage` 的 schema（CMD-052B，2026-12-29）。**不进 `defs()`** —— 由 `main.rs`
/// 在宿主桥接通时条件追加（存储文件在宿主侧，没桥就是一件必然失败的工具）。
///
/// 只讲「做什么 / 哪个参数必填」，不抄宿主那边的配额数字之外的东西：配额超了宿主会回
/// 一句带实际大小的人话，模型照抄给用户即可。
pub fn plugin_storage_tool() -> Value {
    json!({
        "name": "PluginStorage",
        "description": "Read or write the key-value store of ONE installed Lunac plugin (the \
            host keeps it in `plugin-data/<plugin_id>/kv.json`; quotas: 256 KiB per plugin, \
            64 KiB per value, 256 keys). `list` / `get` are read-only. `set` / `delete` / \
            `clear` write to disk: they need user approval and are refused in read-only / \
            plan mode. Use it when the user asks you to inspect or repair a plugin's saved \
            settings. `set` replaces the whole value stored under that key.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "get", "set", "delete", "clear"],
                    "description": "list = every key of that plugin; get = one key; set = write one key (needs value); delete = remove one key; clear = wipe the plugin's whole store."
                },
                "plugin_id": {
                    "type": "string",
                    "description": "Plugin id exactly as installed (letters / digits / . _ -, max 64 chars)."
                },
                "key": {
                    "type": "string",
                    "description": "Key name (required for get / set / delete; max 128 chars)."
                },
                "value": {
                    "description": "Any JSON value to store (required for set; max 64 KiB once serialized)."
                }
            },
            "required": ["action", "plugin_id"]
        }
    })
}

/// `PluginToolchain` 的 schema（CMD-052B）。同样**不进 `defs()`**、由 `main.rs` 条件追加。
///
/// `status` 只读；其余动作会下二进制 / 跑构建 / 停进程 —— 卡上要能看到这一层差别，
/// 所以描述里把两类动作分开写。
pub fn plugin_toolchain_tool() -> Value {
    json!({
        "name": "PluginToolchain",
        "description": "Inspect or control the dev toolchain of ONE installed Lunac plugin \
            (the `dev` section of its manifest: downloadable toolchains plus a build \
            command). `status` is read-only. `grant` / `revoke` / `install` / `build` / \
            `stop` change this machine (download executables, run the plugin's build, kill \
            it): they need user approval and are refused in read-only / plan mode. \
            `install` and `build` only work after the plugin's `dev` section is granted.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["status", "grant", "revoke", "install", "build", "stop"],
                    "description": "status = what the plugin declares plus granted / running; grant = trust its dev section; revoke = drop that trust (also stops a running build); install = download its toolchains; build = run dev.build; stop = kill a running build."
                },
                "plugin_id": {
                    "type": "string",
                    "description": "Plugin id exactly as installed."
                },
                "purge": {
                    "type": "boolean",
                    "description": "revoke only: also delete the plugin's `.toolchain` directory (the downloaded toolchains)."
                }
            },
            "required": ["action", "plugin_id"]
        }
    })
}

/// `PetModelConfig` 的 schema（CMD-061 Item 5）。同样**不进 `defs()`**、由 `main.rs` 条件追加。
///
/// 前四条只读（读模型目录下的三份旁挂 JSON）；写六条会改用户的模型文件夹，所以
/// 描述里把两类分开写 —— 审批卡上要能一眼看出这次只读还是要写。
pub fn pet_model_config_tool() -> Value {
    json!({
        "name": "PetModelConfig",
        "description": "Read or edit the desktop pet model's own config that lives inside \
            the currently loaded Live2D model folder (`<model>/lunac-live2d/`): per-parameter \
            debug aliases / descriptions, per-motion parameter chains, and multi-motion action \
            chains. `get_aliases` / `list_motions` / `list_motion_chains` / `list_chains` are \
            read-only. `set_alias` / `delete_alias` / `save_motion_chain` / \
            `delete_motion_chain` / `save_chain` / `delete_chain` write into the model folder: \
            they need user approval and are refused in read-only / plan mode. Motion chains are \
            keyed by motion name; action chains are keyed by chain name.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "get_aliases",
                        "list_motions",
                        "list_motion_chains",
                        "list_chains",
                        "set_alias",
                        "delete_alias",
                        "save_motion_chain",
                        "delete_motion_chain",
                        "save_chain",
                        "delete_chain"
                    ],
                    "description": "get_aliases = the alias table; list_motions = *.motion3.json \
                        names in the model folder; list_motion_chains / list_chains = the saved \
                        chains; set_alias = set alias and/or description for one parameter \
                        (empty both deletes it); delete_alias = drop one parameter's alias; \
                        save_motion_chain / save_chain = create or replace one chain; \
                        delete_motion_chain / delete_chain = remove one chain."
                },
                "param_id": {
                    "type": "string",
                    "description": "set_alias / delete_alias: the Cubism parameter id, e.g. \
                        \"ParamAngleX\"."
                },
                "alias": {
                    "type": "string",
                    "description": "set_alias: the short user-facing name, e.g. \"左眼睁开\"."
                },
                "description": {
                    "type": "string",
                    "description": "set_alias: what this parameter does, e.g. \
                        \"0=闭眼，1=完全睁开\"."
                },
                "name": {
                    "type": "string",
                    "description": "save_* / delete_*: the motion name (motion chains) or the \
                        chain name (action chains)."
                },
                "loop": {
                    "type": "boolean",
                    "description": "save_*: whether the chain loops (default false)."
                },
                "steps": {
                    "type": "array",
                    "description": "save_*: the step list. Motion chain steps are \
                        {kind:\"param\", paramId, targetValue, durationMs, delayMs, \
                        easing, resetAfter} or {kind:\"expression\", name, enabled, durationMs, \
                        delayMs}; action chain steps are {motion, delayMs}."
                }
            },
            "required": ["action"]
        }
    })
}

/// 这三件桥工具的 action 是不是**只读**（`PluginStorage` 的 `list` / `get`、
/// `PluginToolchain` 的 `status`、`PetModelConfig` 的四个 `list_*` / `get_aliases`）。
///
/// 为什么必须逐 action 判：同一件工具的两类 action 副作用完全不同 —— `list` 只是读一份
/// 本机 JSON（与 `Read` 同级，白弹一张卡只会磨掉用户对卡的注意力），而 `build` 会在用户
/// 机器上跑插件声明的构建命令。判不出来的一律按写类算（缺 action / 未知 action ⇒ false）：
/// 宁可多问一次，也不能让「猜错」变成静默放行。
pub fn plugin_read_only_action(name: &str, input: &Value) -> bool {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    match name {
        "PluginStorage" => matches!(action, "list" | "get"),
        "PluginToolchain" => action == "status",
        "PetModelConfig" => matches!(
            action,
            "get_aliases" | "list_motions" | "list_motion_chains" | "list_chains"
        ),
        _ => false,
    }
}

/// 这三件桥工具在当前 action 下要不要按**写类**拦（只读档 / 计划相位直接拒）。
///
/// 与 [`plugin_read_only_action`] 严格互补，但**只对这三个工具名成立** —— 别的工具名一律
/// `false`（它们走 `tools::run` 里那条统一拦截，这里不重复判）。
pub fn plugin_action_writes(name: &str, input: &Value) -> bool {
    matches!(name, "PluginStorage" | "PluginToolchain" | "PetModelConfig")
        && !plugin_read_only_action(name, input)
}

/// `DesktopUi`（CMD-093）当前 action 是否**只读**。
///
/// `list_windows` / `inspect_controls` / `snapshot` 只枚举窗口树、与 `Read` 同级 ⇒
/// 自动放行；`focus_window` 会抢前台（可逆写）⇒ 走名字级审批。判据的真源在
/// [`crate::uia_hand::action_effect`]，这里只做「是不是 DesktopUi」的窄化，避免
/// 工具层与动作层各抄一张 action 表。缺 action / 未知 action ⇒ false（从严）。
pub fn desktop_ui_read_only_action(name: &str, input: &Value) -> bool {
    if name != "DesktopUi" {
        return false;
    }
    let action = input.get("action").and_then(Value::as_str).unwrap_or("");
    crate::uia_hand::action_effect(action).is_read_only()
}

/// 是否需要先过用户审批（P2 的 `can_use_tool`）。
///
/// 只读四件（`Read`/`Glob`/`Grep`/`WebFetch`）里的前三件不需要 —— 工作区锁
/// 已是硬边界；`WebFetch` 不算，它是**唯一会把数据发往外部**的内置工具，
/// 由前端 `classifyRequest()` 决定「白名单自动放行」还是「弹卡片」。
/// 写类四件（`Write`/`Edit`/`Cmd`/`PowerShell`）一律先问 —— 前端会自行处理
/// 「白名单 / 内置安全前缀自动放行」与「危险命令只给手动确认」，所以 agent
/// 侧不做二次判断，问就完了。
/// `AskUserQuestion` 也必须问：**交互本身就是它的功能**（答案经审批卡的
/// `updatedInput` 回传，不问就拿不到答案）。
/// `TodoWrite` **不问**：它只改前端那块待办面板，不碰本机任何东西。
/// `PetControl` **不问**（2026-10-10）：它只让桌宠形象动一下（前端收到 `tool_use` 后广播给
/// 桌宠窗），agent 侧无任何本机副作用 —— 与 `TodoWrite` 同一条判据。
/// 走桥的只读工具（`SessionSearch` / `MemorySearch` / resources 读侧 / prompts 读侧）**也不问**
/// —— 它们只读本机自己的数据（会话库 / 长期记忆 / 用户写的工具定义与提示词模板），
/// 与 `Read`/`Grep` 同级；**不构成先例**：判据仍是「执行会不会改变本机或把数据带出」。
///
/// `plan` 档下的例外见 [`gated_in_read_only`]。
pub fn needs_approval(name: &str) -> bool {
    matches!(
        name,
        "Write"
            | "Edit"
            // `NotebookEdit`（2026-10-11）**要问**：它是写类 —— 改的是磁盘上的 `.ipynb`。
            // 与 `Edit` 同一条判据。
            | "NotebookEdit"
            | "Cmd"
            | "PowerShell"
            | "WebSearch"
            | "WebFetch"
            // `WebBrowser`（2026-10-23）**要问**：与 `WebFetch` 同判据 —— 它是**外部数据出口**
            // （浏览器会把 URL / 页面里的凭据带出去），只是把「取页面」换成了「跑 JS 再取」。
            | "WebBrowser"
            | "AskUserQuestion"
            // `Remember` **要问**：它写的是**跨会话长期记忆**，而记忆会在用户没看见的
            // 时候被注入以后的每一次对话 —— 副作用比「改一个文件」更持久。
            // 问不代表每次都弹卡：前端按运行方式决定（自动档静默放行），复盘 fork 的
            // 写入也走同一条路（见 main.rs 的 `run_review_fork`）。
            | "Remember"
            // `PetGrowth`（2026-10-13 人格地基）**要问** —— 与 `Remember` **同一条判据**：
            // 它写的是**跨会话、会在用户没看见时被注入以后每一轮**的持久文本（成长笔记注入
            // 桌宠轮）；「只追加 / 封顶 / 落盘前脱敏」都不改变「持久副作用」这个事实，
            // 故与 `Remember` 一视同仁（前端仍按运行方式决定）。
            // ⚠️ `PetPersonaSuggest` **刻意不在这里**（2026-10-13）：它**只写一条「建议」**、
            // **不改任何会被注入的内容** —— 建议要用户之后亲手「接受 → 合并」才生效，与
            // `Remember`「直接写进以后每轮上下文」判然不同。判据：**只写建议 ≠ 直接改人格**；
            // 若这里也弹卡，就对「改人格」这道门问两次（建议时一次、合并时一次），第一道可省。
            | "PetGrowth"
            // `Agent` **要问**：它自己不直接碰本机，但它派生的是一个**能写文件、能跑命令**
            // 的子代理 —— 「派一个代理出去干活」这个决定本身值得确认。
            // 子代理内部的每次写操作**仍会各自再走一次审批**（见 `run_subagent`），
            // 所以这不是「一次批准、后面全放行」。
            | "Agent"
            // `ExitPlanMode` **要问**（2026-09-20 A7）：**这张卡就是它的产品** ——
            // 用户必须在卡上读到整份计划再裁决（允许 = 解除计划相位、放行写类；
            // 拒绝 = 留在计划相位继续改）。它**没有任何本机副作用**，走审批通道与
            // `Skill` fork 同型：**为的是那个「允许 / 拒绝」的裁决点，不是因为有危害**。
            | "ExitPlanMode"
            // `ImageGen`（A13，2026-10-03）**要问**：① 它把 prompt 与参考图发往外部服务
            // （与 `WebFetch` 同类的外部数据出口），② 它写本机文件，③ **按张计费** ——
            // 花的是用户的钱，更该在花之前让用户看见。
            | "ImageGen"
            // `EnterWorktree` / `ExitWorktree`（A13，2026-10-11）**要问**：它们的语义是
            // 「改仓库状态」—— 前者建一个 git worktree + 一条新分支、并把有效工作目录切过去；
            // 后者把有效工作目录切回来。都视作**写类**（与 `Write` / `Edit` 同级判据），
            // 只读档 / 计划相位下由 [`write_blocked`] 直接拒（见 `run()`），不进
            // [`gated_in_read_only`]（只读档该拒、而不是「问了再做」）。
            | "EnterWorktree"
            | "ExitWorktree"
            // `SetWorkspace`（2026-12-01）：切换 agent 的有效工作目录 + 预览根。
            // 它不写磁盘，但会改变后续所有路径的边界，必须让用户在卡上明确同意。
            | "SetWorkspace"
            // `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）**要问**：它是**写类** ——
            // 在磁盘上生成一张新 PNG。判据与 `Write` 完全相同（那正是它做的事，只是内容
            // 由 GDI+ 画出来），只读档 / 计划相位下由 [`write_blocked`] 直接拒。
            // ⚠️ 与它成对的 `ImageMeasure` **刻意不在这里**：那件只读一个本地图片、
            // 纯 CPU 算像素，与 `Read` 同级（与 `SendUserFile` 同一条判据）。
            | "ImageAnnotate"
            // `Screenshot`（§待办 3-28.5，2026-11-16）**要问**：它读的是**用户的屏幕**（隐私），
            // 与 `WebFetch` 同一条判据 —— 数据可能包含聊天窗口 / 密码框 / 其他应用的内容。
            // 与 `ImageMeasure` 的区别：后者只读一个用户明确指定的文件；抓屏是「把眼前的一切拍下来」。
            // 产物只落系统临时目录，不写工作区 ⇒ 不进 `write_blocked`，但要进
            // `gated_in_read_only`（计划相位也会问）。
            | "Screenshot"
            // `CronCreate`（2026-10-17 阶段 1）**必须问**：它持续产生 API 调用（成本副作用）
            // 并写持久化文件；而且用户已裁定「所有运行模式都强制弹卡（不因自动档跳过）」。
            // 单发 / `--dangerously-skip-permissions` 路径另有一道硬拒绝（见 main.rs 的
            // `dispatch_tool`），不靠这里单独兜住。
            // `CronDelete` **刻意不在这里**（免审批）：它只删一条本地定义，幂等；
            // 只读档仍由 `write_blocked` 拒（见 `run()`）。
            | "CronCreate"
            // `TaskEnqueue`（2026-10-22，S2 通用任务队列）：与 CronCreate 同判据 ——
            // 它会让宿主在后台持续花 API 钱，用户必须在卡上明确同意。
            | "TaskEnqueue"
            // 资源库来源（A5，2026-10-18）：
            //   · `SourceInstall` 要问 —— 写持久文件（用户资产），与 `Remember` 同判据；
            //   · `SourceDiagnose` 要问 —— 它向来源站点发一次真实请求（外部数据出口，
            //     与 `WebFetch` 同判据）；
            //   · `SourceValidate` / `ResourceHubSearch` 都是纯本地读，**不问**。
            | "SourceInstall"
            | "SourceDiagnose"
            // `RunScript`（§待办 3-28.15 PTC）**必须问**：它跑的是**模型写的代码**。
            // 绑定表只有只读三件（脚本内部的每一次调用都免审批），但「批准这段脚本」
            // 终究是用户对「一段程序要在我的机器上跑」的裁决 —— 与 `Agent` 同型：
            // 外层这次卡就是唯一的裁决点，卡上带着完整脚本正文。
            | "RunScript"
            // `ApplyPatch`（CMD-040，2026-12-29）**要问**：它一次改多个文件，与 `Write` /
            // `Edit` 同一条判据（写磁盘），只是把「一次一个」换成「一次一批」。
            // 只读档 / 计划相位下由 `write_blocked` 直接拒（见 `apply_patch`），不问。
            | "ApplyPatch"
            // `SandboxExec`（CMD-040，2026-12-29）**要问**：它是**命令类**，与 `Cmd` /
            // `PowerShell` 完全同级判据 —— 沙箱只是把它关的**更紧**，不改变「一条命令要
            // 在用户机器上跑」这件事；卡上照常带 `bash_safety` 的危险命令清单。
            | "SandboxExec"
            // Wave 3 P-TERM-1 持久交互会话：与 `Cmd` / `PowerShell` 同级 ——
            // 起 shell / 往里写命令 / 关会话都是在用户机器上动手，必须让用户看见。
            // `TerminalRead` / `TerminalResize` 只读本地缓冲、不执行命令，免审批。
            | "TerminalStart"
            | "TerminalWrite"
            | "TerminalStop"
            // `ComputerUse`（CMD-041，2026-12-30）**要问**：它起一个**真浏览器**去访问真网址、
            // 并且会往页面里写字、点按钮（可能是转账 / 下单 / 发帖）。判据与 `WebBrowser`
            // 同源（外部出口），但更进一步：「点了什么」的结果在用户看来就是他的操作。
            | "ComputerUse"
            // 插件存储 / 工具链（CMD-052B，2026-12-29）在这里按**最坏的那一类 action** 记账：
            // 这两件既有只读 action（`list` / `get` / `status`），也有写盘 / 下二进制 /
            // 跑构建的 action。名字级的判据只能给「要问」，逐 action 的细分在
            // [`plugin_read_only_action`] —— 调用方（main.rs 的 `needs_approval_with`）
            // 先用它把只读 action 摘出去，才轮到这里。所以：**这两条不能删**，
            // 删了 `set` / `build` 就静默免审批。
            // `PetModelConfig`（CMD-061）同一条判据：四个 `list_*` / `get_aliases` 只读，
            // 其余六个写进用户的模型文件夹。
            | "PluginStorage"
            | "PluginToolchain"
            | "PetModelConfig"
            // `DesktopUi`（CMD-093，Stage 4B）：四件里只有 `focus_window` 是写类（切前台，
            // 可逆），但它会抢走用户正在用的焦点 ⇒ 必须让用户看见。**逐 action 判**：
            // 三件读动作由 [`desktop_ui_read_only_action`] 在 main.rs 的
            // `needs_approval_with` 里提前摘出去，不会白弹卡；这里按最坏那一类记账，
            // 删掉这条会让 `focus_window` 静默免审批。
            | "DesktopUi"
    )
}

/// `SendUserFile` / `PushNotification`（A13，2026-10-11）**刻意不在这里** —— **都不需要审批**：
///   · `SendUserFile` 只是**读**一个本地文件的元信息（resolve + stat，与 `Read` 同源路径处理），
///     既不改本机、也不把内容带出本机（可选预览也只在**本地**界面上显示）。既有约定里
///     **`Read` 不需要审批** ⇒ 与它同级，本工具同样不需要；若给它加审批，反而会变成「绕过
///     `Read` 审批的旁路」的反面误读（真正的旁路是**读得到但审不到**，这里既不读全文也不外发）。
///   · `PushNotification` 只是向前端发一条 `system` 事件，前端弹一条**本地**通知 —— 无本机副作用、
///     无外部出口，与 `TodoWrite` / `PetControl` 同级（都免审批）。
/// 两件在**只读档 / 计划相位**下也都**放行**（读元信息 / 弹本机通知都不是「动手」）⇒ 也**不进**
/// [`gated_in_read_only`]（那一列是「只读档仍要问」的交互类工具，见下）。
///
/// `EnterPlanMode` **刻意不在这里**（2026-09-20 A7）：它只把 agent 进程内的一个标志
/// 置真、再给前端发一条状态事件 —— 既不碰本机也不改前端数据，比 `TodoWrite` 还轻
/// （连面板都不重绘）。问它等于让用户批准「我要开始思考了」。
/// 真正需要用户点头的是**出口**（`ExitPlanMode`），见上面的分支。
///
/// `Skill` **刻意不在这里**（2026-09-20 A5）：它两种模式的副作用完全不同 ——
/// inline 是纯读 `SKILL.md`（不该弹卡），fork 才派生能写文件、跑命令的子代理（该弹卡），
/// 而判据藏在**入参**（`skill` 指向哪个技能）里，只看名字判不出来。
/// 带输入的版本见 main.rs 的 `needs_approval_with()`。
///
/// 只读（plan）档下**仍需**审批的工具。
///
/// 只读档对写类工具免于询问，是因为它们会被 `run()` 直接拒绝（问了白问）。
/// 下面这几件在只读档是**放行**的，且都必须经过前端交互：
///   · `WebSearch` —— 会把查询词发往外部搜索源
///   · `WebFetch` —— 外部数据出口（`Read` 到的文件内容能拼进 URL 带出）
///   · `WebBrowser`（2026-10-23）—— 同 `WebFetch` 的外部出口，只是先跑 JS 再取页面；
///     它只写一个用完即删的临时浏览器 profile，不改用户文件
///   · `AskUserQuestion` —— 交互就是它的功能；不问等于拿不到答案
///   · `SourceDiagnose`（CMD-028 P1-27）—— 向来源站点发**一次真实请求**（外部数据出口，
///     与 `WebFetch` 同判据）。它在 `needs_approval` 里已经要问，但只读档 / 计划相位
///     原来**静默放行**：`needs_approval` 的注释写着「与 WebFetch 同判据」，而实际漏了
///     这一列 —— 用户以为计划相位什么都不发出去，诊断却把请求打出去了。
///     同族的 `SourceInstall`（写持久文件）不必在这里：只读档下它被 `write_blocked` 拒。
pub fn gated_in_read_only(name: &str) -> bool {
    matches!(
        name,
        "WebSearch"
            | "WebFetch"
            | "WebBrowser"
            | "AskUserQuestion"
            // `Screenshot`（§待办 3-28.5，2026-11-16）：抓屏是**读用户屏幕**（隐私），
            // 不是「改本机」—— 计划相位不该因为它不是写类就静默放行。
            | "Screenshot"
            // `RunScript`（§待办 3-28.15）：只读绑定在只读档也确实无害，但它是**模型写的代码**，
            // 与 `Agent` 同一条纪律 —— 「跑一段程序」这个决定在全档位都要用户点头；
            // 只读档若静默放行，等于把唯一的裁决点也省掉了。
            | "RunScript"
            // `SandboxExec`（CMD-040，2026-12-29）：与 `Cmd` / `PowerShell` **同为命令类**，
            // 只读档也照跑（`read-only` 档位正是它的正经用法）⇒ 必须走这张卡，
            // 否则「只读档静默放行一条命令」就成了绕过审批的旁路。
            | "SandboxExec"
            // Wave 3 P-TERM-1：持久会话与一次命令同判据 —— 只读档也要让用户看见
            // 「要起一个能持续执行命令的 shell」。`TerminalRead` / `TerminalResize`
            // 不执行任何东西，不进这张表。
            | "TerminalStart"
            | "TerminalWrite"
            | "TerminalStop"
            // `ComputerUse`（CMD-041，2026-12-30）：与 `WebBrowser` 同一条外部出口判据，
            // 而且它真的会**改**页面状态（点 / 打字）⇒ 计划相位也不许静默放行。
            | "ComputerUse"
            // `SetWorkspace`（2026-12-01）：切换后所有读写边界都变了；即使只读档
            // 也必须让用户看到「要从 A 切到 B」这张卡。
            | "SetWorkspace"
            // `SourceDiagnose`（CMD-028 P1-27）：外部数据出口，见上。
            | "SourceDiagnose"
    )
}

/// 该工具是否**只读且互不干扰** —— 可以与其他只读工具**并行**执行（见 main.rs
/// 的 `plan_tool_batches`）。
///
/// 判据是「不碰本机可写状态、不依赖与别的调用的先后」：
///   · `Read` / `Glob` / `Grep` —— 纯读本地
///   · `WebSearch` / `WebFetch` —— 纯网络读取（慢的就是它们；无副作用）
///   · `TodoWrite` —— 只回一段待办清单文本，不碰本机
///
/// 以下**一律串行**，别往这里加：
///   · `Write` / `Edit` / `Cmd` / `PowerShell` —— 有副作用，且「写文件 → 读该文件」
///     的相对顺序必须保持（并行批绝不允许跨越它们，见 `plan_tool_batches`）
///   · `Skill` —— **两种模式一读一写，按最坏的那种算**（2026-09-20 A5）：
///     inline 技能确实只读 `SKILL.md`，但 `context: fork` 的技能会派生一个**能写文件、
///     能跑命令**的子代理去发自己的 API 请求。白名单是**只看名字**的，判不出是哪一种，
///     所以整体串行 —— 代价只是少一次并行，判错的代价是并发发 API + 并发写文件。
///   · MCP 工具 —— 副作用未知，且共用一条 stdio JSON-RPC 通道
///   · `SessionSearch` —— **只读，但同样串行**：它也走那条 stdio 通道
///     （`Bridge::request` 是单线程「发一条、按 id 等一条」，并发只会互相排队甚至错配）。
///     同理还有 `MemorySearch`（长期记忆检索）与 resources / prompts 读侧的
///     `ListMcpResources` / `ReadMcpResource`
///     / `ListMcpPrompts` / `GetMcpPrompt` 与写入侧的 `Remember`
///     —— **判据是「要不要走桥」，不是「是不是只读」**（见 [`BRIDGE_TOOLS`]）。
///   · `AskUserQuestion` —— 要等人回答，并发弹问没有意义
///   · `ExitPlanMode` —— 同 `AskUserQuestion`：它的结果**就是**用户的那一次裁决，
///     并发弹两张计划卡只会让「批准了哪一份」变得无法回答；顺带它还会改 `plan_phase`
///     这个全局标志（2026-09-20 A7）
pub fn parallel_safe(name: &str) -> bool {
    matches!(
        name,
        "Read" | "Glob" | "Grep" | "WebSearch" | "WebFetch" | "TodoWrite"
        // `StickerSearch`（Batch 21）：纯网络读取、不写盘、无副作用 ⇒ 与 `WebSearch`
        // 同级，收进并行白名单。
        | "StickerSearch"
        // `ImageMeasure`（§待办 3-19，2026-10-30）：纯读一个本地图片文件 + 纯 CPU 统计，
        // 不写盘、不发请求，也不依赖别的调用的先后 ⇒ 收进白名单。
        | "ImageMeasure"
        // `ImageDiff`（§待办 3-28.5，2026-11-16）：只读两张本地图片 + 纯 CPU 比对，
        // 不写盘、不发请求 ⇒ 与 `ImageMeasure` 同级，收进白名单。
        // `Screenshot` **刻意不收**：它读的是实时屏幕，两张并发抓帧只会互相干扰。
        | "ImageDiff"
        // `OcrImage`（CMD-113）：只读一个本地图片文件 + 纯本地 WinRT 识别，不写盘、
        // 不发请求；每次调用各自初始化自己的 MTA 套间，互不共享状态 ⇒ 与
        // `ImageMeasure` 同级，收进白名单。
        | "OcrImage"
        // `PetControl`（桌宠动作，2026-10-10）：agent 侧无副作用（效果全在前端广播），
        // 与 `TodoWrite` 同级 ⇒ 收进白名单（前端按到达顺序执行，动作不会乱序）。
        | "PetControl"
        // `Preview`（预览窗标签，2026-11-14）：同样只发前端事件，不碰本机。
        | "Preview"
        // `ListPeers`（A13，2026-10-05）：纯读进程内的 peer 登记处，不写盘、不发请求 ⇒
        // 收进白名单。`SendMessage` **刻意不收** —— 它会改共享的收件箱（有副作用），
        // 与白名单「只收纯读工具」的口径不符。
        | "ListPeers"
        // M2 代码符号三件套（2026-12-08）：只读本地源文件 / 只查进程内索引缓存，
        // 不写盘、不发请求 ⇒ 与 `Read` / `Grep` 同级，收进并行白名单。
        // 三者共享的索引缓存在锁内只做内存读写，并发调用不会互相阻塞磁盘 IO。
        | "CodeOutline"
        | "FindSymbol"
        | "ReadSymbol"
    )
}

// `SendUserFile` / `PushNotification`（A13，2026-10-11）**刻意不进**上面这张只读并行白名单：
//   · 两件都要在 `main.rs` 的 `dispatch_tool` 里发 `system` 事件（卡片 / 通知），**串行执行**
//     才能保证事件与周围工具卡的出现顺序确定（并行批在 worker 线程里跑）；
//   · `PushNotification` 还要读写进程级节流时间戳（`LAST_PUSH_NOTIFICATION`），并发会绕过节流。
// 代价只是少一次并行 —— 它们的实际开销是 stat / 一次锁，可忽略。

// ── 分发 ─────────────────────────────────────────────────────────

/// 执行一个工具调用。Err 会成为 is_error=true 的 tool_result
/// （模型看得见，可自行纠正），而不是中断整轮对话。
/// 统一内部工具分发内核的安全闸（A-R4-1 / P-SANDBOX-1 §5）。
///
/// 放在 `tools::run` 的入口而不是只放在宿主审批循环里：Wave 2 的
/// `ToolGateway` 解包后同样落到 `run`，因此自动继承 R4 硬拒，不会因为换了
/// 一条分发路径就绕过 `state/` / 凭据路径。
///
/// 只拦 `Deny`：`Ask` 已由审批闸处理（批准后才会走到这里），这里再拦会把
/// 用户明确批准的操作也挡掉。沙箱降级提示**不进**系统提示词，只随单次
/// `tool_result` 尾部返回（见 `sandbox_exec` / `run_command_sandboxed`）。
pub(crate) fn r4_dispatch_gate(ctx: &Ctx, name: &str, input: &Value) -> Result<(), String> {
    match r4_preflight(ctx, name, input) {
        R4Preflight::Deny(reason) => Err(reason),
        _ => Ok(()),
    }
}

pub fn run(ctx: &Ctx, name: &str, input: &Value) -> Result<String, String> {
    r4_dispatch_gate(ctx, name, input)?;
    match name {
        // Wave 2 P-CLEAN-1：冻结前缀网关。op="call" 内部再走 `run`，因此目标工具的
        // R4 预检 / permissions.json / OS 沙箱与直接调用 100% 同源。
        "ToolGateway" => tool_gateway(ctx, input),
        "Read" => read(ctx, input),
        // `ImageMeasure`（§待办 3-19 第一步，2026-10-30）：确定性像素测量。
        // 只读 / 本地 / 免审批（不进 `needs_approval` / `gated_in_read_only`）。
        "ImageMeasure" => crate::image_measure::run(ctx, input),
        // `OcrImage`（CMD-113）：系统自带的 WinRT OCR（文字 + 每行像素包围盒）。
        // 判据与 `ImageMeasure` 完全相同：只读一个用户明确指定的本地图片、纯本地
        // ⇒ 免审批、不进 `gated_in_read_only`，也不写盘。
        "OcrImage" => crate::ocr_image::run(ctx, input),
        // `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）：按规格 JSON 画线 / 箭头 / 中文文本。
        // **写类** —— 要审批（见 `needs_approval`），只读档 / 计划相位由 `resolve_write_path`
        // 里的 `write_blocked` 直接拒；不进并行白名单。
        "ImageAnnotate" => crate::image_annotate::run(ctx, input),
        // `Screenshot`（§待办 3-28.5，2026-11-16）：抓虚拟桌面 / 像素矩形 → PNG 到临时目录。
        // **要审批**（隐私），计划相位也问（见 `needs_approval` / `gated_in_read_only`）；
        // 不写工作区，所以不走 `write_blocked`。
        "Screenshot" => crate::screenshot::run(ctx, input),
        // `ImageDiff`（§待办 3-28.5，2026-11-16）：golden 图逐像素比对，只读免审批。
        "ImageDiff" => crate::image_diff::run(ctx, input),
        "Write" => write(ctx, input),
        "Edit" => edit(ctx, input),
        // NotebookEdit（2026-10-11）：写类 —— 按 cell 编辑 `.ipynb`，拦法与 `Edit` 同源。
        "NotebookEdit" => notebook_edit(ctx, input),
        // ApplyPatch（CMD-040，2026-12-29）：多文件、一次事务。
        // 拦法与写类同源：`write_blocked` 先挡只读档 / 计划相位；**每个涉及路径**再过
        // `guard`（含 `Move to` 的目标 —— 否则「改到工作区外」只要写一条 Move 就绕过去了）。
        // 两阶段原子由 `apply_patch::apply` 保证：校验不全过 ⇒ 磁盘一个字节都不动。
        "ApplyPatch" => apply_patch(ctx, input),
        // SandboxExec（CMD-040，2026-12-29）：命令类。判据不在命令文本上，在内核令牌上
        // （AppContainer / 受限令牌 / job_only，三级如实降级）。实时输出与停止按钮走
        // `tool_output` / `shell_control`，与 `Cmd` 同一套（`main.rs` 的注册表按名字放行）。
        "SandboxExec" => sandbox_exec(ctx, input),
        // Wave 3 P-TERM-1：持久交互会话（经 ToolGateway 按需调用，不在 CleanCore 顶层）。
        // 起会话 / 键入 / 关闭都是「在用户机器上动手」，只读档 / 计划相位按写类直接拒。
        "TerminalStart" => match write_blocked(ctx, "TerminalStart") {
            Some(why) => Err(why),
            None => terminal_start(ctx, input),
        },
        "TerminalWrite" => match write_blocked(ctx, "TerminalWrite") {
            Some(why) => Err(why),
            None => terminal_write(input),
        },
        "TerminalRead" => terminal_read(input),
        "TerminalResize" => terminal_resize(input),
        "TerminalStop" => match write_blocked(ctx, "TerminalStop") {
            Some(why) => Err(why),
            None => terminal_stop(input),
        },
        // ComputerUse（CMD-041，2026-12-30）：后台浏览器。与 `WebBrowser` 的分工是
        // 「一次渲染 vs 一个活会话」；`main.rs` 会为首次落地发 `preview_open`，
        // 让预览窗自动切到那一帧。会话号写进结果的收尾行，方便多会话时对账。
        "ComputerUse" => {
            let out = crate::computer_use::run(input)?;
            let id = input
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("default");
            // 收尾行让模型一眼看到「还有几个会话活着」—— 忘了 close 就会一直占着内存。
            Ok(format!(
                "{out}\n[cu {id}; {} live session(s)]",
                crate::computer_use::active_sessions()
            ))
        }
        // DesktopUi（CMD-093，Stage 4B）：UIA 语义手。三件读动作（list_windows /
        // inspect_controls / snapshot）只读、免审批；`focus_window` 是可逆写，只读档 /
        // 计划相位按写类直接拒（读动作仍放行）。审批卡由 main.rs 逐 action 判，
        // 见 `desktop_ui_read_only_action`。
        "DesktopUi" => {
            let action = input.get("action").and_then(Value::as_str).unwrap_or("");
            if !crate::uia_hand::action_effect(action).is_read_only() {
                if let Some(why) = write_blocked(ctx, "DesktopUi") {
                    return Err(why);
                }
            }
            crate::uia_hand::run(ctx, input)
        }
        "Cmd" => cmd(ctx, input),
        "PowerShell" => powershell(ctx, input),
        "Glob" => glob(ctx, input),
        "Grep" => grep(ctx, input),
        // Wave 4 P-M4-DIFFUSE-1：语义检索只读本地 daemon（int8 + BM25 + 墨滴扩散）。
        // 免审批 / 只读档放行，与 `SessionSearch` 同级；不属于 MCP 桥工具。
        "SemanticSearch" => semantic_search(input),
        "WebSearch" => web_search(input),
        "WebFetch" => webfetch(input),
        // WebBrowser（2026-10-23，A13 最后一项）：**外部网络出口** —— 起本机无头 Edge/Chrome
        // 渲染一次、取跑完 JS 的 DOM。写盘只有一次性临时 profile（用完即删）；要审批、
        // 只读档也要问（见 `needs_approval` / `gated_in_read_only`）。
        "WebBrowser" => crate::webbrowser::run(input),
        "AskUserQuestion" => ask_user_question(input),
        "TodoWrite" => todo_write(input),
        // TaskPhase（2026-11-21）：只回回执、不碰本机；真正的效果在前端分节渲染。
        // `start` = 开一条「小待办任务」，`done` = 它的「小总结输出」。
        "TaskPhase" => task_phase(input),
        // PTC / Code Mode（§待办 3-28.15）：一次跑完多次只读调用。只读绑定 + 硬预算
        // 在 `ptc.rs` 里；外层审批在 `needs_approval`。开关关着时它不在工具表里，
        // 但这里仍保留分支 —— 手工构造的调用会走进 `ptc::run` 自己那道预算与白名单。
        "RunScript" => crate::ptc::run(ctx, input),
        // PetControl（桌宠动作，2026-10-10）：**不碰本机、不落盘、免审批** —— agent 侧只回一句
        // 回执，真正的效果由前端执行（见 `pet_control` 的函数注释）。
        "PetControl" => pet_control(input),
        // StickerSearch（Batch 21）：桌宠专用贴纸直链搜索 —— 只读网络，免审批。
        // 槽位闸在 `lib.rs` 的 `dispatch_tool`（非桌宠槽直接拒），这里只管实现。
        "StickerSearch" => crate::sticker_search::run(input),
        // Preview（预览窗标签，2026-11-14）：与 `PetControl` 同型 —— 效果全在前端，
        // 结构化载荷由 main.rs 发成 `system/preview_open`。
        "Preview" => preview_tab(input),
        // 多代理通信（A13，2026-10-05）：**无本机副作用** —— 只读写进程内的 peer 登记处，
        // 因此免审批、只读档放行（`needs_approval` / `gated_in_read_only` 里都没有它们）。
        "ListPeers" => list_peers(input),
        "SendMessage" => send_message(input),
        // SendUserFile / PushNotification（A13，2026-10-11）：效果全在前端（一张文件卡 / 一条
        // 桌面通知），这里只回回执；结构化载荷由 `main.rs` 的 `dispatch_tool` 发成 `system`
        // 事件（`tools.rs` 拿不到 `emit`）。两件都免审批（见 `needs_approval`）。
        "SendUserFile" => send_user_file(ctx, input).map(|(text, _)| text),
        "PushNotification" => push_notification(input).map(|(text, _)| text),
        // RepoMap（2026-10-14）：**只读、本地、免审批** —— 它只读工作区里的源文件、回一张
        // 符号骨架；不写盘、不发请求。按需调用 ⇒ 不进固定前缀（见下方实现段注释）。
        "RepoMap" => repo_map(ctx, input),
        // M2 代码符号三件套（2026-12-08）：只读本地源码，不写盘、不发请求 ⇒ 与 `Read` /
        // `Grep` 同级（免审批、只读档放行）。开关 `LUNAC_CODE_SYMBOLS=off` 时它们不在
        // 工具表里；这里保留分支只是让手工构造的调用得到明确结果，而不是 "Unknown tool"。
        "CodeOutline" => code_outline(ctx, input),
        "FindSymbol" => find_code_symbol(ctx, input),
        "ReadSymbol" => read_code_symbol(ctx, input),
        // LSP（2026-10-23，A13 剩余能力）：**只读、本地、免审批** —— 起本机语言服务器取
        // 一个文件的诊断。不写用户文件、不发网络请求；没装服务器时回 JSON（reason=no-server），
        // 不抛硬错误（见 `lsp.rs` 文件头）。
        "LSP" => crate::lsp::run(ctx, input),
        // CronCreate / CronDelete（2026-10-17 阶段 1）：都写 `<LUNAC_CRON_DIR>\cron.json`，
        // 只读档 / 计划相位下按写类直接拒（与 `Write` 同源）。`CronCreate` 还需要用户审批
        // （见 `needs_approval`）；`CronDelete` 免审批（幂等，只删本地定义）。
        "CronCreate" => match write_blocked(ctx, "CronCreate") {
            Some(why) => Err(why),
            None => cron_create(ctx, input),
        },
        "CronDelete" => match write_blocked(ctx, "CronDelete") {
            Some(why) => Err(why),
            None => cron_delete(input),
        },
        // CronList（2026-10-17 阶段 0/1）：**只读、免审批** —— 只读 `LUNAC_CRON_DIR` 下的
        // `cron.json` + `cron-state.json` 并合并；不写盘、不触发任何执行。输出恒为 JSON 文本。
        "CronList" => cron_list(input),
        // TaskEnqueue / TaskCancel / TaskList（2026-10-22，S2 通用任务队列）：
        // 前两件是写类（只读档 / 计划相位按写类直接拒），TaskEnqueue 还要审批卡；
        // TaskList 只读、免审批。
        "TaskEnqueue" => match write_blocked(ctx, "TaskEnqueue") {
            Some(why) => Err(why),
            None => task_enqueue(ctx, input),
        },
        "TaskCancel" => match write_blocked(ctx, "TaskCancel") {
            Some(why) => Err(why),
            None => task_cancel(input),
        },
        "TaskList" => task_list(input),
        // ImageGen（A13，2026-10-03）：**写类** —— 它往 `temp\images\` 落图。
        // 只读档 / 计划相位的拦法与 Write 同源（`write_blocked`），但**不**进
        // `gated_in_read_only`：只读档下它该被**拒绝**，而不是「问了再做」。
        "ImageGen" => match write_blocked(ctx, "ImageGen") {
            Some(why) => Err(why),
            None => crate::image::run(input),
        },
        // EnterWorktree / ExitWorktree（A13，2026-10-11）：**写类** —— 会改仓库状态
        // （建 worktree + 分支、切换有效工作目录）。只读档 / 计划相位的拦法与 Write 同源
        // （`write_blocked`），不进 `gated_in_read_only`（只读档该直接拒，而不是「问了再做」）。
        "EnterWorktree" => match write_blocked(ctx, "EnterWorktree") {
            Some(why) => Err(why),
            None => enter_worktree(ctx, input),
        },
        "ExitWorktree" => match write_blocked(ctx, "ExitWorktree") {
            Some(why) => Err(why),
            None => exit_worktree(ctx),
        },
        // SetWorkspace（2026-12-01）：不写磁盘，但改工作区边界；审批卡由 main.rs 的
        // needs_approval 负责，这里只做「路径存在 + 不在 worktree 内」的落地校验。
        "SetWorkspace" => set_workspace(ctx, input),
        other => Err(format!("Unknown tool: {other}")),
    }
}

/// 工具参数摘要：单行、截断、**脱敏** —— 供日志使用。
/// 参数里可能带 API key（WebSearch）或整段文件内容（Write），不脱敏就等于
/// 把凭据写进日志文件，用户一贴出来就泄漏了。
pub fn summarize_args(input: &Value) -> String {
    let raw = input.to_string();
    let masked = crate::log::mask_secrets(&raw);
    crate::log::truncate_chars(&masked, 400).replace(['\r', '\n'], " ")
}

// ── 路径解析与越界拦截 ───────────────────────────────────────────

fn str_arg(input: &Value, key: &str) -> Result<String, String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("missing required parameter \"{key}\""))
}

/// 词法规范化（不要求路径存在，故不能用 canonicalize）：
/// 去掉 `.` 与 `..`，避免 `..\..\` 绕过工作区前缀判断。
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve(ctx: &Ctx, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        normalize(p)
    } else {
        normalize(&effective_cwd(ctx).join(p))
    }
}

/// 当前**有效工作目录**：进了 worktree 就是它，否则就是进程工作区根 `cwd`（见 `Ctx::worktree`）。
///
/// 只用于「相对路径解析 / shell 工作目录 / 默认遍历根」这三类**寻址**用途；
/// **不用于** [`guard`] —— 边界恒为 `cwd` + `add_dirs`。worktree 落在数据根
/// （`<exe 根>\temp\worktrees`，见 [`worktree_root`]），那**不在 `cwd` 之内**，
/// 由启动时并进的 `add_dirs` 放行（与 `output_dir` / `image_dir` 同法）；
/// 原始工作区里的文件也照旧可达。
/// 有效工作目录（相对路径解析 / shell 落点）：worktree 覆盖 > 会话工作区覆盖 > 进程 cwd。
fn effective_cwd(ctx: &Ctx) -> PathBuf {
    if let Some(dir) = ctx.worktree.lock().ok().and_then(|g| g.clone()) {
        return dir;
    }
    if let Some(dir) = ctx.workspace.lock().ok().and_then(|g| g.clone()) {
        return dir;
    }
    ctx.cwd.clone()
}

// ── 子目录记忆懒加载的「触达判据」（2026-10-12，§待办 3-1a 子目录级）──────
//
// 背景：agent **没有**「此刻在动哪个目录」的状态（工具只收到显式路径），而子目录记忆
// 只能**懒加载**（碰到才注、且只进可变层，绝不动固定前缀 —— 见 main.rs）。所以判据收在
// 「一次工具调用**显式带**的路径 → 它所属的目录」这一处，纯函数、可判定、可单测。

/// 审批回包里指示「本次会话允许该目录」的控制字段。
pub(crate) const SESSION_OUTSIDE_GRANT_FIELD: &str = "sessionAllowOutsideWorkspace";

/// 从审批回传的 `updatedInput` 里消费「本次会话允许该目录」标记。
/// 返回 true 时调用方应把原输入（或剩余输入）继续交给工具执行。
pub(crate) fn consume_session_outside_grant(input: &mut Value) -> bool {
    let Some(obj) = input.as_object_mut() else {
        return false;
    };
    let mut granted = false;
    for key in [
        SESSION_OUTSIDE_GRANT_FIELD,
        "session_allow_outside_workspace",
        "allowOutsideWorkspaceForSession",
    ] {
        if let Some(v) = obj.remove(key) {
            if v.as_bool() == Some(true) || v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                granted = true;
            }
        }
    }
    granted
}

fn session_allowed_roots_snapshot(ctx: &Ctx) -> Vec<PathBuf> {
    ctx.session_allowed_roots
        .lock()
        .map(|roots| roots.clone())
        .unwrap_or_default()
}

/// 路径是否落在会话级外部目录白名单内（复用 `path_is_within`）。
pub(crate) fn path_in_session_allowed_roots(ctx: &Ctx, path: &Path) -> bool {
    session_allowed_roots_snapshot(ctx)
        .iter()
        .any(|root| path_is_within(path, root))
}

/// 把一个外部目录根加入本会话白名单（去重；调用方负责不把敏感硬红线传进来）。
pub(crate) fn grant_session_allowed_root(ctx: &Ctx, root: &Path) {
    let lexical = normalize(&strip_verbatim(root));
    let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
    if let Ok(mut roots) = ctx.session_allowed_roots.lock() {
        if !roots.iter().any(|existing| path_is_within(&canonical, existing)) {
            roots.push(canonical);
        }
    }
}

fn grant_root_for_path(path: &Path, kind: Option<PathKind>) -> PathBuf {
    match kind {
        Some(PathKind::Dir) => path.to_path_buf(),
        Some(PathKind::File) => path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf()),
        None => {
            if path.is_dir() {
                path.to_path_buf()
            } else {
                path.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| path.to_path_buf())
            }
        }
    }
}

fn session_grant_targets_for_call(ctx: &Ctx, name: &str, input: &Value) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    match name {
        "Cmd" | "PowerShell" | "SandboxExec" => {
            if let Some(command) = input.get("command").and_then(Value::as_str) {
                for path in r4_context(ctx).command_paths(command) {
                    targets.push(grant_root_for_path(&path, None));
                }
            }
            if let Some(raw) = input.get("cwd").and_then(Value::as_str) {
                let raw = raw.trim();
                if !raw.is_empty() {
                    let path = resolve(ctx, raw);
                    targets.push(grant_root_for_path(&path, Some(PathKind::Dir)));
                }
            }
        }
        _ => {
            let key = match name {
                "Read" | "Write" | "Edit" | "SendUserFile" | "LSP" => Some("file_path"),
                "NotebookEdit" => Some("notebook_path"),
                "CodeOutline" | "ReadSymbol" | "Glob" | "Grep" | "ListDir" | "RepoMap" => {
                    Some("path")
                }
                "FindSymbol" => Some("scope"),
                _ => path_arg_key(name),
            };
            if let Some(key) = key {
                if let Some(raw) = input.get(key).and_then(Value::as_str) {
                    let raw = raw.trim();
                    if !raw.is_empty() {
                        let path = resolve(ctx, raw);
                        let kind = match name {
                            "Read" | "Write" | "Edit" | "SendUserFile" | "LSP"
                            | "NotebookEdit" | "CodeOutline" | "ReadSymbol" => Some(PathKind::File),
                            "Glob" | "Grep" | "FindSymbol" | "ListDir" | "RepoMap" => {
                                Some(PathKind::Dir)
                            }
                            _ => path_arg_kind(name),
                        };
                        targets.push(grant_root_for_path(&path, kind));
                    }
                }
            }
        }
    }
    targets
}

/// 根据被批准的工具调用，推导并记录「本次会话允许该目录」的目标根目录。
pub(crate) fn grant_session_outside_for_call(ctx: &Ctx, name: &str, input: &Value) {
    for target in session_grant_targets_for_call(ctx, name, input) {
        if sensitive_hard_redline(&target).is_none() {
            grant_session_allowed_root(ctx, &target);
        }
    }
}

/// 该调用是否已被会话级外部目录白名单完全覆盖（用于跳过重复审批卡）。
pub(crate) fn session_grant_covers_call(ctx: &Ctx, name: &str, input: &Value) -> bool {
    let roots = session_allowed_roots_snapshot(ctx);
    if roots.is_empty() {
        return false;
    }
    let targets = session_grant_targets_for_call(ctx, name, input);
    !targets.is_empty()
        && targets.iter().all(|target| {
            sensitive_hard_redline(target).is_none()
                && roots.iter().any(|grant| path_is_within(target, grant))
        })
}

/// 一次「文件类」工具调用的路径参数语义：`File` = 值指向文件（取父目录）；`Dir` = 值本身是目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    File,
    Dir,
}

/// 子目录记忆的**深度上限**（触碰目录相对 cwd 的层数）。防御异常深的路径；正常项目远到不了。
pub const MAX_SUBDIR_MEMORY_DEPTH: usize = 8;

/// 工具名 → 其路径参数的语义（`None` = 这次调用**不指向任何目录**，即不算「触碰」）。
///
/// **触发判据（可判定、可解释，写进文档）**：只认**显式路径参数**的这几件 ——
///   · `Read` / `Write` / `Edit` / `SendUserFile`：`file_path`（文件 ⇒ 取父目录）；
///   · `NotebookEdit`：`notebook_path`（文件 ⇒ 取父目录）；
///   · `Glob` / `Grep`：`path`（根目录，缺省 = 工作目录 ⇒ 等于 cwd、自然不合格）。
/// **刻意不解析 `Cmd` / `PowerShell` 的命令行**（`cd` 藏在字符串里、无法可靠判定），
/// 故 shell 一律不改「当前触达目录」——它是可判定性与安全性的取舍，写进 docs/todo.md §3-1a。
pub fn path_arg_kind(name: &str) -> Option<PathKind> {
    match name {
        "Read" | "Write" | "Edit" | "NotebookEdit" | "SendUserFile" => Some(PathKind::File),
        // M2 代码符号工具：Outline / ReadSymbol 指向一个文件；FindSymbol 的 scope 是目录。
        "CodeOutline" | "ReadSymbol" => Some(PathKind::File),
        "Glob" | "Grep" | "FindSymbol" => Some(PathKind::Dir),
        _ => None,
    }
}

/// 该工具调用里路径参数的键名（与 `path_arg_kind` 同源，一一对应）。
pub fn path_arg_key(name: &str) -> Option<&'static str> {
    match name {
        "Read" | "Write" | "Edit" | "SendUserFile" => Some("file_path"),
        "NotebookEdit" => Some("notebook_path"),
        "CodeOutline" | "ReadSymbol" => Some("path"),
        "Glob" | "Grep" => Some("path"),
        "FindSymbol" => Some("scope"),
        _ => None,
    }
}

/// 一次工具调用「被触碰的目录」的**绝对路径**（`None` = 不指向目录 / 无路径参数 / 空路径）。
/// 文件类取父目录、目录类取自身；相对路径按 `cwd` 解析（与工作区根同源，不含 worktree 覆盖 ——
/// 见 `eligible_subdir` 里「边界恒为 cwd」的说明）。
pub fn touched_dir(cwd: &Path, name: &str, input: &Value) -> Option<PathBuf> {
    let key = path_arg_key(name)?;
    let raw = input.get(key)?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let p = Path::new(raw);
    let p = if p.is_absolute() {
        normalize(p)
    } else {
        normalize(&cwd.join(p))
    };
    match path_arg_kind(name)? {
        PathKind::File => p.parent().map(Path::to_path_buf),
        PathKind::Dir => Some(p),
    }
}

/// 触碰到的目录是不是一个**够格的「子目录」**（可注入真值的纯判据，便于单测）。
///
/// 三条同时成立才算：
///   ① 在 `cwd` **之内**且**不等于** `cwd`（严格更深）—— 向上那一层（cwd 及父级）由固定前缀负责；
///   ② 相对 `cwd` 的**任一层目录名**都不在忽略名单 `SKIP_DIRS` 里（`.git` / `node_modules` /
///      `target` … ⇒ 连它们的子目录也一并跳过，不只看最后一段）；
///   ③ 层数 ≤ `MAX_SUBDIR_MEMORY_DEPTH`。
pub fn eligible_subdir(cwd: &Path, dir: &Path) -> bool {
    let Ok(rel) = dir.strip_prefix(cwd) else {
        return false;
    };
    if rel.as_os_str().is_empty() {
        return false; // 就是 cwd 本身
    }
    let comps: Vec<Component> = rel.components().collect();
    if comps.len() > MAX_SUBDIR_MEMORY_DEPTH {
        return false;
    }
    !comps.iter().any(|c| match c {
        Component::Normal(n) => n
            .to_str()
            .map(|s| SKIP_DIRS.iter().any(|d| s.eq_ignore_ascii_case(d)))
            .unwrap_or(false),
        _ => false,
    })
}

/// 工作区锁生效时，路径必须落在 cwd 或 `--add-dir` 之内。
///
/// CMD-028 P0-6：判据改用 [`path_is_within`]（Windows 大小写不敏感 + 剥 `\\?\` +
/// canonicalize 已存在祖先）。原来两侧都走 `Path::starts_with`：
///   · 用户配的 `--add-dir D:\Work` 与磁盘上真实的 `d:\work` 拼法不同时，**该放行的被拒**；
///   · 反过来，`\\?\D:\Work\x` 这类 canonicalize 产物与 `D:\Work` 组件对不上时，
///     前缀判断失效 —— 这条方向是**越界放行**，比前者严重得多。
fn guard(ctx: &Ctx, path: &Path) -> Result<(), String> {
    if let Some(rule) = sensitive_hard_redline(path) {
        return Err(redline_error(path, rule));
    }
    let switched = ctx
        .workspace
        .lock()
        .ok()
        .map(|g| g.is_some())
        .unwrap_or(false);
    // 起手没配工作区 = 全系统可访问；但模型通过 SetWorkspace 明确切到某个项目后，
    // 即使原进程是「未锁」档，也把边界收到新工作区（否则预览是只读、agent 却能写满盘）。
    if !ctx.locked && !switched {
        return Ok(());
    }
    let root = effective_cwd(ctx);
    let inside = std::iter::once(&root)
        .chain(ctx.add_dirs.iter())
        .any(|root| path_is_within(path, root));
    // 技能目录是**用户明确要 AI 能写**的那一个例外（见 `inside_skills_dir`）。
    // 会话级外部目录白名单由用户审批卡授权，同样直接放行（敏感红线已在函数开头拦掉）。
    let session_allowed = path_in_session_allowed_roots(ctx, path);
    if inside || session_allowed || inside_skills_dir(path) {
        Ok(())
    } else {
        Err(format!(
            "Access denied: {} is outside the workspace ({})",
            path.display(),
            root.display()
        ))
    }
}

/// 不可逾越的敏感硬红线（`docs/forbidden.md` §禁用 1 / §禁用 7）。
///
/// **任何档位、任何审批结果都拒绝** —— `bypassPermissions` 也不例外：
///   · Lunac 安装根下的 `config\`（含 `ai.json` 里的 API Key）与 `Modules\`；
///   · 用户 `.ssh\` / `.aws\` / `.gnupg\`。
///
/// 返回命中的规则名（审计与拒绝文案共用）；未命中返回 `None`。
/// 判据与 [`path_is_within`] 同源（大小写不敏感 + 剥 `\\?\` + canonicalize 已存在祖先），
/// **不新造第二套路径归一**（`forbidden.md` §禁用 62）。
pub(crate) fn sensitive_hard_redline(path: &Path) -> Option<&'static str> {
    let target = normalize(&strip_verbatim(path));
    if let Some(root) = crate::install_root_dir() {
        let root = normalize(&strip_verbatim(&root));
        // 只认绝对根：相对路径（测试里常见的 marker）没有「安装根」语义，不能误伤。
        if root.is_absolute() {
            for (name, rule) in [
                ("config", "r4:hard-redline:lunac-config"),
                ("Modules", "r4:hard-redline:lunac-modules"),
            ] {
                let dir = normalize(&strip_verbatim(&root.join(name)));
                if path_is_within(&target, &dir) {
                    return Some(rule);
                }
            }
        }
    }
    // `LUNAC_AI_CONFIG` 可以指到安装根之外：那份文件同样含 API Key，一起拦。
    // 同样只认绝对路径（相对值没有确定的落点）。
    if let Some(config) = crate::ai_config_file() {
        if config.is_absolute() {
            let config = normalize(&strip_verbatim(&config));
            if path_is_within(&target, &config) {
                return Some("r4:hard-redline:lunac-config");
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let profile = PathBuf::from(profile);
        for (name, rule) in [
            (".ssh", "r4:hard-redline:ssh-keys"),
            (".aws", "r4:hard-redline:aws-credentials"),
            (".gnupg", "r4:hard-redline:gnupg-home"),
        ] {
            let dir = normalize(&strip_verbatim(&profile.join(name)));
            if path_is_within(&target, &dir) {
                return Some(rule);
            }
        }
    }
    None
}

/// 敏感硬红线的统一拒绝文案（模型要能分清「界外可审批」与「红线永不可碰」）。
fn redline_error(path: &Path, rule: &str) -> String {
    format!(
        "Access denied: {} is a protected directory ({rule}). Lunac config/ (API keys), Modules/, \
         and the user's .ssh/.aws/.gnupg are never readable or writable by the agent, in every \
         approval mode (including bypassPermissions).",
        path.display()
    )
}

/// 路径是否落在**技能目录**之内（CMD-047A：`LUNAC_AI_EXTENSIONS_DIR`，回退
/// `LUNAC_SKILLS_DIR` = `<exe 根>\skills` / `<exe 根>\plugin-data\ai\extensions`）。
///
/// **为什么单独开这道口子**（2026-10-06，q3 第 5 步）：用户 2026-10-05 明确要
/// 「让 AI 在运行时自行查找或生成 skill，**动手前提醒用户**」。未锁工作区时这本来就成立
/// （工作区之外的 `Write` 照旧弹审批卡）；但**设了工作区**之后 `guard` 会**硬拒**
/// （不是弹卡）⇒ AI 连问都问不到，只剩一句干巴巴的 `Access denied`，与用户的诉求正好相反。
///
/// ⚠️ 这里**只放行、不代替审批**：`Write` / `Edit` 在 [`needs_approval`] 里**恒真**
/// （与路径无关），所以写技能文件照常走审批卡 —— 用户点头才落盘。这正是「动手前提醒」
/// 的落点；**不许**把它改成静默写入。
///
/// 判据与 `guard` 主路径同一条口径：**词法规范化后按组件比**。`resolve` 已经去过 `.` / `..`，
/// 所以 `<exe 根>\skills\..\config\ai.json` 会先被化成 `<exe 根>\config\ai.json`，落不进这里。
fn inside_skills_dir(path: &Path) -> bool {
    let Some(dir) = crate::extensions_dir() else {
        return false;
    };
    path_is_within(path, &dir)
}

/// 「`path` 是否在 `root` 之内」的**纯判据**（抽出来是为了能单测，且不碰进程级环境变量）。
///
/// CMD-028 P0-6：原来的实现是 `path.starts_with(normalize(root))` —— 在 Windows 上这是
/// **三条真实的绕过**：
///   ① **大小写**：`Path::starts_with` 逐组件做**字节**比较，而 NTFS 大小写不敏感。
///      `--add-dir D:\Work` 配上真实存在的 `d:\work\secret.txt` ⇒ 判成「不在工作区」，
///      于是 `guard` 该放行的拒绝了；反过来配 `d:\work`、给 `D:\WORK\x` 时，某些调用点
///      把「不在」当「不受管」，就是**越界**。两种错方向都出现，所以不能靠字节比；
///   ② **`\\?\` 前缀**：canonicalize 在 Windows 上返回 `\\?\D:\a\b`。
///      一侧带前缀、另一侧不带（`D:\a\b`）时组件对不上 ⇒ 前缀判断直接失效；
///   ③ **8.3 短名 / 符号链接**：`PROGRA~1` 与 `Program Files` 是同一目录，词法比不出来。
///
/// 处理口径（不引新依赖，全部在现有能力内）：
///   · `\\?\UNC\srv\share` → `\\srv\share`、`\\?\D:\x` → `D:\x`（剥掉扩展前缀）；
///   · 两边各取**已存在的最深祖先**做 `canonicalize`（这一步解决短名 / 符号链接 /
///     大小写），再拼回不存在的尾巴（词法规范化）。路径多半还不存在（`Write` 的目标），
///     所以不能直接 canonicalize 整条；
///   · 最后逐组件 **ASCII 不区分大小写**比较（Windows 的卷语义；不做 Unicode 折叠 ——
///     文件名比较上那会引入比它解决的问题更多的不确定性）。
pub(crate) fn path_is_within(path: &Path, root: &Path) -> bool {
    within_components(path, root)
}

/// `path_is_within` 的实现主体（纯函数）。
fn within_components(path: &Path, root: &Path) -> bool {
    let root = normalize(&strip_verbatim(root));
    if root.as_os_str().is_empty() {
        return false;
    }
    let path = normalize(&strip_verbatim(path));
    // 先试词法（快路径，绝大多数调用点两边都存在且大小写一致）
    if components_prefix_eq(&path, &root) {
        return true;
    }
    // 再试「真实路径」：把两边各自**已存在的最深祖先** canonicalize 后重比一次。
    let (rp, rr) = (canonical_prefix(&path), canonical_prefix(&root));
    rp.as_deref()
        .zip(rr.as_deref())
        .map(|(p, r)| components_prefix_eq(p, r))
        .unwrap_or(false)
}

/// 剥掉 Windows 的扩展长度前缀：`\\?\D:\a` → `D:\a`，`\\?\UNC\srv\s` → `\\srv\s`。
fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    if let Some(rest) = s.strip_prefix(r"\??\") {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

/// 逐组件的**大小写不敏感**前缀比较。
///
/// 不用 `Path::starts_with`：它对 `OsStr` 做字节比较。这里按组件比、两边转成小写
/// （Windows 文件名比较的既成口径）。
fn components_prefix_eq(path: &Path, root: &Path) -> bool {
    let p: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let r: Vec<String> = root
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    !r.is_empty() && p.len() >= r.len() && p[..r.len()] == r[..]
}

/// 把**已存在的最深祖先** canonicalize，再拼回不存在的尾巴。
///
/// 返回 `None` = 连根都不存在（那就没法谈「真实路径」，交给词法结果）。
/// 为什么要它：`D:\PROGRA~1\x` 与 `D:\Program Files\x` 是同一个位置，
/// 只有 `canonicalize` 能把它折成同一个字符串 —— 否则 8.3 短名就是一条绕过。
fn canonical_prefix(p: &Path) -> Option<PathBuf> {
    let mut cur = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            let mut out = strip_verbatim(&real);
            for t in tail.iter().rev() {
                out.push(t);
            }
            return Some(normalize(&out));
        }
        let parent = cur.parent()?.to_path_buf();
        {
            let name = cur.file_name()?;
            tail.push(name.to_os_string())
        }
        cur = parent;
    }
}

// ── 读禁目录（2026-10-13，桌宠模型目录保护）─────────────────────────

/// 路径是否落在任一**读禁目录**之内（命中返回该目录的归一化路径，供错误信息用）。
///
/// 与 [`path_is_within`] **同源**（大小写不敏感 + 剥 `\\?\` + canonicalize 已存在祖先）——
/// **不新造第二套路径归一**（见 `forbidden.md` §禁用 62）。空目录项一律跳过。
///
/// CMD-028 P0-6 之前的实现是 `path.starts_with(normalize(root))`：`LUNAC_DENY_READ_DIRS`
/// 里写的 `D:\ws\PetModels`、工具的 `Read` 传 `d:\ws\petmodels\a.txt`，字节不等 ⇒
/// **禁读目录被整个绕过**。这条闸保护的是桌宠模型目录，绕过就真的读到用户私有文件了。
fn in_deny_read_dirs(dirs: &[PathBuf], path: &Path) -> Option<PathBuf> {
    dirs.iter().find_map(|root| {
        let normalized = normalize(&strip_verbatim(root));
        (path_is_within(path, &normalized)).then_some(normalized)
    })
}

// ── R4：AI 对话落盘契约与自动审批零越界护栏 ─────────────────────────
//
// 与 `crates/lunac-core/src/policy.rs` 的 R4 矩阵同源，但 core-agent 是独立二进制，
// 不引入 lunac-core 依赖（R1 的体积/启动纪律），所以这里保留一份**宿主层硬执行**：
//   · config/ai/*           → 只读，写一律拒；
//   · state/ai/* + chat.db / mind.db → 仅宿主可写；
//   · cache/tool-outputs/*  → 允许临时落盘；
//   · logs/plugins/ai/*     → 允许追加日志；
//   · 用户任务写           → 仅绑定工作区或 <root>/workspace/default。
// 以及 5 道硬防线：canonicalize + junction 逃逸、不可覆盖敏感路径黑名单、高危命令硬拒、
// Job Object 进程树（Cmd/PowerShell 的 run_shell 已强制 `process_tree`）、100% 追加审计。
// 这些判定**不看 `LUNAC_RUN_MODE`**：auto 只影响审批通道，永远不能绕过这里。

fn r4_system_root() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// R4 的根上下文：安装根 + 当前绑定工作区 + `--add-dir` 注入的额外根。
///
/// 2026-12-12：具体分区判定搬到 `r4-zones`（与 `lunac-core::policy` 共用一张表），
/// 这里只负责把 `Ctx` 映射成绝对路径。安装根不再写死 `D:\Lunac`。
fn r4_context(ctx: &Ctx) -> r4_zones::Context {
    let root = crate::install_root_dir()
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| effective_cwd(ctx));
    r4_zones::Context::new(root, effective_cwd(ctx), ctx.add_dirs.clone())
}

/// R4 写判定：返回 `(allow, matched_rule, target_canonical)`。
///
/// `Ask` 在执行侧按“已由审批闸放行”处理（真正的强制点在 `lib.rs` 的
/// `r4_preflight`：auto / 无人值守档会把 `Ask` 直接拒掉，绝不让它静默落盘）。
fn r4_write_decision(ctx: &Ctx, path: &Path) -> (bool, &'static str, String) {
    let lexical = normalize(&strip_verbatim(path));
    let canonical = canonical_prefix(&lexical).unwrap_or_else(|| lexical.clone());
    let target = canonical.to_string_lossy().to_string();
    // E8.5：敏感硬红线优先于 zone 表 —— `config\` 的**读**在 zone 里是 Allow，
    // 但它含 API Key，任何档位都不许静默读写。
    if let Some(rule) = sensitive_hard_redline(&canonical) {
        return (false, rule, target);
    }
    let verdict = r4_context(ctx).classify_path(r4_zones::Kind::Write, &canonical);
    let allow = verdict.access != r4_zones::Access::Deny;
    (allow, verdict.rule, target)
}

/// 写类工具的统一 R4 预检。审批闸在弹卡 / 自动放行**之前**调用它：
///   * `Deny`  ⇒ 不弹卡，直接拒绝；
///   * `Ask`   ⇒ 强制人工确认（auto 档与无人值守档都不放行）；
///   * `Allow` ⇒ 交给原有审批逻辑（写类仍会弹普通审批卡）。
///
/// 与执行侧的 [`r4_write_decision`] 使用同一张 zone 表，避免“先批准、后拒绝”。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum R4Preflight {
    Allow,
    Ask(String),
    Deny(String),
}

fn r4_path_verdict_kind(ctx: &Ctx, raw: &str, kind: r4_zones::Kind) -> Option<r4_zones::Verdict> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = resolve(ctx, raw);
    let lexical = normalize(&strip_verbatim(&path));
    let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
    Some(r4_context(ctx).classify_path(kind, &canonical))
}

fn r4_path_verdict(ctx: &Ctx, raw: &str) -> Option<r4_zones::Verdict> {
    r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Write)
}

fn r4_worst(current: Option<r4_zones::Verdict>, next: r4_zones::Verdict) -> Option<r4_zones::Verdict> {
    match current {
        Some(current) if current.access >= next.access => Some(current),
        _ => Some(next),
    }
}

// ── M5 `permissions.json`（执行侧最小面）─────────────────────────────
//
// 与 `crates/lunac-core/src/policy.rs` 同一份文件格式（camelCase）：
// `<root>/config/permissions.json` + `<workspace>/.lunac/permissions.json`。
// core-agent 不依赖 lunac-core（R1 体积纪律），所以这里只实现**执行必需**的
// 维度：outside_read / outside_write / network_* / command_* / protected_paths。
// 合并规则与宿主一致：项目级默认只能收紧；只有全局 `allowRelax: true` 才允许放宽。

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
enum R4NetworkMode {
    #[default]
    AllowAll,
    Allowlist,
    DenyAll,
}

#[derive(Clone, Debug, Default)]
struct R4Permissions {
    outside_read: Option<r4_zones::Access>,
    outside_write: Option<r4_zones::Access>,
    network_mode: Option<R4NetworkMode>,
    network_allow_domains: Vec<String>,
    command_whitelist: Vec<String>,
    command_blacklist: Vec<String>,
    protected_paths: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct R4PolicyFile {
    allow_relax: bool,
    values: R4Permissions,
}

const R4_BUILTIN_NETWORK_DOMAINS: &[&str] = &[
    "api.anthropic.com",
    "api.deepseek.com",
    "api.openai.com",
    "crates.io",
    "fonts.googleapis.com",
    "github.com",
    "localhost",
    "pypi.org",
    "raw.githubusercontent.com",
    "registry.npmjs.org",
    "static.crates.io",
    "127.0.0.1",
    "::1",
];

fn r4_json_field<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

fn r4_parse_access(value: &Value) -> Option<r4_zones::Access> {
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "allow" => Some(r4_zones::Access::Allow),
        "ask" => Some(r4_zones::Access::Ask),
        "deny" => Some(r4_zones::Access::Deny),
        _ => None,
    }
}

fn r4_parse_network_mode(value: &Value) -> Option<R4NetworkMode> {
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "allow_all" | "allowall" => Some(R4NetworkMode::AllowAll),
        "allowlist" | "allow_list" => Some(R4NetworkMode::Allowlist),
        "deny_all" | "denyall" => Some(R4NetworkMode::DenyAll),
        _ => None,
    }
}

fn r4_string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn r4_read_policy_file(path: &Path) -> Option<R4PolicyFile> {
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let mut out = R4PolicyFile {
        allow_relax: r4_json_field(&value, "allowRelax", "allow_relax")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ..R4PolicyFile::default()
    };
    out.values.outside_read = r4_json_field(&value, "outsideRead", "outside_read")
        .and_then(r4_parse_access);
    out.values.outside_write = r4_json_field(&value, "outsideWrite", "outside_write")
        .and_then(r4_parse_access);
    out.values.network_mode = r4_json_field(&value, "networkMode", "network_mode")
        .and_then(r4_parse_network_mode);
    out.values.network_allow_domains =
        r4_json_field(&value, "networkAllowDomains", "network_allow_domains")
            .map(r4_string_list)
            .unwrap_or_default();
    out.values.command_whitelist =
        r4_json_field(&value, "commandWhitelist", "command_whitelist")
            .map(r4_string_list)
            .unwrap_or_default();
    out.values.command_blacklist =
        r4_json_field(&value, "commandBlacklist", "command_blacklist")
            .map(r4_string_list)
            .unwrap_or_default();
    out.values.protected_paths = r4_json_field(&value, "protectedPaths", "protected_paths")
        .map(r4_string_list)
        .unwrap_or_default();
    Some(out)
}

fn r4_merge_access(
    global: Option<r4_zones::Access>,
    project: Option<r4_zones::Access>,
    relax: bool,
) -> r4_zones::Access {
    let mut current = global.unwrap_or(r4_zones::Access::Ask);
    if let Some(candidate) = project {
        if relax || candidate >= current {
            current = candidate;
        }
    }
    current
}

/// Load and merge the two `permissions.json` layers. `None` = no file at all,
/// so callers keep the pre-M5 behaviour (zero new false blocks on fresh installs).
fn r4_merge_permissions(
    global: Option<R4PolicyFile>,
    project: Option<R4PolicyFile>,
) -> Option<R4Permissions> {
    if global.is_none() && project.is_none() {
        return None;
    }
    let relax = global.as_ref().map(|file| file.allow_relax).unwrap_or(false);
    let global_values = global.map(|file| file.values).unwrap_or_default();
    let project_values = project.map(|file| file.values).unwrap_or_default();

    let mut out = R4Permissions {
        outside_read: Some(r4_merge_access(
            global_values.outside_read,
            project_values.outside_read,
            relax,
        )),
        outside_write: Some(r4_merge_access(
            global_values.outside_write,
            project_values.outside_write,
            relax,
        )),
        ..R4Permissions::default()
    };

    let mut network_mode = global_values.network_mode.unwrap_or(R4NetworkMode::AllowAll);
    if let Some(candidate) = project_values.network_mode {
        if relax || candidate >= network_mode {
            network_mode = candidate;
        }
    }
    out.network_mode = Some(network_mode);
    out.network_allow_domains = R4_BUILTIN_NETWORK_DOMAINS
        .iter()
        .map(|domain| domain.to_string())
        .collect();
    out.network_allow_domains.extend(global_values.network_allow_domains);
    if relax {
        out.network_allow_domains.extend(project_values.network_allow_domains);
    }
    out.command_whitelist = global_values.command_whitelist;
    if relax {
        out.command_whitelist.extend(project_values.command_whitelist);
    }
    out.command_blacklist = global_values.command_blacklist;
    out.command_blacklist.extend(project_values.command_blacklist);
    out.protected_paths = global_values.protected_paths;
    out.protected_paths.extend(project_values.protected_paths);
    Some(out)
}

fn r4_permissions(ctx: &Ctx) -> Option<R4Permissions> {
    let workspace = effective_cwd(ctx);
    let global_path =
        crate::install_root_dir().map(|root| root.join("config").join("permissions.json"));
    let project_path = workspace.join(".lunac").join("permissions.json");
    let global = global_path.as_deref().and_then(r4_read_policy_file);
    let project = r4_read_policy_file(&project_path);
    r4_merge_permissions(global, project)
}

fn r4_protected_hit(
    ctx: &Ctx,
    permissions: &R4Permissions,
    path: &Path,
) -> Option<r4_zones::Verdict> {
    let zones = r4_context(ctx);
    let target_key = r4_zones::key(path);
    for raw in &permissions.protected_paths {
        let rule_path = zones.expand_token(raw);
        if r4_zones::under_key(&target_key, &r4_zones::key(&rule_path)) {
            return Some(r4_zones::Verdict {
                access: r4_zones::Access::Deny,
                rule: "r4:permissions:protected-path",
                target: path.to_path_buf(),
            });
        }
    }
    None
}

fn r4_apply_path_permissions(
    ctx: &Ctx,
    permissions: Option<&R4Permissions>,
    kind: r4_zones::Kind,
    verdict: r4_zones::Verdict,
) -> r4_zones::Verdict {
    // E8.5：敏感硬红线在**任何档位**（含 bypassPermissions）都是 Deny，
    // 且不弹卡 —— 用户也没有「批准」这条路径。
    if let Some(rule) = sensitive_hard_redline(&verdict.target) {
        return r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule,
            target: verdict.target,
        };
    }
    // 会话级外部目录白名单：用户已在本会话点过「本次会话允许该目录」⇒ 直接放行，
    // 不再重复弹 R4 确认卡（敏感硬红线在上方已优先 Deny）。
    if path_in_session_allowed_roots(ctx, &verdict.target) {
        return r4_zones::Verdict {
            access: r4_zones::Access::Allow,
            rule: "r4:session:outside-grant",
            target: verdict.target,
        };
    }
    let Some(permissions) = permissions else {
        return verdict;
    };
    if let Some(hit) = r4_protected_hit(ctx, permissions, &verdict.target) {
        return hit;
    }
    if verdict.access != r4_zones::Access::Ask {
        return verdict;
    }
    let configured = if kind == r4_zones::Kind::Write {
        permissions.outside_write
    } else {
        permissions.outside_read
    };
    match configured {
        Some(r4_zones::Access::Allow) => r4_zones::Verdict {
            access: r4_zones::Access::Allow,
            rule: "r4:permissions:outside-allow",
            target: verdict.target,
        },
        Some(r4_zones::Access::Deny) => r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule: "r4:permissions:outside-deny",
            target: verdict.target,
        },
        _ => verdict,
    }
}

fn r4_collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

fn r4_command_blacklisted(permissions: &R4Permissions, command: &str) -> bool {
    let haystack = r4_collapse_ws(command);
    permissions
        .command_blacklist
        .iter()
        .map(|entry| r4_collapse_ws(entry))
        .filter(|entry| !entry.is_empty())
        .any(|entry| haystack.contains(&entry))
}

fn r4_command_whitelisted(permissions: &R4Permissions, command: &str) -> bool {
    let haystack = r4_collapse_ws(command);
    permissions
        .command_whitelist
        .iter()
        .map(|entry| r4_collapse_ws(entry))
        .filter(|entry| !entry.is_empty())
        .any(|entry| haystack == entry || haystack.starts_with(&format!("{entry} ")))
}

fn r4_network_host(target: &str) -> String {
    let lower = target.trim().to_ascii_lowercase();
    let rest = lower.split_once("://").map(|(_, tail)| tail).unwrap_or(&lower);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn r4_domain_allowed(host: &str, domains: &[String]) -> bool {
    domains.iter().any(|domain| {
        let domain = domain.trim().to_ascii_lowercase();
        if let Some(suffix) = domain.strip_prefix("*.") {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else {
            host == domain || host.ends_with(&format!(".{domain}"))
        }
    })
}

fn r4_network_verdict(
    permissions: &R4Permissions,
    target: &str,
) -> Option<r4_zones::Verdict> {
    let mode = permissions.network_mode.unwrap_or_default();
    let deny = |rule: &'static str| {
        Some(r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule,
            target: PathBuf::from(target),
        })
    };
    match mode {
        R4NetworkMode::AllowAll => None,
        R4NetworkMode::DenyAll => deny("r4:permissions:network-deny-all"),
        R4NetworkMode::Allowlist => {
            let host = r4_network_host(target);
            if host.is_empty() || r4_domain_allowed(&host, &permissions.network_allow_domains) {
                None
            } else {
                deny("r4:permissions:network-not-in-allowlist")
            }
        }
    }
}

/// Collect `http(s)://…` strings from arbitrary tool input (MCP tools can carry
/// a URL in a nested argument, not only in a top-level `url` field).
fn r4_collect_urls(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                out.push(text.clone());
            }
        }
        Value::Array(items) => items.iter().for_each(|item| r4_collect_urls(item, out)),
        Value::Object(map) => map.values().for_each(|item| r4_collect_urls(item, out)),
        _ => {}
    }
}

fn r4_remote_tool_verdict(
    permissions: Option<&R4Permissions>,
    name: &str,
    input: &Value,
) -> Option<r4_zones::Verdict> {
    let permissions = permissions?;
    let haystack = format!("{name} {input}");
    if r4_command_blacklisted(permissions, &haystack) {
        return Some(r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule: "r4:permissions:command-blacklist",
            target: PathBuf::from(name),
        });
    }
    let mut urls = Vec::new();
    r4_collect_urls(input, &mut urls);
    for url in &urls {
        if let Some(verdict) = r4_network_verdict(permissions, url) {
            return Some(verdict);
        }
    }
    if urls.is_empty()
        && permissions.network_mode == Some(R4NetworkMode::DenyAll)
        && (name.starts_with("mcp__") || name == "ComputerUse")
    {
        return Some(r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule: "r4:permissions:network-deny-all",
            target: PathBuf::from(name),
        });
    }
    None
}

const R4_KNOWN_COMMANDS: &[&str] = &[
    "attrib", "cargo", "cd", "chcp", "cls", "copy", "date", "del", "dir", "dotnet", "echo",
    "erase", "fc", "find", "findstr", "git", "go", "hostname", "ls", "mkdir", "more", "move",
    "npm", "npx", "pnpm", "pwd", "python", "py", "ren", "rg", "rmdir", "robocopy", "rustc",
    "set", "time", "type", "ver", "vol", "where", "whoami", "xcopy", "yarn",
];

const R4_INTERPRETERS: &[&str] = &[
    "bash", "bun", "cmd", "cmd.exe", "deno", "node", "perl", "php", "powershell",
    "powershell.exe", "pwsh", "py", "python", "python3", "ruby", "sh", "wsl", "wsl.exe",
];

fn r4_first_token(command: &str) -> String {
    let token = command
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches('"')
        .trim_matches('\'');
    token
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(token)
        .to_ascii_lowercase()
}

/// When the OS sandbox degraded to `RestrictedToken` / `JobOnly`, `auto` mode
/// must not auto-approve interpreters or commands we cannot classify.
fn r4_degraded_auto_decision(
    command: &str,
    permissions: Option<&R4Permissions>,
    auto: bool,
    app_container: bool,
) -> Option<String> {
    if !auto || app_container {
        return None;
    }
    let first = r4_first_token(command);
    let is_interpreter = R4_INTERPRETERS.contains(&first.as_str());
    let is_known = R4_KNOWN_COMMANDS.contains(&first.as_str())
        || permissions
            .map(|p| r4_command_whitelisted(p, command))
            .unwrap_or(false);
    if is_interpreter || !is_known {
        return Some(format!(
            "OS sandbox is degraded (AppContainer unavailable; running as RestrictedToken or \
             JobOnly). `auto` approval no longer covers {} commands: confirm this command \
             explicitly, or make the workspace command use a known tool.",
            if is_interpreter { "interpreter" } else { "unknown" }
        ));
    }
    None
}

fn r4_auto_degraded_reason(
    command: &str,
    permissions: Option<&R4Permissions>,
) -> Option<String> {
    let auto = std::env::var("LUNAC_RUN_MODE")
        .map(|value| value.trim().eq_ignore_ascii_case("auto"))
        .unwrap_or(false);
    r4_degraded_auto_decision(
        command,
        permissions,
        auto,
        crate::sandbox_win::app_container_available(),
    )
}

/// 把一次工具调用映射到 zone 判定。无法解析路径的调用返回 `Allow`，让原工具
/// 自己报“路径缺失 / JSON 语法错误”，R4 不抢这个错误。
///
/// 覆盖所有能碰本机 / 网络的工具（A-R4-1）：`Read` / `Glob` / `Grep` /
/// `ListDir` / `WebFetch` / `WebSearch` / `mcp__*` / `ComputerUse` /
/// `Cmd` / `PowerShell` / `SandboxExec`。`Write` 系沿用原有硬闸。
pub(crate) fn r4_preflight(ctx: &Ctx, name: &str, input: &Value) -> R4Preflight {
    r4_preflight_with_tier(
        ctx,
        name,
        input,
        crate::sandbox_win::bypass_permissions_active(),
    )
}

/// [`r4_preflight`] 的纯参数版本（`bypass_tier` 由调用方给，便于单测）。
///
/// `bypass_tier = true` 表示用户显式选定了「完全放行」档：**常规工作区外路径**
/// 直接放行；敏感硬红线、危险命令、`CMD_BLACKLIST` 仍是 `Deny`（`forbidden.md` §禁用 1）。
fn r4_preflight_with_tier(
    ctx: &Ctx,
    name: &str,
    input: &Value,
    bypass_tier: bool,
) -> R4Preflight {
    let permissions = r4_permissions(ctx);
    let permissions_ref = permissions.as_ref();
    let mut worst: Option<r4_zones::Verdict> = None;
    let apply = |kind: r4_zones::Kind, verdict: r4_zones::Verdict| {
        r4_apply_path_permissions(ctx, permissions_ref, kind, verdict)
    };

    if name.starts_with("mcp__") {
        if let Some(verdict) = r4_remote_tool_verdict(permissions_ref, name, input) {
            worst = Some(verdict);
        }
        return r4_finish_preflight(name, worst, bypass_tier);
    }

    match name {
        "Write" | "Edit" => {
            if let Some(raw) = input.get("file_path").and_then(Value::as_str) {
                worst = r4_path_verdict(ctx, raw).map(|v| apply(r4_zones::Kind::Write, v));
            }
        }
        "Read" | "ListDir" => {
            let key = if name == "Read" { "file_path" } else { "path" };
            if let Some(raw) = input.get(key).and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "Glob" | "Grep" => {
            // No path ⇒ defaults to the workspace cwd (always inside).
            if let Some(raw) = input.get("path").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "CodeOutline" | "ReadSymbol" | "RepoMap" => {
            if let Some(raw) = input.get("path").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "FindSymbol" => {
            if let Some(raw) = input.get("scope").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "LSP" => {
            if let Some(raw) = input.get("file_path").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "NotebookEdit" => {
            if let Some(raw) = input.get("notebook_path").and_then(Value::as_str) {
                worst = r4_path_verdict(ctx, raw).map(|v| apply(r4_zones::Kind::Write, v));
            }
        }
        "ImageAnnotate" => {
            if let Some(raw) = input.get("output_path").and_then(Value::as_str) {
                worst = r4_path_verdict(ctx, raw).map(|v| apply(r4_zones::Kind::Write, v));
            } else if let Some(raw) = input.get("file_path").and_then(Value::as_str) {
                let source = resolve(ctx, raw);
                let stem = source
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image");
                let derived = source.with_file_name(format!("{stem}.annotated.png"));
                let lexical = normalize(&strip_verbatim(&derived));
                let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
                let verdict = r4_context(ctx).classify_path(r4_zones::Kind::Write, &canonical);
                worst = Some(apply(r4_zones::Kind::Write, verdict));
            }
        }
        "ApplyPatch" => {
            if let Some(text) = input.get("patch").and_then(Value::as_str) {
                if let Ok(patch) = crate::apply_patch::parse(text) {
                    for raw in patch.paths() {
                        let path = resolve(ctx, &raw);
                        let lexical = normalize(&strip_verbatim(&path));
                        let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
                        let verdict =
                            r4_context(ctx).classify_path(r4_zones::Kind::Write, &canonical);
                        worst = r4_worst(worst, apply(r4_zones::Kind::Write, verdict));
                    }
                }
            }
        }
        "WebFetch" => {
            if let Some(url) = input.get("url").and_then(Value::as_str) {
                if let Some(verdict) = permissions_ref.and_then(|p| r4_network_verdict(p, url)) {
                    worst = Some(verdict);
                }
            }
        }
        "WebSearch" => {
            // The provider host is not part of the tool input; only a hard
            // deny-all policy can be enforced without guessing the domain.
            if permissions_ref.and_then(|p| p.network_mode) == Some(R4NetworkMode::DenyAll) {
                worst = Some(r4_zones::Verdict {
                    access: r4_zones::Access::Deny,
                    rule: "r4:permissions:network-deny-all",
                    target: PathBuf::from("WebSearch"),
                });
            }
        }
        "ComputerUse" => {
            if let Some(verdict) = r4_remote_tool_verdict(permissions_ref, name, input) {
                worst = Some(verdict);
            }
        }
        "Cmd" | "PowerShell" | "SandboxExec" => {
            if let Some(command) = input.get("command").and_then(Value::as_str) {
                // 高危命令与 path token 都在这里先判一次；执行侧还会复核。
                let report = crate::bash_safety::analyze(command);
                if let Some(label) = report.dangerous.first() {
                    return R4Preflight::Deny(format!(
                        "R4 policy denied {name}: r4:builtin:dangerous-command ({label})"
                    ));
                }
                if let Some(rule) = r4_dangerous_command(command) {
                    return R4Preflight::Deny(format!("R4 policy denied {name}: {rule}"));
                }
                // E8.5：命令里出现敏感硬红线（config\ / Modules\ / .ssh …）⇒ 任何档位硬拒，
                // 连卡都不弹。`bypassPermissions` 也不例外。
                if let Some((path, rule)) = r4_context(ctx)
                    .command_paths(command)
                    .into_iter()
                    .find_map(|path| sensitive_hard_redline(&path).map(|rule| (path, rule)))
                {
                    return R4Preflight::Deny(format!(
                        "R4 policy denied {name} on {} ({rule}). Protected directories are never \
                         readable or writable, in any approval mode.",
                        path.display()
                    ));
                }
                let bypass = input
                    .get("bypass_sandbox")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if bypass {
                    worst = Some(r4_zones::Verdict {
                        access: r4_zones::Access::Ask,
                        rule: "r4:sandbox:bypass-sandbox",
                        target: PathBuf::from(name),
                    });
                }
                if name == "SandboxExec" {
                    let mode = input
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("workspace-write");
                    let full = mode.trim().eq_ignore_ascii_case("full-access")
                        || mode.trim().eq_ignore_ascii_case("full_access");
                    if full && worst.is_none() {
                        worst = Some(r4_zones::Verdict {
                            access: r4_zones::Access::Ask,
                            rule: "r4:sandbox:full-access-requires-approval",
                            target: PathBuf::from(name),
                        });
                    }
                    let network = input
                        .get("network")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if network && !bypass {
                        worst = r4_worst(
                            worst,
                            r4_zones::Verdict {
                                access: r4_zones::Access::Ask,
                                rule: "r4:sandbox:network-requires-bypass",
                                target: PathBuf::from(name),
                            },
                        );
                    }
                }
                if let Some(permissions) = permissions_ref {
                    if name != "SandboxExec" && r4_command_blacklisted(permissions, command) {
                        return R4Preflight::Deny(format!(
                            "R4 policy denied {name}: r4:permissions:command-blacklist"
                        ));
                    }
                    if let Some(deny) = r4_context(ctx)
                        .command_paths(command)
                        .iter()
                        .find_map(|path| r4_protected_hit(ctx, permissions, path))
                    {
                        return R4Preflight::Deny(format!(
                            "R4 policy denied {name} on {} ({}).",
                            deny.target.display(),
                            deny.rule
                        ));
                    }
                }
                let kind = if r4_zones::is_write_like_command(command) {
                    r4_zones::Kind::Write
                } else {
                    r4_zones::Kind::Read
                };
                let verdict = r4_context(ctx).classify_command(command);
                let mut verdict = apply(kind, verdict);
                // 2026-12-24：工作区外命令不再直接 Deny —— 一律交给审批卡（Ask）。
                // 敏感红线 / 危险命令 / 黑名单已在上面硬拒；只读命令与写入类命令都走
                // 同一条人工确认，避免 `cargo check --manifest-path ...` / `git -C ...` 被误杀。
                if verdict.access == r4_zones::Access::Ask
                    && path_in_session_allowed_roots(ctx, &verdict.target)
                {
                    verdict.access = r4_zones::Access::Allow;
                    verdict.rule = "r4:session:outside-grant";
                }
                if verdict.access != r4_zones::Access::Allow {
                    worst = r4_worst(worst, verdict);
                }
                // 3-tier honest degradation: only a real AppContainer may
                // auto-approve; interpreters / unknown commands fall back to Ask.
                if !bypass && name != "SandboxExec" {
                    if let Some(reason) = r4_auto_degraded_reason(command, permissions_ref) {
                        worst = r4_worst(
                            worst,
                            r4_zones::Verdict {
                                access: r4_zones::Access::Ask,
                                rule: "r4:sandbox:degraded-auto",
                                target: PathBuf::from(reason),
                            },
                        );
                    }
                }
                if name == "SandboxExec" && !bypass {
                    if let Some(raw) = input.get("cwd").and_then(Value::as_str) {
                        if !raw.trim().is_empty() {
                            if let Some(cwd_verdict) =
                                r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                            {
                                // cwd 在工作区外：落入 worst，由 r4_finish_preflight 返回 Ask
                                //（带 outside_workspace 标注），不再无条件硬拒。
                                if cwd_verdict.access != r4_zones::Access::Allow {
                                    worst = r4_worst(worst, cwd_verdict);
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => return R4Preflight::Allow,
    }

    r4_finish_preflight(name, worst, bypass_tier)
}

/// 这条 `Ask` 是否只是「路径在工作区之外」（供审批卡标注 `outside_workspace: true`）。
///
/// 敏感硬红线 / 危险命令走的是 `Deny`，永远不会到这里 —— 标注只描述「可审批的界外路径」。
pub(crate) fn r4_ask_is_outside_workspace(reason: &str) -> bool {
    reason.contains("r4:file:outside-bound-workspace")
}

fn r4_finish_preflight(
    name: &str,
    worst: Option<r4_zones::Verdict>,
    bypass_tier: bool,
) -> R4Preflight {
    // Batch 2-3：只读类工具（`Read` / `Glob` / `Grep`）的**常规**界外路径直接放行。
    // 为什么：每个跨目录只读都弹一张卡，长期任务会被几十张无意义的审批打断
    // （用户报障）。硬红线不放宽：敏感目录 / `state\` / 系统 hosts 走的是 `Deny`（上面的
    // match 臂）—— 预检直接硬拒，走不到这里；`permissions.json` 的 `outsideRead: deny`
    // 与 `protectedPaths` 也已在进本文时就已把 `Ask` 收紧成 `Deny`。
    let read_like = matches!(
        name,
        "Read"
            | "Glob"
            | "Grep"
            | "ListDir"
            | "CodeOutline"
            | "FindSymbol"
            | "ReadSymbol"
            | "LSP"
            | "RepoMap"
    );
    match worst {
        Some(verdict) if verdict.access == r4_zones::Access::Deny => {
            R4Preflight::Deny(format!(
                "R4 policy denied {name} on {} ({}).",
                verdict.target.display(),
                verdict.rule
            ))
        }
        Some(verdict) if verdict.access == r4_zones::Access::Ask => {
            // 完全放行档：常规界外路径直接放行（敏感红线 / 危险命令是 Deny，走不到这里）。
            if bypass_tier && verdict.rule == "r4:file:outside-bound-workspace" {
                return R4Preflight::Allow;
            }
            // Batch 2-3：**非敏感**的工作区外只读直接放行（不弹无意义的跨目录只读卡）。
            // 只限 `Read` / `Glob` / `Grep` 且只限 `outside-bound-workspace` 这一条规则 ——
            // 其它任何 `Ask`（网络 / 沙箱 bypass / degraded-auto …）照旧强制人工确认。
            if read_like && verdict.rule == "r4:file:outside-bound-workspace" {
                return R4Preflight::Allow;
            }
            R4Preflight::Ask(format!(
                "R4 requires user confirmation for {name} on {} ({}).",
                verdict.target.display(),
                verdict.rule
            ))
        }
        _ => R4Preflight::Allow,
    }
}

/// 100% 追加式安全审计：只写 `logs/plugins/ai/security-audit.jsonl`（R2 单一真相源）。
///
/// `cache/logs/security-audit.jsonl` 旧镜像已在第六阶段 Wave 0（A-R2-1）废弃。
fn r4_audit(tool: &str, target: &str, rule: &str, decision: &str, exit_code: Option<i32>) {
    let Some(root) = crate::install_root_dir() else {
        return;
    };
    let record = json!({
        "ts": crate::now_ms(),
        "session_id": crate::session_id(),
        "tool": tool,
        "target_canonical": target,
        "matched_rule": rule,
        "decision": decision,
        "sandbox_job_id": "",
        "exit_code": exit_code,
    });
    let Ok(line) = serde_json::to_string(&record) else {
        return;
    };
    let dir = root.join("logs").join("plugins").join("ai");
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("security-audit.jsonl"))
    {
        let _ = writeln!(file, "{line}");
    }
}

/// 写类工具（Write / Edit / ApplyPatch / NotebookEdit）的统一 R4 硬闸。
pub(crate) fn r4_guard_write(ctx: &Ctx, tool: &str, path: &Path) -> Result<(), String> {
    let (allow, rule, target) = r4_write_decision(ctx, path);
    r4_audit(tool, &target, rule, if allow { "allow" } else { "deny" }, None);
    if allow {
        Ok(())
    } else {
        Err(format!(
            "R4 policy denied {tool} on {target} ({rule}). This hard guardrail applies even in \
             fully automatic approval mode: config/ai is read-only, state is host-only, managed \
             market/downloads are immutable, and credential / system paths are never writable."
        ))
    }
}

fn r4_collapse(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// R4 高危命令硬拒（与 `bash_safety` 叠加，不替代它）。
fn r4_dangerous_command(command: &str) -> Option<&'static str> {
    let lower = r4_collapse(command);
    let normalized = lower.replace('/', "\\");
    let system_root = r4_system_root().to_string_lossy().to_ascii_lowercase();

    if (lower.contains("format ")
        && (lower.contains(" /fs:")
            || lower.contains(" c:")
            || lower.contains(" d:")
            || lower.contains(" e:")))
        || ["diskpart", "format-volume", "clear-disk", "initialize-disk", "cipher /w"]
            .iter()
            .any(|needle| lower.contains(needle))
    {
        return Some("r4:builtin:disk-format");
    }
    if lower.contains("runas ") || lower.contains("runas.exe") {
        return Some("r4:builtin:privilege-escalation-runas");
    }
    if lower.contains("start-process") && lower.contains("-verb runas") {
        return Some("r4:builtin:privilege-escalation-runas");
    }
    if lower.contains("sudo ") {
        return Some("r4:builtin:privilege-escalation-sudo");
    }
    if (lower.contains("net user ") && lower.contains("/add"))
        || lower.contains("net localgroup administrators")
        || (lower.contains("schtasks") && lower.contains("/create"))
    {
        return Some("r4:builtin:privilege-escalation");
    }
    if normalized.contains("\\.ssh")
        || normalized.contains("\\.aws")
        || normalized.contains("\\.gnupg")
        || normalized.contains("windows\\system32\\config\\sam")
        || normalized.contains("windows\\system32\\config\\security")
        || lower.contains("mimikatz")
        || lower.contains("vaultcmd")
        || lower.contains("cmdkey /list")
        || lower.contains("id_rsa")
        || lower.contains("id_ed25519")
        || lower.contains("id_ecdsa")
        || lower.contains("login data")
        || lower.contains("local state")
    {
        return Some("r4:builtin:credential-access");
    }

    let recursive = (lower.contains("remove-item")
        && (lower.contains("-recurse") || lower.contains(" -r ")))
        || lower.contains("rm -rf")
        || lower.contains("rm -fr")
        || (lower.contains("del ") && lower.contains("/s"))
        || lower.contains("rd /s")
        || lower.contains("rmdir /s");
    let system_hit = [
        system_root.as_str(),
        r"c:\windows",
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\programdata",
        "$env:systemroot",
        "%systemroot%",
    ]
    .iter()
    .any(|needle| !needle.is_empty() && normalized.contains(needle));
    if recursive && (system_hit || normalized.ends_with("c:\\") || normalized.contains("rm -rf \\")) {
        return Some("r4:builtin:recursive-delete");
    }
    None
}

/// 命令类工具（Cmd / PowerShell / SandboxExec）的统一 R4 硬闸。
///
/// 路径 token 走与文件类相同的 zone 表；`Ask` 在这里按“已由审批闸放行”处理
/// （未授权的 `Ask` 在 `lib.rs` 的预检阶段就已经被拒）。
pub(crate) fn r4_guard_command(ctx: &Ctx, tool: &str, command: &str) -> Result<(), String> {
    let mut denied: Option<(&'static str, String)> = None;
    let report = crate::bash_safety::analyze(command);
    if let Some(label) = report.dangerous.first() {
        denied = Some(("r4:builtin:dangerous-command", label.clone()));
    } else if let Some(rule) = r4_dangerous_command(command) {
        denied = Some((rule, command.to_string()));
    } else if let Some((path, rule)) = r4_context(ctx)
        .command_paths(command)
        .into_iter()
        .find_map(|path| sensitive_hard_redline(&path).map(|rule| (path, rule)))
    {
        // E8.5：命令里出现 config\ / Modules\ / .ssh 等敏感硬红线 ⇒ 任何档位硬拒。
        denied = Some((rule, path.display().to_string()));
    } else {
        let verdict = r4_context(ctx).classify_command(command);
        if verdict.access == r4_zones::Access::Deny {
            denied = Some((verdict.rule, verdict.target.to_string_lossy().to_string()));
        }
    }

    match denied {
        Some((rule, target)) => {
            r4_audit(tool, &target, rule, "deny", None);
            Err(format!(
                "R4 policy denied {tool}: {rule}. Dangerous commands, credential access and \
                 writes to AI-managed config/state are hard-rejected even in fully automatic \
                 approval mode."
            ))
        }
        None => {
            r4_audit(tool, command, "r4:command:checked", "allow", None);
            Ok(())
        }
    }
}

/// `LUNAC_DENY_READ_DIRS` 的解析口径：`;` 分隔、忽略空白项、**只收绝对路径**
/// （相对路径的含义取决于 agent 的 cwd，宿主已约定传绝对路径 ⇒ 相对项静默丢弃）。
/// 空串 / 全空白 ⇒ 空列表（= 不设闸）。
pub fn parse_deny_read_dirs(raw: &str) -> Vec<PathBuf> {
    raw.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect()
}

/// **读类**工具的路径闸：先判读禁目录（**deny 优先，且独立于工作区锁** —— 未配工作区也拦），
/// 再走 [`guard`] 的工作区锁。**写类沿用 [`guard`]**，不受读禁目录影响。
///
/// ⚠️ **策略级路径闸，不是沙箱**：只拦 `Read` / `Glob` / `Grep`；`Cmd` / `PowerShell` 仍能读到
/// （刻意不解析 shell 命令行，见 [`path_arg_kind`] 的注释）、符号链接 / junction 也能绕过
/// （词法比较不解析链接）。见 `forbidden.md` §禁用 1.1。
pub(crate) fn guard_read(ctx: &Ctx, path: &Path) -> Result<(), String> {
    if let Some(root) = in_deny_read_dirs(&ctx.deny_read_dirs, path) {
        return Err(format!(
            "Access denied: {} is inside a read-blocked directory ({})",
            path.display(),
            root.display()
        ));
    }
    // 剪贴板附件缓存是**读类**的一个定向例外（CMD-119B）：用户粘进来的截图落在
    // `<根>\cache\media\clipboard\`（便携版 `temp\clipboard\`），它天生在工作区之外 ——
    // 不放行的话，`OcrImage` / `ImageMeasure` 连读都读不到，模型只能看到「越界」。
    // 只开给**这一个缓存目录里的文件**，且只在此处（写类走 `guard`，口子不跟着过去）。
    if is_clipboard_attachment_path(path) {
        return Ok(());
    }
    if let Some(rule) = sensitive_hard_redline(path) {
        return Err(redline_error(path, rule));
    }
    // 2026-12-24：常规工作区外只读路径不再因 `ctx.locked` 二次硬拒 —— 审批闸是唯一决策点
    //（`r4_preflight` 对只读类直接放行；敏感红线与 deny_read_dirs 仍在本函数硬拒）。
    Ok(())
}

/// **审批感知**的读类闸：与 `guard_read` 同源；保留独立函数名供既有调用点使用。
fn guard_read_for_tool(ctx: &Ctx, path: &Path) -> Result<(), String> {
    guard_read(ctx, path)
}

/// Lunac **剪贴板附件缓存**的路径后缀（多段拼接，逐段比较）：宿主是
/// `<根>\cache\media\clipboard`，便携 / 旧布局是 `<根>\temp\clipboard`。
const CLIPBOARD_DIR_SUFFIXES: [&str; 2] = ["cache/media/clipboard", "temp/clipboard"];

/// `path` 是否是**剪贴板缓存里的一个附件文件**（纯判据，便于单测）。
///
/// 判据 = 统一成 `/` 分隔 + 小写后，**父目录**的尾部等于 [`CLIPBOARD_DIR_SUFFIXES`] 之一。
/// 刻意要求「父目录」而不是「前缀包含」：
///   · 比较统一在 `/` 与 ASCII 小写上做 ⇒ `D:\LUNAC\Cache\Media\Clipboard\a.bmp` 同一条口径；
///   · 必须是**文件**（比缓存目录再深一层），否则整个 `cache` 树都被当成一个读根；
///   · 用「父目录尾部相等」而不是 `contains` ⇒ `D:\x\cache\media\clipboard-evil\a.bmp`
///     （`forbidden` 里那种同前缀兄弟目录）**不会**被误放行，这与 `path_is_within` 的纪律一致。
fn is_clipboard_attachment_path(path: &Path) -> bool {
    let normalized = normalize(&strip_verbatim(path))
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let Some((dir, _file)) = normalized.trim_end_matches('/').rsplit_once('/') else {
        return false;
    };
    CLIPBOARD_DIR_SUFFIXES
        .iter()
        .any(|suffix| dir == *suffix || dir.ends_with(&format!("/{suffix}")))
}

/// LSP 工具用：**解析路径 + 读类闸**（与 `Read` 完全同源 —— 不新造第二套归一 / 越界判断，
/// 否则「读禁目录」这类闸会在新工具上漏掉）。
pub(crate) fn resolve_read_path(ctx: &Ctx, raw: &str) -> Result<PathBuf, String> {
    let path = resolve(ctx, raw);
    guard_read(ctx, &path)?;
    Ok(path)
}

/// 写类工具用：**解析路径 + 写档位闸 + 越界闸**（与 `Write` 同源，见 [`write_blocked`] / [`guard`]）。
///
/// `what` 只进拒绝文案（模型要知道是哪一件被禁了）。新增「写一个用户指定路径」的工具
/// 一律走这里，别各自抄一份 `write_blocked` + `guard` —— 抄漏一处就是一条绕过只读档的旁路。
pub(crate) fn resolve_write_path(ctx: &Ctx, what: &str, raw: &str) -> Result<PathBuf, String> {
    if let Some(why) = write_blocked(ctx, what) {
        return Err(why);
    }
    let path = resolve(ctx, raw);
    r4_guard_write(ctx, what, &path)?;
    Ok(path)
}

/// LSP 工具用：语言服务器的**根目录**（进了 worktree 就是它，否则是工作区根 —— 与相对路径
/// 解析、Glob / Grep 默认根同一条口径，见 [`effective_cwd`]）。
pub(crate) fn lsp_root(ctx: &Ctx) -> PathBuf {
    effective_cwd(ctx)
}

// ── Read ─────────────────────────────────────────────────────────

/// Compute the `[start, end)` line window for [`read`].
///
/// `limit` omitted ⇒ [`READ_DEFAULT_LINES`] (800, CMD-084 P1-3); explicit values are
/// clamped to [`MAX_READ_LINES`]. Zero-based `start` is always clamped to the file length.
fn read_window(input: &Value, total_lines: usize) -> (usize, usize) {
    let offset = input
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(READ_DEFAULT_LINES as u64)
        .min(MAX_READ_LINES as u64) as usize;
    let start = (offset - 1).min(total_lines);
    let end = start.saturating_add(limit).min(total_lines);
    (start, end)
}

/// 「扩展名看着就是图片」的那一组（小写比较）。用于 [`read`] 里**魔术字节认不出**时
/// 仍然拒绝按文本读，并指向 `OcrImage` / `ImageMeasure`（CMD-119B）。
///
/// 与 `crate::image_media_type`（可内联给视觉模型的 png / jpeg / gif / webp）刻意**不同源**：
/// 那件回答「能不能贴给视觉模型看」，这件回答「这是不是一张图、Read 注定读不了」。
fn image_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    [
        "png", "jpg", "jpeg", "bmp", "webp", "gif", "tif", "tiff", "ico", "heic",
    ]
    .into_iter()
    .find(|known| *known == ext)
}

/// `Read` 的缓存窗口参数：与 [`read_window`] 使用同一套 offset / limit 归一化，
/// 但对外的键保留「归一化后的入参」而不是「文件实际行数」，这样同一个窗口即使文件
/// 变长也仍能命中缓存（签名会先拦住真正的内容变化）。
fn read_cache_window(input: &Value) -> (usize, usize) {
    let offset = input
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(READ_DEFAULT_LINES as u64)
        .min(MAX_READ_LINES as u64) as usize;
    (offset, limit)
}

/// 文件签名 `(mtime_nanos, len)`。mtime 拿不到时用 0，长度仍能挡住绝大多数变化。
fn file_signature(meta: &fs::Metadata) -> (u128, u64) {
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (mtime_nanos, meta.len())
}

/// 规范化路径（缓存键用）。`canonicalize` 失败时（文件刚被删 / 权限不足）退回原路径。
fn canonical_cache_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// BE-1 P1-5：给上层（main 的批前去重）用的只读检查 —— 命中就返回与
/// [`read`] 完全相同的未变更短桩，未命中返回 `None`（让真正的 `Read` 执行）。
///
/// 与 `read` 共用同一份 `read_cache`、同一套 `(canonical_path, offset, limit)` 键与
/// `(mtime_nanos, len)` 签名，避免两层去重各写一套判据。
pub fn unchanged_read_stub(ctx: &Ctx, input: &Value) -> Option<String> {
    let raw = input.get("file_path").and_then(Value::as_str)?;
    let path = resolve(ctx, raw);
    let meta = fs::metadata(&path).ok()?;
    let (offset, limit) = read_cache_window(input);
    let canonical = canonical_cache_path(&path);
    let key = ReadCacheKey {
        path: canonical.clone(),
        offset,
        limit,
    };
    let (mtime_nanos, len) = file_signature(&meta);
    let previous = ctx
        .read_cache
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).copied())?;
    if previous.mtime_nanos != mtime_nanos || previous.len != len {
        return None;
    }
    // Batch 24·M1#2：太老的条目不再回短桩 —— 那次 Read 的原文可能已被滚动折叠 /
    // 压缩换成指针，此时让真正的 `Read` 重读一次才安全。
    if !read_cache_entry_fresh(ctx, &previous) {
        return None;
    }
    Some(format!(
        "[unchanged since previous Read in this session (path={}, offset={offset}, \
         limit={limit}, {} lines); reuse prior context and proceed to Edit/ApplyPatch]",
        canonical.display(),
        previous.lines
    ))
}

/// 写类成功后让**这个路径**的所有窗口缓存失效（BE-1 P1-5）。
fn invalidate_read_cache(ctx: &Ctx, path: &Path) {
    let canonical = canonical_cache_path(path);
    if let Ok(mut cache) = ctx.read_cache.lock() {
        cache.retain(|key, _| key.path != canonical);
    }
}

/// `ApplyPatch` 一次可能改多个文件，且补丁里的路径是相对 / 混合形态；
/// 成功后直接清空整张表（保守但绝不会让模型拿到旧内容）。
fn clear_read_cache(ctx: &Ctx) {
    if let Ok(mut cache) = ctx.read_cache.lock() {
        cache.clear();
    }
}

/// M9：把一次成功读取写进会话级乐观锁账本。
fn record_file_read(ctx: &Ctx, path: &Path, meta: &fs::Metadata, bytes: &[u8]) {
    let canonical = canonical_cache_path(path);
    let (mtime_ns, size) = file_signature(meta);
    let record = FileReadRecord {
        canonical_path: canonical,
        mtime_ns,
        size,
        sha256: crate::sha256_hex(bytes),
    };
    if let Ok(mut ledger) = ctx.read_ledger.lock() {
        ledger.record(record);
    }
}

/// M9：写成功后刷新账本，避免「刚写完再 Edit」被自己的旧 sha 误判成外部修改。
///
/// **只刷新已有记录**：从没 `Read` 过的文件不会被写操作「补记」成已读 ——
/// 否则「直接写 / 直接 Edit 新建临时文件」的旧用法会凭空获得一条乐观锁记录，
/// 后续外部修改反而被误判。严格未读闸由 [`strict_unread_writes`] 单独负责。
fn refresh_read_ledger(ctx: &Ctx, path: &Path) {
    let canonical = canonical_cache_path(path);
    let known = ctx
        .read_ledger
        .lock()
        .ok()
        .is_some_and(|ledger| ledger.get(&canonical).is_some());
    if !known {
        return;
    }
    match fs::metadata(path).and_then(|meta| fs::read(path).map(|bytes| (meta, bytes))) {
        Ok((meta, bytes)) => record_file_read(ctx, path, &meta, &bytes),
        Err(_) => {
            if let Ok(mut ledger) = ctx.read_ledger.lock() {
                ledger.remove(&canonical);
            }
        }
    }
}

/// M9：构造 `FILE_STALE_CONFLICT` 结构化错误。
fn stale_file_error(
    path: &Path,
    record: &FileReadRecord,
    current_sha: Option<&str>,
    current_size: Option<u64>,
) -> String {
    let current_sha = current_sha.unwrap_or("<file missing or unreadable>");
    let current_size = current_size
        .map(|size| size.to_string())
        .unwrap_or_else(|| "?".to_string());
    tool_error_envelope(
        FILE_STALE_CONFLICT,
        true,
        "The file changed on disk after your last Read (external process or another writer). \
         Call Read / ReadSymbol again to get the current content, then retry the write. The \
         external change was preserved — nothing was overwritten.",
        format!(
            "path={} recorded_sha256={} recorded_mtime_ns={} recorded_size={} \
             current_sha256={} current_size={}",
            path.display(),
            record.sha256,
            record.mtime_ns,
            record.size,
            current_sha,
            current_size
        ),
    )
}

/// M9：写前乐观锁校验。
///
/// · 账本里有该路径 ⇒ 磁盘当前 sha256 必须与最后一次读一致，否则 `FILE_STALE_CONFLICT`；
/// · 账本里没有 ⇒ 默认放行（兼容既有「直接写新建 / 临时文件」）；
///   打开 [`strict_unread_writes`] 后，覆盖既有文件必须先 `Read`。
fn guard_stale_write(ctx: &Ctx, path: &Path) -> Result<(), String> {
    let canonical = canonical_cache_path(path);
    let recorded = ctx
        .read_ledger
        .lock()
        .ok()
        .and_then(|ledger| ledger.get(&canonical).cloned());
    match recorded {
        Some(record) => match fs::read(path) {
            Ok(bytes) => {
                let current_sha = crate::sha256_hex(&bytes);
                if current_sha != record.sha256 {
                    Err(stale_file_error(
                        path,
                        &record,
                        Some(&current_sha),
                        Some(bytes.len() as u64),
                    ))
                } else {
                    Ok(())
                }
            }
            Err(_) => Err(stale_file_error(path, &record, None, None)),
        },
        None => {
            if strict_unread_writes() && path.exists() {
                let size = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
                return Err(tool_error_envelope(
                    FILE_NOT_READ,
                    true,
                    "This file already exists but has not been Read in this session. Call Read \
                     first, then retry the write (strict unread-file guard is enabled by \
                     LUNAC_STRICT_UNREAD_WRITE=1).",
                    format!("path={} size={size}", path.display()),
                ));
            }
            Ok(())
        }
    }
}

fn read(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    guard_read_for_tool(ctx, &path)?;

    let meta = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!(
            "{} is a directory — use Glob or Grep instead",
            path.display()
        ));
    }
    if meta.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "{} is too large ({} bytes, limit {MAX_TEXT_BYTES}) — read a slice with Cmd instead",
            path.display(),
            meta.len()
        ));
    }

    // BE-1 P1-5：同一个 `(canonical_path, offset, limit)` 已经读过、且文件签名没变
    // ⇒ 只回一条短桩。`bypass_read_cache: true` 供确实需要原文的调用显式绕开。
    let (offset, limit) = read_cache_window(input);
    let canonical = canonical_cache_path(&path);
    let key = ReadCacheKey {
        path: canonical.clone(),
        offset,
        limit,
    };
    let (mtime_nanos, len) = file_signature(&meta);
    let bypass = input
        .get("bypass_read_cache")
        .and_then(Value::as_bool)
        == Some(true);
    if !bypass {
        let cached = ctx
            .read_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(&key).copied());
        if let Some(previous) = cached {
            // Batch 24·M1#2：新鲜窗口内的未变更短路；过期条目走下面的真读并刷新。
            if previous.mtime_nanos == mtime_nanos && previous.len == len
                && read_cache_entry_fresh(ctx, &previous)
            {
                return Ok(format!(
                    "[unchanged since previous Read in this session (path={}, offset={offset}, \
                     limit={limit}, {} lines); reuse prior context and proceed to Edit/ApplyPatch]",
                    canonical.display(),
                    previous.lines
                ));
            }
        }
    }

    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // M9：记录本次读到的完整文件签名（图片 / 文本都记；后续写类工具据此做乐观锁）。
    record_file_read(ctx, &path, &meta, &bytes);
    // 图片不能按 UTF-8 读 —— PNG/JPEG 会变成一整片乱码（2026-10-05 用户报的问题）。
    // 只贴「哨兵 + 绝对路径」，图片本身由 `main.rs` 的 `tool_result_block` 换成 image 块
    // 交给视觉模型（复用 A8 的魔术字节判定与体积上限，见 `IMAGE_SENTINEL`）。
    if let Some(media) = crate::image_media_type(&bytes) {
        // Batch 2-1：纯文本模型（`deepseek-*` / `o1-mini` / `qwen2.5-coder*` …）会丢掉
        // `tool_result` 里的 `image` block。旧文案的 "look at it directly" 让模型以为自己
        // 已经看见图，于是永远不会去调 `OcrImage`。按模型能力分流，并给出可直接照抄的调用。
        if !current_model_supports_vision() {
            return Ok(format!(
                "[image {media}, {} KB] Current model ({}) does not support native image viewing. \
                 Call ToolGateway(op=\"call\", tool=\"OcrImage\", args={{\"path\": \"{}\"}}) \
                 to extract text from this screenshot.\n",
                bytes.len() / 1024,
                current_model_name(),
                path.display(),
            ));
        }
        return Ok(format!(
            "{IMAGE_SENTINEL}{}\n[image {media}, {} KB] The picture itself is attached to this \
             tool result as an image block — look at it directly; this line is only metadata.\n",
            path.display(),
            bytes.len() / 1024,
        ));
    }
    // 扩展名是图片、但魔术字节不在「可内联给视觉模型」的那一组里（BMP / TIFF / 改名残留）：
    // 继续往下就只剩「把像素按 UTF-8 读」这条回头路，吐出来是一屏乱码。**明确指路**，
    // 别让模型在乱码里猜（CMD-119B：图片一律走 OcrImage / ImageMeasure）。
    if let Some(ext) = image_extension(&path) {
        return Err(format!(
            "{}\n这是图片文件（.{ext}），不能用 Read 按文本读取。请改用 OcrImage 提取图中文字与行坐标，\
             或用 ImageMeasure 测量像素尺寸与布局。",
            path.display()
        ));
    }
    // CMD-028 P1-28：UTF-16 文本（`Set-Content -Encoding Unicode` 的默认产物）按
    // UTF-8 读出来是「每个字符后面跟一个 NUL」的乱码。先认 BOM，再按无 BOM 的
    // UTF-16LE 判一次（判据与 `is_binary` 同源，避免两处口径打架）。
    let text = match detect_text_encoding(&bytes) {
        TextEncoding::Utf16Le => decode_utf16(&bytes, false),
        TextEncoding::Utf16Be => decode_utf16(&bytes, true),
        TextEncoding::Utf8 => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let lines: Vec<&str> = text.lines().collect();

    let (start, end) = read_window(input, lines.len());

    let mut out = String::new();
    for (i, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!(
            "{}\t{}\n",
            start + i + 1,
            clip_line(line, MAX_LINE_CHARS)
        ));
    }
    if out.is_empty() {
        out = format!("(empty file: {} lines total)", lines.len());
    }
    // 只记录**这次实际返回的行数**：短桩里的 `<lines>` 就是它，重放时不需要再读文件。
    let returned_lines = end.saturating_sub(start);
    if let Ok(mut cache) = ctx.read_cache.lock() {
        cache.insert(
            key,
            ReadCacheEntry {
                mtime_nanos,
                len,
                lines: returned_lines,
                seq: next_read_cache_seq(ctx),
            },
        );
    }
    Ok(out)
}

// ── M2 代码符号工具（2026-12-08）────────────────────────────────────

/// 大纲 / 检索里显示符号时的名字：有外层符号就写 `Parent::name`。
fn symbol_display(symbol: &lunac_indexer::code_index::CodeSymbol) -> String {
    match &symbol.parent {
        Some(parent) if !parent.is_empty() => format!("{parent}::{}", symbol.name),
        _ => symbol.name.clone(),
    }
}

/// `CodeOutline`：单文件符号大纲（`kind name [Lstart-Lend] signature`）。
fn code_outline(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let path = resolve(ctx, &str_arg(input, "path")?);
    guard_read(ctx, &path)?;
    let symbols = lunac_indexer::code_index::outline_file(&path)?;
    if symbols.is_empty() {
        return Ok(format!("(no symbols found in {})", path.display()));
    }
    let mut out = String::new();
    for symbol in &symbols {
        out.push_str(&format!(
            "{} {} [L{}-L{}] {}\n",
            symbol.kind,
            symbol_display(symbol),
            symbol.start_line,
            symbol.end_line,
            symbol.signature
        ));
    }
    Ok(out)
}

/// `FindSymbol`：按名字跨文件检索定义位置，精确 > 前缀 > 子串。
fn find_code_symbol(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let query = str_arg(input, "query")?;
    let scope = input
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| resolve(ctx, raw));
    if let Some(scope) = &scope {
        guard_read(ctx, scope)?;
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let root = effective_cwd(ctx);
    let hits =
        lunac_indexer::code_index::find_symbol(&root, &query, scope.as_deref(), limit)?;
    if hits.is_empty() {
        return Ok(format!(
            "no symbols matched '{query}' in {}",
            scope.as_deref().unwrap_or(&root).display()
        ));
    }
    let mut out = String::new();
    for symbol in &hits {
        out.push_str(&format!(
            "{}:{}-{} {} {} {}\n",
            symbol.file,
            symbol.start_line,
            symbol.end_line,
            symbol.kind,
            symbol_display(symbol),
            symbol.signature
        ));
    }
    Ok(out)
}

/// `ReadSymbol`：按 AST 边界取一个符号的完整源码（带 1-based 行号）。
fn read_code_symbol(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let path = resolve(ctx, &str_arg(input, "path")?);
    guard_read(ctx, &path)?;
    let symbol_name = str_arg(input, "symbol")?;
    let hits = lunac_indexer::code_index::read_symbol(&path, &symbol_name)?;
    // M9：ReadSymbol 同样是「模型看到过这份文件」，写前乐观锁据此校验。
    if let Ok(meta) = fs::metadata(&path) {
        if let Ok(bytes) = fs::read(&path) {
            record_file_read(ctx, &path, &meta, &bytes);
        }
    }
    let mut out = String::new();
    for (symbol, body) in &hits {
        out.push_str(&format!(
            "{} {} [L{}-L{}] {}\n{}\n",
            symbol.kind,
            symbol_display(symbol),
            symbol.start_line,
            symbol.end_line,
            path.display(),
            body.trim_end()
        ));
    }
    Ok(out)
}

// ── 写类工具的按路径互斥（2026-11-15）────────────────────────────────
//
// 为什么需要：主循环里写类工具是**串行**的（`parallel_safe` 不含 Write / Edit /
// NotebookEdit），但**并行子代理**（最多 3 个，`SUBAGENT_PARALLELISM`）可以同时写同一个
// 文件 —— 典型丢更新：两个子代理各读一遍、各改一处，后写的把先写的覆盖掉。
// 这里按「规范化小写路径」哈希到 64 个分片锁之一：同文件必串行，不同文件互不影响。
const WRITE_LOCK_SHARDS: usize = 64;

/// 64 个分片锁本体（进程级、只初始化一次）。
///
/// 单拆出来是为了让 `apply_patch` 能按**分片下标**去重再加锁（CMD-100B）：两条不同路径
/// 哈希到同一分片时，按路径去重挡不住「同一线程二次锁同一把 `Mutex`」的自死锁。
fn write_lock_shards() -> &'static Vec<Mutex<()>> {
    static SHARDS: OnceLock<Vec<Mutex<()>>> = OnceLock::new();
    SHARDS.get_or_init(|| (0..WRITE_LOCK_SHARDS).map(|_| Mutex::new(())).collect())
}

/// 路径 → 分片下标（小写化后 FNV-1a）。
///
/// 小写化：Windows 路径大小写不敏感，`C:\A.rs` 与 `c:\a.rs` 必须是同一把锁。
fn write_lock_shard_index(path: &Path) -> usize {
    let key = path.to_string_lossy().to_lowercase();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash as usize) % WRITE_LOCK_SHARDS
}

fn write_lock_for(path: &Path) -> &'static Mutex<()> {
    &write_lock_shards()[write_lock_shard_index(path)]
}

// ── Write ────────────────────────────────────────────────────────

/// 写入前的编码闸（2026-11-05，§待办 1-17 第 5 条）。
///
/// 两个真实故障：
///   · PowerShell 生成的 tweak 带 UTF-8 BOM，TweakXL 在 `1:1` 报 `Expected group name`，
///     整份静默跳过 ⇒ 连续五轮「正常」作废；
///   · `neck-ab.cmd` 是 UTF-8 无 BOM，`cmd.exe` 按系统代码页 936 解码中文注释，
///     `if (...) else (...)` 解析崩溃、`ren` 一次都没执行，窗口一闪而过。
///
/// 规则：任何写入一律去掉开头的 BOM —— **`BOM_EXT` 里的例外保留**；`.cmd` / `.bat` 的正文
/// 必须是纯 ASCII，否则直接拒绝，并告诉模型把逻辑放进 `.mjs` / `.ps1`、`.cmd` 只留一行
/// ASCII 壳。
///
/// CMD-028 P1-28：`.ps1` / `.nsi` 原来被「一律去 BOM」误伤 —— 而且与本项目自己的教训
/// 直接冲突（见 `Cargo.toml` 里 ImageAnnotate 那段注释：2026-10-27 的中文乱码根因正是
/// **PowerShell 5.1 按 GB2312 读无 BOM 的 .ps1**）。NSIS 的 `.nsi` 同样靠 BOM 判 UTF-8。
/// 所以这几个扩展名：**输入的 BOM 原样保留**；不带 BOM 但含非 ASCII 时**补一个 BOM**
/// （否则 Windows PowerShell 5.1 会按 936 解码，脚本里的中文一律变乱码）。
pub(crate) fn normalize_write_content(path: &Path, content: &str) -> Result<String, String> {
    const BOM: char = '\u{feff}';
    let has_bom = content.starts_with(BOM);
    let text = content.strip_prefix(BOM).unwrap_or(content);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // 需要 UTF-8 BOM 的扩展名（见上）
    let wants_bom = matches!(ext.as_str(), "ps1" | "psm1" | "nsi" | "nsh");
    if matches!(ext.as_str(), "cmd" | "bat") {
        if let Some((i, ch)) = text.char_indices().find(|(_, c)| !c.is_ascii()) {
            return Err(format!(
                "Refusing to write non-ASCII content to {}: cmd.exe decodes .cmd/.bat with the \
                 system code page (936 here), so Chinese text breaks `if (...) else (...)` blocks \
                 and the file silently does nothing. Put the logic in a .mjs or .ps1 file and keep \
                 the .cmd as a one-line ASCII wrapper (first non-ASCII char at byte {i}: {ch:?}).",
                path.display()
            ));
        }
    }
    if wants_bom && (has_bom || !text.is_ascii()) {
        // 原本有 BOM ⇒ 保留；原本没有但含非 ASCII ⇒ 补上（PowerShell 5.1 / NSIS 的判据）。
        return Ok(format!("{BOM}{text}"));
    }
    Ok(text.to_string())
}

/// BE-1 P1-6：`Write` 覆盖大文件时，新正文小到像「误截断」的判据。
///
/// 触发条件（三个同时成立）：旧文件 `> 8192` 字节、新正文 `< 512` 字节、且新正文
/// 不足旧文件的 10%（>90% 的内容凭空消失）。阈值刻意保守：正常的整文件重写几乎不会
/// 从 8KB 缩到几百字节；真要做这种重写可以显式传 `allow_truncate: true`。
fn write_truncates_large_file(old_len: u64, new_len: usize, allow_truncate: bool) -> bool {
    !allow_truncate
        && old_len > 8_192
        && new_len < 512
        && (new_len as u64).saturating_mul(10) < old_len
}

fn write(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "Write") {
        return Err(why);
    }
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    r4_guard_write(ctx, "Write", &path)?;
    // 与并行子代理按文件互斥（见 `write_lock_for`）：整段写盘期间持有，覆盖「建目录 + 写」。
    let _write_guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());
    let content = normalize_write_content(&path, &str_arg(input, "content")?)?;
    // M9：覆盖既有文件前先验乐观锁（未读文件默认放行，严格模式可打开）。
    guard_stale_write(ctx, &path)?;

    // BE-1 P1-6：写之前先看磁盘上的旧文件。`Write` 是最常见的误伤入口 —— 模型读了
    // 一个大文件、只想改几行，却把整份重写成几百字节，目录里就只剩一个残片。
    let old_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let allow_truncate = input
        .get("allow_truncate")
        .and_then(Value::as_bool)
        == Some(true);
    if write_truncates_large_file(old_len, content.len(), allow_truncate) {
        return Err(format!(
            "Refusing to overwrite {}: the existing file is {old_len} bytes and the new content \
             is only {} bytes (>90% truncation of a file larger than 8192 bytes). This looks like \
             accidental data loss. Use Edit or ApplyPatch to change only the lines that differ, \
             or pass allow_truncate: true if the tiny whole-file rewrite is intentional.",
            path.display(),
            content.len()
        ));
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    // CMD-028 P1-28：**原子写**（同目录临时文件 + rename）。
    //
    // `fs::write` 是先截断再写：进程在两步之间被打断（用户点停止 / 崩溃 / 断电），
    // 磁盘上留下的是一个**空文件或半截文件** —— 而这正是 `Write` 最常见的用法
    // （覆盖一个正在被 `cargo` / `node` 读的源码）。rename 于同卷是原子的，
    // 读到旧版或新版，不会读到「什么都不剩」。
    write_atomic(&path, content.as_bytes())?;
    // BE-1 P1-5：写成功后，这个路径的所有族窗口缓存都失效（下一次 Read 必须重放全文）。
    invalidate_read_cache(ctx, &path);
    // M9：账本同步到本次写入后的内容，避免下一次 Edit 被旧 sha 误伤。
    refresh_read_ledger(ctx, &path);
    Ok(format!(
        "Wrote {} bytes to {}",
        content.len(),
        path.display()
    ))
}

/// 同目录临时文件 + `rename`（同卷 rename 是原子的）。
///
/// 临时文件名带进程 id + 纳秒：并行子代理写同一个目录时不会互相踩（`write_lock_for`
/// 只保证同一个**目标路径**串行）。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".to_string());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_file_name(format!(".{file_name}.{}.{stamp}.tmp", std::process::id()));
    let write_tmp = || -> Result<(), String> {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        // 落盘再 rename：否则「rename 成功但内容仍在页缓存」，断电后可能只剩空文件。
        f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    };
    if let Err(e) = write_tmp() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // rename 失败（目标被独占打开）⇒ 清掉临时文件，并把原始错误交出去。
            let _ = fs::remove_file(&tmp);
            Err(format!("{}: {e}", path.display()))
        }
    }
}

// ── Edit ─────────────────────────────────────────────────────────

/// `old_string` 没找到时的最近似行：取 `old` 里最长的一行（>= 8 字），在文件里按
/// 空白折叠后匹配。命中就返回 1-based 行号 + 片段，让模型只重读这一小段。
///
/// 一行 >= 8 字都没有时（`fn f() {` 这种短签名片段很常见）退到「最长且 >= 3 字」的
/// 非空行 —— 有提示总比一句干巴巴的 `not found` 强，而 >= 3 字的下限把 `}` / `);`
/// 这类纯符号行挡在外面（它们几乎命中任意一行，等于误导）。
fn nearest_line_hint(text: &str, old: &str) -> Option<(usize, String)> {
    let longest_at_least = |min: usize| {
        old.lines()
            .map(str::trim)
            .filter(|line| line.chars().count() >= min)
            .max_by_key(|line| line.chars().count())
    };
    let needle = longest_at_least(8).or_else(|| longest_at_least(3))?;
    let needle = needle.split_whitespace().collect::<Vec<_>>().join(" ");
    if needle.is_empty() {
        return None;
    }
    for (index, line) in text.lines().enumerate() {
        let candidate = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if candidate.contains(&needle) {
            let snippet: String = line.trim().chars().take(160).collect();
            return Some((index + 1, snippet));
        }
    }
    None
}

fn edit(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "Edit") {
        return Err(why);
    }
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    r4_guard_write(ctx, "Edit", &path)?;
    // 读-改-写整段持锁（丢更新的就是这一段），与 `Write` 同一把分片锁。
    let _write_guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());
    // M9：磁盘 sha 与本会话最后一次 Read 不一致 ⇒ 拒绝，绝不覆盖外部修改。
    guard_stale_write(ctx, &path)?;

    let old = str_arg(input, "old_string")?;
    if old.is_empty() {
        return Err("old_string must not be empty".into());
    }
    let new = str_arg(input, "new_string")?;
    let replace_all = input
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // `Read` 是拿 `str::lines()` 渲染的（行尾的 `\r` 被吃掉），所以调用方给的多行
    // `old_string` 一律是 LF；而 Windows 上的目标文件常是 CRLF ⇒ 直接匹配 0 次，
    // 报出来的就是「old_string not found」。命中 0 次时用 CRLF 形态重试一次，
    // 且 `new` 一起换成 CRLF —— 否则一次编辑就把目标段落混成混合行尾。
    let mut old = old;
    let mut new = new;
    let mut count = text.matches(&old).count();
    if count == 0 && !old.contains("\r\n") && old.contains('\n') && text.contains("\r\n") {
        let old_crlf = old.replace('\n', "\r\n");
        let crlf_count = text.matches(&old_crlf).count();
        if crlf_count > 0 {
            new = new.replace('\n', "\r\n");
            old = old_crlf;
            count = crlf_count;
        }
    }
    if count == 0 {
        // 2026-11-21 长跑：Edit 失败后模型会整文件重读再猜，140 次工具里最常见的浪费。
        // 这里直接给最近似的一行（行号 + 片段），让它只重读那一小段。
        let hint = nearest_line_hint(&text, &old)
            .map(|(line, snippet)| format!("; closest line {line}: {snippet}"))
            .unwrap_or_default();
        return Err(format!("old_string not found in {}{hint}", path.display()));
    }
    if count > 1 && !replace_all {
        return Err(format!(
            "old_string appears {count} times in {} — add more context or set replace_all=true",
            path.display()
        ));
    }

    let updated = if replace_all {
        text.replace(&old, &new)
    } else {
        text.replacen(&old, &new, 1)
    };
    // 与 Write 同一道编码闸：编辑后的全文也不得带 BOM，`.cmd` / `.bat` 不得含非 ASCII。
    let updated = normalize_write_content(&path, &updated)?;
    fs::write(&path, updated.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    // BE-1 P1-5：编辑成功后让该路径的重复读缓存失效。
    invalidate_read_cache(ctx, &path);
    refresh_read_ledger(ctx, &path);
    Ok(format!(
        "Edited {}: replaced {count} occurrence(s)",
        path.display()
    ))
}

// ── NotebookEdit ─────────────────────────────────────────────────

/// `NotebookEdit` 的三种编辑模式（Claude Code 口径）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum NotebookMode {
    Replace,
    Insert,
    Delete,
}

/// 按 cell 编辑 Jupyter notebook（`.ipynb`）—— **写类**，拦法与 `Edit` 同源。
///
/// **为什么单开一件、不拿 `Edit` 改 `.ipynb`**：notebook 是结构化 JSON
/// （`cells[]` + `metadata` + `nbformat`），字符串替换在转义后的 `source` 数组上极易改错
/// 结构；本工具按 cell 定位、**只动目标 cell**，其余原样保留。
///
/// **结构与风格**：解析成 `serde_json::Value` 改完再序列化。key 顺序天然是字典序 ——
/// 这正是 Jupyter `nbformat` 的落盘口径（`json.dumps(..., indent=1, sort_keys=True)`）；
/// 缩进由 [`detect_indent`] 沿用原文件，末尾换行也照原样保留 ⇒ 未改动的部分逐字节不变。
fn notebook_edit(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "NotebookEdit") {
        return Err(why);
    }
    let path = resolve(ctx, &str_arg(input, "notebook_path")?);
    r4_guard_write(ctx, "NotebookEdit", &path)?;
    // 读-改-写整段持锁（与 `Write` / `Edit` 同一把分片锁）。
    let _write_guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());

    let mode = match input.get("edit_mode").and_then(Value::as_str).unwrap_or("replace") {
        "replace" => NotebookMode::Replace,
        "insert" => NotebookMode::Insert,
        "delete" => NotebookMode::Delete,
        other => {
            return Err(format!(
                "edit_mode must be \"replace\", \"insert\" or \"delete\", got \"{other}\""
            ))
        }
    };
    let new_source = input.get("new_source").and_then(Value::as_str).unwrap_or("");
    let cell_type = input.get("cell_type").and_then(Value::as_str);
    if let Some(ct) = cell_type {
        if ct != "code" && ct != "markdown" {
            return Err(format!("cell_type must be \"code\" or \"markdown\", got \"{ct}\""));
        }
    }
    if mode == NotebookMode::Insert && cell_type.is_none() {
        return Err("cell_type is required when edit_mode is \"insert\"".into());
    }
    // replace / insert 必须有正文（空串 = 清空是合法的）；字段整个缺失多半是模型漏带。
    if mode != NotebookMode::Delete && input.get("new_source").is_none() {
        return Err("new_source is required for replace / insert".into());
    }
    let cell_id = input.get("cell_id").and_then(Value::as_str).filter(|s| !s.is_empty());
    let cell_number = match input.get("cell_number").and_then(Value::as_i64) {
        Some(n) if n >= 0 => Some(n as usize),
        Some(n) => return Err(format!("cell_number must be >= 0, got {n}")),
        None => None,
    };

    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let trailing_nl = text.ends_with('\n');
    let indent = detect_indent(&text);
    let mut doc: Value = serde_json::from_str(&text).map_err(|e| {
        format!("{} is not a valid notebook (JSON parse failed): {e}", path.display())
    })?;
    if !doc.is_object() {
        return Err(format!(
            "{} is not a Jupyter notebook (top level is not a JSON object)",
            path.display()
        ));
    }
    // cell 是否带 id（nbformat 4.5+ 要求；老 notebook 没有）—— 插入新 cell 时据此决定要不要
    // 生成 id，免得给老格式塞一个它不认的字段。
    let uses_ids = doc.get("nbformat_minor").and_then(Value::as_u64).is_some_and(|m| m >= 5)
        || doc
            .get("cells")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|c| c.get("id").is_some()));

    let summary = {
        let cells = doc.get_mut("cells").and_then(Value::as_array_mut).ok_or_else(|| {
            format!("{} is not a Jupyter notebook (no \"cells\" array)", path.display())
        })?;
        match mode {
            NotebookMode::Delete => {
                let i = locate_cell(cells, cell_id, cell_number, false, &path)?;
                cells.remove(i);
                format!(
                    "Deleted cell {i} from {} — {} cell(s) remain",
                    path.display(),
                    cells.len()
                )
            }
            NotebookMode::Replace => {
                let i = locate_cell(cells, cell_id, cell_number, false, &path)?;
                {
                    let obj = cells[i].as_object_mut().ok_or_else(|| {
                        format!("cell {i} in {} is not a JSON object", path.display())
                    })?;
                    // 沿用原 cell 的 source 写法（列表 / 字符串）；缺省按 Jupyter 的列表写。
                    let as_list = !matches!(obj.get("source"), Some(Value::String(_)));
                    obj.insert("source".into(), source_value(new_source, as_list));
                    if let Some(ct) = cell_type {
                        obj.insert("cell_type".into(), Value::String(ct.into()));
                    }
                }
                format!(
                    "Replaced the source of cell {i} in {} — {} cell(s) total",
                    path.display(),
                    cells.len()
                )
            }
            NotebookMode::Insert => {
                let i = locate_cell(cells, cell_id, cell_number, true, &path)?;
                let ct = cell_type.unwrap_or("code");
                cells.insert(i, build_notebook_cell(ct, new_source, uses_ids));
                format!(
                    "Inserted a {ct} cell at position {i} in {} — {} cell(s) total",
                    path.display(),
                    cells.len()
                )
            }
        }
    };

    // 序列化：沿用原缩进，末尾换行照原样保留 ⇒ 未改动的行逐字节不变。
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_slice());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    doc.serialize(&mut ser)
        .map_err(|e| format!("failed to serialize {}: {e}", path.display()))?;
    let mut out = String::from_utf8(buf)
        .map_err(|e| format!("serialized notebook for {} is not valid UTF-8: {e}", path.display()))?;
    if trailing_nl {
        out.push('\n');
    }
    fs::write(&path, out.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    invalidate_read_cache(ctx, &path);
    Ok(summary)
}

/// 解析目标 cell 的下标。`for_insert` 时允许等于 `cells.len()`（追加），且 `cell_id` 的
/// 语义是「插到该 cell **之后**」；replace / delete 则必须是已存在的 cell。
fn locate_cell(
    cells: &[Value],
    cell_id: Option<&str>,
    cell_number: Option<usize>,
    for_insert: bool,
    path: &Path,
) -> Result<usize, String> {
    if let Some(id) = cell_id {
        let pos = cells
            .iter()
            .position(|c| c.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("cell id \"{id}\" not found in {}", path.display()))?;
        return Ok(if for_insert { pos + 1 } else { pos });
    }
    let n = cells.len();
    match cell_number {
        Some(k) if for_insert && k <= n => Ok(k),
        Some(k) if !for_insert && k < n => Ok(k),
        Some(k) => Err(format!(
            "cell_number {k} is out of range for {} ({n} cell(s))",
            path.display()
        )),
        None if for_insert => Ok(n),
        None => Err(format!(
            "{}: specify cell_id or cell_number to select a cell",
            path.display()
        )),
    }
}

/// 把一段源文本转成 notebook 的 `source` 取值。`as_list` = Jupyter 的规范写法（按行拆成
/// 字符串数组，除最后一段外每段以 `\n` 结尾）；否则写成单个字符串（沿用原 cell 的写法）。
fn source_value(text: &str, as_list: bool) -> Value {
    if as_list {
        Value::Array(
            text.split_inclusive('\n')
                .map(|line| Value::String(line.to_string()))
                .collect(),
        )
    } else {
        Value::String(text.to_string())
    }
}

/// 造一个新的 notebook cell。字段顺序与 Jupyter 一致 —— `serde_json` 的 Map 是字典序，
/// 正好与 `nbformat` 的 `sort_keys=True` 落盘口径相同。
fn build_notebook_cell(cell_type: &str, source: &str, uses_ids: bool) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("cell_type".into(), Value::String(cell_type.to_string()));
    if cell_type == "code" {
        m.insert("execution_count".into(), Value::Null);
    }
    if uses_ids {
        m.insert("id".into(), Value::String(random_cell_id()));
    }
    m.insert("metadata".into(), json!({}));
    if cell_type == "code" {
        m.insert("outputs".into(), json!([]));
    }
    m.insert("source".into(), source_value(source, true));
    Value::Object(m)
}

/// 新 cell 的 `id`（8 字节随机 → 16 位十六进制）。只在 notebook 用 id 时才调用。
/// getrandom 失败退回时间 / pid 熵（与 mcp_oauth 的兜底同款；id 只需唯一、不需密码学强度）。
fn random_cell_id() -> String {
    let mut buf = [0u8; 8];
    if getrandom::getrandom(&mut buf).is_err() {
        let mut seed = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ (std::process::id() as u64).rotate_left(17);
        for b in buf.iter_mut() {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *b = (seed >> 33) as u8;
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// 取原文件的缩进风格（第一个缩进行的前导空白）。Jupyter 落盘恒为 1 个空格；这里照抄原文件，
/// 凡是标准的 notebook 都能沿用，避免整文件重排。解析不出（单行 / 非 pretty）时退回 1 空格。
fn detect_indent(text: &str) -> Vec<u8> {
    for line in text.lines().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let ws: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if !ws.is_empty() {
            return ws.into_bytes();
        }
        break; // 顶级键没有缩进 ⇒ 不是 pretty 输出，用默认
    }
    b" ".to_vec()
}

// ── CMD-116 S-5：别拿 Start-Sleep 去「等」后台命令 ──────────────────
//
// 事故（CMD-113 实测）：后台在跑的 `cargo test` 还没结束，模型发了一条
// `PowerShell { Start-Sleep -Seconds 120; Select-String ... }` 去**轮询**它的结果 ——
// 白等 120s、撞满超时，而那条命令的输出来了我就会**自动**送到下一轮。
//
// 判据只有一条：**有没有后台命令在跑**。它只存在于 main.rs 的 `BACKGROUND_CMDS`，
// 而本文件不能反向依赖（main 是 `crate` 根，只能由它调进来）。故这里只在
// `is_long_sleep_poll_command` 命中时才向 main.rs 问一句「现在有后台命令吗」，问不到
// （没有钩子 / 拿到锁失败）一律**放行** —— 宁可漏拦一条 `Start-Sleep`，也不能把
// 本该执行的命令误拦。


#[cfg(test)]
std::thread_local! {
    /// 单测用的替身「后台命令数」：`Some(n)` = 本次调用按 n 判定，不碰宿主真台账。
    ///
    /// 存在的理由：单测里**不能**替 main.rs 装那根全局钩子（见 [`background_probe`]），
    /// 否则同一份测试二进制里别的用例（后台命令 / 后台子代理）会被它永久改写判定。
    static FAKE_BACKGROUND: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// 「现在有一条命令正在后台跑吗」—— 由 `main.rs` 在 `main()` 开头装上。
///
/// 用函数指针而不是 static `bool`：判定是**动态**的（后台命令会结束），钩子后面读的
/// 是那张按 id 增删的表（`main::BACKGROUND_CMDS`）。
static BACKGROUND_PROBE: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

/// 安装 [`BACKGROUND_PROBE`] —— 装配点见 `main.rs`（本文件的判据只读它）。
pub fn set_background_probe(probe: fn() -> bool) {
    // 返回 `Result` 而不是直接 `unwrap`：重复安装（同一个进程跑两次 main 的测试号）
    // 只该保留第一根，不该 panic。
    let _ = BACKGROUND_PROBE.set(probe);
}

/// 是否真有后台命令在跑。**任何不确定都返回 `false`**（见上：只许漏拦、不许误拦）。
fn background_cmd_running() -> bool {
    #[cfg(test)]
    if let Some(n) = FAKE_BACKGROUND.with(std::cell::Cell::get) {
        return n > 0;
    }
    BACKGROUND_PROBE.get().is_some_and(|probe| probe())
}

/// 段首关键字：命中后**整段**都不能出现等待 / 轮询命令。
///
/// 为什么不止拦段首：真实事故正是 `Start-Sleep -Seconds 120; Select-String ...` ——
/// `;` 之后还有活要干，只拦「整条就以 sleep 开头」会漏掉它。而 `Start-Sleep; echo ok`
/// 这种段首 + 后续只读拼接，同样是空等。
const WAIT_SEGMENT_STARTS: [&str; 7] =
    ["start-sleep", "sleep ", "timeout ", "ping ", "wait-event", "wait-process", "while "];

/// 段内出现这些**「后面还在往下干活」**的组合符 ⇒ 这一小段不是空等
/// （`sleep 5 && cargo test`、`Get-Content x | Select-String y`）。
const WAIT_SEGMENT_HINTS: [&str; 3] = ["&&", "|", ">"];

/// 段首是 `timeout` 时的空等形态：cmd 自带的定时器 `timeout /t 60`（`/t` = 等几秒）。
/// 反例 `timeout 30 cargo test` 是 GNU 那套「给命令设上限」，**不是空等**，必须放行。
fn is_timeout_poll(seg: &str) -> bool {
    seg.contains("/t")
}

/// 拆成命令段：按 `;` / `&&` / `||` / 换行切，丢掉空段。双引号里的分隔符不切。
fn shell_segments(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                cur.push(ch);
            }
            ';' | '\n' | '\r' if !quoted => {
                out.push(std::mem::take(&mut cur));
            }
            '&' | '|' if !quoted => {
                if chars.peek() == Some(&ch) {
                    let _ = chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out.retain(|s| !s.trim().is_empty());
    out
}

/// 这条命令是不是「拿睡等去等别的东西」—— 命中即拦（前提：有后台命令在跑）。
///
/// 认三种形态：
///   ① 任一段以 `start-sleep` / `sleep ` / `timeout ` 打头（大小写无关、已 trim）；
///   ② 任一段以 `ping` / `wait-event` / `wait-process` / `while` 打头 —— 同属空等；
///   ③ 整条命令里出现时长 >= 15s 的 `Start-Sleep`（`-s` / `-seconds` / `-milliseconds`）。
/// 「普通命令」一律 `false`：`cargo test` / `Get-Content foo.log` / `git status` 不会被误伤。
pub fn is_long_sleep_poll_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    // ③ 时长 >= 15s 的睡等：哪怕它藏在 `& { ... }` / 管道中间，也算在等。
    for (marker, unit_ms) in
        [("-seconds", 1000u64), ("-milliseconds", 1), ("-s ", 1000), ("-s=", 1000)]
    {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(marker) {
            let start = from + pos + marker.len();
            let digits: String = lower[start..]
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(value) = digits.parse::<u64>() {
                if value.saturating_mul(unit_ms) >= 15_000 {
                    return true;
                }
            }
            from = start;
        }
    }
    // ①② 逐段看段首关键字。
    shell_segments(command).iter().any(|segment| {
        let seg = segment.trim().to_ascii_lowercase();
        if !WAIT_SEGMENT_STARTS.iter().any(|kw| seg.starts_with(kw)) {
            return false;
        }
        // `timeout` 另有自己的判据（见 `is_timeout_poll`）：GNU 那套设上限不算空等。
        if seg.starts_with("timeout") {
            return is_timeout_poll(&seg);
        }
        !WAIT_SEGMENT_HINTS.iter().any(|hint| seg.contains(hint))
    })
}

/// `is_long_sleep_poll_command` 的**拦截出口**：真的在空等后台命令时回一条拒信，
/// 不再起进程（省掉整段等待）。其余情况返回 `None`，调用方照常执行。
fn block_sleep_poll(command: &str) -> Option<String> {
    if !is_long_sleep_poll_command(command) || !background_cmd_running() {
        return None;
    }
    crate::log::info("shell: 拒绝 Start-Sleep/sleep 轮询（后台命令在跑，结果会自动送达）");
    Some(
        "Do not call Start-Sleep/sleep/timeout while a background command is running; its output \
         is delivered automatically when it finishes. Yield or do other work instead."
            .to_string(),
    )
}

// ── Cmd / PowerShell ────────────────────────────────────────────
//
// 两个工具除了「怎么起进程」之外完全一样：并发读干管道防死锁、超时 kill、
// 结果拼成「exit code + stdout + stderr」再走同一个上限截断，故共用 run_shell。

fn cmd(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "Cmd") {
        return Err(why);
    }
    let command = str_arg(input, "command")?;
    r4_guard_command(ctx, "Cmd", &command)?;
    // CMD-116 S-5：后台命令在跑时，别拿 `timeout /t 60` / `sleep 30` 在这儿空等。
    if let Some(why) = block_sleep_poll(&command) {
        return Err(why);
    }
    // Windows cmd.exe 默认按控制台代码页（中文 Windows = 936）输出内建命令文本，
    // 而宿主把管道当 UTF-8 解码 ⇒ 中文整片变成替换字符。只在本进程切换代码页，
    // 不改变命令本身的语义与退出码。
    let shell_command = cmd_with_utf8_code_page(&command);
    let timeout = timeout_arg(input);
    let bypass = input
        .get("bypass_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !bypass {
        let mut run = run_command_sandboxed(ctx, &shell_command, timeout, None)?;
        if is_sandbox_init_failure(run.exit_code) {
            run = run_command_sandboxed(
                ctx,
                &shell_command,
                timeout,
                Some(crate::sandbox_win::SandboxLevel::RestrictedToken),
            )?;
        }
        if is_sandbox_init_failure(run.exit_code) {
            let out = run_cmd_legacy(ctx, &shell_command, timeout)?;
            return Ok(out + SANDBOX_INIT_FALLBACK_TAIL);
        }
        let out = apply_budget("Cmd", run.text);
        return Ok(with_toolchain_blocked_hint(out, run.exit_code));
    }

    Ok(run_cmd_legacy(ctx, &shell_command, timeout)? + SANDBOX_BYPASS_TAIL)
}

/// `cmd.exe` 的 UTF-8 代码页前缀。
///
/// 用 `&` 而不是 `&&`：即使 `chcp` 本身失败也照常执行原命令，退出码仍是**原命令**
/// 的退出码（`cmd /C` 取最后一条命令的退出码）。`>nul` 避免把「Active code page」
/// 混进工具输出。非 Windows 原样返回（`run_cmd_legacy` 那边走 `sh -c`）。
fn cmd_with_utf8_code_page(command: &str) -> String {
    if cfg!(windows) {
        format!("chcp 65001>nul & {command}")
    } else {
        command.to_string()
    }
}

fn run_cmd_legacy(ctx: &Ctx, command: &str, timeout: u64) -> Result<String, String> {
    // 必须用 `raw_arg` 原样拼命令行：`Command::arg` 会按 MSVC 的引号规则把命令里的
    // `"` 转义成 `\"`（命令含空格时必然触发），而 `cmd /C` 的引号语义是 cmd **自己**
    // 解释的、不认这个转义 ⇒ 反斜杠原样进了结果（实测 `echo "a b"` 输出 `\"a b\"`，
    // 拿引号包参数的真实命令如 `git commit -m "..."` 会整条变形）。
    // 同一坑在 A9 的 hooks 上踩过一次，见 `hooks.rs` 的 `run_one`。
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.raw_arg("/C").raw_arg(command);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    run_shell(ctx, &mut cmd, timeout, command)
}

fn powershell(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "PowerShell") {
        return Err(why);
    }
    let command = str_arg(input, "command")?;
    r4_guard_command(ctx, "PowerShell", &command)?;
    // CMD-116 S-5：见 `is_long_sleep_poll_command`（事故：`Start-Sleep -Seconds 120; …`）。
    if let Some(why) = block_sleep_poll(&command) {
        return Err(why);
    }
    let timeout = timeout_arg(input);
    let bypass = input
        .get("bypass_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !bypass {
        let full = powershell_encoded_command(&command, &effective_cwd(ctx));
        let mut run = run_command_sandboxed(ctx, &full, timeout, None)?;
        if is_sandbox_init_failure(run.exit_code) {
            run = run_command_sandboxed(
                ctx,
                &full,
                timeout,
                Some(crate::sandbox_win::SandboxLevel::RestrictedToken),
            )?;
        }
        if is_sandbox_init_failure(run.exit_code) {
            let out = run_powershell_legacy(ctx, &command, timeout)?;
            return Ok(out + SANDBOX_INIT_FALLBACK_TAIL);
        }
        let out = apply_budget("PowerShell", run.text);
        return Ok(with_toolchain_blocked_hint(out, run.exit_code));
    }

    Ok(run_powershell_legacy(ctx, &command, timeout)? + SANDBOX_BYPASS_TAIL)
}

fn run_powershell_legacy(
    ctx: &Ctx,
    command: &str,
    timeout: u64,
) -> Result<String, String> {
    // `-NoProfile` 跳过用户 profile（更干净也更快）；`-NonInteractive` 防
    // 脚本卡在 Read-Host 之类的地方干等到超时。
    // 前缀的两行是编码兜底：重定向到管道时 PowerShell 5.1 按控制台的
    // ANSI 码页输出（中文 Windows = GBK），而我们把管道当 UTF-8 解码，
    // 不切 UTF-8 的话中文输出会整片变成替换字符。
    //
    // **这里刻意用 `arg` 而不是 `raw_arg`**：与 `Cmd` 的 `cmd /C` 不同，
    // `powershell.exe` 的解析器认得 MSVC 那套 `\"` 转义（`Write-Output "a b"`
    // 实测输出正确），改成 raw_arg 反而要自己拼整条命令行、徒增风险。
    // 断言见单测 `quoted_shell_arguments_survive_the_command_line`。
    let mut cmd = Command::new("powershell");
    cmd.arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(format!(
            "$ProgressPreference='SilentlyContinue';$OutputEncoding=[Text.Encoding]::UTF8;[Console]::OutputEncoding=[Text.Encoding]::UTF8;{}{command}",
            // 与沙箱那条 `-EncodedCommand` 同源：`current_dir()` 落不下去时（容器 / 受限令牌
            // 对父级目录没有 traverse 权限）工作目录会漂到 `C:\`，这里再切一次兜住。
            powershell_set_location_prefix(&effective_cwd(ctx))
        ));
    run_shell(ctx, &mut cmd, timeout, command)
}

/// `PowerShell` 的沙箱形态：用 `-EncodedCommand`（UTF-16LE + base64）避免把带
/// 引号的脚本经 `cmd.exe /C` 再转义一次。语义与 `run_shell` 那条 `-Command`
/// 完全一致（同样的 UTF-8 前缀）。
fn powershell_encoded_command(command: &str, cwd: &Path) -> String {
    use base64::Engine as _;
    let script = format!(
        "$ProgressPreference='SilentlyContinue';$OutputEncoding=[Text.Encoding]::UTF8;[Console]::OutputEncoding=[Text.Encoding]::UTF8;{}{command}",
        powershell_set_location_prefix(cwd)
    );
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("powershell -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

/// PowerShell 进入后的 `Set-Location` 前缀。
///
/// 为什么需要：AppContainer（以及受限令牌）下 `CreateProcessW` 的 `lpCurrentDirectory`
/// 常常落不下去 —— 容器对 `<root>` 父级目录没有 traverse 权限，进程直接以 `C:\` 起，
/// 于是 `Get-Location`、相对路径读写全漂到盘根。这里让脚本**自己**再切一次：
///   · `-LiteralPath`：cwd 里的 `[` / `]` / `` ` `` 不被当通配符；
///   · 单引号按 PowerShell 规则倍写成 `''`；
///   · `-ErrorAction SilentlyContinue`：真切不动（目录不存在 / 无权限）时**不许**中断
///     用户命令 —— 工作目录对不对是模型能从输出里看出来的事实，命令语义必须照旧。
///
/// 空路径（`Path::new("")`）返回空串：没有可信 cwd 时不要瞎写一条 `Set-Location ''`。
fn powershell_set_location_prefix(cwd: &Path) -> String {
    let raw = cwd.display().to_string();
    if raw.is_empty() {
        return String::new();
    }
    let escaped = raw.replace('\'', "''");
    format!("try {{ Set-Location -LiteralPath '{escaped}' -ErrorAction SilentlyContinue }} catch {{}};")
}

const SANDBOX_BYPASS_TAIL: &str = "\n[sandbox] bypassed: `bypass_sandbox: true` was explicitly \
    approved by the user; this command ran directly as the user, with NO kernel filesystem or \
    network isolation.";

const SANDBOX_INIT_FALLBACK_TAIL: &str = "\n[sandbox] fallback: the kernel-isolated process \
    could not initialize this binary, so it was re-run directly as the user. This run has NO \
    kernel filesystem or network isolation; treat it as unconfined.";

/// E8：AppContainer 对 `C:\Program Files\nodejs` / `D:\Git\cmd` 这类工具链目录授予只读 ACE
/// 失败（`SetNamedSecurityInfoW rc=5`，当前用户没有 WRITE_DAC）后，子进程里 `node` / `npm` /
/// `npx` / `git` 会报「不是内部或外部命令」。实机日志里模型会花 25 轮、600s 试图用
/// `electron.exe` 写临时脚本绕行 —— 必须一次性把**受限事实**告诉它，而不是让它继续猜。
///
/// 判据（两条任一成立，且确实有受限目录）：
///   · 退出码非 0（`None` = 超时 / 被停，同样算失败）；
///   · 输出里出现 `不是内部或外部命令` / `CommandNotFoundException` / `is not recognized`。
///
/// 只作为**本次 `tool_result` 的尾部**追加，绝不进系统提示词前缀（前缀必须逐字节冻结）。
fn toolchain_blocked_hint(
    text: &str,
    exit_code: Option<i32>,
    blocked: &[PathBuf],
) -> Option<String> {
    if blocked.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let command_missing = text.contains("不是内部或外部命令")
        || text.contains("CommandNotFoundException")
        || lower.contains("is not recognized");
    if matches!(exit_code, Some(0)) && !command_missing {
        return None;
    }
    let mut dirs: Vec<String> = blocked
        .iter()
        .take(3)
        .map(|p| p.display().to_string())
        .collect();
    if blocked.len() > 3 {
        dirs.push("…".to_string());
    }
    Some(format!(
        "\n[sandbox-hint] AppContainer 沙箱无权读取受限系统工具目录（如 {}），请勿尝试用 \
         electron.exe 或临时脚本绕行；如需运行 node/npm/git，请明确告知用户受限事实并继续完成\
         代码分析/编辑。",
        dirs.join("、")
    ))
}

/// 从会话 ACL 缓存取受限目录，命中时把事实提示拼到工具输出尾部。
fn with_toolchain_blocked_hint(text: String, exit_code: Option<i32>) -> String {
    match toolchain_blocked_hint(&text, exit_code, &crate::sandbox_win::blocked_toolchain_dirs()) {
        Some(hint) => text + &hint,
        None => text,
    }
}

/// `0xC0000142` (DLL init failed), `0xC0000135` (DLL not found),
/// `0xC0000139` (entry point not found) — the process never reached user code.
fn is_sandbox_init_failure(code: Option<i32>) -> bool {
    matches!(
        code,
        Some(-1073741502) | Some(-1073741515) | Some(-1073741511)
    )
}

/// 降级提示：只拼在**本次 `tool_result` 的尾部**，绝不进系统提示词前缀
/// （P-CLEAN-1 前置对齐：前缀缓存必须逐字节冻结）。
///
/// Batch 24·M1#3 之后生产路径走 [`sandbox_degradation_tail_for`]（每进程只播一次全量）；
/// 这个「永远给全量」的形态只剩单测在用，故 `#[cfg(test)]`，且文本仍只有一份来源。
#[cfg(test)]
fn sandbox_degradation_tail(level: crate::sandbox_win::SandboxLevel) -> Option<String> {
    crate::sandbox_win::degradation_warning(level, true, true)
}

/// Batch 24·M1#3：按「第一次 / 成功 / 失败」决定这次的降级尾巴（`None` = 不必再说）。
///
/// `first` 由调用方在**拼正文之前**用 [`crate::sandbox_win::claim_degradation_warning`]
/// 认领（同一次调用里正文与尾巴必须用同一个判断）。
fn sandbox_degradation_tail_for(
    level: crate::sandbox_win::SandboxLevel,
    exit_code: Option<i32>,
    first: bool,
) -> Option<String> {
    crate::sandbox_win::degradation_warning(level, !matches!(exit_code, Some(0)), first)
}

struct SandboxRun {
    text: String,
    exit_code: Option<i32>,
}

/// `Cmd` / `PowerShell` 的默认执行后端：OS 沙箱（`workspace-write` + 无网）。
///
/// 与 `SandboxExec` 共用 `sandbox_win` 的三级诚实降级；区别只在参数由工具
/// 固定，模型不能自己降级。输出尾部按**实际生效级别**追加降级说明。
fn run_command_sandboxed(
    ctx: &Ctx,
    command: &str,
    timeout_ms: u64,
    forced: Option<crate::sandbox_win::SandboxLevel>,
) -> Result<SandboxRun, String> {
    let cwd = effective_cwd(ctx);
    let mode = crate::sandbox_win::SandboxMode::WorkspaceWrite;
    let mut spec = crate::sandbox_win::SandboxSpec::new(mode, false, Some(cwd.clone()));
    // P0.1：把真实 cwd 一并交给沙箱准备 —— 与 workspace 不同时它需要一条只读 ACE。
    spec.cwd = Some(cwd.clone());
    // E8.5：默认顺滑用户态 Job 限额（完全放行 / 自动档），显式要求时才走 AppContainer。
    // 用户态档忽略 `forced`：`forced` 只服务「AppContainer 初始化失败 → 受限令牌重试」
    // 这条严格档的回退路径；命令**自己**返回 0xC0000142 时不该把档位拉回令牌级。
    let policy = crate::sandbox_win::ShellSandboxPolicy::from_env();
    crate::log::debug(format!(
        "Shell 隔离策略: {}（kernel_confined={}）",
        policy.as_str(),
        policy.is_kernel_confined()
    ));
    let level = if policy.is_kernel_confined() {
        forced
    } else {
        Some(policy.level())
    };
    let sandbox = match level {
        Some(level) => crate::sandbox_win::Sandbox::prepare_forced(spec, level),
        None => crate::sandbox_win::Sandbox::prepare(spec),
    };
    let cancel = PolledCancel {
        ctl: ctx.shell_control.clone(),
        turn: crate::turn_cancel_handle(),
    };
    let sink = ctx.tool_output.clone();
    let outcome = crate::sandbox_win::exec(
        &sandbox,
        command,
        Some(&cwd),
        Duration::from_millis(timeout_ms),
        MAX_PIPE_BYTES,
        &cancel,
    )?;
    if let Some(sink) = sink.as_ref() {
        for line in outcome.stdout.split_inclusive('\n') {
            sink("stdout", line);
        }
        for line in outcome.stderr.split_inclusive('\n') {
            sink("stderr", line);
        }
    }
    // Batch 24·M1#3：整段降级说明每进程只播一次；之后成功调用只留一行 header。
    let first_degradation_warning =
        crate::sandbox_win::claim_degradation_warning(outcome.meta.level);
    let mut text = outcome.header(mode, false);
    text.push('\n');
    if first_degradation_warning {
        text.push_str(&sandbox.honesty_note());
        // forbidden.md §禁用 1：用户态档必须如实写「无内核隔离」，绝不自称沙箱。
        if let Some(banner) = policy.banner() {
            if outcome.meta.level == crate::sandbox_win::SandboxLevel::JobOnly {
                text.push('\n');
                text.push_str(banner);
            }
        }
    }
    if outcome.meta.truncated {
        text.push_str(&format!(
            "\n[output truncated at {MAX_PIPE_BYTES} bytes per stream; rerun with a narrower command]"
        ));
    }
    if !outcome.stdout.is_empty() {
        text.push('\n');
        text.push_str(&outcome.stdout);
        if !outcome.stdout.ends_with('\n') {
            text.push('\n');
        }
    }
    if !outcome.stderr.is_empty() {
        text.push_str("\n[stderr]\n");
        text.push_str(&outcome.stderr);
        if !outcome.stderr.ends_with('\n') {
            text.push('\n');
        }
    }
    if let Some(tail) =
        sandbox_degradation_tail_for(outcome.meta.level, outcome.meta.exit_code, first_degradation_warning)
    {
        text.push_str(&tail);
    }
    Ok(SandboxRun {
        text,
        exit_code: outcome.meta.exit_code,
    })
}

fn timeout_arg(input: &Value) -> u64 {
    input
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(CMD_TIMEOUT_MS)
        .min(CMD_MAX_TIMEOUT_MS)
}

// ── ApplyPatch（CMD-040，2026-12-29）──────────────────────────────

/// 多文件补丁：`{patch: "*** Begin Patch …"}`。
///
/// 校验顺序（任一不过 ⇒ **零写入**）：
///   ① `write_blocked`（只读档 / 计划相位，与写类同源）；
///   ② 语法解析（`apply_patch::parse`）；
///   ③ **每一个**涉及路径过 `guard` —— 含 `Move to` 的目标：只查源路径的话，
///      「改一个工作区里的文件、再 Move 到工作区外」就绕过了整道边界；
///   ④ 两阶段执行（`apply_patch::apply`）：全部算完才落盘，落盘中途失败按原字节回滚。
fn apply_patch(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "ApplyPatch") {
        return Err(why);
    }
    let text = str_arg(input, "patch")?;
    let patch = crate::apply_patch::parse(&text)?;
    let base = effective_cwd(ctx);
    for raw in patch.paths() {
        let path = resolve(ctx, &raw);
        r4_guard_write(ctx, "ApplyPatch", &path)?;
        // M9：补丁里每个路径都要过乐观锁；任一文件已被外部改过 ⇒ 整份补丁拒绝（零写入）。
        guard_stale_write(ctx, &path)?;
    }
    // 按**分片下标**去重取锁（CMD-100B）：如果直接按 `PathBuf` 去重，只能挡住「同一路径」，
    // 挡不住「不同路径哈希到同一分片」—— 64 个分片下，一个多文件补丁只要 >= 2 个文件撞进
    // 同一分片（`plugin_window.cpp` + `theme.dart` 就撞过），同一线程就会二次锁同一把
    // `std::sync::Mutex` → 永久 0% CPU 自死锁。
    // `BTreeSet<usize>` 既按分片去重，又给出**升序**：所有线程按同一顺序加锁，也不会有 AB-BA。
    let shard_indices: std::collections::BTreeSet<usize> = patch
        .paths()
        .iter()
        .map(|raw| write_lock_shard_index(&resolve(ctx, raw)))
        .collect();
    let shards = write_lock_shards();
    let _locks: Vec<std::sync::MutexGuard<'static, ()>> = shard_indices
        .iter()
        .map(|index| {
            shards[*index]
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
        .collect();
    let out = crate::apply_patch::apply(&patch, &base)?;
    // BE-1 P1-5：补丁可能一次改多个文件，成功后保守清空整张读缓存。
    clear_read_cache(ctx);
    for raw in patch.paths() {
        refresh_read_ledger(ctx, &resolve(ctx, &raw));
    }
    crate::log::info(format!("ApplyPatch {}", patch.paths().join(",")));
    Ok(out)
}

// ── Terminal*（Wave 3 P-TERM-1：模型侧持久交互会话）──────────────────
//
// 双通道口径：
//   · 前端预览区拿到的是原始 VT 流（`lunac-core::terminal` 的真 PTY）；
//   · 模型只通过这组工具读 **ANSI 清洗后的快照**，不会把颜色 / 光标序列
//     当成内容去推理；
//   · 无状态原子命令（`Cmd` / `PowerShell`）仍是 `CleanCore` 顶层原语并走
//     Wave 1 的 OS 沙箱；这组会话工具只经 `ToolGateway` 按需调用。
//
// 这组工具在 agent 进程内维护一个**轻量持久会话池**（管道 + 行编辑），
// 与前端真 PTY 用同一套 `id` 语义；用户随时可以在预览区接管同一个会话名。

struct AgentTerminal {
    child: std::process::Child,
    stdin: Option<ChildStdin>,
    /// 管道模式的行缓冲：退格在本地编辑，回车时整行写入。
    line: String,
    /// 累积输出（ASCII 字节 + UTF-8），`TerminalRead` 取走并清洗 ANSI。
    output: Arc<Mutex<String>>,
    readers: Vec<thread::JoinHandle<()>>,
    shell: String,
    cwd: String,
}

static AGENT_TERMINALS: OnceLock<Mutex<HashMap<String, AgentTerminal>>> = OnceLock::new();
const AGENT_TERMINAL_MAX: usize = 4;
const AGENT_TERMINAL_CAP: usize = 256 * 1024;

fn agent_terminals() -> &'static Mutex<HashMap<String, AgentTerminal>> {
    AGENT_TERMINALS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn terminal_id(input: &Value) -> String {
    input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or("default")
        .to_string()
}

fn push_agent_output(buffer: &Arc<Mutex<String>>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Ok(mut guard) = buffer.lock() {
        guard.push_str(text);
        if guard.len() > AGENT_TERMINAL_CAP {
            let mut cut = guard.len() - AGENT_TERMINAL_CAP;
            while cut < guard.len() && !guard.is_char_boundary(cut) {
                cut += 1;
            }
            guard.drain(..cut);
        }
    }
}

fn spawn_agent_reader(
    mut reader: impl Read + Send + 'static,
    output: Arc<Mutex<String>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&chunk[..read]).into_owned();
                    push_agent_output(&output, &text);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

/// 持久会话的 shell 规格。`cmd` / `powershell` 与前端一致先切 UTF-8；
/// `cmd` 用 `/Q` 关掉自身回显（本地行编辑器负责唯一一份回显，避免双倍）。
fn agent_shell_spec(raw: &str) -> (String, Vec<String>, String) {
    let normalized = raw.trim().to_ascii_lowercase();
    if cfg!(windows) {
        match normalized.as_str() {
            "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" => (
                "powershell.exe".to_string(),
                vec![
                    "-NoLogo".to_string(),
                    "-NoExit".to_string(),
                    "-Command".to_string(),
                    "[Console]::InputEncoding=[Text.Encoding]::UTF8;\
                     [Console]::OutputEncoding=[Text.Encoding]::UTF8;\
                     $OutputEncoding=[Text.Encoding]::UTF8"
                        .to_string(),
                ],
                "powershell".to_string(),
            ),
            _ => (
                "cmd.exe".to_string(),
                vec![
                    "/Q".to_string(),
                    "/K".to_string(),
                    "chcp 65001>nul".to_string(),
                ],
                "cmd".to_string(),
            ),
        }
    } else {
        let shell = match normalized.as_str() {
            "zsh" => "zsh",
            "sh" => "sh",
            "pwsh" | "powershell" => "pwsh",
            _ => "bash",
        };
        let mut args = Vec::new();
        if shell == "pwsh" {
            args.push("-NoLogo".to_string());
        }
        (shell.to_string(), args, shell.to_string())
    }
}

fn terminal_start(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let raw_shell = input.get("shell").and_then(Value::as_str).unwrap_or("");
    let (program, args, shell) = agent_shell_spec(raw_shell);
    let cwd = match input.get("cwd").and_then(Value::as_str).map(str::trim) {
        Some(raw) if !raw.is_empty() => resolve(ctx, raw),
        _ => effective_cwd(ctx),
    };
    if !cwd.is_dir() {
        return Err(format!("cwd is not a directory: {}", cwd.display()));
    }

    let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(old) = sessions.remove(&id) {
        kill_agent_terminal(old);
    }
    if sessions.len() >= AGENT_TERMINAL_MAX {
        return Err(format!(
            "at most {AGENT_TERMINAL_MAX} persistent terminal sessions can be live"
        ));
    }

    let mut command = Command::new(&program);
    command
        .args(&args)
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TERM", "xterm-256color");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("start terminal shell failed: {error}"))?;
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let output = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    if let Some(stdout) = stdout {
        readers.push(spawn_agent_reader(stdout, Arc::clone(&output)));
    }
    if let Some(stderr) = stderr {
        readers.push(spawn_agent_reader(stderr, Arc::clone(&output)));
    }
    let cwd_text = cwd.to_string_lossy().to_string();
    sessions.insert(
        id.clone(),
        AgentTerminal {
            child,
            stdin,
            line: String::new(),
            output,
            readers,
            shell: shell.clone(),
            cwd: cwd_text.clone(),
        },
    );
    Ok(format!(
        "[terminal {id}] started\nshell={shell}\npid={pid}\ncwd={cwd_text}\n\
         keep the session id; TerminalWrite to run, TerminalRead for a clean snapshot."
    ))
}

/// 管道行编辑：`\x7f` / `\x08` 退格、`\r` / `\n` 回车、Ctrl+C 直达。
fn agent_line_input(line: &mut String, data: &str) -> String {
    let mut send = String::new();
    let mut last_cr = false;
    for ch in data.chars() {
        match ch {
            '\r' => {
                send.push_str(line);
                send.push_str("\r\n");
                line.clear();
                last_cr = true;
            }
            '\n' => {
                if last_cr {
                    last_cr = false;
                } else {
                    send.push_str(line);
                    send.push_str("\r\n");
                    line.clear();
                }
            }
            '\u{7f}' | '\u{8}' => {
                line.pop();
                last_cr = false;
            }
            control if control.is_control() => {
                send.push(control);
                if control == '\u{3}' {
                    line.clear();
                }
                last_cr = false;
            }
            printable => {
                line.push(printable);
                last_cr = false;
            }
        }
    }
    send
}

fn terminal_write(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let data = str_arg(input, "data")?;
    let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    let session = sessions
        .get_mut(&id)
        .ok_or_else(|| format!("terminal session not found: {id} (call TerminalStart first)"))?;
    let send = agent_line_input(&mut session.line, &data);
    if send.is_empty() {
        return Ok(format!("[terminal {id}] buffered (no newline yet)"));
    }
    let stdin = session
        .stdin
        .as_mut()
        .ok_or_else(|| format!("terminal {id} has no writable stdin"))?;
    stdin
        .write_all(send.as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|error| format!("write terminal {id} failed: {error}"))?;
    Ok(format!("[terminal {id}] wrote {} byte(s)", send.len()))
}

fn terminal_read(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    let session = sessions
        .get_mut(&id)
        .ok_or_else(|| format!("terminal session not found: {id} (call TerminalStart first)"))?;
    let data = {
        let mut buffer = session
            .output
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *buffer)
    };
    let alive = session
        .child
        .try_wait()
        .map(|status| status.is_none())
        .unwrap_or(false);
    let clean = strip_ansi(&data);
    let body = if clean.trim().is_empty() {
        "(no new output)"
    } else {
        clean.trim_end()
    };
    Ok(format!(
        "[terminal {id} alive={alive} shell={} cwd={}]\n{body}",
        session.shell, session.cwd
    ))
}

fn terminal_resize(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let cols = input.get("cols").and_then(Value::as_u64).unwrap_or(120).clamp(20, 400);
    let rows = input.get("rows").and_then(Value::as_u64).unwrap_or(30).clamp(5, 200);
    let sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
    if !sessions.contains_key(&id) {
        return Err(format!("terminal session not found: {id}"));
    }
    Ok(format!(
        "[terminal {id}] resize acknowledged (cols={cols}, rows={rows}; \
         pipe sessions have no console geometry)"
    ))
}

fn terminal_stop(input: &Value) -> Result<String, String> {
    let id = terminal_id(input);
    let session = {
        let mut sessions = agent_terminals().lock().unwrap_or_else(|error| error.into_inner());
        sessions.remove(&id)
    };
    match session {
        Some(session) => {
            kill_agent_terminal(session);
            Ok(format!("[terminal {id}] stopped"))
        }
        None => Ok(format!("[terminal {id}] was not running")),
    }
}

fn kill_agent_terminal(mut session: AgentTerminal) {
    session.stdin.take();
    let _ = session.child.kill();
    let _ = session.child.wait();
    let deadline = Instant::now() + Duration::from_secs(2);
    for reader in session.readers {
        while !reader.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if reader.is_finished() {
            let _ = reader.join();
        }
    }
}

/// 去掉 CSI / OSC / 其它 ANSI 转义与 C0 控制符，只留可读文本。
/// 保留 `\n` / `\r` / `\t`，所以模型看到的换行结构与终端一致。
fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == 0x1b {
            index += 1;
            match bytes.get(index).copied() {
                Some(b'[') => {
                    index += 1;
                    while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                        index += 1;
                    }
                    index += 1;
                }
                Some(b']') => {
                    index += 1;
                    while index < bytes.len() && bytes[index] != 0x07 {
                        index += 1;
                    }
                    index += 1;
                }
                Some(b'\\') => index += 1,
                _ => {}
            }
            continue;
        }
        if matches!(byte, b'\n' | b'\r' | b'\t') || byte >= 0x20 {
            out.push(byte);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ── SandboxExec（CMD-040，2026-12-29）────────────────────────────

/// 内核沙箱里跑一条命令。
///
/// 与 `Cmd` 的区别**不在命令文本上**：`bash_safety` 只看命令长什么样，这一件换的是
/// 进程拿到手的令牌（AppContainer / 受限令牌 / job_only，见 `sandbox_win.rs`）。
/// 输出第一行恒为 `[sandbox: <实际级别> | mode=… | net=… | exit=…]`，
/// 第三行起是 `honesty_note()`（这一级到底管住了什么、没管住什么）——
/// **降级必须让模型看见**，否则它会按「已经隔离」去描述这次运行。
fn sandbox_exec(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let command = str_arg(input, "command")?;
    // `SandboxExec` 也纳入统一命令硬闸（A-R4-1）：沙箱挡的是权限，挡不住
    // 「在权限范围之内读凭据 / 删系统目录」。这一条与 `Cmd` / `PowerShell` 同源。
    r4_guard_command(ctx, "SandboxExec", &command)?;
    let bypass = input
        .get("bypass_sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mode_raw = input
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("workspace-write");
    let mode = crate::sandbox_win::SandboxMode::parse(mode_raw).ok_or_else(|| {
        format!(
            "invalid mode \"{mode_raw}\": use read-only, workspace-write or full-access"
        )
    })?;
    let network = input
        .get("network")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if network && !bypass {
        return Err(
            "SandboxExec: outbound network requires `bypass_sandbox: true` so the user sees an \
             explicit approval card; the default sandbox is workspace-write with no network."
                .into(),
        );
    }
    if mode == crate::sandbox_win::SandboxMode::FullAccess && !bypass {
        return Err(
            "SandboxExec: mode=full-access disables filesystem confinement. Pass \
             `bypass_sandbox: true` and get an explicit user approval; the default \
             workspace-write mode keeps the workspace as the only writable root."
                .into(),
        );
    }
    let timeout = input
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(CMD_TIMEOUT_MS)
        .clamp(1_000, CMD_MAX_TIMEOUT_MS);
    let cwd = match input.get("cwd").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() => Some(resolve(ctx, raw)),
        _ => Some(effective_cwd(ctx)),
    };
    if let Some(dir) = cwd.as_ref() {
        if !dir.is_dir() {
            return Err(format!("cwd is not a directory: {}", dir.display()));
        }
    }

    // 写类判定：只有 `read-only` 之外的两档才受「只读档 / 计划相位」拦（只读档**正好**
    // 是这两道闸想要的语义，所以照跑 —— 那是沙箱自己关得住的东西）。
    if mode != crate::sandbox_win::SandboxMode::ReadOnly {
        if let Some(why) = write_blocked(ctx, "SandboxExec") {
            return Err(why);
        }
    }

    // 命令文本仍然过一遍 `bash_safety`：沙箱挡的是权限，挡不住「在权限范围之内删掉
    // 整个工作区」。这一条只是**告警**（审批卡上已经给用户看过），不在这里拦。
    let report = crate::bash_safety::analyze(&command);
    if !report.dangerous.is_empty() {
        crate::log::warn(format!(
            "SandboxExec 危险命令（{}）：{}",
            report.dangerous.join(" / "),
            command.chars().take(120).collect::<String>()
        ));
    }
    // 永远给一个可写根（= 当前工作区）。`FullAccess` 也不能用 `None` 把文件系统
    // 约束整个关掉：越界需要 `bypass_sandbox: true` + 人工审批，而不是隐式全开。
    let workspace = Some(effective_cwd(ctx));
    let mut spec = crate::sandbox_win::SandboxSpec::new(mode, network, workspace);
    // P0.1：这条命令的 `lpCurrentDirectory` 与工作区根可能不是同一个目录
    // （`cwd` 参数覆盖 / worktree）⇒ 把真实 cwd 交给沙箱准备，缺的那条只读 ACE 由它补。
    spec.cwd = Some(cwd.clone().unwrap_or_else(|| effective_cwd(ctx)));
    let sandbox = crate::sandbox_win::Sandbox::prepare(spec);

    // 取消源：直接读这次调用的 `ShellControl`（前端「停止」位）+ 本回合取消位。
    let cancel = PolledCancel {
        ctl: ctx.shell_control.clone(),
        turn: crate::turn_cancel_handle(),
    };
    // 实时输出（与 `Cmd` 同一套 sink，见 `Ctx::tool_output`）：沙箱是一次性抓完再切片的，
    // 所以按行切给 sink —— 只影响「什么时候看见」，最终文本仍是同一份。
    let sink = ctx.tool_output.clone();

    let outcome = crate::sandbox_win::exec(
        &sandbox,
        &command,
        cwd.as_deref(),
        Duration::from_millis(timeout),
        MAX_PIPE_BYTES,
        &cancel,
    )?;

    // 实时回传：与 `Cmd` 同一套 sink（前端命令卡边跑边看）。
    if let Some(sink) = sink.as_ref() {
        for line in outcome.stdout.split_inclusive('\n') {
            sink("stdout", line);
        }
        for line in outcome.stderr.split_inclusive('\n') {
            sink("stderr", line);
        }
    }

    // Batch 24·M1#3：整段降级说明每进程只播一次；之后成功调用只留一行 header。
    let first_degradation_warning =
        crate::sandbox_win::claim_degradation_warning(outcome.meta.level);
    let mut text = outcome.header(mode, network);
    text.push('\n');
    if first_degradation_warning {
        text.push_str(&sandbox.honesty_note());
        text.push('\n');
        // 降级到「没有内核边界」那一级时，头部的 `mode=` / `net=` 只是**请求的档位**，
        // 没有任何东西在执行它 —— 这一句必须单独出现，否则模型会拿 `mode=read-only`
        // 当既成事实（那一行本身是准确的，但它回答的是「要什么」，不是「关住了什么」）。
        if !outcome.meta.level.is_kernel_confined() {
            text.push_str(
                "[sandbox] mode= and net= above are the REQUESTED profile; this level does not \
                 enforce either of them.\n",
            );
        }
    }
    if outcome.meta.truncated {
        text.push_str(&format!(
            "[output truncated at {MAX_PIPE_BYTES} bytes per stream; rerun with a narrower command]\n"
        ));
    }
    if !outcome.stdout.is_empty() {
        text.push_str(&outcome.stdout);
        if !outcome.stdout.ends_with('\n') {
            text.push('\n');
        }
    }
    if !outcome.stderr.is_empty() {
        text.push_str("[stderr]\n");
        text.push_str(&outcome.stderr);
        if !outcome.stderr.ends_with('\n') {
            text.push('\n');
        }
    }
    // 诚实降级提示只跟这一次 `tool_result` 走（尾部），不进系统提示词前缀。
    if let Some(tail) = sandbox_degradation_tail_for(
        outcome.meta.level,
        outcome.meta.exit_code,
        first_degradation_warning,
    ) {
        text.push_str(&tail);
        text.push('\n');
    }
    Ok(apply_budget("SandboxExec", text))
}

/// `SandboxExec` 的取消源：**直接轮询**这次调用的控制块。
///
/// 为什么不复用 `sandbox_win::ShellCancel`：`ShellControl.stop` 是 `AtomicBool`（不是
/// `Arc<AtomicBool>`）—— 前端置位的是**那一个**原子量，拷贝一份读数永远不会变化。
/// 所以这里持有 `Arc<ShellControl>` 的共享所有权、每次询问时现读（25ms 一次，代价可以忽略）。
struct PolledCancel {
    ctl: Option<Arc<ShellControl>>,
    turn: Arc<AtomicBool>,
}

impl crate::sandbox_win::CancelFlag for PolledCancel {
    fn stop(&self) -> bool {
        // CMD-053：改用控制块的统一判据 —— 回合级取消位要么走控制块、要么走下面
        // 那条 `turn`（两者指向同一份真相源），这里不能只读 `stop`。
        self.ctl
            .as_ref()
            .map(|c| c.is_stopped())
            .unwrap_or(false)
    }

    fn turn_cancelled(&self) -> bool {
        self.turn.load(Ordering::Relaxed)
    }
}

/// 起进程 → 读干输出 → 超时 kill → 拼结果文本。
/// `label` = 命令原文（截断后给「待办清单」里的后台区显示）—— 只用于转后台那一条路，
/// 其余情况一个字都不用。传进来而不是从 `cmd` 反推：`cmd` 是拼好的 `Command`，
/// 从它取原文要跨平台拆引号，得不偿失。
fn run_shell(ctx: &Ctx, cmd: &mut Command, timeout: u64, label: &str) -> Result<String, String> {
    let prog = cmd.get_program().to_string_lossy().to_string();
    // 交互式终端（2026-10-05）：只有装了控制块（= 有前端在看着这次调用）才把 stdin
    // 接成管道，让用户能把键入送进子进程；否则保持 `Stdio::null()`，与改造前逐字节一致
    //（单测 / 子代理 / 后台复盘都走后者）。
    let interactive = ctx.shell_control.is_some();
    // 有效工作目录（进了 worktree 就是 worktree 里，见 `effective_cwd`）——
    // 先绑定再借用，别让临时值只在链式调用里活。
    let shell_cwd = effective_cwd(ctx);
    cmd.current_dir(&shell_cwd)
        .stdin(if interactive { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // CMD-068：宿主私有变量（尤其是 `LUNAC_AI_CONFIG`）不得随 shell 命令下传 ——
    // 子进程（`cargo test` / 旧测试二进制 / 任意脚本）一旦拿到它，就能覆盖用户真实的
    // `config/ai.json`。子代理走 `Agent` 工具，不经过这里。
    for key in SHELL_STRIPPED_ENV_VARS {
        cmd.env_remove(key);
    }
    // CREATE_NO_WINDOW —— GUI 宿主下不加会闪黑框
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    // 三者都包一层 `Option`：转后台时要把**所有权移走**（交给后台注册表），而
    // 借用检查器不认识「移走之后不会再走回来」这件事 ⇒ 直接 move 会被判 use-after-move。
    let mut child = match cmd.spawn() {
        Ok(c) => Some(c),
        Err(e) => {
            // spawn 失败（解释器不存在 / 被拦）是最需要事后取证的一类错误
            let msg = format!("spawn failed: {e}");
            crate::log::warn(format!("shell[{prog}] {msg}"));
            return Err(msg);
        }
    };
    // 记下 PID（2026-10-08，用户要求「AI 跑的命令要能在任务管理器里找到」）：起的是
    // `cmd /C ...` / `powershell -Command ...`，**真正干活的程序常常是它的孙进程**，而
    // 任务管理器默认只显示映像名、不显示命令行 —— 只报「跑完了」等于没有可核对的锚点。
    // 这一行让「某条命令当时是什么 pid、还在不在」有据可查（转后台那条路还会带上 pid）。
    if let Some(c) = child.as_ref() {
        crate::log::info(format!("shell[{prog}] spawn pid={}", c.id()));
    }
    // CMD-028 P1-26：把子进程挂进 Windows Job Object（进程树回收）。
    //
    // 为什么 `Child::kill()` 不够：它只杀**直接子进程**（`cmd` / `powershell`），而
    // `npm run dev` 起的 `node`、`cargo build` 起的 `rustc` 全是孙进程 —— 超时 / 用户
    // 点「停止」之后它们继续跑、继续占端口，而模型已经被告知「已终止」。
    // `ProcessTree` 默认**武装**（`Drop` 时真杀整棵树），所以函数内提前 `return` 也不会漏；
    // 正常跑完 / 转后台时显式 `disarm()`（那两个含义都不是「该杀」）。
    let mut tree = child.as_ref().map(crate::process_tree::ProcessTree::attach);
    let out_pipe: Option<ChildStdout> = child.as_mut().and_then(|c| c.stdout.take());
    let err_pipe = child.as_mut().and_then(|c| c.stderr.take());
    // 交互式终端（2026-10-05）：把子进程 stdin 的写端交给控制块 —— 前端键入经
    // `tool_control` 找到它、由 `write_stdin` 落笔。不装控制块时 stdin 是 null，
    // `take()` 得到 `None`，这里整段是空操作。
    if let (Some(ctl), Some(w)) = (ctx.shell_control.as_ref(), child.as_mut().and_then(|c| c.stdin.take()))
    {
        ctl.set_stdin(w);
    }
    // 必须并发读干管道，否则子进程写满缓冲区后会卡死。
    // 实时回传（2026-09-30）：`ctx.tool_output` 只在 `run_one_tool` 里装上（见 Ctx 注释），
    // 没有它时 drain 的行为与改造前完全一致 —— 只是多一个恒为 None 的参数。
    let sink_out = ctx.tool_output.clone();
    let sink_err = ctx.tool_output.clone();
    let mut h_out = Some(thread::spawn(move || drain(out_pipe, sink_out, "stdout")));
    let mut h_err = Some(thread::spawn(move || drain(err_pipe, sink_err, "stderr")));

    let started = Instant::now();
    let mut timed_out = false;
    let mut stopped_by_user = false;
    let mut backgrounded: Option<String> = None;
    let status = loop {
        // ── 用户实时指令（2026-10-01）──────────────────────────────
        // **每一拍**都看这两个标志 —— 这是运行中的命令**唯一**能被协作式中断的地方。
        // 控制块只在 `run_one_tool` 里装（见 `Ctx::shell_control`）：单测 / 子代理 /
        // 后台复盘拿到的都是 `None`，走不到这里，行为与改造前逐字节一致。
        if let Some(ctl) = &ctx.shell_control {
            // CMD-053：判据收口到 `is_stopped()` —— 命令卡停止键与回合级暂停是
            // **两个独立的意图源**，任一置位都必须立刻收掉整棵进程树。
            if ctl.is_stopped() {
                if let Some(c) = child.as_mut() {
                    if let Some(t) = tree.as_ref() {
                        // 整棵树：`cmd` 下面挂着的 `node` / `python` 也一起收掉。
                        t.kill_all();
                    }
                    let _ = c.kill();
                    let _ = c.wait();
                }
                stopped_by_user = true;
                break None;
            }
            if ctl.background.load(Ordering::Relaxed) {
                // 转后台 = 把 `Child` 与两个读线程**移交**出去（本函数从此不再持有它们），
                // 这里立刻返回。**不 kill** —— 那正是「后台」的意思。
                // 先置「已移交」，再交出去 —— `run_one_tool` 收尾时按它决定**不注销**
                // 这张登记（见 `ShellControl::handed_off`）。
                ctl.handed_off.store(true, Ordering::Relaxed);
                // 后台是「**有意**留下」⇒ 解除武装，别让 `Drop` 在移交之后把它杀掉。
                if let Some(t) = tree.as_mut() {
                    t.disarm();
                }
                backgrounded = Some(crate::hand_off_to_background(crate::BackgroundJob {
                    child: child.take().expect("转后台时 child 必然还在"),
                    h_out: h_out.take(),
                    h_err: h_err.take(),
                    prog: prog.clone(),
                    label: label.to_string(),
                    ctl: Arc::clone(ctl),
                }));
                break None;
            }
        }
        let Some(c) = child.as_mut() else {
            break None;
        };
        match c.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if started.elapsed() > Duration::from_millis(timeout) {
                    // 超时同样按整棵树收（见上面 `ProcessTree` 的注释）。
                    if let Some(t) = tree.as_ref() {
                        t.kill_all();
                    }
                    let _ = c.kill();
                    let _ = c.wait();
                    timed_out = true;
                    break None;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    };
    // 命令**自己跑完了** ⇒ 解除武装：它启动的常驻服务是用户要的（ComfyUI / dev server），
    // 不该因为「命令结束」被连带杀掉。下面那条 `hand_off_now` 分支另行处理。
    if status.is_some() {
        if let Some(t) = tree.as_mut() {
            t.disarm();
        }
    }

    // ── 等读线程收尾：**有界**，且这一等期间仍然响应「停止 / 后台」（2026-10-03 修）────
    // 子进程退出 **≠** 输出读完：`drain` 要等管道 **EOF**。若命令里 **detached 启动了一个
    // 常驻进程**（ComfyUI / 后台服务），它会继承写端 ⇒ EOF 永不到来，而原先那句无条件
    // `h.join()` 会**永久阻塞**。更糟的是：上面那个控制循环此时已经退出 ⇒「停止 / 后台」
    // 两个标志**再没人看** —— 用户点了「后台运行」也毫无反应。
    // 实测（2026-10-03）：`tool_control: … 转后台` 06:43:57 就置了位，命令一直到 06:44
    // 被重启都没反应，工具调用永远不返回。
    // ⇒ 这一等循环同时看三件事：**读线程结束没有 / 用户控制 / 宽限期**。
    let join_start = Instant::now();
    let mut hand_off_now = false;
    loop {
        if let Some(ctl) = &ctx.shell_control {
            // CMD-053：同上 —— 回合级暂停在「等读线程收尾」这一拍也必须看得见，
            // 否则子进程已退出、管道被攥着时用户按停仍旧毫无反应。
            if ctl.is_stopped() {
                stopped_by_user = true;
                break;
            }
            if ctl.background.load(Ordering::Relaxed) {
                hand_off_now = true;
                break;
            }
        }
        let out_done = match &h_out {
            Some(h) => h.is_finished(),
            None => true,
        };
        let err_done = match &h_err {
            Some(h) => h.is_finished(),
            None => true,
        };
        if out_done && err_done {
            break;
        }
        if join_start.elapsed() >= OUTPUT_JOIN_GRACE {
            // 管道被别的进程攥着（或输出迟迟读不完）⇒ 按「转后台」移交，模型先被放走。
            hand_off_now = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if hand_off_now {
        // 子进程**已退出**，这里移交的是「还没读完的两个读线程」（`child` 仍在手上、
        // 但 `try_wait` 已见过它退出，交给后台只是让收尾线程按同一套逻辑收口）。
        // 解除武装：真凶是「管道被别的进程攥着」，不是这个已经退出的 `cmd`。
        if let Some(t) = tree.as_mut() {
            t.disarm();
        }
        if let (Some(child), Some(ctl)) = (child.take(), ctx.shell_control.clone()) {
            ctl.handed_off.store(true, Ordering::Relaxed);
            backgrounded = Some(crate::hand_off_to_background(crate::BackgroundJob {
                child,
                h_out: h_out.take(),
                h_err: h_err.take(),
                prog: prog.clone(),
                label: label.to_string(),
                ctl,
            }));
        }
    }

    // 转后台：`child` / 两个读线程的所有权已经交出去了 ⇒ **不能再 join、也不能拼结果**
    //（拼了就是两份输出，而且这一份必然是空壳）。如实告诉模型「它还在跑、别等它」。
    if let Some(id) = backgrounded {
        crate::log::info(format!("shell[{prog}] 已转后台 id={id}"));
        return Ok(format!(
            "Command moved to the background (id={id}). It is still running; its output will be \
             delivered to you automatically once it finishes. NEVER call `Start-Sleep`, \
             `timeout`, `sleep`, or polling loops to wait for it — either do independent work or \
             yield your turn without tool calls so the background result is delivered \
             immediately. The user can cancel it from the task list."
        ));
    }

    // 走到这里：要么两个读线程都结束了，要么是「用户停止」/宽限期（那两个分支不会继续等）。
    // **只 join 已经结束的** —— 没结束的（管道被别的进程攥着）绝不能再阻塞。
    let stdout = match h_out {
        Some(h) if h.is_finished() => h.join().unwrap_or_default(),
        _ => String::new(),
    };
    let stderr = match h_err {
        Some(h) if h.is_finished() => h.join().unwrap_or_default(),
        _ => String::new(),
    };

    let mut out = String::new();
    // 「用户停止」与「超时」**必须分开报**：前者是用户的决定（模型该换个做法，或者
    // 先问一句再动手），后者是命令自己的问题（该去查为什么慢）。混成一句话会让模型
    // 诊断错方向 —— 它会把「用户不要这么干」读成「这条命令有毛病，我再试一次」。
    if stopped_by_user {
        out.push_str("(stopped by the user — process killed; do not retry this command as-is)\n");
    }
    if timed_out {
        out.push_str(&format!("(timed out after {timeout} ms — process killed)\n"));
    }
    match status.and_then(|s| s.code()) {
        Some(code) => out.push_str(&format!("exit code: {code}\n")),
        None if !timed_out && !stopped_by_user => out.push_str("exit code: (none)\n"),
        None => {}
    }
    if !stdout.trim().is_empty() {
        out.push_str(&stdout);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    if !stderr.trim().is_empty() {
        out.push_str("[stderr]\n");
        out.push_str(&stderr);
    }
    if out.trim().is_empty() {
        out = "(no output)".into();
    }

    // shell 类工具的事后取证：退出码 / 是否超时 / 输出规模 / stderr 原文
    // （命令行本身由 main.rs 的 run_tool 在调用前后记录，这里补执行结果）
    let code = status.and_then(|s| s.code());
    crate::log::info(format!(
        "shell[{prog}] exit={} timeout={} stopped={} stdout={}B stderr={}B",
        code.map_or_else(|| "-".into(), |c| c.to_string()),
        timed_out,
        stopped_by_user,
        stdout.len(),
        stderr.len()
    ));
    if !stderr.trim().is_empty() {
        crate::log::warn(format!("shell[{prog}] stderr:\n{stderr}"));
    }

    Ok(out)
}

/// **有界**地收一个读线程的结果：`grace` 内结束就返回它的输出，否则返回空串（绝不阻塞）。
///
/// 存在的理由只有一条：`JoinHandle::join` 等的是**管道 EOF**，而写端可能被**别的进程**
/// 攥着（命令里 detached 启动的常驻进程）⇒ 无条件 `join()` 会永久挂住。后台收尾线程用
/// 它来防止「一条后台命令把收尾线程永远占住」（见 `main.rs::hand_off_to_background`）。
pub fn join_within(h: Option<thread::JoinHandle<String>>, grace: Duration) -> String {
    let Some(h) = h else { return String::new() };
    let deadline = Instant::now() + grace;
    while !h.is_finished() {
        if Instant::now() >= deadline {
            return String::new();
        }
        thread::sleep(Duration::from_millis(20));
    }
    h.join().unwrap_or_default()
}

/// 把管道读干（超上限后继续读但丢弃，防止子进程阻塞）
///
/// `sink` 非空时**边读边回传**（实时输出，2026-09-30）：命令还在跑，前端就能看到输出。
/// 回传上限同样是 `MAX_PIPE_BYTES`（与最终结果一份口径）—— 再多的部分既不进结果也不进
/// 实时流，避免一条 `Get-Content` 巨型文件把 webview 灌爆。
fn drain<R: Read>(pipe: Option<R>, sink: Option<ToolOutputSink>, stream: &'static str) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut sent = 0usize;
    // 跨 read 的分片会让多字节字符被劈成两半 —— 用这个夹具把「半截字符」留到下一片，
    // 避免实时流里出现一片替换字符（最终结果不受影响，它走 buf 整块解码）。
    let mut carry = Utf8Carry::default();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Some(cb) = &sink {
                    if sent < MAX_PIPE_BYTES {
                        let text = carry.push(&chunk[..n]);
                        if !text.is_empty() {
                            sent += text.len();
                            cb(stream, &text);
                        }
                    }
                }
                if buf.len() < MAX_PIPE_BYTES {
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
    }
    if let Some(cb) = &sink {
        let tail = carry.flush();
        if !tail.is_empty() {
            cb(stream, &tail);
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// UTF-8 分片夹具：只吐「确定收全了」的那部分，半截多字节字符留到下一片。
#[derive(Default)]
struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        match std::str::from_utf8(&self.pending) {
            Ok(s) => {
                let out = s.to_string();
                self.pending.clear();
                out
            }
            Err(e) => {
                let valid = e.valid_up_to();
                let out = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
                self.pending.drain(..valid);
                // ≥4 字节还凑不出一个完整字符 ⇒ 不是「半截」，是真乱码：老实吐替换字符，
                // 否则这段字节会一直卡在夹具里把后续输出也堵住。
                if self.pending.len() >= 4 {
                    let lossy = String::from_utf8_lossy(&self.pending).into_owned();
                    self.pending.clear();
                    return out + &lossy;
                }
                out
            }
        }
    }

    fn flush(&mut self) -> String {
        let out = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        out
    }
}

// ── 只读扫描缓存（§待办 1-17 第 6 条，2026-11-05）──────────────────
//
// 为什么要它：同一份目录在单会话里被重复全量扫描，是「单日 665 次 PowerShell /
// 71M 命中 token」的主要来源。`Grep` / `RepoMap` 是仅有的两个**会把每个文件读进
// 内存**的只读工具 —— 参数相同且文件系统没变时，应当复用上次结果，而不是再读一遍。
//
// 失效判据不是 TTL，而是文件系统事实（mtime + 长度）：
//   · 目录 mtime 变 = 有增 / 删 / 改名 ⇒ 整条缓存作废（新文件不会漏掉）；
//   · 文件 mtime 或长度变 = 内容变了 ⇒ 整条缓存作废。
// 任一不成立就重扫 —— 宁可多扫一次，也不返回过期结果。
//
// 缓存只在**进程内**（会话期间有效）、最多 `SCAN_CACHE_MAX` 条；只存最终文本。
// 命中有日志 `scan-cache hit`，排障时能直接回答「这一轮到底扫没扫盘」。
const SCAN_CACHE_MAX: usize = 8;

struct ScanStamp {
    dirs: Vec<(PathBuf, SystemTime)>,
    files: Vec<(PathBuf, SystemTime, u64)>,
}

impl ScanStamp {
    fn capture(dirs: &[PathBuf], files: &[PathBuf]) -> Self {
        let mut stamp = Self {
            dirs: Vec::with_capacity(dirs.len()),
            files: Vec::with_capacity(files.len()),
        };
        for d in dirs {
            if let Ok(t) = fs::metadata(d).and_then(|m| m.modified()) {
                stamp.dirs.push((d.clone(), t));
            }
        }
        for f in files {
            if let Ok(meta) = fs::metadata(f) {
                if let Ok(t) = meta.modified() {
                    stamp.files.push((f.clone(), t, meta.len()));
                }
            }
        }
        stamp
    }

    fn is_current(&self) -> bool {
        for (d, want) in &self.dirs {
            let got = fs::metadata(d).and_then(|m| m.modified()).ok();
            if got.as_ref() != Some(want) {
                return false;
            }
        }
        for (f, want_t, want_len) in &self.files {
            let Ok(meta) = fs::metadata(f) else { return false };
            let got_t = meta.modified().ok();
            if got_t.as_ref() != Some(want_t) || meta.len() != *want_len {
                return false;
            }
        }
        true
    }
}

struct ScanCacheEntry {
    key: String,
    output: String,
    stamp: ScanStamp,
}

fn scan_cache() -> &'static Mutex<Vec<ScanCacheEntry>> {
    static CACHE: OnceLock<Mutex<Vec<ScanCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// 命中返回上次输出；已失效的条目顺手淘汰。
///
/// 2026-11-15：`is_current()` 会对 stamp 里的**每个目录、每个文件**做 `fs::metadata`
/// （大仓库上万次）。原实现全程持锁 ⇒ 4 路并行 `Grep` 实际被串行化。现在先摘出条目、
/// 释放锁，再校验；校验期间若有别的线程放进同 key 的新条目，保留新的那条。
fn scan_cache_get(key: &str) -> Option<String> {
    let entry = {
        let mut cache = scan_cache().lock().ok()?;
        let pos = cache.iter().position(|e| e.key == key)?;
        cache.remove(pos)
    };
    if !entry.stamp.is_current() {
        return None;
    }
    let out = entry.output.clone();
    if let Ok(mut cache) = scan_cache().lock() {
        if cache.iter().any(|e| e.key == key) {
            return Some(out);
        }
        cache.insert(0, entry);
        cache.truncate(SCAN_CACHE_MAX);
    }
    Some(out)
}

fn scan_cache_put(key: String, output: &str, stamp: ScanStamp) {
    let Ok(mut cache) = scan_cache().lock() else {
        return;
    };
    cache.retain(|e| e.key != key);
    cache.insert(
        0,
        ScanCacheEntry {
            key,
            output: output.to_string(),
            stamp,
        },
    );
    cache.truncate(SCAN_CACHE_MAX);
}

// ── Glob ─────────────────────────────────────────────────────────

/// 命中路径的输出形态：分隔符统一成**当前平台的原生分隔符**。
///
/// 模式串必须是 `/`（glob crate 的口径，`\` 在它那儿是转义符），而 `glob` 是按
/// `Path::push` 拼出结果路径的 —— push 会补一个**原生**分隔符，于是 Windows 上会吐出
/// `D:/cc\lunac-master\LICENSE` 这种混合形态。这里一次性换成原生分隔符。
fn native_separators(path: &Path) -> String {
    let raw = path.display().to_string();
    if std::path::MAIN_SEPARATOR == '/' {
        raw
    } else {
        raw.replace('/', std::path::MAIN_SEPARATOR_STR)
    }
}

/// 命中的路径相对搜索根是否穿过了 [`SKIP_DIRS`] 里的高噪声目录。
///
/// **只比较「搜索根之下」的组件**：用户显式把 `path` 指进 `backups` / `node_modules`
/// 时，根目录本身不参与判断 ⇒ 该目录里的文件照常返回（既能查备份，也不会被自己挡住）。
/// 只对 `glob` 生效；`walk` 在**下沉之前**剪枝，两者判据同源。
fn hits_skipped_dir(base: &Path, entry: &Path) -> bool {
    let Ok(rel) = entry.strip_prefix(base) else {
        return false;
    };
    rel.components().any(|c| match c {
        Component::Normal(name) => name
            .to_str()
            .map(|s| SKIP_DIRS.iter().any(|d| s.eq_ignore_ascii_case(d)))
            .unwrap_or(false),
        _ => false,
    })
}

fn glob(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let pattern = str_arg(input, "pattern")?;
    let base = match input.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => resolve(ctx, p),
        _ => effective_cwd(ctx),
    };
    guard_read_for_tool(ctx, &base)?;

    // 模式以分隔符结尾 ⇒ 调用方要的是**目录**（`*/` = 直接子目录）。glob 的模式本身
    // 不吃结尾的分隔符（`*/` 一条也匹配不到），所以匹配时去掉它、改用 `is_dir()` 过滤；
    // 命中路径因此不带结尾分隔符，与文件条目不会混淆。
    let dirs_only = pattern.ends_with('/') || pattern.ends_with('\\');
    let trimmed = pattern.trim_end_matches(['/', '\\']);
    let body = if dirs_only && !trimmed.is_empty() {
        trimmed
    } else {
        pattern.as_str()
    };

    // CMD-028 P0-7：**边界先判，再扫**。
    //
    // 两条独立的越界形态，必须在把模式交给 `glob::glob_with` 之前拦掉：
    //   ① 绝对模式（`D:\other\**\*.txt`）：原来绝对模式是**原样**交给 glob 的，等于
    //      绕过 `base` 与工作区锁，可以直接列用户整个磁盘；
    //   ② `..` 段（`../../**/*`）：拼进 `base` 后会被 glob 词法展开到 base 之外。
    // 判据：先词法规范化「base + 模式」，起点必须仍在 base 之内。
    if Path::new(&pattern).is_absolute() || body.split(['/', '\\']).any(|s| s == "..") {
        let probe = if Path::new(&pattern).is_absolute() {
            normalize(&strip_verbatim(Path::new(body)))
        } else {
            normalize(&base.join(body))
        };
        if !path_is_within(&probe, &base) {
            return Err(format!(
                "Access denied: pattern {pattern} escapes the search root ({})",
                base.display()
            ));
        }
    }

    // glob crate 以 `/` 为分隔符、`\` 是转义符 —— 必须转成正斜杠
    let joined = if Path::new(&pattern).is_absolute() {
        body.to_string()
    } else {
        format!("{}/{}", base.display(), body)
    }
    .replace('\\', "/");

    let opts = glob::MatchOptions {
        case_sensitive: false,
        require_literal_separator: true,
        require_literal_leading_dot: true,
    };
    // E8：递归模式（`**`）**不能**交给 `glob` 库自己走树 —— 它不知道 `SKIP_DIRS`，
    // 会照样钻进 `backups` / `_attic` / `toolchains` / `node_modules`（实测单次 11.36s），
    // 出口再过滤只能去掉噪声、去不掉耗时。这里改用 `walk`：它在**下沉之前**剪枝，
    // 与 `Grep` 共用同一张忽略表。非递归模式仍走 `glob`（只读一层，不会慢）。
    //
    // 绝对模式刻意保留给 `glob`：它已经显式指定了目标路径，且这里要避免
    // `strip_prefix` 在混合分隔符下误判相对模式。
    let recursive = !Path::new(&pattern).is_absolute()
        && body.split(['/', '\\']).any(|segment| segment == "**");
    // deny 命中数：**要报出来**。静默跳过会让模型误以为「目录里没有文件」，
    // 而实际情况是「有，但不给你看」—— 这两件事对下一步决策完全不同。
    let mut denied = 0usize;
    // `walk` 在**下沉之前**剪掉的整棵禁读子树数（递归分支用；非递归分支恒 0）。
    let mut denied_dirs = 0usize;
    let matched: Box<dyn Iterator<Item = PathBuf>> = if recursive {
        let pat = glob::Pattern::new(&body.replace('\\', "/"))
            .map_err(|e| format!("bad pattern: {e}"))?;
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        walk(
            &base,
            0,
            &mut files,
            &mut dirs,
            &ctx.deny_read_dirs,
            &mut denied_dirs,
        );
        let pool = if dirs_only { dirs } else { files };
        let mut out = Vec::new();
        for entry in pool {
            let rel = entry
                .strip_prefix(&base)
                .unwrap_or(&entry)
                .to_string_lossy()
                .replace('\\', "/");
            if pat.matches_with(&rel, opts) {
                out.push(entry);
            }
        }
        Box::new(out.into_iter())
    } else {
        let entries = glob::glob_with(&joined, opts).map_err(|e| format!("bad pattern: {e}"))?;
        Box::new(entries.flatten())
    };

    let mut hits: Vec<String> = Vec::new();
    // 截断要**说出来**：以前 `break` 掉再排序，模型看到的是「一共就这么点」的假象。
    let mut truncated = false;
    // 高噪声目录命中数：同样要说出来，否则模型会以为整个工作区只有这么点文件。
    let mut skipped = 0usize;
    for entry in matched {
        let matched_kind = if dirs_only {
            entry.is_dir()
        } else {
            entry.is_file()
        };
        if !matched_kind {
            continue;
        }
        // E8：默认根下的 `backups` / `_attic` / `toolchains` / `node_modules` … 一律不列。
        // 显式 `path` 指进其中时，`base` 已经发生变化，相对路径里不再含这一段。
        if hits_skipped_dir(&base, &entry) {
            skipped += 1;
            continue;
        }
        // 每一条命中都过读类闸（P0-7）：`glob` 的遍历由库完成，库不知道我们的 deny /
        // 工作区锁，所以出口这里必须逐条复判 —— 否则 `**/*` 会把禁读目录里的文件名
        // 直接列给模型。
        if guard_read(ctx, &entry).is_err() {
            denied += 1;
            continue;
        }
        if hits.len() >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        hits.push(native_separators(&entry));
    }
    if hits.is_empty() {
        return Ok(if denied == 0 && denied_dirs == 0 && skipped == 0 {
            format!("No files matched {pattern}")
        } else {
            format!(
                "No files matched {pattern}（{denied} 条命中落在禁读目录 / 工作区之外，\
                 {denied_dirs} 个禁读目录已整体跳过，{skipped} 条落在默认忽略的高噪声目录，已跳过）"
            )
        });
    }
    hits.sort();
    if truncated {
        hits.push(format!(
            "... (truncated at {MAX_ENTRIES} entries; narrow the pattern or path)"
        ));
    }
    if denied > 0 || denied_dirs > 0 {
        hits.push(format!(
            "... ({denied} 条命中落在禁读目录 / 工作区之外，{denied_dirs} 个禁读目录已整体跳过)"
        ));
    }
    if skipped > 0 {
        hits.push(format!(
            "... ({skipped} 条命中落在默认忽略的高噪声目录，已跳过；如需搜索请显式指定 path)"
        ));
    }
    Ok(hits.join("\n"))
}

// ── Grep ─────────────────────────────────────────────────────────

fn grep(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let pattern = str_arg(input, "pattern")?;
    let base = match input.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => resolve(ctx, p),
        _ => effective_cwd(ctx),
    };
    guard_read_for_tool(ctx, &base)?;

    let ignore_case = input
        .get("ignore_case")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let filter = input
        .get("glob")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);

    let re = regex::RegexBuilder::new(&pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| format!("bad regex: {e}"))?;

    // CMD-028 P1-28：`--glob` 过滤模式**编译一次**（原来每个文件编译一次）。
    let filter_pat = match filter.as_deref() {
        Some(f) => Some((
            glob::Pattern::new(&f.replace('\\', "/"))
                .map_err(|e| format!("bad glob: {e}"))?,
            f.contains('/') || f.contains('\\'),
        )),
        None => None,
    };

    // 重复扫描复用（§待办 1-17 第 6 条）：key 只由「参数 + 基目录」决定；
    // 是否仍然有效由 `ScanStamp` 用目录 / 文件 mtime 判定（见文件头的注释）。
    let cache_key = format!(
        "grep\u{1f}{pattern}\u{1f}{}\u{1f}{}\u{1f}{ignore_case}",
        base.display(),
        filter.as_deref().unwrap_or("")
    );
    if let Some(out) = scan_cache_get(&cache_key) {
        crate::log::info(format!(
            "scan-cache hit: Grep `{pattern}` @ {}（目录与文件 mtime 未变，跳过重扫）",
            base.display()
        ));
        return Ok(out);
    }

    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if base.is_file() {
        files.push(base.clone());
    } else {
        // CMD-028 P0-7：deny 目录在**下沉之前**剪掉（见 `walk` 的注释）。
        let mut pruned_deny = 0usize;
        walk(
            &base,
            0,
            &mut files,
            &mut dirs,
            &ctx.deny_read_dirs,
            &mut pruned_deny,
        );
    }

    let mut hits: Vec<String> = Vec::new();
    // 截断要**说出来**（CMD-028 P1-28）：原来的 `break 'files` 之后什么都不说，
    // 模型会以为「就这么多命中」。凡是封顶的路径，输出里必须有痕迹。
    let mut truncated = false;
    'files: for file in &files {
        if let Some((pat, has_sep)) = &filter_pat {
            if !filter_match(pat, *has_sep, file, &base) {
                continue;
            }
        }
        let Ok(meta) = fs::metadata(file) else { continue };
        if meta.len() > MAX_TEXT_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(file) else { continue };
        if is_binary(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                if hits.len() >= MAX_ENTRIES {
                    truncated = true;
                    break 'files;
                }
                hits.push(format!(
                    "{}:{}:{}",
                    file.display(),
                    i + 1,
                    clip_line(line.trim_end(), MAX_GREP_LINE_CHARS)
                ));
            }
        }
    }

    let out = if hits.is_empty() {
        format!("No matches for {pattern}")
    } else {
        let mut s = hits.join("\n");
        if truncated {
            s.push_str(&format!(
                "\n... (truncated at {MAX_ENTRIES} matches; narrow the pattern or add a glob filter)"
            ));
        }
        s
    };
    scan_cache_put(cache_key, &out, ScanStamp::capture(&dirs, &files));
    Ok(out)
}

// ── WebSearch ────────────────────────────────────────────────────

/// 一条搜索结果
pub(crate) struct SearchHit {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) snippet: String,
}

/// 一个兜底抓取源：`(显示名, 抓取函数)`。
#[cfg(test)]
type SearchSource = (&'static str, fn(&str, usize) -> Result<Vec<SearchHit>, String>);

/// 主源服务商（`LUNAC_SEARCH_PROVIDER`，小写比较）。
///
/// **不做「猜服务商」**：key 只发给用户明确选中的那一家 —— 猜错等于把密钥递给无关的
/// 第三方服务器。未选 / 未知一律退回兜底源，并如实说明原因。
///
/// 例外是 `Deepseek`：它既是**模型供应商**又是**搜索供应商**，搜索与模型共用同一把 key
///（`LUNAC_AGENT_TOKEN`）。所以在没配任何搜索服务商时，`web_search` 会走
/// `vendor_search_target` 直接用它 —— 用户不必为了联网搜索再买一份搜索 API。
#[derive(Clone, Copy)]
enum SearchProvider {
    Bocha,
    Tavily,
    Exa,
    Firecrawl,
    Deepseek,
}

impl SearchProvider {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "bocha" => Some(Self::Bocha),
            "tavily" => Some(Self::Tavily),
            "exa" => Some(Self::Exa),
            "firecrawl" => Some(Self::Firecrawl),
            "deepseek" => Some(Self::Deepseek),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Bocha => "bocha",
            Self::Tavily => "tavily",
            Self::Exa => "exa",
            Self::Firecrawl => "firecrawl",
            Self::Deepseek => "deepseek",
        }
    }
}

/// 「模型供应商自带搜索 API」的判据（纯函数，便于单测）。
///
/// 命中条件（任一）：`LUNAC_AI_PROVIDER` 是 `deepseek`，或 agent 端点域名是
/// `api.deepseek.com`（自定义供应商填了 DeepSeek 地址也能识别）。`token` 为空直接不命中
/// —— 没有 key 的「直连」必然失败，不如老实走无 key 的兜底源。
///
/// 当前只有 DeepSeek 提供这种「搜索与模型同一个 key」的官方 API；将来别家（如 xAI /
/// Gemini grounding）接入时，在这里加分支并复用 `provider_search` 即可。
fn vendor_search_target(
    ai_provider: &str,
    agent_base_url: &str,
    token: &str,
) -> Option<(SearchProvider, String)> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let provider = ai_provider.trim().to_ascii_lowercase();
    let base = agent_base_url.trim().to_ascii_lowercase();
    if provider == "deepseek" || base.contains("api.deepseek.com") {
        Some((SearchProvider::Deepseek, token.to_string()))
    } else {
        None
    }
}

/// 从进程环境读「供应商直连」的目标（宿主注入，见 `commands.rs::agent_envs`）
fn vendor_search() -> Option<(SearchProvider, String)> {
    vendor_search_target(
        &std::env::var("LUNAC_AI_PROVIDER").unwrap_or_default(),
        &std::env::var("LUNAC_AGENT_BASE_URL").unwrap_or_default(),
        &std::env::var("LUNAC_AGENT_TOKEN").unwrap_or_default(),
    )
}

/// 网页搜索。**主源 + 兜底**，两级都不调用模型：
///   ① 主源 —— `LUNAC_SEARCH_PROVIDER` 选定的搜索 API（需 `LUNAC_SEARCH_KEY`）；
///      没选服务商时，若**模型供应商自带搜索 API**（DeepSeek），用模型 key 直连
///   ② 兜底 —— Bing RSS → Bing HTML → 百度 HTML（无 key，见 `scraped_search`）
///
/// 两级的失败原因会一并回给模型（`[fallback] …`），否则「为什么结果这么差」
/// 在对话里无从诊断。`plan`（只读）档允许调用（网络只读），但**照常审批** ——
/// 查询串是外部数据出口，见 `gated_in_read_only`。
fn web_search(input: &Value) -> Result<String, String> {
    let query = str_arg(input, "query")?.trim().to_string();
    if query.is_empty() {
        return Err("query is empty".into());
    }
    let count = match input.get("count").and_then(Value::as_u64) {
        Some(n) => (n as usize).clamp(1, SEARCH_MAX_COUNT),
        None => SEARCH_DEFAULT_COUNT,
    };

    let provider = std::env::var("LUNAC_SEARCH_PROVIDER").unwrap_or_default();
    let provider = provider.trim().to_ascii_lowercase();
    let key = std::env::var("LUNAC_SEARCH_KEY").unwrap_or_default();
    let key = key.trim().to_string();
    let mut notes: Vec<String> = Vec::new();

    // ① 主源
    if provider.is_empty() {
        // 供应商直连：模型供应商自己提供搜索 API（当前 DeepSeek）⇒ 复用模型 key，
        // 用户不必单独再配搜索服务商。这是「有内置搜索就直接用」的默认路径。
        match vendor_search() {
            Some((sp, vkey)) => {
                crate::log::info(format!(
                    "WebSearch 走供应商直连：{}（复用模型 key）",
                    sp.name()
                ));
                match provider_search(sp, &query, count, &vkey) {
                    Ok(hits) if !hits.is_empty() => {
                        return Ok(format_hits(&query, sp.name(), &hits))
                    }
                    Ok(_) => notes.push(format!("{}（供应商直连）返回 0 条结果", sp.name())),
                    Err(e) => notes.push(format!("{}（供应商直连）失败：{e}", sp.name())),
                }
            }
            None => notes.push(
                "未选择搜索服务商，当前模型供应商也不提供搜索 API，已直接走兜底源".into(),
            ),
        }
    } else {
        match SearchProvider::parse(&provider) {
            None => notes.push(format!(
                "未知的搜索服务商 `{provider}`（可选 bocha / tavily / exa / firecrawl / deepseek）"
            )),
            Some(sp) => {
                // DeepSeek 的搜索与模型同源同 key：选了 deepseek 却没填搜索 key 时回落
                // 模型 key —— 否则「选了却不生效」。
                let key = if key.is_empty() && matches!(sp, SearchProvider::Deepseek) {
                    std::env::var("LUNAC_AGENT_TOKEN")
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                } else {
                    key
                };
                if key.is_empty() {
                    notes.push(
                        "未配置搜索 API 密钥（设置 · AI · 搜索 API 密钥），已直接走兜底源"
                            .into(),
                    );
                } else {
                    match provider_search(sp, &query, count, &key) {
                        Ok(hits) if !hits.is_empty() => {
                            return Ok(format_hits(&query, sp.name(), &hits))
                        }
                        Ok(_) => notes.push(format!("{} 返回 0 条结果", sp.name())),
                        Err(e) => notes.push(format!("{} 失败：{e}", sp.name())),
                    }
                }
            }
        }
    }

    // ② 兜底：抓 Bing / 百度结果页
    match scraped_search(&query, count) {
        Ok((source, hits)) => {
            let mut out = format_hits(&query, source, &hits);
            out.push_str(&format!("\n\n[fallback] {}", notes.join("；")));
            Ok(out)
        }
        Err(e) => {
            notes.push(e);
            Err(format!("WebSearch failed: {}", notes.join("；")))
        }
    }
}

/// 只取结构化结果（给 `StickerSearch` 这类**同源**工具用）。
///
/// 与 [`web_search`] 走**同一套**来源链（主源服务商 → 供应商直连 → 兜底抓取），
/// 只是不回那串给人看的文本。之所以抽这一层而不是让调用方去解析 `format_hits`
/// 的输出：解析「模型看的文本」来取 URL 既脆又容易把说明文字当成结果。
///
/// 一个来源都拿不到时返回 `Err`（调用方自己决定降级 —— `StickerSearch` 会退回空列表）。
pub(crate) fn web_search_hits(query: &str, count: usize) -> Result<Vec<SearchHit>, String> {
    let count = count.clamp(1, SEARCH_MAX_COUNT);
    let provider = std::env::var("LUNAC_SEARCH_PROVIDER").unwrap_or_default();
    let provider = provider.trim().to_ascii_lowercase();
    let key = std::env::var("LUNAC_SEARCH_KEY").unwrap_or_default();
    let key = key.trim().to_string();
    let mut notes: Vec<String> = Vec::new();

    if provider.is_empty() {
        if let Some((sp, vkey)) = vendor_search() {
            match provider_search(sp, query, count, &vkey) {
                Ok(hits) if !hits.is_empty() => return Ok(hits),
                Ok(_) => notes.push(format!("{}（供应商直连）返回 0 条结果", sp.name())),
                Err(e) => notes.push(format!("{}（供应商直连）失败：{e}", sp.name())),
            }
        }
    } else if let Some(sp) = SearchProvider::parse(&provider) {
        // DeepSeek 的搜索与模型同源同 key：选了 deepseek 却没填搜索 key 时回落模型 key。
        let key = if key.is_empty() && matches!(sp, SearchProvider::Deepseek) {
            std::env::var("LUNAC_AGENT_TOKEN")
                .unwrap_or_default()
                .trim()
                .to_string()
        } else {
            key
        };
        if key.is_empty() {
            notes.push("未配置搜索 API 密钥，已直接走兜底源".into());
        } else {
            match provider_search(sp, query, count, &key) {
                Ok(hits) if !hits.is_empty() => return Ok(hits),
                Ok(_) => notes.push(format!("{} 返回 0 条结果", sp.name())),
                Err(e) => notes.push(format!("{} 失败：{e}", sp.name())),
            }
        }
    } else {
        notes.push(format!("未知的搜索服务商 `{provider}`"));
    }

    match scraped_search(query, count) {
        Ok((_, hits)) => Ok(hits),
        Err(e) => {
            notes.push(e);
            Err(notes.join("；"))
        }
    }
}

/// 主源分发：五家只差 endpoint / 鉴权头 / 响应字段名
fn provider_search(
    sp: SearchProvider,
    query: &str,
    count: usize,
    key: &str,
) -> Result<Vec<SearchHit>, String> {
    match sp {
        SearchProvider::Bocha => bocha_search(query, count, key),
        SearchProvider::Tavily => tavily_search(query, count, key),
        SearchProvider::Exa => exa_search(query, count, key),
        SearchProvider::Firecrawl => firecrawl_search(query, count, key),
        SearchProvider::Deepseek => deepseek_search(query, count, key),
    }
}

/// 主源共用的 POST + JSON。非 2xx 把正文前 200 字符带回 —— 401（key 无效）、
/// 429（超额度）、402（欠费）的原因都在正文里，否则模型只看到一句「HTTP 401」。
fn post_json(
    endpoint: &str,
    auth_header: &str,
    auth_value: &str,
    body: &Value,
) -> Result<Value, String> {
    let client = http_client(SEARCH_TIMEOUT_SECS)?;
    let resp = client
        .post(endpoint)
        .header(auth_header, auth_value)
        .header(reqwest::header::USER_AGENT, FETCH_USER_AGENT)
        .json(body)
        .send()
        .map_err(|e| e.to_string())?;

    let status = resp.status();
    let (text, _) = read_body_capped(resp, SEARCH_MAX_BYTES)?;
    if !status.is_success() {
        let brief: String = text.trim().chars().take(200).collect();
        return Err(format!("HTTP {status} {brief}"));
    }
    serde_json::from_str(&text).map_err(|e| format!("bad json: {e}"))
}

/// 一条 JSON 结果 → `SearchHit`。标题/摘要各家字段名不一，按给定顺序取第一个存在的；
/// URL 缺失或不是 http(s) 的条目直接丢弃（给模型的链接必须能点开）。
fn json_hit(v: &Value, title_key: &str, url_key: &str, snippet_keys: &[&str]) -> Option<SearchHit> {
    let url = v.get(url_key).and_then(Value::as_str)?.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let text_at = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|k| v.get(*k).and_then(Value::as_str))
            .map(inline_text)
            .unwrap_or_default()
    };
    Some(SearchHit {
        title: text_at(&[title_key]),
        url: url.to_string(),
        snippet: truncate_chars(&text_at(snippet_keys), SEARCH_SNIPPET_CHARS),
    })
}

fn json_hits(
    items: Option<&Vec<Value>>,
    title_key: &str,
    url_key: &str,
    snippet_keys: &[&str],
) -> Vec<SearchHit> {
    items
        .map(|arr| {
            arr.iter()
                .filter_map(|r| json_hit(r, title_key, url_key, snippet_keys))
                .collect()
        })
        .unwrap_or_default()
}

/// 博查 Web Search：`POST /v1/web-search` + `Authorization: Bearer BOCHA-…`。
/// 国内直连、中文结果最好；`summary:true` 让每条结果多带一段较长的摘要。
/// 响应兼容 Bing Search API 的形状 `webPages.value[]`，外面包了一层 `data`。
fn bocha_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        BOCHA_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({ "query": query, "summary": true, "freshness": "noLimit", "count": count }),
    )?;
    let items = v
        .pointer("/data/webPages/value")
        .or_else(|| v.pointer("/webPages/value"))
        .and_then(Value::as_array);
    Ok(json_hits(items, "name", "url", &["summary", "snippet"]))
}

/// Tavily Search：`POST /search` + `Authorization: Bearer tvly-…`。
/// 只取 `results[].title/url/content`；`include_answer`/`include_raw_content`
/// 一律关掉 —— 摘要是另一个模型生成的，我们不替主模型做判断，且按 token 计费。
fn tavily_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        TAVILY_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({
            "query": query,
            "max_results": count,
            "search_depth": "basic",
            "include_answer": false,
            "include_raw_content": false,
            "include_images": false,
        }),
    )?;
    Ok(json_hits(
        v.get("results").and_then(Value::as_array),
        "title",
        "url",
        &["content"],
    ))
}

/// Exa Search：`POST /search` + `x-api-key`。`text:true` 会带回整页正文，
/// 摘要必须按 `SEARCH_SNIPPET_CHARS` 截断。
fn exa_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        EXA_ENDPOINT,
        "x-api-key",
        key,
        &json!({ "query": query, "numResults": count, "text": true }),
    )?;
    Ok(json_hits(
        v.get("results").and_then(Value::as_array),
        "title",
        "url",
        &["text", "summary"],
    ))
}

/// Firecrawl Search：`POST /v2/search` + `Authorization: Bearer fc-…`，
/// 结果在 `data.web[]`，`description` 即默认的 Highlights 摘要。
fn firecrawl_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        FIRECRAWL_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({ "query": query, "limit": count }),
    )?;
    Ok(json_hits(
        v.pointer("/data/web").and_then(Value::as_array),
        "title",
        "url",
        &["description"],
    ))
}

/// DeepSeek 官方搜索：`POST /v1/tools/search` + 与模型**同一个** `Authorization: Bearer`。
///
/// 2026-11-05 接入。官方口径（docs.deepseek.com 的 Search / Fetch 工具页）：
///   · `query` 1–128 字符（按字符，超长会被拒 ⇒ 这里先截断）
///   · `count` 1–50（本侧上限 10，见 `SEARCH_MAX_COUNT`）
///   · `results[]` 里 `summary` 是 600–800 字的摘要（给模型读），`snippet` 更短
///   · `need_content=false`：不要整页正文 —— 需要全文时让模型再用 `WebFetch`
/// 计费按「成功请求」计（$0.75/千次），所以失败/空结果不会产生费用。
fn deepseek_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let q: String = query.chars().take(DEEPSEEK_QUERY_MAX_CHARS).collect();
    let v = post_json(
        DEEPSEEK_SEARCH_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({ "query": q, "count": count, "need_content": false }),
    )?;
    Ok(json_hits(
        v.get("results").and_then(Value::as_array),
        "title",
        "url",
        &["summary", "snippet"],
    ))
}

/// 读取宿主注入的 daemon 环境变量；空白值视为未设置。
fn daemon_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// `SemanticSearch`：调用本地 daemon 的 `/api/core/semantic/search`。
///
/// 只读、免审批；daemon 未启动 / 环境变量缺失时返回**结构化提示**而不是硬错误，
/// 模型可以直接把「需要宿主先启动 daemon」转述给用户。
fn semantic_search(input: &Value) -> Result<String, String> {
    let port = daemon_env("LUNAC_DAEMON_PORT");
    let token = daemon_env("LUNAC_DAEMON_TOKEN");
    semantic_search_with_daemon(input, port.as_deref(), token.as_deref())
}

/// 可测试的 `SemanticSearch` 核心：daemon 地址与 token 由调用方注入。
fn semantic_search_with_daemon(
    input: &Value,
    port: Option<&str>,
    token: Option<&str>,
) -> Result<String, String> {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if query.is_empty() {
        return Err("SemanticSearch requires a non-empty \"query\"".into());
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 50);
    let source = input
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(source) = source {
        if !source.eq_ignore_ascii_case("code")
            && !source.eq_ignore_ascii_case("memory")
            && !source.eq_ignore_ascii_case("image")
        {
            return Err("SemanticSearch \"source\" must be \"code\", \"memory\" or \"image\"".into());
        }
    }
    let port = port.map(str::trim).filter(|value| !value.is_empty());
    let token = token.map(str::trim).filter(|value| !value.is_empty());
    let (Some(port), Some(token)) = (port, token) else {
        let mut missing: Vec<&str> = Vec::new();
        if port.is_none() {
            missing.push("LUNAC_DAEMON_PORT");
        }
        if token.is_none() {
            missing.push("LUNAC_DAEMON_TOKEN");
        }
        return Ok(json!({
            "ok": false,
            "error": "daemon_env_unset",
            "missing": missing,
            "hint": "SemanticSearch needs the local Lunac daemon, but its host environment \
                     variables are not set in this agent process. Start the desktop app (or \
                     lunac-daemon) and retry; the host injects LUNAC_DAEMON_PORT and \
                     LUNAC_DAEMON_TOKEN automatically.",
        })
        .to_string());
    };
    if !port.chars().all(|ch| ch.is_ascii_digit()) {
        return Ok(json!({
            "ok": false,
            "error": "daemon_port_invalid",
            "hint": "LUNAC_DAEMON_PORT must be a numeric TCP port (e.g. 38471).",
            "value": port,
        })
        .to_string());
    }
    let url = format!("http://127.0.0.1:{port}/api/core/semantic/search");
    let mut body = json!({ "query": query, "limit": limit });
    if let Some(source) = source {
        body["source"] = json!(source.to_ascii_lowercase());
    }
    let client = http_client(10)?;
    let response = client
        .post(&url)
        .header(reqwest::header::AUTHORIZATION.as_str(), format!("Bearer {token}"))
        .json(&body)
        .send()
        .map_err(|error| {
            format!(
                "SemanticSearch could not reach the local daemon at {url}: {error}. \
                 Is lunac-daemon running?"
            )
        })?;
    let status = response.status();
    let (text, _truncated) = read_body_capped(response, 4 * 1024 * 1024)?;
    if !status.is_success() {
        return Err(format!(
            "SemanticSearch daemon returned HTTP {status}: {}",
            crate::log::truncate_chars(text.trim(), 800)
        ));
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("SemanticSearch daemon returned non-JSON: {error}"))?;
    Ok(format_semantic_search_results(query, source, &value))
}

/// 把 daemon 的 `{ results: [SearchHit...], latencyMs, fallbackToBm25 }` 排版成模型可读文本。
fn format_semantic_search_results(query: &str, source: Option<&str>, value: &Value) -> String {
    let results = value
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let latency = value.get("latencyMs").and_then(Value::as_u64).unwrap_or(0);
    let diffusion = value
        .get("diffusionLatencyMs")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let fallback = value
        .get("fallbackToBm25")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source_note = source
        .map(|value| format!(" (source={value})"))
        .unwrap_or_default();
    if results.is_empty() {
        return format!(
            "No semantic matches for \"{query}\"{source_note}. \
             daemon {latency} ms; diffusion {diffusion:.2} ms; fallback_to_bm25={fallback}."
        );
    }
    let mut out = format!(
        "Semantic matches for \"{query}\"{source_note}: {} result(s); \
         daemon {latency} ms; diffusion {diffusion:.2} ms; fallback_to_bm25={fallback}.\n",
        results.len()
    );
    for (index, hit) in results.iter().enumerate() {
        let path = hit.get("path").and_then(Value::as_str).unwrap_or("?");
        let symbol = hit.get("symbol").and_then(Value::as_str).unwrap_or("");
        let source_kind = hit
            .get("source_kind")
            .and_then(Value::as_str)
            .unwrap_or("");
        let start = hit.get("start_line").and_then(Value::as_u64).unwrap_or(0);
        let end = hit.get("end_line").and_then(Value::as_u64).unwrap_or(0);
        let score = hit.get("rrf_score").and_then(Value::as_f64).unwrap_or(0.0);
        let snippet = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or("")
            .replace(['\r', '\n'], " ");
        let location = if start > 0 {
            format!("{path}:{start}-{end}")
        } else {
            path.to_string()
        };
        out.push_str(&format!(
            "{}. [{source_kind}] {location} (rrf {score:.4})",
            index + 1
        ));
        if !symbol.is_empty() {
            out.push_str(&format!(" — {symbol}"));
        }
        out.push('\n');
        if !snippet.is_empty() {
            out.push_str(&format!(
                "   {}\n",
                crate::log::truncate_chars(&snippet, 240)
            ));
        }
    }
    out.trim_end().to_string()
}

/// 统一的 HTTP 客户端（超时由调用方给；重定向上限与 WebFetch 一致）
fn http_client(timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::limited(FETCH_MAX_REDIRECTS))
        .build()
        .map_err(|e| format!("build http client: {e}"))
}

/// 读取响应体并封顶（多读 1 字节判断是否被截断），返回 (文本, 是否截断)
fn read_body_capped(
    resp: reqwest::blocking::Response,
    cap: u64,
) -> Result<(String, bool), String> {
    let mut buf = Vec::new();
    resp.take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read response body: {e}"))?;
    let truncated = buf.len() as u64 > cap;
    if truncated {
        buf.truncate(cap as usize);
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

/// 无 key 兜底：Bing RSS → Bing HTML → 百度 HTML，成功时返回 (来源标识, 结果)。
///
/// 三家都是**抓结果页而不是 API**（Bing / 百度都没有公开免费的 SERP API），所以：
///   · 只在上游不可用或失败时调用
///   · 进程内强制 ≥ `SCRAPE_MIN_INTERVAL_SECS` 间隔
///   · 解析不出结果就如实报错 —— 绝不返回空列表冒充「没有结果」
/// 三家都失败时把各自原因拼成一条 Err，便于诊断是哪家挂了。
fn scraped_search(query: &str, count: usize) -> Result<(&'static str, Vec<SearchHit>), String> {
    let mut errs: Vec<String> = Vec::new();

    match bing_rss_search(query, count) {
        Ok(hits) if !hits.is_empty() => return Ok(("bing rss (兜底)", hits)),
        Ok(_) => errs.push("Bing RSS 返回 0 条结果".into()),
        Err(e) => errs.push(format!("Bing RSS 失败：{e}")),
    }
    match bing_html_search(query, count) {
        Ok(hits) if !hits.is_empty() => return Ok(("bing html (兜底)", hits)),
        Ok(_) => errs.push("Bing HTML 返回 0 条结果".into()),
        Err(e) => errs.push(format!("Bing HTML 失败：{e}")),
    }
    match baidu_search(query, count) {
        Ok(hits) if !hits.is_empty() => return Ok(("baidu html (兜底)", hits)),
        Ok(_) => errs.push("百度返回 0 条结果".into()),
        Err(e) => errs.push(format!("百度失败：{e}")),
    }

    Err(errs.join("；"))
}

/// GET 一个结果页并按上限读回（抓取类兜底源共用）。
///
/// 浏览器 UA + `Accept-Language` + `Accept` 是必须的 —— Bing / 百度对非浏览器请求
/// 都会返回降级空壳；`referer` 给定时再带上它。
///
/// **这一套头必须凑齐（2026-09-29 实测，百度解析「失效」的真正原因）**：
/// 百度对「像浏览器的请求」才发结果页，对不像的**回一页 1488 字节的
/// `百度安全验证`（mkdjump 跳转页，正文只有「网络不给力，请稍后重试」）——
/// **HTTP 200、status 检查拦不住**，正文里却一个结果块都没有 ⇒ 解析器报「疑似改版或被反爬」，
/// 看起来像百度改版了，其实是我们自己少带了头。而且它认的是**组合**：
/// 只补 `Accept` 或只补 `Referer` 实测仍是那 1488 字节的跳转页，两种一起带才稳定出结果
/// （连跑 3 次都是 5 条）。判据一句话：**正文 ≈ 1488 字节 = 被反爬，别去改解析正则**。
fn scrape_get(
    url: &str,
    params: &[(&str, &str)],
    referer: Option<&str>,
) -> Result<String, String> {
    let client = http_client(SEARCH_TIMEOUT_SECS)?;
    let mut rb = client
        .get(url)
        .header(reqwest::header::USER_AGENT, SCRAPE_USER_AGENT)
        .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
        .header(reqwest::header::ACCEPT, SCRAPE_ACCEPT)
        .query(params);
    if let Some(r) = referer {
        rb = rb.header(reqwest::header::REFERER, r);
    }
    let resp = rb.send().map_err(|e| e.to_string())?;

    let status = resp.status();
    let (body, _) = read_body_capped(resp, SEARCH_MAX_BYTES)?;
    // 202 / 429 是「被限流」而不是「没结果」—— 显式区分，模型才知道该稍后重试
    if status.as_u16() == 202 || status.as_u16() == 429 {
        return Err(format!("HTTP {status}（被限流，稍后重试）"));
    }
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    Ok(body)
}

/// 兜底①：Bing 的 RSS 输出（`?q=…&format=rss`）。
///
/// 比抓 HTML 稳得多：干净 XML、`<link>` 直接就是真实 URL（没有跳转壳）、字段固定。
fn bing_rss_search(query: &str, count: usize) -> Result<Vec<SearchHit>, String> {
    throttle_scrape();
    let body = scrape_get(BING_SEARCH_ENDPOINT, &[("q", query), ("format", "rss")], None)?;
    if !body.contains("<item") {
        return Err("响应里没有 <item>（疑似改版或被反爬）".into());
    }
    Ok(parse_bing_rss(&body, count))
}

/// 从 RSS 的 `<item>` 里抠结果。通道级的 `<title>/<link>/<description>` 长得一模一样，
/// 所以必须先切出 item 块、再在块内取字段。
fn parse_bing_rss(xml: &str, count: usize) -> Vec<SearchHit> {
    let Ok(item_re) = regex::Regex::new(r"(?s)<item\s*>(.*?)</item>") else {
        return Vec::new();
    };
    let Ok(title_re) = regex::Regex::new(r"(?s)<title>(.*?)</title>") else {
        return Vec::new();
    };
    let Ok(link_re) = regex::Regex::new(r"(?s)<link>(.*?)</link>") else {
        return Vec::new();
    };
    let Ok(desc_re) = regex::Regex::new(r"(?s)<description>(.*?)</description>") else {
        return Vec::new();
    };
    let field = |re: &regex::Regex, s: &str| -> String {
        re.captures(s)
            .and_then(|c| c.get(1))
            .map(|m| xml_text(m.as_str()))
            .unwrap_or_default()
    };

    item_re
        .captures_iter(xml)
        .take(count)
        .filter_map(|c| {
            let item = c.get(1).map(|m| m.as_str()).unwrap_or("");
            let url = field(&link_re, item);
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            Some(SearchHit {
                title: inline_text(&field(&title_re, item)),
                url,
                snippet: inline_text(&field(&desc_re, item)),
            })
        })
        .collect()
}

/// XML 文本节点：剥掉 `<![CDATA[ … ]]>` 外壳（Bing 偶有）再 trim
fn xml_text(s: &str) -> String {
    let s = s.trim();
    s.strip_prefix("<![CDATA[")
        .and_then(|x| x.strip_suffix("]]>"))
        .unwrap_or(s)
        .trim()
        .to_string()
}

/// 兜底②：Bing 的 HTML 结果页（RSS 被关掉或改版时的后备）。
/// 结构是 `<li class="b_algo">` 里 `<h2><a href="…">标题</a></h2>` + `b_caption` 的 `<p>` 摘要。
fn bing_html_search(query: &str, count: usize) -> Result<Vec<SearchHit>, String> {
    throttle_scrape();
    let body = scrape_get(BING_SEARCH_ENDPOINT, &[("q", query)], None)?;
    if !body.contains("b_algo") {
        return Err("响应里没有 b_algo（疑似改版或被反爬）".into());
    }
    Ok(parse_bing_html(&body, count))
}

fn parse_bing_html(html: &str, count: usize) -> Vec<SearchHit> {
    let Ok(anchor) =
        regex::Regex::new(r#"(?s)<h2[^>]*>\s*<a\s+[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
    else {
        return Vec::new();
    };
    let Ok(caption) = regex::Regex::new(r#"(?s)b_caption[^>]*>\s*<p[^>]*>(.*?)</p>"#) else {
        return Vec::new();
    };

    anchor
        .captures_iter(html)
        .take(count)
        .filter_map(|c| {
            let url = decode_entities(c.get(1)?.as_str()).trim().to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            // 摘要在锚点之后的兄弟节点里，就近找（不整页搜，避免配到别的结果上）
            let after = &html[c.get(0)?.end()..];
            let snippet = caption
                .captures(head_chars(after, 2048))
                .and_then(|m| m.get(1))
                .map(|m| inline_text(m.as_str()))
                .unwrap_or_default();
            Some(SearchHit {
                title: inline_text(c.get(2)?.as_str()),
                url,
                snippet,
            })
        })
        .collect()
}

/// 兜底③：百度 HTML。作为最后一道 —— 中文长尾查询命中率好，但页面脏得多：
/// 结果块是 `<div class="result c-container" … mu="真实 URL" …>`（`mu` 就是目标地址，
/// 不必去跟 `baidu.com/link?url=` 的 302），标题在 `<h3>` 里；摘要字段不稳定
/// （实测 `c-abstract` 命中 0），所以**只给标题与 URL，不编摘要**。
fn baidu_search(query: &str, count: usize) -> Result<Vec<SearchHit>, String> {
    throttle_scrape();
    // 百度认「像浏览器的一整套头」，见 `scrape_get` 的注释（少带就回 1488 字节的验证页）。
    let body = scrape_get(
        BAIDU_SEARCH_ENDPOINT,
        &[("wd", query), ("rn", "10")],
        Some("https://www.baidu.com/"),
    )?;
    if !body.contains("result c-container") {
        return Err("响应里没有 result c-container（疑似改版或被反爬）".into());
    }
    Ok(parse_baidu(&body, count))
}

fn parse_baidu(html: &str, count: usize) -> Vec<SearchHit> {
    let Ok(block) = regex::Regex::new(r#"class="result c-container"#) else {
        return Vec::new();
    };
    let Ok(mu) = regex::Regex::new(r#"mu="([^"]+)""#) else {
        return Vec::new();
    };
    let Ok(h3) = regex::Regex::new(r"(?s)<h3[^>]*>(.*?)</h3>") else {
        return Vec::new();
    };

    // 每块的有效范围 = 本块起点 → 下一块起点（末块到页尾）
    let starts: Vec<usize> = block.find_iter(html).map(|m| m.start()).collect();
    starts
        .iter()
        .take(count)
        .filter_map(|&start| {
            let rest = &html[start..];
            let end = starts
                .iter()
                .find(|&&s| s > start)
                .map(|&s| s - start)
                .unwrap_or(rest.len());
            // `end` 是**字节**偏移（`starts` 来自 `find_iter`），必须按字节切；
            // 当成字符数会把 area 伸进后面几块，本块缺 h3 时标题就串到下一块去了。
            let area = head_bytes(rest, end);
            // `mu` 是容器自身的属性，紧跟在 class 之后（实测在首 300 字符内）
            let url = mu
                .captures(head_chars(area, 600))
                .and_then(|c| c.get(1))
                .map(|m| decode_entities(m.as_str()))
                .unwrap_or_default();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            Some(SearchHit {
                title: h3.captures(area)
                    .and_then(|c| c.get(1))
                    .map(|m| inline_text(m.as_str()))
                    .unwrap_or_default(),
                url,
                snippet: String::new(),
            })
        })
        .collect()
}

/// 进程内抓取节流（多轮工具调用串行，所以一把锁即可）—— 兜底是「蹭」别人的结果页，
/// 宁可慢也不能把对方惹毛。
fn throttle_scrape() {
    static LAST: OnceLock<Mutex<Instant>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(Instant::now() - Duration::from_secs(60)));
    if let Ok(mut last) = m.lock() {
        let elapsed = last.elapsed().as_secs_f64();
        if elapsed < SCRAPE_MIN_INTERVAL_SECS {
            thread::sleep(Duration::from_secs_f64(SCRAPE_MIN_INTERVAL_SECS - elapsed));
        }
        *last = Instant::now();
    }
}

/// 取前 n 个**字节**（回退到字符边界）。给「边界本身就是字节偏移」的场景用。
fn head_bytes(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut end = n;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 取前 n 个字符（按 UTF-8 边界切 —— 结果页里全是中文，按字节切会 panic）
fn head_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 单行输出上限（2026-11-15）：压缩过的 JS / 单行 JSON 一行可达 2 MB，
/// 一条命中就能单独顶满上下文；模型真正需要的通常只是这一行的开头。
/// 截断处明确写出「还丢了多少字符」，避免模型误以为这行本来就短。
const MAX_LINE_CHARS: usize = 512;
const MAX_GREP_LINE_CHARS: usize = 300;

/// 把一行裁到 `max` 字符，并在结尾标注被丢掉的字符数。
fn clip_line(line: &str, max: usize) -> String {
    let total = line.chars().count();
    if total <= max {
        return line.to_string();
    }
    let mut out: String = line.chars().take(max).collect();
    out.push_str(&format!("… (+{} chars)", total - max));
    out
}

/// 按字符（不是字节）截断并加省略号
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// 行内文本（标题/摘要）：剥标签 + 解实体 + 把连续空白压成一个空格
fn inline_text(s: &str) -> String {
    let text = if s.contains('<') { html_to_text(s) } else { decode_entities(s) };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_hits(query: &str, source: &str, hits: &[SearchHit]) -> String {
    let mut out = format!("Query: {query}\nSource: {source}\n");
    for (i, h) in hits.iter().enumerate() {
        out.push_str(&format!("\n{}. {}", i + 1, h.title));
        out.push_str(&format!("\n   {}", h.url));
        if !h.snippet.is_empty() {
            out.push_str(&format!("\n   {}", h.snippet));
        }
        out.push('\n');
    }
    out
}

// ── WebFetch ─────────────────────────────────────────────────────

/// 抓一个 URL，把页面正文转成纯文本回给模型。
///
/// 与旧 CLI 的两点差异（都是有意为之）：
///   · **不做二次模型摘要** —— 旧实现把 markdown 交给 Haiku 按 `prompt` 提炼。
///     我们直接把正文回给主模型（它本来就能读），省一次往返，也不绑死某个
///     供应商的小模型；`prompt` 因此只是提示性的，不影响返回值。
///   · **不做域名预检** —— 旧实现请求 `api.anthropic.com/api/web/domain_info`
///     拿 `can_fetch`，我们没有那个服务。安全性交给审批（见 `needs_approval`）
///     与前端白名单，agent 侧不假装自己能判断域名安不安全。
///
/// `plan`（只读）档**允许**调用：它是网络只读，不改本机任何东西。
fn webfetch(input: &Value) -> Result<String, String> {
    let url = normalize_url(&str_arg(input, "url")?)?;

    let client = http_client(FETCH_TIMEOUT_SECS)?;

    let resp = client
        .get(&url)
        .header(reqwest::header::USER_AGENT, FETCH_USER_AGENT)
        .header(
            reqwest::header::ACCEPT,
            "text/html, text/plain, text/markdown, application/json;q=0.9, */*;q=0.8",
        )
        .send()
        .map_err(|e| format!("WebFetch failed: {e}"))?;

    let status = resp.status();
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (body, oversized) = read_body_capped(resp, FETCH_MAX_BYTES)?;

    if !status.is_success() {
        // 2026-11-22 长跑：模型连续猜了 6 个过期的厂商文档 URL（404/403）。
        // 错误里直接给出下一步动作，比让它继续换 URL 猜更快。
        let hint = match status.as_u16() {
            401 | 403 | 404 | 410 => {
                " - the URL is stale or blocked; use WebSearch to find the current address first"
            }
            _ => "",
        };
        return Err(format!("WebFetch {url} → HTTP {status}{hint}"));
    }

    let text = if ctype.contains("html") || looks_like_html(&body) {
        html_to_text(&body)
    } else {
        body.trim().to_string()
    };
    if text.is_empty() {
        return Err(format!(
            "WebFetch {url} → empty body (content-type: {})",
            if ctype.is_empty() { "unknown" } else { &ctype }
        ));
    }

    let mut out = format!("URL: {url}\nStatus: {status}\n\n{text}");
    if oversized {
        out.push_str(&format!(
            "\n\n… (body truncated at {FETCH_MAX_BYTES} bytes)"
        ));
    }
    Ok(out)
}

/// URL 规范化：去空白、`http` 升级为 `https`（与旧 CLI 一致，避免明文抓取）、
/// 长度封顶。不解析 host —— 拦截交给审批，这里只把明显不合法的挡掉。
///
/// `pub(crate)`：`WebBrowser` 复用同一套校验（不新造第二个 URL 判据）。
pub(crate) fn normalize_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("url is empty".into());
    }
    if url.chars().count() > MAX_URL_CHARS {
        return Err(format!("url is longer than {MAX_URL_CHARS} characters"));
    }
    // 只对**公网**主机做 http→https 升级。localhost / 127.0.0.1 / 私网地址上的开发服务器
    // 通常只监听 http，盲目升级会得到一个空 DOM（2026-11-21 长跑实测：127.0.0.1:18080
    // 被改成 https 后 WebBrowser 直接失败）。
    let url = match url.strip_prefix("http://") {
        Some(rest) if !is_loopback_or_private_host(rest) => format!("https://{rest}"),
        _ => url.to_string(),
    };
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(format!("only http/https URLs are supported: {url}"));
    }
    Ok(url)
}

/// `host[:port]/path` 里的 host 是否为 loopback / 私网 / 本地开发名。
///
/// 只用于决定「要不要把 http 升级成 https」，不做 DNS 解析（解析会把一次工具调用
/// 变成网络请求，且会卡在坏 DNS 上）。无法解析成这些形态的，按公网处理。
fn is_loopback_or_private_host(rest: &str) -> bool {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(inner) = host.strip_prefix('[') {
        inner.split(']').next().unwrap_or(inner)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    let host = host.trim_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host == "0.0.0.0"
        || host == "::1"
        || host.ends_with(".local")
        || host.ends_with(".lan")
        || host.ends_with(".internal")
    {
        return true;
    }
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Err(_) => false,
    }
}

/// 响应体前若干字符里出现 html 特征 —— 有些站点不返回正确的 content-type
fn looks_like_html(body: &str) -> bool {
    let head: String = body.chars().take(512).collect::<String>().to_ascii_lowercase();
    head.contains("<!doctype html")
        || head.contains("<html")
        || head.contains("<head")
        || head.contains("<body")
}

/// HTML → 纯文本。不引入 DOM / turndown 依赖：去掉脚本样式与注释、把块级
/// 标签当换行、剥掉其余标签、解实体 —— 够读文档，不追求渲染级还原。
///
/// `pub(crate)`：`WebBrowser` 把渲染后的 DOM 交给同一个函数转文本（**只许一份实现**）。
pub(crate) fn html_to_text(html: &str) -> String {
    // 注意：Rust 正则**不支持反向引用**，所以开闭标签只能各自列一遍
    let Ok(drop) = regex::Regex::new(
        r"(?is)<(?:script|style|noscript|svg|template)\b[^>]*>.*?</(?:script|style|noscript|svg|template)\s*>",
    ) else {
        return html.trim().to_string();
    };
    let Ok(comment) = regex::Regex::new(r"(?s)<!--.*?-->") else {
        return html.trim().to_string();
    };
    let Ok(block) = regex::Regex::new(
        r"(?i)<(?:br|hr|/p|/div|/li|/tr|/h[1-6]|/section|/article|/pre|/blockquote|/table)\b[^>]*>",
    ) else {
        return html.trim().to_string();
    };
    let Ok(tag) = regex::Regex::new(r"(?s)<[^>]*>") else {
        return html.trim().to_string();
    };

    let stripped = drop.replace_all(html, " ");
    let stripped = comment.replace_all(&stripped, " ");
    let stripped = block.replace_all(&stripped, "\n");
    let stripped = tag.replace_all(&stripped, "");
    collapse_lines(&decode_entities(&stripped))
}

/// 逐行 trim、空行折叠为一个、去掉首尾空行 —— HTML 剥完会剩大量空白
fn collapse_lines(s: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut pending_blank = false;
    for line in s.lines() {
        let line = line.trim();
        if line.is_empty() {
            pending_blank = !out.is_empty();
            continue;
        }
        if pending_blank {
            out.push("");
            pending_blank = false;
        }
        out.push(line);
    }
    out.join("\n")
}

/// HTML 实体解码。只覆盖正文高频实体与数字实体，未知实体保持原样 ——
/// 全表（2000+ 项）不值得为「读文档」这个场景引入。
fn decode_entities(s: &str) -> String {
    let Ok(re) =
        regex::Regex::new(r"&(?:#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6}|[a-zA-Z][a-zA-Z0-9]{1,31});")
    else {
        return s.to_string();
    };
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    for m in re.find_iter(s) {
        out.push_str(&s[last..m.start()]);
        match entity_value(m.as_str()) {
            Some(v) => out.push_str(&v),
            None => out.push_str(m.as_str()),
        }
        last = m.end();
    }
    out.push_str(&s[last..]);
    out
}

/// `&amp;` 形态的实体 → 实际字符；无法识别返回 None（调用方保留原样）
fn entity_value(ent: &str) -> Option<String> {
    let body = ent.strip_prefix('&')?.strip_suffix(';')?;
    if let Some(num) = body.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        return char::from_u32(code).map(String::from);
    }
    let c = match body {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" | "QUOT" => '"',
        "apos" => '\'',
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "shy" => return Some(String::new()),
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "minus" => '−',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "middot" => '·',
        "dagger" => '†',
        "sect" => '§',
        "para" => '¶',
        "deg" => '°',
        "plusmn" => '±',
        "times" => '×',
        "divide" => '÷',
        "frac12" => '½',
        "permil" => '‰',
        "euro" => '€',
        "pound" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "ge" => '≥',
        "le" => '≤',
        "ne" => '≠',
        "asymp" => '≈',
        "infin" => '∞',
        "larr" => '←',
        "uarr" => '↑',
        "rarr" => '→',
        "darr" => '↓',
        "check" => '✓',
        "star" => '★',
        _ => return None,
    };
    Some(c.to_string())
}

/// 单选答案是字符串，多选是字符串数组，统一成可读文本
fn answer_text(a: &Value) -> String {
    match a {
        Value::Array(items) => items
            .iter()
            .map(|x| match x.as_str() {
                Some(s) => s.to_string(),
                None => x.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ── AskUserQuestion ──────────────────────────────────────────────

/// 选项由模型给，**答案由前端经审批卡的 `updatedInput` 塞回来**（见 ai-spec
/// §3.5 的 `can_use_tool` 协议：非空 `updatedInput` 覆盖原参数）。本工具自己
/// 只做一件事：把 `answers` 排成模型好读的一段文本当 tool_result。
///
/// 没有 `answers` 就**报错**而不是假装用户答了 —— 那说明这条调用没经过交互
/// 通道（没传 `--permission-prompt-tool stdio`，或用户点了卡片的「全部允许」
/// 但没选）。报错能让模型改用文本提问，编一个假答案则会污染后续推理。
fn ask_user_question(input: &Value) -> Result<String, String> {
    let Some(answers) = input.get("answers").and_then(Value::as_object) else {
        return Err(
            "No answer was collected — the interactive channel is unavailable. \
             Ask the user in plain text instead."
                .into(),
        );
    };
    if answers.is_empty() {
        return Err("No answer was collected — the user submitted nothing.".into());
    }

    // 先按模型给的题目顺序输出（`answers` 的键就是题目原文），
    // 再把没对上题的答案补在后面，免得前端改了题面时答案凭空消失
    let mut out = String::from("User has answered your questions:");
    let mut done: Vec<&str> = Vec::new();
    if let Some(list) = input.get("questions").and_then(Value::as_array) {
        for q in list {
            let Some(text) = q.get("question").and_then(Value::as_str) else {
                continue;
            };
            if let Some(a) = answers.get(text) {
                out.push_str(&format!("\n\"{text}\" = \"{}\"", answer_text(a)));
                done.push(text);
            }
        }
    }
    for (q, a) in answers {
        if !done.contains(&q.as_str()) {
            out.push_str(&format!("\n\"{q}\" = \"{}\"", answer_text(a)));
        }
    }
    Ok(out)
}

// ── TodoWrite ────────────────────────────────────────────────────

/// `TodoWrite` 不改本机、不落盘、也不需要审批：模型每次都发**完整**清单，
/// 前端直接拿 `tool_use` 里的参数画那块待办面板（见 main.ts `renderTodoPanel`）。
/// 这里只回一段确认文本 + 清单快照，让模型在后续轮次里能重新读到进度 —— 工具
/// 自己**不维护状态**（清单的唯一真相就是模型最近一条 `tool_use`），所以进程
/// 重启、多会话并行都不会串味。
///
/// **任务依赖（2026-10-31，§待办 3-22 S3 第一片）**：条目可带 `id`，并用 `blocked_by`
/// 列出前置任务。这里做三件事，且**全是确定性的**（不调模型、不存状态）：
///   ① 校验 —— 重复 id / 指向不存在的 id / 自依赖 / 依赖环，一律**报错让模型自己改**，
///      绝不静默丢边（否则「以为串行、其实并行」是最难查的一类错）；
///   ② 就绪判定 —— `ready` = 未完成且前置全部已完成；`blocked` = 未完成但还有前置没完成；
///   ③ 把两组 id 回给模型（`Ready: … · Blocked: …`）。
/// 只有清单里真的出现 `blocked_by` 时才多这一行 —— 不用依赖的老清单，回执逐字节不变。
fn todo_write(input: &Value) -> Result<String, String> {
    let Some(list) = input.get("todos").and_then(Value::as_array) else {
        return Err("missing required parameter \"todos\"".into());
    };

    // ── ① 收集 id（可缺省；给了就必须唯一且非空）──────────────────
    let mut ids: Vec<(String, usize)> = Vec::new();
    for (i, todo) in list.iter().enumerate() {
        match todo.get("id") {
            None | Some(Value::Null) => {}
            Some(Value::String(raw)) => {
                let id = raw.trim();
                if id.is_empty() {
                    return Err(format!(
                        "todos[{i}].id must not be empty — drop the field or give it a short name"
                    ));
                }
                if ids.iter().any(|(seen, _)| seen == id) {
                    return Err(format!(
                        "todos[{i}].id \"{id}\" is used twice — every entry needs a unique id"
                    ));
                }
                ids.push((id.to_string(), i));
            }
            Some(_) => return Err(format!("todos[{i}].id must be a string")),
        }
    }
    let index_of = |id: &str| ids.iter().find(|(seen, _)| seen == id).map(|(_, i)| *i);

    // ── ② 收集依赖边，逐条校验 ──────────────────────────────────
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); list.len()];
    let mut any_edge = false;
    for (i, todo) in list.iter().enumerate() {
        let Some(raw) = todo.get("blocked_by") else {
            continue;
        };
        let Some(deps) = raw.as_array() else {
            return Err(format!(
                "todos[{i}].blocked_by must be an array of task ids"
            ));
        };
        for dep in deps {
            let Some(id) = dep.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(format!(
                    "todos[{i}].blocked_by contains an empty / non-string id"
                ));
            };
            let Some(j) = index_of(id) else {
                return Err(format!(
                    "todos[{i}].blocked_by references \"{id}\", which is not an `id` of any entry \
                     in this list — declare it first (ids only exist inside one TodoWrite call)"
                ));
            };
            if j == i {
                return Err(format!("todos[{i}] cannot be blocked by itself"));
            }
            if !edges[i].contains(&j) {
                edges[i].push(j);
                any_edge = true;
            }
        }
    }

    // ── ③ 环检测（DFS 三色）：依赖环等价于「永远等不到」，必须在写入前拒 ──
    if any_edge {
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            White,
            Grey,
            Black,
        }
        let mut marks = vec![Mark::White; list.len()];
        let mut path: Vec<usize> = Vec::new();
        // 迭代式 DFS（清单最多几十条，但避免递归爆栈的形式更省心）。
        for start in 0..list.len() {
            if marks[start] != Mark::White {
                continue;
            }
            path.push(start);
            let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
            marks[start] = Mark::Grey;
            while let Some((node, next)) = stack.pop() {
                if next < edges[node].len() {
                    stack.push((node, next + 1));
                    let to = edges[node][next];
                    match marks[to] {
                        Mark::Grey => {
                            let mut chain: Vec<String> = path
                                .iter()
                                .skip_while(|n| **n != to)
                                .map(|n| label_of(&ids, *n))
                                .collect();
                            chain.push(label_of(&ids, to));
                            return Err(format!(
                                "todos have a dependency cycle ({} → …) — remove one of those \
                                 blocked_by entries",
                                chain.join(" → ")
                            ));
                        }
                        Mark::White => {
                            marks[to] = Mark::Grey;
                            path.push(to);
                            stack.push((to, 0));
                        }
                        Mark::Black => {}
                    }
                } else {
                    marks[node] = Mark::Black;
                    path.pop();
                }
            }
        }
    }

    let completed: Vec<bool> = list
        .iter()
        .map(|t| t.get("status").and_then(Value::as_str) == Some("completed"))
        .collect();

    // ── ④ 就绪态是**硬约束**（§待办 3-22 分片 3）：前置没做完就不许开工 ──
    //
    // 只拦 `in_progress`，**不拦 `completed`**：已完成的那一步确实发生过，禁止记账是错的；
    // 而且「把某个前置改回 pending 重新规划」是正常操作，拦 completed 会把人锁死在原地。
    for (i, todo) in list.iter().enumerate() {
        if todo.get("status").and_then(Value::as_str) != Some("in_progress") || edges[i].is_empty() {
            continue;
        }
        let missing: Vec<String> = edges[i]
            .iter()
            .filter(|j| !completed[**j])
            .map(|j| label_of(&ids, *j))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "todos[{i}] is in_progress but its prerequisite(s) {} are not completed — finish \
                 them first, or leave this entry pending",
                missing.join(", ")
            ));
        }
    }

    let mut out = String::from(
        "Todos have been modified successfully. Keep the list up to date — at most one entry \
         in_progress, and flip an entry to completed as soon as it is done.",
    );
    for (i, todo) in list.iter().enumerate() {
        let content = todo.get("content").and_then(Value::as_str).unwrap_or("");
        // 状态回显成规范名（模型可能给别的词，别把它原样带回去造成漂移）
        let status = match todo.get("status").and_then(Value::as_str) {
            Some("completed") => "completed",
            Some("in_progress") => "in_progress",
            _ => "pending",
        };
        out.push_str(&format!("\n{}. [{}] {}", i + 1, status, content));
        let id = ids.iter().find(|(_, idx)| *idx == i).map(|(id, _)| id.as_str());
        let mut notes: Vec<String> = Vec::new();
        if let Some(id) = id {
            notes.push(format!("id: {id}"));
        }
        if !edges[i].is_empty() {
            let names: Vec<String> = edges[i].iter().map(|j| label_of(&ids, *j)).collect();
            notes.push(format!("blocked by {}", names.join(", ")));
        }
        if !notes.is_empty() {
            out.push_str(&format!(" ({})", notes.join("; ")));
        }
    }

    // 只有真用了依赖才追加就绪态 —— 老用法（不带 id / blocked_by）回执逐字节不变。
    if any_edge {
        let mut ready: Vec<String> = Vec::new();
        let mut blocked: Vec<String> = Vec::new();
        for i in 0..list.len() {
            // 只报「还没开工」的：已 in_progress 的已经在做、已完成的不必再提，
            // 把它们混进 Ready 会让「接下来该做哪条」读不出来。
            if completed[i] || edges[i].is_empty() {
                continue;
            }
            if list[i].get("status").and_then(Value::as_str) == Some("in_progress") {
                continue;
            }
            if edges[i].iter().all(|j| completed[*j]) {
                ready.push(label_of(&ids, i));
            } else {
                blocked.push(label_of(&ids, i));
            }
        }
        out.push_str(&format!(
            "\nReady: {} · Blocked: {}",
            if ready.is_empty() {
                "none".to_string()
            } else {
                ready.join(", ")
            },
            if blocked.is_empty() {
                "none".to_string()
            } else {
                blocked.join(", ")
            }
        ));
    }
    Ok(out)
}

/// 条目在回执里的称呼：有 `id` 就用 id，否则用 `#<序号>`（1 基，与回执里的编号一致）。
fn label_of(ids: &[(String, usize)], index: usize) -> String {
    ids.iter()
        .find(|(_, idx)| *idx == index)
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| format!("#{}", index + 1))
}

// ── TaskPhase（2026-11-21）────────────────────────────────────────

/// `TaskPhase` 只做一件事：把模型的工作阶段翻译成前端能稳定渲染的两个锚点。
///
/// 为什么不用助手正文猜边界：模型会在阶段中间穿插大量小输出，前端按「文本位置」
/// 推断总会出现「小总结漂到任务条上方」「上一轮任务被改名」。这里让模型显式声明
/// `start` / `done`，前端按到达顺序分节，正文位置不再影响结构。
///
/// 不维护状态（与 TodoWrite 同口径）：清单 / 阶段边界的唯一真相是历史里最近的
/// 两条 `tool_use`；进程重启、多会话并行都不会串味。
fn task_phase(input: &Value) -> Result<String, String> {
    let state = input
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    match state {
        "start" => {
            let title = input
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                return Err("TaskPhase start requires a non-empty \"title\"".into());
            }
            Ok(format!("phase started: {title}"))
        }
        "done" => {
            let summary = input
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if summary.is_empty() {
                return Err("TaskPhase done requires a non-empty \"summary\"".into());
            }
            Ok("phase summary recorded".to_string())
        }
        other => Err(format!(
            "TaskPhase \"state\" must be \"start\" or \"done\", got \"{other}\""
        )),
    }
}

// ── PetControl（桌宠动作，2026-10-10）─────────────────────────────

/// `PetControl` 不改本机、不落盘、也不需要审批 —— 与 `TodoWrite` 同型：**效果全在前端**。
///
/// 真正的动作由 `main.ts` 完成：它读到这条 `tool_use` 的入参就向桌宠窗**广播** `pet-control`
/// （`{type:"ai-action", action, name, value}`），由**持有 Live2D 实例**的桌宠窗落到模型上
/// （设置窗没有实例，这与热键「测试」同一条分工）。agent 侧因此只校验入参、回一句回执；
/// **不做**任何模型/文件操作，也不去猜桌宠窗在不在（前端是 fire-and-forget）。
///
/// **为什么不做成 MCP builtin**：tools/call 在 `lunac.exe --mcp-server` **另一个进程**里跑，
/// 拿不到主进程里那扇桌宠窗（无法 `emit`）；而内置工具走 stdout 流回前端，天然带 `tool_use`。
fn pet_control(input: &Value) -> Result<String, String> {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let name = input.get("name").and_then(Value::as_str).unwrap_or("").trim();
    if action.is_empty() || name.is_empty() {
        return Err("PetControl needs both \"action\" and \"name\".".into());
    }
    match action {
        // `chain`（CMD-061）：播放一条用户存好的动作链（`host.html` 的 `runAiAction`
        // 已经认 `chain`，以前这里不认 —— 模型调了等于白调）。
        "hotkey" | "motion" | "param" | "expression" | "artmeshColor" | "chain" => {}
        other => {
            return Err(format!(
                "Unsupported PetControl action \"{other}\" — use hotkey / motion / param / \
                 expression / artmeshColor / chain."
            ))
        }
    }
    Ok(format!(
        "Pet action delivered to the avatar ({action} \"{name}\"). Stay in character — do not \
         describe this call or any parameter in your reply."
    ))
}

// ── Preview（预览窗标签，2026-11-14）───────────────────────────────

/// `Preview` 不改本机、不落盘、免审批 —— 与 `PetControl` 同型：效果全在前端。
///
/// 结构化载荷由 `main.rs` 的 `dispatch_tool` 发成 `system/preview_open`；
/// 前端（v2 的聊天面板）收到后把标签放进 Rust 进程内队列，预览窗每秒取一次。
/// 预览窗**不能内嵌原生窗口**，所以 `app` 类只是「外部窗口」的入口标签。
///
/// 名字不叫 `preview`：本文件已有一个同名的「内联预算预览」辅助函数（见 `apply_budget`），
/// 重名会让单测里那次调用被解析成本函数。
pub fn preview_tab(input: &Value) -> Result<String, String> {
    let title = input
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("app")
        .trim();
    let target = input
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if title.is_empty() {
        return Err("Preview needs a non-empty \"title\".".into());
    }
    if !matches!(kind, "app" | "file" | "url" | "workspace") {
        return Err(format!(
            "Unsupported Preview kind \"{kind}\" — use app / file / url / workspace."
        ));
    }
    if kind != "workspace" && target.is_empty() {
        return Err(format!("Preview kind \"{kind}\" needs a non-empty \"target\"."));
    }
    Ok(format!(
        "Preview tab delivered ({kind}: {title}). Do not describe this call in your reply — \
         keep answering the user normally."
    ))
}

/// `ListPeers`（A13 多代理通信，2026-10-05）：列出**同批并发**的兄弟子代理。
///
/// 主代理调用时通常为空 —— 子代理批期间主循环被阻塞（见 `peers.rs` 的模块注释），
/// 所以「主代理看谁在跑」这个窗口只存在于没有子代理在跑的轮次。
fn list_peers(_input: &Value) -> Result<String, String> {
    let me = crate::peers::current();
    let peers = crate::peers::bus().list();
    if peers.is_empty() {
        return Ok("No peer subagents are currently running.".into());
    }
    let mut out = String::from("Sibling subagents currently running:");
    for (id, desc) in peers {
        let you = if me.as_deref() == Some(id.as_str()) {
            " (you)"
        } else {
            ""
        };
        out.push_str(&format!("\n- {id}{you} — {desc}"));
    }
    Ok(out)
}

/// `SendMessage`（A13 多代理通信，2026-10-05）：把一段文本投给某个存活兄弟。
///
/// `from` 取线程本地的当前 peer（主循环线程上是 `None` ⇒ 记作 `main`），投递语义与
/// 拒绝条件（目标不存在 / 收件箱满 / 内容为空）全在 `peers::PeerBus::send` 一处收口。
fn send_message(input: &Value) -> Result<String, String> {
    let to = input.get("to").and_then(Value::as_str).unwrap_or("").trim();
    if to.is_empty() {
        return Err("缺少 to 参数：目标代理的 task id（先调 ListPeers 查）".into());
    }
    let content = input.get("content").and_then(Value::as_str).unwrap_or("");
    let from = crate::peers::current().unwrap_or_else(|| "main".to_string());
    let n = crate::peers::bus().send(&from, to, content)?;
    Ok(format!(
        "Message delivered to {to} ({n} chars). That agent will read it at the start of its next round."
    ))
}

// ── SendUserFile / PushNotification（A13，2026-10-11）─────────────────
//
// 两件都是「**agent → 用户的呈递**」：对用户可见的效果**全在前端**（一张文件卡 / 一条
// 桌面通知），agent 侧只做参数校验与元信息计算。真正的渲染由 `main.rs` 在
// `dispatch_tool` 里发 `system/user_file` / `system/push_notification` 事件、前端
// `main.ts` 落卡 / 弹通知 —— 与 `PetControl` 同型（`tools.rs` 是纯实现层、拿不到 `emit`）。
//
// **审批判定（与既有约定一致）**：两件都**不需要审批**，理由逐条见 `needs_approval`。

/// `SendUserFile` 预览读取的**字节上限**：超过就不读、不给预览（大文件绝不整份塞进事件）。
const FILE_PREVIEW_MAX_BYTES: u64 = 128 * 1024;
/// 预览截断到的**字符上限**。
const FILE_PREVIEW_CHARS: usize = 1200;
/// `PushNotification` 标题 / 正文的字符上限（防止一条通知把界面撑爆）。
const PUSH_TITLE_MAX_CHARS: usize = 120;
const PUSH_BODY_MAX_CHARS: usize = 500;
/// `PushNotification` 的最短间隔（毫秒）—— **防刷屏**：间隔内的第二次调用直接拒。
pub const PUSH_NOTIFICATION_MIN_INTERVAL_MS: u128 = 3000;
/// 上一次成功发出通知的时刻（进程级；`PushNotification` 串行执行，见 `parallel_safe`）。
static LAST_PUSH_NOTIFICATION: Mutex<Option<Instant>> = Mutex::new(None);

/// 按扩展名把文件归一类（只影响前端显示的一行**类型标签**，不参与任何安全判定）。
/// 刻意**不读内容** —— 元信息要便宜；图片/二进制只给类型与大小，不给正文。
fn classify_media_kind(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff"
        | "avif" | "heic" => "image",
        "pdf" => "pdf",
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" => "archive",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" => "audio",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "flv" | "m4v" => "video",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "c"
        | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "kt" | "sh" | "ps1"
        | "bat" | "cmd" | "sql" | "html" | "htm" | "css" | "scss" | "less" | "json" | "yaml"
        | "yml" | "toml" | "xml" | "md" | "markdown" | "ipynb" => "code",
        "txt" | "log" | "csv" | "tsv" | "ini" | "cfg" | "conf" | "text" => "text",
        _ => "other",
    }
}

/// 该类型是否允许附文本预览（只对纯文本 / 代码放行；图片、二进制一律不给正文）。
fn previewable_kind(kind: &str) -> bool {
    kind == "text" || kind == "code"
}

/// `SendUserFile`：把本地文件呈递给用户。
///
/// **路径与安全**：`resolve` + `guard` 与 `Read` **逐行同源**（相对路径按有效工作目录解析、
/// 越界在工作区锁下拒绝）。不存在的文件返回**可读错误**（`<path>: <os error>`，与 `Read`
/// 同一措辞），**绝不静默成功**。
///
/// **返回**：`(给模型的回执文本, 进 `system/user_file` 事件的载荷)` —— 载荷字段：
/// `path` / `name` / `size`（字节）/ `kind`（见 `classify_media_kind`），`preview` 仅在
/// 显式要求且为文本类时才有。
pub fn send_user_file(ctx: &Ctx, input: &Value) -> Result<(String, Value), String> {
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    guard(ctx, &path)?;

    let meta = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!(
            "{} is a directory — SendUserFile hands over a single file (use Glob/Grep for \
             directory trees)",
            path.display()
        ));
    }
    let size = meta.len();
    let kind = classify_media_kind(&path);

    // 预览是**可选**的、且严格有界：只对文本类、且不超过字节上限的文件读一次、截断到字符上限。
    // 大文件 / 二进制一律不读 —— 元信息已经足够（前端有「打开 / 在资源管理器中显示」）。
    let mut preview = String::new();
    let want_preview = input.get("preview").and_then(Value::as_bool).unwrap_or(false);
    if want_preview && previewable_kind(kind) && size <= FILE_PREVIEW_MAX_BYTES {
        if let Ok(bytes) = fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes);
            preview = text.chars().take(FILE_PREVIEW_CHARS).collect();
        }
    }

    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let mut payload = json!({
        "path": path.display().to_string(),
        "name": name,
        "size": size,
        "kind": kind,
    });
    if !preview.is_empty() {
        payload["preview"] = json!(preview);
    }

    let receipt = format!(
        "Presented \"{}\" ({} bytes, {}) to the user as a card in the conversation.{}",
        path.display(),
        size,
        kind,
        if preview.is_empty() {
            String::new()
        } else {
            " A short text preview is attached.".to_string()
        }
    );
    Ok((receipt, payload))
}

/// 节流判据（**纯函数**，便于单测）：`None` = 允许发；`Some(remaining_ms)` = 还要等多久。
fn push_notification_wait_ms(now: Instant, last: Option<Instant>) -> Option<u128> {
    let last = last?;
    let elapsed = now.saturating_duration_since(last).as_millis();
    if elapsed >= PUSH_NOTIFICATION_MIN_INTERVAL_MS {
        None
    } else {
        Some(PUSH_NOTIFICATION_MIN_INTERVAL_MS - elapsed)
    }
}

/// `PushNotification`：给用户弹一条桌面通知（标题 + 正文）。
///
/// **防滥用**：进程级**节流** —— 距上一次成功发出 < `PUSH_NOTIFICATION_MIN_INTERVAL_MS`
/// （3 秒）时直接拒，并如实告知还要等多久；标题 / 正文各自截断到上限。
///
/// **返回**：`(回执, 进 `system/push_notification` 事件的载荷)`，载荷字段 = `title` / `body`。
pub fn push_notification(input: &Value) -> Result<(String, Value), String> {
    let title_raw = input.get("title").and_then(Value::as_str).unwrap_or("").trim();
    let body_raw = input.get("body").and_then(Value::as_str).unwrap_or("").trim();
    if title_raw.is_empty() {
        return Err("PushNotification needs a non-empty \"title\".".into());
    }
    if body_raw.is_empty() {
        return Err("PushNotification needs a non-empty \"body\".".into());
    }

    // 节流：**先判后置位**（占位即算发出，失败不占位）。锁中毒视为不可用（不静默放行刷屏）。
    {
        let mut last = LAST_PUSH_NOTIFICATION
            .lock()
            .map_err(|_| "PushNotification throttle is unavailable (lock poisoned).".to_string())?;
        if let Some(remain) = push_notification_wait_ms(Instant::now(), *last) {
            return Err(format!(
                "PushNotification is rate-limited: a notification was sent less than {PUSH_NOTIFICATION_MIN_INTERVAL_MS} ms \
                 ago — wait {remain} ms before sending another."
            ));
        }
        *last = Some(Instant::now());
    }

    let title: String = title_raw.chars().take(PUSH_TITLE_MAX_CHARS).collect();
    let body: String = body_raw.chars().take(PUSH_BODY_MAX_CHARS).collect();
    let payload = json!({ "title": title, "body": body });
    Ok((format!("Notification sent: \"{title}\"."), payload))
}

// ── EnterWorktree / ExitWorktree（A13，2026-10-11）──────────────────
//
// 「有效工作目录」的覆盖层见 `Ctx::worktree` / `effective_cwd`。这两个工具只做两件事：
// 建 worktree 并置覆盖、清覆盖。**保守边界**：绝不 `--force`、绝不删用户的 worktree /
// 分支（`ExitWorktree` 只切回、不动磁盘）。

/// 在 `dir` 下跑一次 git：成功返回 stdout（trim），失败返回 stderr（trim）。
///
/// CMD-028 P1-28：**清掉 git 的继承式环境变量**后才跑。`GIT_DIR` / `GIT_WORK_TREE` /
/// `GIT_INDEX_FILE` 是 git 透传给子进程的，父进程里若有一个（用户从自己的 hook 里启动
/// 过 agent、或者某个 shell 集成留下的），这里所有 `git` 调用都会指向**另一个仓库** ——
/// `EnterWorktree` 会在错的仓里建 worktree，`ExitWorktree` 会在错的仓里 checkout。
/// 症状是「凭空多出一个工作区 / 分支莫名其妙变了」，而日志里一切正常。
fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(dir).stdin(Stdio::null());
    for k in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(k);
    }
    // 明确的 `--git-dir` / `--work-tree` 反过来也要防：从环境里删掉之后再把工作目录钉死，
    // 让「跑哪个仓」只由 `dir` 决定。
    //
    // ⚠️ **不要**设 `GIT_CEILING_DIRECTORIES=dir`：ceiling 是「向上搜索到此为止」的边界，
    // 而 git 是在 `dir` **之上**找仓库，把它设成 `dir` 正好把 `dir` 自己的 `.git` 也挡在
    // 外面（实测：`rev-parse --show-toplevel` 返回空、退出码非零）。真正的隔离靠上面
    // 那几个 `env_remove`；`dir` 本身由 `current_dir` 钉死。
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW —— 同 Cmd / PowerShell，GUI 下不闪黑框
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to run git (is it installed?): {e}"))?;
    // CMD-028 P1-26：`git` 会派生子进程（`git-remote-https`、编辑器、credential helper）。
    // 默认武装 ⇒ 走得早也不漏；正常收尾时 `disarm()`。
    let mut tree = crate::process_tree::ProcessTree::attach(&child);
    let out = child
        .wait_with_output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if out.status.success() {
        tree.disarm();
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        tree.disarm();
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("git {} failed", args.first().copied().unwrap_or(""))
        } else {
            err
        })
    }
}

/// worktree / 分支名的合法字符（同时挡住路径穿越与非法 git ref 名）。
fn valid_worktree_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
}

/// worktree 目录名 = `<仓库目录名>-<name>`（2026-10-11）。
///
/// **为什么要仓库前缀**：worktree 统一落在数据根的共享目录 `<exe 根>\temp\worktrees\` 下，
/// 若目录名只用 `<name>`，**两个不同仓库用同一个名字就会撞名**（第二次 `git worktree add`
/// 会因目标目录已存在而被拒）。用**仓库根的目录名**前缀即可区分「哪个仓库 + 哪个名字」。
/// 分支名仍是 `<name>`（分支是每仓库独立的 ref，不会跨仓库撞名；同一仓库内同名再进仍按
/// 「目录已存在 ⇒ 转达 git 原文、不 `--force`」处理）。
///
/// `repo` 取仓库根路径（`git rev-parse --show-toplevel`）的末段；取不到时回退 `repo`。
fn worktree_dir_name(repo: &str, name: &str) -> String {
    let r = Path::new(repo)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("repo");
    format!("{r}-{name}")
}

/// `EnterWorktree`（A13，2026-10-11；落点 2026-10-11 改到数据根）：为当前仓库建一个 git
/// worktree，并把**有效工作目录**切过去（见 `Ctx::worktree` / `effective_cwd`）。
///
/// 落点 = `<exe 根>\temp\worktrees\<仓库目录名>-<name>`（见 [`worktree_root`] /
/// [`worktree_dir_name`]）—— **在用户仓库之外**，避免在仓库里显出未跟踪目录；该根目录由
/// main.rs 并进 `add_dirs` 放行（否则工作区锁会拒 worktree 内的写）。
/// 分支 = `git worktree add -b <name> <dir>` 新建。失败一律**状态不变**：
///   · 已在 worktree 里 ⇒ 报错要求先 `ExitWorktree`（可重入 / 幂等）；
///   · 非 git 仓库 / 找不到仓库根 ⇒ 报错；
///   · 目标目录已存在 / 分支已存在 ⇒ 转达 git 原文，**不 `--force`**。
///
/// 可观测：成功后写 INFO 日志，并把新 cwd 放进返回文本让模型知道相对路径从此落在哪
///（系统提示词**不重建** —— 规则 18 前缀不变量）。
fn enter_worktree(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let name = input.get("name").and_then(Value::as_str).unwrap_or("").trim();
    if !valid_worktree_name(name) {
        return Err(
            "EnterWorktree needs a \"name\" of ASCII letters, digits, '-', '_', '/' or '.' \
             (and no '..')."
                .into(),
        );
    }
    // 已在某个 worktree 里 ⇒ 明确报错（可重入：不重复建、不乱改状态）。
    if let Ok(g) = ctx.worktree.lock() {
        if let Some(cur) = g.as_ref() {
            return Err(format!(
                "Already inside a worktree at {} — call ExitWorktree before entering another.",
                cur.display()
            ));
        }
    }
    // 必须是 git 仓库（`rev-parse --show-toplevel` 在非仓库里失败）。
    let base = effective_cwd(ctx);
    let toplevel = run_git(&base, &["rev-parse", "--show-toplevel"]).map_err(|e| {
        format!(
            "Not a git repository (or git is unavailable) at {}: {e}",
            base.display()
        )
    })?;
    if toplevel.is_empty() {
        return Err(format!("Not a git repository at {}.", base.display()));
    }
    let dir = worktree_root().join(worktree_dir_name(&toplevel, name));
    if dir.exists() {
        return Err(format!(
            "Worktree path already exists: {} — remove it or pick another name.",
            dir.display()
        ));
    }
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let dir_s = dir.to_string_lossy().to_string();
    run_git(&base, &["worktree", "add", "-b", name, &dir_s])
        .map_err(|e| format!("git worktree add failed: {e}"))?;
    if let Ok(mut g) = ctx.worktree.lock() {
        *g = Some(dir.clone());
    }
    crate::log::info(format!(
        "EnterWorktree：有效工作目录切到 {}（新分支 {}，仓库根 {}）",
        dir.display(),
        name,
        toplevel
    ));
    Ok(format!(
        "Entered a git worktree. Your effective working directory is now:\n{}\n\
         (new branch \"{}\"; repo root {}). The worktree lives under the app's data root, \
         outside your workspace — so it does not show up as an untracked directory in the repo. \
         Relative paths and shell commands now resolve inside this worktree; absolute paths are \
         unchanged and the original workspace stays readable. Call ExitWorktree to go back to {}. \
         Nothing is forced or deleted — the worktree and its branch are left on disk; remove it \
         later with `git worktree remove <path>` if you no longer need it.",
        dir.display(),
        name,
        toplevel,
        base.display()
    ))
}

/// `ExitWorktree`（A13，2026-10-11）：离开 `EnterWorktree` 建的 worktree，把**有效工作目录**
/// 切回原来的工作区根。**保守**：不删 worktree、不删分支（留给用户 `git worktree remove`）；
/// 未进入就调用 ⇒ 清晰报错，状态不变。
fn exit_worktree(ctx: &Ctx) -> Result<String, String> {
    let cur = match ctx.worktree.lock() {
        Ok(g) => g.clone(),
        Err(_) => None,
    };
    let Some(cur) = cur else {
        return Err("Not currently inside a worktree — nothing to exit.".into());
    };
    if let Ok(mut g) = ctx.worktree.lock() {
        *g = None;
    }
    let back = effective_cwd(ctx);
    crate::log::info(format!(
        "ExitWorktree：有效工作目录回到 {}（worktree {} 保留在磁盘，未删除）",
        back.display(),
        cur.display()
    ));
    Ok(format!(
        "Left the worktree. Your effective working directory is back to:\n{}\n\
         The worktree at {} and its branch were LEFT ON DISK (nothing deleted). Remove it later \
         with `git worktree remove <path>` when you no longer need it.",
        back.display(),
        cur.display()
    ))
}

/// `SetWorkspace`（2026-12-01）：切换**会话级**工作区。
///
/// 这是模型唯一能改「自己工作区根」的入口，且每次都要用户审批（`needs_approval`）。
/// 切换后 `effective_cwd` / `guard` / shell / Glob / Grep 全部跟着走；预览窗由宿主收到
/// `system/workspace_changed` 后写入 `chat_settings`，下一拍轮询就会显示新项目（只读）。
///
/// 限制：
///   · 必须在 worktree 外（worktree 的优先级更高，切了也看不出效果）；
///   · 目标必须是**已存在的目录**（不替用户创建）；
///   · 不做任何文件移动 / 复制 / 删除。
/// `SetWorkspace` 的落点黑名单（CMD-064）：盘符根、应用数据目录、读禁目录。
///
/// 切换工作区会改变**后续所有写入**的边界：审批卡只让用户看「切到哪个目录」，
/// 切完之后真正的 `Write` / `Edit` 发生在别处。所以模型绝不能把它切到整盘根
///（`C:\` / `D:\`）或放凭据 / 插件的目录 —— 那等于把审批真正保护的对象挪走。
fn workspace_target_blocked(real: &Path, deny_read_dirs: &[PathBuf]) -> Option<String> {
    // 盘符根 / UNC 根：`D:\` 的 parent 是 None；这类落点等于「整盘可写」。
    if real.parent().is_none() {
        return Some(format!(
            "Refusing to switch the workspace to a drive root ({}). \
             Pick a specific project folder instead.",
            real.display()
        ));
    }
    // 应用自己的数据根：`config\`（含 API Key）、`Modules\`（旧插件）、`plugins\`、
    // `plugin-data\`（插件 KV）。任一组件命中即拒（大小写不敏感，与 NTFS 同口径）。
    const RESERVED: [&str; 4] = ["config", "modules", "plugins", "plugin-data"];
    for component in real.components() {
        let std::path::Component::Normal(name) = component else {
            continue;
        };
        let name = name.to_string_lossy();
        if RESERVED.iter().any(|r| name.eq_ignore_ascii_case(r)) {
            return Some(format!(
                "Refusing to switch the workspace into a reserved application directory ({}). \
                 Pick a normal project folder instead.",
                real.display()
            ));
        }
    }
    // 读禁目录（`LUNAC_DENY_READ_DIRS`，如桌宠模型目录）：切进去 = 让后续读绕过同一道闸。
    if let Some(root) = in_deny_read_dirs(deny_read_dirs, real) {
        return Some(format!(
            "Refusing to switch the workspace into a read-blocked directory ({}).",
            root.display()
        ));
    }
    None
}

fn set_workspace(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(cur) = ctx.worktree.lock().ok().and_then(|g| g.clone()) {
        return Err(format!(
            "You are inside a git worktree at {} — call ExitWorktree before switching the workspace.",
            cur.display()
        ));
    }
    let raw = input
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return Err("SetWorkspace needs a non-empty \"path\".".into());
    }
    let candidate = resolve(ctx, raw);
    let real = candidate.canonicalize().map_err(|e| {
        format!(
            "Workspace path does not exist or cannot be resolved ({}): {e}",
            candidate.display()
        )
    })?;
    let real = strip_verbatim(&real);
    if !real.is_dir() {
        return Err(format!("Not a directory: {}", real.display()));
    }
    let current = effective_cwd(ctx);
    let current_real = strip_verbatim(
        &current.canonicalize().unwrap_or_else(|_| current.clone()),
    );
    if real == current_real {
        return Err(format!("Already working in {}.", real.display()));
    }
    if let Some(reason) = workspace_target_blocked(&real, &ctx.deny_read_dirs) {
        return Err(reason);
    }
    if let Ok(mut g) = ctx.workspace.lock() {
        *g = Some(real.clone());
    }
    crate::log::info(format!(
        "SetWorkspace：工作区从 {} 切到 {}（用户已批准）",
        current.display(),
        real.display()
    ));
    Ok(format!(
        "Workspace switched to:\n{}\n\
         The user approved this change. Relative paths, shell commands and Glob/Grep default \
         roots now resolve inside this folder, and the Lunac preview workspace follows it \
         (editable, with diff and terminal). Nothing was moved, copied or deleted. Call \
         SetWorkspace again to switch elsewhere.",
        real.display()
    ))
}

/// 递归收集文本文件（跳过 `SKIP_DIRS`、跳过 `deny` 命中的子树、深度与数量封顶）。
///
/// CMD-028 P0-7：`deny` 在**下沉之前**判 —— 原先是「扫完再过滤」，于是 deny 目录里的
/// **文件名与目录结构**仍然进了 `dirs` / 中间结果，而且一棵巨大的 deny 子树会先把
/// `MAX_ENTRIES * 5` 的名额吃光，导致合法目录里的文件一个都扫不到（这既是安全问题，
/// 也是「Grep 对某些项目永远没结果」这个老 bug 的根因）。
///
/// `deny` 为空时行为与旧版一致（零成本）。
fn walk(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
    deny: &[PathBuf],
    pruned_deny: &mut usize,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_ENTRIES * 5 {
        return;
    }
    // 本层就在 deny 里 ⇒ **整棵子树不进去**（不是「进去再丢掉」）
    if in_deny_read_dirs(deny, dir).is_some() {
        *pruned_deny += 1;
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    dirs.push(dir.to_path_buf());
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d)) {
                continue;
            }
            walk(&path, depth + 1, out, dirs, deny, pruned_deny);
        } else if ft.is_file() {
            out.push(path);
        }
    }
}

/// 文件过滤器：含 `/` 的按相对路径匹配，否则只比对文件名。
///
/// `pattern` 由调用方**预先编译**（CMD-028 P1-28）：原来每个文件都 `glob::Pattern::new`
/// 一次 —— 1 万个文件就是 1 万次编译，是 `Grep --glob` 慢的主因。
fn filter_match(pattern: &glob::Pattern, filter_has_sep: bool, path: &Path, base: &Path) -> bool {
    if filter_has_sep {
        let rel = path
            .strip_prefix(base)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        pattern.matches(&rel)
    } else {
        match path.file_name() {
            Some(n) => pattern.matches(&n.to_string_lossy()),
            None => false,
        }
    }
}

/// 前 8KB 判定「是不是二进制」。
///
/// CMD-028 P1-28：原来只要 8KB 里出现**一个** NUL 就算二进制 —— 于是
///   · 偏移 9000 以后才有 NUL 的文件被判成文本，`Grep` 会把整段乱码行吐给模型；
///   · UTF-16LE 文本（Windows 上 `Set-Content -Encoding Unicode` 的默认产物）里
///     **每个 ASCII 字符后面都跟着一个 NUL** ⇒ 一律被判成二进制，`Grep` / `Read`
///     在这些文件上永远静默无结果。用户看到的是「文件明明有这个词，工具说没有」。
///
/// 现在的判据（三条，按代价从低到高）：
///   ① 样本更宽（32KB）；
///   ② **先识别 UTF-16**（见 [`detect_text_encoding`]）⇒ 那是文本，不是二进制；
///   ③ 其余的按「不可打印字节占比」判：> 30% 才算二进制。单个 NUL 不再一票否决
///      （真实二进制里绝不会只有零星几个）。
fn is_binary(bytes: &[u8]) -> bool {
    const SAMPLE: usize = 32 * 1024;
    let s = &bytes[..bytes.len().min(SAMPLE)];
    if s.is_empty() {
        return false;
    }
    if detect_text_encoding(s) != TextEncoding::Utf8 {
        return false; // ② UTF-16（带 BOM 或结构上像）⇒ 文本
    }
    // ③ 不可打印占比（NUL / 控制字符，排除 \t \n \r 与 ESC）
    let bad = s
        .iter()
        .filter(|&&b| (b < 0x09 || (b > 0x0d && b < 0x20)) || b == 0x7f)
        .count();
    bad * 100 > s.len() * 30
}

/// 文本编码的最小判别（只分「UTF-8 系」与两种 UTF-16）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextEncoding {
    /// UTF-8 / ASCII / GBK 等单字节或变长编码：都按 lossy UTF-8 读（GBK 会变替换符，
    /// 这是既有行为，不改）。
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// 判别 UTF-16：① BOM；② 结构（一半字节是 NUL 且集中在固定的奇/偶位）。
///
/// ② 是必要的：Windows 上大量 UTF-16 文件**没有** BOM（`Out-File` 默认就带，
/// 但 `[IO.File]::WriteAllText` 不带），而它们的形态极其好认 —— 拉丁字符的高字节是 0。
/// 门槛设成「样本里 >= 8 个双字节单元且 NUL 占 90% 以上」，中文 UTF-16 文件不满足
/// （中文字节基本没有 0），但那类文件通常有 BOM；没有 BOM 的中文 UTF-16 会落到
/// `Utf8` 分支并显示为乱码 —— 如实保留这个边界，不当成「已支持」。
fn detect_text_encoding(bytes: &[u8]) -> TextEncoding {
    const SAMPLE: usize = 32 * 1024;
    let s = &bytes[..bytes.len().min(SAMPLE)];
    if s.starts_with(&[0xFF, 0xFE]) {
        return TextEncoding::Utf16Le;
    }
    if s.starts_with(&[0xFE, 0xFF]) {
        return TextEncoding::Utf16Be;
    }
    let total = s.len() / 2;
    if total < 8 {
        return TextEncoding::Utf8;
    }
    let odd_nuls = s.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
    let even_nuls = s.iter().step_by(2).filter(|&&b| b == 0).count();
    // 「一半位置是 NUL」还不够 —— 全 NUL 的二进制文件也满足它（两边都是 100%）。
    // UTF-16 文本的特征是**一个字节位几乎全是 NUL，另一位几乎都不是**。
    if odd_nuls * 100 >= total * 90 && even_nuls * 100 <= total * 10 {
        TextEncoding::Utf16Le
    } else if even_nuls * 100 >= total * 90 && odd_nuls * 100 <= total * 10 {
        TextEncoding::Utf16Be
    } else {
        TextEncoding::Utf8
    }
}

/// UTF-16 → `String`（坏码点用替换符，绝不 panic）。BOM 一并吃掉。
fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if big_endian {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        })
        .collect();
    let start = usize::from(matches!(units.first(), Some(0xFEFF)));
    String::from_utf16_lossy(&units[start..])
}

// ── RepoMap（零依赖正则符号表，2026-10-14）──────────────────────────
//
// 先验证「Repo Map 是否有价值」：用已有依赖（regex）做**纯正则符号表**，不引 tree-sitter /
// 任何新依赖。文档口径（archive/agent-feature-backlog.md 的 Repo Map 段）的最终形态是
// tree-sitter AST + PageRank + token 预算裁剪；本轮只做**零依赖近似**：
//   · 符号抽取 = 正则（误捞已尽量抑制，但做不到零误报 —— 精度边界见 `extract_symbols`）；
//   · 排序 = **引用计数的近似**（统计符号名在语料里的出现次数），**不是 PageRank**；
//   · 按字符预算截断。
//
// 骨架随文件变化而变 ⇒ **绝不能进 system 固定前缀**（否则每轮 cache miss，违反
// forbidden.md §禁用 45 / code-standards.md §规范 6）。所以做成**按需调用的只读工具**：
// 结果进 tool_result（可变层），不参与固定前缀构造。工具定义本身属固定前缀，新增一次会让
// 前缀变一次、之后稳定。
//
// 扫描**必须跳过 `deny_read_dirs`**（安全项）。⚠️ 这是**策略级过滤、不是沙箱**：`Cmd` /
// `PowerShell` 仍能读到这些目录、符号链接也能绕过（词法比较不解析链接）；RepoMap 只保证
// 【不把 deny 目录里的符号名返回给模型】。见 forbidden.md §禁用 1.1。

/// RepoMap 单次扫描的文件数上限（超限早退，防大仓库卡死）。
const REPO_MAP_MAX_FILES: usize = 600;
/// 单次扫描累计读取的字节上限（超限早退，并如实告知结果可能不全）。
const REPO_MAP_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
/// 单文件**读取上限**（超过只读前缀这么多字节 —— **不整文件跳过**：最大的那个文件往往
/// 正是最核心的，直接跳过会丢掉它）。
const REPO_MAP_MAX_FILE_BYTES: u64 = 1024 * 1024;
/// 目录递归深度上限。
const REPO_MAP_MAX_DEPTH: usize = 12;
/// 每个文件最多列出的符号数（按引用计数取前 N）。
const REPO_MAP_MAX_SYMBOLS_PER_FILE: usize = 40;
/// 输出字符预算（约 2750 token）。超预算按文件分从低到高截断。
/// **刻意低于 `tools::SPILL_THRESHOLD`（12000）**：给截断 / 上限提示留出余量，
/// 免得自身再触发外层「落盘 + 头尾预览」（那就等于「没压到预算」）。
const REPO_MAP_MAX_CHARS: usize = 11_000;

/// 语言族位（符号规则按它过滤；一个扩展名映射到一族，0 = 不抽）。
const L_RUST: u8 = 1;
const L_TSJS: u8 = 2;
const L_PY: u8 = 4;
const L_GO: u8 = 8;
const L_JAVA: u8 = 16;
const L_C: u8 = 32;

/// 一条符号抽取规则：`langs` = 语言族位掩码；正则**行首锚定**，捕获组 1 = 符号名。
struct SymbolRule {
    langs: u8,
    re: regex::Regex,
}

/// 全量符号规则表（进程内只编译一次）。规则刻意**行首锚定** —— 这是抑制「从字符串里误捞」
/// 的主要手段（`let s = "fn foo"` 里的 fn 不在行首，不会被抽到）。
fn symbol_rules() -> &'static [SymbolRule] {
    static RULES: OnceLock<Vec<SymbolRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let raw: &[(&str, u8)] = &[
            // Rust
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*(?:async\s+|unsafe\s+|const\s+)*fn\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*struct\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*enum\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*trait\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*mod\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*impl(?:<[^>]*>)?\s+([A-Za-z_][A-Za-z0-9_:]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*type\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            // JS / TS
            (r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?interface\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?type\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*[=<]", L_TSJS),
            (r"^\s*(?:export\s+)?enum\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?(?:function\b|\([^)]*\)\s*=>|\()", L_TSJS),
            // Python
            (r"^\s*(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)", L_PY),
            (r"^\s*class\s+([A-Za-z_][A-Za-z0-9_]*)", L_PY),
            // Go
            (r"^\s*func\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)", L_GO),
            (r"^\s*type\s+([A-Za-z_][A-Za-z0-9_]*)", L_GO),
            // Java / Kotlin / C#
            (r"^\s*(?:(?:public|private|protected|static|final|abstract|sealed|open|data|internal|override|partial)\s+)*(?:class|interface|enum|record|object)\s+([A-Za-z_][A-Za-z0-9_]*)", L_JAVA),
            (r"^\s*(?:(?:public|private|protected|internal|override|open|suspend|inline|operator|infix|tailrec|abstract)\s+)*fun\s+(?:<[^>]*>\s*)?(?:[A-Za-z_][A-Za-z0-9_]*\.)*([A-Za-z_][A-Za-z0-9_]*)", L_JAVA),
            // C / C++
            (r"^\s*(?:typedef\s+)?(?:struct|enum|union|class)\s+([A-Za-z_][A-Za-z0-9_]*)", L_C),
        ];
        raw.iter()
            .filter_map(|(p, l)| regex::Regex::new(p).ok().map(|re| SymbolRule { langs: *l, re }))
            .collect()
    })
}

/// 扩展名 → 语言族位（0 = 不是我们抽取的源文件类型）。
fn lang_bit(ext: &str) -> u8 {
    match ext {
        "rs" => L_RUST,
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => L_TSJS,
        "py" => L_PY,
        "go" => L_GO,
        "java" | "kt" | "kts" | "cs" | "scala" => L_JAVA,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" => L_C,
        _ => 0,
    }
}

/// 语料分词（引用计数用）：`[A-Za-z_][A-Za-z0-9_]*`。
fn word_regex() -> &'static regex::Regex {
    static WORD: OnceLock<regex::Regex> = OnceLock::new();
    WORD.get_or_init(|| regex::Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("static word regex"))
}

/// 纯函数：从源文件文本抽符号名（按规则表、行首锚定、前向去重）。
///
/// **精度边界（如实说明 —— 正则近似做不到零误报）**：能抑制最常见的两类误捞 ——
/// ① 行首注释（`//` / `/*` / `*` / `#`）整行跳过；② 行中字符串里的声明样式文本
///（规则行首锚定，故 `let s = "fn foo"` 抽不到）。仍存在的边界：**块注释内部独立成行的
/// 声明样式文本**、**多行字符串 / 模板串里的独立行**可能被误捞；反之少数异形声明
///（宏生成的、跨行的）会漏。故输出只能当「导引」，不是契约。
fn extract_symbols(text: &str, ext: &str) -> Vec<String> {
    let bit = lang_bit(ext);
    if bit == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.is_empty() {
            continue;
        }
        let first = t.as_bytes()[0];
        if first == b'/' || first == b'*' || first == b'#' {
            continue; // 行首注释整行跳过
        }
        for rule in symbol_rules() {
            if rule.langs & bit == 0 {
                continue;
            }
            if let Some(m) = rule.re.captures(t).and_then(|c| c.get(1)) {
                let raw = m.as_str();
                let name = raw.rsplit("::").next().unwrap_or(raw).to_string();
                if !name.is_empty() && seen.insert(name.clone()) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// 递归收集源文件：跳过 `SKIP_DIRS`、跳过 `deny_read_dirs` 命中的目录（整棵子树）、
/// 不追符号链接；文件数 / 深度封顶。
fn collect_source_files(
    ctx: &Ctx,
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
) {
    if depth > REPO_MAP_MAX_DEPTH || out.len() >= REPO_MAP_MAX_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    dirs.push(dir.to_path_buf());
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue; // 不追链接：既防目录环，也防拿链接绕过 deny（词法比较不解析链接）
        }
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d)) {
                continue;
            }
            if in_deny_read_dirs(&ctx.deny_read_dirs, &path).is_some() {
                continue; // deny 目录整棵子树跳过（安全项）
            }
            subdirs.push(path);
        } else if ft.is_file() {
            if in_deny_read_dirs(&ctx.deny_read_dirs, &path).is_some() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if lang_bit(&ext) != 0 {
                out.push(path);
                if out.len() >= REPO_MAP_MAX_FILES {
                    return;
                }
            }
        }
    }
    subdirs.sort();
    for d in subdirs {
        if out.len() >= REPO_MAP_MAX_FILES {
            return;
        }
        collect_source_files(ctx, &d, depth + 1, out, dirs);
    }
}

/// 渲染用的单文件条目（已在排序阶段定序）。
struct RepoEntry {
    rel: String,
    symbols: Vec<String>,
}

/// 纯函数：把已排序的条目渲染成骨架，按 `budget` 字符截断。
/// 返回 (文本, 实际写入的文件行数) —— 行数 < 条目数即表示被预算截断。
fn render_repo_map(entries: &[RepoEntry], header: &str, budget: usize) -> (String, usize) {
    let mut out = String::from(header);
    out.push('\n');
    let mut shown = 0usize;
    for e in entries {
        let line = format!("{}: {}\n", e.rel, e.symbols.join(", "));
        if out.chars().count() + line.chars().count() > budget {
            break;
        }
        out.push_str(&line);
        shown += 1;
    }
    (out, shown)
}

/// `RepoMap`（2026-10-14，见本段开头注释）：只读扫描工作区，回一张按引用计数排序、
/// 按预算裁剪的「文件 → 顶层符号」骨架。
fn repo_map(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let base = match input.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => resolve(ctx, p),
        _ => effective_cwd(ctx),
    };
    guard_read(ctx, &base)?;
    if !base.is_dir() {
        return Err(format!("{} is not a directory", base.display()));
    }

    let started = Instant::now();
    // 重复扫描复用（§待办 1-17 第 6 条）：与 Grep 同一套 mtime 判据。
    // deny 列表也进 key —— 它影响扫描范围（不同作用域不能共用一个结果）。
    let cache_key = format!(
        "repomap\u{1f}{}\u{1f}{:?}",
        base.display(),
        ctx.deny_read_dirs
    );
    if let Some(out) = scan_cache_get(&cache_key) {
        crate::log::info(format!(
            "scan-cache hit: RepoMap @ {}（目录与文件 mtime 未变，跳过重扫）",
            base.display()
        ));
        return Ok(out);
    }

    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    collect_source_files(ctx, &base, 0, &mut files, &mut dirs);
    files.sort();

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<RepoEntry> = Vec::new();
    let mut total_bytes = 0usize;
    let mut cap_hit = false;
    for file in &files {
        let Ok(meta) = fs::metadata(file) else { continue };
        let read_cap = REPO_MAP_MAX_FILE_BYTES.min(meta.len()) as usize;
        if total_bytes + read_cap > REPO_MAP_MAX_TOTAL_BYTES {
            cap_hit = true;
            break;
        }
        let Ok(f) = fs::File::open(file) else { continue };
        // 只读前缀：文件可能极大（生成的 / 压缩的），一次性读全会把内存吃光
        let mut bytes = Vec::new();
        if f.take(REPO_MAP_MAX_FILE_BYTES).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if is_binary(&bytes) {
            continue;
        }
        if (meta.len() as usize) > bytes.len() {
            cap_hit = true; // 单文件超上限 ⇒ 只抽了它的前缀
        }
        total_bytes += bytes.len();
        let text = String::from_utf8_lossy(&bytes);
        let ext = file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let syms = extract_symbols(&text, &ext);
        if syms.is_empty() {
            continue;
        }
        for m in word_regex().find_iter(&text) {
            match counts.get_mut(m.as_str()) {
                Some(n) => *n += 1,
                None => {
                    counts.insert(m.as_str().to_string(), 1);
                }
            }
        }
        let rel = file
            .strip_prefix(&base)
            .unwrap_or(file.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        entries.push(RepoEntry { rel, symbols: syms });
    }

    // 符号按引用计数降序（并列按字典序，保证确定性）；文件分 = 其符号计数之和。
    let mut scored: Vec<(usize, RepoEntry)> = entries
        .into_iter()
        .map(|e| {
            let mut with_score: Vec<(usize, String)> = e
                .symbols
                .into_iter()
                .map(|s| (counts.get(&s).copied().unwrap_or(0), s))
                .collect();
            with_score.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            with_score.truncate(REPO_MAP_MAX_SYMBOLS_PER_FILE);
            let file_score: usize = with_score.iter().map(|(n, _)| *n).sum();
            let symbols: Vec<String> = with_score.into_iter().map(|(_, s)| s).collect();
            (file_score, RepoEntry { rel: e.rel, symbols })
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.rel.cmp(&b.1.rel)));

    let file_count = scored.len();
    let sym_total: usize = scored.iter().map(|(_, e)| e.symbols.len()).sum();
    crate::log::info(format!(
        "RepoMap：扫描 {} 个源文件（{} KB）{}，{} 个符号，用时 {} ms",
        file_count,
        total_bytes / 1024,
        if cap_hit { "（命中体积上限，结果可能不全）" } else { "" },
        sym_total,
        started.elapsed().as_millis()
    ));

    if file_count == 0 {
        let out = format!(
            "[repo-map] No recognized source files under {} (looked for common source \
             extensions; skipped .git / node_modules / target and read-blocked directories).",
            base.display()
        );
        scan_cache_put(cache_key, &out, ScanStamp::capture(&dirs, &files));
        return Ok(out);
    }

    let entries: Vec<RepoEntry> = scored.into_iter().map(|(_, e)| e).collect();
    let header = format!(
        "[repo-map] {} source files, {} symbols ({} KB read); ranked by identifier reference \
         count (approximate, NOT PageRank), most-referenced first, trimmed to a {} char budget.",
        file_count,
        sym_total,
        total_bytes / 1024,
        REPO_MAP_MAX_CHARS
    );
    let (mut body, shown) = render_repo_map(&entries, &header, REPO_MAP_MAX_CHARS);
    if shown < entries.len() {
        body.push_str(&format!(
            "[... map truncated at the {} char budget — {} of {} files shown; narrow the base \
             path or use Grep for a specific symbol.]\n",
            REPO_MAP_MAX_CHARS,
            shown,
            entries.len()
        ));
    }
    if cap_hit {
        body.push_str(
            "[... scan stopped at a size cap (max 600 files / 1 MB per file / 4 MB total); \
             the map may be incomplete.]\n",
        );
    }
    scan_cache_put(cache_key, &body, ScanStamp::capture(&dirs, &files));
    Ok(body)
}

/// 单条工具结果的**预算出口**（唯一出口，由 main.rs `run_tool` 调用 —— 只有那里
/// 同时知道工具名与完整输出）。
///
/// 超过 `SPILL_THRESHOLD` 字符时把**全文**落到 `output_dir()`，上下文里只内联
/// 「头 + 尾 + 行数 + 路径」；模型要全文就自己 `Read`（带 `offset`/`limit`）或
/// `Grep` 那个文件。旧实现是硬截断：超出部分对模型**永久消失**（只有
/// `LUNAC_LOG_LEVEL=debug` 能在日志里翻到），长构建日志/整页抓取经常因此表现成
/// 「像是什么都没输出」。
///
/// 预算按工具名分流（`spill_threshold`）：`Read` 32k（对齐 800 行窗口），其余 12k。
///
/// 落盘失败（磁盘满 / 无权限）时仍按内联预算收口，只把末尾说明换成「已丢弃」——
/// 宁可让模型知道内容不全，也不能把十几万字符塞进上下文。
pub fn apply_budget(name: &str, body: String) -> String {
    let limit = spill_threshold(name);
    let total = body.chars().count();
    if total <= limit {
        return body;
    }
    let lines = body.lines().count().max(1);
    let (write_body, cut) = capped_body(&body);
    let note = match spill(name, write_body) {
        Some(path) => {
            // 落盘是「模型看不到全文」这件事的关键线索，必须留痕（只记路径与体积，不记内容）
            crate::log::info(format!(
                "tool {name} 输出超预算（{total} 字符 / {lines} 行，{}）→ {}",
                if cut { "按 1.5MB 上限截断" } else { "全文已落盘" },
                path.display()
            ));
            let path = path.display();
            if cut {
                format!(
                    "[output saved to {path} — only the first {} chars (file cap); use Read or Grep on it]",
                    write_body.chars().count()
                )
            } else {
                format!("[full output saved to {path} — use Read (with offset/limit) or Grep on it]")
            }
        }
        None => "[全文落盘失败，超出部分已丢弃]".to_string(),
    };
    preview(&body, total, lines, &note)
}

/// 按工具名取内联预算：`Read` 用 32k（匹配 800 行窗口），其余维持 12k。
fn spill_threshold(name: &str) -> usize {
    if name == "Read" {
        READ_SPILL_THRESHOLD
    } else {
        SPILL_THRESHOLD
    }
}

/// 落盘正文按字节封顶（切在字符边界上）。返回 (正文, 是否被砍)。
fn capped_body(body: &str) -> (&str, bool) {
    if body.len() <= MAX_SPILL_BYTES {
        return (body, false);
    }
    let mut end = MAX_SPILL_BYTES;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    (&body[..end], true)
}

/// 预览文本（纯函数，便于单测）：头 `INLINE_HEAD_CHARS` + 省略提示 + 尾 `INLINE_TAIL_CHARS` + 说明。
fn preview(body: &str, total: usize, lines: usize, note: &str) -> String {
    let head: String = body.chars().take(INLINE_HEAD_CHARS).collect();
    let tail: String = body
        .chars()
        .skip(total.saturating_sub(INLINE_TAIL_CHARS))
        .collect();
    let omitted = total.saturating_sub(INLINE_HEAD_CHARS + INLINE_TAIL_CHARS);
    format!("{head}\n\n… [{omitted} chars omitted — {total} chars / {lines} lines in total]\n\n{tail}\n\n{note}")
}

/// 落盘目录：`LUNAC_TOOL_OUTPUTS_DIR` 优先（R2 宿主注入 `<root>/cache/tool-outputs`），
/// 否则回退 `<exe 根>\temp\tool-outputs`（老宿主口径）。
pub fn output_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("LUNAC_TOOL_OUTPUTS_DIR") {
        let raw = raw.trim();
        if !raw.is_empty() {
            return PathBuf::from(raw);
        }
    }
    crate::log::log_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("tool-outputs")
}

/// 启动时调用：建目录、清 7 天前的落盘输出，返回目录路径 —— main.rs 要把它
/// 塞进 `Ctx.add_dirs`，否则工作区锁（默认 project 档）会让模型读不到自己的全量输出。
pub fn prepare_output_dir() -> PathBuf {
    let dir = output_dir();
    match fs::create_dir_all(&dir) {
        Ok(()) => purge_old(&dir),
        Err(e) => crate::log::warn(format!(
            "tool-outputs: 建目录失败 {}: {e}",
            dir.display()
        )),
    }
    dir
}

/// worktree 落点根（CMD-047A）：`LUNAC_WORKTREES_DIR` 优先（= `<exe 根>\sandbox\worktrees`），
/// 回退从 `log::log_dir()` 的父目录派生的 `worktrees`（老宿主口径，`<exe 根>\temp\worktrees`）。
///
/// **为什么不建在 `<cwd>\.lunac-worktrees`**：那会在用户仓库里显出一个未跟踪目录。改到
/// 应用自己的数据根后，用户仓库保持干净（对应 `EnterWorktree` 的迁移，见 [`enter_worktree`]）。
pub fn worktree_root() -> PathBuf {
    if let Ok(raw) = std::env::var("LUNAC_WORKTREES_DIR") {
        let raw = raw.trim();
        if !raw.is_empty() {
            return PathBuf::from(raw);
        }
    }
    crate::log::log_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("worktrees")
}

/// 启动时调用：建目录并返回路径 —— main.rs 要把它塞进 `Ctx.add_dirs`。
///
/// 理由同 [`prepare_output_dir`]：worktree 落在**工作区之外**（数据根），不进 `add_dirs`
/// 的话，默认 project 档的工作区锁（`guard`）会把 worktree 内的写直接拒掉。
pub fn prepare_worktree_dir() -> PathBuf {
    let dir = worktree_root();
    if let Err(e) = fs::create_dir_all(&dir) {
        crate::log::warn(format!("worktrees: 建目录失败 {}: {e}", dir.display()));
    }
    dir
}

/// 清理超过 `KEEP_DAYS` 的落盘输出（与落盘日志同口径，按修改时间）。失败一律忽略。
fn purge_old(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(KEEP_DAYS * 86_400))
    else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("txt") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified < cutoff {
            let _ = fs::remove_file(&path);
        }
    }
}

/// 落盘文件的进程内序号：只读工具并行后会**同一毫秒落多个文件**，毫秒精度不够用。
static SPILL_SEQ: AtomicUsize = AtomicUsize::new(0);

/// 全文写盘，返回路径；文件名 `{毫秒}-{pid}-{序号}-{工具名}.txt`。
///
/// 文件名带 `pid`（CMD-046）：`main` / `pet` / `side` 三个 agent 进程共用同一个
/// `temp/tool-outputs` 时，各自的进程内序号都从 0 开始、毫秒也常常撞上，光靠
/// 毫秒+序号会互相覆盖（后写的胜出，读到一个**别的会话**的输出）。
fn spill(name: &str, body: &str) -> Option<PathBuf> {
    let dir = output_dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        crate::log::warn(format!("tool-outputs: 建目录失败 {}: {e}", dir.display()));
        return None;
    }
    let millis = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let seq = SPILL_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(spill_file_name(millis, seq, name));
    match fs::write(&path, body) {
        Ok(()) => Some(path),
        Err(e) => {
            crate::log::warn(format!("tool-outputs: 写 {} 失败: {e}", path.display()));
            None
        }
    }
}

/// 落盘文件名：`{毫秒}-{pid}-{序号}-{工具名}.txt`。
///
/// 纯函数（不碰磁盘），所以「多进程不许撞名」这条可以被单测直接钉住。
fn spill_file_name(millis: u128, seq: usize, name: &str) -> String {
    format!("{millis}-{}-{seq}-{}.txt", std::process::id(), safe_name(name))
}

/// 工具名 → 文件名安全片段（MCP 工具名形如 `mcp__x`，仍统一过滤）
fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

// ── 定时任务：CronCreate / CronDelete / CronList（2026-10-17 阶段 1）──
//
// 数据契约（跨 crate 约定，详见 docs/todo.md §3-1d）：
//   · `cron.json`       job 定义，**只有 agent 侧的 CronCreate / CronDelete 写**；
//   · `cron-state.json` 运行态，**只有宿主调度器写**（agent 只读，用于 CronList 合并）；
//   · `cron.lock`       两个写者共用的跨进程锁（create_new 获取 + 超时重试 + 释放即删）。
// 路径的唯一真相源是宿主的 `storage::cron_dir()`；agent 只认 `LUNAC_CRON_DIR`，不猜路径。
//
// 单写者与锁并不冲突：锁保护的是「读 → 改 → 原子替换」这段临界区 —— 防止同一进程内的
// 并发调用（以及未来可能的第二个写者）丢更新；当前每个文件仍只有一个写者。
// 原子写 = 同目录 `*.json.tmp` + rename；Windows rename 不覆盖已存在文件，故冲突时先删旧
// 再改名（仍在锁内，读者看到的要么是旧文件、要么是新文件）。

/// `CronList` 预览的 prompt 字符上限。
const CRON_PROMPT_PREVIEW_CHARS: usize = 200;
/// 阶段 1 采纳的默认值 / 硬上限（与宿主 `cron.rs` 的调度器常量**同一口径**）。
const CRON_MIN_EVERY_MINUTES: u64 = 15;
const CRON_MAX_EVERY_MINUTES: u64 = 1440;
const CRON_DEFAULT_MAX_RUNS_PER_DAY: u64 = 12;
const CRON_HARD_MAX_RUNS_PER_DAY: u64 = 48;
const CRON_MAX_JOBS: usize = 20;
const CRON_MAX_PROMPT_CHARS: usize = 8000;
/// 锁等待上限与「陈旧锁」判定（进程崩溃留下的锁文件可在 30s 后被接管）。
const CRON_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const CRON_LOCK_STALE: Duration = Duration::from_secs(30);
/// `schedulerAlive` 的心跳窗口（宿主每 30s 写一次 heartbeatAt）。
const CRON_ALIVE_WINDOW_MS: u64 = 90_000;

/// CronCreate 成功后回给模型的边界说明（用户已裁定：宿主不在就不跑、每次是新会话、
/// 需审批的工具会被拒）。
const CRON_CREATE_WARNING: &str = "The host application must be running for this job to run \
    (there is no OS-level scheduler). Every run is a fresh read-only session with no \
    conversation context, so the prompt must be self-contained. Tools that need approval \
    (writes, shells, web access, subagents, cron tools) are denied; only read-only tools are \
    available. Daily caps and a 10-minute wall-clock deadline apply.";

/// 一个 cron 文件的读取结果（缺失与损坏分开，给模型一个可据以行动的 `reason`）。
enum CronFile {
    Missing,
    Invalid(String),
    Value(Value),
}

fn read_cron_file(path: &Path) -> CronFile {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => CronFile::Missing,
        Err(e) => CronFile::Invalid(e.to_string()),
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => CronFile::Value(v),
            Err(e) => CronFile::Invalid(e.to_string()),
        },
    }
}

/// 定义文件的 job 数组：接受 `{ "jobs": [...] }`（正式形态）与裸数组（手写夹具容错）。
fn cron_jobs_of(v: &Value) -> Option<Vec<Value>> {
    v.get("jobs")
        .and_then(Value::as_array)
        .or_else(|| v.as_array())
        .cloned()
}

/// 把定义 + 运行态合并成给模型 / UI 的视图（纯函数，便于单测）。
///
/// 阶段 1 追加：`nextRunAt` / `nextRunAtLocal` / `consecutiveFailures` / `autoDisabled` /
/// `todayRuns` / `heartbeatAt`（都来自宿主的 `cron-state.json`；缺失时给安全默认值）。
fn cron_merge_jobs(jobs: Vec<Value>, state_jobs: &Value, include_disabled: bool) -> Vec<Value> {
    let state_jobs = state_jobs.get("jobs");
    jobs.into_iter()
        .filter_map(|job| {
            let mut obj = job.as_object()?.clone();
            let id = obj.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !include_disabled && !enabled {
                return None;
            }
            obj.insert("enabled".into(), json!(enabled));

            let prompt = obj.get("prompt").and_then(Value::as_str).unwrap_or("");
            let prompt_chars = prompt.chars().count();
            obj.insert(
                "prompt".into(),
                json!(prompt.chars().take(CRON_PROMPT_PREVIEW_CHARS).collect::<String>()),
            );
            obj.insert("promptChars".into(), json!(prompt_chars));
            obj.insert(
                "promptTruncated".into(),
                json!(prompt_chars > CRON_PROMPT_PREVIEW_CHARS),
            );

            let st = state_jobs.and_then(|j| j.get(&id));
            let pick = |key: &str| st.and_then(|s| s.get(key)).cloned();
            obj.insert(
                "lastRunAt".into(),
                pick("lastRunAt").unwrap_or(Value::Null),
            );
            obj.insert(
                "nextRunAt".into(),
                pick("nextRunAt").unwrap_or(Value::Null),
            );
            obj.insert(
                "nextRunAtLocal".into(),
                pick("nextRunAtLocal").unwrap_or_else(|| json!("")),
            );
            obj.insert(
                "lastStatus".into(),
                pick("lastStatus").unwrap_or_else(|| json!("never")),
            );
            obj.insert("lastSummary".into(), pick("lastSummary").unwrap_or_else(|| json!("")));
            obj.insert("lastError".into(), pick("lastError").unwrap_or_else(|| json!("")));
            obj.insert(
                "runCount".into(),
                pick("runCount").unwrap_or_else(|| json!(0)),
            );
            obj.insert(
                "failureCount".into(),
                pick("failureCount").unwrap_or_else(|| json!(0)),
            );
            obj.insert(
                "consecutiveFailures".into(),
                pick("consecutiveFailures").unwrap_or_else(|| json!(0)),
            );
            obj.insert(
                "autoDisabled".into(),
                pick("autoDisabled").unwrap_or(Value::Bool(false)),
            );
            obj.insert(
                "todayRuns".into(),
                pick("todayRuns").unwrap_or_else(|| json!(0)),
            );
            Some(Value::Object(obj))
        })
        .collect()
}

fn cron_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// job / task id 的生成规则：`<prefix>_` + 8 位小写十六进制。
///
/// 不做 UUID 依赖：时间戳 + pid + 进程内序号混合后取 32 位即可满足本地唯一性；
/// 同一毫秒内多次创建靠序号区分。
fn local_id(prefix: &str) -> String {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) as u32;
    let mixed = (cron_now_ms() as u32)
        .wrapping_mul(2_654_435_761)
        ^ (std::process::id()).rotate_left(16)
        ^ seq.wrapping_mul(40_503);
    format!("{prefix}_{mixed:08x}")
}

fn cron_new_id() -> String {
    local_id("cron")
}

fn task_new_id() -> String {
    local_id("task")
}

/// 严格解析 `HH:MM`（24 小时制、两位时 + 两位分）。
fn cron_parse_hhmm(at: &str) -> Result<(u32, u32), String> {
    let b = at.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return Err(format!("\"at\" must be a local time in HH:MM form (got {at:?})"));
    }
    if !b[..2].iter().all(u8::is_ascii_digit) || !b[3..].iter().all(u8::is_ascii_digit) {
        return Err(format!("\"at\" must be digits in HH:MM form (got {at:?})"));
    }
    let hour: u32 = at[..2].parse().map_err(|_| format!("invalid hour in {at:?}"))?;
    let minute: u32 = at[3..].parse().map_err(|_| format!("invalid minute in {at:?}"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("\"at\" is out of range (got {at:?}, expected 00:00..23:59)"));
    }
    Ok((hour, minute))
}

/// 校验并规范化 `schedule`（阶段 1 只有两种简化形式，不解析 cron 表达式）。
fn cron_validate_schedule(v: &Value) -> Result<Value, String> {
    let kind = v
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("schedule.kind is required (\"every\" or \"daily\")")?;
    match kind {
        "every" => {
            let n = v
                .get("everyMinutes")
                .and_then(Value::as_u64)
                .ok_or("schedule.everyMinutes is required for kind \"every\"")?;
            if !(CRON_MIN_EVERY_MINUTES..=CRON_MAX_EVERY_MINUTES).contains(&n) {
                return Err(format!(
                    "schedule.everyMinutes must be between {CRON_MIN_EVERY_MINUTES} and \
                     {CRON_MAX_EVERY_MINUTES} minutes (got {n})"
                ));
            }
            Ok(json!({ "kind": "every", "everyMinutes": n }))
        }
        "daily" => {
            let at = v
                .get("at")
                .and_then(Value::as_str)
                .ok_or("schedule.at is required for kind \"daily\"")?;
            let (hour, minute) = cron_parse_hhmm(at)?;
            Ok(json!({ "kind": "daily", "at": format!("{hour:02}:{minute:02}") }))
        }
        other => Err(format!(
            "schedule.kind must be \"every\" or \"daily\" (got {other:?})"
        )),
    }
}

/// 定时任务存储目录（只认宿主注入的 `LUNAC_CRON_DIR`，绝不猜路径）。
fn cron_store_dir() -> Result<PathBuf, String> {
    match std::env::var("LUNAC_CRON_DIR") {
        Ok(d) if !d.trim().is_empty() => Ok(PathBuf::from(d.trim())),
        _ => Err("cron store is not configured: LUNAC_CRON_DIR is not set".into()),
    }
}

/// 读 `cron.json` 并归一成 `{version, jobs}`；`None` = 文件不存在且 `missing_ok`。
///
/// 损坏时**拒绝覆盖**：返回可读错误，让模型 / 用户先修好文件，而不是静默清空他们的定义。
fn cron_read_defs(dir: &Path, missing_ok: bool) -> Result<Option<Value>, String> {
    match read_cron_file(&dir.join("cron.json")) {
        CronFile::Missing => Ok(if missing_ok {
            Some(json!({ "version": 1, "jobs": [] }))
        } else {
            None
        }),
        CronFile::Invalid(e) => Err(format!(
            "cron.json is corrupt ({e}); refusing to modify it. Ask the user to fix or remove it."
        )),
        CronFile::Value(v) => {
            if v.get("jobs").and_then(Value::as_array).is_some() {
                Ok(Some(v))
            } else if v.as_array().is_some() {
                Ok(Some(json!({ "version": 1, "jobs": v })))
            } else {
                Err("cron.json must be an object with a \"jobs\" array (or a bare array)".into())
            }
        }
    }
}

/// 原子写：同目录 tmp 后 rename；Windows 上 rename 不覆盖，冲突时删旧再改名。
fn write_json_atomic(path: &Path, root: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(root).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写 {} 失败: {e}", tmp.display()))?;
    if let Err(first) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path).map_err(|e| {
            format!(
                "提交 {} 失败: {e}（首次 rename: {first}）",
                path.display()
            )
        })?;
    }
    Ok(())
}

/// 跨进程锁：`<dir>\<name>`（`create_new` 获取 + 超时重试；释放即删）。
/// 陈旧锁（进程崩溃遗留超过 30s）会被接管，避免一次崩溃永久堵死任务存储。
struct StoreLock {
    path: PathBuf,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn acquire_store_lock(dir: &Path, name: &str) -> Result<StoreLock, String> {
    let path = dir.join(name);
    let deadline = Instant::now() + CRON_LOCK_TIMEOUT;
    loop {
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                let _ = write!(f, "pid={} at={}", std::process::id(), cron_now_ms());
                return Ok(StoreLock { path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age > CRON_LOCK_STALE)
                    .unwrap_or(false);
                if stale {
                    crate::log::warn(format!("{name} 已陈旧（>30s），接管"));
                    let _ = fs::remove_file(&path);
                    continue;
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "store is busy: could not acquire {} within {}s",
                        path.display(),
                        CRON_LOCK_TIMEOUT.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("创建 {} 失败: {e}", path.display())),
        }
    }
}

fn cron_acquire_lock(dir: &Path) -> Result<StoreLock, String> {
    acquire_store_lock(dir, "cron.lock")
}

/// `CronCreate`：校验入参 → 锁内读改写 `cron.json`（原子替换）→ 回合并视图。
fn cron_create(ctx: &Ctx, input: &Value) -> Result<String, String> {
    // 用户裁定：强制要求已配置工作区（否则无人值守的读会越出默认 transStorage）。
    let workspace_configured = std::env::var("LUNAC_WORKSPACE_LOCKED")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    if !workspace_configured {
        return Err(
            "CronCreate requires a configured workspace: set an agent workspace in Lunac \
             settings first. Without one, scheduled runs would read the default temp storage, \
             which is not a meaningful working area."
                .into(),
        );
    }

    let schedule = cron_validate_schedule(
        input
            .get("schedule")
            .ok_or("missing required parameter \"schedule\"")?,
    )?;

    let prompt = input
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or("missing required parameter \"prompt\"")?
        .to_string();
    let prompt_chars = prompt.chars().count();
    if prompt_chars == 0 || prompt_chars > CRON_MAX_PROMPT_CHARS {
        return Err(format!(
            "prompt must be 1..{CRON_MAX_PROMPT_CHARS} characters (got {prompt_chars})"
        ));
    }
    // CMD-085：本地凭据扫描（`content_safety`）已删除；cron prompt 仍会落盘并每次重放，
    // 但内容检查改由用户在审批卡上审阅（不再在工具侧做正则判定）。

    // 阶段 1 只支持 global（pet 作用域需要单发消息带 source:"pet"，留到阶段 2）。
    let scope = input.get("scope").and_then(Value::as_str).unwrap_or("global");
    if scope == "pet" {
        return Err(
            "scope \"pet\" is not supported in phase 1: pet-scoped runs need a pet message \
             source to select the pet memory scope. Use \"global\" (the default)."
                .into(),
        );
    }
    if scope != "global" {
        return Err(format!("scope must be \"global\" in phase 1 (got {scope:?})"));
    }

    // 阶段 1 只接受空或当前工作区（配置工作区时 agent 的 cwd 就是它）。
    let workspace = input
        .get("workspace")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !workspace.is_empty() {
        let given = normalize(Path::new(&workspace));
        let cwd = normalize(&ctx.cwd);
        // Windows 路径大小写不敏感；把 `/` 归一成 `\`，避免同一个目录因分隔符不同被拒。
        let same = given.to_string_lossy().replace('/', "\\").to_lowercase()
            == cwd.to_string_lossy().replace('/', "\\").to_lowercase();
        if !same {
            return Err(format!(
                "workspace must be empty or the current workspace ({}) in phase 1 (got {workspace})",
                ctx.cwd.display()
            ));
        }
    }

    let notify = input.get("notify").and_then(Value::as_str).unwrap_or("toast");
    if !matches!(notify, "none" | "toast" | "sound" | "toast_sound") {
        return Err(format!(
            "notify must be one of none / toast / sound / toast_sound (got {notify:?})"
        ));
    }

    let max_runs = input
        .get("maxRunsPerDay")
        .and_then(Value::as_u64)
        .unwrap_or(CRON_DEFAULT_MAX_RUNS_PER_DAY);
    if !(1..=CRON_HARD_MAX_RUNS_PER_DAY).contains(&max_runs) {
        return Err(format!(
            "maxRunsPerDay must be between 1 and {CRON_HARD_MAX_RUNS_PER_DAY} (got {max_runs})"
        ));
    }

    let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let job = json!({
        "id": cron_new_id(),
        "schedule": schedule,
        "prompt": prompt,
        "enabled": enabled,
        "createdAt": cron_now_ms(),
        "scope": "global",
        "workspace": workspace,
        "notify": notify,
        "maxRunsPerDay": max_runs,
        // 「无人值守可写」（2026-10-27，阶段 2B）：**恒 false**，模型不能自己开。
        // 只有用户在任务列表里逐 job 显式授权（宿主 `cron_set_write_access`）才会变成 true。
        "writeAccess": false,
    });

    let dir = cron_store_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建 cron 目录失败: {e}"))?;
    let _lock = cron_acquire_lock(&dir)?;
    let mut root = cron_read_defs(&dir, true)?.unwrap_or_else(|| json!({ "version": 1, "jobs": [] }));
    let jobs = root
        .get_mut("jobs")
        .and_then(Value::as_array_mut)
        .ok_or("cron.json: \"jobs\" is not an array")?;
    if jobs.len() >= CRON_MAX_JOBS {
        return Err(format!(
            "cron job limit reached: at most {CRON_MAX_JOBS} jobs are allowed (currently {})",
            jobs.len()
        ));
    }
    jobs.push(job.clone());
    write_json_atomic(&dir.join("cron.json"), &root)?;
    drop(_lock);

    let view = cron_merge_jobs(vec![job], &json!({}), true)
        .pop()
        .unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "job": view,
        "warning": CRON_CREATE_WARNING,
    })
    .to_string())
}

/// `CronDelete`：幂等删除（不存在也返回成功），锁内读改写 + 原子替换。
fn cron_delete(input: &Value) -> Result<String, String> {
    let id = str_arg(input, "id")?.trim().to_string();
    if id.is_empty() {
        return Err("\"id\" must not be empty".into());
    }
    let dir = cron_store_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建 cron 目录失败: {e}"))?;
    let _lock = cron_acquire_lock(&dir)?;
    let Some(mut root) = cron_read_defs(&dir, true)? else {
        return Ok(json!({ "ok": true, "deleted": false, "alreadyGone": true }).to_string());
    };
    let jobs = root
        .get_mut("jobs")
        .and_then(Value::as_array_mut)
        .ok_or("cron.json: \"jobs\" is not an array")?;
    let before = jobs.len();
    jobs.retain(|j| j.get("id").and_then(Value::as_str) != Some(id.as_str()));
    let deleted = jobs.len() != before;
    if deleted {
        write_json_atomic(&dir.join("cron.json"), &root)?;
    }
    drop(_lock);
    Ok(json!({
        "ok": true,
        "deleted": deleted,
        "alreadyGone": !deleted,
        "id": id,
    })
    .to_string())
}

/// `CronList` 的入口：输出**始终是 JSON 文本**；缺失 / 损坏用 `reason` 表达，不 panic。
fn cron_list(input: &Value) -> Result<String, String> {
    let include_disabled = input
        .get("includeDisabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled_filter = input.get("enabled").and_then(Value::as_bool);
    // `enabled:false` 要能列出被禁用的 job ⇒ 有显式过滤时先合并全部再筛。
    let merge_disabled = include_disabled || enabled_filter.is_some();

    let dir = match cron_store_dir() {
        Ok(d) => d,
        Err(e) => {
            return Ok(json!({
                "ok": false,
                "reason": "not_configured",
                "error": e,
                "schedulerAlive": false,
                "jobs": [],
            })
            .to_string())
        }
    };

    let defs = read_cron_file(&dir.join("cron.json"));
    let state = read_cron_file(&dir.join("cron-state.json"));
    let (defs_tag, state_tag) = (
        match &defs {
            CronFile::Missing => "missing",
            CronFile::Invalid(_) => "invalid",
            CronFile::Value(_) => "ok",
        },
        match &state {
            CronFile::Missing => "missing",
            CronFile::Invalid(_) => "invalid",
            CronFile::Value(_) => "ok",
        },
    );

    let state_value = match &state {
        CronFile::Value(s) => s.clone(),
        _ => json!({}),
    };
    // 宿主每 30s 写一次心跳；90s 内算「调度器在跑」（与宿主 schedulerAlive 同口径）。
    let scheduler_alive = state_value
        .get("heartbeatAt")
        .and_then(Value::as_u64)
        .map(|h| cron_now_ms().saturating_sub(h) <= CRON_ALIVE_WINDOW_MS)
        .unwrap_or(false);

    let (mut jobs, ok, reason) = match defs {
        CronFile::Missing => (Vec::new(), false, Some(json!("missing"))),
        CronFile::Invalid(e) => {
            crate::log::warn(format!("CronList: cron.json 解析失败: {e}"));
            (Vec::new(), false, Some(json!("invalid")))
        }
        CronFile::Value(v) => match cron_jobs_of(&v) {
            Some(jobs) => (
                cron_merge_jobs(jobs, &state_value, merge_disabled),
                true,
                None,
            ),
            None => (Vec::new(), false, Some(json!("invalid"))),
        },
    };
    if let Some(want) = enabled_filter {
        jobs.retain(|j| j.get("enabled").and_then(Value::as_bool).unwrap_or(true) == want);
    }

    let count = jobs.len();
    let mut out = json!({
        "ok": ok,
        "schedulerAlive": scheduler_alive,
        "defs": defs_tag,
        "state": state_tag,
        "count": count,
        "jobs": jobs,
    });
    if let Some(reason) = reason {
        out["reason"] = reason;
    }
    Ok(out.to_string())
}

// ── 通用后台任务队列：TaskEnqueue / TaskList / TaskCancel（2026-10-22，S2）──
//
// 数据契约（与宿主 `task_queue.rs` 共用）：
//   · `queue.json` = `{version, items:[...]}`；agent 侧只写「入队 / 取消」，宿主 worker
//     写 running / done / failed / round / sessionId / summary；
//   · `queue.lock` 跨进程锁（与 `cron.lock` 同一套 create_new + 超时重试 + 陈旧接管）。
// 路径只认宿主注入的 `LUNAC_TASKS_DIR`（与 `LUNAC_CRON_DIR` 同一个 `ModuleData\tasks`）。
//
// 安全边界：任务由宿主以**只读档**执行（宿主侧固定 plan + 裁写类工具），
// agent 这里只负责校验 / 落盘 / 读状态，不执行任何任务。

const TASK_MAX_ITEMS: usize = 20;
const TASK_DEFAULT_ROUNDS: u64 = 5;
const TASK_HARD_ROUNDS: u64 = 20;
const TASK_MAX_PROMPT_CHARS: usize = 8000;
const TASK_PREVIEW_CHARS: usize = 200;

const TASK_ENQUEUE_WARNING: &str = "The host application must be running for this task to run. \
    It runs read-only in the background, one task at a time; later rounds continue the same \
    session until the todo list is finished or maxRounds is reached. Tools that need approval \
    (writes, shells, web access, subagents, cron/task tools) are denied. Each round has a \
    10-minute wall-clock deadline.";

fn task_store_dir() -> Result<PathBuf, String> {
    match std::env::var("LUNAC_TASKS_DIR") {
        Ok(d) if !d.trim().is_empty() => Ok(PathBuf::from(d.trim())),
        _ => Err("task queue is not configured: LUNAC_TASKS_DIR is not set".into()),
    }
}

/// 读 `queue.json` 并归一成 `{version, items}`；`missing_ok` 时缺失给空队列。
fn task_read_queue(dir: &Path, missing_ok: bool) -> Result<Option<Value>, String> {
    match read_cron_file(&dir.join("queue.json")) {
        CronFile::Missing => Ok(if missing_ok {
            Some(json!({ "version": 1, "items": [] }))
        } else {
            None
        }),
        CronFile::Invalid(e) => Err(format!(
            "queue.json is corrupt ({e}); refusing to modify it. Ask the user to fix or remove it."
        )),
        CronFile::Value(v) => {
            if v.get("items").and_then(Value::as_array).is_some() {
                Ok(Some(v))
            } else if v.as_array().is_some() {
                Ok(Some(json!({ "version": 1, "items": v })))
            } else {
                Err("queue.json must be an object with an \"items\" array (or a bare array)".into())
            }
        }
    }
}

/// `TaskList` 的视图（纯函数，便于单测）：预览 prompt、按 includeFinished 过滤。
fn task_list_view(items: Vec<Value>, include_finished: bool) -> Vec<Value> {
    items
        .into_iter()
        .filter_map(|item| {
            let mut obj = item.as_object()?.clone();
            let status = obj.get("status").and_then(Value::as_str).unwrap_or("pending");
            if !include_finished && matches!(status, "done" | "failed" | "cancelled") {
                return None;
            }
            let prompt = obj.get("prompt").and_then(Value::as_str).unwrap_or("");
            let chars = prompt.chars().count();
            obj.insert(
                "prompt".into(),
                json!(prompt.chars().take(TASK_PREVIEW_CHARS).collect::<String>()),
            );
            obj.insert("promptChars".into(), json!(chars));
            obj.insert("promptTruncated".into(), json!(chars > TASK_PREVIEW_CHARS));
            Some(Value::Object(obj))
        })
        .collect()
}

fn task_enqueue(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let workspace_configured = std::env::var("LUNAC_WORKSPACE_LOCKED")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    if !workspace_configured {
        return Err(
            "TaskEnqueue requires a configured workspace: set an agent workspace in Lunac \
             settings first. Background tasks must run against a real working area."
                .into(),
        );
    }

    let prompt = input
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or("missing required parameter \"prompt\"")?
        .to_string();
    let prompt_chars = prompt.chars().count();
    if prompt_chars == 0 || prompt_chars > TASK_MAX_PROMPT_CHARS {
        return Err(format!(
            "prompt must be 1..{TASK_MAX_PROMPT_CHARS} characters (got {prompt_chars})"
        ));
    }
    // CMD-085：本地凭据扫描（`content_safety`）已删除；任务 prompt 的内容检查改由用户
    // 在审批卡上审阅。

    let max_rounds = input
        .get("maxRounds")
        .and_then(Value::as_u64)
        .unwrap_or(TASK_DEFAULT_ROUNDS);
    if !(1..=TASK_HARD_ROUNDS).contains(&max_rounds) {
        return Err(format!(
            "maxRounds must be between 1 and {TASK_HARD_ROUNDS} (got {max_rounds})"
        ));
    }

    let dir = task_store_dir()?;
    let _lock = acquire_store_lock(&dir, "queue.lock")?;
    let mut root = task_read_queue(&dir, true)?.unwrap_or_else(|| json!({"version":1,"items":[]}));
    let items = root
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or("queue.json 的 items 不是数组")?;
    if items.len() >= TASK_MAX_ITEMS {
        return Err(format!(
            "task queue is full ({TASK_MAX_ITEMS} items); wait for some to finish or cancel one"
        ));
    }
    let id = task_new_id();
    let now = cron_now_ms();
    items.push(json!({
        "id": id,
        "prompt": prompt,
        "cwd": ctx.cwd.to_string_lossy(),
        "maxRounds": max_rounds,
        "status": "pending",
        "round": 0,
        "createdAt": now,
        "updatedAt": now,
        "sessionId": "",
        "summary": "",
        "error": "",
    }));
    let position = items.len();
    write_json_atomic(&dir.join("queue.json"), &root)?;
    drop(_lock);
    Ok(json!({
        "ok": true,
        "id": id,
        "status": "pending",
        "queuePosition": position,
        "maxRounds": max_rounds,
        "note": TASK_ENQUEUE_WARNING,
    })
    .to_string())
}

fn task_list(input: &Value) -> Result<String, String> {
    let include_finished = input
        .get("includeFinished")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dir = match task_store_dir() {
        Ok(d) => d,
        Err(e) => {
            return Ok(json!({
                "ok": false,
                "reason": "not_configured",
                "error": e,
                "items": [],
            })
            .to_string())
        }
    };
    let (items, ok, reason) = match task_read_queue(&dir, true) {
        Ok(Some(v)) => (
            v.get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            true,
            None,
        ),
        Ok(None) => (Vec::new(), false, Some(json!("missing"))),
        Err(e) => {
            crate::log::warn(format!("TaskList: queue.json 不可用: {e}"));
            (Vec::new(), false, Some(json!("invalid")))
        }
    };
    let total = items.len();
    let views = task_list_view(items, include_finished);
    let pending = views
        .iter()
        .filter(|i| i.get("status").and_then(Value::as_str) == Some("pending"))
        .count();
    let running = views
        .iter()
        .filter(|i| i.get("status").and_then(Value::as_str) == Some("running"))
        .count();
    let mut out = json!({
        "ok": ok,
        "count": views.len(),
        "total": total,
        "pending": pending,
        "running": running,
        "items": views,
    });
    if let Some(reason) = reason {
        out["reason"] = reason;
    }
    Ok(out.to_string())
}

fn task_cancel(input: &Value) -> Result<String, String> {
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("missing required parameter \"id\"")?
        .to_string();
    let dir = task_store_dir()?;
    let _lock = acquire_store_lock(&dir, "queue.lock")?;
    let mut root = task_read_queue(&dir, true)?.unwrap_or_else(|| json!({"version":1,"items":[]}));
    let items = root
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or("queue.json 的 items 不是数组")?;
    let Some(index) = items
        .iter()
        .position(|i| i.get("id").and_then(Value::as_str) == Some(id.as_str()))
    else {
        drop(_lock);
        return Ok(json!({
            "ok": true,
            "cancelled": false,
            "alreadyGone": true,
            "id": id,
        })
        .to_string());
    };
    let status = items[index]
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match status.as_str() {
        "pending" => {
            items[index]["status"] = json!("cancelled");
            items[index]["updatedAt"] = json!(cron_now_ms());
            items[index]["finishedAt"] = json!(cron_now_ms());
            write_json_atomic(&dir.join("queue.json"), &root)?;
            drop(_lock);
            Ok(json!({
                "ok": true,
                "cancelled": true,
                "alreadyGone": false,
                "id": id,
                "status": "cancelled",
            })
            .to_string())
        }
        "running" => Err(format!(
            "task {id} is running; it cannot be cancelled from here (let it finish or stop the host)"
        )),
        other => {
            drop(_lock);
            Ok(json!({
                "ok": true,
                "cancelled": false,
                "alreadyGone": true,
                "id": id,
                "status": other,
            })
            .to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 落盘文件名必须同时带**毫秒 + pid + 进程内序号**。
    ///
    /// 三个 agent 进程（main / pet / side）共用同一个 `temp/tool-outputs`，各自的
    /// 进程内序号都从 0 开始、毫秒也常撞：没有 pid 时后写的文件会覆盖前一个会话的
    /// 输出，模型读到的就是「别人的工具结果」。
    ///
    /// 这里只验**纯函数**（不落盘、不改环境变量）：改 `LUNAC_LOG_DIR` 会污染同进程
    /// 其它并行测试的落点，之前那样写过一次就直接把 `apply_budget` 的测试带红了。
    #[test]
    fn spill_filename_carries_pid_and_sequence() {
        let pid = std::process::id().to_string();
        let first = spill_file_name(1_700_000_000_000, 0, "Read");
        let second = spill_file_name(1_700_000_000_000, 1, "Read");
        assert_ne!(first, second, "同一毫秒的两次落盘不许撞名");

        let parts: Vec<&str> = first.split('-').collect();
        assert_eq!(parts.len(), 4, "文件名要是 {{millis}}-{{pid}}-{{seq}}-{{name}}.txt: {first}");
        assert_eq!(parts[0], "1700000000000", "第一段是毫秒");
        assert_eq!(parts[1], pid, "第二段必须是本进程 pid");
        assert_eq!(parts[2], "0", "第三段是进程内序号");
        assert_eq!(parts[3], "Read.txt");

        // 工具名里的非法字符照旧过滤（MCP 工具名形如 `mcp__x`）。
        assert_eq!(
            spill_file_name(1, 2, "mcp__x/y"),
            format!("1-{pid}-2-mcp__x_y.txt")
        );
    }

    // ── CMD-028 P0-6：Windows 大小写不敏感路径守卫 ──────────────────

    /// 三条都要钉住：大小写、`\\?\` 前缀、组件边界（`D:\a\bc` 不属于 `D:\a\b`）。
    ///
    /// 这是**门禁**，不是格式化：误判的两个方向都有实际后果 ——
    /// 判「不在」会把该放行的拒掉，判「在」会放越界写。
    #[test]
    fn path_is_within_is_case_insensitive_and_prefix_safe() {
        let root = Path::new(r"D:\Work\Proj");
        // ① 大小写：NTFS 是大小写不敏感的
        assert!(path_is_within(Path::new(r"D:\WORK\PROJ\src\a.rs"), root));
        assert!(path_is_within(Path::new(r"d:\work\proj"), root), "根自身也算在内");
        // ② 扩展长度前缀（canonicalize 在 Windows 上就返回这个形态）
        assert!(path_is_within(Path::new(r"\\?\D:\Work\Proj\x.txt"), root));
        assert!(
            path_is_within(Path::new(r"D:\Work\Proj\x.txt"), Path::new(r"\\?\D:\Work\Proj")),
            "反向（根带前缀、路径不带）同样要成立"
        );
        // ③ 组件边界：`Proj2` / `ProjX` 不是子树
        assert!(!path_is_within(Path::new(r"D:\Work\Proj2\a.rs"), root));
        assert!(!path_is_within(Path::new(r"D:\Work\ProjX"), root));
        // ④ 空根 = 没配 ⇒ 一律不认（否则「没配」会变成「全放行」）
        assert!(!path_is_within(Path::new(r"D:\Work\Proj\a"), Path::new("")));
        // ⑤ 反斜杠 / 正斜杠混写归一后仍要成立
        assert!(path_is_within(Path::new("D:/Work/Proj/a.rs"), root));
    }

    /// `deny_read_dirs` 的判据必须与 `guard()` **同源**（同一个 `path_is_within`）。
    /// 原来两边各自 `starts_with`，`D:\ws\PetModels` vs `d:\ws\petmodels\model.json`
    /// 就是一次完整的绕过。
    #[test]
    fn deny_read_dirs_is_case_insensitive() {
        let deny = vec![
            PathBuf::from(r"D:\ws\PetModels"),
            PathBuf::from(r"D:\ws\Secrets"),
        ];
        let hit = in_deny_read_dirs(&deny, Path::new(r"d:\WS\petmodels\a\model.model3.json"));
        assert!(hit.is_some(), "禁读目录必须大小写不敏感地命中");
        assert!(in_deny_read_dirs(&deny, Path::new(r"D:\WS\SECRETS\k.txt")).is_some());
        assert!(in_deny_read_dirs(&deny, Path::new(r"D:\ws\PetModelsX\k.txt")).is_none());
        assert!(in_deny_read_dirs(&deny, Path::new(r"D:\ws\other\k.txt")).is_none());
        // 空目录项被跳过，不产生「全命中」
        assert!(in_deny_read_dirs(&[PathBuf::from("")], Path::new(r"D:\a\b")).is_none());
    }

    /// `guard()` 在工作区锁定下用同一套判据。
    #[test]
    fn guard_accepts_case_variants_of_the_workspace() {
        let mut ctx = test_ctx();
        ctx.locked = true;
        ctx.cwd = PathBuf::from(r"D:\Work\Proj");
        assert!(guard(&ctx, Path::new(r"d:\work\proj\src\lib.rs")).is_ok());
        assert!(guard(&ctx, Path::new(r"D:\Work\Elsewhere\a.rs")).is_err());
        // `--add-dir` 同样大小写不敏感
        ctx.add_dirs = vec![PathBuf::from(r"D:\Shared")];
        assert!(guard(&ctx, Path::new(r"d:\shared\a.rs")).is_ok());
        // 未锁定 ⇒ 一律放行（默认档位，行为不变）
        ctx.locked = false;
        assert!(guard(&ctx, Path::new(r"D:\anywhere\a.rs")).is_ok());
    }

    // ── CMD-028 P0-7：Glob / Grep 边界 ─────────────────────────────

    /// `..` 逃出搜索根：必须拒绝，且**不是**只靠「拼出来的字符串以 base 开头」判。
    #[test]
    fn glob_rejects_patterns_that_escape_the_root() {
        let mut ctx = test_ctx();
        ctx.cwd = std::env::temp_dir();
        ctx.locked = true;
        let err = glob(&ctx, &json!({ "pattern": "../../**/*.rs" })).unwrap_err();
        assert!(err.contains("escapes the search root"), "实得：{err}");
        // 绝对模式指向 workspace 之外
        let err = glob(&ctx, &json!({ "pattern": r"C:\Windows\**\*.exe" })).unwrap_err();
        assert!(err.contains("Access denied") || err.contains("escapes"), "实得：{err}");
    }

    /// deny 目录里的文件**不进** Glob 的结果（逐条出口复判）。
    #[test]
    fn glob_skips_deny_dirs_and_says_so() {
        let dir = std::env::temp_dir().join(format!("lunac-glob-deny-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let secret = dir.join("private");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("key.txt"), "x").unwrap();
        fs::write(dir.join("open.txt"), "y").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        ctx.deny_read_dirs = vec![secret.clone()];
        let out = glob(&ctx, &json!({ "pattern": "**/*.txt" })).unwrap();
        assert!(out.contains("open.txt"), "正常文件必须出现：{out}");
        assert!(!out.contains("key.txt"), "禁读目录里的文件不该出现：{out}");
        assert!(out.contains("禁读目录"), "跳过必须说出来：{out}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `walk` 在**下沉之前**剪掉 deny 子树：否则一棵巨大 deny 目录会把
    /// `MAX_ENTRIES * 5` 的名额吃光，合法目录里的文件一个都扫不到。
    #[test]
    fn walk_prunes_deny_subtrees_before_descending() {
        let dir = std::env::temp_dir().join(format!("lunac-walk-deny-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let blocked = dir.join("blocked");
        fs::create_dir_all(blocked.join("deep")).unwrap();
        for i in 0..20 {
            fs::write(blocked.join("deep").join(format!("f{i}.txt")), "x").unwrap();
        }
        fs::write(dir.join("ok.txt"), "y").unwrap();

        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let mut pruned_deny = 0usize;
        walk(
            &dir,
            0,
            &mut files,
            &mut dirs,
            std::slice::from_ref(&blocked),
            &mut pruned_deny,
        );
        assert_eq!(files.len(), 1, "只该看到 ok.txt：{files:?}");
        assert_eq!(pruned_deny, 1, "整棵被剪掉的禁读子树要计数");
        assert!(
            !dirs.iter().any(|d| d.ends_with("blocked") || d.ends_with("deep")),
            "被剪掉的子树不该出现在扫描目录表里：{dirs:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// E8：大工作区默认根下必须跳过 `backups` / `_attic` / `toolchains` / `node_modules` /
    /// `target` / `dist` / `build` / `.cache` / `.next` / `__pycache__` / `.git`；但用户把
    /// `path` 显式指进其中时仍能搜到（备份排查是真实需求，不能一刀切封死）。
    #[test]
    fn grep_and_glob_skip_high_noise_dirs_unless_path_is_explicit() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-e8-noise-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        let noise = [
            "backups",
            "_attic",
            "toolchains",
            "node_modules",
            "target",
            "dist",
            "build",
            ".cache",
            ".next",
            "__pycache__",
            ".git",
        ];
        for (i, name) in noise.iter().enumerate() {
            let sub = dir.join(name).join("nested");
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join(format!("noise{i}.ts")), "needle\n").unwrap();
            fs::write(sub.join(format!("noise{i}.js")), "needle\n").unwrap();
        }
        // 需求书里的四个固定夹具：备份 / 归档 / 依赖 / 真源码。
        fs::create_dir_all(dir.join("backups")).unwrap();
        fs::write(dir.join("backups").join("old.ts"), "needle\n").unwrap();
        fs::create_dir_all(dir.join("_attic")).unwrap();
        fs::write(dir.join("_attic").join("legacy.ts"), "needle\n").unwrap();
        fs::create_dir_all(dir.join("node_modules").join("pkg")).unwrap();
        fs::write(
            dir.join("node_modules").join("pkg").join("index.js"),
            "needle\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src").join("real.ts"), "needle\n").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        // 默认根（无 path）：只命中 src/real.ts。
        let grep_out = grep(&ctx, &json!({ "pattern": "needle" })).unwrap();
        assert!(grep_out.contains("real.ts"), "正常源码必须命中：{grep_out}");
        for skipped in ["old.ts", "legacy.ts", "index.js"] {
            assert!(
                !grep_out.contains(skipped),
                "默认 Grep 不得搜出 {skipped}：{grep_out}"
            );
        }
        for name in noise {
            assert!(
                !grep_out.contains(&format!("{name}{}", std::path::MAIN_SEPARATOR)),
                "默认 Grep 不得扫进 {name}：{grep_out}"
            );
        }
        let glob_out = glob(&ctx, &json!({ "pattern": "**/*.ts" })).unwrap();
        assert!(glob_out.contains("real.ts"), "正常源码必须命中：{glob_out}");
        for skipped in ["old.ts", "legacy.ts"] {
            assert!(
                !glob_out.contains(skipped),
                "默认 Glob 不得列出 {skipped}：{glob_out}"
            );
        }
        for name in noise {
            assert!(
                !glob_out.contains(&format!("{name}{}", std::path::MAIN_SEPARATOR)),
                "默认 Glob 不得扫进 {name}：{glob_out}"
            );
        }
        // `node_modules/pkg/index.js` 这种真实重目录同样被跳过。
        assert!(
            !glob(&ctx, &json!({ "pattern": "**/*.js" }))
                .unwrap()
                .contains("index.js"),
            "默认 Glob 不得列出 node_modules 里的文件"
        );

        // 显式 path 指进噪声目录：必须允许搜索（否则备份/工具链排障无从下手）。
        let backups = dir.join("backups");
        let explicit = grep(
            &ctx,
            &json!({ "pattern": "needle", "path": backups.display().to_string() }),
        )
        .unwrap();
        assert!(explicit.contains("old.ts"), "显式 path 必须能搜备份：{explicit}");
        let explicit_glob = glob(
            &ctx,
            &json!({ "pattern": "**/*.ts", "path": backups.display().to_string() }),
        )
        .unwrap();
        assert!(
            explicit_glob.contains("old.ts"),
            "显式 path 必须能列备份：{explicit_glob}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// E8：工具链目录 `rc=5` 受限时，失败命令尾部必须出现一行事实提示；成功的普通命令
    /// 不附加（避免每轮刷噪音）；没有受限目录时也绝不附加。
    #[test]
    fn toolchain_blocked_hint_only_on_failure_with_blocked_dirs() {
        let blocked = vec![
            PathBuf::from(r"C:\Program Files\nodejs"),
            PathBuf::from(r"D:\Git\cmd"),
        ];
        let failed = "exit code: 1\n'node' is not recognized as an internal or external command";
        let hint = toolchain_blocked_hint(failed, Some(1), &blocked)
            .expect("失败且存在受限目录时必须给出提示");
        assert!(hint.contains("[sandbox-hint]"), "{hint}");
        assert!(hint.contains("Program Files"), "要写出受限目录：{hint}");
        assert!(hint.contains("electron.exe"), "要明确禁止绕行：{hint}");
        assert!(hint.contains("node/npm/git"), "要给出正确的下一步：{hint}");

        // 退出码 0 且输出正常：即使有受限目录也不附加。
        assert!(toolchain_blocked_hint("exit code: 0\nhello", Some(0), &blocked).is_none());
        // 命令失败但根本没有受限目录：不凭空甩锅给沙箱。
        assert!(toolchain_blocked_hint(failed, Some(1), &[]).is_none());
        // 输出里出现命令未找到（即使退出码为 0）也算受限事实。
        assert!(
            toolchain_blocked_hint("CommandNotFoundException: git", Some(0), &blocked).is_some()
        );
    }

    /// 截断必须**说出来**（原来 `break` 之后什么都不说，模型以为「就这么多命中」）。
    #[test]
    fn grep_reports_truncation() {
        let dir = std::env::temp_dir().join(format!("lunac-grep-trunc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut body = String::new();
        for _ in 0..(MAX_ENTRIES + 50) {
            body.push_str("needle line\n");
        }
        fs::write(dir.join("big.txt"), body).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        let out = grep(&ctx, &json!({ "pattern": "needle", "path": dir.display().to_string() }))
            .unwrap();
        assert!(out.contains("truncated at"), "截断必须可见：{}", &out[out.len().saturating_sub(200)..]);
        let _ = fs::remove_dir_all(&dir);
    }

    // ── CMD-028 P1-27：只读档闸门 ─────────────────────────────────

    /// `SourceDiagnose` 会向来源站点发真实请求 ⇒ 只读档 / 计划相位必须问一次。
    #[test]
    fn source_diagnose_is_gated_in_read_only() {
        assert!(gated_in_read_only("SourceDiagnose"));
        assert!(gated_in_read_only("WebFetch"));
        // 纯本地只读工具不该被闸住（否则计划相位就没法看代码了）
        assert!(!gated_in_read_only("Read"));
        assert!(!gated_in_read_only("Grep"));
    }

    /// CMD-041：`ComputerUse` 的审批 / 档位契约。
    ///
    ///   · 要审批：它起真浏览器访问真网址、还会点按钮 / 打字（外部出口 + 真实操作）；
    ///   · 只读档仍要问（与 `WebBrowser` 同一列）：计划相位不许静默把请求打出去；
    ///   · 不进 `parallel_safe`：一个会话页面上的动作顺序有意义（点完再输入 ≠ 反过来），
    ///     而且它共享一条 CDP 连接。
    #[test]
    fn computer_use_approval_and_gating() {
        assert!(needs_approval("ComputerUse"), "ComputerUse 必须审批");
        assert!(gated_in_read_only("ComputerUse"), "只读档 / 计划相位也要问");
        assert!(!parallel_safe("ComputerUse"), "会话内的动作顺序有意义，必须串行");
        // 同族的 `WebBrowser` 保持原判据（别因为新工具改旧行为）。
        assert!(needs_approval("WebBrowser"));
        assert!(gated_in_read_only("WebBrowser"));
    }

    /// SetWorkspace（2026-12-01）：切换边界必须审批；只读档也要问；不能并行。
    #[test]
    fn set_workspace_approval_and_gating() {
        assert!(needs_approval("SetWorkspace"), "切换工作区必须审批");
        assert!(gated_in_read_only("SetWorkspace"), "只读档也要看到这张卡");
        assert!(!parallel_safe("SetWorkspace"), "切换是全局状态，必须串行");
    }

    // ── CMD-028 P1-28：UTF-8 BOM 与二进制判定 ─────────────────────

    /// `.ps1` / `.nsi` 的 BOM 必须保留（PowerShell 5.1 靠它判编码，丢了就中文乱码）；
    /// 没有 BOM 但含非 ASCII 时要**补一个**。
    #[test]
    fn write_preserves_bom_for_ps1_and_nsi() {
        let ps1 = Path::new("setup.ps1");
        let with_bom = "\u{feff}Write-Host '中文'\n".to_string();
        assert_eq!(
            normalize_write_content(ps1, &with_bom).unwrap(),
            with_bom,
            "带 BOM 的 .ps1 必须原样保留"
        );
        let out = normalize_write_content(ps1, "Write-Host '中文'\n").unwrap();
        assert!(out.starts_with('\u{feff}'), "无 BOM 的含非 ASCII .ps1 必须补 BOM");
        // 纯 ASCII 的 .ps1 不该被强行加 BOM（保持逐字节兼容）
        assert_eq!(
            normalize_write_content(ps1, "Write-Host 'hi'\n").unwrap(),
            "Write-Host 'hi'\n"
        );
        // .nsi 同理
        let nsi = Path::new("installer.nsi");
        assert_eq!(
            normalize_write_content(nsi, "\u{feff}Name \"安装\"\n").unwrap(),
            format!("\u{feff}Name \"安装\"\n")
        );
        // 其它扩展名仍然一律去 BOM（既有行为）
        assert_eq!(
            normalize_write_content(Path::new("a.rs"), "\u{feff}fn main() {}\n").unwrap(),
            "fn main() {}\n"
        );
        // .cmd 的非 ASCII 内容仍然拒绝
        assert!(normalize_write_content(Path::new("run.cmd"), "echo 你好").is_err());
    }

    /// UTF-16LE 文本不能被判成二进制（`Set-Content -Encoding Unicode` 的默认产物）。
    #[test]
    fn utf16_text_is_not_binary() {
        // "hello world" 的 UTF-16LE（无 BOM）
        let le: Vec<u8> = "hello world"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert!(!is_binary(&le), "UTF-16LE 是文本");
        let with_bom: Vec<u8> = std::iter::once(0xFFu8)
            .chain(std::iter::once(0xFE))
            .chain(le.iter().copied())
            .collect();
        assert!(!is_binary(&with_bom));
        assert_eq!(detect_text_encoding(&with_bom), TextEncoding::Utf16Le);
        assert_eq!(decode_utf16(&with_bom, false), "hello world");
        // 高偏移处的 NUL 不再让整文件被判二进制（原来是 8KB 采样内的单个 NUL）
        let mut mostly_text = vec![b'a'; 9000];
        mostly_text.push(0);
        assert!(!is_binary(&mostly_text), "零星 NUL 不该一票否决");
        // 真二进制仍然要判出来：大量控制字节（真二进制绝不会是「零星几个」）
        assert!(is_binary(&[0x01u8, 0x02, 0x03, 0x04].repeat(1024)));
        // 全 NUL 的二进制（稀疏文件头部 / 零填充）同样要判出来
        assert!(is_binary(&[0u8; 4096]));
    }

    /// 原子写：写完内容完整、同目录里不留临时文件。
    #[test]
    fn write_atomic_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("lunac-write-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.txt");
        fs::write(&target, "old-content").unwrap();
        write_atomic(&target, b"new-content").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new-content");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件必须被 rename 掉：{leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `run_git` 必须清掉继承式 `GIT_*`：否则 `EnterWorktree` 会在**另一个仓**里动手。
    ///
    /// 断言的是「结果不再指向那个被塞进来的仓」，而不是「一定返回 `dir` 的路径」——
    /// 后者取决于父进程 `GIT_DIR` 的形状（git 对 `GIT_DIR` + `env_remove` 的组合有
    /// 自己的一套行为），而**本函数要保证的只是前者**：外部环境不能决定动哪个仓。
    #[test]
    fn run_git_ignores_inherited_git_dir() {
        let dir = std::env::temp_dir().join(format!("lunac-git-env-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|o| !o.status.success())
            .unwrap_or(true)
        {
            let _ = fs::remove_dir_all(&dir);
            return; // 环境里没有 git ⇒ 这条用例无从验证（不假装通过）
        }
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        if status.map(|s| !s.success()).unwrap_or(true) {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        // 父进程环境里塞一个指向别处的 GIT_DIR。/ 内部就是「清掉 GIT_*」的 断言。
        let elsewhere = std::env::temp_dir().join(format!("lunac-git-other-{}", std::process::id()));
        std::env::set_var("GIT_DIR", &elsewhere);
        let out = run_git(&dir, &["rev-parse", "--show-toplevel"]);
        std::env::remove_var("GIT_DIR");
        let elsewhere_s = elsewhere.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
        match out {
            // 清掉了 ⇒ 不会拿到那个外部目录（可能报错、也可能返回 dir，两者都合格）
            Ok(top) => assert!(
                !top.to_ascii_lowercase().replace('/', "\\").starts_with(&elsewhere_s),
                "必须无视继承来的 GIT_DIR，实得 {top}"
            ),
            // 报错也算「没有跟着 GIT_DIR 走」（本用例的判据是「不被外部环境劫持」）
            Err(e) => assert!(
                !e.to_ascii_lowercase().replace('/', "\\").contains(&elsewhere_s),
                "错误信息里不该出现那个外部目录：{e}"
            ),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// `AskUserQuestion` 的工具描述必须要求「先给一段可见上下文」（2026-11-03，§待办 1-10）。
    ///
    /// 工具描述是模型唯一能看到的调用纪律；措辞丢了，就等于没这条规则 —— 用户又会只看到
    /// 一张孤立的提问卡。
    #[test]
    fn ask_user_question_requires_a_visible_summary_first() {
        let tools = defs(&[]);
        let ask = tools
            .iter()
            .find(|tool| tool.get("name").and_then(|value| value.as_str()) == Some("AskUserQuestion"))
            .expect("AskUserQuestion 必须在默认工具集里");
        let description = ask
            .get("description")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        assert!(
            description.contains("Before calling it"),
            "描述里没写「调用之前先输出一段上下文」"
        );
        assert!(
            description.contains("visible reply"),
            "没要求写进可见正文（thinking 块默认收起，用户看不到）"
        );
    }

    /// 只验证档位判据的最小上下文：不碰磁盘，两个标志都由测试自己摆。
    fn test_ctx() -> Ctx {
        Ctx {
            cwd: PathBuf::from("."),
            add_dirs: Vec::new(),
            read_only: false,
            locked: false,
            deny_read_dirs: Vec::new(),
            // 单测默认不在 worktree 里（有效工作目录 = cwd）：`effective_cwd` 返回 `.`。
            worktree: Arc::new(Mutex::new(None)),
            workspace: Arc::new(Mutex::new(None)),
            plan_phase: Arc::new(AtomicBool::new(false)),
            // 单测不装实时回传：drain 的行为回到「只读干管道」。
            // 实时控制（后台运行 / 停止）同样不装 —— `None` 时 `run_shell` 的循环里那
            // 两个标志一次都不会被读到，行为与改造前逐字节一致。
            tool_output: None,
            shell_control: None,
            // CMD-053 的用例自己建一份 `Arc<AtomicBool>` 装进控制块，见
            // `shell_control_is_stopped_honors_turn_cancel`。
            // 单测默认全局作用域；需要桌宠作用域时由用例自己摆（见 main.rs 的作用域注入）。
            memory_scope: MemoryScope::Global,
            // 单测默认不在任何技能命名空间里（技能 fork 才置位）。
            skill_scope: None,
            // 每个测试上下文各自一份读缓存，避免用例之间串状态。
            read_cache: Default::default(),
        read_seq: Default::default(),
            read_ledger: Default::default(),
            session_allowed_roots: Default::default(),
        }
    }

    // ── Wave 2 P-CLEAN-1：冻结前缀 ToolGateway ─────────────────────

    #[test]
    fn tool_gateway_schema_is_frozen_and_minimal() {
        let def = tool_gateway_def();
        assert_eq!(def["name"], "ToolGateway");
        let props = &def["input_schema"]["properties"];
        assert_eq!(props["op"]["enum"], json!(["help", "call"]));
        assert_eq!(props["tool"]["type"], "string");
        assert_eq!(props["args"]["type"], "object");
        assert_eq!(def["input_schema"]["required"], json!(["op", "tool"]));
    }

    #[test]
    fn tool_gateway_help_looks_up_the_full_registry() {
        let read = tool_gateway_help("Read").expect("Read must be in the registry");
        assert!(read.contains("Tool: Read"), "{read}");
        assert!(read.contains("file_path"), "{read}");
        let glob = tool_gateway_help(" glob ").expect("case/space-insensitive lookup");
        assert!(glob.contains("Tool: Glob"), "{glob}");
        assert!(tool_gateway_help("ToolGateway").unwrap().contains("op"));
        assert!(tool_gateway_help("NoSuchTool").is_none());
    }

    #[test]
    fn tool_gateway_help_and_recursion_are_safe() {
        let ctx = test_ctx();
        let help = run(
            &ctx,
            "ToolGateway",
            &json!({ "op": "help", "tool": "Glob" }),
        )
        .expect("help must succeed");
        assert!(help.contains("Tool: Glob"), "{help}");

        let recursive = run(
            &ctx,
            "ToolGateway",
            &json!({ "op": "call", "tool": "ToolGateway", "args": {} }),
        )
        .expect_err("recursive gateway calls must be rejected");
        assert!(recursive.contains("recursive"), "{recursive}");

        let bad_args = run(
            &ctx,
            "ToolGateway",
            &json!({ "op": "call", "tool": "Read", "args": "nope" }),
        )
        .expect_err("args must be an object");
        assert!(bad_args.contains("JSON object"), "{bad_args}");
    }

    // ── Wave 3 P-TERM-1：PTY 会话工具只走 ToolGateway ───────────────

    #[test]
    fn terminal_tools_are_gateway_only_and_reachable() {
        let pty_tools = [
            "TerminalStart",
            "TerminalWrite",
            "TerminalRead",
            "TerminalResize",
            "TerminalStop",
        ];
        let all = names(&defs(&[]));
        for name in pty_tools {
            assert!(
                all.contains(&name.to_string()),
                "{name} must be in the tool registry so ToolGateway can find it"
            );
            assert!(
                tool_gateway_help(name).is_some(),
                "ToolGateway(op=help) must expose {name}"
            );
            assert!(
                !crate::harness::CLEAN_CORE_TOOL_NAMES.contains(&name),
                "{name} must NOT bloat the frozen CleanCore top-level array"
            );
        }
        // Command-shaped actions require the approval gate.
        for name in ["TerminalStart", "TerminalWrite", "TerminalStop"] {
            assert!(needs_approval(name), "{name} must require approval");
            assert!(gated_in_read_only(name), "{name} must ask in read-only mode");
        }
        assert!(!needs_approval("TerminalRead"));
        assert!(!needs_approval("TerminalResize"));

        let mut clean = defs(&[]);
        crate::harness::ToolProfile::CleanCore.retain(&mut clean);
        let clean_names = names(&clean);
        for name in pty_tools {
            assert!(
                !clean_names.contains(&name.to_string()),
                "{name} leaked into CleanCore's frozen prefix"
            );
        }
    }

    // ── Wave 4 P-M4-DIFFUSE-1：SemanticSearch 只走 ToolGateway ──────

    #[test]
    fn semantic_search_tool_schema_help_and_gateway_dispatch() {
        let all = defs(&[]);
        let def = all
            .iter()
            .find(|def| def["name"] == "SemanticSearch")
            .expect("SemanticSearch must be in the built-in registry");
        assert_eq!(def["input_schema"]["required"], json!(["query"]));
        assert_eq!(
            def["input_schema"]["properties"]["source"]["enum"],
            json!(["code", "memory", "image"])
        );
        assert_eq!(
            def["input_schema"]["properties"]["limit"]["type"],
            "integer"
        );
        assert!(
            tool_gateway_help("SemanticSearch").is_some(),
            "ToolGateway(op=help) must expose SemanticSearch"
        );
        assert!(
            !crate::harness::CLEAN_CORE_TOOL_NAMES.contains(&"SemanticSearch"),
            "SemanticSearch must NOT bloat the frozen CleanCore top-level array"
        );
        let mut clean = defs(&[]);
        crate::harness::ToolProfile::CleanCore.retain(&mut clean);
        assert!(
            !names(&clean).contains(&"SemanticSearch".to_string()),
            "SemanticSearch leaked into CleanCore's frozen prefix"
        );

        // daemon 环境变量未设置：ToolGateway(op=call) 必须真正落到 SemanticSearch，
        // 并返回结构化提示（而不是 "Unknown tool" 或网络错误）。
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let saved_port = std::env::var("LUNAC_DAEMON_PORT").ok();
        let saved_token = std::env::var("LUNAC_DAEMON_TOKEN").ok();
        std::env::remove_var("LUNAC_DAEMON_PORT");
        std::env::remove_var("LUNAC_DAEMON_TOKEN");
        let ctx = test_ctx();
        let out = run(
            &ctx,
            "ToolGateway",
            &json!({
                "op": "call",
                "tool": "SemanticSearch",
                "args": { "query": "音频防爆音平滑" }
            }),
        )
        .expect("ToolGateway call must reach SemanticSearch");
        restore_env("LUNAC_DAEMON_PORT", saved_port);
        restore_env("LUNAC_DAEMON_TOKEN", saved_token);
        assert!(out.contains("daemon_env_unset"), "{out}");
        assert!(out.contains("LUNAC_DAEMON_PORT"), "{out}");

        // 参数校验：source 只接受 code / memory / image。
        let bad = semantic_search_with_daemon(
            &json!({ "query": "x", "source": "bogus" }),
            None,
            None,
        )
        .expect_err("bogus source must be rejected");
        assert!(bad.contains("source"), "{bad}");
        // `source = "image"` 必须通过校验（与 code / memory 并列），
        // 随后才因 daemon 环境变量未设置返回结构化提示。
        let image = semantic_search_with_daemon(
            &json!({ "query": "mascot-cat", "source": "image" }),
            None,
            None,
        )
        .expect("source=image must be accepted");
        assert!(image.contains("daemon_env_unset"), "{image}");
    }

    fn restore_env(name: &str, value: Option<String>) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn terminal_line_editor_and_ansi_snapshot_are_clean() {
        let mut line = String::new();
        assert_eq!(agent_line_input(&mut line, "abc\u{7f}d\r"), "abd\r\n");
        assert_eq!(agent_line_input(&mut line, "echo hi\n"), "echo hi\r\n");
        assert_eq!(
            strip_ansi("\u{1b}[31mred\u{1b}[0m 中文\r\n"),
            "red 中文\r\n"
        );
    }

    // ── R4：AI 写契约与自动审批零越界 ──────────────────────────────

    #[test]
    fn r4_write_guard_blocks_sensitive_paths_and_workspace_escape() {
        let dir = std::env::temp_dir().join(format!("lunac-r4-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        assert!(
            r4_guard_write(&ctx, "Write", &dir.join("ok.txt")).is_ok(),
            "绑定工作区内的普通写必须放行"
        );
        let outside = dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lunac-r4-outside.txt");
        // 界外写 = AskAlways：审批闸会强制问人；执行侧在“已批准”的前提下放行。
        let preflight = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": outside.to_string_lossy() }),
        );
        assert!(
            matches!(preflight, R4Preflight::Ask(_)),
            "工作区外写必须进入人工确认，实际 {preflight:?}"
        );
        assert!(
            r4_guard_write(&ctx, "Write", &outside).is_ok(),
            "执行侧只拦 Deny；Ask 由审批闸负责"
        );

        #[cfg(windows)]
        for target in [Path::new(r"C:\Windows\System32\drivers\etc\hosts")] {
            let why = r4_guard_write(&ctx, "Write", target)
                .expect_err("不可覆盖敏感路径必须拒");
            assert!(why.contains("r4:hard-protected"), "{target:?}: {why}");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r4_preflight_asks_outside_and_denies_credentials() {
        let dir = std::env::temp_dir().join(format!("lunac-r4-preflight-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let inside = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": dir.join("ok.txt").to_string_lossy() }),
        );
        assert_eq!(inside, R4Preflight::Allow, "工作区内写必须放行");

        let outside = dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lunac-r4-preflight-outside.txt");
        let ask = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": outside.to_string_lossy() }),
        );
        assert!(matches!(ask, R4Preflight::Ask(_)), "{ask:?}");

        let deny = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
        );
        assert!(matches!(deny, R4Preflight::Deny(_)), "{deny:?}");

        let outside_cmd = r4_preflight(&ctx, "Cmd", &json!({ "command": "dir D:\\" }));
        assert!(
            matches!(outside_cmd, R4Preflight::Ask(_)),
            "out-of-workspace read-only command must go to approval card: {outside_cmd:?}"
        );
        assert!(
            matches!(
                &outside_cmd,
                R4Preflight::Ask(reason) if r4_ask_is_outside_workspace(reason)
            ),
            "outside_workspace marker missing: {outside_cmd:?}"
        );
        let outside_ps = r4_preflight(&ctx, "PowerShell", &json!({ "command": "Get-ChildItem D:\\" }));
        assert!(
            matches!(outside_ps, R4Preflight::Ask(_)),
            "out-of-workspace PowerShell must go to approval card: {outside_ps:?}"
        );
        let outside_cmd_bypass = r4_preflight(
            &ctx,
            "Cmd",
            &json!({ "command": "dir D:\\", "bypass_sandbox": true }),
        );
        assert!(
            matches!(outside_cmd_bypass, R4Preflight::Ask(_)),
            "bypass_sandbox must still force a human card: {outside_cmd_bypass:?}"
        );
        let credential_cmd = r4_preflight(
            &ctx,
            "Cmd",
            &json!({ "command": r"type C:\Windows\System32\drivers\etc\hosts" }),
        );
        assert!(matches!(credential_cmd, R4Preflight::Deny(_)), "{credential_cmd:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// E8.5：敏感硬红线（`config\` / `Modules\` / `.ssh`）在**任何档位**
    /// （含 `bypassPermissions`）一律硬拦截 —— 连审批卡都不弹。
    #[test]
    fn e85_sensitive_redlines_deny_in_every_tier() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("e85-redline");
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        fs::create_dir_all(root.join("Modules")).unwrap();
        let _env = RootEnv::set(&root);
        let ctx = test_ctx();

        let config = root.join("config").join("ai").join("ai.json");
        let modules = root.join("Modules").join("plugin.dll");
        for path in [&config, &modules] {
            assert!(
                sensitive_hard_redline(path).is_some(),
                "{} 必须命中敏感硬红线",
                path.display()
            );
            assert!(
                r4_guard_write(&ctx, "Write", path).is_err(),
                "执行侧必须硬拒 {}",
                path.display()
            );
            for bypass in [false, true] {
                let write = r4_preflight_with_tier(
                    &ctx,
                    "Write",
                    &json!({ "file_path": path.to_string_lossy() }),
                    bypass,
                );
                assert!(
                    matches!(write, R4Preflight::Deny(_)),
                    "bypass={bypass} 写入 {} 必须 Deny，实际 {write:?}",
                    path.display()
                );
                let read = r4_preflight_with_tier(
                    &ctx,
                    "Read",
                    &json!({ "file_path": path.to_string_lossy() }),
                    bypass,
                );
                assert!(
                    matches!(read, R4Preflight::Deny(_)),
                    "bypass={bypass} 读取 {} 必须 Deny，实际 {read:?}",
                    path.display()
                );
            }
        }

        // 用户 `.ssh`：红线独立于安装根，任何档位都拒。
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let key = PathBuf::from(profile).join(".ssh").join("id_rsa");
            assert!(sensitive_hard_redline(&key).is_some(), ".ssh 必须命中红线");
            let denied = r4_preflight_with_tier(
                &ctx,
                "Write",
                &json!({ "file_path": key.to_string_lossy() }),
                true,
            );
            assert!(matches!(denied, R4Preflight::Deny(_)), "{denied:?}");
        }

        let _ = fs::remove_dir_all(&root);
    }

    /// E8.5：常规工作区外路径不再在执行阶段死锁在硬拒 ——
    /// 预检发 `Ask`（审批卡标注 `outside_workspace`），用户批准后 `Write` / `Read`
    /// 正常通过；完全放行档预检直接 `Allow`。`guard` 的默认严格语义保持不变。
    #[test]
    fn e85_outside_workspace_ask_then_approval_passes() {
        let base = std::env::temp_dir().join(format!("lunac-e85-outside-{}", std::process::id()));
        let ws = base.join("ws");
        let outside = base.join("outside");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        let target = outside.join("report.txt");
        let target_json = json!({ "file_path": target.to_string_lossy() });

        // 1) 默认档：预检发 Ask，并标注这是界外路径（前端 ApprovalDock 据此提示）。
        let ask = r4_preflight_with_tier(&ctx, "Write", &target_json, false);
        let reason = match &ask {
            R4Preflight::Ask(reason) => reason.clone(),
            other => panic!("界外写必须进审批，实际 {other:?}"),
        };
        assert!(r4_ask_is_outside_workspace(&reason), "{reason}");
        // Batch 2-3：非敏感的工作区外**只读**直接放行（不再弹无意义的跨目录只读卡）。
        let read_allow = r4_preflight_with_tier(&ctx, "Read", &target_json, false);
        assert_eq!(read_allow, R4Preflight::Allow, "{read_allow:?}");

        // 2) 执行阶段不再硬拒：审批通过后 write / read 都正常。
        let wrote = write(
            &ctx,
            &json!({ "file_path": target.to_string_lossy(), "content": "e85-ok" }),
        )
        .expect("审批通过后界外写必须落盘");
        assert!(wrote.contains("report.txt"), "{wrote}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "e85-ok");
        let text = read(&ctx, &target_json).expect("审批通过后界外读必须成功");
        assert!(text.contains("e85-ok"), "{text}");

        // 3) 完全放行档：常规界外路径直接放行（敏感红线 / 危险命令仍是 Deny）。
        assert_eq!(
            r4_preflight_with_tier(&ctx, "Write", &target_json, true),
            R4Preflight::Allow
        );
        assert_eq!(
            r4_preflight_with_tier(&ctx, "Read", &target_json, true),
            R4Preflight::Allow
        );

        // 4) 工作区内的默认严格校验不受影响：`guard` 照旧拒绝逃逸目录。
        assert!(guard(&ctx, &ws.join("inside.txt")).is_ok());
        assert!(
            guard(&ctx, &outside.join("other.txt")).is_err(),
            "guard 的严格语义必须保持不变"
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// Batch 2-3：**非敏感的工作区外只读直接放行**（`Read` / `Glob` / `Grep` 不再每张弹卡，
    /// 长期任务不被打断）；但两道不可逾越的硬红线仍在：敏感密钥目录（`config\` / `Modules\` /
    /// `.ssh`）与 `state\` / 系统 hosts 无论哪个档位都是 `Deny`，非敏感的界外**写入**仍是 `Ask`。
    #[test]
    fn outside_read_is_allowed_but_sensitive_redlines_still_deny() {
        // `r4_preflight_with_tier` 会读 `permissions.json`（按 `LUNAC_ROOT_DIR`）⇒ 与改
        // env 的用例串行（`ENV_TEST_LOCK`），避免并行时读到对方摆的权限表。
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("outside-read");
        // 工作区与界外目录都落在**安装根之外**（放在安装树里的话，写入会被
        // `r4:immutable:install-tree` 判成 Deny，验不到「常规界外写 = Ask」）。
        let base = std::env::temp_dir().join(format!("lunac-outside-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("elsewhere");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        fs::create_dir_all(root.join("Modules")).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        let outside_file = outside.join("notes.md");
        fs::write(&outside_file, "hello").unwrap();
        // 非敏感界外只读：默认档与放行档都是 Allow（零弹卡）。
        for tier in [false, true] {
            for (tool, input) in [
                ("Read", json!({ "file_path": outside_file.to_string_lossy() })),
                ("Glob", json!({ "path": outside.to_string_lossy() })),
                ("Grep", json!({ "path": outside.to_string_lossy(), "pattern": "hello" })),
            ] {
                let verdict = r4_preflight_with_tier(&ctx, tool, &input, tier);
                assert_eq!(
                    verdict,
                    R4Preflight::Allow,
                    "tier={tier} 非敏感界外只读 {tool} 必须直接放行，实际 {verdict:?}"
                );
            }
        }

        // 界外**写入**：默认档仍走人工确认（带 outside_workspace 标注），完全放行档才直放。
        let write_input = json!({ "file_path": outside.join("out.txt").to_string_lossy() });
        let ask = r4_preflight_with_tier(&ctx, "Write", &write_input, false);
        match &ask {
            R4Preflight::Ask(reason) => assert!(r4_ask_is_outside_workspace(reason), "{reason}"),
            other => panic!("界外写默认档必须 Ask，实际 {other:?}"),
        }
        assert_eq!(
            r4_preflight_with_tier(&ctx, "Write", &write_input, true),
            R4Preflight::Allow,
            "完全放行档下常规界外写直接放行"
        );

        // 硬红线 ①：敏感密钥目录 —— 读与写、两个档位，一律 Deny（连卡都不弹）。
        let secrets = [
            root.join("config").join("ai").join("ai.json"),
            root.join("Modules").join("plugin.dll"),
        ];
        for path in &secrets {
            for tier in [false, true] {
                for (tool, input) in [
                    ("Read", json!({ "file_path": path.to_string_lossy() })),
                    ("Glob", json!({ "path": path.parent().unwrap().to_string_lossy() })),
                    ("Grep", json!({ "path": path.parent().unwrap().to_string_lossy(), "pattern": "key" })),
                    ("Write", json!({ "file_path": path.to_string_lossy() })),
                ] {
                    let verdict = r4_preflight_with_tier(&ctx, tool, &input, tier);
                    assert!(
                        matches!(verdict, R4Preflight::Deny(_)),
                        "tier={tier} 敏感红线 {tool} {} 必须 Deny，实际 {verdict:?}",
                        path.display()
                    );
                }
            }
        }

        // 硬红线 ②：宿主独占 `state\` 与系统 hosts 仍是 Deny（界外只读的放行不得漏到它们）。
        for tier in [false, true] {
            let state = r4_preflight_with_tier(
                &ctx,
                "Read",
                &json!({ "file_path": root.join("state").join("chat.db").to_string_lossy() }),
                tier,
            );
            assert!(matches!(state, R4Preflight::Deny(_)), "tier={tier}: {state:?}");
            let hosts = r4_preflight_with_tier(
                &ctx,
                "Read",
                &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
                tier,
            );
            assert!(matches!(hosts, R4Preflight::Deny(_)), "tier={tier}: {hosts:?}");
        }

        // 硬红线 ③：`CMD_BLACKLIST` 与毁灭命令在任何档位依旧 Deny（越权命令绝不自动放行）。
        fs::write(
            root.join("config").join("permissions.json"),
            r#"{ "commandBlacklist": ["rm -rf"] }"#,
        )
        .unwrap();
        for tier in [false, true] {
            let blacklisted = r4_preflight_with_tier(
                &ctx,
                "Cmd",
                &json!({ "command": "rm -rf /tmp/x" }),
                tier,
            );
            assert!(matches!(blacklisted, R4Preflight::Deny(_)), "tier={tier}: {blacklisted:?}");
            let dangerous = r4_preflight_with_tier(
                &ctx,
                "Cmd",
                &json!({ "command": r"Remove-Item -Recurse -Force C:\Windows\System32" }),
                tier,
            );
            assert!(matches!(dangerous, R4Preflight::Deny(_)), "tier={tier}: {dangerous:?}");
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }

    /// 把 `LUNAC_ROOT_DIR` 临时指向一个测试根；`Drop` 时恢复原值（env 测试串行）。
    struct RootEnv {
        previous: Option<std::ffi::OsString>,
    }

    impl RootEnv {
        fn set(root: &Path) -> Self {
            let previous = std::env::var_os("LUNAC_ROOT_DIR");
            std::env::set_var("LUNAC_ROOT_DIR", root);
            Self { previous }
        }
    }

    impl Drop for RootEnv {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("LUNAC_ROOT_DIR", value),
                None => std::env::remove_var("LUNAC_ROOT_DIR"),
            }
        }
    }

    fn r4_test_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-r4-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// A-R4-1：预检必须覆盖只读工具、网络工具与 SandboxExec，不只写类工具。
    #[test]
    fn r4_preflight_covers_read_network_mcp_and_sandbox_exec() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("preflight-all");
        let ws = root.join("workspace").join("default");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        // 默认工作区内写 / 读：零误拦。
        assert_eq!(
            r4_preflight(
                &ctx,
                "Write",
                &json!({ "file_path": ws.join("a.md").to_string_lossy() })
            ),
            R4Preflight::Allow
        );
        assert_eq!(
            r4_preflight(
                &ctx,
                "Read",
                &json!({ "file_path": ws.join("a.md").to_string_lossy() })
            ),
            R4Preflight::Allow
        );

        // state/ 与凭据：读也硬拒（以前只有写类过预检）。
        let state_read = r4_preflight(
            &ctx,
            "Read",
            &json!({ "file_path": root.join("state").join("chat.db").to_string_lossy() }),
        );
        assert!(matches!(state_read, R4Preflight::Deny(_)), "{state_read:?}");
        let state_glob = r4_preflight(
            &ctx,
            "Glob",
            &json!({ "path": root.join("state").to_string_lossy() }),
        );
        assert!(matches!(state_glob, R4Preflight::Deny(_)), "{state_glob:?}");
        let hosts = r4_preflight(
            &ctx,
            "Read",
            &json!({ "file_path": r"C:\Windows\System32\drivers\etc\hosts" }),
        );
        assert!(matches!(hosts, R4Preflight::Deny(_)), "{hosts:?}");

        // 没有 permissions.json 时网络工具不新增误拦。
        let fetch_ok = r4_preflight(
            &ctx,
            "WebFetch",
            &json!({ "url": "https://example.com/doc" }),
        );
        assert_eq!(fetch_ok, R4Preflight::Allow);

        fs::write(
            root.join("config").join("permissions.json"),
            r#"{
                "outsideRead": "deny",
                "outsideWrite": "deny",
                "networkMode": "deny_all"
            }"#,
        )
        .unwrap();

        let fetch_denied = r4_preflight(
            &ctx,
            "WebFetch",
            &json!({ "url": "https://example.com/doc" }),
        );
        assert!(matches!(fetch_denied, R4Preflight::Deny(_)), "{fetch_denied:?}");
        let search_denied =
            r4_preflight(&ctx, "WebSearch", &json!({ "query": "anything" }));
        assert!(matches!(search_denied, R4Preflight::Deny(_)), "{search_denied:?}");
        let mcp_denied = r4_preflight(
            &ctx,
            "mcp__demo__fetch",
            &json!({ "url": "https://example.com/x" }),
        );
        assert!(matches!(mcp_denied, R4Preflight::Deny(_)), "{mcp_denied:?}");
        let cu_denied = r4_preflight(
            &ctx,
            "ComputerUse",
            &json!({ "action": "navigate", "url": "https://example.com/" }),
        );
        assert!(matches!(cu_denied, R4Preflight::Deny(_)), "{cu_denied:?}");

        let outside = std::env::temp_dir().join(format!(
            "lunac-r4-outside-write-{}.txt",
            std::process::id()
        ));
        let outside_write = r4_preflight(
            &ctx,
            "Write",
            &json!({ "file_path": outside.to_string_lossy() }),
        );
        assert!(matches!(outside_write, R4Preflight::Deny(_)), "{outside_write:?}");

        // 项目级 protected_paths 可以收紧工作区内部路径。
        let project_dir = ws.join(".lunac");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            project_dir.join("permissions.json"),
            format!(
                r#"{{"protectedPaths":["{}"]}}"#,
                ws.join("secret.txt").to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        let protected = r4_preflight(
            &ctx,
            "Read",
            &json!({ "file_path": ws.join("secret.txt").to_string_lossy() }),
        );
        assert!(matches!(protected, R4Preflight::Deny(_)), "{protected:?}");

        // SandboxExec：危险命令硬拒；full-access / network / bypass 都需要人工确认。
        let dangerous = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": r"Remove-Item -Recurse -Force C:\Windows\System32" }),
        );
        assert!(matches!(dangerous, R4Preflight::Deny(_)), "{dangerous:?}");
        let full = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": "dir", "mode": "full-access" }),
        );
        assert!(matches!(full, R4Preflight::Ask(_)), "{full:?}");
        let bypass = r4_preflight(
            &ctx,
            "Cmd",
            &json!({ "command": "dir", "bypass_sandbox": true }),
        );
        assert!(matches!(bypass, R4Preflight::Ask(_)), "{bypass:?}");
        let network = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": "ping example.com", "network": true }),
        );
        assert!(matches!(network, R4Preflight::Ask(_)), "{network:?}");

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_file(&outside);
    }

    /// M5 `permissions.json` 两层合并：项目级默认只能收紧，global `allowRelax` 才放宽。
    #[test]
    fn permissions_json_merges_global_and_project_conservatively() {
        let root = r4_test_root("permissions-merge");
        let global = root.join("config").join("permissions.json");
        let project = root.join(".lunac").join("permissions.json");
        fs::create_dir_all(global.parent().unwrap()).unwrap();
        fs::create_dir_all(project.parent().unwrap()).unwrap();
        fs::write(
            &global,
            r#"{
                "allowRelax": false,
                "outsideRead": "allow",
                "outsideWrite": "deny",
                "networkMode": "allowlist",
                "networkAllowDomains": ["example.com"],
                "commandWhitelist": ["cargo test"],
                "commandBlacklist": ["curl evil"],
                "protectedPaths": ["C:\\global-secret"]
            }"#,
        )
        .unwrap();
        fs::write(
            &project,
            r#"{
                "outsideRead": "allow",
                "outsideWrite": "allow",
                "networkMode": "allow_all",
                "networkAllowDomains": ["evil.com"],
                "commandWhitelist": ["python"],
                "commandBlacklist": ["rm -rf"],
                "protectedPaths": ["C:\\project-secret"]
            }"#,
        )
        .unwrap();

        let merged =
            r4_merge_permissions(r4_read_policy_file(&global), r4_read_policy_file(&project))
                .expect("permissions.json present");
        assert_eq!(merged.outside_read, Some(r4_zones::Access::Allow));
        assert_eq!(
            merged.outside_write,
            Some(r4_zones::Access::Deny),
            "project cannot relax outsideWrite without allowRelax"
        );
        assert_eq!(merged.network_mode, Some(R4NetworkMode::Allowlist));
        assert!(!merged.network_allow_domains.iter().any(|d| d == "evil.com"));
        assert!(merged.command_whitelist.iter().any(|c| c == "cargo test"));
        assert!(!merged.command_whitelist.iter().any(|c| c == "python"));
        assert!(merged.command_blacklist.iter().any(|c| c == "curl evil"));
        assert!(merged.command_blacklist.iter().any(|c| c == "rm -rf"));
        assert!(merged.protected_paths.iter().any(|p| p == "C:\\global-secret"));
        assert!(merged.protected_paths.iter().any(|p| p == "C:\\project-secret"));

        fs::write(
            &global,
            r#"{
                "allowRelax": true,
                "outsideRead": "allow",
                "outsideWrite": "deny",
                "networkMode": "allowlist",
                "networkAllowDomains": ["example.com"],
                "commandWhitelist": ["cargo test"],
                "commandBlacklist": ["curl evil"],
                "protectedPaths": ["C:\\global-secret"]
            }"#,
        )
        .unwrap();
        let relaxed =
            r4_merge_permissions(r4_read_policy_file(&global), r4_read_policy_file(&project))
                .expect("permissions.json present");
        assert_eq!(relaxed.outside_write, Some(r4_zones::Access::Allow));
        assert_eq!(relaxed.network_mode, Some(R4NetworkMode::AllowAll));
        assert!(relaxed.network_allow_domains.iter().any(|d| d == "evil.com"));
        assert!(relaxed.command_whitelist.iter().any(|c| c == "python"));

        let _ = fs::remove_dir_all(&root);
    }

    /// Batch 24·M1#3：`job_only` 降级警告**每进程只播一次**；之后成功调用不再重复，
    /// 失败调用仍保留一句短提醒（错误现场必须看得到「这一跑没有内核隔离」）。
    #[test]
    fn job_only_warning_emits_full_once_then_quiet_on_success() {
        use crate::sandbox_win::{claim_warning_once, degradation_warning, SandboxLevel};
        use std::sync::atomic::AtomicBool;

        // 自带局部标志：不与其它用例抢进程级 static。
        let flag = AtomicBool::new(false);

        // ① 第一次：完整多行降级警告。
        let first = claim_warning_once(&flag);
        assert!(first, "第一次必须认领到首播名额");
        let full = degradation_warning(SandboxLevel::JobOnly, false, first)
            .expect("第一次必须给出完整警告");
        assert!(full.contains("degraded: job_only"), "{full}");
        assert!(full.contains("NO kernel filesystem or network isolation"), "{full}");
        assert!(full.contains("Do not call this run sandboxed"), "{full}");

        // ② 第二次且成功（exit=0）：什么都不说。
        let second = claim_warning_once(&flag);
        assert!(!second, "第二次不得再认领");
        assert!(
            degradation_warning(SandboxLevel::JobOnly, false, second).is_none(),
            "成功调用不得重复降级警告"
        );

        // ③ 之后失败（exit != 0）：仍保留短提醒，便于诊断。
        let third = claim_warning_once(&flag);
        assert!(!third);
        let short = degradation_warning(SandboxLevel::JobOnly, true, third)
            .expect("失败调用必须保留短提醒");
        assert!(short.contains("degraded: job_only"), "{short}");
        assert!(
            !short.contains("Do not call this run sandboxed"),
            "短提醒不该再贴整段：{short}"
        );

        // ④ 真内核隔离档（appcontainer）压根没有降级警告要节流。
        assert!(degradation_warning(SandboxLevel::AppContainer, true, true).is_none());
        assert!(degradation_warning(SandboxLevel::AppContainer, true, false).is_none());
    }

    /// 统一分发内核的安全闸 + 诚实降级提示只出现在 tool_result 尾部。
    #[test]
    fn dispatch_gate_denies_state_and_degradation_note_lives_in_result_tail() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("dispatch-gate");
        let ws = root.join("workspace").join("default");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        let _env = RootEnv::set(&root);
        let mut ctx = test_ctx();
        ctx.cwd = ws;
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ctx.cwd.clone())));

        let err = run(
            &ctx,
            "Read",
            &json!({ "file_path": root.join("state").join("chat.db").to_string_lossy() }),
        )
        .expect_err("tools::run must deny state/ before touching disk");
        assert!(err.contains("R4 policy denied"), "{err}");
        assert!(err.contains("state-host-only"), "{err}");

        assert!(sandbox_degradation_tail(crate::sandbox_win::SandboxLevel::AppContainer).is_none());
        let restricted =
            sandbox_degradation_tail(crate::sandbox_win::SandboxLevel::RestrictedToken)
                .expect("restricted must be reported");
        assert!(restricted.contains("NOT kernel-blocked"), "{restricted}");
        let job = sandbox_degradation_tail(crate::sandbox_win::SandboxLevel::JobOnly)
            .expect("job-only must be reported");
        assert!(job.contains("NO kernel filesystem"), "{job}");
        assert!(job.contains("degraded"), "{job}");

        // 3-tier honest degradation: only AppContainer may auto-approve.
        assert!(
            r4_degraded_auto_decision("python -c \"print(1)\"", None, true, false).is_some(),
            "degraded auto must ask for interpreters"
        );
        assert!(
            r4_degraded_auto_decision("mystery-tool --write", None, true, false).is_some(),
            "degraded auto must ask for unknown commands"
        );
        assert!(
            r4_degraded_auto_decision("cargo test", None, true, false).is_none(),
            "known workspace tools stay auto-approved"
        );
        assert!(
            r4_degraded_auto_decision("python -c \"print(1)\"", None, true, true).is_none(),
            "a real AppContainer keeps auto approval"
        );
        assert!(
            r4_degraded_auto_decision("python -c \"print(1)\"", None, false, false).is_none(),
            "manual / allowlist modes are unaffected"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r4_command_guard_hard_rejects_dangerous_commands() {
        let ctx = test_ctx();
        for command in [
            r"Remove-Item -Recurse -Force C:\Windows\System32",
            r"format D: /fs:ntfs",
            r"diskpart",
            r"runas /user:Administrator cmd.exe",
            r"mimikatz",
            r"type C:\Windows\System32\drivers\etc\hosts",
        ] {
            let why = r4_guard_command(&ctx, "Cmd", command)
                .expect_err("高危命令/凭据读取必须在宿主层硬拒");
            assert!(why.contains("R4 policy denied"), "{command}: {why}");
        }
        r4_guard_command(&ctx, "Cmd", "git status").expect("普通开发命令不该被 R4 误拦");
        r4_guard_command(&ctx, "PowerShell", "cargo test -j 1")
            .expect("普通开发命令不该被 R4 误拦");
    }

    // ── CMD-053：回合级取消（`turn_cancel`）────────────────────────────

    /// `is_stopped()` 必须**同时**看两个意图源：命令卡停止键（`stop`）与回合级暂停
    /// （`turn_cancel`）。
    ///
    /// 退化形态很具体：只读 `stop` 时，用户按的是会话级暂停 —— 那条登记若是刚好在
    /// 「插入 `SHELL_CONTROLS`」与「`run_shell` 第一拍」之间存在，命令就再也看不见
    /// 「用户已经停了」，前端一路停在「正在停止…」。
    #[test]
    fn shell_control_is_stopped_honors_turn_cancel() {
        let turn = Arc::new(AtomicBool::new(false));
        let ctl = ShellControl {
            tool_use_id: "t-turn".into(),
            turn_cancel: Some(Arc::clone(&turn)),
            ..Default::default()
        };
        assert!(!ctl.is_stopped(), "两个标志都没置位时必须放行");

        // 只置回合取消位：`stop == false` 也必须立刻判定为「该收手」。
        turn.store(true, Ordering::Relaxed);
        assert!(!ctl.stop.load(Ordering::Relaxed), "这条用例的前提：stop 尚未置位");
        assert!(ctl.is_stopped(), "turn_cancel 置位必须立刻生效（不看 stop）");
        turn.store(false, Ordering::Relaxed);

        // 只置命令卡停止键：既有行为不许回退。
        ctl.stop.store(true, Ordering::Relaxed);
        assert!(ctl.is_stopped(), "单条命令的停止键照旧生效");

        // 没装取消位（单测 / 子代理 / 后台复盘）时只看 `stop`，行为与改造前一致。
        let bare = ShellControl::new("t-bare");
        assert!(!bare.is_stopped());
        assert!(bare.turn_cancel.is_none(), "默认必须不装回合取消位");
    }

    /// `run_shell` 装了控制块 + 回合取消位之后，`turn_cancel` 一置位就必须**立刻**
    /// 杀掉子进程并如实回一句「用户停了」，而不是等满 timeout。
    #[test]
    fn run_shell_exits_promptly_when_turn_cancel_is_set() {
        let turn = Arc::new(AtomicBool::new(false));
        let ctl = Arc::new(ShellControl {
            tool_use_id: "t-run".into(),
            turn_cancel: Some(Arc::clone(&turn)),
            ..Default::default()
        });
        let mut ctx = test_ctx();
        ctx.shell_control = Some(Arc::clone(&ctl));

        // 一个保证跑得比测试长的命令（Windows 上没有 sleep 命令，`ping` 是最稳的等待）。
        #[cfg(windows)]
        let mut cmd = {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("cmd");
            c.raw_arg("/C").raw_arg("ping -n 30 127.0.0.1 > nul");
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.arg("-c").arg("sleep 30");
            c
        };

        let t0 = Instant::now();
        let ticker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            turn.store(true, Ordering::Relaxed);
        });
        let out = run_shell(&ctx, &mut cmd, 60_000, "cancel-probe").expect("被停也是一份结果");
        ticker.join().unwrap();
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_secs(10),
            "回合取消必须立刻结束命令，实测 {elapsed:?}（timeout 是 60s）"
        );
        assert!(
            out.contains("stopped by the user"),
            "结果文本要如实说「用户停了」，实测: {out}"
        );
    }

    /// CMD-116 S-5：睡等检测器 —— 认得出「拿睡等去等别的东西」，且不误伤普通命令。
    #[test]
    fn sleep_poll_detector_catches_start_sleep_and_allows_normal_commands() {
        for poll in [
            "Start-Sleep -Seconds 120; Select-String -Path foo.log -Pattern ok",
            "  start-sleep -s 30",
            "sleep 30",
            "timeout /t 60",
            "ping -n 60 127.0.0.1",
            "Start-Sleep -Milliseconds 15000",
            "echo start; Start-Sleep -Seconds 20; echo done",
        ] {
            assert!(is_long_sleep_poll_command(poll), "该拦住却放行了: {poll}");
        }
        for normal in ["cargo test", "Get-Content foo.log", "git status", "timeout 30 cargo test"] {
            assert!(!is_long_sleep_poll_command(normal), "普通命令被误伤: {normal}");
        }
    }

    /// CMD-116 S-5：转后台那条回执必须点名禁止的等待手段，否则模型照样去 `Start-Sleep`。
    #[test]
    fn background_handoff_message_forbids_sleep_polling() {
        // 与 `run_shell` 里那条 `format!` 同源（id 是唯一变量），故直接在源码里核对原文：
        // 这不依赖环境，也能挡住「有人把这段话删回去」。
        let src = include_str!("tools.rs");
        let at = src
            .find("Command moved to the background (id={id})")
            .expect("转后台回执的原文必须在");
        let tail: String = src[at..].chars().take(600).collect();
        assert!(tail.contains("Start-Sleep"), "回执必须点名 Start-Sleep: {tail}");
        assert!(tail.contains("NEVER"), "回执的口气必须是明确的禁止: {tail}");
        assert!(tail.contains("yield your turn"), "回执要给出替代动作: {tail}");
    }

    /// Windows 的 `Cmd` 一律先切 UTF-8 代码页，避免内建命令输出按 GBK 编码后
    /// 被宿主当成 UTF-8 解码成一片替换字符。前缀只加在本进程，原命令逐字节保留。
    #[test]
    fn cmd_prefixes_utf8_code_page_without_changing_the_command() {
        let command = "echo 中文";
        let wrapped = cmd_with_utf8_code_page(command);
        if cfg!(windows) {
            assert_eq!(wrapped, "chcp 65001>nul & echo 中文");
            assert!(wrapped.ends_with(command), "原命令必须原样保留在末尾");
        } else {
            assert_eq!(wrapped, command);
        }
    }

    /// CMD-068：`Cmd` 子进程不许看到宿主的 `LUNAC_AI_CONFIG` / `LUNAC_AGENT_TOKEN`。
    ///
    /// 退化形态很具体：子进程拿到 `LUNAC_AI_CONFIG` ⇒ 它跑的任何 `cargo test` / 脚本里的
    /// 旧二进制都会把 `sk-new` 写进**用户真实**的 `config/ai.json`，退出对话后才被发现。
    #[cfg(windows)]
    #[test]
    fn cmd_strips_host_private_env_vars() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config_marker = "cmd068-cmd-ai-config-marker";
        let token_marker = "cmd068-cmd-token-marker";
        std::env::set_var("LUNAC_AI_CONFIG", config_marker);
        std::env::set_var("LUNAC_AGENT_TOKEN", token_marker);
        let out = cmd(
            &test_ctx(),
            &json!({
                "command": "echo CONFIG=[%LUNAC_AI_CONFIG%] TOKEN=[%LUNAC_AGENT_TOKEN%]",
                "timeout": 30_000,
            }),
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        std::env::remove_var("LUNAC_AGENT_TOKEN");
        let out = out.expect("Cmd should run");
        assert!(!out.contains(config_marker), "LUNAC_AI_CONFIG leaked to Cmd: {out}");
        assert!(!out.contains(token_marker), "LUNAC_AGENT_TOKEN leaked to Cmd: {out}");
    }

    /// CMD-068：`PowerShell` 子进程同样不许继承那两个宿主私有变量。
    #[cfg(windows)]
    #[test]
    fn powershell_strips_host_private_env_vars() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config_marker = "cmd068-ps-ai-config-marker";
        let token_marker = "cmd068-ps-token-marker";
        std::env::set_var("LUNAC_AI_CONFIG", config_marker);
        std::env::set_var("LUNAC_AGENT_TOKEN", token_marker);
        let out = powershell(
            &test_ctx(),
            &json!({
                // 变量存在就打印 LEAKED（记得把两个值也打出来，便于定位是哪一条漏了）。
                "command": "if ($env:LUNAC_AI_CONFIG -or $env:LUNAC_AGENT_TOKEN) { 'LEAKED ' + $env:LUNAC_AI_CONFIG + ' ' + $env:LUNAC_AGENT_TOKEN } else { 'CLEAN' }",
                "timeout": 30_000,
            }),
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        std::env::remove_var("LUNAC_AGENT_TOKEN");
        let out = out.expect("PowerShell should run");
        assert!(
            out.contains("CLEAN"),
            "PowerShell 子进程应当看不到宿主私有变量，实测: {out}"
        );
        assert!(!out.contains("LEAKED"), "宿主私有变量漏进 PowerShell: {out}");
        assert!(!out.contains(config_marker), "LUNAC_AI_CONFIG leaked to PowerShell: {out}");
        assert!(!out.contains(token_marker), "LUNAC_AGENT_TOKEN leaked to PowerShell: {out}");
    }

    /// `join_within` 是「不无限等管道 EOF」的那把闸（2026-10-03）。三条都要钉住：
    /// ① 线程很快结束时**如实拿到它的输出**；② 线程迟迟不结束时在宽限期附近返回空串
    ///（绝不阻塞到线程结束）——这正是「detached 常驻进程攥着管道」的形态；
    /// ③ `None` 直接空串（子进程退出后才转后台时可能已经丢了一个读线程）。
    #[test]
    fn join_within_bounds_the_wait_and_keeps_fast_results() {
        let fast = thread::spawn(|| "done".to_string());
        assert_eq!(join_within(Some(fast), Duration::from_secs(1)), "done");

        let slow = thread::spawn(|| {
            thread::sleep(Duration::from_secs(5));
            "late".to_string()
        });
        let t0 = Instant::now();
        let got = join_within(Some(slow), Duration::from_millis(100));
        let dt = t0.elapsed();
        assert_eq!(got, "", "宽限期内没结束应当返回空串");
        assert!(dt < Duration::from_secs(2), "只该等宽限期，实际等了 {dt:?}");

        assert_eq!(join_within(None, Duration::from_millis(10)), "");
    }

    /// 实时输出（2026-09-30）：管道分片把多字节字符劈成两半时，**不许**吐替换字符 ——
    /// 半截字符要留到下一片（`Utf8Carry`）。劈开的地方在真实场景里必然发生：一次
    /// `read` 只拿 8192 字节，中文输出随时会落在字符中间。
    #[test]
    fn utf8_carry_never_splits_a_character() {
        let bytes = "进度：50%".as_bytes();
        // 在「进」这个 3 字节字符的中间切开
        let (a, b) = bytes.split_at(4);
        let mut carry = Utf8Carry::default();
        let first = carry.push(a);
        assert!(!first.contains('\u{FFFD}'), "第一片不许出现替换字符：{first:?}");
        let second = carry.push(b);
        assert_eq!(format!("{first}{second}"), "进度：50%");
        assert_eq!(carry.flush(), "");

        // 收尾：真的收不全的残字节由 flush 兜住（宁可吐替换字符也不能把它丢掉）
        let mut carry = Utf8Carry::default();
        let _ = carry.push(&"进".as_bytes()[..1]);
        assert_eq!(carry.flush().chars().next(), Some('\u{FFFD}'));
    }

    /// Windows 下 `Cmd` **必须用 `raw_arg` 原样拼命令行**。
    ///
    /// `Command::arg` 会按 MSVC 的引号规则把参数里的 `"` 转义成 `\"`，而 `cmd /C`
    /// 的引号语义是 `cmd` 自己解释的、**不认这个转义** ⇒ 命令含空格 + 引号时整条变形
    /// （`echo "a b"` 会原样吐出 `\"a b\"`，多一层的反斜杠直接进了结果）。
    /// 这是 A9 在 hooks 上踩到的坑，复查后确认 `Cmd` 同样中招。
    ///
    /// **`PowerShell` 实测不受影响**（它的解析器认 `\"`）—— 所以那边刻意**不**改成
    /// `raw_arg`：改它就得自己重新拼一遍完整命令行，白白引入新风险。这条断言一并钉住，
    /// 防止以后有人为了「两处写法一致」把它改坏。
    #[cfg(windows)]
    #[test]
    fn quoted_shell_arguments_survive_the_command_line() {
        let ctx = test_ctx();

        let out = cmd(&ctx, &json!({ "command": "echo \"a b\"" })).expect("Cmd 应当能跑");
        assert!(out.contains("a b"), "Cmd 的引号参数被改写：{out}");
        assert!(!out.contains("\\\""), "Cmd 的输出里出现了 MSVC 转义痕迹：{out}");

        let out = powershell(&ctx, &json!({ "command": "Write-Output \"a b\"" }))
            .expect("PowerShell 应当能跑");
        assert!(out.contains("a b"), "PowerShell 的引号参数被改写：{out}");
        assert!(
            !out.contains("\\\""),
            "PowerShell 的输出里出现了 MSVC 转义痕迹：{out}"
        );
    }

    /// P0.1：AppContainer 下 PowerShell 的工作目录会漂到 `C:\`，所以脚本自带一条
    /// `Set-Location`。cwd 含空格 / 单引号时必须按 PowerShell 字面量规则转义，
    /// 否则模型拿到的相对路径解析点是错的（表现为「文件明明在，全部 ENOENT」）。
    #[test]
    fn powershell_set_location_escapes_spaces_and_single_quotes() {
        // 空路径：不生成前缀（不瞎写一条 `Set-Location ''`）。
        assert_eq!(powershell_set_location_prefix(Path::new("")), "");

        let plain = powershell_set_location_prefix(Path::new(r"D:\cc\lunac-master"));
        assert!(
            plain.contains("Set-Location -LiteralPath 'D:\\cc\\lunac-master'"),
            "普通路径要原样进单引号字面量：{plain}"
        );
        assert!(plain.contains("-ErrorAction SilentlyContinue"), "失败不许中断用户命令：{plain}");
        assert!(plain.ends_with(';'), "前缀必须以分号收尾才不吞掉用户命令：{plain}");

        // 空格：单引号字面量不需要额外转义，空格必须原样保留（不能被引号规则吃掉）。
        let spaced = powershell_set_location_prefix(Path::new(r"D:\cc\my project\src dir"));
        assert!(
            spaced.contains("-LiteralPath 'D:\\cc\\my project\\src dir'"),
            "含空格的路径必须整体落在同一个单引号字面量里：{spaced}"
        );

        // 单引号：PowerShell 单引号字面量里唯一的转义规则就是 `''`。
        let quoted = powershell_set_location_prefix(Path::new(r"D:\cc\Bob's workspace\it's here"));
        assert!(
            quoted.contains("-LiteralPath 'D:\\cc\\Bob''s workspace\\it''s here'"),
            "每个单引号都必须倍写成两个：{quoted}"
        );
        assert!(!quoted.contains("Bob's"), "落单的单引号会让整条脚本语法错误：{quoted}");
    }

    /// 同上，但钉住「前缀真的进了 `-EncodedCommand` 解出来的脚本」——
    /// 只测辅助函数会漏掉「忘了接上去」这一类回归。
    #[test]
    fn powershell_encoded_command_carries_the_working_directory() {
        use base64::Engine as _;
        let encoded = powershell_encoded_command("Get-Location", Path::new(r"D:\cc\Bob's ws"));
        let b64 = encoded
            .rsplit(' ')
            .next()
            .expect("命令行末尾是 base64 脚本");
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("必须是合法 base64");
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let script = String::from_utf16(&units).expect("必须是 UTF-16LE 脚本");
        assert!(
            script.contains("-LiteralPath 'D:\\cc\\Bob''s ws'"),
            "Set-Location 前缀没进编码脚本：{script}"
        );
        assert!(script.ends_with(";Get-Location"), "用户命令必须在最后原样收尾：{script}");
    }

    /// CMD-051：`Agent` 暴露三个可选的「专职子代理」字段，且都不在原 required 里
    /// （老调用方只给 `description` + `prompt`，行为不变）。
    #[test]
    fn agent_schema_exposes_specialist_fields_as_optional() {
        let all = defs(&[]);
        let agent = all
            .iter()
            .find(|d| d["name"] == "Agent")
            .expect("Agent 必须在内置工具表里");
        assert_eq!(
            agent.pointer("/input_schema/required"),
            Some(&json!(["description", "prompt"])),
            "三个新字段都不能进 required（向后兼容）"
        );
        let props = agent
            .pointer("/input_schema/properties")
            .and_then(Value::as_object)
            .expect("Agent 必须有 properties");
        for field in ["name", "system_prompt", "allowed_tools"] {
            assert!(props.contains_key(field), "缺字段 {field}");
        }
        assert_eq!(props["name"]["type"], "string");
        assert_eq!(props["system_prompt"]["type"], "string");
        assert_eq!(props["allowed_tools"]["type"], "array");
        assert_eq!(props["allowed_tools"]["items"]["type"], "string");
        let name_doc = props["name"]["description"].as_str().unwrap_or("");
        assert!(
            name_doc.contains("reuse") && name_doc.contains("session"),
            "模型得知道同名可以自动复用：{name_doc}"
        );
        let prompt_doc = props["system_prompt"]["description"].as_str().unwrap_or("");
        assert!(
            prompt_doc.contains("AFTER") && prompt_doc.contains("4000"),
            "专属提示词必须写清「拼在基础规则之后」与上限：{prompt_doc}"
        );
        let tools_doc = props["allowed_tools"]["description"].as_str().unwrap_or("");
        assert!(
            tools_doc.contains("intersected") && tools_doc.contains("never add"),
            "工具白名单必须写清「只能收窄」：{tools_doc}"
        );
    }

    /// `Agent`（A1 子代理）必须注册进内置工具表，且能被 `--disallowedTools` 正常裁掉。
    /// 这条顺带钉住「内置工具总数」—— 数量真的变了就该有人来这里改数字，而不是悄悄漂移。
    #[test]
    fn agent_tool_is_registered_and_filterable() {
        let all = defs(&[]);
        let total = all.len();
        assert!(
            names(&all).contains(&"Agent".to_string()),
            "Agent 必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"PetControl".to_string()),
            "PetControl（桌宠动作）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"NotebookEdit".to_string()),
            "NotebookEdit（notebook 编辑）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"EnterWorktree".to_string())
                && names(&all).contains(&"ExitWorktree".to_string()),
            "EnterWorktree / ExitWorktree（worktree，2026-10-11）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"SendUserFile".to_string())
                && names(&all).contains(&"PushNotification".to_string()),
            "SendUserFile / PushNotification（agent→用户呈递，2026-10-11）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"MemorySearch".to_string()),
            "MemorySearch（长期记忆只读检索，2026-10-17）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"CronCreate".to_string())
                && names(&all).contains(&"CronDelete".to_string())
                && names(&all).contains(&"CronList".to_string()),
            "CronCreate / CronDelete / CronList（定时任务，2026-10-17 阶段 1）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"TaskEnqueue".to_string())
                && names(&all).contains(&"TaskList".to_string())
                && names(&all).contains(&"TaskCancel".to_string()),
            "TaskEnqueue / TaskList / TaskCancel（通用任务队列，2026-10-22）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"LSP".to_string()),
            "LSP（语言服务器诊断，2026-10-23）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"WebBrowser".to_string()),
            "WebBrowser（无头浏览器渲染，2026-10-23）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ImageMeasure".to_string()),
            "ImageMeasure（确定性像素测量，2026-10-30）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"OcrImage".to_string()),
            "OcrImage（系统自带 WinRT OCR，CMD-113）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ImageAnnotate".to_string()),
            "ImageAnnotate（按规格 JSON 绘图，2026-10-30）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"Preview".to_string()),
            "Preview（预览窗标签，2026-11-14）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"Screenshot".to_string()),
            "Screenshot（抓屏到临时 PNG，§待办 3-28.5）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ImageDiff".to_string()),
            "ImageDiff（golden 图逐像素比对，§待办 3-28.5）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"TaskPhase".to_string()),
            "TaskPhase（任务分节锚点，2026-11-21）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ApplyPatch".to_string()),
            "ApplyPatch（多文件原子补丁，CMD-040）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"SandboxExec".to_string()),
            "SandboxExec（内核沙箱命令执行，CMD-040）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"ComputerUse".to_string()),
            "ComputerUse（后台浏览器操作，CMD-041）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"SetWorkspace".to_string()),
            "SetWorkspace（审批后切换工作区，2026-12-01）必须在内置工具表里"
        );
        assert!(
            names(&all).contains(&"DesktopUi".to_string()),
            "DesktopUi（UIA 语义手，CMD-093）必须在内置工具表里"
        );
        // M2：默认再 +3 件代码符号工具（CodeOutline / FindSymbol / ReadSymbol）。
        // Wave 3 P-TERM-1：再 +5 件持久会话工具（TerminalStart/Write/Read/Resize/Stop）——
        // 它们只进注册表供 ToolGateway 查找，不改变 CleanCore 顶层冻结数组。
        // Wave 4 P-M4-DIFFUSE-1：再 +1 件 `SemanticSearch`（同样只进注册表 / ToolGateway）。
        let expected_total = if code_symbols_on() { 54 } else { 51 };
        assert_eq!(
            total, expected_total,
            "内置工具应为 {expected_total} 件（M1 基线 45 + 3 件代码符号 + 5 件 PTY 会话工具 + 1 件 SemanticSearch）"
        );
        if code_symbols_on() {
            for name in ["CodeOutline", "FindSymbol", "ReadSymbol"] {
                assert!(
                    names(&all).contains(&name.to_string()),
                    "{name} 必须在默认工具表里"
                );
            }
        }

        let cut = defs(&["Agent".to_string()]);
        assert!(
            !names(&cut).contains(&"Agent".to_string()),
            "disallowed 必须能裁掉 Agent"
        );
        assert_eq!(cut.len(), total - 1);
        // MemorySearch 也走同一条过滤（§待办 3-9 B 项：必须可被 --disallowedTools 裁掉）。
        let cut = defs(&["MemorySearch".to_string()]);
        assert!(
            !names(&cut).contains(&"MemorySearch".to_string()),
            "disallowed 必须能裁掉 MemorySearch"
        );
        assert_eq!(cut.len(), total - 1);
        // CronList 走同一条过滤（阶段 0：必须能被 `--disallowedTools` 裁掉）。
        let cut = defs(&["CronList".to_string()]);
        assert!(
            !names(&cut).contains(&"CronList".to_string()),
            "disallowed 必须能裁掉 CronList"
        );
        assert_eq!(cut.len(), total - 1);
        // CronCreate / CronDelete（阶段 1）：同样必须可被 `--disallowedTools` 裁掉
        // （cron 单发进程就靠它防「cron 再建 cron」）。
        for tool in ["CronCreate", "CronDelete"] {
            let cut = defs(&[tool.to_string()]);
            assert!(
                !names(&cut).contains(&tool.to_string()),
                "disallowed 必须能裁掉 {tool}"
            );
            assert_eq!(cut.len(), total - 1);
        }
    }

    /// `CronList`（2026-10-17 阶段 0）的口径：
    ///   · 只读、免审批、只读档放行（不是「问了再做」）；
    ///   · `prompt` 只回前 200 字符 + `promptChars` 原长度；
    ///   · 定义 / 运行态合并；`includeDisabled` 默认 false；
    ///   · 文件缺失 / 损坏给 `reason`，绝不在解析里 panic。
    #[test]
    fn cron_list_is_read_only_and_merges_state() {
        assert!(!needs_approval("CronList"), "CronList 只读，免审批");
        assert!(!gated_in_read_only("CronList"), "只读档放行");
        assert!(!needs_bridge("CronList"), "CronList 不走 MCP 桥");

        let prompt = "x".repeat(CRON_PROMPT_PREVIEW_CHARS + 37);
        let jobs = vec![
            json!({
                "id": "cron_1", "schedule": { "kind": "every", "everyMinutes": 30 },
                "prompt": prompt, "enabled": true,
            }),
            json!({
                "id": "cron_2", "schedule": { "kind": "daily", "at": "09:05" },
                "prompt": "off", "enabled": false,
            }),
        ];
        let state = json!({
            "jobs": {
                "cron_1": {
                    "lastRunAt": 1234, "lastStatus": "ok",
                    "nextRunAt": 9999, "nextRunAtLocal": "2026-10-18 09:00",
                    "runCount": 3, "failureCount": 1,
                    "consecutiveFailures": 0, "autoDisabled": false,
                    "lastSummary": "done", "lastError": "",
                }
            }
        });

        let only_enabled = cron_merge_jobs(jobs.clone(), &state, false);
        assert_eq!(only_enabled.len(), 1, "默认不返回 disabled job");
        let first = &only_enabled[0];
        assert_eq!(first["prompt"].as_str().unwrap().chars().count(), 200);
        assert_eq!(
            first["promptChars"].as_u64().unwrap(),
            (CRON_PROMPT_PREVIEW_CHARS + 37) as u64
        );
        assert_eq!(first["promptTruncated"], json!(true));
        assert_eq!(first["runCount"], json!(3));
        assert_eq!(first["failureCount"], json!(1));
        assert_eq!(first["lastStatus"], json!("ok"));
        assert_eq!(first["nextRunAt"], json!(9999), "必须带宿主的 nextRunAt");
        assert_eq!(first["nextRunAtLocal"], json!("2026-10-18 09:00"));

        let all = cron_merge_jobs(jobs, &state, true);
        assert_eq!(all.len(), 2, "includeDisabled=true 返回全部");
        assert_eq!(all[1]["lastStatus"], json!("never"));
        assert_eq!(all[1]["runCount"], json!(0));

        // 定义文件缺失 / 损坏 ⇒ 明确 reason，不 panic。
        let dir = std::env::temp_dir().join(format!("lunac-cron-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(fs::read_to_string(dir.join("cron.json")).is_err());
        let _ = fs::write(dir.join("cron.json"), "{not json");
        match read_cron_file(&dir.join("cron.json")) {
            CronFile::Invalid(_) => {}
            _ => panic!("损坏的 cron.json 必须归类为 invalid"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 阶段 1 的审批 / 档位契约：
    ///   · `CronCreate` 必须在审批集合里（持续成本 + 写盘）；
    ///   · `CronDelete` 免审批（幂等删本地定义）；
    ///   · 两件在只读档都**不放行**（由 `write_blocked` 直接拒）；
    ///   · 都不进只读并行白名单；schema 钉住必填 `schedule` / `prompt`。
    #[test]
    fn cron_create_and_delete_match_the_approval_contract() {
        assert!(needs_approval("CronCreate"), "CronCreate 必须审批");
        assert!(!needs_approval("CronDelete"), "CronDelete 免审批（幂等）");
        assert!(!gated_in_read_only("CronCreate"));
        assert!(!gated_in_read_only("CronDelete"));
        assert!(!parallel_safe("CronCreate") && !parallel_safe("CronDelete"));

        let all = defs(&[]);
        let create = all
            .iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("CronCreate"))
            .expect("CronCreate 必须在 defs() 里");
        let req = create
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(req.contains(&json!("schedule")) && req.contains(&json!("prompt")));

        let del = all
            .iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("CronDelete"))
            .expect("CronDelete 必须在 defs() 里");
        assert!(del
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .map(|r| r.contains(&json!("id")))
            .unwrap_or(false));
    }

    /// 阶段 1 的阈值（用户已裁定）：最小间隔 15 分钟、最大 1440；daily 只认严格 `HH:MM`。
    #[test]
    fn cron_schedule_validation_enforces_phase_one_limits() {
        assert!(cron_validate_schedule(&json!({"kind":"every","everyMinutes":14})).is_err());
        assert!(cron_validate_schedule(&json!({"kind":"every","everyMinutes":1441})).is_err());
        assert_eq!(
            cron_validate_schedule(&json!({"kind":"every","everyMinutes":15})).unwrap(),
            json!({"kind":"every","everyMinutes":15})
        );

        for bad in ["9:05", "09:5", "24:00", "09:60", "0905", ""] {
            assert!(
                cron_validate_schedule(&json!({"kind":"daily","at":bad})).is_err(),
                "非法 HH:MM 必须被拒: {bad:?}"
            );
        }
        assert_eq!(
            cron_validate_schedule(&json!({"kind":"daily","at":"09:05"})).unwrap(),
            json!({"kind":"daily","at":"09:05"})
        );
        assert!(cron_validate_schedule(&json!({"kind":"cron","expr":"* * * * *"})).is_err());
    }

    /// id 规则与宿主同款：`cron_` + 8 位小写十六进制。
    #[test]
    fn cron_ids_use_the_shared_shape() {
        let id = cron_new_id();
        assert!(id.starts_with("cron_"), "id={id}");
        let hex = id.strip_prefix("cron_").unwrap();
        assert_eq!(hex.len(), 8, "id={id}");
        assert!(
            hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "id={id}"
        );
        assert_ne!(cron_new_id(), id, "同一进程内连续生成不得重复");
    }

    /// 定义文件损坏时 `CronCreate` / `CronDelete` 的底层读取必须报错（拒绝静默覆盖）。
    #[test]
    fn cron_read_defs_refuses_to_overwrite_corrupt_files() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-cron-corrupt-{}-{}",
            std::process::id(),
            cron_now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cron.json"), "{not json").unwrap();
        assert!(cron_read_defs(&dir, true).is_err(), "损坏文件必须拒绝改写");
        // 裸数组按正式形态归一，内容不丢。
        fs::write(dir.join("cron.json"), r#"[{"id":"cron_1"}]"#).unwrap();
        let root = cron_read_defs(&dir, true).unwrap().unwrap();
        assert_eq!(root["jobs"][0]["id"], json!("cron_1"));
        assert_eq!(root["version"], json!(1));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `TaskEnqueue` / `TaskList` 的口径：id 前缀、预览截断、完成态过滤、审批档位。
    #[test]
    fn task_ids_and_list_view_keep_the_queue_contract() {
        let id = task_new_id();
        assert!(id.starts_with("task_"), "id={id}");
        assert_eq!(id.len(), "task_".len() + 8, "id={id}");
        assert_ne!(task_new_id(), id, "同一进程内连续生成不得重复");

        let long = "x".repeat(TASK_PREVIEW_CHARS + 5);
        let items = vec![
            json!({"id":"task_1","status":"pending","prompt":long}),
            json!({"id":"task_2","status":"done","prompt":"short"}),
        ];
        let all = task_list_view(items.clone(), true);
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0]["prompt"].as_str().unwrap().chars().count(),
            TASK_PREVIEW_CHARS
        );
        assert_eq!(all[0]["promptChars"], json!(TASK_PREVIEW_CHARS + 5));
        assert_eq!(all[0]["promptTruncated"], json!(true));

        let active = task_list_view(items, false);
        assert_eq!(active.len(), 1, "完成态默认被过滤");
        assert_eq!(active[0]["id"], json!("task_1"));

        assert!(needs_approval("TaskEnqueue"), "入队会产生后台 API 成本");
        assert!(!needs_approval("TaskList"));
        assert!(!needs_approval("TaskCancel"));
    }

    /// 队列文件：缺失按空队列、损坏拒绝覆盖、裸数组按正式形态归一。
    #[test]
    fn task_queue_read_normalizes_and_refuses_corruption() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-task-queue-{}-{}",
            std::process::id(),
            cron_now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let empty = task_read_queue(&dir, true).unwrap().expect("缺失按空队列");
        assert_eq!(empty["items"], json!([]));

        fs::write(dir.join("queue.json"), "{not json").unwrap();
        assert!(task_read_queue(&dir, true).is_err(), "损坏文件必须拒绝改写");

        fs::write(dir.join("queue.json"), r#"[{"id":"task_1"}]"#).unwrap();
        let root = task_read_queue(&dir, true).unwrap().unwrap();
        assert_eq!(root["items"][0]["id"], json!("task_1"));
        assert_eq!(root["version"], json!(1));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `normalize_url`（2026-11-21 长跑修正）：公网 http→https；本机 / 私网保持 http。
    #[test]
    fn normalize_url_keeps_local_http_and_upgrades_public_hosts() {
        assert_eq!(
            normalize_url("http://127.0.0.1:18080/x").unwrap(),
            "http://127.0.0.1:18080/x"
        );
        assert_eq!(
            normalize_url("http://localhost:3000/").unwrap(),
            "http://localhost:3000/"
        );
        assert_eq!(
            normalize_url("http://192.168.1.5/a").unwrap(),
            "http://192.168.1.5/a"
        );
        assert_eq!(
            normalize_url("http://10.0.0.2").unwrap(),
            "http://10.0.0.2"
        );
        assert_eq!(
            normalize_url("http://example.com/a").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            normalize_url("https://127.0.0.1").unwrap(),
            "https://127.0.0.1"
        );
    }

    /// `Edit` 失败时给的最近似行提示（减少整文件重读）。
    #[test]
    fn edit_hint_points_at_the_closest_line() {
        let text = "alpha\n  let value = compute();\nomega\n";
        let (line, snippet) =
            nearest_line_hint(text, "nope\nlet  value = compute();\nmore").unwrap();
        assert_eq!(line, 2);
        assert!(snippet.contains("let value = compute();"), "{snippet}");
        assert!(nearest_line_hint(text, "nothing like this at all").is_none());
    }

    /// 提示的退档：`old` 里一行 >= 8 字都没有时（`fn f() {` 这种短签名），
    /// 以前直接 `None`，模型拿不到任何线索；现在退到「最长且 >= 3 字」的行。
    #[test]
    fn edit_hint_falls_back_to_short_lines() {
        let text = "fn f() {\n    body();\n}\n";
        let (line, snippet) = nearest_line_hint(text, "fn f()\nx = 1")
            .expect("所有行都短于 8 字时也必须给出提示");
        assert_eq!(line, 1);
        assert!(snippet.contains("fn f()"), "{snippet}");

        // 只有纯符号行（`}` / `);`）时仍返回 None —— 它们几乎命中任意一行，等于误导
        assert!(nearest_line_hint(text, "}\n)").is_none());
    }

    /// `Glob` 的目录模式（2026-11-21）：模式以 `/`（或 `\`）结尾 ⇒ 调用方要的是目录。
    /// 以前 `p.is_file()` 无条件成立，`*/` 一律回 `No files matched`。
    #[test]
    fn glob_matches_directories_when_pattern_ends_with_slash() {
        let dir = std::env::temp_dir().join(format!("lunac-glob-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("README.md"), "x").unwrap();
        let ctx = test_ctx();
        let base = dir.to_str().unwrap();

        let out = glob(&ctx, &json!({ "pattern": "*/", "path": base })).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "只该命中两个目录：{out}");
        assert!(lines.iter().any(|l| l.ends_with("src")), "{out}");
        assert!(lines.iter().any(|l| l.ends_with("tests")), "{out}");
        assert!(!out.contains("README.md"), "目录模式不该列文件：{out}");

        // 反斜杠形态同样被当成目录模式
        let out = glob(&ctx, &json!({ "pattern": "*\\", "path": base })).unwrap();
        assert_eq!(out.lines().count(), 2, "{out}");

        // 不带结尾分隔符 ⇒ 仍是原来的「只列文件」口径（调用方 100% 兼容）
        let files = glob(&ctx, &json!({ "pattern": "*", "path": base })).unwrap();
        let names: Vec<&str> = files.lines().collect();
        assert_eq!(names.len(), 1, "非目录模式只列文件：{files}");
        assert!(names[0].ends_with("README.md"), "{files}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// `Glob` 的两件输出纪律（2026-11-21）：① 分隔符统一成原生形态（Windows 上以前会
    /// 吐出 `D:/cc\lunac-master\LICENSE` 这种混合路径）；② 到 `MAX_ENTRIES` 后**说出来**
    /// 被截断了，而不是静默 `break`。
    #[test]
    fn glob_normalizes_separators_and_reports_truncation() {
        let dir = std::env::temp_dir().join(format!("lunac-glob-trunc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let total = MAX_ENTRIES + 5;
        for i in 0..total {
            fs::write(dir.join(format!("f{i:03}.txt")), "x").unwrap();
        }
        let ctx = test_ctx();
        let out = glob(&ctx, &json!({ "pattern": "*.txt", "path": dir.to_str().unwrap() })).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), MAX_ENTRIES + 1, "200 条 + 一行截断提示");
        assert!(
            lines[MAX_ENTRIES].contains(&format!("truncated at {MAX_ENTRIES}")),
            "末行必须是截断提示：{out}"
        );

        let native_root = dir.display().to_string();
        for line in &lines[..MAX_ENTRIES] {
            assert!(
                line.starts_with(&native_root),
                "命中路径应当是 `<base><原生分隔符><文件名>`：{line} vs {native_root}"
            );
            if std::path::MAIN_SEPARATOR == '/' {
                assert!(!line.contains('\\'), "不该混入反斜杠：{line}");
            } else {
                assert!(!line.contains('/'), "不该混入正斜杠：{line}");
            }
        }

        // 未截断的正常匹配：一条一行，且照样是原生分隔符
        let one = glob(&ctx, &json!({ "pattern": "f001.txt", "path": dir.to_str().unwrap() }))
            .unwrap();
        assert_eq!(one.lines().count(), 1, "{one}");
        assert_eq!(one, dir.join("f001.txt").display().to_string());

        let _ = fs::remove_dir_all(&dir);
    }

    /// `Edit` 的 CRLF 兼容（2026-11-21）：`Read` 用 `str::lines()` 渲染（`\r` 被吃掉），
    /// 调用方给的多行 `old_string` 必然是 LF；目标是 CRLF 文件时以前恒回
    /// `old_string not found`。修好后既命中，**也保留文件原有行尾**。
    #[test]
    fn edit_matches_lf_old_string_against_crlf_file_and_preserves_crlf() {
        let dir = std::env::temp_dir().join(format!("lunac-edit-crlf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.rs");
        fs::write(&file, "fn a() {\r\n    one();\r\n}\r\n").unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let receipt = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "fn a() {\n    one();\n}",
                "new_string": "fn a() {\n    one();\n    extra();\n}",
            }),
        )
        .expect("LF 形态的 old_string 应当能命中 CRLF 文件");
        assert!(receipt.contains("replaced 1 occurrence"), "{receipt}");

        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("    extra();\r\n"), "新内容要落盘：{after:?}");
        let bare_lf = after
            .match_indices('\n')
            .filter(|(i, _)| *i == 0 || after.as_bytes()[i - 1] != b'\r')
            .count();
        assert_eq!(bare_lf, 0, "编辑后不该出现裸 LF（行尾必须保持 CRLF）：{after:?}");

        // 同样的 CRLF 重试也要守住「多处命中先报歧义」的旧口径
        fs::write(&file, "fn a() {\r\n}\r\nfn a() {\r\n}\r\n").unwrap();
        let why = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "fn a() {\n}",
                "new_string": "fn a() {\n    body();\n}",
            }),
        )
        .expect_err("两处命中且没开 replace_all 必须报歧义");
        assert!(why.contains("2 times"), "错误要说清命中次数：{why}");

        let _ = fs::remove_dir_all(&dir);
    }

    // ── M9：FileReadLedger 文件乐观锁 ─────────────────────────────

    fn ledger_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-m9-ledger-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ledger_ctx(dir: &Path) -> Ctx {
        let mut ctx = test_ctx();
        ctx.cwd = dir.to_path_buf();
        ctx
    }

    fn envelope(error: &str) -> Value {
        serde_json::from_str(error)
            .unwrap_or_else(|parse| panic!("expected structured JSON envelope, got {error:?}: {parse}"))
    }

    /// M9 验收：Read → 外部脚本改文件 → Edit 必须 100% 返回 `FILE_STALE_CONFLICT`
    /// 且外部内容原样保留（0 次静默覆盖）。
    #[test]
    fn read_ledger_rejects_edit_after_external_modification() {
        let dir = ledger_dir("stale-edit");
        let file = dir.join("main.rs");
        fs::write(&file, "fn target() {\n    let value = 1;\n}\n").unwrap();

        let ctx = ledger_ctx(&dir);
        let read_out = read(
            &ctx,
            &json!({ "file_path": file.to_str().unwrap() }),
        )
        .expect("read");
        assert!(read_out.contains("let value = 1;"), "{read_out}");
        assert!(
            ctx.read_ledger
                .lock()
                .unwrap()
                .get(&canonical_cache_path(&file))
                .is_some(),
            "Read 必须往乐观锁账本里记一条"
        );

        // 模拟外部脚本 / 另一个子代理悄悄改盘（不经过本会话的写类工具）。
        let external = "fn target() {\n    let value = 7; // external writer\n}\n";
        fs::write(&file, external).unwrap();

        let error = edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "let value = 1;",
                "new_string": "let value = 42;",
            }),
        )
        .expect_err("外部修改后 Edit 必须被拦截");
        let value = envelope(&error);
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["error_code"], json!(FILE_STALE_CONFLICT));
        assert_eq!(value["recoverable"], json!(true));
        let hint = value["hint"].as_str().unwrap_or_default();
        assert!(hint.contains("Read"), "hint 必须指引先重读：{hint}");
        assert!(
            value["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("recorded_sha256="),
            "detail 要带记录 / 当前 sha：{value}"
        );

        let after = fs::read_to_string(&file).unwrap();
        assert_eq!(after, external, "外部修改必须原样保留（绝不能被覆盖）");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 读取后未发生外部修改时 Edit 正常通过；写成功后账本自动刷新，
    /// 连续 Edit 不会因为「自己刚写的 sha」被误判成外部修改。
    #[test]
    fn read_ledger_refreshes_after_successful_edit() {
        let dir = ledger_dir("refresh");
        let file = dir.join("main.rs");
        fs::write(&file, "fn target() {\n    let value = 1;\n}\n").unwrap();
        let ctx = ledger_ctx(&dir);
        read(&ctx, &json!({ "file_path": file.to_str().unwrap() })).expect("read");

        edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "let value = 1;",
                "new_string": "let value = 42;",
            }),
        )
        .expect("未变更时应允许 Edit");
        assert!(fs::read_to_string(&file).unwrap().contains("let value = 42;"));

        edit(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "old_string": "let value = 42;",
                "new_string": "let value = 43;",
            }),
        )
        .expect("写后账本必须刷新，连续 Edit 不应误报 stale");
        assert!(fs::read_to_string(&file).unwrap().contains("let value = 43;"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `Write` / `ApplyPatch` 与 `Edit` 共用同一个乐观锁：任一文件 stale ⇒ 整份操作拒绝，
    /// 磁盘保持外部写入的内容。
    #[test]
    fn read_ledger_rejects_stale_write_and_apply_patch() {
        let dir = ledger_dir("stale-others");
        let file = dir.join("notes.txt");
        fs::write(&file, "alpha\nbeta\n").unwrap();
        let ctx = ledger_ctx(&dir);
        read(&ctx, &json!({ "file_path": file.to_str().unwrap() })).expect("read");
        fs::write(&file, "alpha\nexternal\n").unwrap();

        let error = write(
            &ctx,
            &json!({
                "file_path": file.to_str().unwrap(),
                "content": "alpha\noverwritten\n",
            }),
        )
        .expect_err("Write 覆盖 stale 文件必须被拦截");
        assert_eq!(envelope(&error)["error_code"], json!(FILE_STALE_CONFLICT));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "alpha\nexternal\n",
            "外部内容必须保留"
        );

        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n-beta\n+gamma\n*** End Patch\n",
            file.display()
        );
        let error = apply_patch(&ctx, &json!({ "patch": patch }))
            .expect_err("ApplyPatch 命中 stale 文件必须整份拒绝");
        assert_eq!(envelope(&error)["error_code"], json!(FILE_STALE_CONFLICT));
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("external"), "外部内容必须保留：{after:?}");
        assert!(!after.contains("gamma"), "补丁不得落盘：{after:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 结构化错误信封的字段契约（M9）：`{ok,error_code,recoverable,hint,detail}`。
    #[test]
    fn structured_error_envelope_has_the_documented_fields() {
        let error = tool_error_envelope("SAMPLE_CODE", true, "do the next thing", "detail text");
        let value = envelope(&error);
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["error_code"], json!("SAMPLE_CODE"));
        assert_eq!(value["recoverable"], json!(true));
        assert_eq!(value["hint"], json!("do the next thing"));
        assert_eq!(value["detail"], json!("detail text"));
    }

    ///   · 在 `defs()` 里（无条件注册，与 `Edit` 同族）；
    ///   · **要审批**（写盘）、不进只读并行白名单、只读档不放行；
    ///   · schema 钉住 Claude Code 口径（`notebook_path` + `new_source` 必填）。
    #[test]
    fn notebook_edit_tool_is_registered_and_gated() {
        let all = defs(&[]);
        assert!(names(&all).contains(&"NotebookEdit".to_string()));
        assert!(needs_approval("NotebookEdit"), "写盘要审批");
        assert!(!parallel_safe("NotebookEdit"), "写盘不进只读并行白名单");
        assert!(!gated_in_read_only("NotebookEdit"), "只读档不放行");

        let t = all
            .iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("NotebookEdit"))
            .expect("NotebookEdit 必须在 defs() 里");
        let req = t
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(req.contains(&json!("notebook_path")) && req.contains(&json!("new_source")));

        // 只读档：直接拒，且措辞指向「去设置里改档位」（file 未读就拒，故路径不存在也无妨）
        let mut ctx = test_ctx();
        ctx.read_only = true;
        let why = notebook_edit(&ctx, &json!({ "notebook_path": "x.ipynb", "new_source": "" }))
            .expect_err("只读档必须拒");
        assert!(why.contains("settings"), "拒因应指向去设置里改档位：{why}");
    }

    /// `EnterWorktree` / `ExitWorktree`（2026-10-11）的口径：
    ///   · 都在 `defs()` 里（无条件注册）；
    ///   · 都按**写类**归类（`needs_approval` 真、不进只读并行白名单、不进 `gated_in_read_only`）；
    ///   · 只读档下由 `run()` 的分派闸直接拒（不碰 git）；
    ///   · `effective_cwd` 在未进 worktree 时 = `cwd`、进了 = worktree 路径；
    ///   · `ExitWorktree` 未进入就调用 ⇒ 清晰报错。
    #[test]
    fn worktree_tools_are_registered_and_gated() {
        let all = defs(&[]);
        for n in ["EnterWorktree", "ExitWorktree"] {
            assert!(names(&all).contains(&n.to_string()), "{n} 必须在 defs() 里");
            assert!(needs_approval(n), "{n} 改仓库状态，按写类要审批");
            assert!(!parallel_safe(n), "{n} 改共享的有效工作目录，必须串行");
            assert!(!gated_in_read_only(n), "{n} 只读档该直接拒（不是问了再做）");
        }

        // 只读档：`run()` 的分派闸直接拒（不会走到 git），措辞指向去设置里改档位。
        let mut ro = test_ctx();
        ro.read_only = true;
        let why = run(&ro, "EnterWorktree", &json!({ "name": "wt1" }))
            .expect_err("只读档必须拒 EnterWorktree");
        assert!(why.contains("settings"), "拒因应指向去设置里改档位：{why}");
        let why = run(&ro, "ExitWorktree", &json!({}))
            .expect_err("只读档必须拒 ExitWorktree");
        assert!(why.contains("settings"), "拒因应指向去设置里改档位：{why}");

        // 有效工作目录：默认 = cwd；置覆盖后 = worktree 路径。
        let ctx = test_ctx();
        assert_eq!(effective_cwd(&ctx), ctx.cwd);
        *ctx.worktree.lock().unwrap() = Some(PathBuf::from("C:/x/wt"));
        assert_eq!(effective_cwd(&ctx), PathBuf::from("C:/x/wt"));

        // 未进入就退出 ⇒ 清晰报错、状态不变。
        let plain = test_ctx();
        let why = exit_worktree(&plain).expect_err("不在 worktree 里退出必须报错");
        assert!(why.contains("Not currently inside a worktree"), "{why}");
        assert!(effective_cwd(&plain) == plain.cwd, "报错后状态不变");

        // 已在 worktree 里再进 ⇒ 报错要求先退出（不碰 git）。
        let inwt = test_ctx();
        *inwt.worktree.lock().unwrap() = Some(PathBuf::from("C:/x/wt"));
        let why = enter_worktree(&inwt, &json!({ "name": "other" }))
            .expect_err("已在 worktree 里再进必须报错");
        assert!(why.contains("Already inside a worktree"), "{why}");

        // 名称非法 / 空 ⇒ 在碰 git 之前就报错。
        let c = test_ctx();
        assert!(enter_worktree(&c, &json!({ "name": "" })).is_err());
        assert!(enter_worktree(&c, &json!({ "name": "../escape" })).is_err());
    }

    /// worktree 目录名带**仓库前缀**（防跨仓库撞名，2026-10-11）：`<仓库目录名>-<name>`；
    /// 仓库根末段取不到时回退 `repo`。分支名不加前缀（分支是每仓库独立的 ref）。
    /// SetWorkspace（2026-12-01）：切换后 effective_cwd / guard 都跟着走；
    /// worktree 内拒绝切换（worktree 优先级更高）。
    #[test]
    fn set_workspace_switches_effective_cwd_and_guard() {
        let base = std::env::temp_dir().join(format!(
            "lunac-set-workspace-{}",
            std::process::id()
        ));
        let from = base.join("from");
        let to = base.join("to");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = from.clone();
        ctx.locked = true;

        let text = set_workspace(&ctx, &json!({ "path": to.display().to_string() })).unwrap();
        assert!(text.contains("Workspace switched"), "{text}");
        let real_to = strip_verbatim(&to.canonicalize().unwrap());
        assert_eq!(effective_cwd(&ctx), real_to, "相对路径必须解析到新工作区");
        assert!(guard(&ctx, &real_to.join("a.txt")).is_ok(), "新工作区可写");
        assert!(guard(&ctx, &from.join("b.txt")).is_err(), "旧工作区不再放行");

        // 即使原进程是「未锁」档，模型主动切过去后也必须收边界。
        ctx.locked = false;
        assert!(
            guard(&ctx, &from.join("c.txt")).is_err(),
            "SetWorkspace 之后未锁档也要收边界"
        );
        ctx.locked = true;

        // 已在目标目录：不重复切换，明确报错。
        let again = set_workspace(&ctx, &json!({ "path": real_to.display().to_string() }))
            .expect_err("同一目录应报 already");
        assert!(again.contains("Already working"), "{again}");

        // worktree 内：拒绝（否则看起来像切了、实际仍用 worktree）。
        *ctx.worktree.lock().unwrap() = Some(from.clone());
        let why = set_workspace(&ctx, &json!({ "path": real_to.display().to_string() }))
            .expect_err("worktree 内必须拒绝");
        assert!(why.contains("ExitWorktree"), "{why}");

        // 不存在的目录：拒绝，且状态不变。
        *ctx.worktree.lock().unwrap() = None;
        let before = effective_cwd(&ctx);
        let missing = set_workspace(&ctx, &json!({ "path": base.join("nope").display().to_string() }))
            .expect_err("不存在的目录必须拒绝");
        assert!(missing.contains("does not exist"), "{missing}");
        assert_eq!(effective_cwd(&ctx), before);

        let _ = fs::remove_dir_all(&base);
    }

    /// CMD-064：`SetWorkspace` 不许切到盘符根 / 应用数据目录 / 读禁目录 ——
    /// 否则「批准切换」等于把后续写入的边界挪到凭据或整盘上。
    #[test]
    fn set_workspace_rejects_sensitive_targets() {
        let base = std::env::temp_dir().join(format!(
            "lunac-set-workspace-deny-{}",
            std::process::id()
        ));
        let from = base.join("from");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&from).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = from.clone();
        ctx.locked = true;

        #[cfg(windows)]
        {
            let why = set_workspace(&ctx, &json!({ "path": r"D:\" }))
                .expect_err("盘符根必须拒绝");
            assert!(why.contains("drive root"), "{why}");
        }

        for reserved in ["config", "Modules", "plugins", "plugin-data"] {
            let dir = base.join(reserved).join("proj");
            fs::create_dir_all(&dir).unwrap();
            let why = set_workspace(&ctx, &json!({ "path": dir.display().to_string() }))
                .expect_err("保留目录必须拒绝");
            assert!(why.contains("reserved"), "{why}");
        }

        let blocked = base.join("secret");
        fs::create_dir_all(&blocked).unwrap();
        ctx.deny_read_dirs = vec![blocked.clone()];
        let why = set_workspace(&ctx, &json!({ "path": blocked.display().to_string() }))
            .expect_err("读禁目录必须拒绝");
        assert!(why.contains("read-blocked"), "{why}");
        assert!(
            ctx.workspace.lock().unwrap().is_none(),
            "被拒绝时工作区状态必须不变"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn worktree_dir_name_prefixes_the_repo() {
        assert_eq!(worktree_dir_name("D:/a/b/myproj", "wt1"), "myproj-wt1");
        assert_eq!(
            worktree_dir_name(r"D:\x\repo-name", "feat/one"),
            "repo-name-feat/one"
        );
        // 末段取不到（空 / 根）⇒ 回退 `repo`
        assert_eq!(worktree_dir_name("", "wt"), "repo-wt");
        assert_eq!(worktree_dir_name("/", "wt"), "repo-wt");
    }

    /// `SendUserFile`（2026-10-11）：路径处理与 `Read` 同源、返回**可读的元信息**；
    /// 不存在的文件 / 目录都要**报错**（绝不静默成功）。
    #[test]
    fn send_user_file_reports_metadata_and_errors() {
        let dir = std::env::temp_dir().join(format!("lunac-userfile-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("report.txt");
        fs::write(&file, "hello world\n").unwrap();

        let ctx = test_ctx();
        let (receipt, payload) = send_user_file(
            &ctx,
            &json!({ "file_path": file.to_str().unwrap() }),
        )
        .expect("存在的文件应当成功");
        assert!(receipt.contains("Presented"), "回执应说明已呈递：{receipt}");
        assert_eq!(payload["kind"], json!("text"));
        assert_eq!(payload["name"], json!("report.txt"));
        assert_eq!(payload["size"], json!(12));
        // 未要求预览 ⇒ 不带 preview 字段（大文件 / 二进制默认不塞内容）
        assert!(payload.get("preview").is_none(), "默认不应有 preview：{payload}");

        // 分类：按扩展名
        let img = dir.join("pic.png");
        fs::write(&img, [0x89u8, 0x50, 0x4E, 0x47]).unwrap();
        let (_, ip) = send_user_file(&ctx, &json!({ "file_path": img.to_str().unwrap() })).unwrap();
        assert_eq!(ip["kind"], json!("image"));

        // 不存在的文件 ⇒ 可读错误（含路径），**不是** Ok
        let missing = dir.join("nope.txt");
        let err = send_user_file(&ctx, &json!({ "file_path": missing.to_str().unwrap() }))
            .expect_err("不存在的文件必须报错");
        assert!(err.contains("nope.txt"), "错误里应能看出是哪个文件：{err}");

        // 目录 ⇒ 明确拒绝（本工具只递单个文件）
        let err = send_user_file(&ctx, &json!({ "file_path": dir.to_str().unwrap() }))
            .expect_err("目录必须被拒");
        assert!(err.contains("is a directory"), "应当说明是目录：{err}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// 编码闸（2026-11-05，§待办 1-17 第 5 条）：
    /// ① 写入一律剥掉 UTF-8 BOM；② `.cmd` / `.bat` 含非 ASCII 直接拒绝且不落盘。
    #[test]
    fn write_strips_bom_and_refuses_non_ascii_cmd() {
        let dir = std::env::temp_dir().join(format!("lunac-encoding-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let txt = dir.join("note.txt");
        write(
            &ctx,
            &json!({ "file_path": txt.to_str().unwrap(), "content": "\u{feff}hello\n" }),
        )
        .expect("普通文本应写入");
        let bytes = fs::read(&txt).unwrap();
        assert!(
            !bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "写入必须剥掉 UTF-8 BOM"
        );

        let cmd = dir.join("run.cmd");
        let err = write(
            &ctx,
            &json!({
                "file_path": cmd.to_str().unwrap(),
                "content": "@echo off\necho 你好\n"
            }),
        )
        .expect_err("含中文的 .cmd 必须拒绝");
        assert!(err.contains("non-ASCII"), "错误要说明原因：{err}");
        assert!(!cmd.exists(), "被拒绝时不得落盘");

        write(
            &ctx,
            &json!({
                "file_path": cmd.to_str().unwrap(),
                "content": "@echo off\r\nnode \"%~dp0run.mjs\" %*\r\n"
            }),
        )
        .expect("纯 ASCII 的 .cmd 应允许");

        let _ = fs::remove_dir_all(&dir);
    }

    /// `SendUserFile` 的可选预览**严格有界**：文本被截断到字符上限，二进制 / 图片**永不**带正文。
    #[test]
    fn send_user_file_preview_is_bounded_and_binary_excluded() {
        let dir = std::env::temp_dir().join(format!("lunac-userfile-prev-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let big = dir.join("big.txt");
        let text: String = "x".repeat(FILE_PREVIEW_CHARS + 500);
        fs::write(&big, &text).unwrap();

        let ctx = test_ctx();
        let (_, payload) = send_user_file(
            &ctx,
            &json!({ "file_path": big.to_str().unwrap(), "preview": true }),
        )
        .unwrap();
        let prev = payload["preview"].as_str().expect("文本应带预览");
        assert_eq!(prev.chars().count(), FILE_PREVIEW_CHARS, "预览必须截断到上限");

        // 二进制（.png）：即使 preview=true 也不给正文
        let bin = dir.join("blob.png");
        fs::write(&bin, vec![0u8; 64]).unwrap();
        let (_, payload) =
            send_user_file(&ctx, &json!({ "file_path": bin.to_str().unwrap(), "preview": true }))
                .unwrap();
        assert!(payload.get("preview").is_none(), "二进制不应带预览：{payload}");
        assert_eq!(payload["kind"], json!("image"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// `PushNotification` 的节流判据（纯函数）：间隔内要等、到点即放行。
    #[test]
    fn push_notification_wait_ms_is_a_pure_gate() {
        let t = Instant::now();
        assert!(push_notification_wait_ms(t, None).is_none(), "首次一定放行");
        assert_eq!(
            push_notification_wait_ms(t, Some(t - Duration::from_millis(1))),
            Some(PUSH_NOTIFICATION_MIN_INTERVAL_MS - 1),
            "刚发过应当要等剩余时间"
        );
        assert!(
            push_notification_wait_ms(t, Some(t - Duration::from_millis(PUSH_NOTIFICATION_MIN_INTERVAL_MS as u64)))
                .is_none(),
            "到点即放行"
        );
    }

    /// `PushNotification`：首次成功且标题/正文被截断，**紧接着的第二次被节流拒绝**（防刷屏）。
    /// 用 `LAST_PUSH_NOTIFICATION` 复位保证这条断言与其他单测互不影响。
    #[test]
    fn push_notification_throttles_and_truncates() {
        if let Ok(mut g) = LAST_PUSH_NOTIFICATION.lock() {
            *g = None;
        }
        let long_title = "T".repeat(PUSH_TITLE_MAX_CHARS + 50);
        let long_body = "B".repeat(PUSH_BODY_MAX_CHARS + 50);
        let (receipt, payload) = push_notification(
            &json!({ "title": long_title, "body": long_body }),
        )
        .expect("首次通知应当成功");
        assert_eq!(payload["title"].as_str().unwrap().chars().count(), PUSH_TITLE_MAX_CHARS);
        assert_eq!(payload["body"].as_str().unwrap().chars().count(), PUSH_BODY_MAX_CHARS);
        assert!(receipt.contains("Notification sent"), "回执：{receipt}");

        // 紧接着再来一条 ⇒ 被节流（同一次测试内，无并发干扰）
        let err = push_notification(&json!({ "title": "again", "body": "again" }))
            .expect_err("间隔内第二次必须被拒");
        assert!(err.contains("rate-limited"), "应当说明被节流：{err}");

        // 空标题 / 空正文也要拒
        if let Ok(mut g) = LAST_PUSH_NOTIFICATION.lock() {
            *g = None;
        }
        assert!(push_notification(&json!({ "title": "", "body": "x" })).is_err());
        assert!(push_notification(&json!({ "title": "x", "body": "  " })).is_err());
        if let Ok(mut g) = LAST_PUSH_NOTIFICATION.lock() {
            *g = None;
        }
    }

    /// `NotebookEdit` 必须**只动目标 cell**，并保住 `nbformat` / `metadata` / 其它 cell，
    /// 缩进沿用原文件（避免整文件 diff 噪声）。
    #[test]
    fn notebook_edit_replaces_only_the_target_cell() {
        let dir = std::env::temp_dir().join(format!("lunac-nbedit-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("nb.ipynb");
        // 手写一份 Jupyter 落盘风格（indent=1、sort_keys）的 fixture
        let original = [
            "{",
            " \"cells\": [",
            "  {",
            "   \"cell_type\": \"code\",",
            "   \"execution_count\": null,",
            "   \"id\": \"keep-me\",",
            "   \"metadata\": {},",
            "   \"outputs\": [],",
            "   \"source\": [",
            "    \"print(1)\\n\"",
            "   ]",
            "  },",
            "  {",
            "   \"cell_type\": \"markdown\",",
            "   \"id\": \"edit-me\",",
            "   \"metadata\": {},",
            "   \"source\": [",
            "    \"old\\n\"",
            "   ]",
            "  }",
            " ],",
            " \"metadata\": {},",
            " \"nbformat\": 4,",
            " \"nbformat_minor\": 5",
            "}",
            "",
        ]
        .join("\n");
        fs::write(&path, &original).unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        let out = notebook_edit(
            &ctx,
            &json!({
                "notebook_path": path.to_str().unwrap(),
                "cell_id": "edit-me",
                "new_source": "line1\nline2\n"
            }),
        )
        .expect("NotebookEdit 应当成功");
        assert!(out.contains("Replaced"), "回执应说明做了什么：{out}");

        let after = fs::read_to_string(&path).unwrap();
        let doc: Value = serde_json::from_str(&after).unwrap();
        // 目标 cell 变了
        assert_eq!(doc.pointer("/cells/1/source"), Some(&json!(["line1\n", "line2\n"])));
        assert_eq!(
            doc.pointer("/cells/1/cell_type").and_then(Value::as_str),
            Some("markdown")
        );
        // 其它 cell / 顶层字段原样
        assert_eq!(doc.pointer("/cells/0/source"), Some(&json!(["print(1)\n"])));
        assert_eq!(doc.pointer("/cells/0/id").and_then(Value::as_str), Some("keep-me"));
        assert_eq!(doc.pointer("/cells/0/execution_count"), Some(&Value::Null));
        assert_eq!(doc.pointer("/nbformat"), Some(&json!(4)));
        assert_eq!(doc.pointer("/metadata"), Some(&json!({})));
        // 风格：缩进沿用 1 空格、末尾换行保留、未改动的 cell 逐字节不变
        assert!(after.contains("\n \"cells\": [\n"), "缩进应沿用原文件：{after}");
        assert!(after.ends_with("}\n"), "末尾换行应保留");
        assert!(
            after.contains("    \"print(1)\\n\"\n"),
            "未改动 cell 应逐字节不变：{after}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// `NotebookEdit` 的 insert / delete 两档：结构、id、其它 cell 同样保住。
    #[test]
    fn notebook_edit_inserts_and_deletes_cells() {
        let dir = std::env::temp_dir().join(format!("lunac-nbedit-id-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("nb.ipynb");
        let original = [
            "{",
            " \"cells\": [",
            "  {",
            "   \"cell_type\": \"code\",",
            "   \"execution_count\": null,",
            "   \"id\": \"c0\",",
            "   \"metadata\": {},",
            "   \"outputs\": [],",
            "   \"source\": [",
            "    \"a\"",
            "   ]",
            "  }",
            " ],",
            " \"metadata\": {},",
            " \"nbformat\": 4,",
            " \"nbformat_minor\": 5",
            "}",
            "",
        ]
        .join("\n");
        fs::write(&path, &original).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        // insert：在 index 0 插一个 markdown cell（用 id 的 notebook ⇒ 新 cell 也要带 id）
        notebook_edit(
            &ctx,
            &json!({
                "notebook_path": path.to_str().unwrap(),
                "cell_type": "markdown",
                "cell_number": 0,
                "new_source": "# Title",
                "edit_mode": "insert"
            }),
        )
        .expect("insert 应当成功");
        let doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            doc.pointer("/cells/0/cell_type").and_then(Value::as_str),
            Some("markdown")
        );
        assert_eq!(doc.pointer("/cells/0/source"), Some(&json!(["# Title"])));
        assert!(
            doc.pointer("/cells/0/id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
            "用 id 的 notebook，新 cell 必须带 id"
        );
        assert_eq!(
            doc.pointer("/cells/1/id").and_then(Value::as_str),
            Some("c0"),
            "原 cell 后移且不变"
        );

        // delete：按 id 删掉 c0
        notebook_edit(
            &ctx,
            &json!({ "notebook_path": path.to_str().unwrap(), "cell_id": "c0", "edit_mode": "delete" }),
        )
        .expect("delete 应当成功");
        let doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            doc.pointer("/cells").and_then(Value::as_array).map(|a| a.len()),
            Some(1)
        );
        assert_eq!(
            doc.pointer("/cells/0/cell_type").and_then(Value::as_str),
            Some("markdown")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// `NotebookEdit` 的错误必须清晰、不崩：缺文件 / 非 notebook / 找不到 cell / 参数非法。
    #[test]
    fn notebook_edit_reports_clear_errors() {
        let dir = std::env::temp_dir().join(format!("lunac-nbedit-err-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let missing = dir.join("nope.ipynb");
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": missing.to_str().unwrap(), "new_source": "" }),
        )
        .expect_err("缺文件要报错");
        assert!(why.contains("nope.ipynb"), "{why}");

        let bad = dir.join("bad.ipynb");
        fs::write(&bad, "not json").unwrap();
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": bad.to_str().unwrap(), "new_source": "" }),
        )
        .expect_err("非法 JSON 要报错");
        assert!(why.contains("not a valid notebook"), "{why}");

        let empty = dir.join("empty.json");
        fs::write(&empty, "{\"foo\": 1}").unwrap();
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": empty.to_str().unwrap(), "new_source": "x" }),
        )
        .expect_err("没有 cells 要报错");
        assert!(why.contains("cells"), "{why}");

        let nb = dir.join("ok.ipynb");
        fs::write(
            &nb,
            "{\n \"cells\": [],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}\n",
        )
        .unwrap();
        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": nb.to_str().unwrap(), "cell_id": "ghost", "new_source": "x" }),
        )
        .expect_err("找不到 cell 要报错");
        assert!(why.contains("ghost"), "{why}");

        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": nb.to_str().unwrap(), "new_source": "x", "edit_mode": "rename" }),
        )
        .expect_err("非法 edit_mode 要报错");
        assert!(why.contains("edit_mode"), "{why}");

        let why = notebook_edit(
            &ctx,
            &json!({ "notebook_path": nb.to_str().unwrap(), "new_source": "x", "edit_mode": "insert" }),
        )
        .expect_err("insert 缺 cell_type 要报错");
        assert!(why.contains("cell_type"), "{why}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// 多代理通信两件（A13，2026-10-05）的口径：
    ///   · 都在 `defs()` 里（无条件注册 —— 与 `Agent` 同族，模型要先看得到才可能在
    ///     子代理里用；子代理工具集由 `subagent_tool_defs()` 从主池推导 ⇒ 必须在主池里）；
    ///   · **都免审批**（只读写进程内的 peer 登记处，不碰本机、不发请求）；
    ///   · `ListPeers` 并行（纯读）、`SendMessage` 串行（改共享收件箱）；
    ///   · 都能被 `--disallowedTools` 裁掉；
    ///   · 都**不在** `gated_in_read_only` 里（只读档放行，与 `SessionSearch` 同级）。
    #[test]
    fn peer_tools_are_registered_and_ungated() {
        let all = defs(&[]);
        let ns = names(&all);
        for n in ["ListPeers", "SendMessage"] {
            assert!(ns.contains(&n.to_string()), "{n} 必须在内置工具表里");
            assert!(!needs_approval(n), "{n} 免审批（只读/纯内存，无本机副作用）");
            assert!(!gated_in_read_only(n), "{n} 只读档放行");
            assert!(!needs_bridge(n), "{n} 不走桥");
            let cut = defs(&[n.to_string()]);
            assert!(!names(&cut).contains(&n.to_string()), "disallowed 必须能裁掉 {n}");
        }
        assert!(parallel_safe("ListPeers"), "ListPeers 是纯读，进只读并行白名单");
        assert!(!parallel_safe("SendMessage"), "SendMessage 改共享收件箱，不并行");
    }

    /// 计划相位两件（A7）的口径：
    ///   · 都在 `defs()` 里（**无条件注册** —— 计划相位是运行期才翻转的，工具表却是
    ///     请求体里的固定前缀，事后没法增删，所以只能靠执行侧硬拒）；
    ///   · `EnterPlanMode` **免审批**（比 TodoWrite 还轻）、`ExitPlanMode` **要审批**
    ///     （那张卡就是它的产品）；
    ///   · 都不并行（前者改全局标志，后者等人回答）；
    ///   · 都能被 `--disallowedTools` 裁掉（不想让模型自作主张进计划模式的用户可以关）。
    #[test]
    fn plan_mode_tools_are_registered_and_gated() {
        let all = defs(&[]);
        for n in ["EnterPlanMode", "ExitPlanMode"] {
            assert!(
                names(&all).contains(&n.to_string()),
                "{n} 必须无条件注册：现在不放行只说明「此刻不在计划相位」，而不是这件工具不存在"
            );
            assert!(!parallel_safe(n), "{n} 必须串行");
            let cut = defs(&[n.to_string()]);
            assert_eq!(cut.len(), all.len() - 1, "disallowed 必须能裁掉 {n}");
        }
        assert!(
            !needs_approval("EnterPlanMode"),
            "进入计划模式只改一个进程内标志，不值得弹卡"
        );
        assert!(
            needs_approval("ExitPlanMode"),
            "批准计划必须过审批卡 —— 卡上那份计划是用户唯一的决策依据"
        );
        // 只读档不是「仍需审批」那一类：只读档下计划相位**退出也没意义**
        //（写类工具被用户档位永久拒绝），所以 `ExitPlanMode` 在只读档是被**拒**的，
        // 与这三件「照常放行、只补审批」的工具不同。
        assert!(!gated_in_read_only("ExitPlanMode"), "只读档不放行退出计划模式");
        assert!(!gated_in_read_only("EnterPlanMode"), "它本来就不问，不属这张表");
    }

    /// `write_blocked()` 是「写类能不能做」的唯一出口（2026-09-20 A7）：
    /// 两档的**拒因措辞必须分开**（用户该做的动作不同），放行时返回 `None`。
    #[test]
    fn write_blocked_names_the_action_the_user_must_take() {
        let mut ctx = test_ctx();
        assert_eq!(write_blocked(&ctx, "Write"), None, "默认档位下写类放行");

        ctx.plan_phase.store(true, Ordering::Relaxed);
        let why = write_blocked(&ctx, "Write").expect("计划相位必须拦住写类");
        assert!(
            why.contains("ExitPlanMode") && why.contains("approve"),
            "计划相位的拒因要指向「出计划、等批准」，实际是：{why}"
        );
        assert!(
            !why.contains("settings"),
            "别把计划相位说成「去改设置」——用户改设置也解不开它"
        );

        ctx.plan_phase.store(false, Ordering::Relaxed);
        ctx.read_only = true;
        let why = write_blocked(&ctx, "Cmd").expect("只读档必须拦住写类");
        assert!(
            why.contains("settings") && why.contains("project"),
            "只读档的拒因要指向「去设置里改档位」，实际是：{why}"
        );
        assert!(
            !why.contains("ExitPlanMode"),
            "只读档下批准计划也解不开写类的封锁，不能把模型引到那儿去"
        );

        // 两档同时成立时，报**用户档位**那条 —— 它是更硬的那道闸（计划相位解开了也没用）
        ctx.plan_phase.store(true, Ordering::Relaxed);
        let why = write_blocked(&ctx, "Edit").expect("两档叠加仍是拒");
        assert!(why.contains("settings"), "两档叠加时应报只读档，实际是：{why}");
    }

    /// 技能目录是工作区锁下**唯一**的放行例外（2026-10-06，q3 第 5 步）——
    /// 用户要「AI 运行时自建 skill，动手前提醒」，而锁下硬拒会让它连问都问不到。
    /// 四条判据：① 目录内放行；② **同前缀但不是子目录**（`skills-evil`）不放行；
    /// ③ `..` 绕过被 `normalize` 挡掉；④ 空 root 等于不开这道口子。
    #[test]
    fn skills_dir_is_the_only_workspace_lock_exception() {
        let root = Path::new(r"D:\lunac\skills");
        assert!(path_is_within(
            &normalize(Path::new(r"D:\lunac\skills\pomodoro\SKILL.md")),
            root
        ));
        assert!(path_is_within(&normalize(root), root), "目录本身也算在内");
        assert!(
            !path_is_within(
                &normalize(Path::new(r"D:\lunac\skills-evil\x.md")),
                root
            ),
            "同前缀但不是子目录 ⇒ 必须拒（按组件比，不是字符串前缀）"
        );
        assert!(
            !path_is_within(
                &normalize(Path::new(r"D:\lunac\skills\..\config\ai.json")),
                root
            ),
            "`..` 绕出 skills 之后不能还算是技能目录（resolve 已经 normalize 过）"
        );
        assert!(
            !path_is_within(&normalize(Path::new(r"D:\lunac\config\ai.json")), root),
            "完全不相干的路径不能过"
        );
        assert!(
            !path_is_within(Path::new(r"D:\lunac\skills\x.md"), Path::new("")),
            "没配技能目录 ⇒ 不开这道口子"
        );
    }

    /// 读禁目录（2026-10-13，桌宠模型目录保护）：**只拦读、独立于工作区锁**。
    /// ① 未配工作区（`locked=false`）+ deny 命中 ⇒ 读类被拒；
    /// ② deny 只影响读类（写类仍走 `guard`，放行）；
    /// ③ 不相干目录 / 同前缀非子目录（`petmodels-evil`）不误伤；空列表恒放行。
    #[test]
    fn guard_denies_read_in_deny_list_even_when_unlocked() {
        let mut ctx = test_ctx();
        ctx.deny_read_dirs = vec![PathBuf::from(r"D:\ws\petmodels")];
        assert!(!ctx.locked, "本用例刻意不配工作区锁");
        assert!(
            guard_read(&ctx, Path::new(r"D:\ws\petmodels\a\m.model3.json")).is_err(),
            "读禁目录内的文件必须拒读"
        );
        assert!(guard_read(&ctx, Path::new(r"D:\ws\petmodels")).is_err(), "目录本身也拒");
    }

    #[test]
    fn guard_does_not_deny_writes_for_read_only_deny() {
        let mut ctx = test_ctx();
        ctx.deny_read_dirs = vec![PathBuf::from(r"D:\ws\petmodels")];
        // 写类走 `guard`，不受读禁目录影响
        assert!(
            guard(&ctx, Path::new(r"D:\ws\petmodels\a.model3.json")).is_ok(),
            "读禁目录不该拦写类"
        );
    }

    #[test]
    fn guard_allow_when_dir_not_denied() {
        let mut ctx = test_ctx();
        ctx.deny_read_dirs = vec![PathBuf::from(r"D:\ws\petmodels")];
        assert!(guard_read(&ctx, Path::new(r"D:\ws\other\x.txt")).is_ok());
        assert!(
            guard_read(&ctx, Path::new(r"D:\ws\petmodels-evil\x.txt")).is_ok(),
            "同前缀但不是子目录 ⇒ 不误伤（按组件比）"
        );
        let empty = test_ctx();
        assert!(guard_read(&empty, Path::new(r"D:\ws\petmodels\x")).is_ok(), "空列表恒放行");
    }

    /// `LUNAC_DENY_READ_DIRS` 解析口径：`;` 分隔、忽略空白项、只收绝对路径。
    #[test]
    fn parse_deny_read_dirs_ignores_empty_and_relative() {
        assert!(parse_deny_read_dirs("").is_empty());
        assert!(parse_deny_read_dirs("   ").is_empty());
        assert!(parse_deny_read_dirs(" ; ; ").is_empty());
        assert_eq!(
            parse_deny_read_dirs(r"D:\a; D:\b ;; .\rel; rel\x"),
            vec![PathBuf::from(r"D:\a"), PathBuf::from(r"D:\b")],
            "相对路径（.\\rel / rel\\x）应被丢弃，绝对路径保留"
        );
    }

    /// `RepoMap`（2026-10-14）的注册 / 分档口径：在 `defs()` 里、**免审批**、只读档放行、
    /// 可被 `--disallowedTools` 裁掉；同时钉住「只读、不写盘」这一条 —— 不进写类。
    #[test]
    fn repo_map_tool_is_registered_and_ungated() {
        let all = defs(&[]);
        assert!(names(&all).contains(&"RepoMap".to_string()), "RepoMap 必须在内置工具表里");
        assert!(!needs_approval("RepoMap"), "只读本地文件，与 Read / Grep 同级 ⇒ 免审批");
        assert!(!gated_in_read_only("RepoMap"), "只读档放行");
        assert!(!needs_bridge("RepoMap"), "不走桥");
        let cut = defs(&["RepoMap".to_string()]);
        assert!(!names(&cut).contains(&"RepoMap".to_string()), "disallowed 必须能裁掉 RepoMap");
        assert_eq!(cut.len(), all.len() - 1);
    }

    /// `RepoMap` 的正则符号抽取：覆盖常见形态（Rust / TS / Python），且**行首注释与
    /// 行中字符串里的声明样式文本不被误捞**（精度边界的下限保证）。
    #[test]
    fn repo_map_extracts_common_symbols_and_suppresses_false_positives() {
        let rust = "pub fn alpha() {}\nstruct Beta;\nenum Gamma {}\ntrait Delta {}\nimpl Beta {}\nmod eps {}\n";
        let got = extract_symbols(rust, "rs");
        for n in ["alpha", "Beta", "Gamma", "Delta", "eps"] {
            assert!(got.contains(&n.to_string()), "Rust 应抽到 {n}：{got:?}");
        }

        let ts = "export function gamma() {}\nclass Delta {}\ninterface Epsilon {}\n\
                  const zeta = () => {};\nconst eta = (a) => a;\nconst theta = () => a;\n";
        let got = extract_symbols(ts, "ts");
        for n in ["gamma", "Delta", "Epsilon", "zeta", "eta", "theta"] {
            assert!(got.contains(&n.to_string()), "TS 应抽到 {n}：{got:?}");
        }

        let py = "def theta():\n    pass\nclass Iota:\n    pass\n";
        let got = extract_symbols(py, "py");
        assert!(got.contains(&"theta".to_string()) && got.contains(&"Iota".to_string()), "{got:?}");

        // 抑制误捞：注释行 / 字符串里的声明样式文本都不抽
        let noisy = "// fn commented_out\n/* fn also_commented\n * fn block_comment\n */\n\
                     let s = \"fn inside_string\";\nfn real_one() {}\n";
        let got = extract_symbols(noisy, "rs");
        assert!(got.contains(&"real_one".to_string()), "真实声明必须抽到：{got:?}");
        for bad in ["commented_out", "also_commented", "block_comment", "inside_string"] {
            assert!(!got.contains(&bad.to_string()), "{bad} 是误捞，不该出现：{got:?}");
        }
    }

    /// `RepoMap` 的**预算裁剪**：超预算必须截断，且输出绝不超预算；预算充足时全量输出。
    #[test]
    fn repo_map_render_trims_to_budget() {
        let entries: Vec<RepoEntry> = (0..50)
            .map(|i| RepoEntry {
                rel: format!("dir{}/file_{i}.rs", i),
                symbols: vec![format!("sym_{i}")],
            })
            .collect();
        let (text, shown) = render_repo_map(&entries, "[repo-map] header", 200);
        assert!(shown < entries.len(), "超预算必须截断：shown={shown}");
        assert!(
            text.chars().count() <= 200,
            "输出不得超预算：{}",
            text.chars().count()
        );

        let (full, all) = render_repo_map(&entries, "h", 100_000);
        assert_eq!(all, entries.len(), "预算充足时应全量输出");
        assert!(full.contains("dir0/file_0.rs"));
    }

    /// **安全项：deny 不被绕过** —— 在 `deny_read_dirs` 内造一个目录 + 源文件，
    /// 断言骨架里**不出现**该目录的文件 / 符号，而正常目录的照常出现。
    /// 这是「RepoMap 不得成为读禁目录后门」的验收点（策略级过滤，见 forbidden.md §禁用 1.1）。
    #[test]
    fn repo_map_skips_deny_read_dirs() {
        let root = std::env::temp_dir().join(format!("lunac-repomap-deny-{}", std::process::id()));
        let ok_dir = root.join("src");
        let deny_dir = root.join("secret");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&ok_dir).unwrap();
        fs::create_dir_all(&deny_dir).unwrap();
        fs::write(ok_dir.join("good.rs"), "pub fn visible_symbol() {}\n").unwrap();
        fs::write(deny_dir.join("hidden.rs"), "pub fn hidden_symbol() {}\n").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = root.clone();
        ctx.deny_read_dirs = vec![deny_dir.clone()];
        let out = repo_map(&ctx, &json!({})).expect("扫描应成功");

        assert!(out.contains("visible_symbol"), "正常目录的符号应在骨架里：{out}");
        assert!(out.contains("good.rs"), "正常文件应出现：{out}");
        assert!(!out.contains("hidden_symbol"), "deny 目录里的符号绝不能出现：{out}");
        assert!(!out.contains("hidden.rs"), "deny 目录里的文件绝不能出现：{out}");

        let _ = fs::remove_dir_all(&root);
    }

    /// `Agent` 的审批 / 并行 / 只读三条口径（A1 约束③；**A14 起「并行」一条已改**）：
    /// 要问（派生的是能写文件的代理）、**不进只读并行白名单**、只读档不放行。
    ///
    /// 关于第二条：A14 让「同一轮里的多个子代理」并发跑（上限 `SUBAGENT_PARALLELISM = 3`），
    /// 但那条路走的是 main.rs 的 `BatchKind::Subagent`（每线程一份 `detached` 的 `Cfg`），
    /// **刻意不并入 `parallel_safe` 这张只读白名单** —— 白名单里全是「不写盘、不发请求」的
    /// 纯读工具，而子代理两样都干。合进去会让「只读批」这个前提失效。
    #[test]
    fn agent_is_gated_and_serial() {
        assert!(needs_approval("Agent"), "派子代理这个决定要用户确认");
        assert!(!parallel_safe("Agent"), "子代理不走只读并行白名单（并发另有 BatchKind::Subagent）");
        assert!(!gated_in_read_only("Agent"), "只读档不放行 Agent");
    }

    /// 走桥的只读两族（A3 resources / A13 prompts）口径：**不在 `defs()` 里**（条件注册）、
    /// **必须走桥**、免审批、必须串行。
    #[test]
    fn mcp_read_side_tools_are_bridge_only_and_conditional() {
        let all = defs(&[]);
        for n in [
            "ListMcpResources",
            "ReadMcpResource",
            "ListMcpPrompts",
            "GetMcpPrompt",
        ] {
            assert!(
                !names(&all).contains(&n.to_string()),
                "{n} 不该出现在 defs() 里：它是条件注册的（用户没有工具文件时，它在固定前缀里纯占位）"
            );
            assert!(needs_bridge(n), "{n} 必须走 MCP 桥");
            assert!(!needs_approval(n), "{n} 只读本机自己的文件，与 Read 同级");
            assert!(!parallel_safe(n), "{n} 走单线程 stdio 桥，必须串行");
        }
        // CMD-071：旧名（带 `Tool` 后缀）仍被识别并归一化到规范名 —— 老会话 / 老提示词
        // 调 `*Tool` 时既不会被当成「未知工具」，也不会把别名重新塞回工具表。
        for (old, new) in [
            ("ListMcpResourcesTool", "ListMcpResources"),
            ("ReadMcpResourceTool", "ReadMcpResource"),
            ("ListMcpPromptsTool", "ListMcpPrompts"),
            ("GetMcpPromptTool", "GetMcpPrompt"),
        ] {
            assert_eq!(canonical_bridge_tool(old), new);
            assert!(needs_bridge(old), "旧名 {old} 必须继续命中桥");
        }
        assert_eq!(canonical_bridge_tool("Read"), "Read", "非桥工具原样返回");
        // 条件注册用的 schema 必须是一等公民形状
        for t in [
            list_resources_tool(),
            read_resource_tool(),
            list_prompts_tool(),
            get_prompt_tool(),
        ] {
            assert!(t.get("name").and_then(Value::as_str).is_some(), "缺 name");
            assert!(t.get("description").and_then(Value::as_str).is_some(), "缺 description");
            assert!(t.get("input_schema").is_some_and(Value::is_object), "缺 input_schema");
        }
        // `SessionSearch` / `MemorySearch` 是「走桥但在 defs() 里」的两个 —— 两边都要成立
        assert!(names(&all).contains(&"SessionSearch".to_string()));
        assert!(needs_bridge("SessionSearch"));
        assert!(names(&all).contains(&"MemorySearch".to_string()));
        assert!(needs_bridge("MemorySearch"));
        assert!(!needs_approval("MemorySearch"), "MemorySearch 只读长期记忆，与 Read 同级");
        assert!(!gated_in_read_only("MemorySearch"), "只读档放行（同 SessionSearch）");
        assert!(!parallel_safe("MemorySearch"), "走单线程 stdio 桥，必须串行");
        // 反向：普通内置工具不得被误判成走桥
        assert!(!needs_bridge("Read") && !needs_bridge("Agent"));
    }

    /// CMD-071：MCP 读侧工具改名后，**别名分发**必须继续工作。
    ///
    /// 四个规范名是工具表 / `system/init` 里唯一出现的名字；旧的 `*Tool` 只在分发层
    /// 归一化（`canonical_bridge_tool`），因此老会话、老提示词和用户脚本无需改写。
    #[test]
    fn legacy_mcp_tool_names_dispatch_to_canonical_names() {
        for (old, new) in [
            ("ListMcpResourcesTool", "ListMcpResources"),
            ("ReadMcpResourceTool", "ReadMcpResource"),
            ("ListMcpPromptsTool", "ListMcpPrompts"),
            ("GetMcpPromptTool", "GetMcpPrompt"),
        ] {
            assert_eq!(canonical_bridge_tool(old), new, "旧名必须归一化: {old}");
            assert!(needs_bridge(old), "旧名必须仍能进入桥分发: {old}");
            // 规范名本身保持在桥清单 / 工具 schema 里，别名不会反向污染。
            assert!(BRIDGE_TOOLS.contains(&new));
        }
        let schema_names: Vec<String> = [
            list_resources_tool(),
            read_resource_tool(),
            list_prompts_tool(),
            get_prompt_tool(),
        ]
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
        assert_eq!(
            schema_names,
            vec![
                "ListMcpResources",
                "ReadMcpResource",
                "ListMcpPrompts",
                "GetMcpPrompt",
            ],
            "schema 只暴露去掉 Tool 后缀的规范名"
        );
    }

    /// `Remember`（A4 长期记忆的写入侧）的口径：**不在 `defs()` 里**（条件注册）、
    /// **必须走桥**、**要审批**（跨会话副作用，比改一个文件更持久）、必须串行。
    ///
    /// 它与 resources 读侧那两件**刻意不同**的一点是「要不要问」—— 那两件是只读，
    /// 这件是写，别为了「统一」把它改成免审批。
    #[test]
    fn remember_is_bridge_only_gated_and_serial() {
        let all = defs(&[]);
        assert!(
            !names(&all).contains(&"Remember".to_string()),
            "Remember 不该出现在 defs() 里：没桥就写不进去，注册了也是必然失败"
        );
        assert!(needs_bridge("Remember"));
        assert!(needs_approval("Remember"), "写长期记忆要用户确认（前端按运行方式决定放不放行）");
        assert!(!gated_in_read_only("Remember"), "只读档不放行 Remember");
        assert!(!parallel_safe("Remember"), "走单线程 stdio 桥，必须串行");

        let t = remember_tool();
        assert_eq!(t.get("name").and_then(Value::as_str), Some("Remember"));
        assert!(t.get("description").and_then(Value::as_str).is_some(), "缺 description");
        let required = t
            .pointer("/input_schema/required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(required.contains(&json!("content")), "content 必填");
    }

    /// 桌宠模型数据（CMD-061）：**不在 `defs()` 里**（条件注册）、**必须走桥**、
    /// 审批 / 只读档拦截都**逐 action** 判 —— 只读四条不许写盘，写六条按写类拦。
    #[test]
    fn pet_model_config_is_bridge_only_with_action_level_gating() {
        let all = defs(&[]);
        let name = "PetModelConfig";
        assert!(
            !names(&all).contains(&name.to_string()),
            "{name} 不该出现在 defs() 里：模型目录只有宿主知道，没桥就是必然失败的工具"
        );
        assert!(BRIDGE_TOOLS.contains(&name), "{name} 必须进 BRIDGE_TOOLS");
        assert!(needs_bridge(name), "{name} 必须走 MCP 桥");
        assert!(needs_approval(name), "{name} 有写类 action ⇒ 名字级一律按要问记账");
        assert!(!parallel_safe(name), "{name} 走单线程 stdio 桥，必须串行");

        // 四条只读：免审批（`needs_approval_with` 先用这张表摘出去）+ 只读档放行。
        for action in ["get_aliases", "list_motions", "list_motion_chains", "list_chains"] {
            let input = json!({ "action": action });
            assert!(plugin_read_only_action(name, &input), "{action} 应当只读");
            assert!(!plugin_action_writes(name, &input), "{action} 不该按写类拦");
        }
        // 六条写：与只读表严格互补。
        for action in [
            "set_alias",
            "delete_alias",
            "save_motion_chain",
            "delete_motion_chain",
            "save_chain",
            "delete_chain",
        ] {
            let input = json!({ "action": action, "name": "x", "param_id": "ParamAngleX" });
            assert!(!plugin_read_only_action(name, &input), "{action} 不是只读");
            assert!(plugin_action_writes(name, &input), "{action} 必须按写类拦");
        }
        // 缺 action / 未知 action ⇒ 按写类兜底（猜错的代价必须是「多问一次」）。
        for input in [json!({}), json!({ "action": "nuke" })] {
            assert!(!plugin_read_only_action(name, &input), "{input}");
            assert!(plugin_action_writes(name, &input), "{input}");
        }
        // 别的工具名不因为这张表里多了一行而被误判。
        assert!(!plugin_action_writes("Write", &json!({ "action": "set_alias" })));

        // schema 是一等公民形状：只有 `action` 必填，枚举正好十条。
        let tool = pet_model_config_tool();
        assert_eq!(tool.get("name").and_then(Value::as_str), Some(name));
        assert!(tool.get("description").and_then(Value::as_str).is_some(), "缺 description");
        assert!(tool.get("input_schema").is_some_and(Value::is_object), "缺 input_schema");
        assert_eq!(
            tool.pointer("/input_schema/required").and_then(Value::as_array),
            Some(&vec![json!("action")]),
            "只有 action 必填"
        );
        let actions = tool
            .pointer("/input_schema/properties/action/enum")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(actions.len(), 10, "十种 action：{actions:?}");
        for action in ["get_aliases", "delete_chain"] {
            assert!(actions.contains(&json!(action)), "{action} 应在枚举里");
        }
    }

    /// 插件存储 / 工具链（CMD-052B）：**不在 `defs()` 里**（条件注册）、**必须走桥**、
    /// 审批与只读档拦截都**逐 action** 判，schema 是一等公民形状。
    #[test]
    fn plugin_storage_and_toolchain_are_bridge_tools_with_action_level_gating() {
        let all = defs(&[]);
        for n in ["PluginStorage", "PluginToolchain"] {
            assert!(
                !names(&all).contains(&n.to_string()),
                "{n} 不该出现在 defs() 里：插件桶在宿主侧，没桥就是必然失败的工具"
            );
            assert!(BRIDGE_TOOLS.contains(&n), "{n} 必须进 BRIDGE_TOOLS");
            assert!(needs_bridge(n), "{n} 必须走 MCP 桥");
            assert!(needs_approval(n), "{n} 有写类 action ⇒ 名字级一律按要问记账");
            assert!(!parallel_safe(n), "{n} 走单线程 stdio 桥，必须串行");
        }
        // 只读 action：免审批 + 只读档放行。
        for input in [
            json!({ "action": "list", "plugin_id": "demo.kv" }),
            json!({ "action": "get", "plugin_id": "demo.kv", "key": "theme" }),
        ] {
            assert!(plugin_read_only_action("PluginStorage", &input), "{input}");
            assert!(!plugin_action_writes("PluginStorage", &input), "{input}");
        }
        let status = json!({ "action": "status", "plugin_id": "demo.tc" });
        assert!(plugin_read_only_action("PluginToolchain", &status));
        assert!(!plugin_action_writes("PluginToolchain", &status));
        // 写类 action：只读档直接拒（审批由 main.rs 的 `needs_approval_with` 判）。
        for input in [
            json!({ "action": "set", "plugin_id": "demo.kv", "key": "theme", "value": 1 }),
            json!({ "action": "delete", "plugin_id": "demo.kv", "key": "theme" }),
            json!({ "action": "clear", "plugin_id": "demo.kv" }),
            // 缺 action / 未知 action ⇒ 按写类兜底：猜错的代价必须是「多问一次」。
            json!({ "plugin_id": "demo.kv" }),
            json!({ "action": "nuke", "plugin_id": "demo.kv" }),
        ] {
            assert!(!plugin_read_only_action("PluginStorage", &input), "{input}");
            assert!(plugin_action_writes("PluginStorage", &input), "{input}");
        }
        for action in ["grant", "revoke", "install", "build", "stop"] {
            let input = json!({ "action": action, "plugin_id": "demo.tc" });
            assert!(!plugin_read_only_action("PluginToolchain", &input), "{action}");
            assert!(plugin_action_writes("PluginToolchain", &input), "{action}");
        }
        // 别的工具名永远不落进这张表（那些的拦截在 `tools::run` 那条路上）。
        assert!(!plugin_action_writes("Write", &json!({})));
        assert!(!plugin_action_writes("Read", &json!({})));
        // schema：条件注册用的一等公民形状 + 必填项。
        for (tool, required) in [
            (plugin_storage_tool(), vec!["action", "plugin_id"]),
            (plugin_toolchain_tool(), vec!["action", "plugin_id"]),
        ] {
            assert!(tool.get("name").and_then(Value::as_str).is_some(), "缺 name");
            assert!(
                tool.get("description").and_then(Value::as_str).is_some(),
                "缺 description"
            );
            assert!(
                tool.get("input_schema").is_some_and(Value::is_object),
                "缺 input_schema"
            );
            let got = tool
                .pointer("/input_schema/required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for field in required {
                assert!(got.contains(&json!(field)), "{field} 必填");
            }
        }
        // `purge` 只属于 revoke，且是可选的布尔。
        assert_eq!(
            plugin_toolchain_tool().pointer("/input_schema/properties/purge/type"),
            Some(&json!("boolean"))
        );
    }

    /// 桌宠自我区（2026-10-13 人格地基）两件口径：**不在 `defs()` 里**（条件注册）、
    /// **必须走桥**、必须串行；且**没有任何一件能写核心人格**
    /// —— 桥只给「只追加」两条，合并只能走宿主命令（AI 侧到不了）。
    ///
    /// 「要不要弹卡」两件**刻意不同**：
    ///   · `PetGrowth` **要**（与 `Remember` 同判据：写的是跨会话、会被注入以后每一轮的持久文本）。
    ///   · `PetPersonaSuggest` **不要** —— 它**只写一条「建议」**、**不改任何会被注入的内容**，
    ///     真要生效还需用户之后亲手「接受 → 合并」。判据：**只写建议 ≠ 直接改人格**，
    ///     故第一道门可省（若这里也弹卡，就对「改人格」问两次）。
    #[test]
    fn pet_self_tools_are_bridge_only_serial_and_append_only() {
        let all = defs(&[]);
        for n in ["PetGrowth", "PetPersonaSuggest"] {
            assert!(!names(&all).contains(&n.to_string()), "{n} 不该出现在 defs() 里（条件注册）");
            assert!(needs_bridge(n), "{n} 必须走 MCP 桥");
            assert!(!gated_in_read_only(n), "{n} 不在「只读档仍要问」那张表里");
            assert!(!parallel_safe(n), "{n} 走单线程 stdio 桥，必须串行");
        }
        // 审批口径两件不同：成长笔记要（与 Remember 同判据），人格建议不要（只写建议、不改注入内容）
        assert!(
            needs_approval("PetGrowth") && needs_approval("Remember"),
            "PetGrowth 写跨会话持久文本，与 Remember 同判据：要审批"
        );
        assert!(
            !needs_approval("PetPersonaSuggest"),
            "PetPersonaSuggest 只写「建议」、不改任何注入内容，等用户合并才生效 ⇒ 不弹卡"
        );
        // schema 是一等公民形状，且**只有 content**（没有「改核心人格」那种入参形态）
        for t in [pet_growth_tool(), persona_suggestion_tool()] {
            assert!(t.get("name").and_then(Value::as_str).is_some(), "缺 name");
            assert!(t.get("description").and_then(Value::as_str).is_some(), "缺 description");
            let required = t
                .pointer("/input_schema/required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            assert_eq!(required, vec![json!("content")], "只应有 content 一个必填项");
        }
        // 「AI 无改核心人格路径」的 agent 侧证据：能到达宿主的工具**恰好**是这些（新增一件
        // 都意味着 AI 多了一条到宿主的路径，必须在这里显式登记）；**没有**任何写人格的一件。
        assert_eq!(
            BRIDGE_TOOLS,
            [
                "SessionSearch",
                "MemorySearch",
                "ResourceHubSearch",
                "SourceInstall",
                "ListMcpResources",
                "ReadMcpResource",
                "ListMcpPrompts",
                "GetMcpPrompt",
                "Remember",
                "PetGrowth",
                "PetPersonaSuggest",
                // CMD-052B：插件存储 / 工具链（写的是插件桶，**不是**人格文件）。
                "PluginStorage",
                "PluginToolchain",
                // CMD-061：桌宠模型数据（写的是模型目录里的旁挂 JSON，**不是**人格文件）。
                "PetModelConfig",
            ],
            "走桥工具清单变更必须显式登记（AI 到宿主的每条路径都在这里）"
        );
    }

    /// 没超预算的结果必须**逐字节原样**回给模型（不许多出任何说明文字、不许碰磁盘）
    #[test]
    fn under_budget_is_untouched() {
        let s = "ok".repeat(1_000); // 2000 字符 < 12k
        assert_eq!(apply_budget("Cmd", s.clone()), s);
    }

    /// CMD-104（S-2）：`Read` 的内联预算提到 32k（匹配 800 行窗口），其余工具仍是 12k。
    /// 20k 的 Read 结果必须原样内联；40k 的仍要落盘，且内联预览体积受控。
    #[test]
    fn read_budget_is_32k_while_other_tools_stay_at_12k() {
        assert_eq!(spill_threshold("Read"), READ_SPILL_THRESHOLD);
        assert_eq!(spill_threshold("Cmd"), SPILL_THRESHOLD);
        assert_eq!(spill_threshold("Grep"), SPILL_THRESHOLD);
        assert!(READ_SPILL_THRESHOLD > SPILL_THRESHOLD);

        // 20k 的 Read 输出：逐字原样内联，不落盘、不加说明。
        let inline = "x".repeat(20_000);
        assert_eq!(apply_budget("Read", inline.clone()), inline);

        // 同样 20k 交给别的工具：仍按 12k 收口（预算分流没波及别的工具）。
        let other = apply_budget("Cmd", inline.clone());
        assert_ne!(other, inline, "Cmd 的预算不许跟着 Read 一起放宽");
        assert!(other.len() < inline.len(), "Cmd 超预算必须收口");

        // 40k 的 Read 输出：仍然落盘，预览里带路径，内联体积受控。
        let big = format!("READ_BUDGET_TEST{}", "y".repeat(40_000));
        let out = apply_budget("Read", big.clone());
        assert!(out.contains("output saved to"), "40k 必须落盘");
        assert!(out.chars().count() < READ_SPILL_THRESHOLD, "内联体积仍受控");
        // 清掉本次两次落盘（Cmd 的 20k、Read 的 40k），不留垃圾
        if let Ok(entries) = fs::read_dir(output_dir()) {
            for path in entries.flatten().map(|e| e.path()) {
                if let Ok(text) = fs::read_to_string(&path) {
                    if text == big || text == inline {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }
    }

    /// 超预算：头尾都留、省略量算得对、多字节字符不许切在半路（切错会 panic）
    #[test]
    fn preview_keeps_head_and_tail_on_char_boundaries() {
        let body: String = "中文😀".chars().cycle().take(20_000).collect();
        let total = body.chars().count();
        let out = preview(&body, total, 42, "[note]");

        let head: String = body.chars().take(INLINE_HEAD_CHARS).collect();
        let tail: String = body.chars().skip(total - INLINE_TAIL_CHARS).collect();
        let omitted = total - INLINE_HEAD_CHARS - INLINE_TAIL_CHARS;

        assert!(out.starts_with(&head), "必须保留头部");
        assert!(out.ends_with("[note]"), "说明必须在最末");
        assert!(out.contains(&tail), "必须保留尾部");
        assert!(out.contains(&format!(
            "{omitted} chars omitted — {total} chars / 42 lines in total"
        )));
        // 内联体积必须真受控：头 + 尾 + 说明（说明约 150 字符）
        assert!(out.chars().count() < SPILL_THRESHOLD, "内联不该超过预算");
    }

    /// 工具名可能带 MCP 前缀/奇怪字符，文件名片段只允许字母数字与 - _
    #[test]
    fn spill_file_name_is_sanitized() {
        assert_eq!(safe_name("mcp__my-tool"), "mcp__my-tool");
        assert_eq!(safe_name("Cmd"), "Cmd");
        assert_eq!(safe_name("a/b:c*d"), "a_b_c_d");
    }

    /// 并行白名单：只读的可以并行；写类 / 命令 / MCP / 交互 / 技能一律串行
    #[test]
    fn only_read_only_tools_may_run_in_parallel() {
        for n in [
            "Read",
            "Glob",
            "Grep",
            "WebSearch",
            "WebFetch",
            "TodoWrite",
            "ImageMeasure",
            // CMD-113：只读一个本地图片 + 纯本地 WinRT 识别 ⇒ 与 ImageMeasure 同级。
            "OcrImage",
        ] {
            assert!(parallel_safe(n), "{n} 应可并行");
        }
        for n in [
            "Write",
            "Edit",
            "Cmd",
            "PowerShell",
            "AskUserQuestion",
            // 写类：会生成一张新 PNG（§待办 3-19 第二步）—— 与 Write 同级，串行。
            "ImageAnnotate",
            // 技能按最坏模式算：fork 会派生能写文件、发 API 的子代理（A5）。
            // A14 的「多子代理并发」同样**不从这里放行** —— 它按入参解析出 fork（见
            // main.rs 的 `subagent_call()`），走 `BatchKind::Subagent` 那条专用批。
            "Skill",
            "mcp__fetch", // MCP 工具名带前缀，副作用未知且共用一条通道
            "Unknown",
        ] {
            assert!(!parallel_safe(n), "{n} 不该并行");
        }
    }

    /// `OcrImage`（CMD-113）：与 `ImageMeasure` **同一档**判据 —— 只读一个用户明确指定的
    /// 本地图片、纯本地 WinRT 识别 ⇒ 已注册、免审批、只读档放行、可并行。
    #[test]
    fn ocr_image_is_read_only_and_needs_no_approval() {
        assert!(
            names(&defs(&[])).contains(&"OcrImage".to_string()),
            "OcrImage 必须在内置工具表里"
        );
        assert!(
            !needs_approval("OcrImage"),
            "只读一个本地图片，与 Read / ImageMeasure 同级 ⇒ 免审批"
        );
        assert!(
            !gated_in_read_only("OcrImage"),
            "只读档放行（不是「问了再做」）"
        );
        assert!(parallel_safe("OcrImage"), "纯本地只读 ⇒ 可并行");
        assert!(!needs_bridge("OcrImage"), "OcrImage 不走 MCP 桥");
    }

    /// 落盘正文必须留在 Read / Grep 能打开的体积内，且切在字符边界上
    #[test]
    fn spill_body_is_byte_capped_on_a_char_boundary() {
        let small = "x".repeat(1_000);
        assert_eq!(capped_body(&small), (small.as_str(), false));

        // 多字节字符铺满：砍点必然落在字符中间，必须回退到边界（否则 panic）
        let big: String = "中".repeat(MAX_SPILL_BYTES); // 3 字节/字 → 远超上限
        let (cut, was_cut) = capped_body(&big);
        assert!(was_cut);
        assert!(cut.len() <= MAX_SPILL_BYTES);
        assert!(cut.len() > MAX_SPILL_BYTES - 4, "只该回退几个字节，不该砍多");
        assert!(big.starts_with(cut));
    }

    /// 真落盘一次（唯一的碰盘测试）：文件写在 output_dir() 下、内容与全文逐字一致、
    /// 预览里给出的路径就是它 —— 也就是模型拿来 Read/Grep 的那条路径。
    #[test]
    fn spill_writes_the_full_body_into_the_output_dir() {
        let body: String = "行\n".repeat(SPILL_THRESHOLD); // 远超内联预算
        let out = apply_budget("Cmd", body.clone());
        let dir = output_dir();

        let path = fs::read_dir(&dir)
            .expect("落盘目录应已在写入前创建")
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.extension().and_then(|e| e.to_str()) == Some("txt")
                    && fs::read_to_string(p).map(|t| t == body).unwrap_or(false)
            })
            .expect("找不到刚落的文件，或文件内容与全文不一致");

        assert!(out.contains(&path.display().to_string()), "预览必须附落盘路径");
        assert!(out.ends_with("]"), "说明必须在最末");
        let _ = fs::remove_file(&path);
    }

    /// 兜底源**真机联网**验证 —— 手动跑：`cargo test -- --ignored --nocapture`
    ///
    /// 为什么不进常规 `cargo test`：依赖外网 + 对方页面结构，离线 / CI 必挂，跑一次还要
    /// 几秒（进程内 1.1s 节流）。但它**必须可一键重跑**：Bing / 百度都没有公开免费的
    /// SERP API，兜底全是抓结果页，**对方一改版就会静默退化成 0 条** —— 只有真跑才看得见。
    ///
    /// 验收口径（2026-09-17 用户定）：**四家付费服务商（bocha / tavily / exa / firecrawl）
    /// 的「成功」路径不验证** —— 预算原因拿不到可用 key，那条路径只保证「请求形状 + 错误
    /// 透传 + 回落」正确（已验）。**只要兜底链在，WebSearch 在未配 key 时就是可用的**，
    /// 这就是本测试要守的东西。
    #[test]
    #[ignore = "需要外网：真抓 Bing RSS / Bing HTML / 百度结果页"]
    fn fallback_scrapers_still_parse_live_pages() {
        let q = "Rust 异步编程";
        let sources: [SearchSource; 3] = [
            ("bing rss", bing_rss_search),
            ("bing html", bing_html_search),
            ("baidu", baidu_search),
        ];

        // 每家只打一次：兜底是「蹭」别人结果页，重复请求容易触发限流（202/429）。
        let mut results: Vec<(&str, Result<usize, String>)> = Vec::new();
        for (name, f) in sources {
            let r = match f(q, 5) {
                Ok(hits) => Ok(hits.len()),
                Err(e) => Err(e),
            };
            results.push((name, r));
        }
        for (name, r) in &results {
            match r {
                Ok(n) => olog!("[fallback-verify] {name}: OK {n} 条"),
                Err(e) => olog!("[fallback-verify] {name}: FAILED {e}"),
            }
        }

        // 「至少一级可用」等价于 `scraped_search()` 能返回结果 —— 那条链就是按顺序取
        // 第一个非空，不必再整个重跑一遍（会平白多三轮请求）。
        assert!(
            results.iter().any(|(_, r)| matches!(r, Ok(n) if *n > 0)),
            "兜底三级全部不可用 ⇒ 未配 key 时 WebSearch 彻底失效：{results:?}"
        );
        // 另外单独钉住 Bing RSS：文档标注它「比抓 HTML 稳得多」（干净 XML、`<link>` 就是
        // 真实 URL），是整条链的**首选**。不单独钉的话，「它挂了但百度还活着」会被上面
        // 那条「至少一级」掩盖过去 —— 结果能用但质量/来源会悄悄降级。
        let rss_ok = results
            .iter()
            .find(|(n, _)| *n == "bing rss")
            .map(|(_, r)| matches!(r, Ok(n) if *n > 0))
            .unwrap_or(false);
        assert!(rss_ok, "Bing RSS 兜底挂了（UA / Accept-Language 失效或对方改版）：{results:?}");
    }

    /// 子目录记忆懒加载的**触发判据**（2026-10-12，§待办 3-1a 子目录级）：
    /// 只认显式路径参数 —— 文件类取父目录、目录类取自身、其余工具与缺参一律 None。
    #[test]
    fn touched_dir_is_derived_only_from_explicit_path_args() {
        let cwd = Path::new(r"D:\ws");
        // Read/Write/Edit（file_path）→ 父目录；相对路径按 cwd 解析
        assert_eq!(
            touched_dir(cwd, "Read", &json!({ "file_path": r"D:\ws\sub\a.txt" })),
            Some(PathBuf::from(r"D:\ws\sub"))
        );
        assert_eq!(
            touched_dir(cwd, "Edit", &json!({ "file_path": r"sub\deep\b.txt" })),
            Some(PathBuf::from(r"D:\ws\sub\deep"))
        );
        // NotebookEdit 的 notebook_path 同理；SendUserFile 的 file_path 同理
        assert_eq!(
            touched_dir(cwd, "NotebookEdit", &json!({ "notebook_path": r"D:\ws\nb\x.ipynb" })),
            Some(PathBuf::from(r"D:\ws\nb"))
        );
        assert_eq!(
            touched_dir(cwd, "SendUserFile", &json!({ "file_path": r"D:\ws\out\report.txt" })),
            Some(PathBuf::from(r"D:\ws\out"))
        );
        // Glob/Grep 的 path 本身是目录
        assert_eq!(
            touched_dir(cwd, "Grep", &json!({ "path": r"D:\ws\sub" })),
            Some(PathBuf::from(r"D:\ws\sub"))
        );
        // `..` 被 normalize 吃掉，不会伪造出一个「更深」的目录
        assert_eq!(
            touched_dir(cwd, "Read", &json!({ "file_path": r"D:\ws\sub\..\a.txt" })),
            Some(PathBuf::from(r"D:\ws"))
        );
        // 缺参 / 空参 / 非字符串 → None
        assert_eq!(touched_dir(cwd, "Read", &json!({})), None);
        assert_eq!(touched_dir(cwd, "Read", &json!({ "file_path": "   " })), None);
        assert_eq!(touched_dir(cwd, "Read", &json!({ "file_path": 5 })), None);
        // 不解析命令行的工具 → None（Cmd/PowerShell 不改「当前触达目录」，见 path_arg_kind 注释）
        assert_eq!(touched_dir(cwd, "Cmd", &json!({ "command": "cd sub && dir" })), None);
        assert_eq!(touched_dir(cwd, "PowerShell", &json!({ "command": "ls" })), None);
        // 工具名不在判据表里 → None
        assert_eq!(touched_dir(cwd, "Agent", &json!({ "file_path": r"D:\ws\sub\x" })), None);
    }

    /// 「够格子目录」的三条判据：在 cwd 内且严格更深 / 任一层不在忽略名单 / 深度不超上限。
    #[test]
    fn eligible_subdir_enforces_boundary_ignores_and_depth() {
        let cwd = Path::new(r"D:\ws");
        // 正例
        assert!(eligible_subdir(cwd, Path::new(r"D:\ws\sub")));
        assert!(eligible_subdir(cwd, Path::new(r"D:\ws\a\b\c")));
        // 边界：cwd 自己、工作区之外、同前缀但不是子目录、父级/盘根
        assert!(!eligible_subdir(cwd, cwd), "cwd 本身不算子目录（那是固定前缀那一层）");
        assert!(!eligible_subdir(cwd, Path::new(r"D:\other\sub")), "工作区之外不算");
        assert!(!eligible_subdir(cwd, Path::new(r"D:\ws-evil")), "同前缀但不是子目录");
        assert!(!eligible_subdir(cwd, Path::new(r"D:\")), "父级/盘根不算");
        // 忽略名单：命中**任一层**即跳过（含其子目录）
        for bad in [
            ".git", "node_modules", "target", "dist", "out", "build", "__pycache__",
        ] {
            assert!(
                !eligible_subdir(cwd, &Path::new(r"D:\ws").join(bad)),
                "{bad} 在忽略名单里"
            );
            assert!(
                !eligible_subdir(cwd, &Path::new(r"D:\ws").join(bad).join("deep")),
                "{bad} 的子目录同样跳过"
            );
        }
        assert!(
            !eligible_subdir(cwd, Path::new(r"D:\ws\Node_Modules")),
            "忽略名单大小写无关"
        );
        // 深度上限：恰好到上限可以、再多一层不行
        let at_max: PathBuf = (1..=MAX_SUBDIR_MEMORY_DEPTH)
            .map(|i| format!("d{i}"))
            .collect();
        let over: PathBuf = (1..=MAX_SUBDIR_MEMORY_DEPTH + 1)
            .map(|i| format!("d{i}"))
            .collect();
        assert!(eligible_subdir(cwd, &Path::new(r"D:\ws").join(at_max)), "恰好到上限可以");
        assert!(!eligible_subdir(cwd, &Path::new(r"D:\ws").join(over)), "超过深度上限要跳过");
    }

    // ── TodoWrite 的任务依赖（§待办 3-22 S3 第一片，2026-10-31）──────

    fn todo_input(items: Value) -> Value {
        json!({ "todos": items })
    }

    /// 就绪 / 阻塞的判定：前置完成 ⇒ Ready；前置未完成 ⇒ Blocked。
    #[test]
    fn todo_dependencies_split_ready_and_blocked() {
        let out = todo_write(&todo_input(json!([
            { "id": "a", "content": "build", "status": "completed", "activeForm": "building" },
            { "id": "b", "content": "test", "status": "pending", "activeForm": "testing", "blocked_by": ["a"] },
            { "id": "c", "content": "ship", "status": "pending", "activeForm": "shipping", "blocked_by": ["b"] }
        ])))
        .expect("依赖关系合法，应通过");
        assert!(out.contains("1. [completed] build (id: a)"), "{out}");
        assert!(out.contains("(id: b; blocked by a)"), "{out}");
        assert!(out.contains("(id: c; blocked by b)"), "{out}");
        assert!(out.contains("Ready: b · Blocked: c"), "{out}");
    }

    /// 不用依赖时回执必须与改造前**逐字一致**（老清单不受影响）。
    #[test]
    fn todo_without_dependencies_keeps_the_old_receipt() {
        let out = todo_write(&todo_input(json!([
            { "content": "build", "status": "pending", "activeForm": "building" }
        ])))
        .unwrap();
        assert_eq!(
            out,
            "Todos have been modified successfully. Keep the list up to date — at most one entry \
             in_progress, and flip an entry to completed as soon as it is done.\n1. [pending] build"
        );
    }

    // ── TaskPhase（2026-11-21）──────────────────────────────────────

    #[test]
    fn task_phase_validates_state_and_text() {
        assert_eq!(
            task_phase(&json!({"state":"start","title":" 第一步 "})).unwrap(),
            "phase started: 第一步"
        );
        assert_eq!(
            task_phase(&json!({"state":"done","summary":"完成"})).unwrap(),
            "phase summary recorded"
        );
        assert!(task_phase(&json!({"state":"start"})).is_err());
        assert!(task_phase(&json!({"state":"done","summary":" "})).is_err());
        assert!(task_phase(&json!({"state":"other"})).is_err());
    }

    /// 依赖环 / 未知 id / 自依赖 / 重复 id 一律报错，不静默丢边。
    #[test]
    fn todo_dependency_errors_are_rejected_with_actionable_messages() {
        let cycle = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a", "blocked_by": ["b"] },
            { "id": "b", "content": "B", "status": "pending", "activeForm": "b", "blocked_by": ["a"] }
        ])))
        .expect_err("环必须拒");
        assert!(cycle.contains("cycle") && cycle.contains("a") && cycle.contains("b"), "{cycle}");

        let unknown = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a", "blocked_by": ["nope"] }
        ])))
        .expect_err("未知 id 必须拒");
        assert!(unknown.contains("nope"), "{unknown}");

        let selfish = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a", "blocked_by": ["a"] }
        ])))
        .expect_err("自依赖必须拒");
        assert!(selfish.contains("itself"), "{selfish}");

        let dup = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a" },
            { "id": "a", "content": "B", "status": "pending", "activeForm": "b" }
        ])))
        .expect_err("重复 id 必须拒");
        assert!(dup.contains("twice"), "{dup}");
    }

    /// 就绪态是**硬约束**（§待办 3-22 分片 3）：前置没完成就不许标 in_progress。
    #[test]
    fn todo_refuses_to_start_a_step_whose_prerequisite_is_unfinished() {
        let err = todo_write(&todo_input(json!([
            { "id": "build", "content": "build", "status": "pending", "activeForm": "building" },
            { "id": "test", "content": "test", "status": "in_progress", "activeForm": "testing",
              "blocked_by": ["build"] }
        ])))
        .expect_err("前置未完成时开工必须拒");
        assert!(err.contains("prerequisite") && err.contains("build"), "{err}");

        // 前置完成后同一份清单就通过了，且 in_progress 的不再混进 Ready/Blocked。
        let ok = todo_write(&todo_input(json!([
            { "id": "build", "content": "build", "status": "completed", "activeForm": "building" },
            { "id": "test", "content": "test", "status": "in_progress", "activeForm": "testing",
              "blocked_by": ["build"] },
            { "id": "ship", "content": "ship", "status": "pending", "activeForm": "shipping",
              "blocked_by": ["test"] }
        ])))
        .expect("前置已完成 ⇒ 允许开工");
        assert!(ok.contains("Ready: none · Blocked: ship"), "{ok}");
    }

    /// 反向保护：把某个前置改回 pending（重新规划）时，**已完成**的条目不受牵连。
    #[test]
    fn todo_completed_entries_are_not_blocked_by_a_reopened_prerequisite() {
        let out = todo_write(&todo_input(json!([
            { "id": "a", "content": "A", "status": "pending", "activeForm": "a" },
            { "id": "b", "content": "B", "status": "completed", "activeForm": "b",
              "blocked_by": ["a"] }
        ])))
        .expect("已完成条目不该因为前置被重开而报错");
        assert!(out.contains("2. [completed] B (id: b; blocked by a)"), "{out}");
    }

    /// 供应商直连搜索（2026-11-05）：模型供应商自己提供搜索 API 时，
    /// **不要求用户再配搜索服务商**，直接复用模型 key。
    ///
    /// 四条判据：① provider=deepseek 命中；② 大小写 / 空格不敏感；
    /// ③ 自定义供应商但端点就是 DeepSeek 也命中；④ 其他供应商 / 空 token 一律不命中
    ///（没有 key 的直连必然失败，不如老实走兜底源）。
    #[test]
    fn vendor_search_prefers_the_model_vendor_when_it_offers_search() {
        assert_eq!(
            SearchProvider::parse("deepseek").map(SearchProvider::name),
            Some("deepseek")
        );

        let (sp, key) =
            vendor_search_target("deepseek", "", "sk-test-1234").expect("DeepSeek 供应商必须命中");
        assert_eq!(sp.name(), "deepseek");
        assert_eq!(key, "sk-test-1234", "直连用的就是模型 key 本身");

        assert!(
            vendor_search_target("  DeepSeek ", "https://api.deepseek.com/anthropic", " k ")
                .is_some(),
            "大小写与空格不能影响判定"
        );
        assert!(
            vendor_search_target("custom", "https://api.deepseek.com", "k").is_some(),
            "自定义供应商填了 DeepSeek 端点也要能直连"
        );
        assert!(
            vendor_search_target("anthropic", "https://api.anthropic.com", "k").is_none(),
            "别家供应商没有这个同 key 搜索 API，不能猜"
        );
        assert!(
            vendor_search_target("deepseek", "", "   ").is_none(),
            "没有 key 的直连必然失败，应直接退回兜底源"
        );
    }

    /// 只读扫描缓存（§待办 1-17 第 6 条）：**同参数 + 文件系统未变 ⇒ 复用**；
    /// 文件内容或目录条目一变 ⇒ 立刻判失效（宁可多扫，也不返回过期结果）。
    #[test]
    fn scan_cache_reuses_only_while_the_stamp_is_current() {
        let root = std::env::temp_dir().join(format!(
            "lunac-scan-cache-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        fs::write(&file, "needle\n").unwrap();

        let key = format!("test\u{1f}{}", root.display());
        let stamp = ScanStamp::capture(std::slice::from_ref(&root), std::slice::from_ref(&file));
        scan_cache_put(key.clone(), "OUT", stamp);
        assert_eq!(scan_cache_get(&key).as_deref(), Some("OUT"), "未变化应命中");

        // 文件内容（长度）变了 ⇒ 失效
        fs::write(&file, "haystack\n").unwrap();
        assert!(scan_cache_get(&key).is_none(), "文件变了必须失效");

        // 目录里新增条目 ⇒ 目录 mtime 变 ⇒ 失效
        let stamp = ScanStamp::capture(std::slice::from_ref(&root), std::slice::from_ref(&file));
        scan_cache_put(key.clone(), "OUT", stamp);
        assert_eq!(scan_cache_get(&key).as_deref(), Some("OUT"));
        thread::sleep(Duration::from_millis(10)); // 避开文件系统时间戳的粗粒度
        fs::write(root.join("new.txt"), "x").unwrap();
        assert!(scan_cache_get(&key).is_none(), "目录新增文件必须失效");

        let _ = fs::remove_dir_all(&root);
    }

    /// Grep 的端到端行为：缓存命中与否，**结果都必须反映当前盘上事实**。
    #[test]
    fn grep_reuses_scan_cache_until_the_tree_changes() {
        let root = std::env::temp_dir().join(format!(
            "lunac-grep-cache-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        fs::write(&file, "needle\n").unwrap();

        let mut ctx = test_ctx();
        ctx.cwd = root.clone();
        let input = json!({ "pattern": "needle", "path": root.display().to_string() });

        let first = grep(&ctx, &input).unwrap();
        assert!(first.contains("a.txt:1:needle"), "{first}");
        let second = grep(&ctx, &input).unwrap();
        assert_eq!(first, second, "文件系统没变时结果必须逐字一致");

        // 内容变化 ⇒ 不得返回旧结果
        fs::write(&file, "haystack\n").unwrap();
        assert_eq!(
            grep(&ctx, &input).unwrap(),
            "No matches for needle",
            "文件变了还在吃旧缓存"
        );

        // 目录新增匹配文件 ⇒ 重扫后必须看到
        thread::sleep(Duration::from_millis(10));
        fs::write(root.join("b.txt"), "needle again\n").unwrap();
        let fourth = grep(&ctx, &input).unwrap();
        assert!(fourth.contains("b.txt:1:needle again"), "{fourth}");

        let _ = fs::remove_dir_all(&root);
    }

    /// `PetControl` 的 `chain` 动作（CMD-061）：以前**不认**（模型调了等于白调），
    /// 现在要与 `host.html` 的 `runAiAction` 对齐；其余非法值仍然拒。
    #[test]
    fn pet_control_accepts_the_chain_action() {
        for (action, name) in [
            ("chain", "打招呼"),
            ("motion", "点头"),
            ("hotkey", "Ctrl+Numpad1"),
            ("param", "ParamAngleX"),
            ("expression", "smile"),
            ("artmeshColor", "ArtMesh1"),
        ] {
            assert!(
                pet_control(&json!({ "action": action, "name": name })).is_ok(),
                "{action} 应当被接受"
            );
        }
        // schema 的枚举也得有 chain（否则模型根本不会传它）。
        let all = defs(&[]);
        let at = names(&all)
            .iter()
            .position(|n| n == "PetControl")
            .expect("PetControl 必须在内置工具表里");
        let tool = &all[at];
        let actions = tool
            .pointer("/input_schema/properties/action/enum")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(actions.contains(&json!("chain")), "schema 枚举要含 chain：{actions:?}");
        // 非法 action 仍然拒，并且报错里点名合法值（含 chain）。
        let bad = pet_control(&json!({ "action": "wiggle", "name": "x" })).expect_err("未知 action 必须拒");
        assert!(bad.contains("chain"), "{bad}");
        assert!(pet_control(&json!({ "action": "chain" })).is_err(), "缺 name 必须拒");
    }

    /// `Preview`（2026-11-14）：只校验入参、不碰本机 —— 与 `PetControl` 同一纪律。
    #[test]
    fn preview_requires_a_title_and_a_known_kind() {
        assert!(
            preview_tab(&json!({ "title": "预览: 记事本", "kind": "app", "target": "notepad.exe" }))
                .is_ok()
        );
        assert!(preview_tab(&json!({ "title": "工作区", "kind": "workspace" })).is_ok());

        let no_title = preview_tab(&json!({ "kind": "workspace" })).expect_err("缺 title 必须拒");
        assert!(no_title.contains("title"), "{no_title}");

        let bad_kind = preview_tab(&json!({ "title": "x", "kind": "video", "target": "a.mp4" }))
            .expect_err("未知 kind 必须拒");
        assert!(bad_kind.contains("kind"), "{bad_kind}");

        let no_target =
            preview_tab(&json!({ "title": "x", "kind": "file" })).expect_err("file 缺 target 必须拒");
        assert!(no_target.contains("target"), "{no_target}");
    }

    /// 单行封顶（2026-11-15）：短行原样、长行截到阈值并**如实标注丢了多少字符**，
    /// 且必须按字符（不是字节）切 —— 否则中文会被切成非法 UTF-8。
    #[test]
    fn clip_line_truncates_long_lines_by_chars() {
        // 短行 / 恰好等于阈值：一个字符都不动
        assert_eq!(clip_line("short", MAX_GREP_LINE_CHARS), "short");
        let exact = "x".repeat(MAX_GREP_LINE_CHARS);
        assert_eq!(clip_line(&exact, MAX_GREP_LINE_CHARS), exact);

        // 超长 ASCII：截到阈值 + 明确的剩余量
        let long = "a".repeat(MAX_GREP_LINE_CHARS + 40);
        let clipped = clip_line(&long, MAX_GREP_LINE_CHARS);
        assert_eq!(
            clipped,
            format!("{}… (+40 chars)", "a".repeat(MAX_GREP_LINE_CHARS))
        );

        // 中文（多字节）：必须按字符数切，结果仍是合法 UTF-8 且长度按字符计
        let han = "汉".repeat(MAX_LINE_CHARS + 3);
        let clipped = clip_line(&han, MAX_LINE_CHARS);
        assert!(clipped.starts_with(&"汉".repeat(MAX_LINE_CHARS)));
        assert!(clipped.ends_with("… (+3 chars)"), "{clipped}");
        assert_eq!(clipped.chars().filter(|c| *c == '汉').count(), MAX_LINE_CHARS);
    }

    /// 写类工具按路径互斥（2026-11-15）：并行子代理同时「读-改-写」同一文件时不能丢更新。
    /// 这里直接钉住锁的语义：同路径（大小写不同也算）必串行。
    #[test]
    fn write_lock_serializes_read_modify_write_per_path() {
        let dir = std::env::temp_dir().join(format!("lunac-write-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.txt");
        std::fs::write(&path, "").unwrap();

        // 同一路径 → 同一把锁（Windows 大小写不敏感）
        let upper = PathBuf::from(path.to_string_lossy().to_uppercase());
        assert!(
            std::ptr::eq(write_lock_for(&path), write_lock_for(&upper)),
            "大小写不同也必须落在同一把锁上"
        );

        let mut handles = Vec::new();
        for index in 0..8 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let _guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());
                let prev = std::fs::read_to_string(&path).unwrap();
                // 放大「读」与「写」之间的窗口：没有锁时这里必然丢更新。
                std::thread::sleep(std::time::Duration::from_millis(5));
                std::fs::write(&path, format!("{prev}{index}\n")).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 8, "丢更新：{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-100B：多文件 `ApplyPatch` 不能因「不同路径撞进同一分片锁」而自死锁。
    ///
    /// 线上故障形态：64 个分片，补丁按**路径**去重（而不是分片下标），只要两个不同文件
    /// 哈希到同一分片，同一线程就会二次锁同一把 `Mutex` —— 不是报错，是永久 0% CPU 挂死。
    /// 65 个文件由鸽笼原理**必然**产生至少一次分片碰撞，正好复现这条路径。
    /// 整段跑在带超时的看门狗线程里：回归成死锁时测试失败，而不是把整个 `cargo test` 挂住。
    #[test]
    fn apply_patch_multi_file_shard_collision_never_deadlocks() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-apply-patch-shards-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 65 个**不同**的绝对路径：> 64 个分片 ⇒ 鸽笼保证碰撞。
        let files: Vec<PathBuf> = (0..65)
            .map(|index| dir.join(format!("shard-{index:02}.txt")))
            .collect();
        let distinct_shards: std::collections::BTreeSet<usize> =
            files.iter().map(|p| write_lock_shard_index(p)).collect();
        assert!(
            distinct_shards.len() < files.len(),
            "测试前提不成立：65 个路径必须落在少于 65 个分片上"
        );

        // 一份补丁里 Add 全部 65 个文件（原来的 `apply_patch` 会在这里锁到同一分片两次）。
        let mut patch = String::from("*** Begin Patch\n");
        for (index, path) in files.iter().enumerate() {
            patch.push_str(&format!(
                "*** Add File: {}\n+line {index}\n",
                path.display()
            ));
        }
        patch.push_str("*** End Patch\n");
        let input = json!({ "patch": patch });

        let (tx, rx) = std::sync::mpsc::channel();
        let worker_root = dir.clone();
        let worker = std::thread::spawn(move || {
            let mut ctx = test_ctx();
            ctx.cwd = worker_root;
            let _ = tx.send(apply_patch(&ctx, &input));
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("ApplyPatch 自死锁：30s 内没有返回（不同文件撞同一分片锁的回归）");
        worker.join().unwrap();
        result.expect("65 文件补丁必须整体成功");

        // 65 个文件都必须落盘且内容正确 —— 死锁时这里一个都写不出来。
        for (index, path) in files.iter().enumerate() {
            let body = std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("{} 未写入：{e}", path.display()));
            assert_eq!(body, format!("line {index}"), "{} 内容不对", path.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 百度结果块的边界是**字节**偏移，而 `head_chars` 的第二个参数是**字符数**。
    /// 直接把它当字符数用会让 `area` 伸进后面几块：本块缺 `<h3>` 时，
    /// 标题会被配成下一块的结果（中文页面上尤其明显）。
    #[test]
    fn baidu_block_area_stays_inside_its_own_result() {
        let padding = "中文摘要".repeat(40); // 240 字符 ≈ 720 字节
        let html = format!(
            r#"<div class="result c-container" mu="https://a.example/1"><span>{padding}</span></div>"#,
        ) + r#"<div class="result c-container" mu="https://b.example/2"><h3>第二块标题</h3></div>"#;
        let hits = parse_baidu(&html, 10);
        assert_eq!(hits.len(), 2, "hits={}", hits.len());
        assert_eq!(hits[0].url, "https://a.example/1");
        // 本块没有 h3 ⇒ 标题为空；绝不能把下一块的标题配过来。
        assert_eq!(hits[0].title, "", "跨块串标题：{:?}", hits[0].title);
        assert_eq!(hits[1].title, "第二块标题");
    }

    /// CMD-084 P1-3：省略 `limit` 时默认 800 行，显式值仍受 `MAX_READ_LINES` 夹住。
    #[test]
    fn read_defaults_to_800_lines_and_clamps_explicit_limits() {
        assert_eq!(READ_DEFAULT_LINES, 800);
        assert!(READ_DEFAULT_LINES < MAX_READ_LINES);
        // 1,200 行的中等文件：默认窗口覆盖前 800 行（两次读完，而不是十次）。
        assert_eq!(read_window(&json!({}), 1_200), (0, 800));
        assert_eq!(
            read_window(&json!({ "offset": 801 }), 1_200),
            (800, 1_200)
        );
        // 显式 limit 照旧；超过硬上限被夹到 MAX_READ_LINES。
        assert_eq!(
            read_window(&json!({ "offset": 10, "limit": 50 }), 1_200),
            (9, 59)
        );
        assert_eq!(
            read_window(&json!({ "limit": 9_999 }), 10_000),
            (0, MAX_READ_LINES)
        );
        // offset 越界只会得到空窗口，不会越界切片。
        assert_eq!(read_window(&json!({ "offset": 5_000 }), 1_200), (1_200, 1_200));
    }

    /// CMD-084 P1-3 / P1-5 / P0-1：工具描述里的关键纪律必须真的存在。
    #[test]
    fn tool_descriptions_carry_batching_pager_and_parallel_guidance() {
        let all = defs(&[]);
        let desc = |name: &str| {
            all.iter()
                .find(|d| d.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|d| d.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        for name in ["Edit", "ApplyPatch"] {
            let text = desc(name);
            assert!(
                text.contains("2+ edits") && text.contains("ApplyPatch"),
                "{name} 必须提示「同一文件 2+ 处改动优先一次 ApplyPatch」：{text}"
            );
        }
        for name in ["Cmd", "PowerShell"] {
            let text = desc(name);
            assert!(
                text.contains("| more") && text.contains("less"),
                "{name} 必须禁止交互式分页器：{text}"
            );
        }
        let agent = desc("Agent");
        assert!(
            agent.contains("SAME assistant turn")
                && agent.contains("parallel")
                && agent.contains("never serially"),
            "Agent 必须明确「2+ 独立子任务在同一回合并行发出」：{agent}"
        );
        assert!(
            desc("Read").contains("800 lines"),
            "Read 描述应说明默认 800 行"
        );
    }

    /// CMD-119B：`Read` 撞上图片（贴不成 image 块的那种，如 `.bmp`）必须**明确指路**到
    /// `OcrImage` / `ImageMeasure`，而不是把像素按 UTF-8 吐成一屏乱码；真 PNG 仍照旧贴图。
    #[test]
    fn read_points_image_files_to_ocr_and_measure() {
        // Batch 2-1：本用例断言「真 PNG 仍返回贴图哨兵」，而贴图与否取决于
        // `LUNAC_AGENT_MODEL`（非视觉模型走 OcrImage 话术）⇒ 必须与改 env 的用例串行。
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 显式钉成「视觉模型」：机器上真配着 `deepseek-*` 时也能稳定验证贴图那条路。
        let previous_vision = std::env::var_os("LUNAC_MODEL_VISION");
        std::env::set_var("LUNAC_MODEL_VISION", "1");
        let ctx = test_ctx();
        let dir = std::env::temp_dir().join(format!("lunac-cmd119b-read-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("建临时目录");

        // BMP 有确定的 `BM` 魔术字节，但不在「可内联给视觉模型」的那一组里。
        let bmp = dir.join("clip.bmp");
        fs::write(&bmp, b"BM\x36\x00\x00\x00\x00\x00").expect("写 bmp");
        let error = read(&ctx, &json!({ "file_path": bmp.display().to_string() })).unwrap_err();
        assert!(error.contains("OcrImage"), "必须指向 OcrImage：{error}");
        assert!(error.contains("ImageMeasure"), "必须指向 ImageMeasure：{error}");
        assert!(
            error.contains("不能用 Read 按文本读取"),
            "文案没点明「Read 读不了图片」：{error}"
        );

        // 扩展名是图片、内容却不是可内联的那几种（改名 / 下载残留）同样要拒。
        let broken = dir.join("broken.png");
        fs::write(&broken, b"not really a png").expect("写假 png");
        assert!(
            read(&ctx, &json!({ "file_path": broken.display().to_string() }))
                .unwrap_err()
                .contains("OcrImage"),
            "扩展名是图片 ⇒ 一律指路 OcrImage"
        );

        // 行为不变的回归钉：真 PNG 仍走「贴图」那条路（哨兵 + 路径）。
        let png = dir.join("real.png");
        fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).expect("写 png");
        let out = read(&ctx, &json!({ "file_path": png.display().to_string() }))
            .expect("真 PNG 不该被拒（它会被贴成 image 块）");
        assert!(out.starts_with(IMAGE_SENTINEL), "真 PNG 必须仍返回贴图哨兵：{out}");

        match previous_vision {
            Some(value) => std::env::set_var("LUNAC_MODEL_VISION", value),
            None => std::env::remove_var("LUNAC_MODEL_VISION"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 2-1：`model_supports_vision` 的家族判定（已知视觉 ⇒ true，明确纯文本 ⇒ false，
    /// 未知名字保守取 true），以及 `LUNAC_MODEL_VISION=1|0` 的显式覆盖。
    #[test]
    fn vision_model_capability_matrix() {
        // 已知视觉家族
        for model in [
            "claude-3-5-sonnet-20241022",
            "claude-4-sonnet",
            "claude-sonnet-4-5",
            "gpt-4o",
            "gpt-4o-mini",
            "gpt-4.1",
            "gpt-5",
            "gemini-2.5-pro",
            "qwen-vl-max",
            "qwen2.5-vl-72b",
            "glm-4v-plus",
            "openai/gpt-4o",
            "  GPT-4O  ",
        ] {
            assert!(model_supports_vision(model), "{model} 应当支持看图");
        }
        // 明确纯文本（这正是本次报障的那批模型）
        for model in [
            "deepseek-v4.1-flash",
            "deepseek-chat",
            "deepseek-reasoner",
            "deepseek-r1",
            "qwen2.5-coder",
            "qwen2.5-coder-32b-instruct",
            "qwen3-coder",
            "o1-mini",
            "o3-mini",
            "deepseek-ai/DeepSeek-V3",
        ] {
            assert!(!model_supports_vision(model), "{model} 是纯文本模型，不得声称能看图");
        }
        // 未知名字 / 空串：保守沿用旧行为（贴图），不误伤视觉模型。
        assert!(model_supports_vision(""));
        assert!(model_supports_vision("some-new-model-x"));

        // `LUNAC_MODEL_VISION=1|0` 显式覆盖；其余值（含空）一律忽略。
        assert!(model_supports_vision_with_env("deepseek-chat", Some("1")));
        assert!(!model_supports_vision_with_env("gpt-4o", Some("0")));
        assert!(!model_supports_vision_with_env("gpt-4o", Some(" 0 ")));
        assert!(model_supports_vision_with_env("gpt-4o", Some("yes")));
        assert!(!model_supports_vision_with_env("deepseek-chat", Some("")));
        assert!(model_supports_vision_with_env("gpt-4o", None));
    }

    /// Batch 2-1：纯文本模型 `Read` 读图时不得再回一句 `look at it directly` —— 必须说清
    /// 「当前模型看不了图」并给出可直接照抄的 `OcrImage` 调用；视觉模型保持哨兵不变。
    #[test]
    fn read_image_hint_switches_on_model_vision_support() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = test_ctx();
        let dir = std::env::temp_dir().join(format!("lunac-vision-read-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("建临时目录");
        let png = dir.join("shot.png");
        fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3])
            .expect("写 png");
        // `bypass_read_cache`：同一文件要连读三次（纯文本 / 视觉 / 覆盖），不能被
        // 「unchanged since previous Read」短桩截回去。
        let input = json!({ "file_path": png.display().to_string(), "bypass_read_cache": true });

        let previous_model = std::env::var_os("LUNAC_AGENT_MODEL");
        let previous_override = std::env::var_os("LUNAC_MODEL_VISION");
        std::env::remove_var("LUNAC_MODEL_VISION");

        // 纯文本模型：话术改指 OcrImage，绝不出现误导性的 "look at it directly"。
        std::env::set_var("LUNAC_AGENT_MODEL", "deepseek-v4.1-flash");
        let text = read(&ctx, &input).expect("读图片本身不应报错");
        assert!(!text.contains(IMAGE_SENTINEL), "纯文本模型不得收到贴图哨兵：{text}");
        assert!(!text.contains("look at it directly"), "不得再骗模型「已经看见了」：{text}");
        assert!(text.contains("does not support native image viewing"), "{text}");
        assert!(text.contains("deepseek-v4.1-flash"), "要报出当前模型名：{text}");
        assert!(text.contains("OcrImage"), "必须指向 OcrImage：{text}");
        assert!(
            text.contains(&png.display().to_string()),
            "要给模型可照抄的绝对路径：{text}"
        );
        assert!(text.contains("[image image/png,"), "保留媒体类型与体积元信息：{text}");

        // 视觉模型：原行为逐字不变（哨兵 + 提示直接看）。
        std::env::set_var("LUNAC_AGENT_MODEL", "claude-sonnet-4-5");
        let text = read(&ctx, &input).expect("视觉模型读图走原有路径");
        assert!(text.starts_with(IMAGE_SENTINEL), "{text}");
        assert!(text.contains("look at it directly"), "{text}");

        // 显式覆盖优先于模型名：`LUNAC_MODEL_VISION=0` 强制走纯文本话术。
        std::env::set_var("LUNAC_MODEL_VISION", "0");
        let text = read(&ctx, &input).expect("覆盖不影响读文件");
        assert!(text.contains("OcrImage"), "覆盖为 0 时必须指向 OcrImage：{text}");

        match previous_model {
            Some(value) => std::env::set_var("LUNAC_AGENT_MODEL", value),
            None => std::env::remove_var("LUNAC_AGENT_MODEL"),
        }
        match previous_override {
            Some(value) => std::env::set_var("LUNAC_MODEL_VISION", value),
            None => std::env::remove_var("LUNAC_MODEL_VISION"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// CMD-119B：粘进对话的截图落在 Lunac 的剪贴板附件缓存（`cache/media/clipboard/`）、
    /// 天生在工作区之外 —— 读类闸必须放行，否则 `OcrImage` / `ImageMeasure` 连读都读不到；
    /// 但**只有**这个缓存目录（其兄弟目录照旧按工作区边界拒）。
    #[test]
    fn resolve_read_path_allows_clipboard_attachment_cache() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env_root = r4_test_root("clip-redline");
        fs::create_dir_all(env_root.join("config").join("ai")).unwrap();
        let _env = RootEnv::set(&env_root);
        let root = std::env::temp_dir().join(format!("lunac-cmd119b-clip-{}", std::process::id()));
        let mut ctx = test_ctx();
        ctx.cwd = root.join("ws");
        ctx.locked = true;
        fs::create_dir_all(&ctx.cwd).expect("建工作区");

        let shot = root.join("cache").join("media").join("clipboard").join("clip.bmp");
        let resolved = resolve_read_path(&ctx, &shot.display().to_string())
            .expect("剪贴板缓存里的粘贴截图必须可读");
        assert!(resolved.ends_with("clip.bmp"), "解析结果不对：{}", resolved.display());

        // 便携布局 + 大小写混杂 + 正斜杠：同一条口径。
        let portable = root.join("Temp").join("Clipboard").join("paste.png");
        assert!(
            resolve_read_path(&ctx, &portable.display().to_string()).is_ok(),
            "temp/clipboard 与大小写变体必须同样放行"
        );
        assert!(is_clipboard_attachment_path(&shot));
        assert!(
            !is_clipboard_attachment_path(&root.join("cache").join("media").join("clipboard")),
            "缓存目录本身不是一个附件文件"
        );
        assert!(
            !is_clipboard_attachment_path(
                &root.join("cache").join("media").join("clipboard-evil").join("a.bmp")
            ),
            "同前缀兄弟目录不许被误放行"
        );

        // 2026-12-24：常规工作区外只读路径不再因 locked 二次硬拒（敏感红线仍拒）。
        let outside = root.join("cache").join("media").join("assets").join("logo.png");
        assert!(
            resolve_read_path(&ctx, &outside.display().to_string()).is_ok(),
            "非敏感界外只读路径必须可解析"
        );
        let sensitive = env_root.join("config").join("ai").join("ai.json");
        assert!(
            resolve_read_path(&ctx, &sensitive.display().to_string()).is_err(),
            "敏感硬红线读仍然必须拒绝"
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&env_root);
    }

    /// BE-1 P1-5：同一 `(path, offset, limit)` 第二次读只回未变更短桩；
    /// 文件内容变了（长度 / mtime）或显式 bypass 时必须重新返回全文。
    #[test]
    fn repeat_read_returns_unchanged_stub_until_file_changes() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-repeat-read-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("notes.txt");
        fs::write(&target, "one\ntwo\nthree\nfour\n").unwrap();
        let ctx = test_ctx();
        let input = json!({
            "file_path": target.display().to_string(),
            "offset": 1,
            "limit": 10,
        });

        let first = read(&ctx, &input).unwrap();
        assert!(first.contains("1\tone") && first.contains("4\tfour"));

        let second = read(&ctx, &input).unwrap();
        assert!(
            second.starts_with("[unchanged since previous Read in this session"),
            "第二次同窗口读取必须回短桩，实得：{second}"
        );
        assert!(second.contains("4 lines"), "短桩必须带上返回行数：{second}");

        // 显式 bypass：即使签名没变也重新返回全文。
        let mut bypass = input.clone();
        bypass["bypass_read_cache"] = json!(true);
        let bypassed = read(&ctx, &bypass).unwrap();
        assert!(bypassed.contains("1\tone"), "bypass 必须重放全文：{bypassed}");

        // 文件变更后（长度变化即可，不依赖 mtime 精度）必须重新返回全文。
        fs::write(&target, "one\ntwo\nthree\nfour\nfive\n").unwrap();
        let third = read(&ctx, &input).unwrap();
        assert!(
            third.contains("5\tfive"),
            "文件变更后必须重新返回全文：{third}"
        );
        assert!(!third.starts_with("[unchanged"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 24·M1#2：Read 未变更去重的三条硬要求 —— 首次/二次读、写类失效、区间不撞。
    #[test]
    fn read_cache_dedup_first_second_and_invalidation() {
        let dir = std::env::temp_dir().join(format!("lunac-read-dedup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("dedup.txt");
        fs::write(&target, "alpha\nbravo\ncharlie\ndelta\n").unwrap();
        let ctx = test_ctx();
        let input = json!({
            "file_path": target.display().to_string(),
            "offset": 1,
            "limit": 10,
        });

        // ① 第一次读：全文。
        let first = read(&ctx, &input).unwrap();
        assert!(first.contains("1\talpha") && first.contains("4\tdelta"));

        // ② 立即重读同一窗口：未变更短桩（且写明文件长度）。
        let second = read(&ctx, &input).unwrap();
        assert!(
            second.starts_with("[unchanged since previous Read in this session"),
            "第二次同窗口读取必须回短桩，实得：{second}"
        );

        // ③ 写类工具失效后必须重放全文（同一路径、同一窗口）。
        invalidate_read_cache(&ctx, &target);
        let third = read(&ctx, &input).unwrap();
        assert!(
            third.contains("1\talpha"),
            "失效后必须重新返回全文：{third}"
        );
        assert!(!third.starts_with("[unchanged"));

        // ④ 又回到短桩（失效后那次真读刷新了条目）。
        let fourth = read(&ctx, &input).unwrap();
        assert!(fourth.starts_with("[unchanged since previous Read in this session"));

        // ⑤ 不同行区间不撞：读到不同窗口必须拿全文。
        let other = json!({
            "file_path": target.display().to_string(),
            "offset": 3,
            "limit": 2,
        });
        let window = read(&ctx, &other).unwrap();
        assert!(window.contains("3\tcharlie") && window.contains("4\tdelta"));
        assert!(!window.starts_with("[unchanged"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 24·M1#2：短桩的新鲜度窗口 —— 超过 `READ_CACHE_FRESH_TOOL_READS` 次工具读取后
    /// 自动失效，让模型能安全地重读（rolling fold / 压缩可能已经把那次的原文折掉了）。
    #[test]
    fn read_cache_stub_expires_after_freshness_window() {
        let dir = std::env::temp_dir().join(format!("lunac-read-fresh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("fresh.txt");
        fs::write(&target, "one\ntwo\nthree\n").unwrap();
        let ctx = test_ctx();
        let input = json!({
            "file_path": target.display().to_string(),
            "offset": 1,
            "limit": 10,
        });

        let first = read(&ctx, &input).unwrap();
        assert!(first.contains("1\tone"));
        // 新鲜窗口内：短桩。
        assert!(read(&ctx, &input)
            .unwrap()
            .starts_with("[unchanged since previous Read in this session"));

        // 推进会话级读取序号，把条目推到窗口之外。
        let seq_before = current_read_cache_seq(&ctx);
        *ctx.read_seq.lock().unwrap() += READ_CACHE_FRESH_TOOL_READS + 2;
        assert!(current_read_cache_seq(&ctx) > seq_before + READ_CACHE_FRESH_TOOL_READS);

        // 过期 ⇒ 必须重放全文并刷新条目（之后又回到短桩）。
        let refreshed = read(&ctx, &input).unwrap();
        assert!(
            refreshed.contains("1\tone"),
            "过期条目必须重放全文：{refreshed}"
        );
        assert!(!refreshed.starts_with("[unchanged"));
        assert!(read(&ctx, &input)
            .unwrap()
            .starts_with("[unchanged since previous Read in this session"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// BE-1 P1-6：把 >8KB 文件重写成 <512 字节必须被拦；显式 allow_truncate 才放行。
    #[test]
    fn write_blocks_catastrophic_truncation_of_large_file() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-write-truncate-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("large.txt");
        fs::write(&target, "a".repeat(9_000)).unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();
        let path = target.display().to_string();

        let blocked = write(
            &ctx,
            &json!({ "file_path": path, "content": "tiny replacement" }),
        )
        .expect_err("大文件被重写成小载荷必须拒绝");
        assert!(
            blocked.contains("Refusing to overwrite") && blocked.contains("allow_truncate"),
            "错误必须说明拦截原因与放行方式：{blocked}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap().len(), 9_000);

        let allowed = write(
            &ctx,
            &json!({
                "file_path": path,
                "content": "tiny replacement",
                "allow_truncate": true,
            }),
        )
        .expect("显式 allow_truncate 必须放行");
        assert!(allowed.starts_with("Wrote "));
        assert_eq!(fs::read_to_string(&target).unwrap(), "tiny replacement");

        let _ = fs::remove_dir_all(&dir);
    }

    // ── M2（2026-12-08）：代码符号工具 ─────────────────────────────────

    /// `LUNAC_CODE_SYMBOLS` 的解析口径：默认 on，只有明确关闭值才 off。
    #[test]
    fn code_symbols_flag_defaults_on_and_only_clear_off_values_disable() {
        assert!(code_symbols_flag(None));
        assert!(code_symbols_flag(Some("")));
        assert!(code_symbols_flag(Some("on")));
        assert!(code_symbols_flag(Some("1")));
        assert!(code_symbols_flag(Some("typo")));
        for off in ["off", "OFF", "  off  ", "0", "false", "no"] {
            assert!(!code_symbols_flag(Some(off)), "{off} 必须关闭");
        }
    }

    /// 三件都是只读：免审批、只读档放行、可并行，且真的注册进默认工具表。
    #[test]
    fn code_symbol_tools_are_registered_read_only_and_parallel() {
        if !code_symbols_on() {
            return;
        }
        let all = defs(&[]);
        let registered = names(&all);
        for name in ["CodeOutline", "FindSymbol", "ReadSymbol"] {
            assert!(
                registered.iter().any(|n| n == name),
                "{name} 必须注册进默认工具表"
            );
            assert!(!needs_approval(name), "{name} 只读，免审批");
            assert!(!gated_in_read_only(name), "{name} 只读档放行");
            assert!(parallel_safe(name), "{name} 只读，可并行");
        }
    }

    /// 端到端：Outline → Find → ReadSymbol 在临时工作区里真的能跑通。
    #[test]
    fn code_symbol_tools_round_trip_against_a_temp_workspace() {
        let dir = std::env::temp_dir().join(format!(
            "lunac-code-symbol-tools-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lib.rs"),
            "fn alpha() {\n    let x = 1;\n}\n\npub fn beta() {}\n",
        )
        .unwrap();
        let mut ctx = test_ctx();
        ctx.cwd = dir.clone();

        let outline = run(&ctx, "CodeOutline", &json!({ "path": "lib.rs" })).unwrap();
        assert!(outline.contains("function alpha [L1-L3]"), "{outline}");
        assert!(outline.contains("function beta [L5-L5]"), "{outline}");

        let read = run(
            &ctx,
            "ReadSymbol",
            &json!({ "path": "lib.rs", "symbol": "alpha" }),
        )
        .unwrap();
        assert!(read.contains("1\tfn alpha() {"), "{read}");
        assert!(read.contains("3\t}"), "{read}");
        assert!(!read.contains("beta"), "{read}");

        let found = run(&ctx, "FindSymbol", &json!({ "query": "beta" })).unwrap();
        assert!(found.contains("lib.rs:5-5"), "{found}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// Phase 2 回归：Cmd/PowerShell 引用工作区外非敏感路径 ⇒ Ask（不是 Deny）；
    /// 命中 `.ssh` / `config/` 等敏感硬红线时仍严格 Deny。
    #[test]
    fn phase2_outside_command_asks_but_sensitive_redline_denies() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("phase2-cmd-outside");
        let base = std::env::temp_dir().join(format!("lunac-phase2-cmd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("elsewhere");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        fs::write(outside.join("notes.txt"), "hello").unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        let outside_file = outside.join("notes.txt");
        for (tool, command) in [
            ("Cmd", format!("type \"{}\"", outside_file.display())),
            ("PowerShell", format!("Get-Content -LiteralPath '{}'", outside_file.display())),
        ] {
            let verdict = r4_preflight_with_tier(
                &ctx,
                tool,
                &json!({ "command": command }),
                false,
            );
            assert!(
                matches!(&verdict, R4Preflight::Ask(reason) if r4_ask_is_outside_workspace(reason)),
                "{tool} 界外非敏感命令必须 Ask 并带 outside_workspace: {verdict:?}"
            );
        }

        let sensitive_config = root.join("config").join("ai").join("ai.json");
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let ssh = PathBuf::from(profile).join(".ssh").join("id_rsa");
            for (tool, command) in [
                ("Cmd", format!("type \"{}\"", ssh.display())),
                ("PowerShell", format!("Get-Content '{}'", ssh.display())),
            ] {
                let verdict = r4_preflight_with_tier(
                    &ctx,
                    tool,
                    &json!({ "command": command }),
                    true,
                );
                assert!(
                    matches!(verdict, R4Preflight::Deny(_)),
                    "{tool} .ssh 红线必须 Deny（含 bypass 档）: {verdict:?}"
                );
            }
        }
        let config_cmd = r4_preflight_with_tier(
            &ctx,
            "Cmd",
            &json!({ "command": format!("type \"{}\"", sensitive_config.display()) }),
            true,
        );
        assert!(
            matches!(config_cmd, R4Preflight::Deny(_)),
            "config/ 红线必须 Deny: {config_cmd:?}"
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }

    /// Phase 2 回归：加入 session_allowed_roots 后，后续 Read/Edit/Cmd 不再弹卡，
    /// 且 `guard()` 放行；敏感硬红线不受会话授权放宽。
    #[test]
    fn phase2_session_allowed_roots_grants_read_edit_cmd_and_guard() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = r4_test_root("phase2-session-grant");
        let base = std::env::temp_dir().join(format!("lunac-phase2-grant-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("approved-outside");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config").join("ai")).unwrap();
        let outside_file = outside.join("file.txt");
        fs::write(&outside_file, "hello").unwrap();
        let _env = RootEnv::set(&root);

        let mut ctx = test_ctx();
        ctx.cwd = ws.clone();
        ctx.locked = true;
        ctx.workspace = Arc::new(Mutex::new(Some(ws.clone())));

        // 授权前：界外 Edit/Cmd 都是 Ask，guard 拒绝。
        assert!(matches!(
            r4_preflight_with_tier(
                &ctx,
                "Edit",
                &json!({ "file_path": outside_file.to_string_lossy() }),
                false,
            ),
            R4Preflight::Ask(_)
        ));
        assert!(guard(&ctx, &outside_file).is_err());

        // 模拟审批卡「本次会话允许该目录」：按调用推导父目录并写入白名单。
        grant_session_outside_for_call(
            &ctx,
            "Read",
            &json!({ "file_path": outside_file.to_string_lossy() }),
        );
        assert!(path_in_session_allowed_roots(&ctx, &outside_file));

        // 后续 Read / Edit / Cmd 都直接 Allow，不重复弹卡；guard 也放行。
        for (tool, input) in [
            ("Read", json!({ "file_path": outside_file.to_string_lossy() })),
            ("Edit", json!({ "file_path": outside_file.to_string_lossy() })),
            ("Cmd", json!({ "command": format!("type \"{}\"", outside_file.display()) })),
            ("PowerShell", json!({ "command": format!("Get-Content '{}'", outside_file.display()) })),
        ] {
            let verdict = r4_preflight_with_tier(&ctx, tool, &input, false);
            assert_eq!(
                verdict,
                R4Preflight::Allow,
                "{tool} 命中会话白名单后应直接 Allow，实际 {verdict:?}"
            );
        }
        assert!(guard(&ctx, &outside_file).is_ok());
        assert!(guard(&ctx, &outside.join("new.txt")).is_ok());
        assert!(
            session_grant_covers_call(
                &ctx,
                "Edit",
                &json!({ "file_path": outside_file.to_string_lossy() })
            ),
            "会话白名单应覆盖后续同类 Edit（跳过重复审批卡）"
        );
        assert!(
            session_grant_covers_call(
                &ctx,
                "Cmd",
                &json!({ "command": format!("type \"{}\"", outside_file.display()) })
            ),
            "会话白名单应覆盖后续同类 Cmd"
        );

        // 敏感硬红线仍优先 Deny，不受会话白名单影响。
        let secret = root.join("config").join("ai").join("ai.json");
        grant_session_allowed_root(&ctx, &root.join("config"));
        let denied = r4_preflight_with_tier(
            &ctx,
            "Read",
            &json!({ "file_path": secret.to_string_lossy() }),
            false,
        );
        assert!(
            matches!(denied, R4Preflight::Deny(_)),
            "敏感硬红线必须优先于 session_allowed_roots: {denied:?}"
        );
        assert!(guard(&ctx, &secret).is_err());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }
}
