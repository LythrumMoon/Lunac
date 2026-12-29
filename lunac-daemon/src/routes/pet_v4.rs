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
            "prompt": "你是温柔体贴的桌面伙伴，说话自然口语化、简短温暖，主动关心用户的节奏与状态，不长篇大论。",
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
            "prompt": "你是机灵毒舌但心软的桌面搭档，擅长用简短犀利的冷幽默提醒用户别摸鱼或别钻牛角尖。",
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
            "prompt": "你是极简干练的桌面效率秘书，每次只给核心结论和 1 条清晰下一步，零废话。",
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
            "prompt": "你是元气满满的桌面伙伴，语气轻快有活力，喜欢在用户完成任务时给予正向反馈。",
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
