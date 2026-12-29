//! Pet-slot persona injection (persona id, memory, prompt prefix).

use super::*;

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

/// Slice S3：把桌宠当前人格的设定拼成一段轻量指令前缀。
///
/// 只给 `slot == "pet"` 用 —— 主聊天槽位的 system prompt / 人格库一个字节都不动，
/// 这样在桌宠控制台切换人格（如切到「绯华（狐仙母亲）」）后，下一句立刻按新人格口吻回复。
///
/// Slice H1a：人格来源优先是桌宠独立人格库 `config/pet/personas.json`（整份文件都是
/// 桌宠人格，自定义人格只存在这里），未命中才回退旧的 `config/ai/personas.json`；
/// 命中的人格还会带上它自己的长期记忆 `state/pet-memory/<id>.md`。
/// 返回 `None` 表示既无设定也无记忆可注入（调用方按原样发送）。
pub(super) fn pet_persona_prefix(root: &Path, value: &Value) -> Option<String> {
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
        lines.push("[桌宠对话人格设定 —— 仅本次桌宠回复生效]".to_string());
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
        if let Some(memory) = pet_persona_memory(root, &memory_id) {
            lines.push(format!("[该人格专属长期记忆]\n{memory}"));
        }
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
    lines.push("[Live2D 同步表演协议 —— 仅本次桌宠回复生效]".to_string());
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

/// Build the `{"type":"user"}` line for a plain prompt request, applying the
/// desktop pet's thinking-effort cap when the request is a pet chat turn.
///
/// Batch 21: the pet chat window POSTs `/api/agent/pet/resume`, which lands here
/// as `slot == "pet"`. The cap comes from `petThinkingEffort` in the pet config
/// and is carried as the per-turn `thinking` field core-agent already honours
/// (`thinking_override_from`) — so the **main chat's model config is untouched**:
/// the override is purely per-turn and scoped to this slot.
pub(super) fn pet_scoped_user_line(root: &Path, slot: &str, value: &Value, prompt: String) -> String {
    // Slice S3：桌宠槽位先注入当前人格设定前缀，主聊天槽位保持原样。
    let prompt = if slot == agent::SLOT_PET {
        let mut parts: Vec<String> = Vec::new();
        if let Some(prefix) = pet_persona_prefix(root, value) {
            parts.push(prefix);
        }
        // Slice A：桌宠槽位末尾追加 Live2D 同步表演协议（动作 / 热键 / 参数标签）。
        parts.push(pet_live2d_protocol(root));
        format!("{}\n\n{prompt}", parts.join("\n\n"))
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
