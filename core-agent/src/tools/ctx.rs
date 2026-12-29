// core-agent/src/tools/ctx.rs
//
// 从 core-agent/src/tools.rs 原样切出（阶段 1 · D2，纯机械搬运，零行为变更）：
// 常量、`Ctx` / 访问缓存 / 读取账本 / `ShellControl` 类型与 `write_blocked` 判据。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Read 一次最多返回的行数
pub(crate) const MAX_READ_LINES: usize = 2000;
/// Read **省略 `limit` 时**的默认窗口（CMD-084 P1-3）。
///
/// 200–400 行的小切片会让一个 ~1,200 行的中等文件要读 3–6 次；800 行能把常见的
/// 「整份中等文件」压到 1–2 次读取。`limit` 显式给值时仍以 `MAX_READ_LINES` 为上限，
/// 原有的逐行裁剪（`MAX_LINE_CHARS`）与字节门槛一并保留。
pub(crate) const READ_DEFAULT_LINES: usize = 800;
/// Glob / Grep 的结果条数上限
pub(crate) const MAX_ENTRIES: usize = 200;
/// 文本文件大小上限（超过视为二进制/不适合阅读）
pub(crate) const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
/// 子进程 stdout/stderr 的捕获上限
pub(crate) const MAX_PIPE_BYTES: usize = 512 * 1024;
/// Cmd 默认/最大超时（毫秒）
pub(crate) const CMD_TIMEOUT_MS: u64 = 120_000;
pub(crate) const CMD_MAX_TIMEOUT_MS: u64 = 600_000;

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
pub(crate) fn current_model_supports_vision() -> bool {
    let override_value = std::env::var("LUNAC_MODEL_VISION").ok();
    let model = std::env::var("LUNAC_AGENT_MODEL").unwrap_or_default();
    model_supports_vision_with_env(&model, override_value.as_deref())
}

/// 当前模型名（只用于给模型看的那句提示文案；未配置 ⇒ `unknown`）。
pub(crate) fn current_model_name() -> String {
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
pub(crate) const MAX_DEPTH: usize = 12;
/// WebFetch：单次抓取的响应体积上限、超时、重定向上限、URL 长度上限
pub(crate) const FETCH_MAX_BYTES: u64 = 10 * 1024 * 1024;
pub(crate) const FETCH_TIMEOUT_SECS: u64 = 60;
pub(crate) const FETCH_MAX_REDIRECTS: usize = 10;
pub(crate) const MAX_URL_CHARS: usize = 2000;
/// WebFetch 的 UA —— 明确标识自己是 Lunac，不冒充其它客户端
pub(crate) const FETCH_USER_AGENT: &str = concat!("Lunac/", env!("CARGO_PKG_VERSION"));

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
