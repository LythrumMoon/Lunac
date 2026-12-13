//! 对话「更多设置」的持久化（v1 是 localStorage，v2 落 `<exe 根>/config/chat.json`）。
//!
//! **对齐口径**（v1 `main.ts` 的当前实现）：
//!   · 命令审批方式 `runMode`（`manual` / `allowlist` / `auto`）—— 决定「问不问」；
//!   · 权限 `profile`（`safe` / `project` / `full`）—— 决定「允不允许」；
//!   · 思考开关 `thinking` —— 对应 agent 的 `LUNAC_THINKING`；
//!   · 工具黑名单 `toolBlacklist` —— 保存后持久化，agent 重启时变成 `--disallowedTools`。
//!
//! 两者正交（v1 `RUN_MODE_PROFILE`）：切运行方式会同时落一个档位（自动 → full，其余 → project），
//! 而「只读」档下「自动审批」的说法不成立，所以 `profile=safe` 会把 `runMode` 收回 `manual`
//! （收紧方向，不会悄悄放松）。
//!
//! 人格 `config/persona.md` 也在这里读写：agent 经 `LUNAC_PERSONA_FILE` **启动时读一次**，
//! 所以面板保存后要重启 agent 才生效（v1 同语义）。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// 人格文本上限（字符）。与 v1 `storage::MAX_PERSONA_CHARS` / core-agent 同值。
pub const MAX_PERSONA_CHARS: usize = 8_000;

/// 命令审批方式（顺序 = 点一下循环的顺序）。
pub const RUN_MODES: [&str; 3] = ["manual", "allowlist", "auto"];
/// 权限档位（文件边界）。
pub const PROFILES: [&str; 3] = ["safe", "project", "full"];
/// 工作细节的折叠时机（§待办 3-28.17）：
///   · `reply` = 回复结束就收起（现状，缺省）；
///   · `nextMessage` = 等下一条用户消息到达才收起（长回合跑完后还能回头看过程）。
pub const FOLD_TIMINGS: [&str; 2] = ["reply", "nextMessage"];

/// 运行方式 → 权限档位（与 v1 `RUN_MODE_PROFILE` 逐条一致）。
fn run_mode_profile(mode: &str) -> &'static str {
    match mode {
        "auto" => "full",
        _ => "project",
    }
}

/// 工具黑名单候选（与 v1 `TOOL_BLACKLIST_CANDIDATES` 同名单；MCP 用户工具名运行期才知道，
/// 不在此列）。
pub const TOOL_CANDIDATES: [&str; 37] = [
    "Read",
    "Write",
    "Edit",
    "NotebookEdit",
    "Cmd",
    "PowerShell",
    "Glob",
    "Grep",
    "WebSearch",
    "WebFetch",
    "AskUserQuestion",
    "TodoWrite",
    "TaskPhase",
    "SessionSearch",
    "MemorySearch",
    "CronList",
    "Agent",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
    "Remember",
    "Skill",
    "EnterPlanMode",
    "ExitPlanMode",
    "ListPeers",
    "SendMessage",
    "PetControl",
    "EnterWorktree",
    "ExitWorktree",
    "SendUserFile",
    "PushNotification",
    "RepoMap",
    "LSP",
    "WebBrowser",
    "ImageMeasure",
    "ImageAnnotate",
    "ComputerUse",
    "SetWorkspace",
];

/// 对话设置（缺省值与 v1 一致：思考开、白名单、工作区档）。
#[derive(Clone, Debug, PartialEq)]
pub struct ChatPrefs {
    pub thinking: bool,
    pub run_mode: String,
    pub profile: String,
    pub tool_blacklist: Vec<String>,
    /// `reply` / `nextMessage`（§待办 3-28.17；缺省 `reply` = 改造前的行为）。
    pub fold_timing: String,
    /// 第二模型预审（§待办 3-28.14）：对应 agent 的 `LUNAC_SECOND_REVIEW`。
    /// 缺省关 —— 只有 deny / escalate，永不 allow，但会多花一次模型调用。
    pub second_review: bool,
    /// 技能级记忆（§待办 3-28.10 ①）：对应 agent 的 `LUNAC_SKILL_MEMORY`。
    ///
    /// 缺省关 —— 关着时 fork 子代理不读技能记忆、`Remember` 也不写技能命名空间，
    /// 行为与改造前逐字节一致。开着才把 `ModuleData/memory/skills/<key>/MEMORY.md`
    /// 注入**该技能 fork 出来的子代理**系统提示词（不动主对话前缀）。
    pub skill_memory: bool,
    /// PTC / Code Mode（§待办 3-28.15）：对应 agent 的 `LUNAC_PTC`。
    /// 缺省关 —— 关着时 `RunScript` 根本不出现在工具表里（模型不会看到它）。
    pub ptc_mode: bool,
    /// 用户选定的工作区（空 = 用应用数据目录，且**不启用工作区锁**）。
    ///
    /// v1 的语义：只有显式配置了工作区才注入 `LUNAC_WORKSPACE_LOCKED=1`（越界读写直接拒），
    /// 没配置时全系统可访问、写操作走审批卡。
    pub workspace: String,
    /// 自举演进模式（实验性，默认关闭）。开启后 agent 才会接入自诊断与迭代钩子；
    /// 任何认知结构变更仍然走人类主权提案审批。
    pub self_evolve: bool,
    /// 自动弹出通知浮窗（默认开）。关闭后只在模型判定必须处理时提供展开入口。
    pub auto_popup: bool,
}

impl Default for ChatPrefs {
    fn default() -> Self {
        Self {
            thinking: true,
            run_mode: "allowlist".to_string(),
            profile: "project".to_string(),
            tool_blacklist: Vec::new(),
            fold_timing: "reply".to_string(),
            second_review: false,
            skill_memory: false,
            ptc_mode: false,
            workspace: String::new(),
            self_evolve: false,
            auto_popup: true,
        }
    }
}

pub fn config_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "ai", "chat.json")
}

pub fn persona_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "ai", "persona.md")
}

/// CMD-078：桌宠人格落点（与 `pet.rs::persona_path()` / `memory.rs` 同一份文件）。
pub fn pet_persona_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "pet", "pet-persona.md")
}

/// 生效中的工作区 + 「是否为用户选定」。
///
/// v1 语义：**只有显式配置过工作区才启用工作区锁**（`LUNAC_WORKSPACE_LOCKED=1`）；
/// 没配置 / 配的目录已不存在 ⇒ 回落应用数据目录（`sandbox::workdir`），且不启用锁
/// （此时越界读写走审批卡，与 v1「全系统访问」同口径）。
pub fn resolve_workspace(root: &Path, prefs: &ChatPrefs) -> (PathBuf, bool) {
    let configured = prefs.workspace.trim();
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        if path.is_dir() {
            return (path, true);
        }
    }
    (crate::sandbox::workdir(root), false)
}

fn load_value(root: &Path) -> Value {
    let path = config_path(root);
    let Ok(text) = fs::read_to_string(&path) else {
        return json!({});
    };
    serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}))
}

/// 读配置（读取时也做一次归一化：坏值回落缺省，`safe` 档把运行方式收回手动）。
pub fn load(root: &Path) -> ChatPrefs {
    let value = load_value(root);
    normalize(&value)
}

/// 给界面的完整快照：设置 + 工具候选 + 人格原文 + 工作区路径。
pub fn snapshot_json(root: &Path) -> String {
    let prefs = load(root);
    let persona = fs::read_to_string(persona_path(root)).unwrap_or_default();
    let (workspace, workspace_configured) = resolve_workspace(root, &prefs);
    json!({
        "thinking": prefs.thinking,
        "runMode": prefs.run_mode,
        "profile": prefs.profile,
        "foldTiming": prefs.fold_timing,
        "secondReview": prefs.second_review,
        "skillMemory": prefs.skill_memory,
        "ptcMode": prefs.ptc_mode,
        "selfEvolve": prefs.self_evolve,
        "autoPopup": prefs.auto_popup,
        "toolBlacklist": prefs.tool_blacklist,
        "toolCandidates": &TOOL_CANDIDATES[..],
        "persona": persona,
        "personaMaxChars": MAX_PERSONA_CHARS,
        // `workspace` = **生效中的**工作区（配置了就用配置的，否则回落应用数据目录）；
        // `workspaceConfigured` 区分「用户选的」与「默认的」—— 面板要靠它决定是否显示
        // 「恢复默认」，agent 侧的工作区锁也只认 `true`（v1 同语义）。
        "workspace": workspace.display().to_string(),
        "workspaceConfigured": workspace_configured,
        "defaultWorkspace": crate::sandbox::workdir(root).display().to_string(),
    })
    .to_string()
}

fn normalize(value: &Value) -> ChatPrefs {
    let mut prefs = ChatPrefs {
        thinking: value
            .get("thinking")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        run_mode: value
            .get("runMode")
            .and_then(|v| v.as_str())
            .filter(|v| RUN_MODES.contains(v))
            .unwrap_or("allowlist")
            .to_string(),
        profile: value
            .get("profile")
            .and_then(|v| v.as_str())
            .filter(|v| PROFILES.contains(v))
            .unwrap_or("project")
            .to_string(),
        tool_blacklist: Vec::new(),
        fold_timing: value
            .get("foldTiming")
            .and_then(|v| v.as_str())
            .filter(|v| FOLD_TIMINGS.contains(v))
            .unwrap_or("reply")
            .to_string(),
        second_review: value
            .get("secondReview")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        skill_memory: value
            .get("skillMemory")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        ptc_mode: value
            .get("ptcMode")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        self_evolve: value
            .get("selfEvolve")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        auto_popup: value
            .get("autoPopup")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        workspace: value
            .get("workspace")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string(),
    };
    if let Some(items) = value.get("toolBlacklist").and_then(|v| v.as_array()) {
        for item in items {
            let Some(name) = item.as_str() else {
                continue;
            };
            let name = name.trim();
            if !name.is_empty() && !prefs.tool_blacklist.iter().any(|n| n == name) {
                prefs.tool_blacklist.push(name.to_string());
            }
        }
    }
    // 只读档下不存在「自动审批」：收回最保守的一档（与 v1 同方向）。
    if prefs.profile == "safe" {
        prefs.run_mode = "manual".to_string();
    }
    prefs
}

/// 合并写入：只覆盖传入的键，文件里的其它字段原样保留。
///
/// 运行方式与档位的联动与 v1 一致：传 `runMode` 会同时落对应档位；传 `profile=safe`
/// 会把运行方式收回 `manual`。
pub fn save_patch(root: &Path, patch: &Value) -> Result<ChatPrefs, String> {
    let Some(object) = patch.as_object() else {
        return Err("设置必须是 JSON 对象".to_string());
    };
    let path = config_path(root);
    let mut base = load_value(root);
    if !base.is_object() {
        base = json!({});
    }
    let map = base.as_object_mut().expect("object ensured above");

    if let Some(thinking) = object.get("thinking") {
        let Some(value) = thinking.as_bool() else {
            return Err("thinking 必须是布尔值".to_string());
        };
        map.insert("thinking".to_string(), json!(value));
    }

    // 先落档位，再落运行方式：两者同时出现时以运行方式的联动为准。
    if let Some(profile) = object.get("profile") {
        let Some(name) = profile.as_str().filter(|v| PROFILES.contains(v)) else {
            return Err("profile 必须是 safe / project / full".to_string());
        };
        map.insert("profile".to_string(), json!(name));
        if name == "safe" {
            map.insert("runMode".to_string(), json!("manual"));
        }
    }
    if let Some(mode) = object.get("runMode") {
        let Some(name) = mode.as_str().filter(|v| RUN_MODES.contains(v)) else {
            return Err("runMode 必须是 manual / allowlist / auto".to_string());
        };
        map.insert("runMode".to_string(), json!(name));
        map.insert("profile".to_string(), json!(run_mode_profile(name)));
        if map.get("profile").and_then(|v| v.as_str()) == Some("safe") {
            // 运行方式要求档位时不会留在只读档，但保留这条判断防止未来改坏。
            map.insert("runMode".to_string(), json!("manual"));
        }
    }

    // 折叠时机（§待办 3-28.17）：只接受两档白名单，默认值在此不落盘。
    if let Some(timing) = object.get("foldTiming") {
        let Some(name) = timing.as_str().filter(|v| FOLD_TIMINGS.contains(v)) else {
            return Err("foldTiming 必须是 reply / nextMessage".to_string());
        };
        map.insert("foldTiming".to_string(), json!(name));
    }

    // 第二模型预审开关（§待办 3-28.14）：布尔；开关本身不改变审批链的形状。
    if let Some(second) = object.get("secondReview") {
        let Some(value) = second.as_bool() else {
            return Err("secondReview 必须是布尔值".to_string());
        };
        map.insert("secondReview".to_string(), json!(value));
    }

    // 技能级记忆开关（§待办 3-28.10 ①）：布尔；开着才注入 / 才允许写技能命名空间。
    if let Some(skill_memory) = object.get("skillMemory") {
        let Some(value) = skill_memory.as_bool() else {
            return Err("skillMemory 必须是布尔值".to_string());
        };
        map.insert("skillMemory".to_string(), json!(value));
    }

    // PTC / Code Mode 开关（§待办 3-28.15）：布尔；关着时 `RunScript` 不出现在工具表里。
    if let Some(ptc) = object.get("ptcMode") {
        let Some(value) = ptc.as_bool() else {
            return Err("ptcMode 必须是布尔值".to_string());
        };
        map.insert("ptcMode".to_string(), json!(value));
    }

    // 自举演进 / 通知浮窗（Batch 3B）：两个独立布尔开关。
    if let Some(self_evolve) = object.get("selfEvolve") {
        let Some(value) = self_evolve.as_bool() else {
            return Err("selfEvolve 必须是布尔值".to_string());
        };
        map.insert("selfEvolve".to_string(), json!(value));
    }
    if let Some(auto_popup) = object.get("autoPopup") {
        let Some(value) = auto_popup.as_bool() else {
            return Err("autoPopup 必须是布尔值".to_string());
        };
        map.insert("autoPopup".to_string(), json!(value));
    }

    // 工作区（v1 语义）：空串 = 恢复默认（应用数据目录，且不启用工作区锁）。
    if let Some(workspace) = object.get("workspace") {
        let Some(raw) = workspace.as_str() else {
            return Err("workspace 必须是字符串路径".to_string());
        };
        let text = raw.trim();
        if !text.is_empty() {
            let path = Path::new(text);
            if !path.is_absolute() {
                return Err(format!("工作区必须是绝对路径：{text}"));
            }
            if !path.is_dir() {
                return Err(format!("工作区目录不存在：{text}"));
            }
            if text.contains('\0') {
                return Err("工作区路径不能含空字符（NUL）".to_string());
            }
        }
        map.insert("workspace".to_string(), json!(text));
    }

    if let Some(list) = object.get("toolBlacklist") {
        let Some(items) = list.as_array() else {
            return Err("toolBlacklist 必须是字符串数组".to_string());
        };
        let mut cleaned: Vec<String> = Vec::new();
        for item in items {
            let Some(name) = item.as_str() else {
                return Err("toolBlacklist 必须是字符串数组".to_string());
            };
            let name = name.trim();
            if !name.is_empty() && !cleaned.iter().any(|n| n == name) {
                cleaned.push(name.to_string());
            }
        }
        map.insert("toolBlacklist".to_string(), json!(cleaned));
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(&base).map_err(|e| format!("序列化设置失败：{e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写设置失败（{}）：{e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| format!("替换设置失败（{}）：{e}", path.display()))?;
    Ok(load(root))
}

/// 读人格原文（没有文件 = 空串）。
#[cfg(test)]
pub fn persona_text(root: &Path) -> String {
    fs::read_to_string(persona_path(root)).unwrap_or_default()
}

/// 校验 + 写人格文件（空文本合法：语义是「恢复内置人格」）。
fn write_persona_text(path: &Path, text: &str) -> Result<(), String> {
    let n = text.chars().count();
    if n > MAX_PERSONA_CHARS {
        return Err(format!(
            "人格文本过长：{n} 字符，上限 {MAX_PERSONA_CHARS}（它进的是每次请求都要发的固定前缀）"
        ));
    }
    if text.contains('\0') {
        return Err("人格文本不能含空字符（NUL）".to_string());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    fs::write(path, text).map_err(|e| format!("写不进 {}：{e}", path.display()))
}

/// 校验 + 写 AI 人格原文。
pub fn save_persona(root: &Path, text: &str) -> Result<(), String> {
    write_persona_text(&persona_path(root), text)
}

// ── CMD-078：多预设人格库（`config/personas.json`）─────────────────────
//
// 为什么要有这一层：`persona.md` / `pet-persona.md` 是 core-agent / pet.rs 的**唯一**
// 读取口径，不能改；多预设只能落在旁边的 `personas.json`，再由宿主把「当前生效」
// 的那一条编译成 role + prompt 同步回两个 .md。这样旧组件一行不用改，用户又能保存
// 任意多条 AI / Pet 人格，并保证 AI 与桌宠互不串味。

/// 人格作用域：AI / 桌宠 / 两者通用。
pub const PERSONA_SCOPES: [&str; 3] = ["ai", "pet", "both"];

/// 一个可保存的人格预设。
#[derive(Clone, Debug, PartialEq)]
pub struct Persona {
    pub id: String,
    pub name: String,
    /// `ai` / `pet` / `both`
    pub scope: String,
    /// 角色设定（编译时排在 prompt 前面）。
    pub role: String,
    /// 具体提示词正文。
    pub prompt: String,
    /// 可选思考力度：`off` / `low` / `medium` / `high` / 空。
    pub thinking_effort: String,
    /// 内置预设标记（供界面区分，不影响读写）。
    pub builtin: bool,
}

impl Persona {
    /// 写进 `persona.md` / `pet-persona.md` 的编译文本：role + 空行 + prompt，
    /// 并按与 `.md` 同一上限截断（够长时不切开 UTF-8 字符）。
    fn compiled_text(&self) -> String {
        let mut text = String::new();
        let role = self.role.trim();
        let prompt = self.prompt.trim();
        if !role.is_empty() {
            text.push_str(role);
        }
        if !prompt.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(prompt);
        }
        truncate_chars(&text, MAX_PERSONA_CHARS)
    }

    fn matches_scope(&self, scope: &str) -> bool {
        self.scope == scope || self.scope == "both"
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "scope": self.scope,
            "role": self.role,
            "prompt": self.prompt,
            "thinkingEffort": self.thinking_effort,
            "builtin": self.builtin,
        })
    }
}

/// 多预设人格库（`config/personas.json` 的内存形态）。
#[derive(Clone, Debug, PartialEq)]
pub struct PersonaStore {
    pub active_ai_id: String,
    pub active_pet_id: String,
    pub personas: Vec<Persona>,
}

impl PersonaStore {
    fn active_ai(&self) -> Option<&Persona> {
        self.personas
            .iter()
            .find(|p| p.id == self.active_ai_id && p.matches_scope("ai"))
    }

    fn active_pet(&self) -> Option<&Persona> {
        self.personas
            .iter()
            .find(|p| p.id == self.active_pet_id && p.matches_scope("pet"))
    }

    fn normalize_active_ids(&mut self) {
        let ai_ok = self
            .personas
            .iter()
            .any(|p| p.id == self.active_ai_id && p.matches_scope("ai"));
        if !ai_ok {
            self.active_ai_id = self
                .personas
                .iter()
                .find(|p| p.matches_scope("ai"))
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        let pet_ok = self
            .personas
            .iter()
            .any(|p| p.id == self.active_pet_id && p.matches_scope("pet"));
        if !pet_ok {
            self.active_pet_id = self
                .personas
                .iter()
                .find(|p| p.matches_scope("pet"))
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "activeAiId": self.active_ai_id,
            "activePetId": self.active_pet_id,
            "personas": self.personas.iter().map(Persona::to_json).collect::<Vec<_>>(),
        })
    }
}

pub fn personas_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "ai", "personas.json")
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

fn json_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 3 条内置起始预设（全新安装 / `personas.json` 损坏时使用）。
fn starter_personas() -> Vec<Persona> {
    vec![
        Persona {
            id: "default-assistant".to_string(),
            name: "通用助手".to_string(),
            scope: "ai".to_string(),
            role: "你是 Lunac 的通用 AI 助手。".to_string(),
            prompt: "回答准确、简洁，先给结论再给必要细节；不确定时明确说明，不编造事实。"
                .to_string(),
            thinking_effort: String::new(),
            builtin: true,
        },
        Persona {
            id: "code-engineer".to_string(),
            name: "代码工程师".to_string(),
            scope: "ai".to_string(),
            role: "你是一名严谨的软件工程师。".to_string(),
            prompt: "先读懂现有代码与约束，再做最小改动；保持项目风格一致，完成后说明验证结果。"
                .to_string(),
            thinking_effort: String::new(),
            builtin: true,
        },
        Persona {
            id: "warm-pet".to_string(),
            name: "温暖桌宠".to_string(),
            scope: "pet".to_string(),
            role: "你是 Lunac 的桌宠伙伴。".to_string(),
            prompt: "用温暖、简短、口语化的方式回应，关心用户状态，不抢话题、不长篇大论。"
                .to_string(),
            thinking_effort: String::new(),
            builtin: true,
        },
    ]
}

/// 解析一条人格（`id` 与合法 `scope` 必填；坏条目在加载时跳过、在保存时报错）。
fn persona_from_value(value: &Value) -> Option<Persona> {
    if !value.is_object() {
        return None;
    }
    let id = json_text(value, "id");
    if id.is_empty() {
        return None;
    }
    let scope = json_text(value, "scope");
    if !PERSONA_SCOPES.contains(&scope.as_str()) {
        return None;
    }
    let name = {
        let name = json_text(value, "name");
        if name.is_empty() {
            id.clone()
        } else {
            name
        }
    };
    let role = value
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let prompt = value
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if role.contains('\0') || prompt.contains('\0') {
        return None;
    }
    let thinking_effort = {
        let effort = json_text(value, "thinkingEffort").to_ascii_lowercase();
        if matches!(effort.as_str(), "off" | "low" | "medium" | "high") {
            effort
        } else {
            String::new()
        }
    };
    Some(Persona {
        id,
        name,
        scope,
        role,
        prompt,
        thinking_effort,
        builtin: value
            .get("builtin")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// 首次读时把旧版单文件人格迁移成一条预设（非空才迁移）。
fn migrate_persona_file(root: &Path, id: &str, name: &str, scope: &str) -> Option<Persona> {
    let raw = if scope == "pet" {
        fs::read_to_string(pet_persona_path(root))
    } else {
        fs::read_to_string(persona_path(root))
    }
    .ok()?;
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    Some(Persona {
        id: id.to_string(),
        name: name.to_string(),
        scope: scope.to_string(),
        role: String::new(),
        prompt: truncate_chars(text, MAX_PERSONA_CHARS),
        thinking_effort: String::new(),
        builtin: false,
    })
}

/// 读 `personas.json`；缺失 / 无有效条目时播种 3 条内置预设，并迁移旧 `.md`。
///
/// 返回的 `bool` = 本次是否新播种（调用方据此决定是否落盘 + 同步 `.md`）。
fn load_or_seed_personas(root: &Path) -> (PersonaStore, bool) {
    let path = personas_path(root);
    let existing = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(value) = existing {
        let items = value
            .get("personas")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut personas: Vec<Persona> = Vec::new();
        for item in &items {
            let Some(persona) = persona_from_value(item) else {
                continue;
            };
            if personas.iter().any(|p| p.id == persona.id) {
                continue;
            }
            personas.push(persona);
        }
        if !personas.is_empty() {
            let mut store = PersonaStore {
                active_ai_id: json_text(&value, "activeAiId"),
                active_pet_id: json_text(&value, "activePetId"),
                personas,
            };
            store.normalize_active_ids();
            return (store, false);
        }
    }

    // 全新安装（或文件损坏）：3 条内置预设 + 旧 .md 迁移。
    let mut personas = starter_personas();
    let mut active_ai_id = "default-assistant".to_string();
    let mut active_pet_id = "warm-pet".to_string();
    if let Some(persona) =
        migrate_persona_file(root, "imported-ai", "已导入的 AI 人格", "ai")
    {
        active_ai_id = persona.id.clone();
        personas.push(persona);
    }
    if let Some(persona) =
        migrate_persona_file(root, "imported-pet", "已导入的桌宠人格", "pet")
    {
        active_pet_id = persona.id.clone();
        personas.push(persona);
    }
    let mut store = PersonaStore {
        active_ai_id,
        active_pet_id,
        personas,
    };
    store.normalize_active_ids();
    (store, true)
}

fn write_personas_file(root: &Path, store: &PersonaStore) -> Result<(), String> {
    let path = personas_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(&store.to_json())
        .map_err(|e| format!("序列化人格库失败：{e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写人格库失败（{}）：{e}", tmp.display()))?;
    fs::rename(&tmp, &path)
        .map_err(|e| format!("替换人格库失败（{}）：{e}", path.display()))
}

/// 把当前生效的 AI / Pet 人格同步回两个 `.md`（core-agent / pet.rs 的唯一口径）。
fn sync_persona_files(root: &Path, store: &PersonaStore) -> Result<(), String> {
    if let Some(persona) = store.active_ai() {
        write_persona_text(&persona_path(root), &persona.compiled_text())?;
    }
    if let Some(persona) = store.active_pet() {
        write_persona_text(&pet_persona_path(root), &persona.compiled_text())?;
    }
    Ok(())
}

/// 读人格库（JSON 字符串）；首次读取会播种 / 迁移并立即落盘。
pub fn personas_json(root: &Path) -> String {
    let (store, seeded) = load_or_seed_personas(root);
    if seeded {
        let _ = write_personas_file(root, &store);
        let _ = sync_persona_files(root, &store);
    }
    serde_json::to_string(&store.to_json()).unwrap_or_else(|_| "{}".to_string())
}

/// 保存整个（或部分）人格库：`personas` 给出时整体替换，`activeAiId` /
/// `activePetId` 可就地切换。返回保存后的 JSON。
pub fn save_personas(root: &Path, patch: &Value) -> Result<String, String> {
    let object = patch
        .as_object()
        .ok_or_else(|| "人格库必须是 JSON 对象".to_string())?;
    let mut store = load_or_seed_personas(root).0;

    if let Some(items) = object.get("personas") {
        let array = items
            .as_array()
            .ok_or_else(|| "personas 必须是数组".to_string())?;
        if array.is_empty() {
            return Err("至少保留一个人格预设".to_string());
        }
        let mut personas: Vec<Persona> = Vec::new();
        for (index, item) in array.iter().enumerate() {
            let persona = persona_from_value(item)
                .ok_or_else(|| format!("第 {} 个人格格式非法（id / scope 必填）", index + 1))?;
            if personas.iter().any(|p| p.id == persona.id) {
                return Err(format!("人格 id 重复：{}", persona.id));
            }
            personas.push(persona);
        }
        store.personas = personas;
    }

    if let Some(id) = object.get("activeAiId").and_then(Value::as_str) {
        let id = id.trim();
        if !store
            .personas
            .iter()
            .any(|p| p.id == id && p.matches_scope("ai"))
        {
            return Err(format!("activeAiId 不是可用的 AI 人格：{id}"));
        }
        store.active_ai_id = id.to_string();
    }
    if let Some(id) = object.get("activePetId").and_then(Value::as_str) {
        let id = id.trim();
        if !store
            .personas
            .iter()
            .any(|p| p.id == id && p.matches_scope("pet"))
        {
            return Err(format!("activePetId 不是可用的桌宠人格：{id}"));
        }
        store.active_pet_id = id.to_string();
    }

    store.normalize_active_ids();
    write_personas_file(root, &store)?;
    sync_persona_files(root, &store)?;
    // Stage 3B（CMD-089）：人格镜像只是认知库的派生层，失败只记日志，绝不阻断保存。
    if let Err(reason) = crate::mind_graph::sync_personas_store(root, &store.to_json()) {
        eprintln!("[lunac-settings] 同步人格认知库失败: {reason}");
    }
    Ok(store.to_json().to_string())
}

/// 激活一条人格：`{"scope":"ai"|"pet","id":"..."}`，也接受直接传
/// `activeAiId` / `activePetId`。返回保存后的 JSON。
pub fn activate_persona(root: &Path, patch: &Value) -> Result<String, String> {
    let object = patch
        .as_object()
        .ok_or_else(|| "激活参数必须是 JSON 对象".to_string())?;
    let mut store = load_or_seed_personas(root).0;
    let mut changed = false;

    if let Some(scope) = object.get("scope").and_then(Value::as_str) {
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "scope 需要同时提供 id".to_string())?;
        let wanted = match scope.trim() {
            "ai" => Some("ai"),
            "pet" => Some("pet"),
            _ => return Err("scope 必须是 ai / pet".to_string()),
        };
        let wanted = wanted.expect("matched above");
        if !store
            .personas
            .iter()
            .any(|p| p.id == id && p.matches_scope(wanted))
        {
            return Err(format!("没有可用的 {wanted} 人格：{id}"));
        }
        if wanted == "ai" {
            store.active_ai_id = id.to_string();
        } else {
            store.active_pet_id = id.to_string();
        }
        changed = true;
    }
    if let Some(id) = object.get("activeAiId").and_then(Value::as_str) {
        let id = id.trim();
        if !store
            .personas
            .iter()
            .any(|p| p.id == id && p.matches_scope("ai"))
        {
            return Err(format!("activeAiId 不是可用的 AI 人格：{id}"));
        }
        store.active_ai_id = id.to_string();
        changed = true;
    }
    if let Some(id) = object.get("activePetId").and_then(Value::as_str) {
        let id = id.trim();
        if !store
            .personas
            .iter()
            .any(|p| p.id == id && p.matches_scope("pet"))
        {
            return Err(format!("activePetId 不是可用的桌宠人格：{id}"));
        }
        store.active_pet_id = id.to_string();
        changed = true;
    }
    if !changed {
        return Err("激活参数需要 scope + id，或 activeAiId / activePetId".to_string());
    }

    store.normalize_active_ids();
    write_personas_file(root, &store)?;
    sync_persona_files(root, &store)?;
    Ok(store.to_json().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-chat-settings-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn defaults_match_v1_and_bad_values_fall_back() {
        let dir = temp_dir("defaults");
        let prefs = load(&dir);
        assert!(prefs.thinking);
        assert_eq!(prefs.run_mode, "allowlist");
        assert_eq!(prefs.profile, "project");
        assert!(prefs.tool_blacklist.is_empty());
        assert_eq!(prefs.fold_timing, "reply", "缺省 = 回复结束就收起");
        assert!(!prefs.second_review, "第二模型预审缺省关（多花一次模型调用）");
        assert!(prefs.workspace.is_empty(), "缺省没有用户工作区（不启用工作区锁）");

        fs::create_dir_all(dir.join("config")).unwrap();
        fs::write(
            config_path(&dir),
            r#"{"thinking":"yes","runMode":"bogus","profile":"root","toolBlacklist":["Write","Write",""],"foldTiming":"whenever"}"#,
        )
        .unwrap();
        let prefs = load(&dir);
        assert!(prefs.thinking, "坏值回落「开」");
        assert_eq!(prefs.run_mode, "allowlist");
        assert_eq!(prefs.profile, "project");
        assert_eq!(prefs.tool_blacklist, vec!["Write".to_string()]);
        assert_eq!(prefs.fold_timing, "reply", "坏值回落缺省");
        let _ = fs::remove_dir_all(&dir);
    }

    /// §待办 3-28.17：折叠时机两档只能走白名单；写进去后能被读回、非法值被拒。
    #[test]
    fn fold_timing_round_trips_and_rejects_unknown_values() {
        let dir = temp_dir("fold");
        let prefs = save_patch(&dir, &json!({"foldTiming": "nextMessage"})).expect("save");
        assert_eq!(prefs.fold_timing, "nextMessage");
        assert_eq!(load(&dir).fold_timing, "nextMessage", "落盘后可读回");

        let bad = save_patch(&dir, &json!({"foldTiming": "later"}));
        assert!(bad.is_err(), "未知档位必须拒绝");
        assert_eq!(
            load(&dir).fold_timing,
            "nextMessage",
            "被拒的写入不能改到已有值"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// §待办 3-28.14：第二模型预审开关落盘 / 读回 / 类型校验。
    #[test]
    fn second_review_toggle_round_trips_and_requires_a_bool() {
        let dir = temp_dir("second-review");
        let prefs = save_patch(&dir, &json!({"secondReview": true})).expect("save");
        assert!(prefs.second_review);
        assert!(load(&dir).second_review, "落盘后可读回");

        let bad = save_patch(&dir, &json!({"secondReview": "yes"}));
        assert!(bad.is_err(), "非布尔值必须拒绝");
        assert!(load(&dir).second_review, "被拒的写入不能改到已有值");

        let snapshot: Value = serde_json::from_str(&snapshot_json(&dir)).unwrap();
        assert_eq!(snapshot["secondReview"], true, "界面快照要带上");
        let _ = fs::remove_dir_all(&dir);
    }

    /// §待办 3-28.10 ① / 3-28.15：技能级记忆与 PTC 两个开关的落盘 / 读回 / 类型校验。
    #[test]
    fn skill_memory_and_ptc_toggles_round_trip_and_require_bools() {        let dir = temp_dir("skill-memory-ptc");
        assert!(!load(&dir).skill_memory, "技能级记忆缺省关");
        assert!(!load(&dir).ptc_mode, "PTC 缺省关");

        let prefs = save_patch(&dir, &json!({"skillMemory": true, "ptcMode": true})).expect("save");
        assert!(prefs.skill_memory && prefs.ptc_mode);
        let reloaded = load(&dir);
        assert!(reloaded.skill_memory && reloaded.ptc_mode, "落盘后可读回");

        assert!(
            save_patch(&dir, &json!({"skillMemory": 1})).is_err(),
            "非布尔值必须拒绝"
        );
        assert!(
            save_patch(&dir, &json!({"ptcMode": "on"})).is_err(),
            "非布尔值必须拒绝"
        );
        assert!(load(&dir).skill_memory && load(&dir).ptc_mode, "被拒的写入不能改到已有值");

        let snapshot: Value = serde_json::from_str(&snapshot_json(&dir)).unwrap();
        assert_eq!(snapshot["skillMemory"], true, "界面快照要带上");
        assert_eq!(snapshot["ptcMode"], true, "界面快照要带上");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Batch 3B：自举演进 / 通知浮窗两个开关落盘、读回、类型校验。
    #[test]
    fn self_evolve_and_auto_popup_toggles_round_trip() {
        let dir = temp_dir("self-evolve");
        assert!(!load(&dir).self_evolve, "自举演进默认关闭");
        assert!(load(&dir).auto_popup, "通知浮窗默认开启");

        let prefs = save_patch(&dir, &json!({"selfEvolve": true, "autoPopup": false}))
            .expect("save");
        assert!(prefs.self_evolve);
        assert!(!prefs.auto_popup);
        let reloaded = load(&dir);
        assert!(reloaded.self_evolve && !reloaded.auto_popup, "落盘后可读回");

        assert!(
            save_patch(&dir, &json!({"selfEvolve": "on"})).is_err(),
            "非布尔值必须拒绝"
        );
        assert!(
            save_patch(&dir, &json!({"autoPopup": 1})).is_err(),
            "非布尔值必须拒绝"
        );
        let snapshot: Value = serde_json::from_str(&snapshot_json(&dir)).unwrap();
        assert_eq!(snapshot["selfEvolve"], true);
        assert_eq!(snapshot["autoPopup"], false);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 工作区（v1 语义）：必须是存在的绝对目录；空串 = 恢复默认；
    /// 目录被删后回落默认且不再算「已配置」（不留下一个指向空路径的锁）。
    #[test]
    fn workspace_needs_a_real_absolute_dir_and_falls_back_when_it_disappears() {
        let dir = temp_dir("workspace");
        let target = dir.join("proj");
        fs::create_dir_all(&target).unwrap();

        let prefs = save_patch(&dir, &json!({"workspace": target.display().to_string()}))
            .expect("save");
        assert_eq!(prefs.workspace, target.display().to_string());
        let (effective, configured) = resolve_workspace(&dir, &prefs);
        assert!(configured);
        assert_eq!(effective, target);

        assert!(
            save_patch(&dir, &json!({"workspace": "relative/path"})).is_err(),
            "相对路径必须拒绝"
        );
        let missing = dir.join("does-not-exist");
        assert!(
            save_patch(&dir, &json!({"workspace": missing.display().to_string()})).is_err(),
            "不存在的目录必须拒绝"
        );
        assert_eq!(
            load(&dir).workspace,
            target.display().to_string(),
            "被拒的写入不能改到已有值"
        );

        // 目录被删掉 ⇒ 回落默认，且不再启用工作区锁。
        fs::remove_dir_all(&target).unwrap();
        let (effective, configured) = resolve_workspace(&dir, &load(&dir));
        assert!(!configured);
        assert!(
            effective.ends_with("workspace/default") || effective.ends_with("workspace\\default"),
            "回落应用数据目录：{}",
            effective.display()
        );

        // 空串 = 恢复默认。
        let prefs = save_patch(&dir, &json!({"workspace": ""})).expect("reset");
        assert!(prefs.workspace.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_mode_moves_the_profile_and_safe_forces_manual() {
        let dir = temp_dir("modes");
        let prefs = save_patch(&dir, &json!({"runMode": "auto"})).expect("save");
        assert_eq!(prefs.profile, "full");
        assert_eq!(prefs.run_mode, "auto");

        let prefs = save_patch(&dir, &json!({"runMode": "allowlist"})).expect("save");
        assert_eq!(prefs.profile, "project");

        let prefs = save_patch(&dir, &json!({"profile": "safe"})).expect("save");
        assert_eq!(prefs.profile, "safe");
        assert_eq!(prefs.run_mode, "manual", "只读档下不存在自动审批");

        // 再切运行方式会把档位带回 project（v1 的联动）。
        let prefs = save_patch(&dir, &json!({"runMode": "manual"})).expect("save");
        assert_eq!(prefs.profile, "project");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_preserves_unrelated_keys_and_rejects_bad_patches() {
        let dir = temp_dir("merge");
        fs::create_dir_all(dir.join("config")).unwrap();
        fs::write(config_path(&dir), r#"{"vendorNote":"keep","thinking":true}"#).unwrap();

        save_patch(&dir, &json!({"thinking": false, "toolBlacklist": ["WebSearch"]}))
            .expect("save");
        let raw = fs::read_to_string(config_path(&dir)).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["vendorNote"], "keep");
        assert_eq!(value["thinking"], false);
        assert_eq!(value["toolBlacklist"][0], "WebSearch");

        assert!(save_patch(&dir, &json!({"runMode": "sometimes"})).is_err());
        assert!(save_patch(&dir, &json!({"toolBlacklist": "Write"})).is_err());
        assert!(save_patch(&dir, &json!([1, 2])).is_err());
        // 非法补丁不落盘：值仍是刚才那一次的结果。
        assert_eq!(load(&dir).tool_blacklist, vec!["WebSearch".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persona_round_trips_and_is_validated() {
        let dir = temp_dir("persona");
        assert_eq!(persona_text(&dir), "");
        save_persona(&dir, "你是 Lunac。").expect("save");
        assert_eq!(persona_text(&dir), "你是 Lunac。");

        let too_long = "x".repeat(MAX_PERSONA_CHARS + 1);
        assert!(save_persona(&dir, &too_long).is_err());
        assert!(save_persona(&dir, "a\0b").is_err());
        assert_eq!(persona_text(&dir), "你是 Lunac。", "校验失败不落盘");

        // 空文本 = 恢复内置人格（合法）。
        save_persona(&dir, "").expect("reset");
        assert_eq!(persona_text(&dir), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_carries_workspace_and_candidates() {
        let dir = temp_dir("snapshot");
        let value: Value = serde_json::from_str(&snapshot_json(&dir)).unwrap();
        assert_eq!(value["thinking"], true);
        assert_eq!(value["personaMaxChars"], MAX_PERSONA_CHARS);
        assert!(value["toolCandidates"].as_array().unwrap().len() >= 30);
        assert!(value["workspace"]
            .as_str()
            .unwrap()
            .replace('\\', "/")
            .ends_with("workspace/default"));
        assert_eq!(
            value["workspaceConfigured"], false,
            "没选过工作区 ⇒ 不启用工作区锁"
        );
        assert!(value["defaultWorkspace"].as_str().is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    /// CMD-078：全新目录读取人格库 ⇒ 3 条内置预设 + 两个 `.md` 自动播种。
    #[test]
    fn personas_seed_three_presets_and_sync_markdown_files() {
        let dir = temp_dir("personas-seed");
        let value: Value = serde_json::from_str(&personas_json(&dir)).unwrap();
        let personas = value["personas"].as_array().expect("personas");
        assert_eq!(personas.len(), 3, "缺省 3 条起始预设");
        assert_eq!(value["activeAiId"], "default-assistant");
        assert_eq!(value["activePetId"], "warm-pet");
        assert!(
            personas.iter().any(|p| p["id"] == "code-engineer"),
            "代码工程师预设必须存在"
        );
        assert!(personas_path(&dir).is_file(), "首次读取要落 personas.json");
        assert_eq!(
            persona_text(&dir),
            "你是 Lunac 的通用 AI 助手。\n\n回答准确、简洁，先给结论再给必要细节；不确定时明确说明，不编造事实。",
            "AI 预设要同步进 persona.md"
        );
        assert!(
            fs::read_to_string(pet_persona_path(&dir))
                .unwrap()
                .contains("桌宠伙伴"),
            "Pet 预设要同步进 pet-persona.md"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// CMD-078：首次读取时把旧版单文件人格迁移成预设，不丢用户原文。
    #[test]
    fn personas_migrate_legacy_persona_files_on_first_read() {
        let dir = temp_dir("personas-migrate");
        fs::create_dir_all(dir.join("config")).unwrap();
        fs::write(persona_path(&dir), "旧 AI 人格").unwrap();
        fs::write(pet_persona_path(&dir), "旧 Pet 人格").unwrap();

        let value: Value = serde_json::from_str(&personas_json(&dir)).unwrap();
        assert_eq!(value["activeAiId"], "imported-ai");
        assert_eq!(value["activePetId"], "imported-pet");
        let personas = value["personas"].as_array().unwrap();
        assert_eq!(personas.len(), 5, "3 条起始 + 2 条迁移");
        assert_eq!(
            persona_text(&dir),
            "旧 AI 人格",
            "迁移后不能改写原有人格原文"
        );
        assert_eq!(
            fs::read_to_string(pet_persona_path(&dir)).unwrap(),
            "旧 Pet 人格"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// CMD-078：保存 / 激活 / 编辑都会把当前生效人格同步回 `.md`，并按 8000 字截断。
    #[test]
    fn personas_save_and_activate_sync_compiled_text() {
        let dir = temp_dir("personas-save");
        let value: Value = serde_json::from_str(&personas_json(&dir)).unwrap();
        let mut personas = value["personas"].as_array().unwrap().clone();
        personas.push(json!({
            "id": "custom-ai",
            "name": "自定义",
            "scope": "ai",
            "role": "R",
            "prompt": "P".repeat(MAX_PERSONA_CHARS + 500),
            "thinkingEffort": "high",
        }));
        let saved = save_personas(
            &dir,
            &json!({ "personas": personas, "activeAiId": "custom-ai" }),
        )
        .expect("save");
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["activeAiId"], "custom-ai");
        let compiled = fs::read_to_string(persona_path(&dir)).unwrap();
        assert_eq!(compiled.chars().count(), MAX_PERSONA_CHARS, "同步时截断");
        assert!(compiled.starts_with("R\n\nP"));
        assert!(!persona_text(&dir).contains('\0'));

        // 切回内置预设：persona.md 跟着换。
        activate_persona(&dir, &json!({"scope": "ai", "id": "default-assistant"}))
            .expect("activate");
        assert!(persona_text(&dir).contains("通用 AI 助手"));

        // 作用域不符 / 未知 id 必须拒绝，不能悄悄改成别的人格。
        assert!(
            activate_persona(&dir, &json!({"scope": "pet", "id": "code-engineer"}))
                .is_err(),
            "AI 专属人格不能激活成 Pet"
        );
        assert!(activate_persona(&dir, &json!({"scope": "ai", "id": "missing"})).is_err());
        assert!(save_personas(&dir, &json!({"personas": []})).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
