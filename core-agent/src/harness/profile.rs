use serde_json::Value;

// ─────────────────────────────────────────────────────────────────────────────
// Scenario-aware tool surface (CMD-084 P0-2)
// ─────────────────────────────────────────────────────────────────────────────

/// Environment variable selecting the scenario-aware tool surface.
pub const TOOL_PROFILE_ENV: &str = "LUNAC_TOOL_PROFILE";

/// Environment variable carrying the selected model id (host-injected; a direct
/// `agent.exe` invocation is the one case where nothing else tells us the model).
pub const MODEL_ENV: &str = "LUNAC_AGENT_MODEL";

/// Strong-reasoning frontier model markers (lowercase substring match; the short
/// markers require a left word boundary). Kept value-for-value in sync with
/// `crates/lunac-core/src/agent.rs::FRONTIER_MODEL_MARKERS` so a daemon-routed run
/// and a direct CLI run reach the same tier for the same model.
const FRONTIER_MODEL_MARKERS: &[&str] = &[
    "claude",
    "gpt-5",
    "o1",
    "o3",
    "o4",
    "deepseek-v4",
    "deepseek-r1",
    "gemini-2.5-pro",
    "gemini-3",
    "gemini-4",
];

/// A short marker like `o1` only counts when the byte before it is a word
/// boundary, so `lunac-pro1` is not mistaken for `o1`.
fn contains_ascii_marker(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let boundary = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        if boundary {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

/// M3：宿主派生 `agent.exe` 子代理时注入的嵌套深度变量（父会话 = 未设 / 0）。
pub const SUBAGENT_DEPTH_ENV: &str = "LUNAC_SUBAGENT_DEPTH";

/// M3 深度护栏：本进程已是子代理（`LUNAC_SUBAGENT_DEPTH >= 1`）时，
/// 工具面里移除 `Agent`，从根上禁止「子代理再派子代理」。
pub fn subagent_depth_reached() -> bool {
    std::env::var(SUBAGENT_DEPTH_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .map(|depth| depth >= 1)
        .unwrap_or(false)
}

/// Slice U1-B：**统一 12 颗核心原语**——所有档位共用的顶层 `tools` 面。
///
/// 一次收口掉「三档各留一套工具名单」的历史：顶层永远只有这 12 件，
/// 因此 `tools` 数组在整个会话里逐字节不变（固定前缀 ⇒ Prompt Cache 命中率）。
/// 其余 40+ 件内置工具（`Cmd` / `DesktopUi` / `ComputerUse` / `Screenshot` /
/// `OcrImage` / `Cron*` / `Task*` / `Terminal*` / `Worktree*` / `Pet*` /
/// `ResourceHub*` / `MemorySearch` / `SessionSearch` / `Skill` / 代码符号工具 …）
/// 与全部外部 MCP 工具都**在册但不在顶层**，一律经
/// `ToolGateway(op="search" | "help" | "call", …)` 按需抵达。
///
/// 为什么 `Cmd` 下沉：Windows 上 `PowerShell` 是主 shell 原语，`Cmd` 只在需要
/// cmd.exe 特有语法（`dir` / `copy` / `.bat`）时才按需经网关调用 —— 少一件重复
/// shell 原语，固定前缀就少一份永久成本。
pub const UNIFIED_CORE_TOOL_NAMES: [&str; 14] = [
    "Read",
    "Write",
    "Edit",
    "ApplyPatch",
    "Glob",
    "Grep",
    "PowerShell",
    "WebSearch",
    "WebFetch",
    "TodoWrite",
    "AskUserQuestion",
    "Remember",
    "MemorySearch",
    "ToolGateway",
];

/// `CleanCore` 的顶层工具面 = 统一 14 颗原语（保留旧名，调用方不炸）。
pub const CLEAN_CORE_TOOL_NAMES: [&str; 14] = UNIFIED_CORE_TOOL_NAMES;

/// `GuidedCore` 的顶层工具面 = 统一 14 颗原语（保留旧名，调用方不炸）。
pub const GUIDED_CORE_TOOL_NAMES: [&str; 14] = UNIFIED_CORE_TOOL_NAMES;

/// Backwards-compatible alias for the pre-Wave-2 `CodingCore` name.
pub const CORE_TOOL_NAMES: [&str; 14] = UNIFIED_CORE_TOOL_NAMES;

/// 桌宠轨道（[`ToolProfile::PetCompanion`]）的极轻量顶层工具面。
///
/// 桌宠子进程只做陪伴对话（看 / 说 / 贴纸 / 记忆 / 自我成长），因此这里只留
/// 现有工具注册表里真实存在的轻量工具，并把**所有开发重工具**（`PowerShell` /
/// `Bash` / `Edit` / `Write` / `ApplyPatch` / `Read` / `Glob` / `Grep` /
/// `TodoWrite` / `ToolGateway` / 子代理 `Agent` / 终端 / 桌面操控 / 技能 …）一件不留
/// —— 既省下每轮重发的固定前缀，也从根上砍掉桌宠进程的写盘与执行面。
pub const PET_COMPANION_TOOL_NAMES: [&str; 10] = [
    "WebSearch",
    "WebFetch",
    "AskUserQuestion",
    "SendUserFile",
    "Remember",
    "MemorySearch",
    "StickerSearch",
    "PetControl",
    "PetGrowth",
    "PetPersonaSuggest",
];

/// Deterministic host-side tool surface. Slice U1-B 起三档**共用同一张 12 颗原语的
/// 顶层表**（[`UNIFIED_CORE_TOOL_NAMES`]），档位之间只剩系统提示词形态的差别；
/// 枚举值本身保留，这样既有配置 / CLI 旗标 / `LUNAC_TOOL_PROFILE` 字符串永不报错。
///
/// [`ToolProfile::PetCompanion`]（桌宠轨道）是**唯一的例外**：它走自己的极轻量
/// 白名单（[`PET_COMPANION_TOOL_NAMES`]），不共享 12 原语面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolProfile {
    CleanCore,
    GuidedCore,
    #[default]
    DesktopFull,
    PetCompanion,
}

impl ToolProfile {
    /// Legacy name kept so older tests / call sites compile. It is the same value
    /// as [`ToolProfile::GuidedCore`].
    #[allow(non_upper_case_globals)]
    pub const CodingCore: Self = Self::GuidedCore;

    /// Stable host-facing name (also the value written to `LUNAC_TOOL_PROFILE`).
    pub fn as_str(self) -> &'static str {
        match self {
            ToolProfile::CleanCore => "clean_core",
            ToolProfile::GuidedCore => "guided_core",
            ToolProfile::DesktopFull => "desktop_full",
            ToolProfile::PetCompanion => "pet_companion",
        }
    }

    /// Read `LUNAC_TOOL_PROFILE`. Unknown values fall back to `DesktopFull` (fail-open:
    /// a typo in the host config must never silently hide tools).
    pub fn from_env() -> Self {
        Self::resolve(
            std::env::var(TOOL_PROFILE_ENV).ok().as_deref(),
            std::env::var(MODEL_ENV).ok().as_deref(),
        )
    }

    /// Host-side resolution used by `agent.exe` at startup (Dogfood-5).
    ///
    /// Three cases, in order:
    ///   ① `LUNAC_TOOL_PROFILE` explicitly set by the daemon → honoured verbatim
    ///      (a typo still falls back to `DesktopFull`);
    ///   ② variable absent **and** no model known → `DesktopFull` (an unknown
    ///      environment must not silently hide tools);
    ///   ③ variable absent but `LUNAC_AGENT_MODEL` known (a direct
    ///      `agent.exe --agent --print` invocation) → infer the tier from the
    ///      model, exactly like the daemon's router does. Without this, every
    ///      direct CLI run fell back to `DesktopFull` and shipped all 56 schemas
    ///      — the opposite of what `--print` wants.
    pub fn resolve(profile_raw: Option<&str>, model_raw: Option<&str>) -> Self {
        if let Some(raw) = profile_raw.map(str::trim).filter(|v| !v.is_empty()) {
            return Self::parse(Some(raw));
        }
        match model_raw.map(str::trim).filter(|v| !v.is_empty()) {
            Some(model) => Self::infer_from_model(model),
            None => Self::DesktopFull,
        }
    }

    /// Deterministic model → tier mapping (no model can pick its own surface).
    ///
    /// Frontier **families** get `CleanCore`; everything else (small / local /
    /// unknown) gets `GuidedCore`. `DesktopFull` is **never** returned here: it is
    /// reserved for an explicit request or a detected desktop-GUI intent, both of
    /// which are decided before this point.
    ///
    /// Matching is by family, not by speed suffix: `deepseek-v4.1-flash` and
    /// `gemini-3-flash` are still `deepseek-v4*` / `gemini-3*` and therefore
    /// CleanCore, while a bare `deepseek-flash` / `gpt-4o-mini` (no frontier
    /// family) is GuidedCore.
    pub fn infer_from_model(model_id: &str) -> Self {
        let model = model_id.trim().to_ascii_lowercase();
        if model.is_empty() {
            return Self::DesktopFull;
        }
        if FRONTIER_MODEL_MARKERS
            .iter()
            .any(|marker| contains_ascii_marker(&model, marker))
        {
            Self::CleanCore
        } else {
            Self::GuidedCore
        }
    }

    /// Pure parser. Slice U1-B 起**所有已知与未知档位字符串都落到统一 12 原语面**
    /// （[`UNIFIED_CORE_TOOL_NAMES`]），因此这里只需把合法的档位名收进对应枚举值即可 ——
    /// 老配置里的 `clean` / `guided` / `heavy` / `desktop` / `unified` 全部照常工作，绝不报错。
    ///   · `clean_core` / `clean` → `CleanCore`;
    ///   · `guided_core` / `guided` / `coding_core` / `coding-core` / `coding` / `core` / `heavy`
    ///     → `GuidedCore` (the legacy `CodingCore` spelling keeps working);
    ///   · `desktop_full` / `desktop-full` / `full` / `desktop` / `default` / `unified` /
    ///     `unified_core`, unset and unknown values → `DesktopFull`.
    ///   · `pet_companion` / `pet-companion` / `pet` → `PetCompanion`（桌宠轨道轻量档）。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("clean_core") | Some("clean") => ToolProfile::CleanCore,
            Some("guided_core")
            | Some("guided")
            | Some("coding_core")
            | Some("coding-core")
            | Some("coding")
            | Some("core")
            | Some("heavy") => ToolProfile::GuidedCore,
            Some("pet_companion") | Some("pet-companion") | Some("pet") => {
                ToolProfile::PetCompanion
            }
            Some("desktop_full") | Some("desktop-full") | Some("full") | Some("desktop")
            | Some("default") | Some("unified") | Some("unified_core") => {
                ToolProfile::DesktopFull
            }
            _ => ToolProfile::DesktopFull,
        }
    }

    /// 顶层是否暴露 `ToolGateway`。Slice U1-B 起**三档都是 true** —— 统一 12 原语面里
    /// 网关是必留的一件（其余工具全靠它按需抵达）。
    /// [`ToolProfile::PetCompanion`] 是唯一 false：桌宠轨道连网关一并卸载（网关能
    /// 按需把全部重工具重新拉回来，留着它等于没卸）。
    pub fn includes_tool_gateway(self) -> bool {
        !matches!(self, ToolProfile::PetCompanion)
    }

    /// Whether a tool is exposed at the top level. 三档编码档共用同一张 12 颗原语表；
    /// 桌宠轨道只留 [`PET_COMPANION_TOOL_NAMES`]。
    pub fn allows(self, name: &str) -> bool {
        match self {
            ToolProfile::PetCompanion => PET_COMPANION_TOOL_NAMES.contains(&name),
            _ => UNIFIED_CORE_TOOL_NAMES.contains(&name),
        }
    }

    /// Filter a schema list in place down to the profile's top-level surface.
    /// 三档编码同一张表 ⇒ 逐字节可复现的固定前缀；桌宠轨道收到极轻量白名单。
    pub fn retain(self, defs: &mut Vec<Value>) {
        defs.retain(|def| {
            def.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| self.allows(name))
        });
    }
}
