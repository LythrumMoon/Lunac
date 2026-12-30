//! Pet-slot persona injection (persona id, memory, prompt prefix).

use super::*;

/// `routes/agent/pet_compact.rs` 收口进模块树：桌宠专属 24k 折叠与
/// `[近期剧情摘要]` 提取都在那里（此前文件存在但没被任何模块声明，等于悬空死代码）。
#[path = "pet_compact.rs"]
mod pet_compact;

/// Track 2.1：桌宠行动与交互协议（只在 `slot == "pet"` 生效）。
///
/// 1. 先行动再互动 —— 明确请求表情包 / 看屏 / 查资料 / 发文件时第一步就调工具，
///    严禁空手拒绝或纯文字反问拖延；
/// 2. 区分文字符号与图片贴纸 —— 禁文字 Emoji，但允许并鼓励 `StickerSearch`
///    发图片贴纸 `![alt](url)`；
/// 3. Galgame 分支选择 —— 真正需要用户 2–4 选一拍板时调 `AskUserQuestion` 弹
///    `#galBranchBar`（纯情绪反问 / 调情不弹）。
pub(super) const PET_ACTION_PROTOCOL: &str = "\
[桌宠行动与交互协议 —— 本会话持续生效]
1. 先行动再互动：用户明确请求表情包、看屏、查资料、发文件时，第一步必须直接调用对应工具（例如调用 StickerSearch 并用 ![alt](url) 把贴纸发到独立浮泡 #stickerPop），严禁空手拒绝或只用纯文字反问拖延；可以在完成动作的同时用人格口吻逗弄对方。
2. 区分文字符号与图片贴纸：严禁在文字里使用 Emoji 符号，但允许并鼓励通过 StickerSearch 发送图片贴纸 ![alt](url)。
3. Galgame 分支选择：真正需要用户在 2–4 个选项里拍板时（如挑选风格、决定下一步），调用 AskUserQuestion 弹出 #galBranchBar；纯情绪反问 / 调情不要弹。";

/// Track 2.1 的协议文本（函数出口，便于调用方拼装与单测断言）。
pub(super) fn pet_action_protocol() -> &'static str {
    PET_ACTION_PROTOCOL
}

/// 桌宠槽位当前激活的人格 ID，按可信度依次取：
/// 1. 请求体显式带上的 `personaId` / `persona_id`（前端 `galPersonaId()`）；
/// 2. `state/pet/pet-state.json` 的 `persona.activePetPersonaId`；
/// 3. `config/ai/personas.json` 的 `activePetId`。
pub(super) fn pet_active_persona_id(root: &Path, value: &Value) -> String {
    if let Some(id) = value
        .get("personaId")
        .or_else(|| value.get("persona_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return id.to_string();
    }
    let state = read_json_file(&lunac_core::paths::pet_state_path(root));
    if let Some(id) = state
        .get("persona")
        .and_then(|persona| persona.get("activePetPersonaId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return id.to_string();
    }
    let store: Value = serde_json::from_str(&lunac_core::chat_settings::personas_json(root))
        .unwrap_or(Value::Null);
    store
        .get("activePetId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// 读该人格专属的长期记忆文件 `state/pet-memory/<id>.md`。
///
/// 文件名口径与 `routes::pet_v4` 的落盘规则保持一致（只留 ASCII 字母数字 / `-` / `_`，
/// 最多 48 字符）—— 控制台写进去的那份记忆，这里读得到，也不会被 id 里的斜杠带出目录。
/// 正文去首尾空白后按**字符**截断在 1800 以内（按字节截会切坏中文）；空文件返回 `None`。
pub(super) fn pet_persona_memory(root: &Path, persona_id: &str) -> Option<String> {
    let safe: String = persona_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if safe.is_empty() {
        return None;
    }
    let path = root
        .join("state")
        .join("pet-memory")
        .join(format!("{safe}.md"));
    let raw = std::fs::read_to_string(path).ok()?;
    let text: String = raw.trim().chars().take(1800).collect();
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 桌宠当前人格的两段素材：Layer 0 人格设定 + Layer 1 长期记忆正文。
struct PetPersonaParts {
    setting: String,
    memory: Option<String>,
}

/// 解析桌宠当前人格：优先 `config/pet/personas.json`，未命中回退 `config/ai/personas.json`
/// （`scope == pet / both`）；顺带读该人格的长期记忆 `state/pet-memory/<id>.md`。
///
/// `pet_persona_prefix`（人格 + 记忆合一）与 `pet_system_prompt`（分层挂载）共用这一个
/// 解析出口 —— 人格来源 / 记忆开关只有一份真相源。
fn pet_persona_parts(root: &Path, value: &Value) -> Option<PetPersonaParts> {
    let text_of = |item: &Value, key: &str| -> String {
        item.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let desired = pet_active_persona_id(root, value);
    // 1) 优先：桌宠独立人格库 `config/pet/personas.json`。不需要 `scope == "pet"`
    //    过滤 —— 整个文件都是桌宠人格（`fox-mother-queen` 这类自定义人格只存在这里，
    //    `config/ai/personas.json` 里根本没有）。
    let pet_store = read_json_file(&root.join("config").join("pet").join("personas.json"));
    let persona: Value = pet_store
        .get("personas")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| !desired.is_empty() && text_of(item, "id") == desired)
                .cloned()
        })
        .or_else(|| {
            // 2) 回退：旧的 `config/ai/personas.json`（`scope == pet / both`）。
            let raw = lunac_core::chat_settings::personas_json(root);
            let store: Value = serde_json::from_str(&raw).ok()?;
            let items = store.get("personas").and_then(Value::as_array)?;
            let is_pet = |item: &Value| -> bool {
                let scope = text_of(item, "scope");
                scope == "pet" || scope == "both"
            };
            let stored = store
                .get("activePetId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            // 请求里带来的 id 可能已过期（人格被删 / 改名）⇒ 退回人格库记着的激活 id，
            // 再退到最后一条桌宠作用域人格，避免「切了人格但注入的还是旧设定」。
            let found = [desired.as_str(), stored.as_str()]
                .into_iter()
                .filter(|id| !id.is_empty())
                .find_map(|id| {
                    items
                        .iter()
                        .find(|item| is_pet(item) && text_of(item, "id") == id)
                })
                .or_else(|| items.iter().find(|item| is_pet(item)))
                .cloned();
            found
        })?;

    let mut lines: Vec<String> = Vec::new();
    let prompt = text_of(&persona, "prompt");
    if !prompt.is_empty() {
        let name = {
            let name = text_of(&persona, "name");
            if name.is_empty() {
                text_of(&persona, "id")
            } else {
                name
            }
        };
        let address = text_of(&persona, "address");
        let reply_length = text_of(&persona, "replyLength");
        let role = text_of(&persona, "role");
        lines.push("[桌宠对话人格设定 —— 本会话持续生效]".to_string());
        if !name.is_empty() {
            lines.push(format!("人格名称：{name}"));
        }
        if !address.is_empty() {
            lines.push(format!("称呼用户：{address}"));
        }
        if !reply_length.is_empty() {
            lines.push(format!("回复篇幅：{reply_length}"));
        }
        if !role.is_empty() {
            lines.push(role);
        }
        lines.push(prompt);
    }

    // Slice H1a：该人格专属长期记忆。`memoryEnabled` 缺省为 true —— 只有显式 false 才跳过。
    let mut memory: Option<String> = None;
    let memory_enabled = persona
        .get("memoryEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if memory_enabled {
        let memory_id = {
            let id = text_of(&persona, "id");
            if id.is_empty() {
                desired.clone()
            } else {
                id
            }
        };
        if let Some(loaded) = pet_persona_memory(root, &memory_id) {
            memory = Some(loaded);
        }
    }

    if lines.is_empty() && memory.is_none() {
        None
    } else {
        Some(PetPersonaParts {
            setting: lines.join("\n"),
            memory,
        })
    }
}

/// Slice S3：把桌宠当前人格的设定 + 长期记忆拼成一段轻量指令前缀。
///
/// 只给 `slot == "pet"` 用 —— 主聊天槽位的 system prompt / 人格库一个字节都不动，
/// 这样在桌宠控制台切换人格（如切到「绯华（狐仙母亲）」）后，下一句立刻按新人格口吻回复。
/// 返回 `None` 表示既无设定也无记忆可注入（调用方按原样发送）。
///
/// Track 3.2：每轮 `user` 消息已不再重复粘贴这份前缀 —— 它改由
/// [`pet_system_prompt`] 挂在会话级稳定上下文块里，仅在会话开始 / 人格或模型切换时
/// 注入一次；本函数保留给旧调用方与单测做兼容出口。
#[allow(dead_code)] // 兼容旧调用方的合一出口；会话级注入改走 `pet_system_prompt`。
pub(super) fn pet_persona_prefix(root: &Path, value: &Value) -> Option<String> {
    let parts = pet_persona_parts(root, value)?;
    let mut lines: Vec<String> = Vec::new();
    if !parts.setting.is_empty() {
        lines.push(parts.setting);
    }
    if let Some(memory) = parts.memory {
        lines.push(format!("[该人格专属长期记忆]\n{memory}"));
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// 把一个名字去重后塞进清单（超上限即止）。
pub(super) fn push_pet_name_text(target: &mut Vec<String>, raw: &str, cap: usize) {
    if target.len() >= cap {
        return;
    }
    let name = raw.trim();
    if name.is_empty() || target.iter().any(|existing| existing == name) {
        return;
    }
    target.push(name.to_string());
}

/// 从 `motions` / `hotkeys` / `params` 的条目里按字段优先级抠名字。
pub(super) fn push_pet_name(target: &mut Vec<String>, item: &Value, keys: &[&str], cap: usize) {
    match item {
        Value::String(text) => push_pet_name_text(target, text, cap),
        Value::Object(map) => {
            let raw = keys
                .iter()
                .find_map(|key| map.get(*key).and_then(Value::as_str))
                .unwrap_or("");
            push_pet_name_text(target, raw, cap);
        }
        _ => {}
    }
}

/// 参数名排序：优先含表情关键词（`Smile` / `Eye` / `Mouth` / `Blush` /
/// `Angry` / `Sad` / `Brow` / `Angle`）的，其余保持原顺序；取前 `limit` 个。
pub(super) fn pick_pet_params(raw: &[String], limit: usize) -> Vec<String> {
    const KEYWORDS: [&str; 8] = [
        "smile", "eye", "mouth", "blush", "angry", "sad", "brow", "angle",
    ];
    let mut scored: Vec<(u8, usize, &String)> = raw
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let lower = name.to_ascii_lowercase();
            let hit = KEYWORDS.iter().any(|keyword| lower.contains(keyword));
            (if hit { 0 } else { 1 }, index, name)
        })
        .collect();
    scored.sort_by_key(|(rank, index, _)| (*rank, *index));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, name)| name.clone())
        .collect()
}

/// `pet` 槽位的「Live2D 同步表演协议」：告诉模型当前模型真实可用的动作 /
/// 热键 / 表情参数名，让它按情绪在句末附带 0–2 个表演标签（前端执行并隐藏）。
///
/// 名字来源：`lunac_core::pet::load_config(root)` 指向的当前模型目录（动作文件 /
/// 动作链 / 热键表 / 参数表）以及 `state/pet/pet-state.json` 的
/// `motions` / `hotkeys` / `params`。只在 `slot == "pet"` 注入，普通 AI 槽位
/// 一个字节都不动；当前模型一个可用名字都没有时只给通用表情参数提示。
pub(super) fn pet_live2d_protocol(root: &Path) -> String {
    const MAX_MOTIONS: usize = 12;
    const MAX_HOTKEYS: usize = 12;
    const MAX_PARAMS: usize = 10;

    let cfg = lunac_core::pet::load_config(root);
    let state = read_json_file(&lunac_core::paths::pet_state_path(root));

    let mut motions: Vec<String> = Vec::new();
    let mut hotkeys: Vec<String> = Vec::new();
    let mut raw_params: Vec<String> = Vec::new();
    let name_keys: &[&str] = &["name", "id"];

    // 1) `state/pet/pet-state.json` 里现成的 motions / hotkeys / params。
    for item in state
        .get("motions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        push_pet_name(&mut motions, item, name_keys, MAX_MOTIONS);
    }
    for item in state
        .get("hotkeys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        push_pet_name(&mut hotkeys, item, name_keys, MAX_HOTKEYS);
    }
    for item in state
        .get("params")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        push_pet_name(&mut raw_params, item, &["id", "name"], 64);
    }

    // 2) 当前模型（`load_config(root).model` 所在目录）的真实动作 / 热键 / 参数。
    let model = cfg.model.trim();
    if !model.is_empty() {
        if let Ok(dir) = lunac_core::pet::pet_model_dir_from_path(model) {
            if let Ok(files) = lunac_core::pet::list_motion_files(&dir.to_string_lossy()) {
                for file in files {
                    push_pet_name_text(&mut motions, &file.name, MAX_MOTIONS);
                }
            }
            for item in lunac_core::pet::read_chains(&dir) {
                push_pet_name(&mut motions, &item, name_keys, MAX_MOTIONS);
            }
            for item in lunac_core::pet::read_hotkeys(&dir) {
                push_pet_name(&mut hotkeys, &item, name_keys, MAX_HOTKEYS);
            }
            for item in lunac_core::pet::read_model_params(&dir) {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    push_pet_name_text(&mut raw_params, id, 64);
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(model) {
            let info = lunac_core::pet::model_info_from_text(&text);
            for name in info.motion_groups {
                push_pet_name_text(&mut motions, &name, MAX_MOTIONS);
            }
        }
    }
    let params = pick_pet_params(&raw_params, MAX_PARAMS);

    let mut lines: Vec<String> = Vec::new();
    lines.push("[Live2D 同步表演协议 —— 本会话持续生效]".to_string());
    lines.push(
        "回复或主动搭话时，可依当下情绪自然在句末附带 0-2 个表演标签；标签会被前端自动执行并隐藏，不要在正文里解释标签本身。"
            .to_string(),
    );
    let mut has_any = false;
    if !motions.is_empty() {
        lines.push(format!(
            "- [motion:动作名] 播放动作；当前可用：{}",
            motions.join("、")
        ));
        has_any = true;
    }
    if !hotkeys.is_empty() {
        lines.push(format!(
            "- [hotkey:热键名] 触发热键；当前可用：{}",
            hotkeys.join("、")
        ));
        has_any = true;
    }
    if !params.is_empty() {
        lines.push(format!(
            "- [param:参数名=数值] 设置表情参数（0.0-1.0）；当前可用：{}",
            params.join("、")
        ));
        has_any = true;
    }
    if has_any {
        lines.push("只使用上面列出的名称，不要编造不存在的动作 / 热键 / 参数。".to_string());
    } else {
        lines.push(
            "- [param:参数名=数值] 设置表情参数（0.0-1.0）；常用参数如 ParamMouthForm（微笑）、ParamEyeLOpen / ParamEyeROpen（睁闭眼）、ParamAngleX / ParamAngleY（头部朝向）、ParamCheek（脸红）、ParamBrowLY（眉毛）。"
                .to_string(),
        );
        lines.push("只使用模型真实存在的参数名，不要编造。".to_string());
    }
    lines.join("\n")
}

/// Track 3.2 · Layer 1：桌宠会话级稳定上下文里挂载的 `[近期剧情摘要]`（≤ 400 字）。
///
/// 请求体里带历史（`messages` / `history` / `petHistory`）时，用 `pet_compact`
/// 的折叠 / 摘要出口提取最新一份；没带历史则返回 `None`（不凭空编造剧情）。
fn pet_plot_summary(_root: &Path, value: &Value) -> Option<String> {
    let history = value
        .get("messages")
        .or_else(|| value.get("history"))
        .or_else(|| value.get("petHistory"))
        .and_then(Value::as_array)?;
    pet_compact::pet_plot_summary_block(agent::SLOT_PET, history)
}

/// Track 3.2 · Layer 0 + Layer 1：桌宠会话级稳定上下文块。
///
/// 结构（自上而下）：
///   · Layer 0：人格设定 → 桌宠行动与交互协议（Track 2.1）→ Live2D 同步表演协议；
///   · Layer 1：`[该人格专属长期记忆]`（`state/pet-memory/<id>.md`，≤ 1800 字）
///     → `[近期剧情摘要]`（≤ 400 字，来自压缩产出）。
///
/// 只在会话开始（或人格 / 模型 / 会话切换）时随首轮 `user` 注入一次，之后由
/// core-agent 进程内的 history 前缀继续携带 —— 每轮 `user` 气泡只保留真实输入，
/// 不再重复粘贴整份人格与协议，KV Cache 的固定前缀得以保住。
pub(super) fn pet_system_prompt(root: &Path, value: &Value) -> String {
    let mut sections: Vec<String> = Vec::new();
    sections.push(
        "[桌宠会话级系统上下文 —— 整段会话持续生效，后续轮次不再重复]\n\
         以下各层只在本轮粘贴一次；后续每轮只发真实对话内容。"
            .to_string(),
    );
    let parts = pet_persona_parts(root, value);
    // Layer 0：人格设定（长期记忆单独落到 Layer 1，清晰分层）。
    if let Some(parts) = parts.as_ref() {
        if !parts.setting.is_empty() {
            sections.push(parts.setting.clone());
        }
    }
    sections.push(pet_action_protocol().to_string());
    sections.push(pet_live2d_protocol(root));
    // Layer 1：长期记忆 + 近期剧情摘要。
    if let Some(parts) = parts.as_ref() {
        if let Some(memory) = parts.memory.as_ref() {
            sections.push(format!("[该人格专属长期记忆]\n{memory}"));
        }
    }
    if let Some(plot) = pet_plot_summary(root, value) {
        sections.push(plot);
    }
    sections.join("\n\n")
}

/// 已注入过的会话级稳定块的键（slot → key）。key 变了（人格 / 模型 / 工具档 /
/// 会话切换）或子进程重启时重新注入一次。
static PET_SESSION_CONTEXT_KEYS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn pet_session_context_keys() -> &'static Mutex<HashMap<String, String>> {
    PET_SESSION_CONTEXT_KEYS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 清掉某槽位的会话块注入记录：`pet` 启动 / 停止 / 抢占后调用，下一轮重新注入。
pub(super) fn reset_pet_session_context(slot: &str) {
    if let Ok(mut guard) = pet_session_context_keys().lock() {
        guard.remove(slot);
    }
}

/// 会话级稳定块的刷新判据：会话 + 人格 + 模型 + 工具档位四要素的指纹。
fn pet_session_context_key(root: &Path, value: &Value) -> String {
    let persona = pet_active_persona_id(root, value);
    let session = request_session_id(value).unwrap_or_default();
    let profile = request_tool_profile(value).unwrap_or_default();
    let model = value
        .get("model")
        .or_else(|| value.get("modelId"))
        .or_else(|| value.get("model_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| lunac_core::pet::load_config(root).model);
    format!("{session}|{persona}|{model}|{profile}")
}

/// 本槽位这次请求是否要带上会话级稳定块（带则记下新指纹）。
fn take_pet_session_context_turn(root: &Path, slot: &str, value: &Value) -> bool {
    let key = pet_session_context_key(root, value);
    let Ok(mut guard) = pet_session_context_keys().lock() else {
        return true;
    };
    if guard.get(slot).map(String::as_str) == Some(key.as_str()) {
        return false;
    }
    guard.insert(slot.to_string(), key);
    true
}

/// Track 3.2 · Layer 2：主动看屏 / 触摸触发轮的瞬时前缀标记。
///
/// 前端已带 `<pet_context>` / `<pet_event>` / `[PET_EVENT]` 时原样保留；只带
/// `source` / `internal` 字段而没带标记时补上 `[桌宠主动看屏]` / `[桌宠触摸]`，
/// 便于 `core-agent` 的 `LUNAC_PET_SLOT=1` 专属压缩器识别「只保留最近 1–2 轮」。
pub(super) fn pet_transient_marker(value: &Value, prompt: &str) -> Option<&'static str> {
    let trimmed = prompt.trim_start();
    if trimmed.contains("<pet_context>")
        || trimmed.contains("<pet_event>")
        || trimmed.contains("[PET_EVENT]")
        || trimmed.starts_with("[桌宠主动看屏]")
        || trimmed.starts_with("[桌宠触摸]")
    {
        return None;
    }
    match super::pet_bootstrap::classify_pet_turn_source(value, prompt) {
        "proactive" => Some("[桌宠主动看屏]"),
        "touch" => Some("[桌宠触摸]"),
        _ => None,
    }
}

/// 桌宠槽位每轮的「人格口吻范例」轻量召回块（纯文本语料库 Top 3–5）。
///
/// 精简骨架 System Prompt 只管住开场；多轮之后云端模型（如 DeepSeek）很容易口吻
/// 跑偏。这里每轮按用户真实输入做一次微秒级纯 CPU 召回，只附 3–5 句原口吻范例
/// （≈150–250 字，不占大窗口），明确标注「仅参考语气节奏，禁止照抄原句」。
/// 语料库为空时返回 `None`（本轮不附任何东西）。
fn pet_persona_corpus_block(root: &Path, value: &Value, query: &str) -> Option<String> {
    let persona_id = pet_active_persona_id(root, value);
    if persona_id.trim().is_empty() {
        return None;
    }
    let lines = crate::routes::pet::corpus_routes::recall_persona_corpus(root, &persona_id, query, 4);
    if lines.is_empty() {
        return None;
    }
    let mut block = String::from("[当前人格口吻范例（仅参考语气节奏，禁止照抄原句）]");
    for line in lines {
        block.push_str("\n- ");
        block.push_str(&line);
    }
    Some(block)
}

/// Build the `{"type":"user"}` line for a plain prompt request, applying the
/// desktop pet's thinking-effort cap when the request is a pet chat turn.
///
/// Batch 21: the pet chat window POSTs `/api/agent/pet/resume`, which lands here
/// as `slot == "pet"`. The cap comes from `petThinkingEffort` in the pet config
/// and is carried as the per-turn `thinking` field core-agent already honours
/// (`thinking_override_from`) — so the **main chat's model config is untouched**:
/// the override is purely per-turn and scoped to this slot.
///
/// Track 3.2：桌宠槽的每轮 `user` 只保留真实输入（+ 主动看屏 / 触摸的瞬时标记）；
/// 人格、行动协议、Live2D 协议、长期记忆与剧情摘要已改由 [`pet_system_prompt`]
/// 在会话开始 / 人格或模型切换时注入一次，不再每轮重复粘贴。
pub(super) fn pet_scoped_user_line(root: &Path, slot: &str, value: &Value, prompt: String) -> String {
    // Slice S3：桌宠槽位的人格 / 协议 / 记忆改为会话级注入，主聊天槽位保持原样。
    let prompt = if slot == agent::SLOT_PET {
        // 口吻召回的 query 只用这一轮的真实输入（不含瞬时标记 / 会话块）。
        let raw_prompt = prompt.clone();
        let mut content = prompt;
        // Layer 2：主动看屏 / 触摸的瞬时前缀标记（必须在最前面）。
        if let Some(marker) = pet_transient_marker(value, &content) {
            content = format!("{marker}\n{content}");
        }
        if take_pet_session_context_turn(root, slot, value) {
            let block = pet_system_prompt(root, value);
            content = format!("{block}\n\n{content}");
        }
        // 每轮都附一小块人格口吻范例（语料库为空 / 没命中任何语料就不附）。
        if let Some(block) = pet_persona_corpus_block(root, value, &raw_prompt) {
            content = format!("{block}\n\n{content}");
        }
        content
    } else {
        prompt
    };
    let mut line = json!({
        "type": "user",
        "message": { "role": "user", "content": prompt },
    });
    if slot == agent::SLOT_PET {
        let effort = if let Some(explicit) = value
            .get("thinkingEffort")
            .or_else(|| value.get("thinking"))
            .and_then(Value::as_str)
        {
            // 调用方显式给了就按它（仍然只认桌宠那三档）。
            lunac_core::pet::normalize_pet_thinking_effort(explicit)
        } else {
            lunac_core::pet::normalize_pet_thinking_effort(
                &lunac_core::pet::load_config(root).pet_thinking_effort,
            )
        };
        if let Some(map) = line.as_object_mut() {
            map.insert("thinking".to_string(), json!(effort));
        }
    }
    line.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-daemon-pet-{tag}-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    fn write_persona(root: &Path, id: &str, prompt: &str) {
        let dir = root.join("config").join("pet");
        std::fs::create_dir_all(&dir).expect("persona dir");
        let body = json!({
            "personas": [{ "id": id, "name": "测试人格", "prompt": prompt, "memoryEnabled": true }],
            "activePetId": id,
        });
        std::fs::write(dir.join("personas.json"), body.to_string()).expect("write personas");
    }

    #[test]
    fn action_protocol_carries_the_three_track_2_1_rules() {
        let text = pet_action_protocol();
        assert!(text.contains("先行动再互动"));
        assert!(text.contains("StickerSearch"));
        assert!(text.contains("![alt](url)"));
        assert!(text.contains("#stickerPop"));
        assert!(text.contains("AskUserQuestion"));
        assert!(text.contains("#galBranchBar"));
        assert!(text.contains("Emoji"));
    }

    #[test]
    fn session_block_is_injected_once_and_per_turn_user_only_keeps_real_input() {
        let root = temp_root("session-block");
        write_persona(&root, "fox", "你是狐仙母亲。");
        let mem_dir = root.join("state").join("pet-memory");
        std::fs::create_dir_all(&mem_dir).expect("memory dir");
        std::fs::write(mem_dir.join("fox.md"), "用户怕冷。").expect("write memory");
        let slot = agent::SLOT_PET;
        reset_pet_session_context(slot);
        let value = json!({ "personaId": "fox", "sessionId": "sess-1", "model": "m1" });
        let first = pet_scoped_user_line(&root, slot, &value, "在吗".to_string());
        let first_line: Value = serde_json::from_str(&first).expect("line JSON");
        let first_text = first_line["message"]["content"].as_str().expect("content");
        assert!(first_text.contains("你是狐仙母亲"), "{first_text}");
        assert!(first_text.contains("[桌宠行动与交互协议"), "{first_text}");
        assert!(first_text.contains("Live2D 同步表演协议"), "{first_text}");
        assert!(
            first_text.contains("[该人格专属长期记忆]\n用户怕冷。"),
            "{first_text}"
        );
        assert!(first_text.ends_with("\n\n在吗"), "{first_text}");

        // 第二轮（同会话 / 同人格 / 同模型）：只剩真实输入。
        let second = pet_scoped_user_line(&root, slot, &value, "今天好累".to_string());
        let second_line: Value = serde_json::from_str(&second).expect("line JSON");
        assert_eq!(
            second_line["message"]["content"].as_str(),
            Some("今天好累")
        );

        // 换人格 / 换模型 ⇒ 刷新会话块。
        let switched = json!({ "personaId": "other", "sessionId": "sess-1", "model": "m2" });
        let third = pet_scoped_user_line(&root, slot, &switched, "换人了吗".to_string());
        let third_line: Value = serde_json::from_str(&third).expect("line JSON");
        assert!(third_line["message"]["content"]
            .as_str()
            .unwrap_or("")
            .contains("桌宠会话级系统上下文"));
        reset_pet_session_context(slot);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 端到端闭环：`persona-corpus/import` 写盘 → 每轮 `slot == "pet"` 的
    /// `pet_scoped_user_line` 都附上极简口吻范例块；主聊天槽位绝不注入。
    #[test]
    fn persona_corpus_examples_ride_along_every_pet_turn() {
        let root = temp_root("corpus-block");
        write_persona(&root, "fox", "你是狐仙母亲。");
        let slot = agent::SLOT_PET;
        reset_pet_session_context(slot);

        let body = json!({
            "personaId": "fox",
            "content": "{\"scene\":\"screen_code\",\"trigger\":\"写代码遇到报错\",\"utterance\":\"又红了？先深呼吸。\",\"tags\":[\"看屏\",\"代码\"]}\n{\"scene\":\"screen_chat\",\"trigger\":\"闲聊\",\"utterance\":\"今天天气不错呢。\"}\n{\"scene\":\"screen_rest\",\"trigger\":\"久坐提醒\",\"utterance\":\"起来走两步吧。\"}\n",
        })
        .to_string();
        let response = crate::routes::pet::dispatch(
            &root,
            "POST",
            "persona-corpus/import",
            "/api/pet/persona-corpus/import",
            body.as_bytes(),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);

        let value = json!({ "personaId": "fox", "sessionId": "sess-1", "model": "m1" });
        let first = pet_scoped_user_line(&root, slot, &value, "我写代码又遇到报错了".to_string());
        let first_line: Value = serde_json::from_str(&first).expect("line JSON");
        let first_text = first_line["message"]["content"].as_str().expect("content");
        assert!(
            first_text.contains("[当前人格口吻范例（仅参考语气节奏，禁止照抄原句）]"),
            "{first_text}"
        );
        assert!(first_text.contains("- 又红了？先深呼吸。"), "{first_text}");
        assert!(first_text.ends_with("\n\n我写代码又遇到报错了"), "{first_text}");

        // 第二轮没有会话块，但口吻范例照旧附在真实输入之前。
        let second = pet_scoped_user_line(&root, slot, &value, "写代码报错了好烦".to_string());
        let second_line: Value = serde_json::from_str(&second).expect("line JSON");
        let second_text = second_line["message"]["content"].as_str().expect("content");
        assert!(second_text.starts_with("[当前人格口吻范例"), "{second_text}");
        assert!(second_text.contains("- 又红了？先深呼吸。"), "{second_text}");
        assert!(second_text.ends_with("\n\n写代码报错了好烦"), "{second_text}");

        // 主聊天槽位保持原样。
        let main = pet_scoped_user_line(&root, "main", &value, "在吗".to_string());
        assert!(!main.contains("口吻范例"), "{main}");

        reset_pet_session_context(slot);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn transient_markers_are_prefixed_only_when_missing() {
        let proactive = json!({ "source": "proactive" });
        assert_eq!(
            pet_transient_marker(&proactive, "看看屏幕"),
            Some("[桌宠主动看屏]")
        );
        assert_eq!(
            pet_transient_marker(&json!({}), "<pet_context>\nwindow: x\n</pet_context>"),
            None
        );
        let touch = json!({ "source": "touch" });
        assert_eq!(pet_transient_marker(&touch, "摸摸头"), Some("[桌宠触摸]"));
        assert_eq!(
            pet_transient_marker(&json!({}), "[PET_EVENT]{\"kind\":\"tap\"}"),
            None
        );
        assert_eq!(
            pet_transient_marker(&json!({ "source": "manual" }), "在吗"),
            None
        );
    }
}
