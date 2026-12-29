//! Agent slot lifecycle and chat history endpoints.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_agent::checkpoint as agent_checkpoint;
use lunac_core::{agent, chat_history, session_export, subagent};

/// Longest title kept when the first user prompt becomes the session title.
const SESSION_TITLE_CHARS: usize = 48;

/// Session ids bound to live agent slots.
///
/// `POST /api/agent/:slot/send` from the Electron client only carries the raw
/// stream-json line, not a session id. The daemon therefore remembers which
/// `chat.db` row it created for each slot and reuses it for later turns.
static SLOT_SESSION_IDS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn slot_session_ids() -> &'static Mutex<HashMap<String, String>> {
    SLOT_SESSION_IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Slot names the daemon has seen at least once.
///
/// `main` / `pet` / `side` are always reported; per-conversation slots such as
/// `chat0` only exist after the first request for them, so remembering the
/// normalized name keeps `GET /api/agent/slots` in step with the renderer even
/// when the slot is not running yet.
static KNOWN_SLOTS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

fn known_slots() -> &'static Mutex<BTreeSet<String>> {
    KNOWN_SLOTS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

fn remember_slot(slot: &str) {
    if let Ok(mut guard) = known_slots().lock() {
        guard.insert(slot.to_string());
    }
}

fn bound_session_id(slot: &str) -> Option<String> {
    slot_session_ids()
        .lock()
        .ok()?
        .get(slot)
        .cloned()
}

fn bind_session_id(slot: &str, id: &str) {
    if let Ok(mut guard) = slot_session_ids().lock() {
        guard.insert(slot.to_string(), id.to_string());
    }
}

/// 7.1-A：传入的 `session_id` 是否与该 slot 之前绑定的不同。
///
/// `previous` 为空（该 slot 还没绑过会话）不算换会话 —— 新 slot 的第一次提问本来
/// 就会绑定一个全新会话。
fn session_switched_slot(previous: Option<&str>, requested: &str) -> bool {
    match previous.map(str::trim).filter(|prev| !prev.is_empty()) {
        Some(prev) => prev != requested.trim(),
        None => false,
    }
}

/// 7.1-A：同一个 slot 换到另一个会话时，强制重启它的子进程。
///
/// `agent.exe` 把对话 `history` 存在进程内存里：只把 chat.db 指向新行而不重启，
/// 下一条无主语指令（“再试一次 / 继续”）依然会落在上一个会话的上下文上。
fn restart_slot_for_switched_session(
    root: &Path,
    slot: &str,
    previous: Option<&str>,
    next: &str,
) {
    if !session_switched_slot(previous, next) {
        return;
    }
    if !agent::running_slot(slot) {
        return;
    }
    if let Err(error) = agent::restart_slot_for_new_session(root, slot, next) {
        eprintln!("[lunac-daemon] slot {slot} session switch restart failed: {error}");
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// `side` and `pet` are transient helper surfaces; only `main` / `chat<N>`
/// represent conversations that belong in the sidebar.
fn persists_history(slot: &str) -> bool {
    slot != agent::SLOT_SIDE && slot != agent::SLOT_PET
}

fn parse_json(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!([]))
}

fn non_empty_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Pull text out of the shapes the agent protocol accepts for message
/// content: a plain string, a list of `{type:"text", text}` blocks, or a
/// nested object.
fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => non_empty_text(text),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(content_text).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(object) => {
            for key in ["text", "content"] {
                if let Some(value) = object.get(key) {
                    if let Some(text) = content_text(value) {
                        return Some(text);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Extract a user prompt from one stream-json line. Control responses and
/// assistant / result events are deliberately ignored.
fn user_prompt_from_line(value: &Value) -> Option<String> {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(
        kind,
        "control_request" | "control_response" | "assistant" | "result" | "system"
    ) {
        return None;
    }
    if let Some(role) = value
        .get("message")
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
    {
        if role != "user" {
            return None;
        }
    }
    if let Some(message) = value.get("message") {
        if let Some(text) = content_text(message) {
            return Some(text);
        }
    }
    if let Some(content) = value.get("content") {
        if let Some(text) = content_text(content) {
            return Some(text);
        }
    }
    for key in ["prompt", "text"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(text) = non_empty_text(text) {
                return Some(text);
            }
        }
    }
    None
}

/// Extract a user prompt from the HTTP request body. `line` is the normal
/// shape; `prompt` / `text` / `message` are accepted for other callers.
fn user_prompt_from_request(value: &Value) -> Option<String> {
    if let Some(line) = value.get("line").and_then(Value::as_str) {
        if let Ok(parsed) = serde_json::from_str::<Value>(line) {
            return user_prompt_from_line(&parsed);
        }
        return non_empty_text(line);
    }
    if let Some(message) = value.get("message") {
        if let Some(role) = message.get("role").and_then(Value::as_str) {
            if role != "user" {
                return None;
            }
        }
        if let Some(text) = content_text(message) {
            return Some(text);
        }
    }
    for key in ["prompt", "text"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(text) = non_empty_text(text) {
                return Some(text);
            }
        }
    }
    None
}

/// 读一段 JSON 文件；缺失 / 损坏一律当空对象。
fn read_json_file(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null)
}

/// 桌宠槽位当前激活的人格 ID，按可信度依次取：
/// 1. 请求体显式带上的 `personaId` / `persona_id`（前端 `galPersonaId()`）；
/// 2. `state/pet/pet-state.json` 的 `persona.activePetPersonaId`；
/// 3. `config/ai/personas.json` 的 `activePetId`。
fn pet_active_persona_id(root: &Path, value: &Value) -> String {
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
fn pet_persona_memory(root: &Path, persona_id: &str) -> Option<String> {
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
fn pet_persona_prefix(root: &Path, value: &Value) -> Option<String> {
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
fn push_pet_name_text(target: &mut Vec<String>, raw: &str, cap: usize) {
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
fn push_pet_name(target: &mut Vec<String>, item: &Value, keys: &[&str], cap: usize) {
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
fn pick_pet_params(raw: &[String], limit: usize) -> Vec<String> {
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
fn pet_live2d_protocol(root: &Path) -> String {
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
fn pet_scoped_user_line(root: &Path, slot: &str, value: &Value, prompt: String) -> String {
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

fn request_session_id(value: &Value) -> Option<String> {
    for key in ["session_id", "sessionId", "session"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(id) = non_empty_text(text) {
                return Some(id);
            }
        }
    }
    let line = value.get("line").and_then(Value::as_str)?;
    let parsed: Value = serde_json::from_str(line).ok()?;
    non_empty_text(parsed.get("session_id").and_then(Value::as_str).unwrap_or(""))
}

fn is_default_title(title: &str) -> bool {
    let title = title.trim();
    title.is_empty()
        || title == "Untitled"
        || title == "New chat"
        || title == "未命名会话"
}

/// 请求体里显式指定的工具档位（由前端的内核选择映射而来）。
/// 空值视为未指定，交给后端选路器决定。
fn request_tool_profile(value: &Value) -> Option<String> {
    for key in ["tool_profile", "toolProfile"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            if let Some(profile) = non_empty_text(text) {
                return Some(profile);
            }
        }
    }
    None
}

fn session_title(prompt: &str) -> String {
    let compact = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = compact.chars().take(SESSION_TITLE_CHARS).collect();
    if compact.chars().count() > SESSION_TITLE_CHARS {
        title.push_str("...");
    }
    title
}

fn load_session(root: &Path, id: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(&chat_history::session_json(root, id)).ok()?;
    value.is_object().then_some(value)
}

fn resolve_session_id(slot: &str, requested: Option<String>) -> String {
    if let Some(id) = requested {
        bind_session_id(slot, &id);
        return id;
    }
    if let Some(id) = bound_session_id(slot) {
        return id;
    }
    let id = format!("{slot}-{}", now_millis());
    bind_session_id(slot, &id);
    id
}

/// Create or extend the `chat.db` row for the prompt the user just sent.
///
/// The first prompt becomes the title, later prompts append a user turn and
/// bump `updatedAt`, so `GET /api/chat/history` sees the session immediately.
///
/// This runs BEFORE the agent streams anything, and the renderer overwrites the
/// whole payload when the turn finishes. The insert therefore re-reads the row
/// right before writing, and the append goes through `chat_history::update`
/// (read-modify-write under the store's write lock), so it can never restore a
/// stale snapshot over fields the renderer already saved.
fn persist_user_turn(
    root: &Path,
    slot: &str,
    prompt: &str,
    requested_id: Option<String>,
) -> Result<String, String> {
    let id = resolve_session_id(slot, requested_id);
    let now = now_millis();
    let fresh = || {
        json!({
            "id": id,
            "createdAt": now,
            "updatedAt": now,
            "messages": [],
        })
    };
    let apply = |session: &mut Value| {
        let Some(object) = session.as_object_mut() else {
            return;
        };
        object.insert("id".to_string(), Value::String(id.clone()));
        if object.get("createdAt").and_then(Value::as_u64).unwrap_or(0) == 0 {
            object.insert("createdAt".to_string(), json!(now));
        }
        let title_missing = object
            .get("title")
            .and_then(Value::as_str)
            .map(is_default_title)
            .unwrap_or(true);
        if title_missing {
            object.insert("title".to_string(), Value::String(session_title(prompt)));
        }
        object.insert("updatedAt".to_string(), json!(now));
        object.insert("status".to_string(), json!("running"));
        object.insert("slot".to_string(), Value::String(slot.to_string()));

        let messages = object
            .entry("messages".to_string())
            .or_insert_with(|| json!([]));
        if !messages.is_array() {
            *messages = json!([]);
        }
        if let Some(messages) = messages.as_array_mut() {
            // The renderer persists the outgoing question itself, moments before
            // this call. Appending unconditionally produced the question twice.
            let already_last = messages.last().is_some_and(|last| {
                last.get("role").and_then(Value::as_str) == Some("user")
                    && last.get("content").and_then(Value::as_str) == Some(prompt)
            });
            if !already_last {
                messages.push(json!({ "role": "user", "content": prompt }));
            }
        }
    };

    let existing = load_session(root, &id).filter(Value::is_object);
    if existing.is_some() {
        // Read-modify-write inside the store's write lock: the payload is
        // re-read there, so nothing the renderer saved in the meantime is lost.
        chat_history::update(root, &id, apply)?;
        return Ok(id);
    }
    // No usable row yet: create it, then append the same way so a renderer
    // save that lands between the two steps still wins on top of ours.
    chat_history::upsert(root, &fresh())?;
    chat_history::update(root, &id, apply)?;
    Ok(id)
}

/// Keep the bound session's status in step with the live agent lifecycle.
///
/// The status frame (`result`) is the last thing the agent emits — exactly when
/// the renderer POSTs the finished transcript. This used to re-save the whole
/// payload it had read a moment earlier, which put the pre-answer snapshot back:
/// after a restart the newest turn showed the question without its reply.
/// It now touches `status` / `updatedAt` only, on top of the current row.
fn update_session_status(root: &Path, slot: &str, status: &str) {
    let Some(id) = bound_session_id(slot) else {
        return;
    };
    // Status-only touch: the row's payload can be hundreds of KB (turns, steps,
    // compaction cards) and rebuilding it just to flip two keys meant a full
    // read + JSON round-trip + `trim_session` on every terminal agent event.
    let result = chat_history::touch_status(root, &id, status);
    if let Err(error) = result {
        eprintln!("[lunac-daemon] update chat session status failed ({id}): {error}");
    }
}

fn observe_agent_event(root: &Path, slot: &str, line: &str) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    let status = match kind {
        "control_request" => "waiting_approval",
        "control_response" => "running",
        // Every shape that ends a turn must settle the row: the agent used to
        // finish with `turn_end` / `done` / `error` often enough that
        // `chat.db` kept `status: "running"` and the history list showed a
        // finished conversation as 运行中 until the next prompt rewrote it.
        "result" | "turn_end" | "turn_complete" | "done" | "error" | "agent_stopped" => "completed",
        _ => return,
    };
    // Batch 2 / 用量落盘：`result` 帧是唯一带 `usage` 的终态帧。记账失败绝不
    // 影响对话 —— `usage::append` 的 Err 只打日志。
    if kind == "result" {
        record_turn_usage(root, slot, &value);
        // Slice S1a：普通 AI 会话（非桌宠 / 非子代理）收尾时，若用户开了
        // `chat.selfEvolve`，节流跑一次后台静默反思（0 Token、绝不阻塞）。
        if persists_history(slot) {
            maybe_auto_evolve(root);
        }
    }
    update_session_status(root, slot, status);
}

/// Slice S1a：自动静默反思的最小间隔（秒），防高频重复跑。
const AUTO_EVOLVE_MIN_GAP_SECS: u64 = 300;
/// 上次自动反思的 unix 秒（0 = 本进程还没跑过）。
static LAST_AUTO_EVOLVE_SECS: AtomicU64 = AtomicU64::new(0);

/// 当前 unix 秒。
fn now_secs_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// `config/ai/ai.json` 的 `chat.selfEvolve` 开关（缺文件 / 缺字段一律 `false`）。
fn auto_evolve_enabled(root: &Path) -> bool {
    let path = root.join("config").join("ai").join("ai.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| {
            value
                .get("chat")
                .and_then(|chat| chat.get("selfEvolve"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false)
}

/// Slice S1a：普通 AI 会话收尾时的静默自动反思。
///
/// 只有 `chat.selfEvolve == true` 且距上次 ≥ 300 秒才真的起后台线程；线程里先走
/// `mind_graph::distill_recent_sessions` 提炼待审建议，再按 `routes/mind.rs` 同口径
/// 跑 `self_learning::reflect_from_telemetry` 落盘更新策略。失败全部静默忽略。
fn maybe_auto_evolve(root: &Path) {
    if !auto_evolve_enabled(root) {
        return;
    }
    let now = now_secs_epoch();
    let last = LAST_AUTO_EVOLVE_SECS.load(Ordering::SeqCst);
    if last != 0 && now.saturating_sub(last) < AUTO_EVOLVE_MIN_GAP_SECS {
        return;
    }
    // 抢闸：并发收尾的多条会话只允许一条真的跑。
    if LAST_AUTO_EVOLVE_SECS
        .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let root_clone = root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("lunac-auto-evolve".to_string())
        .spawn(move || {
            use lunac_agent::self_learning as sl;
            let _ = lunac_core::mind_graph::distill_recent_sessions(&root_clone, 6);
            let records = sl::load_telemetry_records(&root_clone);
            let existing = sl::load_policies(&root_clone);
            let learned = sl::reflect_from_telemetry(&records, &existing, now_millis());
            let _ = sl::save_policies(&root_clone, &learned);
        });
    if spawned.is_err() {
        // 线程都没起来：把闸门退回上一次的时间戳，别白白空等 300 秒。
        LAST_AUTO_EVOLVE_SECS.store(last, Ordering::SeqCst);
    }
}

/// 本地日期 `YYYY-MM-DD`（与 `usage::read_log` 的分片键同口径）。
///
/// 东八区等非 UTC 时区必须取本地日期，否则晚上 8 点后的一轮会被记到「明天」，
/// 面板当天看不到。Win32 `GetLocalTime` 的取法与 `cron::local_offset_minutes` 一致。
#[cfg(windows)]
fn local_today() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeParts {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(out: *mut SystemTimeParts);
    }
    let mut now = SystemTimeParts::default();
    unsafe {
        GetLocalTime(&mut now);
    }
    format!("{:04}-{:02}-{:02}", now.year, now.month, now.day)
}

#[cfg(not(windows))]
fn local_today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    // Howard Hinnant 的 civil_from_days。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

/// 从 `usage` 对象里按候选键名取计数（缺键 / 非数字都当没有）。
fn usage_count(usage: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| {
        let value = usage.get(*key)?;
        value
            .as_u64()
            .or_else(|| value.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64))
    })
}

/// 嵌套用量明细（OpenAI 的 `prompt_tokens_details.cached_tokens` /
/// `completion_tokens_details.reasoning_tokens`）。
fn usage_count_nested(usage: &Value, group: &str, key: &str) -> Option<u64> {
    usage.get(group)?.get(key)?.as_u64()
}

/// 当前激活模型的模型名（`ai.json` → `savedModels[activeModelId].model`）。
fn active_model_name(root: &Path) -> String {
    let snapshot = agent::models_snapshot(root);
    let active_id = snapshot
        .get("activeModelId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let from_list = snapshot
        .get("savedModels")
        .and_then(Value::as_array)
        .and_then(|models| {
            models
                .iter()
                .find(|model| {
                    model.get("id").and_then(Value::as_str).unwrap_or("") == active_id
                })
                .and_then(|model| model.get("model").and_then(Value::as_str))
                .map(str::to_string)
        })
        .unwrap_or_default();
    if !from_list.trim().is_empty() {
        return from_list;
    }
    snapshot
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Batch 2 / 用量：把一帧 `result` 折成 `usage::UsageRecord` 的 JSON 形状。
///
/// 字段名必须与 `lunac_core::usage::UsageRecord`（`rename_all = "camelCase"`）
/// 逐字一致：`ts` / `model` / `sessionId` / `source` / `input` / `output` /
/// `cacheRead` / `cacheCreate` / `requests[{in,read,create,out}]`。
///
/// 三种 `usage` 口径都要认：
/// - Anthropic：`input_tokens` **不含**缓存（`cache_read_input_tokens` /
///   `cache_creation_input_tokens` 单列）；
/// - OpenAI：`prompt_tokens` **含**缓存（要从 `prompt_tokens_details.cached_tokens`
///   里减出来），输出走 `completion_tokens`；
/// - 一切都没有：返回 `None`，压根不写账本行。
fn usage_record_from_result(root: &Path, slot: &str, value: &Value) -> Option<Value> {
    let usage = value.get("usage")?;
    if !usage.is_object() {
        return None;
    }
    let cache_read = usage_count(
        usage,
        &[
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cache_read_tokens",
            "cacheRead",
        ],
    )
    .or_else(|| usage_count_nested(usage, "prompt_tokens_details", "cached_tokens"))
    .or_else(|| usage_count_nested(usage, "input_tokens_details", "cached_tokens"))
    .unwrap_or(0);
    let cache_create = usage_count(
        usage,
        &[
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_write_tokens",
            "cacheCreate",
        ],
    )
    .unwrap_or(0);
    let explicit_input = usage_count(usage, &["input_tokens", "inputTokens"]);
    let prompt = usage_count(usage, &["prompt_tokens", "promptTokens"]);
    // Anthropic 的 `input_tokens` 已经是「未命中缓存的输入」；OpenAI 的
    // `prompt_tokens` 把缓存命中的也算在内，必须减掉，否则输入与缓存会双计。
    let input = match (explicit_input, prompt) {
        (Some(value), _) => value,
        (None, Some(value)) => value.saturating_sub(cache_read + cache_create),
        (None, None) => 0,
    };
    let reasoning = usage_count(usage, &["reasoning_tokens", "reasoningTokens"])
        .or_else(|| usage_count_nested(usage, "completion_tokens_details", "reasoning_tokens"))
        .unwrap_or(0);
    let output = usage_count(
        usage,
        &[
            "output_tokens",
            "outputTokens",
            "completion_tokens",
            "completionTokens",
        ],
    )
    .unwrap_or_else(|| reasoning);
    if input + output + cache_read + cache_create == 0 {
        return None;
    }
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| {
            value
                .get("message")
                .and_then(|message| message.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| active_model_name(root));
    let session_id = value
        .get("session_id")
        .or_else(|| value.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| bound_session_id(slot))
        .unwrap_or_default();
    let source = if slot == agent::SLOT_PET { "pet" } else { "" };
    Some(json!({
        "ts": now_millis(),
        "model": model,
        "sessionId": session_id,
        "source": source,
        "input": input,
        "output": output,
        "cacheRead": cache_read,
        "cacheCreate": cache_create,
        "requests": [{ "in": input, "read": cache_read, "create": cache_create, "out": output }],
    }))
}

/// 把一帧 `result` 的用量追加进当日账本（`usage-<YYYY-MM-DD>.jsonl`）。
fn record_turn_usage(root: &Path, slot: &str, value: &Value) {
    let Some(record) = usage_record_from_result(root, slot, value) else {
        return;
    };
    if let Err(error) = lunac_core::usage::append(root, &local_today(), &record) {
        eprintln!("[lunac-daemon] usage append failed ({slot}): {error}");
    }
}

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    let mut parts = rest.split('/');
    let head = parts.next().unwrap_or("");
    if head == "slots" {
        if method == "GET" {
            return slots();
        }
        return Response::error("404 Not Found", "unknown agent action");
    }
    // 2.7-A：关软件 / 关 AI 插件统一的中断边界。必须放在槽位归一之前 ——
    // `interrupt-active` 不是槽位名，落到 `normalize_slot` 会被当成 `main`。
    if head == "interrupt-active" {
        if method == "POST" {
            return interrupt_active(root, body);
        }
        return Response::error("404 Not Found", "unknown agent action");
    }
    // M8：`/api/agent/session/:id/rewind` / `fork`。必须放在槽位归一之前 ——
    // `session` 不是槽位名，落到 normalize_slot 会变成 `main`。
    if head == "session" {
        let tail = rest
            .strip_prefix("session")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return session_dispatch(root, method, tail, target, body);
    }
    if head == "history" || head == "search" {
        let tail = rest
            .strip_prefix(head)
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return chat_dispatch(root, method, head, tail, target, body);
    }
    if head == "subagents" {
        let tail = rest
            .strip_prefix("subagents")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        return subagent_dispatch(root, method, tail, target, body);
    }
    if head == "runtime" {
        let tail = rest
            .strip_prefix("runtime")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        if method == "GET" && tail == "metrics" {
            let path = root.join("state").join("chat.db");
            return match turn_journal::Journal::open(&path) {
                Ok(journal) => match journal.runtime_metrics() {
                    Ok(m) => Response::ok(json!({
                        "ok": true,
                        "stream_reconnect_count": m.stream_reconnect_count,
                        "stream_reconnect_success_count": m.stream_reconnect_success_count,
                        "turn_resume_count": m.turn_resume_count,
                        "recovery_latency_ms": m.recovery_latency_ms,
                        "duplicate_tool_call_blocked": m.duplicate_tool_call_blocked,
                        "mid_turn_steer_count": m.mid_turn_steer_count,
                        "steer_apply_latency_ms": m.steer_apply_latency_ms,
                        "unclean_exit_count": m.unclean_exit_count,
                        "unfinished_runs_count": m.unfinished_runs_count,
                    })),
                    Err(error) => Response::error("500 Internal Server Error", error),
                },
                Err(error) => Response::error("500 Internal Server Error", error),
            };
        }
        return Response::error("404 Not Found", "unknown runtime action");
    }
    if head == "runs" {
        let tail = rest
            .strip_prefix("runs")
            .unwrap_or("")
            .strip_prefix('/')
            .unwrap_or("");
        if method == "GET" && tail == "unfinished" {
            let path = root.join("state").join("chat.db");
            return match turn_journal::Journal::open(&path) {
                Ok(journal) => match journal.unfinished_runs() {
                    Ok(runs) => {
                        let items: Vec<Value> = runs
                            .into_iter()
                            .map(|run| {
                                json!({
                                    "runId": run.run_id,
                                    "sessionId": run.session_id,
                                    "turn": run.turn,
                                    "state": run.state,
                                    "createdAt": run.created_at,
                                    "updatedAt": run.updated_at,
                                })
                            })
                            .collect();
                        Response::ok(json!({ "ok": true, "runs": items }))
                    }
                    Err(error) => Response::error("500 Internal Server Error", error),
                },
                Err(error) => Response::error("500 Internal Server Error", error),
            };
        }
        return Response::error("404 Not Found", "unknown runs action");
    }
    let slot = agent::normalize_slot(head);
    remember_slot(&slot);
    let action = parts.next().unwrap_or("");
    match (method, action) {
        ("GET", "status") => Response::ok(json!({
            "ok": true,
            "slot": slot,
            "running": agent::running_slot(&slot),
        })),
        ("POST", "start") => start_slot_route(root, &slot, body),
        // `interrupt` 是 `stop` 的同义动作（桌宠隐藏 / 退出时要停掉活跃会话）。
        ("POST", "stop") | ("POST", "interrupt") => {
            agent::stop_slot(&slot);
            // A killed agent emits no terminal frame, so nothing else would
            // clear the row: without this the session stayed `running` in
            // `chat.db` and the history sidebar kept listing it as 运行中 after
            // the user pressed 停止.
            update_session_status(root, &slot, "completed");
            // M3：父会话被停止 ⇒ 级联强杀它名下的所有活跃子代理（按进程树）。
            let mut killed = 0usize;
            if let Some(session_id) = bound_session_id(&slot) {
                killed += subagent::global().kill_children_for_parent(root, &session_id);
            }
            killed += subagent::global().kill_children_for_parent(root, &slot);
            Response::ok(json!({ "ok": true, "slot": slot, "killedChildren": killed }))
        }
        ("POST", "send") => send(root, &slot, body, false),
        // Ask a live agent to drop cached HTTP clients / DNS results without
        // restarting the whole conversation (used when the AI window closes or
        // the proxy configuration changes). A slot that is not running has no
        // cached network state, so the request still succeeds: the renderer
        // fires this from a cleanup effect and must never surface an error.
        ("POST", "network-refresh") => {
            let _ = agent::send_slot(&slot, "{\"type\":\"network_refresh\"}");
            Response::ok(json!({ "ok": true, "slot": slot, "refreshed": true }))
        }
        ("POST", "approval") => send(root, &slot, body, true),
        // B6：上下文压缩（对应 `/compact <关注点>`）。core-agent 侧的
        // `StdinKind::Compact` 早已支持 `{"type":"compact","focus":...}`，这里只做
        // 控制面分发：可选 `{ "focus": "..." }`（空 body / `{}` 合法）。
        // slot 没在跑或 stdin 写不进去 -> 与 `send` 同口径 409 Conflict。
        ("POST", "compact") => {
            let line = match compact_line(body) {
                Ok(line) => line,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            // F3：会话的 agent 子进程没在跑（空闲 / 未启动）时不要当失败处理 ——
            // 前端会把 4xx 当成「上下文压缩失败」，早期还会在对话流里插一条带
            // Copy/Rewind/Fork 的假助手气泡。这里返回结构化状态（200 + idle），
            // 由上下文面板就地显示，绝不污染对话流。
            if !agent::running_slot(&slot) {
                return Response::ok(json!({
                    "ok": true,
                    "slot": slot,
                    "dispatched": false,
                    "idle": true,
                    "status": "idle",
                    "message": "当前会话没有运行中的 agent，发送一条消息后可压缩上下文。",
                }));
            }
            match agent::send_slot(&slot, &line) {
                Ok(()) => Response::ok(json!({
                    "ok": true,
                    "slot": slot,
                    "dispatched": true,
                    "idle": false,
                    "status": "dispatched",
                })),
                Err(error) => Response::error("409 Conflict", error),
            }
        }
        ("POST", "resume") => {
            if !agent::running_slot(&slot) {
                if let Err(error) = agent::start_slot(root, &slot) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
            send(root, &slot, body, false)
        }
        ("POST", "steer") => {
            let started = std::time::Instant::now();
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let message = value
                .get("message")
                .or_else(|| value.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if message.is_empty() {
                return Response::error("400 Bad Request", "message is required");
            }
            let payload = json!({
                "type": "steer",
                "message": format!("<steering_message>{message}</steering_message>"),
            })
            .to_string();
            let delivered = agent::send_slot(&slot, &payload).is_ok();
            let latency_ms = started.elapsed().as_millis() as u64;
            let db_path = root.join("state").join("chat.db");
            if let Ok(journal) = turn_journal::Journal::open(&db_path) {
                let _ = journal.inc_metric("mid_turn_steer_count", 1);
                let _ = journal.set_metric("steer_apply_latency_ms", latency_ms);
            }
            Response::ok(json!({
                "ok": true,
                "slot": slot,
                "delivered": delivered,
                "steer_apply_latency_ms": latency_ms,
            }))
        }
        ("POST", "resume-run") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let run_id = value
                .get("run_id")
                .or_else(|| value.get("runId"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            // No run id: the renderer only knows "the last turn of this session
            // is unfinished". Fall back to the newest unfinished journal run of
            // the session (or of the whole daemon when the id is unknown) so the
            // click on 「继续执行」 still re-attaches instead of 400-ing.
            let session_id = value
                .get("session_id")
                .or_else(|| value.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let resolved = if run_id.is_empty() {
                lunac_agent::journal::resumable_runs()
                    .into_iter()
                    .find(|run| session_id.trim().is_empty() || run.session_id == session_id)
                    .map(|run| run.run_id)
                    .unwrap_or_default()
            } else {
                run_id.to_string()
            };
            if resolved.is_empty() {
                return Response::error("404 Not Found", "no_interrupted_run");
            }
            let descriptor = lunac_agent::journal::resumable_run(&resolved)
                .map(|run| resumable_run_json(&run))
                .unwrap_or_else(|| {
                    json!({
                        "runId": resolved,
                        "lastStep": "",
                        "interruptedAt": 0,
                        "status": "interrupted",
                    })
                });
            if let Some(session) = descriptor
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
            {
                bind_session_id(&slot, session);
            }
            match agent::start_slot_resume(root, &slot, &resolved) {
                Ok(()) => {
                    Response::ok(json!({
                        "ok": true,
                        "slot": slot,
                        "runId": resolved,
                        "resumableRun": descriptor,
                    }))
                }
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ("GET", "events") => {
            let mut events = Vec::new();
            for _ in 0..64 {
                let Some(line) = agent::poll_slot(&slot) else {
                    break;
                };
                observe_agent_event(root, &slot, &line);
                events.push(serde_json::from_str::<Value>(&line).unwrap_or_else(|_| json!({ "raw": line })));
            }
            Response::ok(json!({ "ok": true, "slot": slot, "events": events }))
        }
        _ => Response::error("404 Not Found", "unknown agent action"),
    }
}

/// M8 双快照回滚 / 分叉路由。
///
///   · `POST /api/agent/session/:id/rewind`
///       body `{ "turn": N, "mode": "chat_only" | "files_only" | "both",
///               "dryRun": true|false }`
///   · `POST /api/agent/session/:id/fork`
///       body `{ "turn": N, "newSessionId": "optional-new-id" }`
fn session_dispatch(
    root: &Path,
    method: &str,
    tail: &str,
    target: &str,
    body: &[u8],
) -> Response {
    let mut parts = tail.split('/');
    let Some(id) = parts.next().filter(|id| !id.trim().is_empty()) else {
        return Response::error("400 Bad Request", "session id is required");
    };
    let action = parts.next().unwrap_or("");
    match (method, action) {
        ("POST", "rewind") => session_rewind(root, id, target, body),
        ("POST", "fork") => session_fork(root, id, body),
        _ => Response::error("404 Not Found", "unknown session action"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RewindMode {
    ChatOnly,
    FilesOnly,
    Both,
}

impl RewindMode {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat_only" | "chat-only" | "chat" => Some(Self::ChatOnly),
            "files_only" | "files-only" | "files" => Some(Self::FilesOnly),
            "both" | "" => Some(Self::Both),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ChatOnly => "chat_only",
            Self::FilesOnly => "files_only",
            Self::Both => "both",
        }
    }

    fn includes_chat(self) -> bool {
        matches!(self, Self::ChatOnly | Self::Both)
    }

    fn includes_files(self) -> bool {
        matches!(self, Self::FilesOnly | Self::Both)
    }
}

fn value_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(number) = value.get(*key).and_then(Value::as_u64) {
            return Some(number);
        }
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            if let Ok(number) = text.trim().parse::<u64>() {
                return Some(number);
            }
        }
    }
    None
}

fn value_bool(value: &Value, keys: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(flag) = value.get(*key).and_then(Value::as_bool) {
            return Some(flag);
        }
    }
    None
}

fn parse_chat_session(root: &Path, id: &str) -> Option<Value> {
    let raw = chat_history::session_json(root, id);
    if raw.trim() == "null" {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

fn message_count(session: &Value) -> usize {
    session
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

fn session_rewind(root: &Path, id: &str, target: &str, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let turn = value_u64(&value, &["turn", "toTurn", "to_turn", "targetTurn"])
        .or_else(|| query_param(target, "turn").and_then(|raw| raw.parse::<u64>().ok()));
    let Some(turn) = turn else {
        return Response::error("400 Bad Request", "turn is required");
    };
    let mode_raw = value
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("both");
    let Some(mode) = RewindMode::parse(mode_raw) else {
        return Response::error(
            "400 Bad Request",
            "mode must be chat_only, files_only or both",
        );
    };
    let dry_run = value_bool(&value, &["dryRun", "dry_run", "dryrun"]).unwrap_or(false);
    // Batch 2 · 需求 2：缺文件快照时不再一律 404。
    //   · `files_only` 必须有快照（没有文件基线就真的没东西可还原）⇒ 仍报 404；
    //   · `chat_only` / `both` 允许回落到 `chat_history`（纯问答轮次、老会话本来就没有
    //     文件快照），`chat_only` 更是连文件清单都不需要。
    let snapshot = match agent_checkpoint::latest_turn_snapshot(root, id, turn) {
        Ok(snapshot) => Some(snapshot),
        Err(error) => {
            if mode == RewindMode::FilesOnly {
                return Response::error("404 Not Found", error);
            }
            None
        }
    };
    let diffs = snapshot
        .as_ref()
        .map(agent_checkpoint::preview_snapshot)
        .unwrap_or_default();
    let changed_files = diffs.iter().filter(|diff| diff.changed).count();
    let current = parse_chat_session(root, id);
    let current_messages = current.as_ref().map(message_count).unwrap_or(0);
    let (current_turns, target_turns, history_removed) =
        chat_history::preview_turn_rewind(root, id, turn).unwrap_or((0, turn, 0));
    let target_messages = match snapshot.as_ref().and_then(|snapshot| snapshot.chat.as_ref()) {
        Some(chat) => message_count(chat),
        None => current_messages.saturating_sub(history_removed),
    };
    let messages_removed = current_messages.saturating_sub(target_messages);
    let checkpoint_files = snapshot
        .as_ref()
        .map(|snapshot| snapshot.files.len())
        .unwrap_or(0);

    let preview = json!({
        "turn": turn,
        "mode": mode.as_str(),
        "dryRun": dry_run,
        "files": if mode.includes_files() { Value::Array(diffs.iter().map(|diff| json!({
            "path": diff.path,
            "changed": diff.changed,
            "existedTarget": diff.existed_target,
            "targetSha256": diff.target_sha256,
            "currentSha256": diff.current_sha256,
        })).collect()) } else { json!([]) },
        "changedFiles": changed_files,
        "chat": {
            "currentTurns": current_turns,
            "targetTurns": target_turns,
            "currentMessages": current_messages,
            "targetMessages": target_messages,
            "messagesRemoved": messages_removed,
        },
        "checkpointFilesSaved": checkpoint_files,
    });
    if dry_run {
        return Response::ok(preview);
    }

    // 安全纪律：回滚任何文件 / 对话之前，先把**当前状态**另存为 pre-rewind 快照。
    let files: Vec<PathBuf> = snapshot
        .as_ref()
        .map(|snapshot| {
            snapshot
                .files
                .iter()
                .map(|file| PathBuf::from(&file.path))
                .collect()
        })
        .unwrap_or_default();
    let started = Instant::now();
    let backup = match agent_checkpoint::save_pre_rewind_snapshot(
        root,
        id,
        turn,
        &files,
        current.as_ref(),
    ) {
        Ok(path) => path,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };

    let mut files_restored = 0usize;
    if mode.includes_files() {
        let Some(snapshot) = snapshot.as_ref() else {
            return Response::error("404 Not Found", "这一轮没有可用的文件快照");
        };
        match agent_checkpoint::restore_snapshot_files(root, snapshot) {
            Ok(count) => files_restored = count,
            Err(error) => return Response::error("500 Internal Server Error", error),
        }
    }
    if mode.includes_chat() {
        // 有快照里的对话就整份还原（含 turns / steps）；没有快照（或快照里没存对话）
        // 就退回 `chat_history` 的截断式回滚 —— 纯问答轮次 / 老会话一样能回滚。
        match snapshot.as_ref().and_then(|snapshot| snapshot.chat.as_ref()) {
            Some(chat) => {
                let mut restored = chat.clone();
                if let Some(object) = restored.as_object_mut() {
                    object.insert("id".to_string(), json!(id));
                    object.insert("updatedAt".to_string(), json!(now_millis()));
                    object.insert("status".to_string(), json!("completed"));
                }
                if let Err(error) = chat_history::upsert(root, &restored) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
            None => {
                if let Err(error) = chat_history::rewind_to_turn(root, id, turn) {
                    return Response::error("500 Internal Server Error", error);
                }
            }
        }
    }
    let restore_ms = started.elapsed().as_millis() as u64;
    record_m8_metric(root, "rewind_restore_ms", restore_ms, false);
    record_m8_metric(root, "checkpoint_files_saved", checkpoint_files as u64, true);

    Response::ok(json!({
        "ok": true,
        "turn": turn,
        "mode": mode.as_str(),
        "dryRun": false,
        "filesRestored": files_restored,
        "changedFiles": changed_files,
        "preRewindBackup": backup.to_string_lossy(),
        "rewind_restore_ms": restore_ms,
        "preview": preview,
    }))
}

fn session_fork(root: &Path, id: &str, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let turn = value_u64(&value, &["turn", "fromTurn", "from_turn", "targetTurn"]);
    let Some(turn) = turn else {
        return Response::error("400 Bad Request", "turn is required");
    };
    // Batch 2 · 需求 2：没有回合快照（历史老会话 / 纯问答轮次）时不再直接 404 ——
    // 分支只需要 `chat_history` 里截断到目标 `turn` 的对话副本，本来就是自足的。
    let snapshot = agent_checkpoint::latest_turn_snapshot(root, id, turn).ok();
    let requested = value
        .get("newSessionId")
        .or_else(|| value.get("new_session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let new_id = requested
        .map(str::to_string)
        .unwrap_or_else(|| format!("{id}-fork-{}", now_millis()));
    if new_id == id {
        return Response::error("400 Bad Request", "fork session id must differ from source");
    }
    let forked = match snapshot.as_ref().and_then(|snapshot| snapshot.chat.as_ref()) {
        Some(chat) => match chat_history::fork_from_chat(root, id, chat, &new_id, turn) {
            Ok(session) => session,
            Err(error) => return Response::error("500 Internal Server Error", error),
        },
        None => match chat_history::fork_to_turn(root, id, turn, &new_id) {
            Ok(session) => session,
            Err(error) => return Response::error("500 Internal Server Error", error),
        },
    };
    let snapshots_copied = agent_checkpoint::clone_snapshots_upto(root, id, &new_id, turn)
        .unwrap_or(0);
    Response::ok(json!({
        "ok": true,
        "sessionId": new_id,
        "forkedFrom": id,
        "turn": turn,
        "turns": chat_history::turn_count(&forked),
        "messageCount": message_count(&forked),
        "checkpointFilesCopied": snapshots_copied,
    }))
}

fn record_m8_metric(root: &Path, name: &str, value: u64, increment: bool) {
    let db_path = root.join("state").join("chat.db");
    if let Ok(journal) = turn_journal::Journal::open(&db_path) {
        if increment {
            let _ = journal.inc_metric(name, value);
        } else {
            let _ = journal.set_metric(name, value);
        }
    }
}

fn slots() -> Response {
    let mut names: BTreeSet<String> = [agent::SLOT_MAIN, agent::SLOT_PET, agent::SLOT_SIDE]
        .into_iter()
        .map(str::to_string)
        .collect();
    if let Ok(guard) = known_slots().lock() {
        names.extend(guard.iter().cloned());
    }
    let items: Vec<Value> = names
        .into_iter()
        .map(|slot| {
            let running = agent::running_slot(&slot);
            // 控制中心靠 `sessionId` 把活跃会话归到桌宠 / AI 助手各自的卡片上。
            let session_id = bound_session_id(&slot).unwrap_or_default();
            json!({ "slot": slot, "running": running, "sessionId": session_id })
        })
        .collect();
    Response::ok(json!({ "ok": true, "slots": items }))
}

/// `POST /api/agent/:slot/start`，体里可带 `sessionId`。
///
/// 7.1-A：如果请求指明了一个与当前绑定不同的会话，而子进程已活着，先重启它
/// （清空内存 `history`）再报告成功。
fn start_slot_route(root: &Path, slot: &str, body: &[u8]) -> Response {
    let payload = body_json(body).ok();
    let requested = payload.as_ref().and_then(|value| request_session_id(value));
    let previous = bound_session_id(slot);
    // Batch 2C：侧对话在发消息前会带 `cwd` / `model` / `provider`。这些是槽位级
    // 启动覆盖（只影响该槽位的 spawn，不改 `config/ai.json`），先记下来再启动；
    // 覆盖变了而进程还活着时，先停掉它 —— 否则新模型永远不会生效。
    if let Some(value) = payload.as_ref() {
        let incoming = request_launch_override(value);
        if !incoming.is_empty() {
            let before = agent::slot_launch_override(slot).unwrap_or_default();
            // 与旧覆盖合并：只带 model 的一次请求不该把之前的 cwd 抹掉。
            let merged = agent::SlotLaunchOverride {
                model: incoming.model.or_else(|| before.model.clone()),
                provider: incoming.provider.or_else(|| before.provider.clone()),
                cwd: incoming.cwd.or_else(|| before.cwd.clone()),
            };
            let changed = merged != before;
            agent::remember_slot_launch_override(slot, merged);
            if changed && slot == agent::SLOT_SIDE && agent::running_slot(slot) {
                agent::stop_slot(slot);
            }
        }
    }
    // The helper slots (`side` / `pet`) are long-lived by design: they never
    // write to `chat.db`, so a restart is the only way they would lose their
    // in-memory turn history. Bind the caller's session id and reuse the
    // resident process instead of tearing the slot down on every send.
    if slot == agent::SLOT_SIDE {
        if let Some(id) = requested.as_deref() {
            bind_session_id(slot, id);
        }
        if agent::running_slot(slot) {
            return Response::ok(json!({ "ok": true, "slot": slot }));
        }
    } else if let Some(id) = requested.as_deref() {
        bind_session_id(slot, id);
        restart_slot_for_switched_session(root, slot, previous.as_deref(), id);
    }
    match agent::start_slot(root, slot) {
        Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// Batch 2C：请求体里的槽位启动覆盖字段（`model` / `provider` / `cwd`）。
///
/// 空值 / 缺省一律视为「没指定」，不会把已有覆盖清掉。
fn request_launch_override(value: &Value) -> agent::SlotLaunchOverride {
    let field = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .filter_map(|key| value.get(*key).and_then(Value::as_str))
            .find_map(non_empty_text)
    };
    agent::SlotLaunchOverride {
        model: field(&["model", "modelId", "model_id"]),
        provider: field(&["provider", "aiProvider", "ai_provider"]),
        cwd: field(&["cwd", "workdir", "workingDirectory"]),
    }
}


/// `{ runId, sessionId, turn, lastStep, interruptedAt, interruptedPrompt }` from an
/// explicit journal handle (used by `interrupt-active`, where the daemon may point
/// at a root other than the process-wide journal).
fn resumable_run_from_journal(
    journal: &turn_journal::Journal,
    record: &turn_journal::RunRecord,
) -> Value {
    let snapshot = journal.load_run(&record.run_id).ok();
    let last_step = snapshot
        .as_ref()
        .map(lunac_agent::journal::last_step_summary)
        .unwrap_or_default();
    let prompt = snapshot
        .as_ref()
        .map(lunac_agent::journal::run_prompt)
        .unwrap_or_default();
    json!({
        "runId": record.run_id,
        "sessionId": record.session_id,
        "turn": record.turn,
        "lastStep": last_step,
        "interruptedAt": record.updated_at,
        "interruptedPrompt": prompt,
        "status": "interrupted",
    })
}

/// `POST /api/agent/interrupt-active`（2.7-A）。
///
/// 关软件 / 关 AI 插件的统一中断边界：
///   1. 停掉所有活着的 slot 子进程（被杀的 agent 永远不会再发 `result` 帧）；
///   2. `turn_journal` 中所有 `running` 行翻成 `suspended`，并逐会话写回
///      `status: "interrupted"` + `resumableRun`（runId / lastStep / interruptedAt /
///      interruptedPrompt）；
///   3. `chat.db` 中所有仍为 `running` / `waiting_approval` 的会话收敛为 `interrupted`，
///      绝不保留僵尸「运行中」。
fn interrupt_active(root: &Path, _body: &[u8]) -> Response {
    // 1) stop every live slot process first.
    let mut stopped: Vec<String> = Vec::new();
    for name in agent::slot_names() {
        if agent::running_slot(&name) {
            agent::stop_slot(&name);
            stopped.push(name);
        }
    }

    // 2) journal → resumable, and stamp each session with its own descriptor.
    let db_path = root.join("state").join("chat.db");
    let mut interrupted: Vec<Value> = Vec::new();
    let journal_flipped = match turn_journal::Journal::open(&db_path) {
        Ok(journal) => {
            let flipped = journal.mark_stale_runs_interrupted().unwrap_or(0);
            if let Ok(runs) = journal.unfinished_runs() {
                for record in runs {
                    let descriptor = resumable_run_from_journal(&journal, &record);
                    if let Some(session_id) = descriptor["sessionId"].as_str() {
                        let _ = chat_history::update(root, session_id, |session| {
                            if let Some(object) = session.as_object_mut() {
                                object.insert("status".to_string(), json!("interrupted"));
                                object.insert("resumableRun".to_string(), descriptor.clone());
                            }
                        });
                    }
                    interrupted.push(descriptor);
                }
            }
            flipped
        }
        Err(_) => 0,
    };

    // 3) no chat.db row may keep a live status after this call.
    let sessions_interrupted = chat_history::interrupt_active_sessions(root).unwrap_or(0);

    Response::ok(json!({
        "ok": true,
        "stoppedSlots": stopped,
        "interruptedRuns": interrupted,
        "journalFlipped": journal_flipped,
        "sessionsInterrupted": sessions_interrupted,
    }))
}

/// M9：把一条 `SubagentRecord` 与最近一次 worktree 合并轨迹合成只读条目。
///
/// 合并轨迹来自 `<root>/logs/subagent-trace.jsonl` 的 `worktree_merge` 行：
/// 终态收口时 core 会先写合并结果再通知父会话，因此这里能读到最终状态。
/// `Inherit`（只读 / 共享工作目录）没有隔离副本，映射为 `readonly`。
fn worktree_state_label(state: subagent::SubagentState) -> &'static str {
    match state {
        subagent::SubagentState::Running => "running",
        subagent::SubagentState::Completed => "completed",
        subagent::SubagentState::Failed => "failed",
        subagent::SubagentState::Timeout => "timeout",
        subagent::SubagentState::Killed => "killed",
    }
}

fn worktree_merge_trace(root: &Path) -> HashMap<String, Value> {
    let path = lunac_core::paths::logs_dir(root).join("subagent-trace.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let mut latest: HashMap<String, Value> = HashMap::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("worktree_merge") {
            continue;
        }
        if let Some(child_id) = value.get("childId").and_then(Value::as_str) {
            latest.insert(child_id.to_string(), value);
        }
    }
    latest
}

fn worktree_item(record: &subagent::SubagentRecord, trace: Option<&Value>) -> Value {
    let workspace_mode = match record.workspace_mode {
        subagent::WorkspaceMode::Worktree => "worktree",
        subagent::WorkspaceMode::Inherit => "readonly",
    };
    let conflicts: Vec<Value> = trace
        .and_then(|value| value.get("conflicts"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .map(|conflict| {
                    json!({
                        "childId": record.child_id,
                        "path": conflict.get("path").and_then(Value::as_str).unwrap_or(""),
                        "reason": conflict
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown"),
                        "baseSha256": conflict
                            .get("baseSha256")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "oursSha256": conflict
                            .get("oursSha256")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "theirsSha256": conflict
                            .get("theirsSha256")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "conflictMarkers": conflict
                            .get("conflictMarkers")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let applied: Vec<String> = trace
        .and_then(|value| value.get("appliedFiles"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut changed_files = applied.clone();
    for conflict in &conflicts {
        if let Some(path) = conflict.get("path").and_then(Value::as_str) {
            if !changed_files.iter().any(|known| known == path) {
                changed_files.push(path.to_string());
            }
        }
    }
    let merge_ok = trace.and_then(|value| value.get("ok")).and_then(Value::as_bool);
    let merge_status = if record.workspace_mode == subagent::WorkspaceMode::Inherit {
        "readonly"
    } else if record.state == subagent::SubagentState::Running {
        "running"
    } else if !conflicts.is_empty() || merge_ok == Some(false) {
        "conflict"
    } else if merge_ok == Some(true) {
        "merged"
    } else {
        "pending"
    };
    json!({
        "childId": record.child_id,
        "parentSessionId": record.parent_session_id,
        "role": record.role,
        "profile": record.profile,
        "workspaceMode": workspace_mode,
        "state": worktree_state_label(record.state),
        "worktreePath": record.worktree_path,
        "changedFiles": changed_files,
        "appliedFiles": applied,
        "mergeStatus": merge_status,
        "mergeError": trace
            .and_then(|value| value.get("error"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        "conflicts": conflicts,
        "startedAtMs": record.started_at_ms,
        "finishedAtMs": record.finished_at_ms,
        "elapsedMs": record.elapsed_ms,
        "exitCode": record.exit_code,
        "error": record.error,
    })
}

/// M9：`GET /api/agent/subagents/worktrees?parentSessionId=...`。
///
/// 只读查询：复用 M3 的子代理注册表 + M9 的 worktree 指标快照，并按子代理
/// `childId` 关联合并轨迹里的错误与冲突报告。父会话过滤与 `metrics` 路由同口径。
fn subagent_worktrees(root: &Path, target: &str) -> Response {
    let parent = query_param(target, "parentSessionId");
    let metrics = subagent::global().metrics(parent.as_deref());
    let trace = worktree_merge_trace(root);
    let items: Vec<Value> = metrics
        .children
        .iter()
        .map(|record| worktree_item(record, trace.get(&record.child_id)))
        .collect();
    let worktree_metrics = subagent::global().worktree_metrics();
    Response::ok(json!({ "ok": true, "items": items, "metrics": worktree_metrics }))
}

/// M3：`/api/agent/subagents/...` 编排层路由。
///
///   · `POST spawn`        —— 派生受控子代理（深度 / 并发 / 超时 / 预算护栏在 core 层）；
///   · `GET  metrics`      —— 活跃数 / 历史总数 / 峰值并发 / 超时 / 强杀计数；
///   · `GET  worktrees`    —— M9 worktree 列表 / 变更文件 / 冲突报告 / 合并指标；
///   · `GET  events`       —— 排空父会话的终态事件（完成 / 失败 / 超时 / 强杀）；
///   · `POST :childId/kill`—— 进程树强杀单个子代理；
///   · `POST kill-parent`  —— 级联强杀某父会话名下所有子代理。
fn subagent_dispatch(
    root: &Path,
    method: &str,
    tail: &str,
    target: &str,
    body: &[u8],
) -> Response {
    let mut parts = tail.split('/');
    let head = parts.next().unwrap_or("");
    match (method, head) {
        ("POST", "spawn") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let request: subagent::SubagentSpawnRequest =
                match serde_json::from_value(value) {
                    Ok(request) => request,
                    Err(error) => {
                        return Response::error(
                            "400 Bad Request",
                            format!("invalid subagent request: {error}"),
                        )
                    }
                };
            match subagent::global().spawn_agent(root, request) {
                Ok(record) => Response::ok(json!({ "ok": true, "subagent": record })),
                Err(error) => Response::error("400 Bad Request", error),
            }
        }
        ("GET", "metrics") => {
            let parent = query_param(target, "parentSessionId");
            let metrics = subagent::global().metrics(parent.as_deref());
            Response::ok(json!({ "ok": true, "metrics": metrics }))
        }
        ("GET", "worktrees") => subagent_worktrees(root, target),
        ("GET", "events") => {
            let parent = query_param(target, "parentSessionId").unwrap_or_default();
            let events = subagent::global().drain_parent_events(&parent);
            Response::ok(json!({ "ok": true, "events": events }))
        }
        ("POST", "kill-parent") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let parent = value
                .get("parentSessionId")
                .or_else(|| value.get("parent_session_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if parent.trim().is_empty() {
                return Response::error("400 Bad Request", "parentSessionId is required");
            }
            let killed = subagent::global().kill_children_for_parent(root, parent.trim());
            Response::ok(json!({ "ok": true, "killedCount": killed }))
        }
        ("POST", child_id) if !child_id.is_empty() => {
            if parts.next() != Some("kill") {
                return Response::error("404 Not Found", "unknown subagent action");
            }
            let killed = subagent::global().kill_child(root, child_id);
            Response::ok(json!({ "ok": true, "killed": killed }))
        }
        _ => Response::error("404 Not Found", "unknown subagent action"),
    }
}

/// Upgrade `/ws/agent/:slot` and stream the slot's raw JSON event queue.
pub fn serve_ws(
    mut stream: std::net::TcpStream,
    slot: &str,
    headers: &str,
    root: &Path,
) -> std::io::Result<()> {
    use std::time::Duration;
    let slot = agent::normalize_slot(slot);
    let key = crate::ws::header_value(headers, "sec-websocket-key").unwrap_or("");
    stream.write_all(
        crate::ws::handshake_response(&crate::ws::accept_for(key)).as_bytes(),
    )?;
    stream.write_all(&crate::ws::text_frame(
        &json!({
            "type": "hello",
            "slot": slot,
            "running": agent::running_slot(&slot),
        })
        .to_string(),
    ))?;
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    loop {
        while let Some(line) = agent::poll_slot(&slot) {
            observe_agent_event(root, &slot, &line);
            stream.write_all(&crate::ws::text_frame(&line))?;
        }
        match crate::ws::read_client_frame(&mut stream) {
            Ok(Some((0x8, _))) => {
                stream.write_all(&crate::ws::close_frame()).ok();
                break;
            }
            Ok(Some((0x9, payload))) => {
                stream.write_all(&crate::ws::pong_frame(&payload))?;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    stream.shutdown(std::net::Shutdown::Both).ok();
    Ok(())
}

/// B6：把 `POST /api/agent/{slot}/compact` 的可选 body 折成发给 core-agent 的一行 JSON。
///
/// 空 body / `{}` / `{"focus":"  "}` 都合法 ⇒ `{"type":"compact"}`；
/// `focus` 非空才带上。非法 JSON 返回错误串（上层映射成 400）。
fn compact_line(body: &[u8]) -> Result<String, String> {
    let value = body_json(body)?;
    let focus = value
        .get("focus")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|focus| !focus.is_empty());
    Ok(match focus {
        Some(focus) => json!({ "type": "compact", "focus": focus }),
        None => json!({ "type": "compact" }),
    }
    .to_string())
}

fn send(root: &Path, slot: &str, body: &[u8], approval: bool) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let line = value
        .get("line")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if approval {
                let request_id = value
                    .get("request_id")
                    .or_else(|| value.get("requestId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let behavior = value
                    .get("behavior")
                    .and_then(Value::as_str)
                    .unwrap_or("allow");
                let updated = value
                    .get("updatedInput")
                    .cloned()
                    .unwrap_or(Value::Null);
                json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": request_id,
                        "response": {
                            "behavior": behavior,
                            "updatedInput": updated,
                        }
                    }
                })
                .to_string()
            } else {
                String::new()
            }
        });
    // Plain `prompt` / `text` / `message` callers get the same user line the
    // Electron client sends explicitly.
    let line = if line.trim().is_empty() && !approval {
        match user_prompt_from_request(&value) {
            Some(prompt) => pet_scoped_user_line(root, slot, &value, prompt),
            None => line,
        }
    } else {
        line
    };
    if line.trim().is_empty() {
        return Response::error("400 Bad Request", "line or approval fields are required");
    }
    // 7.1-A：记下本次请求之前该 slot 绑定的会话，用来判断是否换会话。
    let previous_session = bound_session_id(slot);
    let requested_session = request_session_id(&value);
    // Persist the user turn before handing it to the agent. The row must exist
    // even when the slot is not running yet (send will then return 409).
    if !approval && persists_history(slot) {
        if let Some(prompt) = user_prompt_from_request(&value) {
            if let Err(error) = persist_user_turn(root, slot, &prompt, requested_session.clone()) {
                eprintln!("[lunac-daemon] persist chat session failed (slot={slot}): {error}");
            }
        }
    }
    // 7.1-A：同一 slot 换到另一个会话 ⇒ 强制重启子进程，清空内存 history。
    // `side` 不落盘：重启只会白白丢掉它的上下文，故跳过（start 路由已按此处理）。
    if !approval && slot != agent::SLOT_SIDE {
        let next_session = requested_session
            .clone()
            .or_else(|| bound_session_id(slot));
        if let Some(next) = next_session {
            restart_slot_for_switched_session(root, slot, previous_session.as_deref(), &next);
        }
    }
    // 同会话内切换内核（CleanCore ↔ HeavyCore）：前端把用户选择映射成
    // `tool_profile` 随请求体下传。非空且与该 slot 当前生效档位不同时，
    // 带着原 session id 重启子进程，让 `LUNAC_TOOL_PROFILE` 真正生效。
    if !approval {
        if let Some(profile) = request_tool_profile(&value) {
            if agent::slot_tool_profile(slot).as_deref() != Some(profile.as_str()) {
                if agent::running_slot(slot) {
                    let session_id = request_session_id(&value)
                        .or_else(|| bound_session_id(slot))
                        .unwrap_or_default();
                    if let Err(error) =
                        agent::restart_slot_with_profile(root, slot, &profile, &session_id)
                    {
                        eprintln!("[lunac-daemon] tool profile restart failed (slot={slot}): {error}");
                    }
                } else {
                    // 还没起进程：只记住档位，下一次 start 直接带上。
                    agent::remember_slot_tool_profile(slot, &profile);
                }
            }
        }
    }
    match agent::send_slot(slot, &line) {
        Ok(()) => Response::ok(json!({ "ok": true, "slot": slot })),
        Err(error) => Response::error("409 Conflict", error),
    }
}

fn chat_dispatch(
    root: &Path,
    method: &str,
    head: &str,
    tail: &str,
    target: &str,
    body: &[u8],
) -> Response {
    if head == "search" {
        if method == "GET" {
            return history_search(root, target);
        }
        return Response::error("404 Not Found", "unknown chat action");
    }
    if tail.is_empty() {
        return match method {
            "GET" => history_list(root),
            "POST" => history_save(root, body),
            _ => Response::error("404 Not Found", "unknown chat action"),
        };
    }
    let mut parts = tail.split('/');
    let Some(id) = parts.next() else {
        return Response::error("400 Bad Request", "history id is required");
    };
    let sub = parts.next().unwrap_or("");
    match (method, sub) {
        ("GET", "") => {
            let session = chat_history::session_json(root, id);
            if session.trim() == "null" {
                return Response::error("404 Not Found", "session_not_found");
            }
            let mut value = parse_json(&session);
            if let (Some(object), Some(resumable)) = (
                value.as_object_mut(),
                resumable_run_for_session(id),
            ) {
                object.insert("resumableRun".to_string(), resumable);
            }
            Response::ok(json!({ "ok": true, "session": value }))
        }
        ("DELETE", "") => {
            // M3：删除父会话前先级联强杀其活跃子代理，避免留下孤儿进程。
            let killed = subagent::global().kill_children_for_parent(root, id);
            match chat_history::delete(root, id) {
                Ok(()) => Response::ok(json!({ "ok": true, "killedChildren": killed })),
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ("GET", "export") => {
            let session = chat_history::session_json(root, id);
            if session.trim() == "null" {
                return Response::error("404 Not Found", "session_not_found");
            }
            let value = parse_json(&session);
            Response::ok(json!({
                "ok": true,
                "export": parse_json(&session_export::export_json(root, &value)),
            }))
        }
        ("GET", "trace") => {
            let session = chat_history::session_json(root, id);
            if session.trim() == "null" {
                return Response::error("404 Not Found", "session_not_found");
            }
            let value = parse_json(&session);
            Response::ok(json!({
                "ok": true,
                "trace": parse_json(&session_export::trace_json(&value)),
            }))
        }
        _ => Response::error("404 Not Found", "unknown chat action"),
    }
}

pub fn history_list(root: &Path) -> Response {
    let mut sessions = parse_json(&chat_history::list_meta_json(root));
    // After a restart the newest turn of a conversation may have been cut off
    // mid-command. `turns` only keeps a completed answer, so without this the
    // window showed "已工作 · 2步" over an empty reply and no way to continue.
    attach_resumable_runs(&mut sessions);
    Response::ok(json!({
        "ok": true,
        "sessions": sessions,
    }))
}

/// `{ runId, sessionId, turn, lastStep, interruptedAt }` for one unfinished run.
fn resumable_run_json(run: &lunac_agent::journal::ResumableRun) -> Value {
    json!({
        "runId": run.run_id,
        "sessionId": run.session_id,
        "turn": run.turn,
        "lastStep": run.last_step,
        "interruptedAt": run.interrupted_at,
        "interruptedPrompt": run.prompt,
        "status": "interrupted",
    })
}

/// Stamp `resumableRun` onto every listed session that still has an unfinished
/// journal run. Sessions that finished (or never ran) stay untouched.
fn attach_resumable_runs(sessions: &mut Value) {
    let Some(list) = sessions.as_array_mut() else {
        return;
    };
    let runs = lunac_agent::journal::resumable_runs();
    if runs.is_empty() {
        return;
    }
    for item in list.iter_mut() {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        let Some(run) = runs.iter().find(|run| run.session_id == id) else {
            continue;
        };
        if let Some(object) = item.as_object_mut() {
            object.insert("resumableRun".to_string(), resumable_run_json(run));
        }
    }
}

/// The same `resumableRun` block for a single session payload.
fn resumable_run_for_session(session_id: &str) -> Option<Value> {
    lunac_agent::journal::resumable_runs()
        .into_iter()
        .find(|run| run.session_id == session_id)
        .map(|run| resumable_run_json(&run))
}

pub fn history_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_history::upsert(root, &value) {
        Ok(()) => {
            // Batch 2 · 需求 2：**真实回合**也要落双快照。以前 `record_turn_snapshot`
            // 只有单测在调，生产里一次都没有 ⇒ 用户点「回滚」永远 404「这一轮没有可用的
            // 快照」、点「分支」必失败。这里在每轮落盘成功后补记一次。
            // 容错：快照写失败只打日志，绝不阻断对话保存（对话本身已经进库了）。
            record_turn_snapshot_best_effort(root, &value);
            Response::ok(json!({ "ok": true }))
        }
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// 每轮对话保存后补记该轮双快照（文件 + 对话）；任何失败只记日志。
///
/// `turn` 取 `chat_history::turn_count`（与「回滚到第 N 轮」同一套计数口径），
/// 文件清单取会话 payload 里的 `modifiedFiles`（编辑工具写入时已经记进台账）。
/// 相对路径按会话 `workspace` 解析（工具入参可能是相对工作区的路径），避免把
/// 快照记到数据根下的同名错误路径、回滚时还原不到真正的文件。
/// `turn < 1`（还没有任何一轮）直接跳过。
fn snapshot_files_for_session(session: &Value) -> Vec<PathBuf> {
    let workspace = session
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    session
        .get("modifiedFiles")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(|raw| {
                    let path = PathBuf::from(raw);
                    if path.is_absolute() {
                        path
                    } else if let Some(workspace) = &workspace {
                        workspace.join(path)
                    } else {
                        path
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn record_turn_snapshot_best_effort(root: &Path, session: &Value) {
    let Some(id) = session.get("id").and_then(Value::as_str) else {
        return;
    };
    let turn = chat_history::turn_count(session);
    if turn < 1 {
        return;
    }
    let files = snapshot_files_for_session(session);
    if let Err(error) =
        agent_checkpoint::record_turn_snapshot(root, id, turn, &files, Some(session))
    {
        eprintln!("[lunac-daemon] 记录第 {turn} 轮双快照失败（{id}）: {error}");
    }
}

pub fn history_search(root: &Path, target: &str) -> Response {
    let query = query_param(target, "q").unwrap_or_default();
    let tags = query_param(target, "tags")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let date = query_param(target, "date");
    let session = query_param(target, "session");
    let task = query_param(target, "task");
    let limit = query_param(target, "limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20);
    let text = chat_history::search_text_filtered(
        root,
        &query,
        &tags,
        date.as_deref(),
        session.as_deref(),
        task.as_deref(),
        limit,
    );
    Response::ok(json!({ "ok": true, "text": text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-daemon-agent-history-{tag}-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    fn user_line(prompt: &str) -> String {
        json!({
            "type": "user",
            "message": { "role": "user", "content": prompt },
        })
        .to_string()
    }

    /// Batch 2 / 用量：一帧带 `usage` 的 `result` 必须落进当日账本，且
    /// `usage::read_range` 能读出非零请求数、命中率与输出 token。
    #[test]
    fn result_frame_appends_usage_record_readable_by_read_range() {
        let root = temp_root("usage-result");
        let before = lunac_core::usage::read_range(&root, &[local_today()], 480);
        assert!(before.is_empty(), "空目录应当没有用量");

        observe_agent_event(
            &root,
            "main",
            &json!({
                "type": "result",
                "subtype": "success",
                "session_id": "usage-session",
                "usage": {
                    "input_tokens": 400,
                    "output_tokens": 250,
                    "reasoning_tokens": 128,
                    "cache_read_input_tokens": 600,
                    "cache_creation_input_tokens": 50,
                },
            })
            .to_string(),
        );

        let today = local_today();
        let days = lunac_core::usage::read_range(&root, &[today.clone()], 480);
        assert_eq!(days.len(), 1, "当日账本应当有一行: {days:?}");
        let day = &days[0];
        assert_eq!(day.date, today);
        assert_eq!(day.turns, 1);
        assert_eq!(day.requests, 1, "一帧 result 记一次请求");
        assert_eq!(day.input, 400);
        assert_eq!(day.output, 250);
        assert_eq!(day.cache_read, 600);
        assert_eq!(day.cache_create, 50);

        // 命中率 = 命中 / (未命中 + 命中 + 写缓存) = 600 / 1050 ≈ 57%。
        let total_input = day.input + day.cache_read + day.cache_create;
        assert!(total_input > 0);
        let hit_percent = day.cache_read * 100 / total_input;
        assert_eq!(hit_percent, 57, "缓存命中率应当非零可算");
        assert_eq!(day.models.len(), 1);
        assert_eq!(day.models[0].model, "", "未配置模型时模型名留空");
        assert_eq!(day.models[0].output, 250);

        // OpenAI 口径：`prompt_tokens` 含缓存，必须减掉避免双计。
        observe_agent_event(
            &root,
            "main",
            &json!({
                "type": "result",
                "usage": {
                    "prompt_tokens": 1000,
                    "completion_tokens": 30,
                    "prompt_tokens_details": { "cached_tokens": 800 },
                },
            })
            .to_string(),
        );
        let days = lunac_core::usage::read_range(&root, &[today.clone()], 480);
        let day = &days[0];
        assert_eq!(day.turns, 2);
        assert_eq!(day.input, 400 + 200, "prompt_tokens 要减去缓存命中部分");
        assert_eq!(day.cache_read, 600 + 800);
        assert_eq!(day.output, 250 + 30);

        // 没带 usage 的 result 不该多记一行。
        observe_agent_event(
            &root,
            "main",
            r#"{"type":"result","subtype":"success"}"#,
        );
        let days = lunac_core::usage::read_range(&root, &[today.clone()], 480);
        assert_eq!(days[0].turns, 2, "无 usage 帧不记账");

        let _ = std::fs::remove_dir_all(&root);
    }

    fn listed(root: &Path) -> Value {
        let response = history_list(root);
        assert_eq!(response.status, "200 OK");
        serde_json::from_str(&response.body).expect("history JSON")
    }

    /// Batch 2C：`POST /api/agent/side/start` 带 `cwd` / `model` / `provider` 时，
    /// 这些值必须被解析并记成该槽位的启动覆盖（前端切模型 + 切工作目录）。
    #[test]
    fn side_start_remembers_model_provider_and_cwd_override() {
        let root = temp_root("side-override");
        let workdir = root.join("workspace");
        std::fs::create_dir_all(&workdir).unwrap();
        agent::remember_slot_launch_override(agent::SLOT_SIDE, agent::SlotLaunchOverride::default());

        let body = json!({
            "sessionId": "side-override-1",
            "cwd": workdir.display().to_string(),
            "model": "gpt-5",
            "provider": "openai",
        })
        .to_string();
        let response = dispatch(
            &root,
            "POST",
            "side/start",
            "/api/agent/side/start",
            body.as_bytes(),
        );
        // 测试机上没有 agent.exe，所以这里只关心「覆盖已经被记下来」；
        // 启动本身报不报错是另一条链路的事。
        assert!(
            response.status == "200 OK" || response.status == "500 Internal Server Error",
            "unexpected status {}: {}",
            response.status,
            response.body
        );

        assert_eq!(
            agent::slot_launch_override(agent::SLOT_SIDE),
            Some(agent::SlotLaunchOverride {
                model: Some("gpt-5".to_string()),
                provider: Some("openai".to_string()),
                cwd: Some(workdir.display().to_string()),
            })
        );

        // 再发一次只带 model 的请求：合并，不能把 cwd / provider 抹掉。
        let body = json!({ "sessionId": "side-override-1", "model": "deepseek-v4" }).to_string();
        let _ = dispatch(
            &root,
            "POST",
            "side/start",
            "/api/agent/side/start",
            body.as_bytes(),
        );
        let merged = agent::slot_launch_override(agent::SLOT_SIDE).expect("override kept");
        assert_eq!(merged.model.as_deref(), Some("deepseek-v4"));
        assert_eq!(merged.provider.as_deref(), Some("openai"));
        assert_eq!(
            merged.cwd.as_deref(),
            Some(workdir.display().to_string().as_str())
        );

        agent::remember_slot_launch_override(agent::SLOT_SIDE, agent::SlotLaunchOverride::default());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn chat0_send_persists_a_session_that_history_lists_immediately() {
        let root = temp_root("chat0");
        slot_session_ids().lock().unwrap().remove("chat0");
        let prompt = "Refactor daemon chat history";

        let body = json!({ "line": user_line(prompt) }).to_string();
        let response = dispatch(
            &root,
            "POST",
            "chat0/send",
            "/api/agent/chat0/send",
            body.as_bytes(),
        );
        // No agent.exe is running in this test, but the user turn must already
        // be durable when send reports that the slot is not started.
        assert_eq!(response.status, "409 Conflict", "{}", response.body);

        let listing = listed(&root);
        let sessions = listing["sessions"].as_array().expect("sessions array");
        assert_eq!(sessions.len(), 1, "the send must create exactly one row");
        let session = &sessions[0];
        assert_eq!(session["title"], prompt);
        assert_eq!(session["messageCount"], 1);
        assert_eq!(session["status"], "running");
        assert!(session["updatedAt"].as_u64().unwrap_or(0) > 0);
        let id = session["id"].as_str().expect("session id").to_string();

        let saved: Value =
            serde_json::from_str(&chat_history::session_json(&root, &id)).expect("saved session");
        assert_eq!(saved["messages"][0]["role"], "user");
        assert_eq!(saved["messages"][0]["content"], prompt);

        // A second prompt on the same slot extends the bound row instead of
        // creating another session, and keeps the first-prompt title.
        let second = json!({ "line": user_line("Add a regression test") }).to_string();
        let _ = dispatch(
            &root,
            "POST",
            "chat0/send",
            "/api/agent/chat0/send",
            second.as_bytes(),
        );
        let listing = listed(&root);
        let sessions = listing["sessions"].as_array().expect("sessions array");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], id);
        assert_eq!(sessions[0]["messageCount"], 2);
        assert_eq!(sessions[0]["title"], prompt);

        let saved: Value =
            serde_json::from_str(&chat_history::session_json(&root, &id)).expect("saved session");
        assert_eq!(saved["messages"][1]["content"], "Add a regression test");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_session_id_and_plain_prompt_are_persisted() {
        let root = temp_root("explicit");
        let body = json!({
            "sessionId": "session-from-electron",
            "prompt": "Plain prompt body without a stream-json line",
        })
        .to_string();
        let response = dispatch(
            &root,
            "POST",
            "main/send",
            "/api/agent/main/send",
            body.as_bytes(),
        );
        assert_eq!(response.status, "409 Conflict", "{}", response.body);

        let listing = listed(&root);
        let sessions = listing["sessions"].as_array().expect("sessions array");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], "session-from-electron");
        assert_eq!(sessions[0]["title"], "Plain prompt body without a stream-json line");
        assert_eq!(sessions[0]["messageCount"], 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    fn slots_listing(root: &Path) -> Value {
        let response = dispatch(root, "GET", "slots", "/api/agent/slots", b"");
        assert_eq!(response.status, "200 OK", "{}", response.body);
        serde_json::from_str(&response.body).expect("slots JSON")
    }

    /// A finished or stopped turn must not leave `status: "running"` behind.
    ///
    /// The daemon only recognised `result` as the end of a turn, so an agent
    /// that finished with `turn_end` / `done` / `error` left the row running and
    /// the history sidebar listed a finished conversation as 运行中. A killed
    /// agent emits no frame at all, so `POST stop` has to settle the row itself.
    ///
    /// Runs on its own slot: `chat0` is bound by `chat0_send_persists_...` and
    /// the binding map is process-wide, so sharing it made that test read this
    /// one's session.
    #[test]
    fn stop_and_terminal_frames_settle_the_stored_status() {
        let root = temp_root("settle");
        let slot = "chat9";
        slot_session_ids().lock().unwrap().remove(slot);
        let body = json!({ "line": user_line("settle the row") }).to_string();
        let send = |root: &Path| {
            let target = format!("/api/agent/{slot}/send");
            let rest = format!("{slot}/send");
            dispatch(root, "POST", &rest, &target, body.as_bytes())
        };
        let _ = send(&root);

        let status_of = |root: &Path| -> String {
            let listing = listed(root);
            listing["sessions"][0]["status"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(status_of(&root), "running", "send marks the row running");

        // Every terminal shape the agent may pick must settle it.
        for line in [
            r#"{"type":"turn_end"}"#,
            r#"{"type":"done"}"#,
            r#"{"type":"error","error":"boom"}"#,
            r#"{"type":"result","subtype":"success"}"#,
            r#"{"type":"agent_stopped"}"#,
        ] {
            let _ = send(&root);
            assert_eq!(status_of(&root), "running");
            observe_agent_event(&root, slot, line);
            assert_eq!(status_of(&root), "completed", "frame {line} must settle the row");
        }

        // A killed agent emits nothing: the stop route must settle it.
        let _ = send(&root);
        assert_eq!(status_of(&root), "running");
        let rest = format!("{slot}/stop");
        let target = format!("/api/agent/{slot}/stop");
        let response = dispatch(&root, "POST", &rest, &target, b"");
        assert_eq!(response.status, "200 OK", "{}", response.body);
        assert_eq!(status_of(&root), "completed", "stop must settle the row");

        slot_session_ids().lock().unwrap().remove(slot);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn slot_names(value: &Value) -> Vec<String> {
        value["slots"]
            .as_array()
            .expect("slots array")
            .iter()
            .filter_map(|item| item["slot"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn slots_lists_fixed_and_known_agent_slots() {
        let root = temp_root("slots");
        let value = slots_listing(&root);
        assert_eq!(value["ok"], true);
        let names = slot_names(&value);
        for fixed in [agent::SLOT_MAIN, agent::SLOT_PET, agent::SLOT_SIDE] {
            assert!(names.iter().any(|name| name == fixed), "missing {fixed}");
        }
        for item in value["slots"].as_array().expect("slots array") {
            assert!(
                item["running"].is_boolean(),
                "running must be a boolean: {}",
                item["running"]
            );
        }

        // Only GET is the slots surface; other methods stay unknown actions.
        let response = dispatch(&root, "POST", "slots", "/api/agent/slots", b"{}");
        assert_eq!(response.status, "404 Not Found", "{}", response.body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compact_line_accepts_empty_and_focus_bodies() {
        assert_eq!(
            compact_line(b"").expect("empty body"),
            json!({ "type": "compact" }).to_string()
        );
        assert_eq!(
            compact_line(b"{}").expect("empty object"),
            json!({ "type": "compact" }).to_string()
        );
        // 纯空白 focus 等同于没给：不能把空字符串塞给 core-agent。
        assert_eq!(
            compact_line(br#"{"focus":"   "}"#).expect("blank focus"),
            json!({ "type": "compact" }).to_string()
        );
        assert_eq!(
            compact_line(r#"{"focus":"  todo 列表 "}"#.as_bytes()).expect("focus"),
            json!({ "type": "compact", "focus": "todo 列表" }).to_string()
        );
        assert!(compact_line(b"not json").is_err());
    }

    #[test]
    fn compact_route_reports_idle_status_when_no_live_slot() {
        let root = temp_root("compact");
        // F3：没有跑起来的 core-agent 时不再 409 —— 空闲是正常状态，返回
        // 结构化 `status: "idle"`。前端只在上下文面板里就地显示，绝不往对话流
        // 里插一条假的「上下文压缩失败」助手气泡。
        let response = dispatch(
            &root,
            "POST",
            "chat0/compact",
            "/api/agent/chat0/compact",
            r#"{"focus":"最近对话"}"#.as_bytes(),
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("idle JSON");
        assert_eq!(value["ok"], true, "value={value}");
        assert_eq!(value["status"], "idle");
        assert_eq!(value["idle"], true);
        assert_eq!(value["dispatched"], false);
        assert!(value["message"].as_str().is_some_and(|m| !m.is_empty()));

        // 坏 body 先在解析层挡住，不当作「已经发给 agent」。
        let response = dispatch(
            &root,
            "POST",
            "chat0/compact",
            "/api/agent/chat0/compact",
            b"{oops",
        );
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn network_refresh_succeeds_for_a_stopped_slot_and_registers_it() {
        let root = temp_root("refresh");
        let response = dispatch(
            &root,
            "POST",
            "chat0/network-refresh",
            "/api/agent/chat0/network-refresh",
            b"",
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("refresh JSON");
        assert_eq!(value["ok"], true);
        assert_eq!(value["slot"], "chat0");
        assert_eq!(value["refreshed"], true);

        let names = slot_names(&slots_listing(&root));
        assert!(
            names.iter().any(|name| name == "chat0"),
            "network-refresh must register chat0: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn side_and_pet_sends_do_not_pollute_history() {
        let root = temp_root("side-pet");
        for slot in ["side", "pet"] {
            let body = json!({ "line": user_line("transient helper turn") }).to_string();
            let target = format!("/api/agent/{slot}/send");
            let rest = format!("{slot}/send");
            let response = dispatch(&root, "POST", &rest, &target, body.as_bytes());
            assert_eq!(response.status, "409 Conflict", "{}", response.body);
        }
        let listing = listed(&root);
        assert_eq!(listing["sessions"].as_array().expect("sessions").len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn subagent_worktrees_route_reports_empty_slice_and_metrics() {
        let root = temp_root("subagent-worktrees");
        let parent = format!("worktrees-parent-{}", now_millis());
        let target = format!("/api/agent/subagents/worktrees?parentSessionId={parent}");
        let response = dispatch(&root, "GET", "subagents/worktrees", &target, b"");
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("worktrees JSON");
        assert_eq!(value["ok"], true);
        assert!(value["items"].as_array().expect("items array").is_empty());
        // The metrics block reuses `WorktreeMetricsSnapshot` (camelCase keys).
        assert!(value["metrics"]["worktreeCreateMs"].is_u64());
        assert!(value["metrics"]["mergeCleanCount"].is_u64());
        assert!(value["metrics"]["mergeConflictCount"].is_u64());
        assert!(value["metrics"]["orphanWorktreeReclaimed"].is_u64());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_item_maps_conflicts_and_merge_status() {
        let record = subagent::SubagentRecord {
            child_id: "sub-conflict".to_string(),
            parent_session_id: "parent-conflict".to_string(),
            role: "worker".to_string(),
            profile: subagent::SubagentProfile::CodingWorker,
            workspace_mode: subagent::WorkspaceMode::Worktree,
            pid: 4242,
            state: subagent::SubagentState::Completed,
            started_at_ms: 1,
            finished_at_ms: 2,
            elapsed_ms: 1,
            timeout_secs: 30,
            budget_tokens: 0,
            exit_code: Some(0),
            summary: String::new(),
            error: String::new(),
            worktree_path: "D:/lunac/cache/worktrees/sub-conflict".to_string(),
        };
        let trace = json!({
            "type": "worktree_merge",
            "childId": "sub-conflict",
            "ok": false,
            "appliedFiles": ["src/clean.rs"],
            "conflicts": [{
                "path": "src/lib.rs",
                "reason": "overlapping_edits",
                "baseSha256": "base",
                "oursSha256": "ours",
                "theirsSha256": "theirs"
            }],
            "error": "",
        });
        let item = worktree_item(&record, Some(&trace));
        assert_eq!(item["workspaceMode"], "worktree");
        assert_eq!(item["mergeStatus"], "conflict");
        assert_eq!(item["changedFiles"].as_array().expect("changed").len(), 2);
        assert_eq!(item["conflicts"][0]["path"], "src/lib.rs");
        assert_eq!(item["conflicts"][0]["reason"], "overlapping_edits");
        assert_eq!(item["conflicts"][0]["childId"], "sub-conflict");

        // A clean merge becomes 已合并; an inherit child stays readonly.
        let clean = json!({
            "type": "worktree_merge",
            "childId": "sub-conflict",
            "ok": true,
            "appliedFiles": ["src/clean.rs"],
            "conflicts": [],
            "error": "",
        });
        let merged = worktree_item(&record, Some(&clean));
        assert_eq!(merged["mergeStatus"], "merged");
        assert_eq!(merged["conflicts"].as_array().expect("conflicts").len(), 0);

        let mut readonly = record.clone();
        readonly.workspace_mode = subagent::WorkspaceMode::Inherit;
        readonly.state = subagent::SubagentState::Running;
        let readonly_item = worktree_item(&readonly, None);
        assert_eq!(readonly_item["workspaceMode"], "readonly");
        assert_eq!(readonly_item["mergeStatus"], "readonly");
    }

    #[test]
    fn subagent_worktrees_route_reads_merge_trace_for_a_child() {
        let root = temp_root("worktrees-trace");
        let logs = lunac_core::paths::logs_dir(&root);
        std::fs::create_dir_all(&logs).expect("logs dir");
        let trace = json!({
            "type": "worktree_merge",
            "childId": "sub-child",
            "ok": true,
            "appliedFiles": ["a.txt"],
            "conflicts": [],
            "error": "",
        });
        std::fs::write(
            logs.join("subagent-trace.jsonl"),
            format!("{trace}\n"),
        )
        .expect("write trace");
        // The pure trace reader keeps the newest entry per child id.
        let traces = worktree_merge_trace(&root);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces["sub-child"]["ok"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn subagent_metrics_route_reports_a_parent_slice() {
        let root = temp_root("subagent-metrics");
        let parent = format!("metrics-parent-{}", now_millis());
        let target = format!("/api/agent/subagents/metrics?parentSessionId={parent}");
        let response = dispatch(&root, "GET", "subagents/metrics", &target, b"");
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("metrics JSON");
        assert_eq!(value["ok"], true);
        assert_eq!(value["metrics"]["activeCount"], 0);
        assert_eq!(value["metrics"]["totalSpawned"], 0);
        assert_eq!(value["metrics"]["completedCount"], 0);
        assert_eq!(value["metrics"]["timeoutCount"], 0);
        assert_eq!(value["metrics"]["killedCount"], 0);
        assert_eq!(value["metrics"]["maxConcurrentObserved"], 0);
        assert!(value["metrics"]["children"]
            .as_array()
            .expect("children array")
            .is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// M7: the resilience metrics route must expose every counter the gate
    /// scrapes, and a mid-turn steer must be accepted (and counted) even when
    /// the slot is not running, so the daemon can report the attempt.
    #[test]
    fn runtime_metrics_and_steer_report_m7_fields() {
        let root = temp_root("m7-runtime");
        // Seed a journal with non-default M7 counters to prove the route reads
        // the persisted values rather than only echoing defaults.
        let db_path = root.join("state").join("chat.db");
        let journal = turn_journal::Journal::open(&db_path).expect("open journal");
        journal
            .inc_metric("stream_reconnect_count", 3)
            .expect("inc reconnect");
        journal
            .inc_metric("stream_reconnect_success_count", 2)
            .expect("inc reconnect success");
        journal
            .inc_metric("turn_resume_count", 1)
            .expect("inc resume");
        journal
            .set_metric("recovery_latency_ms", 42)
            .expect("set recovery latency");
        journal
            .inc_metric("duplicate_tool_call_blocked", 4)
            .expect("inc duplicate");
        journal
            .inc_metric("unclean_exit_count", 1)
            .expect("inc unclean");
        drop(journal);

        let response = dispatch(
            &root,
            "GET",
            "runtime/metrics",
            "/api/agent/runtime/metrics",
            b"",
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let metrics: Value = serde_json::from_str(&response.body).expect("metrics JSON");
        assert_eq!(metrics["ok"], true);
        assert_eq!(metrics["stream_reconnect_count"], 3);
        assert_eq!(metrics["stream_reconnect_success_count"], 2);
        assert_eq!(metrics["turn_resume_count"], 1);
        assert_eq!(metrics["recovery_latency_ms"], 42);
        assert_eq!(metrics["duplicate_tool_call_blocked"], 4);
        assert_eq!(metrics["unclean_exit_count"], 1);
        assert_eq!(metrics["mid_turn_steer_count"], 0);
        assert_eq!(metrics["steer_apply_latency_ms"], 0);
        assert_eq!(metrics["unfinished_runs_count"], 0);

        // Steer must succeed (ok:true) and record the metric even though no
        // agent process is attached, so `delivered` is false but counted.
        let steer_body = json!({ "message": "focus on the failing test" }).to_string();
        let steer = dispatch(
            &root,
            "POST",
            "main/steer",
            "/api/agent/main/steer",
            steer_body.as_bytes(),
        );
        assert_eq!(steer.status, "200 OK", "{}", steer.body);
        let steer_json: Value = serde_json::from_str(&steer.body).expect("steer JSON");
        assert_eq!(steer_json["ok"], true);
        assert_eq!(steer_json["slot"], "main");
        assert!(steer_json["steer_apply_latency_ms"].is_u64());

        // The steer counter is now visible through the metrics route.
        let after = dispatch(
            &root,
            "GET",
            "runtime/metrics",
            "/api/agent/runtime/metrics",
            b"",
        );
        let after_json: Value = serde_json::from_str(&after.body).expect("metrics JSON");
        assert_eq!(after_json["mid_turn_steer_count"], 1);

        // An empty steering message is rejected before it can reach a live run.
        let empty = dispatch(
            &root,
            "POST",
            "main/steer",
            "/api/agent/main/steer",
            b"{}",
        );
        assert_eq!(empty.status, "400 Bad Request", "{}", empty.body);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn subagent_spawn_rejects_depth_one() {
        let root = temp_root("subagent-depth");
        let body = json!({
            "parentSessionId": "depth-parent",
            "role": "worker",
            "prompt": "nested spawn must be refused",
            "profile": "coding_worker",
            "depth": 1,
        })
        .to_string();
        let response = dispatch(
            &root,
            "POST",
            "subagents/spawn",
            "/api/agent/subagents/spawn",
            body.as_bytes(),
        );
        assert_eq!(response.status, "400 Bad Request", "{}", response.body);
        let value: Value = serde_json::from_str(&response.body).expect("spawn error JSON");
        assert_eq!(value["ok"], false);
        assert!(
            value["error"]
                .as_str()
                .unwrap_or("")
                .contains("max subagent recursion depth (1) reached"),
            "unexpected error: {}",
            value["error"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn m8_gate_root(tag: &str) -> PathBuf {
        let base = std::env::var("LUNAC_M8_GATE_ROOT")
            .unwrap_or_else(|_| r"D:\Lunac-3\m8-gate".to_string());
        let candidate = PathBuf::from(base).join(format!(
            "daemon-m8-{}-{}-{tag}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&candidate);
        if std::fs::create_dir_all(&candidate).is_ok() {
            return candidate;
        }
        let fallback = std::env::temp_dir().join(format!(
            "lunac-daemon-m8-{}-{}-{tag}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&fallback);
        std::fs::create_dir_all(&fallback).expect("create fallback M8 gate root");
        fallback
    }

    /// Batch 2 · 需求 2：真实的 `POST /api/chat/history` 落盘路径必须自己记回合双快照，
    /// 随后 rewind 才能把文件真还原回去（不再依赖单测手动 `record_turn_snapshot`）。
    #[test]
    fn history_save_records_snapshot_and_rewind_restores_files() {
        let root = m8_gate_root("history-save-rewind");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let file = workspace.join("demo.txt");
        let session_id = "history-save-session";
        let now = now_millis();
        let mut messages: Vec<Value> = Vec::new();

        for turn in 1u64..=2 {
            std::fs::write(&file, format!("turn-{turn}\n")).expect("write workspace file");
            messages.push(json!({"role": "user", "content": format!("question {turn}")}));
            messages.push(json!({"role": "assistant", "content": format!("answer {turn}")}));
            let session = json!({
                "id": session_id,
                "title": "history save snapshot",
                "createdAt": now,
                "updatedAt": now_millis(),
                "workspace": workspace.to_string_lossy(),
                "status": "completed",
                // 相对工作区的路径也必须解析到 workspace/demo.txt，而不是数据根。
                "modifiedFiles": ["demo.txt"],
                "messages": messages.clone(),
            });
            let save = dispatch(
                &root,
                "POST",
                "history",
                "/api/chat/history",
                session.to_string().as_bytes(),
            );
            assert_eq!(save.status, "200 OK", "{}", save.body);
            let snapshot = lunac_agent::checkpoint::latest_turn_snapshot(&root, session_id, turn)
                .expect("history_save must record the turn snapshot");
            assert_eq!(snapshot.files.len(), 1);
            assert!(snapshot.files[0].existed);
            assert_eq!(
                std::path::Path::new(&snapshot.files[0].path),
                file.as_path(),
                "relative modifiedFiles must resolve against session workspace"
            );
        }

        // 外部把文件改掉，再回滚到第 1 轮：文件与对话都必须回到 turn 1。
        std::fs::write(&file, "turn-2-follow-up-edit\n").unwrap();
        let rest = format!("session/{session_id}/rewind");
        let target = format!("/api/agent/{rest}");
        let body = json!({"turn": 1, "mode": "both"}).to_string();
        let rewind = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(rewind.status, "200 OK", "{}", rewind.body);
        let value: Value = serde_json::from_str(&rewind.body).expect("rewind JSON");
        assert_eq!(value["ok"], true);
        assert_eq!(value["filesRestored"], 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "turn-1\n");
        let restored: Value =
            serde_json::from_str(&chat_history::session_json(&root, session_id)).unwrap();
        assert_eq!(chat_history::turn_count(&restored), 1);
        assert_eq!(message_count(&restored), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// M8 gate experiment 3: three turns editing four files, dry-run preview,
    /// rewind(mode=both) to turn 1 (byte-exact + pre-rewind backup + <300 ms),
    /// then fork an independent session cloned from turn 1.
    #[test]
    fn dual_snapshot_rewind_and_fork_restore_files_and_chat() {
        let root = m8_gate_root("rewind-fork");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let session_id = "m8-rewind-session";
        let files: Vec<PathBuf> = (0..4)
            .map(|index| workspace.join(format!("src-{index}.txt")))
            .collect();
        let mut expected_turn1: Vec<String> = Vec::new();
        let now = now_millis();
        let mut chat = json!({
            "id": session_id,
            "title": "M8 dual snapshot",
            "createdAt": now,
            "updatedAt": now,
            "messages": [],
        });

        for turn in 1u64..=3 {
            let contents: Vec<String> = (0..4)
                .map(|index| format!("turn-{turn}-file-{index}\nsecond-line-{turn}\n"))
                .collect();
            for (file, content) in files.iter().zip(contents.iter()) {
                std::fs::write(file, content).expect("write workspace file");
            }
            if turn == 1 {
                expected_turn1 = contents;
            }
            if let Some(messages) = chat["messages"].as_array_mut() {
                messages.push(json!({"role": "user", "content": format!("turn {turn}")}));
                messages.push(json!({"role": "assistant", "content": format!("answer {turn}")}));
            }
            chat["updatedAt"] = json!(now_millis());
            chat_history::upsert(&root, &chat).expect("seed chat session");
            lunac_agent::checkpoint::record_turn_snapshot(
                &root,
                session_id,
                turn,
                &files,
                Some(&chat),
            )
            .expect("record turn snapshot");
        }

        // dryRun preview: the file list and chat truncation are reported without touching disk.
        let rest = format!("session/{session_id}/rewind");
        let target = format!("/api/agent/{rest}");
        let dry_body = json!({"turn": 1, "mode": "both", "dryRun": true}).to_string();
        let dry = dispatch(&root, "POST", &rest, &target, dry_body.as_bytes());
        assert_eq!(dry.status, "200 OK", "{}", dry.body);
        let dry_value: Value = serde_json::from_str(&dry.body).expect("dry run JSON");
        assert_eq!(dry_value["dryRun"], true);
        assert_eq!(dry_value["changedFiles"], 4);
        assert_eq!(dry_value["files"].as_array().unwrap().len(), 4);
        assert!(dry_value["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["changed"] == true));
        assert_eq!(dry_value["chat"]["currentTurns"], 3);
        assert_eq!(dry_value["chat"]["targetTurns"], 1);
        assert_eq!(dry_value["chat"]["messagesRemoved"], 4);
        for (index, file) in files.iter().enumerate() {
            assert_eq!(
                std::fs::read_to_string(file).unwrap(),
                format!("turn-3-file-{index}\nsecond-line-3\n"),
                "dryRun must not mutate files"
            );
        }

        // Real rewind: pre-rewind backup first, then byte-exact restore + chat truncation.
        let body = json!({"turn": 1, "mode": "both"}).to_string();
        let rewind = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(rewind.status, "200 OK", "{}", rewind.body);
        let rewind_value: Value = serde_json::from_str(&rewind.body).expect("rewind JSON");
        assert_eq!(rewind_value["ok"], true);
        assert_eq!(rewind_value["filesRestored"], 4);
        let restore_ms = rewind_value["rewind_restore_ms"].as_u64().unwrap_or(u64::MAX);
        assert!(restore_ms < 300, "rewind_restore_ms={restore_ms} must be < 300");
        let backup = PathBuf::from(
            rewind_value["preRewindBackup"]
                .as_str()
                .expect("preRewindBackup path"),
        );
        assert!(backup.exists(), "pre-rewind backup must exist: {}", backup.display());

        for (index, file) in files.iter().enumerate() {
            let restored = std::fs::read_to_string(file).unwrap();
            assert_eq!(restored, expected_turn1[index], "file {index} byte-for-byte");
            assert_eq!(
                lunac_agent::checkpoint::file_sha256(file).as_deref(),
                Some(lunac_agent::checkpoint::sha256_bytes(expected_turn1[index].as_bytes()).as_str()),
                "file {index} SHA-256"
            );
        }

        let restored_chat: Value = serde_json::from_str(&chat_history::session_json(&root, session_id))
            .expect("restored chat");
        assert_eq!(chat_history::turn_count(&restored_chat), 1);
        assert_eq!(message_count(&restored_chat), 2);

        let snapshots_dir =
            lunac_agent::checkpoint::snapshot_session_dir(&root, session_id).join("snapshots");
        let has_backup = std::fs::read_dir(&snapshots_dir)
            .unwrap()
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("pre-rewind")
            });
        assert!(has_backup, "pre-rewind manifest must be persisted");

        // Fork from turn 1: independent clone of chat + checkpoint state.
        let rest = format!("session/{session_id}/fork");
        let target = format!("/api/agent/{rest}");
        let body = json!({"turn": 1}).to_string();
        let fork = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(fork.status, "200 OK", "{}", fork.body);
        let fork_value: Value = serde_json::from_str(&fork.body).expect("fork JSON");
        let fork_id = fork_value["sessionId"].as_str().expect("fork session id");
        assert_ne!(fork_id, session_id, "fork must be a distinct session");
        assert_eq!(fork_value["turns"], 1);
        assert_eq!(fork_value["messageCount"], 2);
        assert!(fork_value["checkpointFilesCopied"].as_u64().unwrap_or(0) >= 1);
        let forked: Value = serde_json::from_str(&chat_history::session_json(&root, fork_id))
            .expect("forked chat");
        assert_eq!(forked["id"], fork_id);
        assert_eq!(forked["forkedFrom"], session_id);
        assert_eq!(forked["forkTurn"], 1);
        assert_eq!(chat_history::turn_count(&forked), 1);
        assert!(lunac_agent::checkpoint::latest_turn_snapshot(&root, fork_id, 1).is_ok());

        // Mutating the fork must not touch the source session.
        let mut fork_changed = forked.clone();
        if let Some(messages) = fork_changed["messages"].as_array_mut() {
            messages.push(json!({"role": "user", "content": "fork-only turn"}));
        }
        chat_history::upsert(&root, &fork_changed).expect("mutate fork");
        let source_after: Value = serde_json::from_str(&chat_history::session_json(&root, session_id))
            .expect("source after fork mutation");
        assert_eq!(chat_history::turn_count(&source_after), 1);
        assert_eq!(message_count(&source_after), 2);

        println!(
            "M8 rewind-gate: files={} restore_ms={restore_ms} fork={fork_id} snapshots_copied={}",
            files.len(),
            fork_value["checkpointFilesCopied"].as_u64().unwrap_or(0)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Batch 2 · 需求 2：没有回合文件快照的老会话（历史会话 / 纯问答轮次）也必须能
    /// 回滚对话与分支，不再 404「这一轮没有可用的快照」。
    #[test]
    fn rewind_and_fork_work_without_turn_snapshots() {
        let root = m8_gate_root("no-snapshot-rewind-fork");
        let session_id = "legacy-no-snapshot";
        // 三轮纯问答：一个文件都没改过 ⇒ `record_turn_snapshot` 从未被调用。
        let mut messages: Vec<Value> = Vec::new();
        for turn in 1u64..=3 {
            messages.push(json!({"role": "user", "content": format!("问题 {turn}")}));
            messages.push(json!({"role": "assistant", "content": format!("回答 {turn}")}));
            // `turns` 是回合计数的另一套口径；这里显式带上让 `turn_count` 稳定。
            let chat = json!({
                "id": session_id,
                "title": "legacy",
                "createdAt": 1,
                "updatedAt": now_millis(),
                "messages": messages.clone(),
                "turns": (1..=turn).map(|n| json!({"turn": n})).collect::<Vec<_>>(),
            });
            chat_history::upsert(&root, &chat).expect("seed legacy session");
        }
        assert!(
            lunac_agent::checkpoint::latest_turn_snapshot(&root, session_id, 1).is_err(),
            "前提：这一轮确实没有任何快照"
        );

        // ① `rewind(chat_only)` 不得被缺文件快照挡住。
        let rest = format!("session/{session_id}/rewind");
        let target = format!("/api/agent/{rest}");
        let body = json!({"turn": 1, "mode": "chat_only"}).to_string();
        let rewind = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(rewind.status, "200 OK", "{}", rewind.body);
        let rewind_value: Value = serde_json::from_str(&rewind.body).expect("rewind JSON");
        assert_eq!(rewind_value["ok"], true);
        assert_eq!(rewind_value["filesRestored"], 0, "没有文件快照就没有文件可还原");
        let after: Value =
            serde_json::from_str(&chat_history::session_json(&root, session_id)).expect("after");
        assert_eq!(chat_history::turn_count(&after), 1, "对话必须截断回第 1 轮");
        assert_eq!(message_count(&after), 2);

        // ② `fork` 同样不 404，基于 chat_history 截断出独立分支会话。
        let rest = format!("session/{session_id}/fork");
        let target = format!("/api/agent/{rest}");
        let body = json!({"turn": 1}).to_string();
        let fork = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(fork.status, "200 OK", "{}", fork.body);
        let fork_value: Value = serde_json::from_str(&fork.body).expect("fork JSON");
        let fork_id = fork_value["sessionId"].as_str().expect("fork session id");
        assert_ne!(fork_id, session_id);
        assert_eq!(fork_value["turns"], 1);
        let forked: Value = serde_json::from_str(&chat_history::session_json(&root, fork_id))
            .expect("forked chat");
        assert_eq!(forked["forkedFrom"], session_id);
        assert_eq!(chat_history::turn_count(&forked), 1);
        assert_eq!(message_count(&forked), 2);

        // ③ `files_only` 仍然必须 404（没有文件基线就真的没东西可还原）。
        let rest = format!("session/{session_id}/rewind");
        let target = format!("/api/agent/{rest}");
        let body = json!({"turn": 1, "mode": "files_only"}).to_string();
        let files_only = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        assert_eq!(files_only.status, "404 Not Found", "{}", files_only.body);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 7.1-A：同一个 slot 换到另一个 session_id 必须被识别为「换会话」（要重启子进程
    /// 清空内存 history）；首次绑定、同一会话的后续提问不得误触发重启。
    #[test]
    fn session_switch_detection_only_fires_on_a_different_bound_session() {
        assert!(!session_switched_slot(None, "new-session"));
        assert!(!session_switched_slot(Some("   "), "new-session"));
        assert!(!session_switched_slot(Some("s1"), "s1"));
        assert!(session_switched_slot(Some("s1"), "s2"));
        // 同一 slot 的新会话：绑定后旧会话的 id 不再被复用。
        let slot = "chat7";
        slot_session_ids().lock().unwrap().remove(slot);
        assert!(bound_session_id(slot).is_none());
        bind_session_id(slot, "session-a");
        assert!(session_switched_slot(bound_session_id(slot).as_deref(), "session-b"));
        slot_session_ids().lock().unwrap().remove(slot);
    }

    /// 2.7-A：`POST /api/agent/interrupt-active` 必须把 running / waiting_approval
    /// 的会话收敛成 interrupted，并把 resumableRun（runId / lastStep / interruptedAt /
    /// interruptedPrompt）落到会话 + 返回体里，不再残留任何 live 状态。
    #[test]
    fn interrupt_active_settles_live_sessions_and_keeps_resumable_run() {
        let root = temp_root("interrupt-active-route");
        // 1) 两个活跃会话（一个 running、一个 waiting_approval）。
        for (id, status) in [("live-running", "running"), ("live-waiting", "waiting_approval")] {
            chat_history::upsert(
                &root,
                &json!({
                    "id": id,
                    "title": id,
                    "createdAt": 1,
                    "updatedAt": 1,
                    "status": status,
                    "messages": [{ "role": "user", "content": "继续处理" }],
                }),
            )
            .expect("seed session");
        }
        // 2) turn_journal 里有一条仍标 running 的 run。
        let db_path = root.join("state").join("chat.db");
        let journal = turn_journal::Journal::open(&db_path).expect("open journal");
        journal
            .begin_run("run-live", "live-running", 2, r#"{"prompt_head":"重建索引"}"#)
            .expect("begin run");
        journal
            .append_event(
                "run-live",
                "running",
                "tool_use",
                r#"{"name":"Grep","text":"index rebuild"}"#,
            )
            .expect("append event");
        drop(journal);

        let response = dispatch(
            &root,
            "POST",
            "interrupt-active",
            "/api/agent/interrupt-active",
            b"{}",
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let body: Value = serde_json::from_str(&response.body).expect("interrupt JSON");
        assert_eq!(body["ok"], true);
        let runs = body["interruptedRuns"].as_array().expect("interruptedRuns");
        assert_eq!(runs.len(), 1, "{}", response.body);
        assert_eq!(runs[0]["runId"], "run-live");
        assert_eq!(runs[0]["sessionId"], "live-running");
        assert_eq!(runs[0]["lastStep"], "Grep", "{}", runs[0]);
        assert_eq!(runs[0]["interruptedPrompt"], "重建索引");
        assert!(runs[0]["interruptedAt"].as_u64().unwrap_or(0) > 0);

        // chat.db：没有任何会话还停在 live 状态。
        let listing = listed(&root);
        for session in listing["sessions"].as_array().expect("sessions") {
            let status = session["status"].as_str().unwrap_or("");
            assert!(
                status != "running" && status != "waiting_approval",
                "interrupt-active 后不得残留 live 状态：{session}"
            );
        }
        let interrupted: Value =
            serde_json::from_str(&chat_history::session_json(&root, "live-running")).unwrap();
        assert_eq!(interrupted["status"], "interrupted");
        assert_eq!(interrupted["resumableRun"]["runId"], "run-live");
        assert_eq!(interrupted["resumableRun"]["interruptedPrompt"], "重建索引");
        let waiting: Value =
            serde_json::from_str(&chat_history::session_json(&root, "live-waiting")).unwrap();
        assert_eq!(waiting["status"], "interrupted");

        // turn_journal：run 从 running 翻到 suspended（可恢复）。
        let journal = turn_journal::Journal::open(&db_path).expect("reopen journal");
        assert!(journal.unfinished_runs().unwrap().iter().all(|run| run.state != "running"));

        // 幂等：第二次没有活的 run 可收口。
        let again = dispatch(
            &root,
            "POST",
            "interrupt-active",
            "/api/agent/interrupt-active",
            b"{}",
        );
        let again_json: Value = serde_json::from_str(&again.body).expect("again JSON");
        assert_eq!(again_json["sessionsInterrupted"], 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 2.3-A：两个并行 slot（chat0 / chat1）交错收尾时，各自的 session 状态严格隔离。
    #[test]
    fn two_slots_finalizing_interleaved_do_not_touch_each_other() {
        let root = temp_root("two-slot-finalize");
        // chat5 / chat6：专门避开 chat0（另一个单测的战位）与 chat9。
        for slot in ["chat5", "chat6"] {
            slot_session_ids().lock().unwrap().remove(slot);
        }
        let turn = |slot: &str, prompt: &str| {
            let body = json!({ "line": user_line(prompt) }).to_string();
            let rest = format!("{slot}/send");
            let target = format!("/api/agent/{slot}/send");
            let _ = dispatch(&root, "POST", &rest, &target, body.as_bytes());
        };
        turn("chat5", "session A question");
        turn("chat6", "session B question");
        let a = bound_session_id("chat5").expect("chat5 bound");
        let b = bound_session_id("chat6").expect("chat6 bound");
        assert_ne!(a, b, "两个 slot 必须绑定各自独立的 session");

        // chat5 先结束收尾。
        observe_agent_event(&root, "chat5", r#"{"type":"result","subtype":"success"}"#);
        let status_of = |id: &str| -> String {
            let session: Value =
                serde_json::from_str(&chat_history::session_json(&root, id)).unwrap();
            session["status"].as_str().unwrap_or_default().to_string()
        };
        assert_eq!(status_of(&a), "completed");
        assert_eq!(status_of(&b), "running", "chat5 收尾不得把 chat6 标成已完成");

        // chat6 随后收尾，两者互不影响。
        observe_agent_event(&root, "chat6", r#"{"type":"result","subtype":"success"}"#);
        assert_eq!(status_of(&b), "completed");
        assert_eq!(status_of(&a), "completed");
        for slot in ["chat5", "chat6"] {
            slot_session_ids().lock().unwrap().remove(slot);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
