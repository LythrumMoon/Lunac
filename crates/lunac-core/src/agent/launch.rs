//! 启动信息组装：`LaunchSpec`、槽位参数与 env 组装（含工具档位 / 审批方式）。

use std::path::{Path, PathBuf};

use super::*;

/// 常驻进程与 cron 单发共用的启动信息。
///
/// 为什么要有这一层：定时任务要拉**同一套** env（端点 / key / 模型 / 技能目录 / Modules /
/// cron 目录 / 人格 / 日志），如果各自复制一份，迟早会漂（仓储纪律：同类逻辑只留一处）。
pub struct LaunchSpec {
    pub exe: PathBuf,
    /// R1（2026-12-09）：true ⇒ 参数最前面必须加 `--agent`（同二进制多模式）。
    pub self_agent: bool,
    pub workdir: PathBuf,
    pub prefs: crate::chat_settings::ChatPrefs,
    pub config_path: PathBuf,
    pub model: String,
    pub env: Vec<(&'static str, String)>,
    /// 该 spec 属于哪个槽位（`main` / `pet` / `side` / `chat<N>`；CMD-046）。
    ///
    /// 从 `&'static str` 改成 `String`：`chat3` 这类多会话槽位名是按需生成的，
    /// 不可能预先煮进常量池。三个固定名的调用点仍然直接传 `SLOT_*`。
    pub slot: String,
    /// 该槽位的完整 CLI 参数（`start_slot` 直接照搬，测试据此断言只读闸）。
    pub args: Vec<String>,
    /// stdout 是否并行喂 VSCode SSE 桥（只有 `main` 槽为真）。
    pub broadcast_vscode: bool,
}

/// 只读侧对话（`side` 槽）**必须裁掉**的工具：写盘 / 执行 / 出网 / 子代理 / 计划外副作用。
///
/// `--permission-mode plan` 是同一道闸的第一层，但 plan 档仍可能让某些工具进请求体；
/// 名单是第二层，且它同时是「这份进程绝不可能改你的文件」的可测试证据。
pub const SIDE_DISALLOWED: &[&str] = &[
    "Write",
    "Edit",
    "NotebookEdit",
    "ApplyPatch",
    "Cmd",
    "PowerShell",
    "SandboxExec",
    "ComputerUse",
    "Screenshot",
    "WebBrowser",
    "RunScript",
    "Agent",
    "AskUserQuestion",
    "CronCreate",
    "CronDelete",
    "CronList",
    "TaskEnqueue",
    "TaskCancel",
    "TaskList",
    "EnterWorktree",
    "ExitWorktree",
    "SetWorkspace",
    "ImageAnnotate",
    "ImageGen",
    "SendUserFile",
    "PetControl",
];

/// 桌宠槽（`pet`）**必须裁掉**的工具：纯编码 / 终端 / 桌面操控 —— 桌宠人格对话用不上，
/// 留着只是多几条能改文件、能执行命令的攻击面。
///
/// 保留的桌宠核心能力（**不在**这份名单里，也刻意不含 `PowerShell`）：
/// `PetControl`、`StickerSearch`、`AskUserQuestion`、`SendUserFile`、`PetGrowth`、
/// `PetPersonaSuggest`、`Remember`、`MemorySearch`、`SessionSearch`、`WebSearch`。
pub const PET_DISALLOWED: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "ApplyPatch",
    "PowerShell",
    "Glob",
    "Grep",
    "TodoWrite",
    "RunScript",
    "DesktopUI",
    "ToolGateway",
];

/// 记忆注入 A/B 开关的宿主侧读取：只在环境里有非空值时透传给 agent。
///
/// 用独立函数而不是内联 `std::env::var`，是为了让「空值 = 不传」这条规则可单测
/// （空字符串传下去会让 agent 按非法值读成 `full`，行为虽然一样，但日志会误导）。
pub(crate) fn memory_mode_env_from(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(crate) fn memory_mode_env() -> Option<String> {
    memory_mode_env_from(std::env::var("LUNAC_MEMORY_MODE").ok().as_deref())
}

/// 宿主侧工具档位变量（与 core-agent `harness::TOOL_PROFILE_ENV` 同名）。
pub const TOOL_PROFILE_ENV: &str = "LUNAC_TOOL_PROFILE";

/// 桌面 GUI / 插件协同意图的确定性标记（prompt 与 slot 都看，大小写不敏感）。
pub(crate) const DESKTOP_INTENT_MARKERS: &[&str] = &[
    "截图",
    "屏幕",
    "ocr",
    "桌宠",
    "pet",
    "调音",
    "打开应用",
    "点击",
    "浏览器",
    "computeruse",
];

/// 强推理 Frontier 模型标记（小写子串匹配，短标记要求左侧词边界）。
pub(crate) const FRONTIER_MODEL_MARKERS: &[&str] = &[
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

/// 短标记（如 `o1`）只在**左侧是词边界**时算命中，避免把 `lunac-pro1` 误判成
/// `o1`。中英文 prompt 的标记走普通子串匹配。
pub(crate) fn contains_ascii_marker(haystack: &str, needle: &str) -> bool {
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

/// Wave 2 P-CLEAN-1：确定性宿主三档硬选路（**严禁模型自选**）。
///
/// 1. prompt / slot 命中桌面 GUI / 插件意图（截图、屏幕、OCR、桌宠、pet、调音、
///    打开应用、点击、浏览器、ComputerUse）⇒ `desktop_full`；
/// 2. 否则模型是强推理 Frontier（claude / gpt-5 / o1 / o3 / o4 / deepseek-v4 /
///    deepseek-r1 / gemini-2.5-pro / gemini-3 / gemini-4）⇒ `clean_core`；
/// 3. 其余（中低端 / flash-lite / 本地小模型）⇒ `guided_core`。
pub fn select_tool_profile(model_id: &str, prompt: &str, slot: &str) -> &'static str {
    let prompt_lower = prompt.to_ascii_lowercase();
    let slot_lower = slot.trim().to_ascii_lowercase();
    let desktop = DESKTOP_INTENT_MARKERS
        .iter()
        .any(|marker| prompt_lower.contains(marker))
        || slot_lower.contains("pet")
        || slot_lower.contains("desktop");
    if desktop {
        return "desktop_full";
    }
    let model_lower = model_id.trim().to_ascii_lowercase();
    if FRONTIER_MODEL_MARKERS
        .iter()
        .any(|marker| contains_ascii_marker(&model_lower, marker))
    {
        return "clean_core";
    }
    "guided_core"
}

/// 把路由结果写进子进程环境；`explicit` 非空（宿主显式覆盖）时原样尊重。
pub(crate) fn apply_tool_profile_env(
    env: &mut Vec<(&'static str, String)>,
    model_id: &str,
    prompt: &str,
    slot: &str,
    explicit: Option<&str>,
) {
    if let Some(value) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        set_env(env, TOOL_PROFILE_ENV, value);
        return;
    }
    set_env(
        env,
        TOOL_PROFILE_ENV,
        select_tool_profile(model_id, prompt, slot),
    );
}

/// 思考力度（CMD-078）：`off` / `low` / `medium` / `high`。
///
/// 优先用 `ai.json` 的 `thinkingEffort`（模型级，选中模型优先）；缺省时回到
/// 旧的全局思考开关 `chat.json:thinking`：关 ⇒ `off`，开 ⇒ `medium`（= 旧行为
/// 里 8192 的默认预算）。不认识的值也按旧开关走，绝不把「关」误读成「开」。
pub fn thinking_effort_value(config: &AiConfig, prefs: &crate::chat_settings::ChatPrefs) -> String {
    let configured = config.thinking_effort.trim().to_ascii_lowercase();
    if matches!(configured.as_str(), "off" | "low" | "medium" | "high") {
        return configured;
    }
    if prefs.thinking {
        "medium".to_string()
    } else {
        "off".to_string()
    }
}

/// 用户设置 → agent 环境变量（人格 / 模型 / 思考力度 / 审批方式）。
///
/// 单独抽成纯函数，是为了让「设置面板保存后到底有没有进 agent」有可断言的证据：
/// `base_spec` 把它逐条注入，单测不需要 `agent.exe` 也能钉住这四个键。
pub fn settings_env(
    root: &Path,
    config: &AiConfig,
    prefs: &crate::chat_settings::ChatPrefs,
) -> Vec<(&'static str, String)> {
    vec![
        ("LUNAC_AGENT_MODEL", config.model.clone()),
        ("LUNAC_THINKING_EFFORT", thinking_effort_value(config, prefs)),
        (
            "LUNAC_PERSONA_FILE",
            crate::chat_settings::persona_path(root).display().to_string(),
        ),
        ("LUNAC_RUN_MODE", prefs.run_mode.clone()),
    ]
}

/// `LUNAC_SANDBOX_STRICT` 的宿主透传（E8.5）：只认**非空**值。
///
/// 空串 / 未设置 ⇒ `None`（不注入）—— core-agent 默认走顺滑用户态 Job 限额；
/// `1` / `true` / `strict` ⇒ 原样透传，开启严格 AppContainer 内核沙箱。
pub(crate) fn sandbox_strict_env(raw: Option<&str>) -> Option<(&'static str, String)> {
    let value = raw?.trim();
    if value.is_empty() {
        None
    } else {
        Some(("LUNAC_SANDBOX_STRICT", value.to_string()))
    }
}

/// U2-A：视觉槽位环境变量（`LUNAC_VISION_*`）。
///
/// `visionModelId` 未配 / 指向的模型已删 / 缺凭据 ⇒ `None` —— 此时**一个变量也不注入**，
/// core-agent 的看图请求照旧走主模型（与改造前逐字节一致）。
pub(crate) fn vision_slot_env(config: &AiConfig) -> Option<Vec<(&'static str, String)>> {
    let slot = config.resolve_vision_model()?;
    // 槽位自己有 url 就用它，否则回落主模型的 agent 端点（同供应商时省一次填写）。
    let base_url = if slot.url.trim().is_empty() {
        agent_endpoint(&config.url, &config.agent_url)
    } else {
        agent_endpoint(&slot.url, "")
    };
    if base_url.trim().is_empty() {
        return None;
    }
    Some(vec![
        ("LUNAC_VISION_BASE_URL", base_url),
        ("LUNAC_VISION_MODEL", slot.model.trim().to_string()),
        ("LUNAC_VISION_TOKEN", slot.key.clone()),
        ("LUNAC_VISION_PROVIDER", slot.provider.to_lowercase()),
    ])
}

/// 桌宠**当前模型目录**（CMD-035）：从 `<exe 根>\ModuleData\pet\lunac.pet.v1.json` 读
/// `model`，取它的父目录。没有模型 / 文件缺失 / 坏 JSON ⇒ `None`（不设闸）。
///
/// 只读配置、不建目录、不写盘：agent 启动路径上不能因为桌宠没配过就多出副作用。
pub(crate) fn pet_model_deny_dir(root: &Path) -> Option<String> {
    let text = crate::hot_config_cache::read_cached_string(&crate::pet::config_path(root))?;
    let cfg: serde_json::Value = serde_json::from_str(&text).ok()?;
    let model = cfg.get("model")?.as_str()?.trim();
    if model.is_empty() {
        return None;
    }
    let dir = Path::new(model).parent()?;
    let dir = dir.to_string_lossy().trim().to_string();
    if dir.is_empty() {
        None
    } else {
        Some(dir)
    }
}

/// 技能隐藏登记簿（与 `core-agent/src/skills.rs` / `skills_admin.rs` 同口径）。
pub(crate) const HIDDEN_SKILLS_FILE: &str = ".hidden-skills.json";
/// 记录「哪些隐藏项是项目模式临时加的」——退出项目模式时只撤这一份，
/// 用户自己隐藏的技能绝不被顺手恢复。
pub(crate) const PROJECT_HIDDEN_MARKER: &str = ".hidden-skills.project.json";
/// 项目模式（已绑定真实工作区）下必须彻底隐藏的技能：默认工作区专有的
/// `sandbox-workspace` 会让模型在项目里再造 `workspace\` / `scratch\` 影子目录。
pub(crate) const PROJECT_HIDDEN_SKILLS: &[&str] = &["sandbox-workspace"];

pub(crate) fn read_json_string_list(path: &Path) -> Vec<String> {
    crate::hot_config_cache::read_cached_string(path)
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

pub(crate) fn write_json_string_list(path: &Path, items: &[String]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建技能目录失败（{}）: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(items)
        .map_err(|e| format!("序列化技能隐藏清单失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|e| format!("写技能隐藏清单失败（{}）: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("替换技能隐藏清单失败（{}）: {e}", path.display()))?;
    crate::hot_config_cache::store_cached_string(path, &text);
    Ok(())
}

/// 项目模式热点：把 `sandbox-workspace` 放进内置技能隐藏清单；退出项目模式时
/// 只撤回**本函数加的那一条**。幂等，失败只记日志（技能可见性不该阻断启动）。
pub(crate) fn sync_project_skill_visibility(
    root: &Path,
    project_mode: bool,
) -> Result<(), String> {
    let dir = crate::paths::ensure_dir(&crate::paths::ai_extensions_dir(root));
    let hidden_path = dir.join(HIDDEN_SKILLS_FILE);
    let marker_path = dir.join(PROJECT_HIDDEN_MARKER);
    let mut hidden = read_json_string_list(&hidden_path);
    let mut marker = read_json_string_list(&marker_path);
    let hidden_before = hidden.clone();
    let marker_before = marker.clone();

    if project_mode {
        for key in PROJECT_HIDDEN_SKILLS {
            if !hidden.iter().any(|item| item == key) {
                hidden.push((*key).to_string());
                if !marker.iter().any(|item| item == key) {
                    marker.push((*key).to_string());
                }
            }
        }
    } else {
        hidden.retain(|item| !marker.iter().any(|added| added == item));
        marker.clear();
    }

    if hidden != hidden_before {
        write_json_string_list(&hidden_path, &hidden)?;
    }
    if marker != marker_before {
        if marker.is_empty() {
            let _ = std::fs::remove_file(&marker_path);
        } else {
            write_json_string_list(&marker_path, &marker)?;
        }
    }
    Ok(())
}

/// 组装 agent 子进程的工作目录与环境变量（启动失败的原因原样返回）。
///
/// 这是**所有槽位共用**的底座：凭据、工作区、技能目录、日志目录… 各槽位在
/// [`launch_spec_for_slot`] 里再按需覆盖 / 摘除。参数（`args`）留空，由调用方填。
pub(crate) fn base_spec(root: &Path) -> Result<LaunchSpec, String> {
    let target = resolve_agent_spawn(root).ok_or_else(|| {
        "找不到 agent.exe（先运行 scripts\\build-core.ps1 构建）".to_string()
    })?;
    let exe = target.exe;
    let self_agent = target.self_mode;
    let (config, config_path) = load_config(root)?;
    config.validate()?;

    // 「更多设置」的持久化值（v1 的 localStorage 在 v2 落 `config/chat.json`）。
    let prefs = crate::chat_settings::load(root);
    // 工作目录：用户选过工作区就用它（并启用工作区锁），否则用
    // `<exe 根>/workspace/workspace`（与 `sandbox::workdir` 同一真相源）。
    let _ = crate::sandbox::prepare(root)?;
    let (workdir, workspace_locked) = crate::chat_settings::resolve_workspace(root, &prefs);
    // 默认工作区（Draft Workspace）专有的 `sandbox-workspace` 技能在项目模式必须彻底
    // 隐藏：否则模型会照它去项目里建 `workspace\` / `scratch\`。只隐藏**这一条**，
    // 用户自己隐藏的技能原样保留；退出项目模式时也只撤回本函数加的那一条。
    if let Err(why) = sync_project_skill_visibility(root, workspace_locked) {
        crate::log::warn(format!("项目模式技能可见性同步失败：{why}"));
    }

    let mut env: Vec<(&'static str, String)> = Vec::new();
    // 工作区锁（v1 硬边界）：**只有配置过工作区才注入**。agent 侧 `locked` 还要与
    // `--dangerously-skip-permissions`（「系统」档）取与 ⇒ 三档行为与 v1 逐条一致。
    if workspace_locked {
        env.push(("LUNAC_WORKSPACE_LOCKED", "1".into()));
    }
    // 凭据 / 端点（v1 `configure_agent_env` 的三个必填项）。
    env.push(("LUNAC_AGENT_BASE_URL", config.endpoint()));
    env.push(("LUNAC_AGENT_TOKEN", config.key.clone()));
    env.push((
        "LUNAC_MAX_CONTEXT_TOKENS",
        config.effective_context_window().to_string(),
    ));
    // 思考开关（v1 `set_thinking_mode`）：core-agent **只认 `off`**，其余值都算开。
    // 保留给老 core-agent 的兼容变量；新 core-agent 优先读更细的力度档。
    env.push((
        "LUNAC_THINKING",
        if prefs.thinking { "on" } else { "off" }.to_string(),
    ));
    // 模型 / 思考力度 / 人格 / 审批方式：统一由 `settings_env` 注入，保证面板上的
    // 每项设置都有同一条进入 agent 的路径。
    env.extend(settings_env(root, &config, &prefs));
    // U2-A：视觉槽位。没配 `visionModelId` 时不注入任何 `LUNAC_VISION_*` 变量。
    if let Some(vision) = vision_slot_env(&config) {
        env.extend(vision);
    }
    // E8.5：严格内核沙箱是**用户显式选择**。宿主进程里设了 `LUNAC_SANDBOX_STRICT=1`
    // 就原样透传；不设 = core-agent 默认顺滑用户态 Job 限额（无内核隔离，如实上报）。
    if let Some((key, value)) =
        sandbox_strict_env(std::env::var("LUNAC_SANDBOX_STRICT").ok().as_deref())
    {
        env.push((key, value));
    }
    // M10：分级路由 / 有序容灾链 / 会话硬预算。没有持久化配置时不注入任何变量，
    // 老行为（单端点、不切换、无预算闸）逐字节不变。
    if let Some(extra) = routing_env(root, &config) {
        env.extend(extra);
    }
    // 第二模型预审（§待办 3-28.14）：agent 启动时读一次；开关关 ⇒ 不产生任何请求。
    // 端点由 `LUNAC_SECOND_REVIEW_URL` / `LUNAC_LOCAL_MODEL_URL` 决定（agent 侧解析）。
    env.push((
        "LUNAC_SECOND_REVIEW",
        if prefs.second_review { "on" } else { "off" }.to_string(),
    ));
    // 用户人格 / 自定义提示词由 `settings_env` 注入路径（文件不存在 = 只用内置人格）。
    // agent 启动时读一次，所以面板保存后要重启 agent 才生效（v1 同语义）。
    // 技能级记忆（§待办 3-28.10 ①）：开关 + 落点目录。关着时 agent 不读也不写技能命名空间
    // （`Remember` 照旧写本轮作用域那一份），行为与改造前逐字节一致。
    env.push((
        "LUNAC_SKILL_MEMORY",
        if prefs.skill_memory { "on" } else { "off" }.to_string(),
    ));
    env.push((
        "LUNAC_MEMORY_DIR",
        crate::paths::ai_memory_dir(root).display().to_string(),
    ));
    // 记忆注入 A/B（2026-11-21）：宿主若从环境继承了 `LUNAC_MEMORY_MODE` 就原样透传。
    // 不设置时 agent 默认 `full`（行为与改造前一致）；A/B 时设 `index` 再重启应用即可。
    if let Some(mode) = memory_mode_env() {
        env.push(("LUNAC_MEMORY_MODE", mode));
    }
    // PTC / Code Mode（§待办 3-28.15）：关着时 `RunScript` 不进工具表。
    env.push((
        "LUNAC_PTC",
        if prefs.ptc_mode { "on" } else { "off" }.to_string(),
    ));
    if !config.provider.is_empty() {
        env.push(("LUNAC_AI_PROVIDER", config.provider.to_lowercase()));
    }
    if !config.search_provider.is_empty() {
        env.push((
            "LUNAC_SEARCH_PROVIDER",
            config.search_provider.to_lowercase(),
        ));
    }
    if !config.search_key.is_empty() {
        env.push(("LUNAC_SEARCH_KEY", config.search_key.clone()));
    }
    // 目录类变量（CMD-047A：**显式注入**，agent 侧不再靠父目录反推）。
    let tasks = crate::paths::ensure_dir(&crate::paths::ai_tasks_dir(root));
    let extensions = crate::paths::ensure_dir(&crate::paths::ai_extensions_dir(root));
    let plugins = crate::paths::ensure_dir(&crate::paths::plugins_dir(root));
    let worktrees = crate::paths::ensure_dir(&crate::paths::worktrees_dir(root));
    // 技能与自定义工具统一在 `extensions/local`；`LUNAC_SKILLS_DIR` 指向**完全相同的
    // 路径**（100% 向后兼容：只重编 agent.exe 的老宿主也能按同一份口径读到）。
    env.push((
        "LUNAC_AI_EXTENSIONS_DIR",
        extensions.display().to_string(),
    ));
    env.push(("LUNAC_SKILLS_DIR", extensions.display().to_string()));
    // 插件安装目录同理：`LUNAC_MODULES_DIR` 与 `LUNAC_PLUGINS_DIR` 是同一个路径。
    env.push(("LUNAC_PLUGINS_DIR", plugins.display().to_string()));
    env.push(("LUNAC_MODULES_DIR", plugins.display().to_string()));
    env.push(("LUNAC_ROOT_DIR", root.display().to_string()));
    env.push((
        "LUNAC_AI_CONFIG",
        crate::paths::ai_config_path(root).display().to_string(),
    ));
    // 2026-12-12（R4 布局改造）：只有未绑定项目的沙箱模式才注入 `LUNAC_SANDBOX_DIR`。
    // 项目模式（用户选了工作区）不再给模型一个“安装根里的默认盒子”，否则该路径被
    // R4 拒绝后模型会在项目里再造一份 `workspace\` / `temp\` 影子目录。
    if workspace_locked {
        env.push(("LUNAC_WORKSPACE_MODE", "project".into()));
        // 覆盖可能从父进程继承的值：空串 = core-agent 视为“未配置”。
        env.push(("LUNAC_SANDBOX_DIR", String::new()));
    } else {
        env.push(("LUNAC_WORKSPACE_MODE", "sandbox".into()));
        env.push((
            "LUNAC_SANDBOX_DIR",
            crate::paths::sandbox_workspace_dir(root).display().to_string(),
        ));
    }
    env.push(("LUNAC_WORKTREES_DIR", worktrees.display().to_string()));
    // R2：工具输出与出图不再从日志目录父目录反推，显式注入纯缓存落点。
    env.push((
        "LUNAC_TOOL_OUTPUTS_DIR",
        crate::paths::tool_outputs_dir(root).display().to_string(),
    ));
    env.push((
        "LUNAC_IMAGE_DIR",
        crate::paths::media_cache_dir(root)
            .join("agent-main")
            .join("images")
            .display()
            .to_string(),
    ));
    env.push((
        "LUNAC_CHECKPOINT_DIR",
        crate::paths::ai_checkpoint_dir(root).display().to_string(),
    ));
    env.push(("LUNAC_CRON_DIR", tasks.display().to_string()));
    env.push(("LUNAC_TASKS_DIR", tasks.display().to_string()));
    // 桌宠模型目录读禁（CMD-035 / 与 v1 `commands.rs` 同一口径）：把**当前**桌宠模型
    // 目录作为 agent 的读禁目录注入，让 Read / Glob / Grep 拒读该目录。**只拦读、写不管**，
    // 与工作区锁无关；空则不注入（= 不设闸）。注意：这是策略级路径闸，**不是沙箱**：shell
    // （Cmd / PowerShell）仍能读到、junction 也能绕过。**改后需重启 agent 才生效**。
    if let Some(dir) = pet_model_deny_dir(root) {
        env.push(("LUNAC_DENY_READ_DIRS", dir));
    }
    env.push((
        "LUNAC_LOG_DIR",
        crate::paths::logs_dir(root).display().to_string(),
    ));

    Ok(LaunchSpec {
        exe,
        self_agent,
        workdir,
        prefs,
        config_path,
        model: config.model,
        env,
        slot: SLOT_MAIN.to_string(),
        args: Vec::new(),
        broadcast_vscode: true,
    })
}

/// 环境变量里取（已有同名键则覆盖，不重复追加）——槽位覆盖共用这一个出口。
pub(crate) fn set_env(env: &mut Vec<(&'static str, String)>, key: &'static str, value: impl Into<String>) {
    let value = value.into();
    match env.iter_mut().find(|(name, _)| *name == key) {
        Some(slot) => slot.1 = value,
        None => env.push((key, value)),
    }
}

pub(crate) fn drop_env(env: &mut Vec<(&'static str, String)>, key: &str) {
    env.retain(|(name, _)| *name != key);
}

/// 必须**从继承环境里主动删掉**的变量（`cmd.env_remove`）。
///
/// 为什么 `drop_env` 不够：它只清 `spec.env` 这个待注入列表。宿主进程自己可能带着
/// `LUNAC_MCP_FILE`（用户在终端里设过、或上一次运行的父进程导出的），子进程会
/// **继承**它 —— 于是「桌宠 / 侧对话不连远端 MCP」这条隔离在真实机器上静默失效，
/// 单测还全绿（测试里 `env` 是手搓的，压根没有继承这回事）。
///
/// 纯函数：只按槽位名给清单，不碰 `Command` / 进程环境，所以单测不需要 agent.exe。
pub(crate) fn env_removals_for_slot(slot: &str) -> &'static [&'static str] {
    match slot {
        SLOT_PET | SLOT_SIDE => &["LUNAC_MCP_FILE"],
        _ => &[],
    }
}

/// 宿主 MCP 桥参数：`--mcp-server stdio:<本 exe>`（拿不到自身路径就不传 ——
/// 少桥只少这些工具，对话本身不受影响）。
pub(crate) fn mcp_server_args() -> Vec<String> {
    match std::env::current_exe() {
        Ok(host) => vec!["--mcp-server".to_string(), format!("stdio:{}", host.display())],
        Err(_) => Vec::new(),
    }
}

/// 某槽位的完整 CLI 参数。
///
/// `main`：完整能力（文件写入由双盒沙箱与审批卡约束，**不再**由遗留的
/// `profile` 档位在 spawn 时一刀切）。
/// `pet`：桌宠专用进程 —— 同样给完整能力（它要能读建模目录、写成长笔记），
/// 因为它已经和 `main` 分进程了，不会互相抢事件；但**再叠一份 `PET_DISALLOWED`**
/// 最小工具白名单，裁掉纯编码 / 终端 / 桌面操控工具（见 `PET_DISALLOWED`）。
/// `side`：**严格只读** —— `--permission-mode plan` + 一份写/执行/出网/子代理全裁的
/// `--disallowedTools`，且**没有** `--mcp-server`（桥工具会读记忆、写成长笔记）、
/// **没有** `--permission-prompt-tool`（无人给它回审批，卡住就是死等）。
pub(crate) fn args_for_slot(spec: &LaunchSpec) -> Vec<String> {
    args_for_policy_mode(
        spec.slot.as_str(),
        &spec.prefs.tool_blacklist,
        &spec.workdir.display().to_string(),
        &mcp_server_args(),
        &spec.prefs.run_mode,
    )
}

/// 纯参数组装（不碰文件系统 / `current_exe`）：槽位策略的全部判据都在这里，
/// 所以单测不需要 `agent.exe` 也能验「侧对话是不是真的只读」。
#[cfg(test)]
pub(crate) fn args_for_policy(
    slot: &str,
    blacklist: &[String],
    workdir: &str,
    mcp_args: &[String],
) -> Vec<String> {
    args_for_policy_mode(slot, blacklist, workdir, mcp_args, "allowlist")
}

/// 审批方式真正影响 agent 参数的那一层：
///   · `auto`（完全自动）⇒ 不再挂审批通道，并显式 skip-permissions；
///   · `manual` / `allowlist` ⇒ 保留 `--permission-prompt-tool stdio`，由前端决定
///     逐次询问还是白名单自动放行。
/// 侧对话永远只读，不受审批方式影响。
pub(crate) fn args_for_policy_mode(
    slot: &str,
    blacklist: &[String],
    workdir: &str,
    mcp_args: &[String],
    _run_mode: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--print".into(),
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--include-partial-messages".into(),
    ];
    if slot == SLOT_SIDE {
        args.push("--permission-mode".into());
        args.push("plan".into());
        // variadic ⇒ 必须放最后：后面的任何非 `--` 值都会被当成工具名吞掉。
        args.push("--disallowedTools".into());
        args.extend(SIDE_DISALLOWED.iter().map(|name| (*name).to_string()));
        // 侧对话连用户黑名单都不叠：名单越长越容易把只读工具误裁；它已经有全裁名单。
        return args;
    }
    // 2026-12-12（R4 改造）：auto 不再把 `--dangerously-skip-permissions` 传给 agent。
    // 前端仍按 auto 自动批准**普通** Ask，但 R4 的 `force_user_confirmation` 必须
    // 走真实审批通道，否则“界外 / 写技能 = Ask”会被 auto 档静默吞掉。
    args.push("--permission-prompt-tool".into());
    args.push("stdio".into());
    // CMD-078：删除遗留 `profile`（只读 / 项目 / 本机）覆盖文件边界的逻辑。
    // 文件边界统一由双盒沙箱 + 工作区锁 + 审批卡决定；这里只保留「允许改文件
    // 的审批模式」并显式把工作区加进可写目录，与原来的 `project` 档一致。
    args.push("--permission-mode".into());
    args.push("acceptEdits".into());
    args.push("--add-dir".into());
    args.push(workdir.to_string());
    // 桌宠槽的最小工具白名单：在用户黑名单之外**再叠**一份 `PET_DISALLOWED`
    // （去重合并，不重复传同名工具）。只有 `pet` 走这条分支 ——
    // `main` 的完整能力与 `side` 的全裁名单都不受影响。
    let mut disallowed: Vec<String> = if slot == SLOT_PET {
        PET_DISALLOWED
            .iter()
            .map(|name| (*name).to_string())
            .collect()
    } else {
        Vec::new()
    };
    for name in blacklist {
        if !disallowed.contains(name) {
            disallowed.push(name.clone());
        }
    }
    if !disallowed.is_empty() {
        args.push("--disallowedTools".into());
        args.extend(disallowed);
    }
    args.extend(mcp_args.iter().cloned());
    args.push(".".into());
    args
}

/// 按槽位组装完整的启动信息（环境 + 参数 + 桥广播开关）。
///
/// 隔离靠**显式注入**：`LUNAC_LOG_DIR` 指到 `logs/agent-<slot>`，worktree 指到
/// `workspace/worktrees/agent-<slot>`，检查点指到 `state/checkpoints/agent-<slot>`，
/// 工具输出与出图分别指到 `cache/tool-outputs|media/agent-<slot>` —— core-agent 不再
/// 「从日志目录父目录往上猜」。
pub fn launch_spec_for_slot(root: &Path, raw_slot: &str) -> Result<LaunchSpec, String> {
    let slot_name = normalize_slot(raw_slot);
    let mut spec = base_spec(root)?;
    apply_slot_env(&mut spec.env, root, slot_name.as_str());
    // Wave 2 P-CLEAN-1：宿主确定性选路。显式 `LUNAC_TOOL_PROFILE` 永远优先；
    // 否则按选中模型 + prompt 提示 + 槽位选 CleanCore / GuidedCore / DesktopFull。
    // 常驻进程在首条用户消息之前启动，prompt 在这里通常还不可用（传空串）；
    // 显式桌面槽位（pet）仍会命中 desktop_full，其余按模型强弱硬选。
    let model = spec.model.clone();
    // 槽位级覆盖（同会话切档）优先，其次才是宿主环境继承值。
    let explicit_profile = slot_tool_profile(slot_name.as_str())
        .or_else(|| memory_mode_env_from(std::env::var(TOOL_PROFILE_ENV).ok().as_deref()));
    apply_tool_profile_env(
        &mut spec.env,
        &model,
        "",
        slot_name.as_str(),
        explicit_profile.as_deref(),
    );
    spec.broadcast_vscode = slot_name.as_str() == SLOT_MAIN;
    spec.slot = slot_name;
    spec.args = args_for_slot(&spec);
    Ok(spec)
}

/// 槽位对**环境变量**的改写（纯函数：只动传进来的 `env`，不碰文件系统）。
///
/// 隔离靠显式注入：日志进 `logs/agent-<slot>`，worktree 进
/// `workspace/worktrees/agent-<slot>`（`LUNAC_WORKTREES_DIR`），工具输出进
/// `cache/tool-outputs/agent-<slot>`，出图进 `cache/media/agent-<slot>/images`。
pub(crate) fn apply_slot_env(env: &mut Vec<(&'static str, String)>, root: &Path, slot: &str) {
    match slot {        SLOT_MAIN => {
            // 外部 MCP 服务器（BUG FIX）：`config/mcp.json` 与 `config/ai.json` 同目录，
            // v2 之前没注入这个变量，于是「.mcp.json 里配好了却一个都连不上」。
            let mcp = crate::paths::config_write_path(root, "ai", "mcp.json");
            set_env(env, "LUNAC_MCP_FILE", mcp.display().to_string());
            // R2：日志进顶层 `logs/agent-main/`，临时产物进 `cache/`，
            // worktree 进 `workspace/worktrees/` —— 三桶各归其位。
            set_slot_scratch(env, root, "main");
        }
        SLOT_PET => {
            // 桌宠专用进程：日志 / 落盘 / 决策按槽位隔离，
            // 关掉预审、PTC、技能记忆（这三样只为「改代码」服务，桌宠用不上，
            // 开着只会多花 token）。MCP 桥保留 —— `PetControl` / `PetGrowth` /
            // `Remember` 都走宿主那条 stdio 桥。
            set_slot_scratch(env, root, "pet");
            set_env(env, "LUNAC_SECOND_REVIEW", "off");
            set_env(env, "LUNAC_PTC", "off");
            set_env(env, "LUNAC_SKILL_MEMORY", "off");
            // Batch 21：桌宠槽专属工具（`StickerSearch`）的注册判据。显式注入而不是让
            // core-agent 从日志目录名反推 —— 那条约定将来改个路径名就会静默失效。
            set_env(env, "LUNAC_PET_SLOT", "1");
            // 远端 MCP 一律不连：桌宠人格用不到，连上反而多一条凭据面。
            drop_env(env, "LUNAC_MCP_FILE");
        }
        // 多会话并行槽（`chat<N>`）：能力和 `main` 一样完整，但日志 / 落盘 / 账本 /
        // worktree 全部搬进自己的 `cache/agent-chat<N>/`。
        //
        // 为什么必须单独一条分支：下面是 `side` 的「严格只读」兜底，`chat<N>` 若漏进
        // `_`，新开的会话会变成一个写不了文件、连不上 MCP 的空壳 —— 而它本该和主会话
        // 完全等价，只是不与主会话共享任何状态。
        name if name.starts_with("chat") => {
            let mcp = crate::paths::config_write_path(root, "ai", "mcp.json");
            set_env(env, "LUNAC_MCP_FILE", mcp.display().to_string());
            set_slot_scratch(env, root, slot);
        }
        _ => {
            // 侧对话：严格只读。日志 / 落盘 / 账本 / worktree 全按槽位隔离，
            // 记忆与本地判定一律关掉 —— 它只做「回答这个问题」，不留下任何痕迹。
            set_slot_scratch(env, root, "side");
            set_env(env, "LUNAC_MEMORY", "off");
            set_env(env, "LUNAC_PTC", "off");
            set_env(env, "LUNAC_SECOND_REVIEW", "off");
            set_env(env, "LUNAC_SKILL_MEMORY", "off");
            set_env(env, "LUNAC_LOCAL_DECIDE", "off");
            drop_env(env, "LUNAC_MCP_FILE");
        }
    }
    // CMD-131B：Gen-7 遥测默认开。写进共享的 `logs/harness-trace.jsonl`，
    // 这样 `verify-v2` / 后续 4 天复盘都能读到真实的 `cache_hit_ratio` /
    // `repeat_read_hits` / `todo_scrub_*` / `water_hold_*`。宿主显式给过
    // `LUNAC_SESSION_TRACE` 时不覆盖（外部实验仍可指到自己的文件）。
    if env.iter().all(|(key, _)| *key != "LUNAC_SESSION_TRACE")
        && std::env::var_os("LUNAC_SESSION_TRACE").is_none()
    {
        set_env(
            env,
            "LUNAC_SESSION_TRACE",
            session_trace_path(root).display().to_string(),
        );
    }
}

/// 逐槽显式注入 R2 的产物落点：日志 / worktree / 检查点 / 工具输出 / 出图。
///
/// 不再让 core-agent 从 `LUNAC_LOG_DIR` 的父目录反推 —— 日志现在在顶层
/// `logs/agent-<slot>/`，反推会把工具输出错误地落到 `logs/` 里。
pub(crate) fn set_slot_scratch(env: &mut Vec<(&'static str, String)>, root: &Path, slot: &str) {
    set_env(
        env,
        "LUNAC_LOG_DIR",
        crate::paths::agent_slot_logs_dir(root, slot).display().to_string(),
    );
    set_env(
        env,
        "LUNAC_WORKTREES_DIR",
        crate::paths::agent_slot_worktrees_dir(root, slot)
            .display()
            .to_string(),
    );
    set_env(
        env,
        "LUNAC_CHECKPOINT_DIR",
        crate::paths::agent_slot_checkpoints_dir(root, slot)
            .display()
            .to_string(),
    );
    set_env(
        env,
        "LUNAC_TOOL_OUTPUTS_DIR",
        crate::paths::agent_slot_tool_outputs_dir(root, slot)
            .display()
            .to_string(),
    );
    set_env(
        env,
        "LUNAC_IMAGE_DIR",
        crate::paths::agent_slot_images_dir(root, slot)
            .display()
            .to_string(),
    );
}

/// Gen-7 遥测文件的唯一落点：`<root>/logs/harness-trace.jsonl`。
pub(crate) fn session_trace_path(root: &Path) -> PathBuf {
    crate::paths::logs_dir(root).join("harness-trace.jsonl")
}

/// `main` 槽的启动信息（老入口；`cron.rs` / `task_queue.rs` 用它拉同一套环境）。
pub fn launch_spec(root: &Path) -> Result<LaunchSpec, String> {
    launch_spec_for_slot(root, SLOT_MAIN)
}
