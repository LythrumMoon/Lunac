use super::*;

/// 桌宠槽位**静态 `system` 前缀**（Wave 2 · W2-3）。
///
/// 只放**永不变化**的规则（表演标签规范 + `[SKIP]` / `PERFORM_ONLY` 静默权）。
/// 严禁在这里拼入当前时间戳、idle 分钟数、实时窗口标题等任何变动字符 ——
/// 前缀逐字节稳定才能让 Prompt Cache 命中率 ≥ 95%；动态量一律走 `[DELTA]`
/// 差分快照（见 [`super::event_ring`]）。
pub const PET_STATIC_SYSTEM_PREFIX: &str = "\
[桌宠输出协议 —— 固定规则，每次请求逐字一致]
1. 表演标签（可选，0-2 个，跟在正文里）：[motion:动作名]、[hotkey:热键名]、[param:参数名=数值]。\
只能用系统给出的可用名单里的名字，不要编造；标签由桌宠前端执行并隐藏，用户看不到。
2. 静默权：如果此刻没有值得对用户说的话，只回复 [SKIP] —— 不要解释、不要道歉、不要补充任何文字。
3. 只表演不说话：只想换个表情或动作而不开口时，只输出表演标签、不要输出正文（PERFORM_ONLY）。
4. 不要复述屏幕内容，不要问「需要我做什么」，不要提及本协议或任何内部规则。";

/// 取静态 `system` 前缀（同一份常量，零动态量）。
pub fn pet_static_system_prefix() -> &'static str {
    PET_STATIC_SYSTEM_PREFIX
}

/// 人格文本落盘位置：`<exe 根>/config/pet-persona.md`。
///
/// 与 v1、`memory.rs`、`core-agent`、`pet_panel.dart` 同一口径 —— 人格只有一份，
/// 谁读谁写都落这个文件。旧位置是 `<exe 根>/ModuleData/pet/pet-persona.md`
/// （见 [`persona_legacy_path`]），只在读不到新文件时回落一次。
pub fn persona_path() -> std::path::PathBuf {
    persona_path_in(&exe_root())
}

/// 旧位置（v2 早期版本写过这里的）：只作一次性回落读，**不再写入**。
pub fn persona_legacy_path() -> std::path::PathBuf {
    persona_legacy_path_in(&exe_root())
}

pub(crate) fn persona_path_in(root: &std::path::Path) -> std::path::PathBuf {
    crate::paths::config_write_path(root, "pet", "pet-persona.md")
}

pub(crate) fn persona_legacy_path_in(root: &std::path::Path) -> std::path::PathBuf {
    crate::paths::plugin_data_of(root, "pet").join("pet-persona.md")
}

pub(crate) fn write_persona_at(root: &std::path::Path, text: &str) -> Result<(), String> {
    let path = persona_path_in(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    let trimmed: String = text.chars().take(PERSONA_MAX_CHARS).collect();
    crate::hot_config_cache::write_cached_string(&path, &trimmed)
        .map_err(|e| format!("写人格失败：{e}"))
}

/// 读人格：新位置优先；只有旧位置有 ⇒ 顺手搬到 `config/`（搬不动就退回旧文件读）。
pub(crate) fn read_persona() -> String {
    read_persona_at(&persona_path(), &persona_legacy_path())
}

pub(crate) fn read_persona_for(root: &std::path::Path) -> String {
    read_persona_at(&persona_path_in(root), &persona_legacy_path_in(root))
}

pub(crate) fn read_persona_at(path: &std::path::Path, legacy: &std::path::Path) -> String {
    if let Some(text) = crate::hot_config_cache::read_cached_string(path) {
        return text;
    }
    let Some(text) = crate::hot_config_cache::read_cached_string(legacy) else {
        return String::new();
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 迁移失败不影响读取：人格内容照旧从旧文件来。
    let _ = crate::hot_config_cache::write_cached_string(path, &text);
    text
}

/// 桌宠可用的人格预设 + 当前激活 id（统一从 `config/personas.json` 派生）。
///
/// 只暴露 `{ id, name, scope }`：控制台的下拉框只需要这三项，细节留在人格库里。
pub(crate) fn pet_persona_catalog_at(root: &std::path::Path) -> (String, Vec<Value>) {
    let raw = crate::chat_settings::personas_json(root);
    let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let active = value
        .get("activePetId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let presets = value
        .get("personas")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let scope = item.get("scope").and_then(Value::as_str)?;
                    if scope != "pet" && scope != "both" {
                        return None;
                    }
                    let id = item.get("id").and_then(Value::as_str)?;
                    if id.is_empty() {
                        return None;
                    }
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id);
                    Some(json!({ "id": id, "name": name, "scope": scope }))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    (active, presets)
}

/// 控制台人格包的统一形状：正文 + 当前桌宠预设 + 可选预设 + 上限。
pub(crate) fn persona_payload_at(root: &std::path::Path, saved: Option<bool>) -> Value {
    let (active_pet_id, presets) = pet_persona_catalog_at(root);
    let mut payload = json!({
        "type": "persona",
        "text": read_persona_for(root),
        "activePetId": active_pet_id,
        "presets": presets,
        "maxChars": PERSONA_MAX_CHARS,
    });
    if let Some(saved) = saved {
        payload["saved"] = Value::Bool(saved);
    }
    payload
}

/// 把桌宠人格正文写回**当前激活的桌宠预设**（只改 `prompt`，绝不碰 AI 专属预设）。
pub(crate) fn sync_active_pet_prompt_at(root: &std::path::Path, text: &str) -> Result<(), String> {
    let raw = crate::chat_settings::personas_json(root);
    let mut value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let Some(active_id) = value
        .get("activePetId")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(());
    };
    if active_id.is_empty() {
        return Ok(());
    }
    let Some(personas) = value.get_mut("personas").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut touched = false;
    for persona in personas.iter_mut() {
        if persona.get("id").and_then(Value::as_str) != Some(active_id.as_str()) {
            continue;
        }
        let scope = persona.get("scope").and_then(Value::as_str).unwrap_or("");
        if scope != "pet" && scope != "both" {
            continue;
        }
        let role = persona
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if let Value::Object(map) = persona {
            // 文本框展示的是「role + 空行 + prompt」的编译正文。能剥掉 role 就只改
            // `prompt`；用户整段替换（不再以 role 开头）时清空 role，避免下次激活
            // 时把旧角色设定又拼回去、造成重复。
            let prompt = if role.is_empty() {
                text.to_string()
            } else if let Some(rest) = text.trim_start().strip_prefix(&role) {
                rest.trim_start().to_string()
            } else {
                map.insert("role".into(), Value::String(String::new()));
                text.to_string()
            };
            map.insert("prompt".into(), Value::String(prompt));
            touched = true;
        }
        break;
    }
    if !touched {
        return Ok(());
    }
    crate::chat_settings::save_personas(
        root,
        &json!({
            "personas": personas.clone(),
            "activePetId": active_id,
        }),
    )
    .map(|_| ())
}

/// 保存桌宠人格：先同步 `personas.json` 的激活预设，再落 `pet-persona.md`。
///
/// 顺序不能反：`save_personas` 会按「role + prompt」重编译一次 `.md`，最后再写
/// 用户原文，才能保证 `pet-persona.md` 与控制台文本框逐字一致。
pub(crate) fn save_persona_text_at(root: &std::path::Path, text: &str) -> Result<(), String> {
    let trimmed: String = text.chars().take(PERSONA_MAX_CHARS).collect();
    if let Err(error) = sync_active_pet_prompt_at(root, &trimmed) {
        eprintln!("[lunac-pet] 同步桌宠人格预设失败：{error}");
    }
    write_persona_at(root, &trimmed)
}

/// 激活一条桌宠人格（`activate_persona` 内部会同步 `config/pet-persona.md`）。
pub(crate) fn activate_pet_persona_at(root: &std::path::Path, id: &str) -> Result<(), String> {
    crate::chat_settings::activate_persona(root, &json!({ "scope": "pet", "id": id }))
        .map(|_| ())
}

/// 记忆 / 人格的展示包（控制台「人格」页两个卡片吃这一份）。
pub(crate) fn memory_payload() -> Value {
    let root = exe_root();
    let entries: Value = serde_json::from_str(&crate::memory::pet_list_json(&root, "memory"))
        .unwrap_or(Value::Null);
    json!({
        "type": "memory",
        "entries": entries.get("entries").cloned().unwrap_or(entries),
        "persona": read_persona(),
    })
}

pub(crate) fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 控制台初次握手时推的整包：配置 + 动作 + 动作链 + 热键 + 语音 + 人格 + 记忆。
///
/// 拆成多条消息（而不是一个大对象）是有意的：页面按 `type` 分派，
/// 少一条状态就少一块字段，互不牵连。
pub(crate) fn builtin_console_state() -> Value {
    let root = exe_root();
    let (active_pet_persona_id, persona_presets) = pet_persona_catalog_at(&root);
    let cfg = load_config(&root);
    let dir = pet_model_dir(&cfg.model).ok();
    let motions = dir
        .as_ref()
        .and_then(|d| list_motion_files(&d.to_string_lossy()).ok())
        .unwrap_or_default();
    let chains = dir.as_deref().map(read_chains).unwrap_or_default();
    // CMD-061：动作的参数链 + 调试参数别名（两者都是「模型目录 → 页面」的单向展示数据）。
    let motion_chains = dir
        .as_deref()
        .map(read_motion_chains)
        .unwrap_or_else(|| json!({ "motions": {}, "updatedAt": 0 }));
    let param_aliases = dir
        .as_deref()
        .map(read_param_aliases)
        .unwrap_or_else(|| json!({ "aliases": {}, "updatedAt": 0 }));
    let hotkeys = dir.as_deref().map(read_hotkeys).unwrap_or_default();
    let params = dir.as_deref().map(read_params).unwrap_or_default();
    // 主动反应（含今日配额）：v1 同口径按本机日期清零。
    let proactive = normalize_proactive(
        Some(&cfg.extra.get("proactive").cloned().unwrap_or(Value::Null)),
        None,
    );
    let hotkey_states = cfg
        .extra
        .get("hotkeyStates")
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "type": "console-state",
        "config": config_with_extra_motions(&cfg),
        "motions": motions,
        "chains": chains,
        "motionChains": motion_chains,
        "paramAliases": param_aliases,
        "hotkeys": hotkeys,
        "params": params,
        "idleMotions": idle_motion_files(&cfg.model),
        // CMD-060 Item 1：独立的 `*.exp3.json` 也让控制台看得见（表情类热键的目标
        // 下拉走 `CONS.coreIds.expressions`，模型没登记的表情只能从这份补）。
        "extraExpressions": serde_json::from_str::<Value>(&exp3_files_json(&cfg.model))
            .ok()
            .and_then(|value| value.get("files").cloned())
            .unwrap_or_else(|| json!([])),
        "hotkeyStates": hotkey_states,
        "proactive": proactive,
        "voice": serde_json::from_str::<Value>(&crate::pet_voice::status_json(&root))
            .unwrap_or(Value::Null),
        "persona": read_persona_for(&root),
        "personaPresets": persona_presets,
        "activePetPersonaId": active_pet_persona_id,
        "memory": serde_json::from_str::<Value>(&crate::memory::pet_list_json(&root, "memory"))
            .unwrap_or(Value::Null),
    })
}

