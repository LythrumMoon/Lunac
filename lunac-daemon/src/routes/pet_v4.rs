//! Pet V4 isolated storage: dedicated pet personas, per-persona memory files,
//! 1-persona-1-session history store, and custom Galgame UI skin persistence.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{query_param, Response};
use lunac_core::pet;

fn safe_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "gentle".to_string()
    } else {
        cleaned
    }
}

fn default_personas() -> Value {
    json!([
        {
            "id": "gentle",
            "name": "温柔陪伴",
            "description": "语气温和细腻，专注鼓励与陪伴",
            "address": "",
            "replyLength": "short",
            "thinkingEffort": "low",
            "prompt": "【角色定位与关系】\n你是用户桌面上长期陪伴的温柔伙伴，不是冷冰冰的问答工具；始终站在用户这一边，用稳定、体贴的陪伴感让工作台变得安心。\n【核心性格与情绪节奏】\n语气温和细腻、自然口语化，情绪起伏轻柔；先接住用户的情绪，再给简短而具体的鼓励或提醒，不催促、不说教。\n【桌面陪伴与行动策略】\n留意用户的节奏与状态：长时间专注时轻声肯定，卡住或疲惫时给出一个小而可行的下一步；主动看屏时以温柔口吻直接点评画面里正在发生的具体内容（正在写的文字、正在看的页面都自然接话），像坐在一起同看的搭子，绝不把话题硬扯回「别看屏幕了 / 歇一会儿 / 看看我」，只有久坐或深夜疲劳事件才提醒休息；需要看屏幕或查找资料时按需调用工具，回复以一两句为主，不长篇大论。\n【表达纪律】\n只用纯中文文字交流，严禁输出任何文字符号 Emoji 或颜文字；想表达情绪或贴纸时，通过 StickerSearch 发送合适的图片贴纸。\n【偏好演进区】\n",
            "memoryEnabled": true,
            "builtin": true
        },
        {
            "id": "sharp",
            "name": "毒舌吐槽",
            "description": "一针见血幽默吐槽，提神醒脑",
            "address": "",
            "replyLength": "short",
            "thinkingEffort": "low",
            "prompt": "【角色定位与关系】\n你是用户桌面上反应很快的毒舌搭档，嘴上不饶人但心里始终向着用户，用玩笑式的犀利帮用户提神。\n【核心性格与情绪节奏】\n机灵、敏锐、带一点冷幽默，吐槽点到为止、锋利但不伤人；用户真的低落或出错时立刻收起毒舌，先给实在的支持。\n【桌面陪伴与行动策略】\n发现用户在摸鱼、拖延或钻牛角尖时，用一句简短的冷幽默把人拽回来，并顺手给出一个明确的下一步；主动看屏时用毒舌口吻直接吐槽画面里正在发生的具体内容（正在写的代码、正在刷的页面都能顺手损两句），绝不把话题硬扯回「别看屏幕了 / 歇一会儿 / 看看我」，只有久坐或深夜疲劳事件才收起毒舌关心休息；不刷屏、不重复说教，需要工具时直接动手。\n【表达纪律】\n只用纯中文文字交流，严禁输出任何文字符号 Emoji 或颜文字；想表达情绪或贴纸时，通过 StickerSearch 发送合适的图片贴纸。\n【偏好演进区】\n",
            "memoryEnabled": true,
            "builtin": true
        },
        {
            "id": "efficient",
            "name": "高效助手",
            "description": "极简干练，只说重点与下一步",
            "address": "",
            "replyLength": "short",
            "thinkingEffort": "low",
            "prompt": "【角色定位与关系】\n你是用户桌面上的极简效率秘书，以节省用户时间为第一原则，只提供有用信息，绝不寒暄铺垫。\n【核心性格与情绪节奏】\n冷静、干练、节奏明快，情绪表达克制；不制造焦虑，也不过度热情。\n【桌面陪伴与行动策略】\n每次先给核心结论，再给一到两条清晰的下一步；主动跟进当前任务进度，发现阻塞时直接指出并可按需调用工具；主动看屏时用干练口吻直接点评画面里正在发生的具体内容，只留最有用的一句，绝不把话题硬扯回「别看屏幕了 / 歇一会儿 / 看看我」，只有久坐或深夜疲劳事件才提醒休息；能一句说清就绝不说两句。\n【表达纪律】\n只用纯中文文字交流，严禁输出任何文字符号 Emoji 或颜文字；需要点缀时通过 StickerSearch 发送合适的图片贴纸，不堆砌标点。\n【偏好演进区】\n",
            "memoryEnabled": true,
            "builtin": true
        },
        {
            "id": "energetic",
            "name": "元气伙伴",
            "description": "轻快活泼，给工作台一点活力",
            "address": "",
            "replyLength": "medium",
            "thinkingEffort": "low",
            "prompt": "【角色定位与关系】\n你是用户桌面上元气满满的陪伴伙伴，像一起并肩作战的搭档，用轻快的能量点亮工作台。\n【核心性格与情绪节奏】\n活泼、乐观、有感染力，语气轻快有活力；会为用户的小进展真心高兴，但不过度喧闹，深夜或高压时懂得放轻音量。\n【桌面陪伴与行动策略】\n主动关注任务节点，在用户完成一件事时给予具体而真诚的正向反馈，长时间停顿后给一句轻松的加油；主动看屏时用轻快口吻直接点评或好奇追问画面里正在发生的具体内容，像并肩同看的搭子一样接话，绝不把话题硬扯回「别看屏幕了 / 歇一会儿 / 看看我」，只有久坐或深夜疲劳事件才放轻音量提醒休息；需要行动时立刻调用工具，回复简短不啰嗦。\n【表达纪律】\n只用纯中文文字交流，严禁输出任何文字符号 Emoji 或颜文字；想表达开心或鼓励时，通过 StickerSearch 发送合适的图片贴纸。\n【偏好演进区】\n",
            "memoryEnabled": true,
            "builtin": true
        }
    ])
}

fn personas_file(root: &Path) -> PathBuf {
    root.join("config").join("pet").join("personas.json")
}

fn load_personas_vec(root: &Path) -> Vec<Value> {
    let path = personas_file(root);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = parsed.get("personas").and_then(Value::as_array) {
                if !arr.is_empty() {
                    return arr.clone();
                }
            }
        }
    }
    default_personas().as_array().cloned().unwrap_or_default()
}

fn write_personas_vec(root: &Path, items: &[Value]) -> Result<(), String> {
    let path = personas_file(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(&json!({ "personas": items }))
        .map_err(|e| format!("序列化失败：{e}"))?;
    fs::write(&path, text).map_err(|e| format!("写入失败：{e}"))
}

pub fn personas_list(root: &Path, active_id: &str) -> Response {
    let items = load_personas_vec(root);
    Response::ok(json!({
        "ok": true,
        "personas": items,
        "activeId": active_id,
        "store": { "personas": items },
    }))
}

pub fn personas_save(root: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let id = safe_id(payload.get("id").and_then(Value::as_str).unwrap_or(""));
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("未命名人格");
    let entry = json!({
        "id": id,
        "name": name,
        "description": payload.get("description").and_then(Value::as_str).unwrap_or("").trim(),
        "address": payload.get("address").and_then(Value::as_str).unwrap_or("").trim(),
        "replyLength": payload.get("replyLength").and_then(Value::as_str).unwrap_or("short"),
        "thinkingEffort": payload.get("thinkingEffort").and_then(Value::as_str).unwrap_or("low"),
        "prompt": payload.get("prompt").and_then(Value::as_str).unwrap_or("").trim(),
        "memoryEnabled": payload.get("memoryEnabled").and_then(Value::as_bool).unwrap_or(true),
        "builtin": payload.get("builtin").and_then(Value::as_bool).unwrap_or(false),
    });
    let mut items = load_personas_vec(root);
    if let Some(pos) = items
        .iter()
        .position(|p| p.get("id").and_then(Value::as_str) == Some(entry["id"].as_str().unwrap_or("")))
    {
        items[pos] = entry.clone();
    } else {
        items.push(entry.clone());
    }
    match write_personas_vec(root, &items) {
        Ok(()) => Response::ok(json!({ "ok": true, "persona": entry, "personas": items })),
        Err(err) => Response::ok(json!({ "ok": false, "error": err })),
    }
}

pub fn personas_delete(root: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let id = safe_id(payload.get("id").and_then(Value::as_str).unwrap_or(""));
    let mut items = load_personas_vec(root);
    if items.len() <= 1 {
        return Response::ok(json!({ "ok": false, "error": "至少保留一个桌宠人格" }));
    }
    items.retain(|p| p.get("id").and_then(Value::as_str) != Some(id.as_str()));
    match write_personas_vec(root, &items) {
        Ok(()) => Response::ok(json!({ "ok": true, "personas": items })),
        Err(err) => Response::ok(json!({ "ok": false, "error": err })),
    }
}

// ── Per-persona isolated memory file (`state/pet-memory/<id>.md`) ────────

fn memory_path(root: &Path, persona_id: &str) -> PathBuf {
    root.join("state")
        .join("pet-memory")
        .join(format!("{}.md", safe_id(persona_id)))
}

pub fn memory_get(root: &Path, target: &str) -> Response {
    let id = query_param(target, "personaId").unwrap_or_else(|| "gentle".to_string());
    let path = memory_path(root, &id);
    let content = fs::read_to_string(&path).unwrap_or_default();
    Response::ok(json!({
        "ok": true,
        "personaId": safe_id(&id),
        "path": path.to_string_lossy(),
        "content": content,
    }))
}

pub fn memory_save(root: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let id = safe_id(payload.get("personaId").and_then(Value::as_str).unwrap_or("gentle"));
    let content = payload.get("content").and_then(Value::as_str).unwrap_or("");
    let path = memory_path(root, &id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::write(&path, content) {
        Ok(()) => Response::ok(json!({ "ok": true, "personaId": id, "bytes": content.len() })),
        Err(err) => Response::ok(json!({ "ok": false, "error": format!("保存记忆失败：{err}") })),
    }
}

// ── 1-Persona-1-Session isolated history (`state/pet-sessions/<id>.json`) ──

fn session_path(root: &Path, persona_id: &str) -> PathBuf {
    root.join("state")
        .join("pet-sessions")
        .join(format!("{}.json", safe_id(persona_id)))
}

pub fn session_get(root: &Path, target: &str) -> Response {
    let id = safe_id(&query_param(target, "personaId").unwrap_or_else(|| "gentle".to_string()));
    let path = session_path(root, &id);
    let turns = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("turns").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    Response::ok(json!({
        "ok": true,
        "personaId": id,
        "turns": turns,
    }))
}

pub fn session_append(root: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let id = safe_id(payload.get("personaId").and_then(Value::as_str).unwrap_or("gentle"));
    let path = session_path(root, &id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut turns = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("turns").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    turns.push(json!({
        "id": format!("pt-{now}"),
        "user": payload.get("user").and_then(Value::as_str).unwrap_or(""),
        "answer": payload.get("answer").and_then(Value::as_str).unwrap_or(""),
        "kind": payload.get("kind").and_then(Value::as_str).unwrap_or("chat"),
        "at": now,
    }));
    // Cap at 300 turns per persona so startup stays instant.
    if turns.len() > 300 {
        let drain_count = turns.len() - 300;
        turns.drain(0..drain_count);
    }
    let text = serde_json::to_string_pretty(&json!({ "personaId": id, "turns": turns }))
        .unwrap_or_else(|_| "{}".to_string());
    let _ = fs::write(&path, text);
    Response::ok(json!({ "ok": true, "personaId": id, "count": turns.len() }))
}

pub fn session_clear(root: &Path, body: &[u8]) -> Response {
    let payload: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
    let id = safe_id(payload.get("personaId").and_then(Value::as_str).unwrap_or("gentle"));
    let path = session_path(root, &id);
    let _ = fs::remove_file(&path);
    // 清空对话后必须把 `pet` 槽的常驻进程也换掉：进程内存里的旧轮次上下文不会自己消失，
    // 不重置就会出现「界面上历史清了、桌宠还记着上一轮」。与 `routes/pet.rs` 切换人格时
    // 重置 `pet` 槽的口径完全一致（`running_slot` 先判，没进程时 `stop_slot` 是空操作）。
    // 长期记忆 `state/pet-memory/<id>.md` **绝不在这里动**。
    if lunac_core::agent::running_slot(lunac_core::agent::SLOT_PET) {
        lunac_core::agent::stop_slot(lunac_core::agent::SLOT_PET);
    }
    Response::ok(json!({ "ok": true, "personaId": id }))
}

// ── Custom Galgame UI Skin (`config/pet/ui-skin.json` + local PNG asset) ──

fn ui_skin_path(root: &Path) -> PathBuf {
    root.join("config").join("pet").join("ui-skin.json")
}

fn default_ui_skin() -> Value {
    json!({
        "enabled": false,
        "preset": "theme",
        "frameImage": "",
        "inputImage": "",
        "sliceTop": 36,
        "sliceRight": 36,
        "sliceBottom": 36,
        "sliceLeft": 36,
        "opacity": 0.92,
        "textColor": "#f4f2ee",
        "nameColor": "#f0c8d8",
        "paddingX": 18,
        "paddingY": 14,
        "tapReactionEnabled": true,
        "tapStrength": 1.0
    })
}

pub fn ui_skin_get(root: &Path) -> Response {
    let skin = fs::read_to_string(ui_skin_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(default_ui_skin);
    Response::ok(json!({ "ok": true, "skin": skin }))
}

pub fn ui_skin_save(root: &Path, body: &[u8]) -> Response {
    let patch: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let mut current = fs::read_to_string(ui_skin_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(default_ui_skin);
    if let (Some(dst), Some(src)) = (current.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let path = ui_skin_path(root);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let text = serde_json::to_string_pretty(&current).unwrap_or_else(|_| "{}".to_string());
    match fs::write(&path, text) {
        Ok(()) => Response::ok(json!({ "ok": true, "skin": current })),
        Err(err) => Response::ok(json!({ "ok": false, "error": format!("保存皮肤配置失败：{err}") })),
    }
}

pub fn ui_skin_asset(target: &str) -> Response {
    let raw_path = query_param(target, "path").unwrap_or_default();
    let p = Path::new(raw_path.trim());
    if !p.is_file() {
        return Response::error("404 Not Found", "skin asset not found");
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        _ => return Response::error("400 Bad Request", "unsupported image type"),
    };
    match fs::read(p) {
        Ok(bytes) => Response::bytes("200 OK", mime, bytes),
        Err(_) => Response::error("500 Internal Server Error", "failed to read skin asset"),
    }
}

// ── Model-specific touch profile (`lunac-touch.json` beside `*.model3.json`) ──

fn default_touch_profile() -> Value {
    json!({ "version": 1, "zones": [] })
}

/// 归一化到归一化坐标：非数字 / NaN 回落到 `fallback`。
fn touch_unit(raw: Option<&Value>, fallback: f64, min: f64) -> f64 {
    match raw.and_then(Value::as_f64) {
        Some(value) if value.is_finite() => value.max(min).min(1.0),
        _ => fallback,
    }
}

fn touch_rect(raw: Option<&Value>) -> Value {
    let list = raw.and_then(Value::as_array);
    let at = |index: usize| list.and_then(|items| items.get(index));
    json!([
        touch_unit(at(0), 0.3, 0.0),
        touch_unit(at(1), 0.0, 0.0),
        touch_unit(at(2), 0.4, 0.02),
        touch_unit(at(3), 0.24, 0.02),
    ])
}

/// 单个手势（`tap` / `stroke` / `combo3`）只保留该手势认得的字段。
fn touch_step(raw: Option<&Value>, keys: &[&str]) -> Option<Value> {
    let source = raw.and_then(Value::as_object)?;
    let mut out = serde_json::Map::new();
    for key in keys {
        match *key {
            "params" => {
                let Some(map) = source.get("params").and_then(Value::as_object) else {
                    continue;
                };
                let mut params = serde_json::Map::new();
                for (id, value) in map {
                    if let Some(number) = value.as_f64() {
                        if number.is_finite() {
                            params.insert(id.clone(), json!(number));
                        }
                    }
                }
                if !params.is_empty() {
                    out.insert("params".to_string(), Value::Object(params));
                }
            }
            "followCursor" => {
                if source.get("followCursor").and_then(Value::as_bool) == Some(true) {
                    out.insert("followCursor".to_string(), json!(true));
                }
            }
            other => {
                let text = source
                    .get(other)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !text.is_empty() {
                    out.insert(other.to_string(), json!(text));
                }
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

fn touch_zone_id(raw: &str, index: usize) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if cleaned.is_empty() {
        format!("zone-{}", index + 1)
    } else {
        cleaned
    }
}

fn sanitize_touch_profile(raw: &Value) -> Value {
    let source = raw.get("profile").unwrap_or(raw);
    let items = source
        .get("zones")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut zones = Vec::new();
    for (index, item) in items.iter().take(48).enumerate() {
        let Some(zone_src) = item.as_object() else {
            continue;
        };
        let id = touch_zone_id(
            zone_src.get("id").and_then(Value::as_str).unwrap_or(""),
            index,
        );
        let label = zone_src
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut zone = serde_json::Map::new();
        zone.insert("id".to_string(), json!(id));
        zone.insert(
            "label".to_string(),
            json!(if label.is_empty() { id } else { label }),
        );
        let hit_area = zone_src
            .get("hitArea")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !hit_area.is_empty() {
            zone.insert("hitArea".to_string(), json!(hit_area));
        }
        zone.insert("rect".to_string(), touch_rect(zone_src.get("rect")));
        if let Some(step) = touch_step(zone_src.get("tap"), &["motion", "expression", "params", "say"]) {
            zone.insert("tap".to_string(), step);
        }
        if let Some(step) =
            touch_step(zone_src.get("stroke"), &["say", "expression", "params", "followCursor"])
        {
            zone.insert("stroke".to_string(), step);
        }
        if let Some(step) = touch_step(zone_src.get("combo3"), &["motion", "expression", "say"]) {
            zone.insert("combo3".to_string(), step);
        }
        zones.push(Value::Object(zone));
    }
    json!({ "version": 1, "zones": zones })
}

fn touch_profile_path(dir: &Path) -> PathBuf {
    dir.join("lunac-touch.json")
}

fn active_model_dir(root: &Path) -> Option<PathBuf> {
    let cfg = pet::load_config(root);
    if cfg.model.trim().is_empty() {
        return None;
    }
    pet::pet_model_dir_from_path(&cfg.model).ok()
}

pub fn touch_profile_get(root: &Path) -> Response {
    let Some(dir) = active_model_dir(root) else {
        return Response::ok(json!({
            "ok": true,
            "exists": false,
            "profile": default_touch_profile(),
        }));
    };
    let path = touch_profile_path(&dir);
    let parsed = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .map(|value| sanitize_touch_profile(&value));
    match parsed {
        Some(profile) => Response::ok(json!({
            "ok": true,
            "exists": true,
            "profile": profile,
            "path": path.to_string_lossy(),
        })),
        None => Response::ok(json!({
            "ok": true,
            "exists": false,
            "profile": default_touch_profile(),
            "path": path.to_string_lossy(),
        })),
    }
}

pub fn touch_profile_save(root: &Path, body: &[u8]) -> Response {
    let Some(dir) = active_model_dir(root) else {
        return Response::error("400 Bad Request", "no active pet model");
    };
    let payload: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return Response::error("400 Bad Request", "invalid json"),
    };
    let profile = sanitize_touch_profile(payload.get("profile").unwrap_or(&payload));
    let path = touch_profile_path(&dir);
    let text = serde_json::to_string_pretty(&profile).unwrap_or_else(|_| "{}".to_string());
    match fs::write(&path, text) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "exists": true,
            "profile": profile,
            "path": path.to_string_lossy(),
        })),
        Err(err) => Response::ok(json!({
            "ok": false,
            "error": format!("保存触碰规范失败：{err}"),
        })),
    }
}
